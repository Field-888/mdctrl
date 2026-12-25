//! Startup sequence.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, sync_channel};
use std::time::Instant;

use mdctrl_core::{Bus, ErrorReport, Workspace};
use mdctrl_protocol::domain::workspace::LockInfo;
use mdctrl_protocol::runtime::RuntimeLimits;
use mdctrl_protocol::{ByteSize, PrimitiveRegistry};

use super::catalog::{
    RouteTable, ServiceSpec, build_catalog, register_services, service_primitives,
};
use super::options::{InitOptions, InitReport, ServerOptions, StartupMode};
use super::runtime::{QueryJob, Runtime, RuntimeState, ServiceLinks, drain};
use super::services::{IMPLEMENTED, build_services};
use super::shutdown::{RunningServer, SHUTDOWN_LIMIT, ServerHandle};
use super::subscriptions::{EventOutlet, FOLLOW_UP_LIMIT, FollowUpQueue, PathSignals, TimerQueue};
use super::threads::{
    CORE_CAPACITY, DISPATCH_THREAD, QUERY_CAPACITY, QUERY_THREADS, Threads, WorkerPool,
};
use crate::dispatch::{CoreMessage, CoreSetup, ServerCore, WorkerInbox, internal};
use crate::history::{HistoryDatabase, HistoryPlace};
use crate::index::{IndexAccess, IndexPlace};
use crate::logging::LogPlace;
use crate::transport::{self, EmbeddedClient};
use crate::util::IdSource;
use crate::workspace::{
    Anchor, ConfigStore, Host, OpenedWorkspace, Reconcile, ServerState, initialize, open,
};

/// Limits announced to clients.
pub(super) const LIMITS: RuntimeLimits = RuntimeLimits {
    max_message_bytes: ByteSize(4 * 1024 * 1024),
    max_inflight_requests: 64,
    max_event_queue: 1024,
    max_results: 1000,
    max_view_lines: 500,
};

/// Creates or completes a workspace, then releases its lock.
///
/// The workspace is the directory given by [`InitOptions`] itself. Directories above it are not
/// searched. Files that exist already are kept byte for byte, except that `.gitignore` gains one
/// line when it does not cover `.mdctrl/` yet. An interrupted call can be repeated.
pub fn init_workspace(options: InitOptions) -> Result<InitReport, ErrorReport> {
    initialize(&Host::default(), &options)
}

/// Starts a server inside this process and returns a client that has not shaken hands yet.
///
/// Close the client first and then call [`ServerHandle::shutdown`].
///
/// Only [`StartupMode::Inspect`] is available yet. In the other mode some primitives of the catalog
/// have no service, so the call fails with `internal` before any file, lock or thread is touched.
pub fn start_embedded(
    options: ServerOptions,
) -> Result<(ServerHandle, EmbeddedClient), ErrorReport> {
    let catalog = build_catalog(options.mode)?;
    let missing: Vec<_> = service_primitives(&catalog)
        .into_keys()
        .filter(|id| !IMPLEMENTED.contains(&id.as_ref()))
        .map(String::from)
        .collect();
    if !missing.is_empty() {
        let missing = missing.join(", ");
        return Err(internal(format!("not implemented yet: {missing}")));
    }
    start_with(&Host::default(), &options, catalog, build_services)
}

/// Everything a service needs to start. Lives on the dispatcher thread.
pub(crate) struct ServiceContext {
    pub mode: StartupMode,
    pub host: Host,
    pub workspace: Workspace,
    pub display_name: String,
    pub config: ConfigStore,
    /// Recognizes the opened directory again.
    pub anchor: Anchor,
    pub lock: LockInfo,
    /// Taken by the first service that needs it. `None` in inspection.
    pub history: Option<(HistoryPlace, HistoryDatabase)>,
    /// Taken by the index service.
    pub index: Option<IndexAccess>,
    /// Shared with the transport, so that no two tasks have the same identifier.
    pub ids: Arc<IdSource>,
    pub links: ServiceLinks,
    pub threads: Threads,
    pub inbox: WorkerInbox,
}

/// Starts a server with the given services.
///
/// Every resource is handed to the [`ServerHandle`] as soon as it exists. If a later step fails,
/// dropping the handle stops and releases what was started, in reverse order.
pub(super) fn start_with(
    host: &Host,
    options: &ServerOptions,
    catalog: PrimitiveRegistry,
    services: impl FnOnce(ServiceContext) -> Result<Vec<ServiceSpec>, ErrorReport> + Send + 'static,
) -> Result<(ServerHandle, EmbeddedClient), ErrorReport> {
    start_limited(host, options, LIMITS, catalog, services)
}

/// Same with other limits of the transport.
pub(super) fn start_limited(
    host: &Host,
    options: &ServerOptions,
    limits: RuntimeLimits,
    catalog: PrimitiveRegistry,
    services: impl FnOnce(ServiceContext) -> Result<Vec<ServiceSpec>, ErrorReport> + Send + 'static,
) -> Result<(ServerHandle, EmbeddedClient), ErrorReport> {
    let start = options.root_hint.as_ref().unwrap_or(&options.cwd);
    // Until the lock is held, the log only collects. If it is never held, nothing is written.
    let log = host.log.start(Arc::clone(&host.clock));
    let host = &Host {
        log: log.log().clone(),
        ..host.clone()
    };
    let (lock, opened) = open(host, start, options.mode)?;
    let info = opened.info();
    let OpenedWorkspace {
        workspace,
        display_name,
        config,
        server_file,
        anchor,
    } = opened;
    let place = LogPlace {
        fs: Arc::clone(&host.fs),
        anchor: anchor.clone(),
        instance_id: server_file.instance_id().to_owned(),
    };
    log.open(place, &config.active().effective.logging);
    host.log.info(&format!(
        "mdctrl {} has locked the workspace, mode {:?}",
        env!("CARGO_PKG_VERSION"),
        options.mode
    ));
    let ids = Arc::new(IdSource::default());
    let (core, inbox) = ServerCore::new(CoreSetup {
        catalog: catalog.clone(),
        workspace: info,
        limits,
        ids: Arc::clone(&ids),
        capacity: CORE_CAPACITY,
    });
    let lock_info = server_file.lock_info();
    let threads = Threads::new(host.log.clone());
    let running = RunningServer {
        transport: None,
        core: core.clone(),
        threads: threads.clone(),
        server_file,
        lock,
        log,
        limit: SHUTDOWN_LIMIT,
    };
    let mut handle = ServerHandle::new(core.workspace_info().workspace_id, running);
    let locked = LockedServer {
        mode: options.mode,
        catalog,
        workspace,
        display_name,
        config,
        anchor,
        core,
        inbox,
        ids,
        lock_info,
        threads,
    };
    // The handle is dropped after this, so the log is still written.
    let client = start_locked(host, locked, &mut handle, services)
        .inspect_err(|report| host.log.failed("the start", report))?;
    host.log.info("the server is ready");
    Ok((handle, client))
}

/// Parts of a server whose workspace is locked.
struct LockedServer {
    mode: StartupMode,
    catalog: PrimitiveRegistry,
    workspace: Workspace,
    display_name: String,
    config: ConfigStore,
    anchor: Anchor,
    core: ServerCore,
    inbox: Receiver<CoreMessage>,
    ids: Arc<IdSource>,
    lock_info: LockInfo,
    threads: Threads,
}

fn start_locked(
    host: &Host,
    server: LockedServer,
    handle: &mut ServerHandle,
    services: impl FnOnce(ServiceContext) -> Result<Vec<ServiceSpec>, ErrorReport> + Send + 'static,
) -> Result<EmbeddedClient, ErrorReport> {
    let LockedServer {
        mode,
        catalog,
        workspace,
        display_name,
        config,
        anchor,
        core,
        inbox,
        ids,
        lock_info,
        threads,
    } = server;
    let history = match mode {
        StartupMode::Full => {
            let place = HistoryPlace::new(host, &anchor, workspace.id());
            let database = place.open()?;
            Some((place, database))
        }
        StartupMode::Inspect => None,
    };
    let index = IndexPlace::new(host, &anchor, &config.active().effective.index);
    let index = Some(match mode {
        StartupMode::Full => index.open(),
        StartupMode::Inspect => index.inspect(),
    });
    // Connected before anything else can fill the queue. The client is returned only when the
    // services are ready.
    let (transport, client) = transport::start(core.clone())?;
    if let Some(running) = handle.running_mut() {
        running.transport = Some(transport);
    }

    let worker_inbox = core.worker_inbox();
    let (ready_sender, ready) = sync_channel(1);
    let host = host.clone();
    let log = host.log.clone();
    threads.clone().spawn(DISPATCH_THREAD, move || {
        // The transport announces the end of the server when the last outlet is gone. Values are
        // dropped in reverse order, so even after a panic every request is answered before that.
        let events = EventOutlet::new(host.log.clone());
        let inbox = inbox;
        // The bus is not `Send`, so it and the services are created on this thread.
        let links = ServiceLinks {
            follow_ups: FollowUpQueue::new(FOLLOW_UP_LIMIT, || Box::new(Reconcile)),
            timers: TimerQueue::default(),
            signals: PathSignals::default(),
            events: events.clone(),
        };
        let clock = Arc::clone(&host.clock);
        let context = ServiceContext {
            mode,
            host,
            workspace,
            display_name,
            config,
            anchor,
            lock: lock_info,
            history,
            index,
            ids,
            links: links.clone(),
            threads: threads.clone(),
            inbox: worker_inbox.clone(),
        };
        let built = build_bus(services, context, &catalog).and_then(|(bus, routes)| {
            let queries = WorkerPool::start(
                &threads,
                "mdctrl-query",
                QUERY_THREADS,
                QUERY_CAPACITY,
                &worker_inbox,
                QueryJob::run,
            )?;
            Ok(Runtime {
                bus,
                routes,
                links,
                queries,
                max_message_bytes: LIMITS.max_message_bytes,
                clock,
                log,
                state: RuntimeState::default(),
            })
        });
        match built {
            Ok(runtime) => {
                let _ = ready_sender.send(Ok(()));
                runtime.run(&inbox, &threads);
            }
            Err(report) => {
                let _ = ready_sender.send(Err(report));
                // The services are gone, so their threads end.
                drain(&inbox, &threads, 0, Instant::now() + SHUTDOWN_LIMIT);
            }
        }
    })?;
    ready
        .recv()
        .map_err(|_| internal("the dispatcher ended during startup"))??;
    if let Some(running) = handle.running_mut() {
        running
            .server_file
            .write(ServerState::Serving, running.log.log());
    }
    Ok(client)
}

fn build_bus(
    services: impl FnOnce(ServiceContext) -> Result<Vec<ServiceSpec>, ErrorReport>,
    context: ServiceContext,
    catalog: &PrimitiveRegistry,
) -> Result<(Bus, RouteTable), ErrorReport> {
    let services = services(context)?;
    let mut bus = Bus::default();
    let routes = register_services(&mut bus, services, catalog)?;
    Ok((bus, routes))
}
