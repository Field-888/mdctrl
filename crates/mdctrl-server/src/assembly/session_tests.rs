//! Complete servers, seen through their [`EmbeddedClient`].
//!
//! Everything between the client and the services is real: the session, the authorization, the
//! dispatcher, the threads and the workspace lock. The first part uses the services of the
//! dispatcher tests, the second part the real workspace and document services.

use std::collections::BTreeSet;
use std::path::Path;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc::{Receiver, channel, sync_channel};
use std::time::{Duration, Instant};

use mdctrl_core::{ErrorReport, WorkspaceError};
use mdctrl_protocol::domain::document::*;
use mdctrl_protocol::domain::history as history_domain;
use mdctrl_protocol::domain::index::*;
use mdctrl_protocol::domain::search::*;
use mdctrl_protocol::domain::workspace::{
    self as workspace_domain, ScanState, WorkspaceScanUpdatedEvent, WorkspaceState,
    WorkspaceStatusPrimitive, WorkspaceStatusRequest,
};
use mdctrl_protocol::runtime::{
    Accepted, CatalogPrimitive, CatalogRequest, ClientInfo, ColorDepth, Hello, ImageProtocol,
    JobInfo, JobState, ResyncRequired, RuntimeLimits, TerminalProfile, ThemeMode, Welcome, topics,
};
use mdctrl_protocol::{
    ByteSize, ClientKind, DocumentPath, DurationMs, EventScope, EventTopic, PageRequest, Primitive,
    PrimitiveDescriptor, Principal, ProtocolVersion, Reply, RequestMeta, SourcePosition, Value,
    Viewport, WireEvent, WireResponse, WireSchemaVersion, codec,
};

use super::catalog::{ServiceSpec, build_catalog, service_primitives};
use super::options::{ServerOptions, StartupMode};
use super::services::build_services;
use super::shutdown::ServerHandle;
use super::start::{LIMITS, ServiceContext, start_limited, start_with};
use super::tests::{Probe, Server, Started, all_services, empty_list, error_code};
use super::workspace_tests::{Gate, Prepared, catalog, contents, gated, names, wait_until};
use crate::dispatch::{CommandBody, InternalCommand, WorkerMessage, report_to_error_info};
use crate::index::IndexStep;
use crate::logging::Log;
use crate::transport::{ClientError, EmbeddedClient, ServerMessage};
use crate::util::testing::{TestChild, child_task};
use crate::workspace::Host;
use crate::workspace::testing::{Access, HookedFs, RealFs};
use crate::workspace::watch_testing::FakeWatcher;

/// Longer than anything here takes. Only a failure waits for it.
const LIMIT: Duration = Duration::from_secs(20);

fn hello() -> Hello {
    Hello {
        protocol: ProtocolVersion::CURRENT,
        wire_schema_version: WireSchemaVersion::CURRENT,
        client: ClientInfo {
            kind: ClientKind::Test,
            name: "test".to_owned(),
            version: "0.1".to_owned(),
        },
        required_primitives: Vec::new(),
        optional_primitives: Vec::new(),
        required_server_capabilities: Vec::new(),
        optional_server_capabilities: Vec::new(),
        client_capabilities: Vec::new(),
        terminal: TerminalProfile {
            width: 80,
            height: 24,
            cell_width_px: None,
            cell_height_px: None,
            color_depth: ColorDepth::TrueColor,
            image_protocol: ImageProtocol::None,
            theme_mode: ThemeMode::Dark,
        },
    }
}

fn connect(started: Started) -> (ServerHandle, EmbeddedClient, Welcome) {
    let (handle, mut client) = started.unwrap();
    let welcome = client.hello(hello()).unwrap();
    (handle, client, welcome)
}

pub(super) fn ask<P: Primitive>(
    client: &mut EmbeddedClient,
    payload: P::Request,
) -> Reply<P::Reply> {
    let meta = RequestMeta::default();
    client.request_wait::<P>(payload, meta, LIMIT).unwrap()
}

fn within(milliseconds: u64) -> RequestMeta {
    RequestMeta {
        timeout_ms: Some(DurationMs(milliseconds)),
        ..RequestMeta::default()
    }
}

fn code<T>(reply: &Reply<T>) -> &str {
    reply.error().unwrap().code.as_ref()
}

fn next_message(client: &mut EmbeddedClient) -> ServerMessage {
    client.poll(LIMIT).unwrap().expect("a message")
}

fn next_response(client: &mut EmbeddedClient) -> WireResponse {
    match next_message(client) {
        ServerMessage::Response(response) => response,
        other => panic!("expected a response, got {other:?}"),
    }
}

fn next_event(client: &mut EmbeddedClient) -> WireEvent {
    match next_message(client) {
        ServerMessage::Event(event) => event,
        other => panic!("expected an event, got {other:?}"),
    }
}

fn path() -> DocumentPath {
    DocumentPath::new("a.md").unwrap()
}

fn page(offset: u32, limit: u32) -> PageRequest {
    PageRequest { offset, limit }
}

fn list(prefix: Option<&str>, page: PageRequest) -> DocumentListRequest {
    DocumentListRequest {
        prefix: prefix.map(str::to_owned),
        page,
    }
}

fn outline() -> DocumentOutlineRequest {
    DocumentOutlineRequest { path: path() }
}

// Test services.

/// Publishes [`announced`].
struct Announce;

impl CommandBody for Announce {
    const NAME: &'static str = "test.announce";
}

/// Holds the dispatcher until the test sends something.
struct Block(Receiver<()>);

impl CommandBody for Block {
    const NAME: &'static str = "test.block";
}

/// Ends the dispatcher with a panic.
struct Fail;

impl CommandBody for Fail {
    const NAME: &'static str = "test.fail";
}

/// Payload that no protocol type describes, so nobody on the way can have understood it.
fn announced() -> Value {
    let list = Value::Array(vec![Value::Null, Value::Float(0.5), Value::Integer(-1)]);
    Value::Object([("未知".to_owned(), list)].into())
}

fn announced_topic() -> EventTopic {
    EventTopic::new("test.announced").unwrap()
}

/// The services of the dispatcher tests and one that obeys the test.
fn controlled(
    probe: &Probe,
) -> impl FnOnce(ServiceContext) -> Result<Vec<ServiceSpec>, ErrorReport> + Send + use<> {
    let probe = probe.clone();
    move |context| {
        let events = context.links.events.clone();
        let mut services = all_services(&probe);
        services.push(ServiceSpec::new("test", move |scope| {
            scope.command(move |_: Announce| {
                events.publish(announced_topic(), EventScope::Workspace, &announced());
                Ok(())
            })?;
            scope.command(|block: Block| {
                let _ = block.0.recv_timeout(LIMIT);
                Ok(())
            })?;
            scope.command(|_: Fail| panic!("a command of the test panics"))
        }));
        Ok(services)
    }
}

fn send(handle: &mut ServerHandle, command: impl InternalCommand + Send + 'static) {
    let inbox = handle.running_mut().unwrap().core.worker_inbox();
    assert!(inbox.send(WorkerMessage::Command(Box::new(command))));
}

/// Sends one request for each of the twelve service primitives.
fn request_everything(client: &mut EmbeddedClient) {
    fn send<P: Primitive>(client: &mut EmbeddedClient, payload: P::Request) {
        client
            .request::<P>(payload, RequestMeta::default())
            .unwrap();
    }
    let first = page(0, 10);
    send::<WorkspaceStatusPrimitive>(client, WorkspaceStatusRequest {});
    send::<DocumentListPrimitive>(client, list(None, first));
    send::<DocumentMetadataPrimitive>(client, DocumentMetadataRequest { path: path() });
    send::<DocumentOutlinePrimitive>(client, outline());
    let view = DocumentViewRequest {
        path: path(),
        viewport: Viewport {
            start_line: 0,
            height: 24,
            width: 80,
        },
        version: None,
        theme_mode: None,
        source_position: Some(SourcePosition::new(1, 1).unwrap()),
        source_span: None,
    };
    send::<DocumentViewPrimitive>(client, view);
    let links = DocumentLinksRequest {
        path: path(),
        page: first,
    };
    send::<DocumentLinksPrimitive>(client, links);
    let backlinks = DocumentBacklinksRequest {
        path: path(),
        page: first,
    };
    send::<DocumentBacklinksPrimitive>(client, backlinks);
    let query = SearchQueryRequest {
        query: "中文".to_owned(),
        path: None,
        page: first,
    };
    send::<SearchQueryPrimitive>(client, query);
    let find = SearchFindRequest {
        pattern: "a".to_owned(),
        path: None,
        page: first,
    };
    send::<SearchFindPrimitive>(client, find);
    send::<IndexStatusPrimitive>(client, IndexStatusRequest {});
    send::<IndexUpdatePrimitive>(client, IndexUpdateRequest::default());
    send::<IndexRebuildPrimitive>(client, IndexRebuildRequest {});
}

// Contract of the session with the dispatcher.

/// A-03.
#[test]
fn every_list_of_primitives_is_the_same() {
    let server = Server::new();
    let (handle, mut client, welcome) = connect(server.start_with(controlled(&Probe::default())));
    let expected = build_catalog(StartupMode::Full).unwrap();
    assert_eq!(service_primitives(&expected).len(), 12);
    let expected: Vec<_> = expected.descriptors().cloned().collect();
    assert_eq!(expected.len(), 21);
    let reply = ask::<CatalogPrimitive>(&mut client, CatalogRequest {});
    assert_eq!(reply.into_data().unwrap().primitives, expected);
    let ids: Vec<_> = expected.into_iter().map(|found| found.id).collect();
    assert_eq!(welcome.primitives, ids);
    assert_eq!(welcome.workspace.workspace_id, *handle.workspace_id());
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// A-03 with the real services.
#[test]
fn the_real_services_cover_the_whole_catalog() {
    let prepared = Prepared::new(Arc::new(RealFs));
    for (mode, count) in [(StartupMode::Full, 21), (StartupMode::Inspect, 11)] {
        let catalog = build_catalog(mode).unwrap();
        let expected: Vec<_> = catalog.descriptors().cloned().collect();
        assert_eq!(expected.len(), count);
        let options = prepared.options(mode);
        let started = start_with(&prepared.host, &options, catalog, build_services);
        let (handle, mut client, welcome) = connect(started);
        let reply = ask::<CatalogPrimitive>(&mut client, CatalogRequest {});
        assert_eq!(reply.into_data().unwrap().primitives, expected);
        let ids: Vec<_> = expected.into_iter().map(|found| found.id).collect();
        assert_eq!(welcome.primitives, ids);
        client.close().unwrap();
        handle.shutdown().unwrap();
    }
}

/// E-04.
#[test]
fn only_requests_of_the_user_reach_the_services() {
    let server = Server::new();
    let probe = Probe::default();
    let (mut handle, mut client, _) = connect(server.start_with(controlled(&probe)));
    let set_principal = |handle: &mut ServerHandle, principal| {
        let running = handle.running_mut().unwrap();
        running.transport.as_ref().unwrap().set_principal(principal);
    };
    for principal in [Principal::Agent, Principal::Plugin, Principal::Mcp] {
        set_principal(&mut handle, principal);
        request_everything(&mut client);
        for _ in 0..12 {
            let response = next_response(&mut client);
            assert_eq!(code(&response.reply), "permission.denied");
        }
        // This request comes after all others, so none of them is still on its way.
        set_principal(&mut handle, Principal::User);
        ask::<WorkspaceStatusPrimitive>(&mut client, WorkspaceStatusRequest {});
        let status = WorkspaceStatusPrimitive::descriptor().id.clone();
        assert_eq!(probe.reached.take(), [status], "{principal:?}");
        assert!(probe.jobs.take().is_empty());
    }

    request_everything(&mut client);
    let mut reached = BTreeSet::new();
    wait_until(|| {
        reached.extend(probe.reached.take());
        reached.len() == 12
    });
    let catalog = build_catalog(StartupMode::Full).unwrap();
    let expected: BTreeSet<_> = service_primitives(&catalog).into_keys().collect();
    assert_eq!(reached, expected);
    // The outline waits for its document and is not answered.
    for _ in 0..11 {
        let reply = next_response(&mut client).reply;
        let is_denied = |code: &str| code == "permission.denied";
        assert!(
            !reply
                .error()
                .is_some_and(|error| is_denied(error.code.as_ref()))
        );
    }
    handle.shutdown().unwrap();
}

/// E-12.
#[test]
fn complete_replies_differ_from_local_errors() {
    let server = Server::new();
    let probe = Probe::default();
    let (release, gate) = channel::<()>();
    let services = controlled(&probe);
    let started = server.start_with(move |context| {
        let inbox = context.inbox.clone();
        // Keeps the server draining until the client has its last reply.
        context.threads.spawn_worker("test-busy", inbox, move |_| {
            let _ = gate.recv_timeout(LIMIT);
        })?;
        services(context)
    });
    let (handle, mut client, _) = connect(started);

    let reply = ask::<DocumentListPrimitive>(&mut client, list(None, page(0, 10)));
    assert_eq!(reply.warnings()[0].code.as_ref(), "history.lagged");
    assert_eq!(reply.into_data(), Some(empty_list()));

    let reply = ask::<WorkspaceStatusPrimitive>(&mut client, WorkspaceStatusRequest {});
    let expected = report_to_error_info(ErrorReport::new(WorkspaceError::NotInitialized));
    assert_eq!(reply.error(), Some(&expected));

    let reply = client.request_wait::<DocumentOutlinePrimitive>(outline(), within(100), LIMIT);
    assert_eq!(code(&reply.unwrap()), "runtime.timeout");

    let short = Duration::from_millis(50);
    let meta = RequestMeta::default();
    let waited = client.request_wait::<DocumentOutlinePrimitive>(outline(), meta, short);
    assert!(matches!(waited, Err(ClientError::Timeout)));
    // The dispatcher was told to give up before it saw this request.
    ask::<DocumentListPrimitive>(&mut client, list(None, page(0, 10)));
    assert_eq!(probe.waiting.load(Ordering::SeqCst), 0);
    assert!(client.poll(Duration::ZERO).unwrap().is_none());

    // A request that waits when the server ends still gets its reply.
    let waiter = std::thread::spawn(move || {
        let meta = RequestMeta::default();
        let reply = client.request_wait::<DocumentOutlinePrimitive>(outline(), meta, LIMIT);
        release.send(()).unwrap();
        (client, reply)
    });
    wait_until(|| probe.waiting.load(Ordering::SeqCst) == 1);
    handle.shutdown().unwrap();
    let (mut client, reply) = waiter.join().unwrap();
    assert_eq!(code(&reply.unwrap()), "runtime.session_closed");
    let polled = client.poll(Duration::ZERO);
    assert!(matches!(polled, Err(ClientError::Disconnected)));
}

/// E-12, when the channel closes and nobody can answer any more.
#[test]
fn a_request_without_a_reply_ends_with_the_channel() {
    let server = Server::new();
    let probe = Probe::default();
    let (mut handle, mut client, _) = connect(server.start_with(controlled(&probe)));
    let waiter = std::thread::spawn(move || {
        let meta = RequestMeta::default();
        client.request_wait::<DocumentOutlinePrimitive>(outline(), meta, LIMIT)
    });
    wait_until(|| probe.waiting.load(Ordering::SeqCst) == 1);
    let (release, gate) = channel();
    send(&mut handle, Block(gate));
    handle.running_mut().unwrap().limit = Duration::from_millis(200);
    assert!(handle.shutdown().is_err());
    let reply = waiter.join().unwrap();
    assert!(matches!(reply, Err(ClientError::Disconnected)), "{reply:?}");
    release.send(()).unwrap();
}

/// `document.list` with a payload that only the server checks.
struct UncheckedList;

impl Primitive for UncheckedList {
    type Request = Value;
    type Reply = Value;

    fn descriptor() -> &'static PrimitiveDescriptor {
        DocumentListPrimitive::descriptor()
    }
}

/// E-14.
#[test]
fn payloads_pass_the_transport_unchanged() {
    let server = Server::new();
    let probe = Probe::default();
    let (mut handle, mut client, _) = connect(server.start_with(controlled(&probe)));

    let reply = ask::<UncheckedList>(&mut client, announced());
    assert_eq!(code(&reply), "protocol.invalid_message");
    assert!(probe.reached.take().is_empty());

    let request = codec::encode_value(&list(None, page(0, 10))).unwrap();
    let reply = ask::<UncheckedList>(&mut client, request);
    let expected = codec::encode_value(&empty_list()).unwrap();
    assert_eq!(reply.into_data(), Some(expected));

    // Projected exactly once.
    let meta = RequestMeta::default();
    let request = WorkspaceStatusRequest {};
    let id = client.request::<WorkspaceStatusPrimitive>(request, meta);
    let response = next_response(&mut client);
    assert_eq!(response.id, id.unwrap());
    let expected = report_to_error_info(ErrorReport::new(WorkspaceError::NotInitialized));
    assert_eq!(response.reply, Reply::failure(expected));

    client.subscribe(vec![EventScope::Workspace], None).unwrap();
    send(&mut handle, Announce);
    let event = next_event(&mut client);
    assert_eq!(event.topic, announced_topic());
    assert_eq!(event.scope, EventScope::Workspace);
    assert_eq!(event.payload, announced());
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// A-07.
#[test]
fn cancelled_and_expired_requests_are_answered_once() {
    let server = Server::new();
    let probe = Probe::default();
    let (mut handle, mut client, _) = connect(server.start_with(controlled(&probe)));
    let meta = RequestMeta::default();
    let cancelled = client.request::<DocumentOutlinePrimitive>(outline(), meta);
    let cancelled = cancelled.unwrap();
    client.cancel(cancelled.clone()).unwrap();
    let response = next_response(&mut client);
    assert_eq!(response.id, cancelled);
    assert_eq!(code(&response.reply), "runtime.cancelled");
    let expired = client.request::<DocumentOutlinePrimitive>(outline(), within(100));
    let response = next_response(&mut client);
    assert_eq!(response.id, expired.unwrap());
    assert_eq!(code(&response.reply), "runtime.timeout");
    // The dispatcher forgets the request just after it has replied.
    wait_until(|| probe.waiting.load(Ordering::SeqCst) == 0);

    // The dispatcher is busy until the job request is too old.
    let (release, gate) = channel();
    send(&mut handle, Block(gate));
    let started = Instant::now();
    let expired = client.request::<IndexRebuildPrimitive>(IndexRebuildRequest {}, within(20));
    std::thread::sleep(Duration::from_millis(40).saturating_sub(started.elapsed()));
    release.send(()).unwrap();
    let response = next_response(&mut client);
    assert_eq!(response.id, expired.unwrap());
    assert_eq!(code(&response.reply), "runtime.timeout");
    assert!(probe.jobs.take().is_empty());
    assert!(client.poll(Duration::ZERO).unwrap().is_none());
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// A-12.
#[test]
fn a_panic_fails_only_its_request() {
    let server = Server::new();
    let (handle, mut client, _) = connect(server.start_with(controlled(&Probe::default())));
    let links = DocumentLinksRequest {
        path: path(),
        page: page(0, 10),
    };
    let reply = ask::<DocumentLinksPrimitive>(&mut client, links);
    assert_eq!(code(&reply), "internal");
    let request = DocumentMetadataRequest { path: path() };
    let reply = ask::<DocumentMetadataPrimitive>(&mut client, request);
    assert_eq!(code(&reply), "internal");
    let reply = ask::<DocumentListPrimitive>(&mut client, list(None, page(0, 10)));
    assert!(reply.is_ok());
    client.close().unwrap();
    handle.shutdown().unwrap();
}

// End of a session and of a server.

/// A-15. The worker stands for an automatic index task.
#[test]
fn a_session_ends_without_the_server() {
    for is_dropped in [false, true] {
        let server = Server::new();
        let probe = Probe::default();
        let services = controlled(&probe);
        let ticks = Arc::new(AtomicUsize::new(0));
        let counter = Arc::clone(&ticks);
        let started = server.start_with(move |context| {
            let (sender, receiver) = sync_channel::<()>(1);
            let inbox = context.inbox.clone();
            context
                .threads
                .spawn_worker("test-automatic", inbox, move |_| {
                    let tick = Duration::from_millis(1);
                    let closed = std::sync::mpsc::RecvTimeoutError::Disconnected;
                    while receiver.recv_timeout(tick) != Err(closed) {
                        counter.fetch_add(1, Ordering::SeqCst);
                    }
                })?;
            let mut services = services(context)?;
            services.push(ServiceSpec::new("test-automatic", move |scope| {
                scope.event("test.never", move |_: &super::tests::Changed| {
                    let _ = &sender;
                })
            }));
            Ok(services)
        });
        let (handle, mut client, _) = connect(started);
        let reply = ask::<IndexRebuildPrimitive>(&mut client, IndexRebuildRequest {});
        let job_id = reply.into_data().unwrap().job_id;
        let status = client.job_status(job_id).unwrap();
        assert_eq!(status.state, JobState::Queued);
        let job = probe.jobs.take().pop().unwrap();
        let meta = RequestMeta::default();
        client
            .request::<DocumentOutlinePrimitive>(outline(), meta)
            .unwrap();
        wait_until(|| probe.waiting.load(Ordering::SeqCst) == 1);
        assert!(!job.cancel.is_cancelled());

        if is_dropped {
            drop(client);
        } else {
            client.close().unwrap();
        }
        wait_until(|| probe.waiting.load(Ordering::SeqCst) == 0);
        assert!(job.cancel.is_cancelled());
        let before = ticks.load(Ordering::SeqCst);
        wait_until(|| ticks.load(Ordering::SeqCst) > before);
        let try_open = || {
            let test = "workspace::tests::child_process";
            let mut child = TestChild::spawn(test, server.directory.path(), "hold");
            child.send("go");
            child.result()
        };
        assert_eq!(try_open(), "workspace.locked");
        handle.shutdown().unwrap();
        assert_eq!(try_open(), "opened");
    }
}

/// A-09, while the first scan is running.
#[test]
fn a_shutdown_during_a_scan_ends_the_session_in_order() {
    for keeps_client in [true, false] {
        let gate = Arc::new(Gate::default());
        gate.set(Some("mdctrl-scan"));
        let prepared = Prepared::new(gated(&gate));
        let start = || {
            let options = prepared.options(StartupMode::Full);
            start_with(&prepared.host, &options, catalog(), build_services)
        };
        let (handle, mut client, _) = connect(start());
        client.subscribe(vec![EventScope::Session], None).unwrap();
        let release = Arc::clone(&gate);
        let client = if keeps_client {
            Some(client)
        } else {
            client.close().unwrap();
            None
        };
        let session = std::thread::spawn(move || {
            let Some(mut client) = client else {
                std::thread::sleep(Duration::from_millis(50));
                release.set(None);
                return;
            };
            let closing = next_event(&mut client);
            assert_eq!(closing.topic, topics::SESSION_CLOSING);
            // The dispatcher is waiting for the scan now. That is no failure of the server.
            let quiet = client.poll(Duration::from_millis(100));
            assert!(matches!(quiet, Ok(None)), "{quiet:?}");
            release.set(None);
            let end = client.poll(LIMIT);
            assert!(matches!(end, Err(ClientError::Disconnected)), "{end:?}");
            client.close().unwrap();
        });
        let started = Instant::now();
        let result = handle.shutdown();
        session.join().unwrap();
        result.unwrap();
        assert!(started.elapsed() < Duration::from_secs(10));
        let file = prepared.directory.path().join(".mdctrl/server.json");
        assert!(!file.exists());
        let (handle, _client) = start().unwrap();
        handle.shutdown().unwrap();
    }
}

/// Requests in the table and in the queue are answered before the end is announced.
#[test]
fn a_dispatcher_that_panics_answers_every_request_first() {
    let server = Server::new();
    let probe = Probe::default();
    let (mut handle, mut client, _) = connect(server.start_with(controlled(&probe)));
    let meta = RequestMeta::default;
    let waiting = client.request::<DocumentOutlinePrimitive>(outline(), meta());
    wait_until(|| probe.waiting.load(Ordering::SeqCst) == 1);
    let (release, gate) = channel();
    send(&mut handle, Block(gate));
    send(&mut handle, Fail);
    let queued = client.request::<DocumentListPrimitive>(list(None, page(0, 10)), meta());
    release.send(()).unwrap();

    let mut answered = BTreeSet::new();
    for _ in 0..2 {
        let response = next_response(&mut client);
        assert_eq!(code(&response.reply), "internal");
        answered.insert(response.id);
    }
    assert_eq!(answered, [waiting.unwrap(), queued.unwrap()].into());
    let last = next_message(&mut client);
    let ServerMessage::Closed { reason } = last else {
        panic!("expected the end of the session, got {last:?}");
    };
    assert_eq!(reason.unwrap().code.as_ref(), "internal");
    let polled = client.poll(Duration::ZERO);
    assert!(matches!(polled, Err(ClientError::Disconnected)));
    client.close().unwrap();
    assert!(handle.shutdown().is_err());
    server.assert_released();
}

/// A-10, first half: the lock ends with the process and not before.
#[test]
fn a_stuck_thread_keeps_the_lock_until_its_process_ends() {
    let server = Server::new();
    let test = "assembly::session_tests::child_process";
    let mut child = TestChild::spawn(test, server.directory.path(), "stuck");
    assert_eq!(child.result(), "internal");
    assert_eq!(
        error_code(server.start_with(controlled(&Probe::default()))),
        "workspace.locked"
    );
    child.send("end");
    assert!(child.process.wait().unwrap().success());
    let (handle, _client) = server.start_with(controlled(&Probe::default())).unwrap();
    handle.shutdown().unwrap();
    server.assert_released();
}

/// Does nothing in a normal run.
#[test]
fn child_process() {
    let Some((root, _)) = child_task() else {
        return;
    };
    let options = ServerOptions {
        root_hint: None,
        cwd: root,
        mode: StartupMode::Full,
    };
    let catalog = build_catalog(options.mode).unwrap();
    let (_release, gate) = channel::<()>();
    let started = start_with(&Host::default(), &options, catalog, move |context| {
        let inbox = context.inbox.clone();
        let wait = move |_: &_| {
            let _ = gate.recv();
        };
        context.threads.spawn_worker("test-stuck", inbox, wait)?;
        Ok(all_services(&Probe::default()))
    });
    let (mut handle, _client) = started.unwrap();
    handle.running_mut().unwrap().limit = Duration::from_millis(200);
    let info = report_to_error_info(handle.shutdown().unwrap_err());
    println!("RESULT {}", info.code);
    std::io::stdin().read_line(&mut String::new()).unwrap();
}

// Real workspace and document services.

/// A-01, and the event that tells a client to read the list again.
#[test]
fn a_client_does_not_wait_for_the_first_scan() {
    let gate = Arc::new(Gate::default());
    gate.set(Some("mdctrl-scan"));
    let prepared = Prepared::new(gated(&gate));
    let options = prepared.options(StartupMode::Full);
    let started = start_with(&prepared.host, &options, catalog(), build_services);
    let (handle, mut client, _) = connect(started);
    client.subscribe(vec![EventScope::Workspace], None).unwrap();
    let mut read = || {
        let reply = ask::<DocumentListPrimitive>(&mut client, list(None, page(0, 10)));
        reply.into_data().unwrap()
    };
    let before = read();
    assert!(!before.scan_complete && before.documents.is_empty());
    gate.set(None);
    let updated: WorkspaceScanUpdatedEvent = loop {
        let event = next_event(&mut client);
        if event.topic == history_domain::topics::CHANGED {
            continue;
        }
        assert_eq!(event.topic, workspace_domain::topics::SCAN_UPDATED);
        let updated: WorkspaceScanUpdatedEvent = codec::decode_value(&event.payload).unwrap();
        if updated.complete {
            break updated;
        }
    };
    assert_eq!(updated.documents, 2);
    let reply = ask::<DocumentListPrimitive>(&mut client, list(None, page(0, 10)));
    let after = reply.into_data().unwrap();
    assert!(after.scan_complete);
    assert_eq!(names(&after), ["a.md", "b.md"]);
    assert!(after.scan_updated_at.as_str() >= updated.updated_at.as_str());
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// A client that opens a document before the scan has met it hears about it once.
#[test]
fn a_client_opens_a_document_during_the_first_scan() {
    let gate = Arc::new(Gate::default());
    gate.set(Some("mdctrl-scan"));
    let prepared = Prepared::new(gated(&gate));
    let options = prepared.options(StartupMode::Full);
    let started = start_with(&prepared.host, &options, catalog(), build_services);
    let (handle, mut client, _) = connect(started);
    client
        .subscribe(vec![EventScope::Document(path())], None)
        .unwrap();
    let reply = ask::<DocumentOutlinePrimitive>(&mut client, outline());
    let outline = reply.into_data().unwrap();
    assert_eq!(outline.nodes[0].title, "A");
    let event = next_event(&mut client);
    assert_eq!(
        event.topic,
        mdctrl_protocol::domain::document::topics::CHANGED
    );
    let changed: DocumentChangedEvent = codec::decode_value(&event.payload).unwrap();
    assert_eq!(changed.reason, DocumentChangedReason::Created);
    assert_eq!(changed.version, Some(outline.version.clone()));
    let request = DocumentMetadataRequest { path: path() };
    let reply = ask::<DocumentMetadataPrimitive>(&mut client, request);
    let summary = reply.into_data().unwrap().summary;
    assert_eq!(
        (summary.title.as_deref(), summary.version),
        (Some("A"), changed.version)
    );

    let missing = DocumentMetadataRequest {
        path: DocumentPath::new("missing.md").unwrap(),
    };
    let reply = ask::<DocumentMetadataPrimitive>(&mut client, missing);
    assert_eq!(code(&reply), "document.not_found");
    gate.set(None);
    wait_for_scan(&mut client);
    let reply = ask::<DocumentListPrimitive>(&mut client, list(None, page(0, 10)));
    assert_eq!(names(&reply.into_data().unwrap()), ["a.md", "b.md"]);
    // Nothing about `b.md`, and nothing more about `a.md`.
    assert!(client.poll(Duration::from_millis(50)).unwrap().is_none());
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// Waits until the first scan is complete.
fn wait_for_scan(client: &mut EmbeddedClient) {
    wait_until(|| {
        let reply = ask::<WorkspaceStatusPrimitive>(client, WorkspaceStatusRequest {});
        reply.into_data().unwrap().scan_summary.state == ScanState::Ready
    });
}

/// The completion criterion of SV-06, as far as it does not need the terminal.
#[test]
fn a_client_scrolls_and_jumps_at_every_width() {
    let prepared = Prepared::new(Arc::new(RealFs));
    let plan = include_str!("../../../../docs/devPlan.md");
    prepared.directory.write("docs/devPlan.md", plan);
    let options = prepared.options(StartupMode::Full);
    let started = start_with(&prepared.host, &options, catalog(), build_services);
    let (handle, mut client, _) = connect(started);
    let path = DocumentPath::new("docs/devPlan.md").unwrap();
    let request = DocumentOutlineRequest { path: path.clone() };
    let outline = ask::<DocumentOutlinePrimitive>(&mut client, request);
    let outline = outline.into_data().unwrap();
    assert!(outline.nodes.len() > 5);
    for width in [120, 80, 60, 40] {
        let mut view = |start_line, height, source_span| {
            let request = DocumentViewRequest {
                path: path.clone(),
                viewport: Viewport {
                    start_line,
                    height,
                    width,
                },
                version: Some(outline.version.clone()),
                theme_mode: None,
                source_position: None,
                source_span,
            };
            let reply = ask::<DocumentViewPrimitive>(&mut client, request);
            reply.into_data().unwrap()
        };
        let mut pages = Vec::new();
        loop {
            let start = u32::try_from(pages.len()).unwrap();
            let page = view(start, 24, None);
            assert_eq!(page.viewport.start_line, start);
            assert!(page.lines.iter().all(|line| line.display_width <= width));
            pages.extend(page.lines);
            if pages.len() == page.total_lines as usize {
                break;
            }
        }
        // Scrolling line by line shows the same lines as whole pages.
        let limit = u32::try_from(pages.len()).unwrap().min(60);
        for start in 0..limit {
            let window = view(start, 24, None).lines;
            assert_eq!(window[..], pages[start as usize..][..window.len()]);
        }
        for node in &outline.nodes {
            let target = view(0, 24, Some(node.source_span));
            let mut shown = target.lines.iter();
            assert!(
                shown.any(|line| Some(&line.block_id) == node.block_id.as_ref()),
                "{} at {width}",
                node.title
            );
        }
    }
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// D-20 on the boundaries of W-08 to W-10 and W-22.
#[test]
fn a_client_reads_the_list_page_by_page() {
    let prepared = Prepared::new(Arc::new(RealFs));
    let directory = &prepared.directory;
    directory.write(".gitignore", ".mdctrl/\nignored/\n");
    for name in [
        "docs/中文 说明.md",
        "docs/50%_a.md",
        "docs/b.MD",
        "docs-old/c.md",
    ] {
        directory.write(name, "text");
    }
    for name in ["ignored/x.md", ".git/x.md", ".mdctrl/x.md", "docs/x.txt"] {
        directory.write(name, "hidden");
    }
    directory.write("nested/mdctrl.toml", "");
    directory.write("nested/x.md", "hidden");
    #[cfg(unix)]
    {
        let root = directory.path();
        std::os::unix::fs::symlink(root.join("a.md"), root.join("link.md")).unwrap();
        let original = directory.write("docs/original.txt", "hidden");
        std::fs::hard_link(original, root.join("docs/alias.md")).unwrap();
    }
    let expected = [
        "a.md",
        "b.md",
        "docs-old/c.md",
        "docs/50%_a.md",
        "docs/b.MD",
        "docs/中文 说明.md",
    ];
    let options = prepared.options(StartupMode::Full);
    let started = start_with(&prepared.host, &options, catalog(), build_services);
    let (handle, mut client, _) = connect(started);
    wait_for_scan(&mut client);

    let mut read = |prefix, page| {
        let reply = ask::<DocumentListPrimitive>(&mut client, list(prefix, page));
        reply.into_data().unwrap()
    };
    let mut found = Vec::new();
    let mut versions = BTreeSet::new();
    loop {
        let reply = read(None, page(u32::try_from(found.len()).unwrap(), 4));
        found.extend(names(&reply));
        versions.insert(reply.scan_updated_at.to_string());
        assert_eq!(reply.page.total, Some(6));
        if !reply.page.truncated {
            break;
        }
    }
    assert_eq!(found, expected);
    assert_eq!(versions.len(), 1);
    assert_eq!(names(&read(Some(""), page(0, 1000))), expected);
    assert_eq!(names(&read(Some("docs/"), page(0, 1000))), expected[3..]);
    assert_eq!(names(&read(Some("docs/50%_"), page(0, 10))), expected[3..4]);
    assert!(read(None, page(0, 0)).documents.is_empty());

    for (prefix, limit, expected) in [
        (None, 1001, "protocol.limit_exceeded"),
        (Some("../"), 10, "path.rejected"),
        (Some(".mdctrl/"), 10, "path.rejected"),
    ] {
        let reply = ask::<DocumentListPrimitive>(&mut client, list(prefix, page(0, limit)));
        assert_eq!(code(&reply), expected);
    }
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// Every record in the JSON log of a workspace.
fn log_records(root: &Path) -> Vec<serde_json::Value> {
    let text = std::fs::read_to_string(root.join(".mdctrl/logs/server.jsonl")).unwrap();
    let lines = text.lines();
    lines
        .map(|line| serde_json::from_str(line).unwrap())
        .collect()
}

const DEBUG_LOG: &str = "[logging]\nlevel = \"debug\"\nformat = \"json\"\n";

/// The part of E-02, E-09 and E-15 with changes that the system reports.
#[test]
fn a_client_hears_about_changes_of_others() {
    let prepared = Prepared::new(Arc::new(RealFs));
    let root = prepared.directory.path().to_path_buf();
    let options = prepared.options(StartupMode::Full);
    let started = start_with(&prepared.host, &options, catalog(), build_services);
    let (handle, mut client, _) = connect(started);
    wait_for_scan(&mut client);
    let scopes = vec![EventScope::Workspace, EventScope::Document(path())];
    client.subscribe(scopes, None).unwrap();
    // Every topic with its scope, in the order of arrival. History and the index are left out.
    let mut next = |topic: &EventTopic| loop {
        let event = next_event(&mut client);
        let text = serde_json::to_string(&event).unwrap();
        assert!(!text.contains(&*root.to_string_lossy()), "{text}");
        if event.topic == *topic {
            break event;
        }
        // The other document has no subscription.
        assert_ne!(
            event.scope,
            EventScope::Document(DocumentPath::new("b.md").unwrap())
        );
    };
    let changed_topic = mdctrl_protocol::domain::document::topics::CHANGED;
    prepared.directory.write("a.md", "# Changed\n");
    let event = next(&changed_topic);
    assert_eq!(event.scope, EventScope::Document(path()));
    let changed: DocumentChangedEvent = codec::decode_value(&event.payload).unwrap();
    assert_eq!(changed.reason, DocumentChangedReason::Modified);

    std::fs::rename(root.join("b.md"), root.join("c.md")).unwrap();
    let event = next(&workspace_domain::topics::SCAN_UPDATED);
    assert_eq!(event.scope, EventScope::Workspace);

    let exclude = "[workspace]\nexclude = [\"c.md\"]\n";
    prepared.directory.write("mdctrl.toml", exclude);
    let event = next(&workspace_domain::topics::CONFIG_CHANGED);
    assert_eq!(event.scope, EventScope::Workspace);
    let changed: workspace_domain::WorkspaceConfigChangedEvent =
        codec::decode_value(&event.payload).unwrap();
    assert_eq!(changed.changed_paths, ["workspace.exclude"]);
    wait_until(|| {
        let reply = ask::<DocumentListPrimitive>(&mut client, list(None, page(0, 10)));
        names(&reply.into_data().unwrap()) == ["a.md"]
    });
    let reply = ask::<DocumentOutlinePrimitive>(&mut client, outline());
    assert_eq!(reply.into_data().unwrap().nodes[0].title, "Changed");
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// The part of A-02 about the watcher.
#[test]
fn a_server_without_a_watcher_answers_and_stops() {
    let prepared = Prepared::new(Arc::new(RealFs));
    for mode in [StartupMode::Full, StartupMode::Inspect] {
        let watcher = FakeWatcher::default();
        watcher.refuse(Some("no more instances"));
        let (log, messages) = Log::recording();
        let host = Host {
            watch: watcher.host(),
            log,
            ..prepared.host.clone()
        };
        let catalog = build_catalog(mode).unwrap();
        let started = start_with(&host, &prepared.options(mode), catalog, build_services);
        let (handle, mut client, _) = connect(started);
        wait_for_scan(&mut client);
        let mut expected = Vec::new();
        if mode == StartupMode::Full {
            assert!(ask::<DocumentOutlinePrimitive>(&mut client, outline()).is_ok());
            expected.push(
                "Warn: changes are not watched, the files are checked every 10 s instead: \
                 no more instances",
            );
        }
        client.close().unwrap();
        handle.shutdown().unwrap();
        // Inspection looks at the files once.
        assert_eq!(watcher.starts(), expected.len());
        assert_eq!(*messages.lock().unwrap(), expected);
    }
}

/// The part of A-02 and A-14 that needs a whole server.
#[test]
fn a_server_writes_its_log_until_the_end() {
    let prepared = Prepared::new(Arc::new(RealFs));
    let root = prepared.directory.path();
    prepared
        .directory
        .write(".mdctrl/config/local.toml", DEBUG_LOG);
    prepared.directory.write("a.md", "# Private words\n");
    let start = |mode| {
        let options = prepared.options(mode);
        let catalog = build_catalog(mode).unwrap();
        start_with(&prepared.host, &options, catalog, build_services)
    };
    let (handle, mut client, welcome) = connect(start(StartupMode::Full));
    wait_for_scan(&mut client);
    assert!(ask::<DocumentOutlinePrimitive>(&mut client, outline()).is_ok());
    let missing = DocumentMetadataRequest {
        path: DocumentPath::new("private.md").unwrap(),
    };
    let reply = ask::<DocumentMetadataPrimitive>(&mut client, missing);
    assert_eq!(code(&reply), "document.not_found");
    // The one without the lock writes nothing.
    assert_eq!(error_code(start(StartupMode::Full)), "workspace.locked");
    client.close().unwrap();
    handle.shutdown().unwrap();

    let records = log_records(root);
    let instance_id = &records[0]["instance_id"];
    assert!(
        records
            .iter()
            .all(|line| line["instance_id"] == *instance_id)
    );
    let message = |line: &serde_json::Value| line["message"].as_str().unwrap().to_owned();
    assert!(message(&records[0]).ends_with("has locked the workspace, mode Full"));
    assert_eq!(message(records.last().unwrap()), "the server has stopped");
    let failed = records
        .iter()
        .find(|line| line["code"] == "document.not_found")
        .unwrap();
    assert_eq!(failed["level"], "debug");
    assert_eq!(failed["primitive"], "document.metadata");
    assert_eq!(failed["session_id"], welcome.session_id.as_ref());
    assert!(failed["request_id"].is_string() && failed["duration_ms"].is_number());
    let text = std::fs::read_to_string(root.join(".mdctrl/logs/server.jsonl")).unwrap();
    assert!(!text.contains("rivate") && !text.contains(&*root.to_string_lossy()));

    // Another run continues the file, also when it only looks at the workspace.
    let (handle, _client) = start(StartupMode::Inspect).unwrap();
    handle.shutdown().unwrap();
    let more = log_records(root);
    assert_eq!(more[..records.len()], records);
    assert!(message(&more[records.len()]).ends_with("mode Inspect"));
}

/// A-14: a full disk changes no answer. Only the end of the server tells that records are missing.
#[test]
fn a_log_that_cannot_be_written_disturbs_nobody() {
    let prepared = Prepared::new(HookedFs::shared(|access, _| match access {
        Access::Append => Err(std::io::ErrorKind::StorageFull.into()),
        _ => Ok(()),
    }));
    let options = prepared.options(StartupMode::Full);
    let start = || start_with(&prepared.host, &options, catalog(), build_services);
    let (handle, mut client, _) = connect(start());
    wait_for_scan(&mut client);
    assert!(ask::<DocumentOutlinePrimitive>(&mut client, outline()).is_ok());
    client.close().unwrap();
    let info = report_to_error_info(handle.shutdown().unwrap_err());
    let stage = Value::Object([("stage".to_owned(), Value::String("logging".into()))].into());
    assert_eq!(
        (info.code.as_ref(), info.details),
        ("internal", Some(stage))
    );
    // The workspace is free again.
    drop(start().unwrap());
}

/// The index belongs to the server, not to the client that is connected while it is built.
#[test]
fn a_closed_client_does_not_stop_the_index() {
    for is_dropped in [false, true] {
        let gate = Arc::new(Gate::default());
        gate.set(Some("mdctrl-index"));
        let mut prepared = Prepared::new(Arc::new(RealFs));
        let shared = Arc::clone(&gate);
        prepared.host.index_hook = Arc::new(move |step| {
            if step == IndexStep::Create {
                shared.pass();
            }
            Ok(())
        });
        let options = prepared.options(StartupMode::Full);
        let started = start_with(&prepared.host, &options, catalog(), build_services);
        let (handle, mut client, _) = connect(started);
        wait_for_scan(&mut client);
        let status = ask::<IndexStatusPrimitive>(&mut client, IndexStatusRequest {});
        assert!(status.into_data().unwrap().task.is_some());
        if is_dropped {
            drop(client);
        } else {
            client.close().unwrap();
        }
        let database = prepared.directory.path().join(".mdctrl/cache/index.db");
        assert!(!database.exists());
        gate.set(None);
        wait_until(|| database.exists());
        handle.shutdown().unwrap();

        // The next server shows what was built without the client.
        let options = prepared.options(StartupMode::Inspect);
        let catalog = build_catalog(StartupMode::Inspect).unwrap();
        let started = start_with(&prepared.host, &options, catalog, build_services);
        let (handle, mut client, _) = connect(started);
        let status = ask::<IndexStatusPrimitive>(&mut client, IndexStatusRequest {});
        assert_eq!(status.into_data().unwrap().documents, 2);
        client.close().unwrap();
        handle.shutdown().unwrap();
    }
}

pub(super) fn index_status(client: &mut EmbeddedClient) -> IndexStatus {
    let reply = ask::<IndexStatusPrimitive>(client, IndexStatusRequest {});
    reply.into_data().unwrap()
}

pub(super) fn wait_for_index(client: &mut EmbeddedClient) -> IndexStatus {
    let mut found = None;
    wait_until(|| {
        let status = index_status(client);
        let is_ready = status.state == IndexState::Ready && status.task.is_none();
        found = Some(status);
        is_ready
    });
    found.unwrap()
}

pub(super) fn search(client: &mut EmbeddedClient, query: &str) -> SearchQueryReply {
    let request = SearchQueryRequest {
        query: query.to_owned(),
        path: None,
        page: page(0, 100),
    };
    let reply = ask::<SearchQueryPrimitive>(client, request);
    reply.into_data().unwrap()
}

fn update(client: &mut EmbeddedClient, key: Option<&str>) -> Reply<Accepted> {
    let meta = RequestMeta {
        idempotency_key: key.map(str::to_owned),
        ..RequestMeta::default()
    };
    let request = IndexUpdateRequest::default();
    client
        .request_wait::<IndexUpdatePrimitive>(request, meta, LIMIT)
        .unwrap()
}

fn rebuild(client: &mut EmbeddedClient) -> Reply<Accepted> {
    let meta = RequestMeta::default();
    client
        .request_wait::<IndexRebuildPrimitive>(IndexRebuildRequest {}, meta, LIMIT)
        .unwrap()
}

fn job_error(result: Result<JobInfo, ClientError>) -> String {
    match result {
        Err(ClientError::Protocol(error)) => error.code.to_string(),
        other => panic!("{other:?}"),
    }
}

/// Workspace whose index holds the thread at a step when the gate is closed.
fn prepare_index(step: IndexStep) -> (Prepared, Arc<Gate>) {
    let gate = Arc::new(Gate::default());
    let mut prepared = Prepared::new(Arc::new(RealFs));
    let shared = Arc::clone(&gate);
    prepared.host.index_hook = Arc::new(move |found| {
        if found == step {
            shared.pass();
        }
        Ok(())
    });
    (prepared, gate)
}

pub(super) fn start_indexed(prepared: &Prepared) -> (ServerHandle, EmbeddedClient, Welcome) {
    let options = prepared.options(StartupMode::Full);
    connect(start_with(
        &prepared.host,
        &options,
        catalog(),
        build_services,
    ))
}

const INDEX_THREAD: &str = "mdctrl-index";

/// A-09, while the index is built again, and while a document is read into a model.
#[test]
fn a_shutdown_during_other_work_ends_in_order() {
    for is_rebuild in [true, false] {
        for keeps_client in [true, false] {
            let (mut prepared, gate) = prepare_index(IndexStep::Write);
            let (parsing, parse) = (Arc::clone(&gate), Arc::clone(&prepared.host.parse));
            prepared.host.parse = Arc::new(move |document| {
                parsing.pass();
                parse(document)
            });
            let (handle, mut client, _) = start_indexed(&prepared);
            wait_for_index(&mut client);
            client.subscribe(vec![EventScope::Session], None).unwrap();
            gate.set(Some(if is_rebuild {
                INDEX_THREAD
            } else {
                "mdctrl-io"
            }));
            if is_rebuild {
                let job = rebuild(&mut client).into_data().unwrap().job_id;
                wait_until(|| client.job_status(job.clone()).unwrap().state == JobState::Running);
            } else {
                prepared.directory.write("a.md", "# 别的");
                std::thread::sleep(Duration::from_millis(500));
            }
            let client = if keeps_client {
                Some(client)
            } else {
                client.close().unwrap();
                None
            };
            let session = std::thread::spawn(move || {
                let Some(mut client) = client else {
                    std::thread::sleep(Duration::from_millis(50));
                    gate.set(None);
                    return;
                };
                while next_event(&mut client).topic != topics::SESSION_CLOSING {}
                gate.set(None);
                loop {
                    match client.poll(LIMIT) {
                        Ok(_) => {}
                        Err(ClientError::Disconnected) => break,
                        Err(error) => panic!("{error:?}"),
                    }
                }
                client.close().unwrap();
            });
            let started = Instant::now();
            let result = handle.shutdown();
            session.join().unwrap();
            result.unwrap();
            assert!(started.elapsed() < Duration::from_secs(10));
            let root = prepared.directory.path();
            assert!(!root.join(".mdctrl/server.json").exists());
            assert!(!root.join(".mdctrl/cache/index.switch.json").exists());
            let left = std::fs::read_dir(root.join(".mdctrl/cache/tmp")).unwrap();
            assert_eq!(left.count(), 0);
            let (handle, mut client, _) = start_indexed(&prepared);
            // The index is there before anything was scanned.
            assert!(index_status(&mut client).index_version.0 >= 1);
            wait_for_index(&mut client);
            client.close().unwrap();
            handle.shutdown().unwrap();
        }
    }
}

/// E-02 as a whole: every event of the services, as a client gets it.
#[test]
fn a_client_receives_every_kind_of_event() {
    let mut prepared = Prepared::new(Arc::new(RealFs));
    let is_full = Arc::new(AtomicBool::new(false));
    let shared = Arc::clone(&is_full);
    prepared.host.index_hook = Arc::new(move |step| {
        if step == IndexStep::Commit && shared.load(Ordering::SeqCst) {
            let full = rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_FULL);
            return Err(rusqlite::Error::SqliteFailure(full, None));
        }
        Ok(())
    });
    let root = prepared.directory.path().to_path_buf();
    // Its name is in every absolute path, however separators are escaped.
    let private = root.file_name().unwrap().to_str().unwrap().to_owned();
    let (handle, mut client, _) = start_indexed(&prepared);
    wait_for_index(&mut client);

    let changed = mdctrl_protocol::domain::document::topics::CHANGED;
    let (scanned, configured) = (
        workspace_domain::topics::SCAN_UPDATED,
        workspace_domain::topics::CONFIG_CHANGED,
    );
    let (updated, failed) = (
        mdctrl_protocol::domain::index::topics::UPDATED,
        mdctrl_protocol::domain::index::topics::FAILED,
    );
    let recorded = history_domain::topics::CHANGED;
    let topics = [
        &changed,
        &scanned,
        &configured,
        &updated,
        &failed,
        &recorded,
    ];
    let scopes = vec![EventScope::Workspace, EventScope::Document(path())];
    client
        .subscribe(scopes, Some(topics.map(Clone::clone).to_vec()))
        .unwrap();

    // Reads until all of these have arrived, in any order, and checks whatever comes.
    let mut expect = |wanted: &[&EventTopic]| {
        let mut missing: Vec<_> = wanted.to_vec();
        while !missing.is_empty() {
            let event = next_event(&mut client);
            let text = serde_json::to_string(&event).unwrap();
            assert!(!text.contains(&private), "{text}");
            let scope = if event.topic == changed {
                EventScope::Document(path())
            } else {
                EventScope::Workspace
            };
            assert_eq!(event.scope, scope, "{text}");
            let payload = &event.payload;
            let is_valid = match &event.topic {
                topic if *topic == changed => {
                    codec::decode_value::<DocumentChangedEvent>(payload).is_ok()
                }
                topic if *topic == scanned => {
                    codec::decode_value::<WorkspaceScanUpdatedEvent>(payload).is_ok()
                }
                topic if *topic == configured => {
                    codec::decode_value::<workspace_domain::WorkspaceConfigChangedEvent>(payload)
                        .is_ok()
                }
                topic if *topic == updated => {
                    codec::decode_value::<IndexUpdatedEvent>(payload).is_ok()
                }
                topic if *topic == failed => {
                    codec::decode_value::<IndexFailedEvent>(payload).is_ok()
                }
                _ => codec::decode_value::<history_domain::HistoryChangedEvent>(payload).is_ok(),
            };
            assert!(is_valid, "{text}");
            missing.retain(|topic| **topic != event.topic);
        }
    };
    prepared.directory.write("a.md", "# Changed\n");
    expect(&[&changed, &recorded, &updated]);
    std::fs::rename(root.join("b.md"), root.join("c.md")).unwrap();
    expect(&[&scanned]);
    prepared
        .directory
        .write("mdctrl.toml", "[workspace]\nexclude = [\"c.md\"]\n");
    expect(&[&configured]);
    is_full.store(true, Ordering::SeqCst);
    prepared.directory.write("a.md", "# Not indexed\n");
    expect(&[&changed, &failed]);
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// The part of E-13 about rebuilds: whoever has asked for one can end it, and nobody else.
#[test]
fn a_client_controls_its_own_rebuild() {
    let (prepared, gate) = prepare_index(IndexStep::Write);
    let (handle, mut client, _) = start_indexed(&prepared);
    wait_for_index(&mut client);
    gate.set(Some(INDEX_THREAD));
    let job = rebuild(&mut client).into_data().unwrap().job_id;
    let task = index_status(&mut client).task.unwrap();
    assert_eq!((task.kind, &task.job_id), (IndexTaskKind::Rebuilding, &job));
    assert_eq!(code(&rebuild(&mut client)), "index.busy");
    assert_eq!(search(&mut client, "A").hits.len(), 1);
    let cancelled = client.job_cancel(job.clone()).unwrap();
    assert_eq!(cancelled.state, JobState::Cancelling);
    gate.set(None);
    wait_until(|| client.job_status(job.clone()).unwrap().state == JobState::Cancelled);
    assert_eq!(wait_for_index(&mut client).index_version.0, 1);

    let job = rebuild(&mut client).into_data().unwrap().job_id;
    wait_until(|| client.job_status(job.clone()).unwrap().state == JobState::Succeeded);
    let result = client.job_status(job).unwrap().result.unwrap();
    let result: IndexJobResult = codec::decode_value(&result).unwrap();
    assert_eq!((result.updated, result.index_version.0), (2, 2));

    // A closed session takes its rebuild with it.
    gate.set(Some(INDEX_THREAD));
    assert!(rebuild(&mut client).is_ok());
    client.close().unwrap();
    gate.set(None);
    handle.shutdown().unwrap();
    let (handle, mut client, _) = start_indexed(&prepared);
    assert_eq!(wait_for_index(&mut client).index_version.0, 2);
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// I-22 and the part of E-13 about updates: only the task of a client is a job of its session.
#[test]
fn a_client_controls_only_its_own_tasks() {
    let (prepared, gate) = prepare_index(IndexStep::Commit);
    let (handle, mut client, _) = start_indexed(&prepared);
    wait_for_index(&mut client);
    client
        .subscribe(vec![EventScope::Session, EventScope::Workspace], None)
        .unwrap();
    gate.set(Some(INDEX_THREAD));
    prepared.directory.write("a.md", "# 自动");
    let mut task = None;
    wait_until(|| {
        task = index_status(&mut client).task;
        task.is_some()
    });
    let task = task.unwrap();
    assert_eq!(task.kind, IndexTaskKind::Updating);
    let automatic = task.job_id;
    client
        .subscribe(vec![EventScope::Job(automatic.clone())], None)
        .unwrap();
    for _ in 0..2 {
        let status = client.job_status(automatic.clone());
        assert_eq!(job_error(status), "runtime.job_not_found");
        let cancelled = client.job_cancel(automatic.clone());
        assert_eq!(job_error(cancelled), "runtime.job_not_found");
    }
    assert_eq!(code(&update(&mut client, None)), "index.busy");
    gate.set(None);
    let after = wait_for_index(&mut client);
    assert_eq!(after.index_version.0, 2);
    while let Some(message) = client.poll(Duration::from_millis(20)).unwrap() {
        let ServerMessage::Event(event) = message else {
            panic!("{message:?}");
        };
        assert!(
            !event.topic.as_ref().starts_with("runtime.job."),
            "{event:?}"
        );
    }

    let manual = update(&mut client, None).into_data().unwrap().job_id;
    assert_ne!(manual, automatic);
    wait_until(|| client.job_status(manual.clone()).unwrap().state == JobState::Succeeded);
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// The part of I-07 with an idempotency key.
#[test]
fn a_repeated_request_leads_to_one_task() {
    let (prepared, gate) = prepare_index(IndexStep::Examine);
    let (handle, mut client, _) = start_indexed(&prepared);
    wait_for_index(&mut client);
    client.close().unwrap();
    handle.shutdown().unwrap();
    // The thread does nothing before it has read the whole file.
    gate.set(Some(INDEX_THREAD));
    let (handle, mut client, _) = start_indexed(&prepared);
    let first = update(&mut client, Some("key")).into_data().unwrap();
    let again = update(&mut client, Some("key")).into_data().unwrap();
    assert_eq!(first, again);
    assert_eq!(index_status(&mut client).task.unwrap().job_id, first.job_id);
    assert_eq!(code(&update(&mut client, Some("other"))), "index.busy");
    gate.set(None);
    let is_done = |client: &mut EmbeddedClient| {
        client.job_status(first.job_id.clone()).unwrap().state == JobState::Succeeded
    };
    wait_until(|| is_done(&mut client));
    let done = update(&mut client, Some("key")).into_data().unwrap();
    assert_eq!(first, done);
    assert_eq!(wait_for_index(&mut client).index_version.0, 1);
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// E-03 with real tasks: before the reply is read, before the subscription, and after it.
#[test]
fn a_client_learns_the_end_of_its_job_whenever_it_looks() {
    for order in 0..3 {
        let (prepared, gate) = prepare_index(IndexStep::Examine);
        let (handle, mut client, _) = start_indexed(&prepared);
        wait_for_index(&mut client);
        client.close().unwrap();
        handle.shutdown().unwrap();
        prepared.directory.write("a.md", "# 变了");
        gate.set(Some(INDEX_THREAD));
        let (mut handle, mut client, _) = start_indexed(&prepared);
        let request = IndexUpdateRequest::default();
        client
            .request::<IndexUpdatePrimitive>(request, RequestMeta::default())
            .unwrap();
        if order == 0 {
            gate.set(None);
            // Nobody has read the reply when the new version is there.
            let database = prepared.directory.path().join(".mdctrl/cache/index.db");
            let connection = rusqlite::Connection::open(database).unwrap();
            wait_until(|| {
                let sql = "SELECT value = '2' FROM index_meta WHERE key = 'index_version'";
                let is_done: Result<bool, _> = connection.query_row(sql, [], |row| row.get(0));
                is_done.unwrap_or(false)
            });
        }
        // It comes before everything about the job.
        let response = next_response(&mut client);
        let accepted: Accepted = codec::decode_value(response.reply.data().unwrap()).unwrap();
        let job = accepted.job_id;
        if order == 1 {
            gate.set(None);
            wait_until(|| client.job_status(job.clone()).unwrap().state == JobState::Succeeded);
        }
        client
            .subscribe(vec![EventScope::Job(job.clone())], None)
            .unwrap();
        if order == 2 {
            gate.set(None);
        }
        wait_until(|| client.job_status(job.clone()).unwrap().state == JobState::Succeeded);
        let info = client.job_status(job.clone()).unwrap();
        let result: IndexJobResult = codec::decode_value(info.result.as_ref().unwrap()).unwrap();
        assert_eq!((result.updated, result.skipped, result.errors), (1, 1, 0));
        assert_eq!(
            (result.state, result.index_version.0),
            (IndexState::Ready, 2)
        );
        let mut ends = 0;
        while let Some(message) = client.poll(Duration::from_millis(20)).unwrap() {
            let ServerMessage::Event(event) = message else {
                panic!("{message:?}");
            };
            assert_eq!(event.scope, EventScope::Job(job.clone()));
            assert_eq!(ends, 0, "{event:?}");
            ends += usize::from(event.topic == topics::JOB_COMPLETED);
        }
        assert!(ends == 1 || order < 2, "{order}");
        assert!(handle.running_mut().is_some());
        client.close().unwrap();
        handle.shutdown().unwrap();
    }
}

/// The second part of E-15: a client that has missed events finds out what is true.
#[test]
fn a_client_that_missed_events_recovers() {
    let (mut prepared, gate) = prepare_index(IndexStep::Commit);
    let scan = Arc::new(Gate::default());
    prepared.host.fs = gated(&scan);
    let names: Vec<_> = (0..10).map(|number| format!("d{number}.md")).collect();
    for name in &names {
        prepared.directory.write(name, "# 从前");
    }
    let (handle, mut client, _) = start_indexed(&prepared);
    wait_for_index(&mut client);
    client.close().unwrap();
    handle.shutdown().unwrap();
    prepared.directory.write("b.md", "# 任务");

    // The request has to be first, or the server begins an update of its own after the scan.
    scan.set(Some("mdctrl-scan"));
    gate.set(Some(INDEX_THREAD));
    let limits = RuntimeLimits {
        max_event_queue: 8,
        ..LIMITS
    };
    let options = prepared.options(StartupMode::Full);
    let started = start_limited(&prepared.host, &options, limits, catalog(), build_services);
    let (handle, mut client, _) = connect(started);
    let job = update(&mut client, None).into_data().unwrap().job_id;
    scan.set(None);
    let document = |name: &String| EventScope::Document(DocumentPath::new(name.clone()).unwrap());
    let mut scopes = vec![
        EventScope::Job(job.clone()),
        EventScope::Session,
        EventScope::Workspace,
    ];
    scopes.extend(names.iter().map(document));
    client.subscribe(scopes, None).unwrap();
    wait_for_scan(&mut client);
    while client.poll(Duration::from_millis(100)).unwrap().is_some() {}

    gate.set(None);
    wait_until(|| client.job_status(job.clone()).unwrap().state == JobState::Succeeded);
    for name in &names {
        prepared.directory.write(name, "# 现在");
        let request = DocumentOutlineRequest {
            path: DocumentPath::new(name.clone()).unwrap(),
        };
        wait_until(|| {
            let reply = ask::<DocumentOutlinePrimitive>(&mut client, request.clone());
            reply.into_data().unwrap().nodes[0].title == "现在"
        });
    }

    let event = next_event(&mut client);
    assert_eq!(event.topic, topics::RESYNC_REQUIRED);
    let missed: ResyncRequired = codec::decode_value(&event.payload).unwrap();
    assert!(missed.scopes.contains(&EventScope::Job(job.clone())));
    let mut rest = Vec::new();
    while let Some(message) = client.poll(Duration::from_millis(700)).unwrap() {
        let ServerMessage::Event(event) = message else {
            panic!("{message:?}");
        };
        assert_ne!(event.topic, topics::RESYNC_REQUIRED);
        rest.push(event.scope);
    }
    // Whatever was not missed has arrived.
    for name in &names {
        let scope = document(name);
        assert!(missed.scopes.contains(&scope) || rest.contains(&scope));
    }
    assert_eq!(client.job_status(job).unwrap().state, JobState::Succeeded);

    let status = wait_for_index(&mut client);
    assert_eq!(status.documents, 12);
    let reply = ask::<DocumentListPrimitive>(&mut client, list(None, page(0, 100)));
    let documents = reply.into_data().unwrap().documents;
    assert_eq!(documents.len(), 12);
    let current = documents
        .iter()
        .filter(|document| document.title.as_deref() == Some("现在"));
    assert_eq!(current.count(), 10);
    let found = search(&mut client, "现在");
    assert_eq!(
        (found.hits.len(), found.index_version),
        (10, status.index_version)
    );
    assert!(search(&mut client, "从前").hits.is_empty());
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// The part of E-17 with a real change between the search and the question about the state.
#[test]
fn a_client_finds_out_that_its_hits_are_not_the_latest() {
    let (prepared, gate) = prepare_index(IndexStep::Commit);
    prepared.directory.write("a.md", "检索");
    let (handle, mut client, _) = start_indexed(&prepared);
    wait_for_index(&mut client);
    gate.set(Some(INDEX_THREAD));
    prepared.directory.write("b.md", "检索");
    wait_until(|| index_status(&mut client).state == IndexState::Stale);
    let old = search(&mut client, "检索");
    assert_eq!(old.hits.len(), 1);
    gate.set(None);
    let ready = wait_for_index(&mut client);
    assert!(ready.index_version > old.index_version);
    let new = search(&mut client, "检索");
    assert!(new.index_version >= ready.index_version);
    assert_eq!(new.hits.len(), 2);
    client.close().unwrap();
    handle.shutdown().unwrap();
}

/// A-17 and the first half of A-18.
#[test]
fn an_inspection_keeps_every_state_as_it_is() {
    let states: [(&[&str], IndexState); 5] = [
        (&[], IndexState::Missing),
        (&["cache/index.db"], IndexState::Error),
        (
            &["cache/index.switch.json", "cache/tmp/index-1.db"],
            IndexState::Missing,
        ),
        // Nothing may open these files.
        (&["history.db", "history.db-wal"], IndexState::Missing),
        (&["history/lagged"], IndexState::Stale),
    ];
    for (files, expected) in states {
        let prepared = Prepared::new(Arc::new(RealFs));
        if expected == IndexState::Stale {
            let options = prepared.options(StartupMode::Full);
            let started = start_with(&prepared.host, &options, catalog(), build_services);
            let (handle, mut client, _) = connect(started);
            wait_until(|| {
                let reply = ask::<IndexStatusPrimitive>(&mut client, IndexStatusRequest {});
                reply.into_data().unwrap().state == IndexState::Ready
            });
            client.close().unwrap();
            handle.shutdown().unwrap();
        }
        for name in files {
            let name = format!(".mdctrl/{name}");
            prepared.directory.write(&name, "damaged");
        }
        let root = prepared.directory.path();
        // SQLite may leave these after reading.
        let is_kept = |path: &Path| {
            let name = path.to_string_lossy();
            !name.ends_with("index.db-shm") && !name.ends_with("index.db-wal")
        };
        let kept = || {
            let mut found = contents(root);
            found.retain(|path, _| is_kept(path));
            found
        };
        let before = kept();
        let options = prepared.options(StartupMode::Inspect);
        let catalog = build_catalog(StartupMode::Inspect).unwrap();
        let started = start_with(&prepared.host, &options, catalog, build_services);
        let (handle, mut client, welcome) = connect(started);
        assert_eq!(welcome.primitives.len(), 11);
        wait_for_scan(&mut client);
        let reply = ask::<WorkspaceStatusPrimitive>(&mut client, WorkspaceStatusRequest {});
        let status = reply.into_data().unwrap();
        assert_eq!(status.state, WorkspaceState::Ready);
        assert_eq!(status.scan_summary.documents, 2);
        assert_eq!(status.lock.unwrap().pid, std::process::id());
        let reply = ask::<IndexStatusPrimitive>(&mut client, IndexStatusRequest {});
        let index = reply.into_data().unwrap();
        assert_eq!((index.state, index.task), (expected, None), "{files:?}");
        let is_readable = expected == IndexState::Stale;
        let documents = if is_readable { 2 } else { 0 };
        assert_eq!(
            (index.index_version.0, index.documents),
            (u64::from(is_readable), documents)
        );
        assert_eq!(index.last_error.is_some(), expected == IndexState::Error);

        request_everything(&mut client);
        let mut unsupported = 0;
        for _ in 0..12 {
            let reply = next_response(&mut client).reply;
            let code = reply.error().map(|error| error.code.to_string());
            unsupported += usize::from(code.as_deref() == Some("protocol.unsupported_primitive"));
        }
        assert_eq!(unsupported, 10);
        client.close().unwrap();
        handle.shutdown().unwrap();
        assert_eq!(kept(), before, "{files:?}");
    }
}

/// Writes the fixed corpus into a workspace and removes the documents of [`Prepared`].
pub(super) fn export_corpus(root: &Path) {
    for name in ["a.md", "b.md"] {
        std::fs::remove_file(root.join(name)).unwrap();
    }
    let archive = root.join("corpus.tar");
    // An export from a subdirectory would contain only that directory.
    let repository = concat!(env!("CARGO_MANIFEST_DIR"), "/../..");
    let exported = Command::new("git")
        .args(["-C", repository, "archive", "--format=tar", "-o"])
        .arg(&archive)
        .arg("ef59ab8")
        .output();
    assert!(exported.unwrap().status.success(), "git cannot export");
    let unpacked = Command::new("tar")
        .current_dir(root)
        .args(["-xf", "corpus.tar"])
        .status();
    assert!(unpacked.unwrap().success());
}

/// The corpus that later tasks search. Ignored instead of passing unnoticed where the commit is
/// missing, as in the shallow clone of the CI.
#[test]
#[ignore = "needs a clone that has the commit ef59ab8"]
fn the_fixed_corpus_is_listed_completely() {
    let prepared = Prepared::new(Arc::new(RealFs));
    export_corpus(prepared.directory.path());
    let options = prepared.options(StartupMode::Full);
    let began = Instant::now();
    let started = start_with(&prepared.host, &options, catalog(), build_services);
    let (handle, mut client, _) = connect(started);
    let ready = began.elapsed();
    wait_for_scan(&mut client);
    println!("ready after {ready:?}, listed after {:?}", began.elapsed());
    let reply = ask::<DocumentListPrimitive>(&mut client, list(None, page(0, 1000)));
    let reply = reply.into_data().unwrap();
    assert_eq!(reply.documents.len(), 69);
    let sizes = reply.documents.iter().map(|document| document.size);
    let total: u64 = sizes.map(|size| size.unwrap_or(ByteSize(0)).0).sum();
    assert_eq!(total, 947_295);
    client.close().unwrap();
    handle.shutdown().unwrap();
}
