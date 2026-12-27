//! Scans, the document list and the status with the real workspace and document services.
//!
//! The dispatcher is driven step by step on the test thread, with a manual clock.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant, SystemTime};

use mdctrl_core::Bus;
use mdctrl_protocol::domain::document::{
    self as document_domain, DocumentChangedEvent, DocumentLifecycleState, DocumentListPrimitive,
    DocumentListReply, DocumentListRequest, DocumentMetadata, DocumentMetadataPrimitive,
    DocumentMetadataRequest, DocumentOutline, DocumentOutlinePrimitive, DocumentOutlineRequest,
    DocumentState, DocumentSummary, DocumentViewPrimitive,
};
use mdctrl_protocol::domain::history::{self as history_domain, HistoryChangedEvent};
use mdctrl_protocol::domain::index::{
    self as index_domain, IndexJobResult, IndexRebuildPrimitive, IndexRebuildRequest, IndexState,
    IndexStatusPrimitive, IndexUpdatePrimitive, IndexUpdateRequest,
};
use mdctrl_protocol::domain::workspace::{
    self as workspace_domain, ScanState, WorkspaceScanUpdatedEvent, WorkspaceStatus,
    WorkspaceStatusPrimitive, WorkspaceStatusRequest,
};
use mdctrl_protocol::{
    ByteSize, CoverageReason, DocumentPath, EventScope, JobId, PageRequest, Primitive,
    PrimitiveRegistry, Reply, Timestamp, Value, WireRequest, codec, runtime,
};

use super::catalog::{build_catalog, register_services};
use super::options::{InitOptions, ServerOptions, StartupMode};
use super::runtime::{QueryJob, Runtime, RuntimeState, ServiceLinks};
use super::services::build_services;
use super::start::{LIMITS, ServiceContext, start_with};
use super::subscriptions::{EventOutlet, FollowUpQueue, PathSignals, TimerQueue};
use super::threads::{Threads, WorkerPool};
use crate::dispatch::testing::{JobCall, Recorder, TestCore, context, wire_request};
use crate::dispatch::{
    CancelToken, CoreMessage, DispatchContext, JobOutcome, JobTicket, ServerCore, ServerEvent,
    WorkerMessage,
};
use crate::history::HistoryPlace;
use crate::index::{IndexAccess, IndexHandle, IndexPlace};
use crate::logging::Log;
use crate::model::parse_document;
use crate::util::testing::TempDir;
use crate::util::{Clock, IdSource, ManualClock, to_timestamp};
use crate::workspace::testing::{Access, Fs, HookedFs, RealFs, isolated};
use crate::workspace::watch_testing::silent;
use crate::workspace::{
    Host, Reconcile, SharedState, WatchHost, WorkspaceLock, WorkspaceState, initialize, open,
};
use crate::{document, history, index, workspace};

const WINDOW: Duration = Duration::from_millis(250);

pub(super) fn init(directory: &TempDir) {
    let options = InitOptions {
        root_hint: None,
        cwd: directory.path().to_path_buf(),
    };
    initialize(&Host::default(), &options).unwrap();
}

/// Everything that a server for clients offers.
pub(super) fn catalog() -> PrimitiveRegistry {
    build_catalog(StartupMode::Full).unwrap()
}

fn catalog_without_index() -> PrimitiveRegistry {
    let mut catalog = PrimitiveRegistry::new();
    let finished = [
        WorkspaceStatusPrimitive::descriptor(),
        DocumentListPrimitive::descriptor(),
        DocumentMetadataPrimitive::descriptor(),
        DocumentOutlinePrimitive::descriptor(),
        DocumentViewPrimitive::descriptor(),
        IndexStatusPrimitive::descriptor(),
    ];
    for descriptor in runtime::descriptors().iter().copied().chain(finished) {
        catalog.register(descriptor.clone()).unwrap();
    }
    catalog
}

fn page(offset: u32, limit: u32) -> PageRequest {
    PageRequest { offset, limit }
}

pub(super) fn value<P: Primitive>(reply: &Reply<Value>) -> P::Reply {
    assert!(reply.error().is_none(), "{:?}", reply.error());
    codec::decode_value(reply.data().unwrap()).unwrap()
}

/// Reply value, or the code of the error and its reason.
pub(super) fn result<P: Primitive>(reply: &Reply<Value>) -> Result<P::Reply, String> {
    let Some(error) = reply.error() else {
        return Ok(value::<P>(reply));
    };
    let reason = match &error.details {
        Some(Value::Object(details)) => details.get("reason"),
        _ => None,
    };
    Err(match reason {
        Some(Value::String(reason)) => format!("{} {reason}", error.code),
        _ => error.code.to_string(),
    })
}

pub(super) fn path(name: &str) -> DocumentPath {
    DocumentPath::new(name).unwrap()
}

fn outline_request(name: &str) -> DocumentOutlineRequest {
    DocumentOutlineRequest { path: path(name) }
}

/// Job that a test has asked for.
pub(super) struct TestJob {
    pub(super) job_id: JobId,
    pub(super) cancel: CancelToken,
    pub(super) calls: Recorder<JobCall>,
    pub(super) reply: Recorder<Reply<Value>>,
}

impl TestJob {
    /// Result of a job that has succeeded.
    pub(super) fn result(outcome: JobOutcome) -> IndexJobResult {
        match outcome {
            JobOutcome::Succeeded(value) => codec::decode_value(&value).unwrap(),
            other => panic!("{other:?}"),
        }
    }
}

pub(super) struct Fixture {
    pub(super) directory: TempDir,
    pub(super) clock: Arc<ManualClock>,
    runtime: Runtime,
    core: ServerCore,
    pub(super) inbox: Receiver<CoreMessage>,
    pub(super) state: SharedState,
    pub(super) links: ServiceLinks,
    pub(super) events: Recorder<ServerEvent>,
    ids: Arc<IdSource>,
    threads: Threads,
    lock: WorkspaceLock,
    /// Missing without an index thread.
    pub(super) index: Option<IndexHandle>,
    /// Waits for the reports of the index thread.
    fence: Option<Box<dyn Fn()>>,
}

impl Fixture {
    /// Starts the services. The first scan is running, but none of its results are handled.
    pub(super) fn start(directory: TempDir) -> Self {
        Self::start_on(directory, Arc::new(RealFs))
    }

    pub(super) fn start_on(directory: TempDir, fs: Arc<dyn Fs>) -> Self {
        let host = Host {
            fs,
            ..Host::default()
        };
        Self::start_with(directory, host)
    }

    /// Starts with this file system and parser. The index is only looked at, so that nothing but
    /// the test asks for documents.
    pub(super) fn start_with(directory: TempDir, host: Host) -> Self {
        Self::start_watched(directory, host, silent())
    }

    /// Starts with a watcher. The others never report a change.
    pub(super) fn start_watched(directory: TempDir, host: Host, watch: WatchHost) -> Self {
        Self::start_index(directory, Host { watch, ..host }, IndexPlace::inspect)
    }

    /// Starts with an index that is kept up to date. Nothing but the scans reports changes.
    pub(super) fn start_indexed(directory: TempDir, host: Host) -> Self {
        Self::start_followed(directory, host, silent())
    }

    /// Same where readers and the writer of the database exclude each other.
    pub(super) fn start_exclusive(directory: TempDir, host: Host) -> Self {
        let host = Host {
            watch: silent(),
            ..host
        };
        Self::start_index(directory, host, |place| {
            IndexPlace::open(place.without_shared_memory())
        })
    }

    /// Same with a watcher.
    pub(super) fn start_followed(directory: TempDir, host: Host, watch: WatchHost) -> Self {
        Self::start_index(directory, Host { watch, ..host }, IndexPlace::open)
    }

    fn start_index(
        directory: TempDir,
        host: Host,
        open_index: impl FnOnce(IndexPlace) -> IndexAccess,
    ) -> Self {
        let now = to_timestamp(SystemTime::now()).unix_millis().unwrap();
        let clock = Arc::new(ManualClock::new(now));
        let host = Host {
            clock: Arc::<ManualClock>::clone(&clock),
            ..host
        };
        let (lock, opened) = open(&host, directory.path(), StartupMode::Full).unwrap();
        let index = open_index(IndexPlace::new(
            &host,
            &opened.anchor,
            &opened.config.active().effective.index,
        ));
        let catalog = match &index {
            IndexAccess::Full(..) => catalog(),
            IndexAccess::Inspect(_) => catalog_without_index(),
        };
        let mut setup = TestCore::setup(StartupMode::Full, 1024);
        setup.catalog = catalog.clone();
        let (core, inbox) = ServerCore::new(setup);
        let threads = Threads::default();
        let links = ServiceLinks {
            follow_ups: FollowUpQueue::new(8, || Box::new(Reconcile)),
            timers: TimerQueue::default(),
            signals: PathSignals::default(),
            events: EventOutlet::new(Log::default()),
        };
        let events = Recorder::default();
        links.events.attach(Box::new(events.clone()));
        let place = HistoryPlace::new(&host, &opened.anchor, opened.workspace.id());
        let database = place.open().unwrap();
        let ids = Arc::new(IdSource::default());
        let mut context = ServiceContext {
            mode: StartupMode::Full,
            history: Some((place, database)),
            index: Some(index),
            ids: Arc::clone(&ids),
            lock: opened.server_file.lock_info(),
            host,
            workspace: opened.workspace,
            display_name: opened.display_name,
            config: opened.config,
            anchor: opened.anchor,
            links: links.clone(),
            threads: threads.clone(),
            inbox: core.worker_inbox(),
        };
        let state = workspace::start(&mut context).unwrap();
        let index = index::start(&mut context, &state).unwrap();
        let handle = index.handle.clone();
        let fence = index.fence();
        let mut services = vec![
            workspace::service(&context, &state),
            document::service(&context, &state, &LIMITS, handle.clone()),
            history::service(&context, &state),
            index::service(index),
        ];
        if let Some(handle) = &handle {
            let handle = handle.clone();
            services.push(index::search_service(&context, handle, LIMITS.max_results));
        }
        let mut bus = Bus::default();
        let routes = register_services(&mut bus, services, &catalog).unwrap();
        let queries =
            WorkerPool::start(&threads, "query", 1, 1, &core.worker_inbox(), QueryJob::run);
        let runtime = Runtime {
            bus,
            routes,
            links: links.clone(),
            queries: queries.unwrap(),
            max_message_bytes: ByteSize(4 << 20),
            clock: Arc::<ManualClock>::clone(&clock),
            log: Log::default(),
            state: RuntimeState::default(),
        };
        Self {
            directory,
            clock,
            runtime,
            core,
            inbox,
            state,
            links,
            events,
            ids,
            threads,
            lock,
            index: handle,
            fence,
        }
    }

    /// Ends the server like a shutdown does and returns the workspace.
    pub(super) fn stop(self) -> TempDir {
        // The last clones of the services go first.
        drop((self.state, self.runtime, self.inbox, self.index));
        let outcome = self.threads.wait(Instant::now() + Duration::from_secs(20));
        assert!(outcome.stuck.is_empty() && outcome.panicked.is_empty());
        drop(self.lock);
        self.directory
    }

    /// Handles messages until the index is built or could not be, and returns this event.
    pub(super) fn finish_index(&mut self) -> ServerEvent {
        loop {
            let topics = [index_domain::topics::UPDATED, index_domain::topics::FAILED];
            let mut events = self.events.take().into_iter();
            if let Some(event) = events.find(|event| topics.contains(&event.topic)) {
                return event;
            }
            let message = self.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
            self.runtime.handle(message);
            self.runtime.advance();
        }
    }

    /// Handles messages until the workspace rests and the index matches it, and lets the short
    /// timers end meanwhile. Afterwards all events about that were recorded.
    pub(super) fn rest(&mut self) {
        loop {
            self.rest_until(|fixture| {
                let status = fixture.index.as_ref().unwrap().status();
                fixture.state.borrow().is_idle()
                    && status.state == IndexState::Ready
                    && status.task.is_none()
            });
            self.fence.as_ref().unwrap()();
            let messages: Vec<_> = self.inbox.try_iter().collect();
            if messages.is_empty() {
                return;
            }
            for message in messages {
                self.handle(message);
            }
        }
    }

    /// Same for any state.
    pub(super) fn rest_until(&mut self, is_reached: impl Fn(&Self) -> bool) {
        let limit = Instant::now() + Duration::from_secs(20);
        self.runtime.advance();
        while !is_reached(self) {
            assert!(Instant::now() < limit, "the index does not rest");
            if let Ok(message) = self.inbox.recv_timeout(Duration::from_millis(5)) {
                self.handle(message);
                continue;
            }
            let now = self.clock.instant();
            let next = self.links.timers.next();
            if let Some(at) = next.filter(|at| *at <= now + Duration::from_secs(1)) {
                self.clock.advance(at.saturating_duration_since(now));
                self.runtime.advance();
            }
        }
    }

    /// Asks for an update like a client does, and handles nothing.
    pub(super) fn send_update(&self, paths: Option<&[&str]>) -> TestJob {
        let paths = paths.map(|paths| paths.iter().map(|name| path(name)).collect());
        self.send_job::<IndexUpdatePrimitive>(IndexUpdateRequest { paths })
    }

    /// Same for a rebuild.
    pub(super) fn send_rebuild(&self) -> TestJob {
        self.send_job::<IndexRebuildPrimitive>(IndexRebuildRequest {})
    }

    fn send_job<P: Primitive>(&self, payload: P::Request) -> TestJob {
        let job = TestJob {
            job_id: self.ids.next_job_id(),
            cancel: CancelToken::default(),
            calls: Recorder::default(),
            reply: Recorder::default(),
        };
        let ticket = JobTicket {
            job_id: job.job_id.clone(),
            cancel: job.cancel.clone(),
            sink: Arc::new(job.calls.clone()),
        };
        let context = DispatchContext {
            deadline: self.clock.instant() + Duration::from_secs(30),
            ..context("r-1", Some(ticket))
        };
        let request = wire_request::<P>("r-1", payload);
        let sink = Box::new(job.reply.clone());
        self.core.dispatch(request, context, sink).unwrap();
        job
    }

    /// Same, and waits until it is accepted.
    pub(super) fn begin_update(&mut self, paths: Option<&[&str]>) -> TestJob {
        let job = self.send_update(paths);
        let reply = self.wait_for(&job.reply);
        let accepted = value::<IndexUpdatePrimitive>(&reply);
        assert_eq!(accepted.job_id, job.job_id);
        job
    }

    /// Same for a rebuild.
    pub(super) fn begin_rebuild(&mut self) -> TestJob {
        let job = self.send_rebuild();
        let reply = self.wait_for(&job.reply);
        let accepted = value::<IndexRebuildPrimitive>(&reply);
        assert_eq!(accepted.job_id, job.job_id);
        job
    }

    /// Handles messages until the job has ended, and returns its end and what came before.
    pub(super) fn finish_job(&mut self, job: &TestJob) -> (JobOutcome, Vec<JobCall>) {
        let mut calls = Vec::new();
        let limit = Instant::now() + Duration::from_secs(20);
        loop {
            calls.extend(job.calls.take());
            if let Some(JobCall::Finish(outcome)) = calls.last().cloned() {
                calls.pop();
                return (outcome, calls);
            }
            assert!(
                Instant::now() < limit,
                "the job does not end: {:?}, next timer {:?} at {:?}, idle {}, scan {:?}, calls {calls:?}",
                self.index.as_ref().unwrap().status(),
                self.links.timers.next(),
                self.clock.instant(),
                self.state.borrow().is_idle(),
                self.state.borrow().snapshot().progress,
            );
            if let Ok(message) = self.inbox.recv_timeout(Duration::from_millis(5)) {
                self.handle(message);
            }
        }
    }

    /// Updates the index and returns the result. Waits for a task of the server.
    pub(super) fn update(&mut self, paths: Option<&[&str]>) -> IndexJobResult {
        loop {
            let job = self.send_update(paths);
            let reply = self.wait_for(&job.reply);
            if let Err(code) = result::<IndexUpdatePrimitive>(&reply) {
                assert_eq!(code, "index.busy");
                continue;
            }
            return TestJob::result(self.finish_job(&job).0);
        }
    }

    /// Runs what is due.
    pub(super) fn advance(&mut self) {
        self.runtime.advance();
    }

    /// Returns whether nothing was sent since the last call.
    pub(super) fn events_are_empty(&self) -> bool {
        self.events.take().is_empty()
    }

    /// Events of `history.changed` since the last call, as path and reason. Drops the others.
    pub(super) fn history_changes(&self) -> Vec<String> {
        let events = self.events.take().into_iter();
        let changes = events.filter(|event| event.topic == history_domain::topics::CHANGED);
        changes
            .map(|event| {
                assert_eq!(event.scope, EventScope::Workspace);
                let change: HistoryChangedEvent = codec::decode_value(&event.payload).unwrap();
                assert!(change.node_id.is_some());
                format!("{} {:?}", change.path.unwrap(), change.reason)
            })
            .collect()
    }

    /// Workspace with these empty documents.
    pub(super) fn with(names: &[&str]) -> Self {
        let directory = TempDir::new();
        init(&directory);
        for name in names {
            directory.write(name, "");
        }
        let mut fixture = Self::start(directory);
        fixture.settle();
        fixture.events.take();
        fixture
    }

    /// Handles messages until no scan and no read is left, then ends the merge window.
    pub(super) fn settle(&mut self) {
        self.drain();
        self.clock.advance(WINDOW);
        self.runtime.advance();
    }

    /// Same without the end of the window.
    pub(super) fn drain(&mut self) {
        self.runtime.advance();
        while !self.state.borrow().is_idle() {
            if self
                .links
                .timers
                .next()
                .is_some_and(|at| at <= self.clock.instant())
            {
                self.runtime.advance();
                continue;
            }
            match self.inbox.recv_timeout(Duration::from_secs(20)) {
                Ok(message) => self.runtime.handle(message),
                Err(RecvTimeoutError::Timeout) => panic!("the scan does not end"),
                Err(RecvTimeoutError::Disconnected) => panic!("the workers are gone"),
            }
            self.runtime.advance();
        }
    }

    /// Handles messages until the state is as expected, without what is due afterwards.
    pub(super) fn run_until(&mut self, is_reached: impl Fn(&WorkspaceState) -> bool) {
        loop {
            self.runtime.advance();
            let message = self.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
            self.runtime.handle(message);
            if is_reached(&self.state.borrow()) {
                return;
            }
        }
    }

    /// Returns whether the status warns that the history is behind.
    pub(super) fn is_history_behind(&mut self) -> bool {
        let reply = self.ask::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {});
        assert!(reply.is_ok());
        let codes: Vec<_> = reply.warnings().iter().map(|found| &found.code).collect();
        assert!(codes.is_empty() || codes == [&history_domain::warnings::LAGGED]);
        !codes.is_empty()
    }

    pub(super) fn reconcile(&mut self) {
        // Longer than the resolution of file times that the scan allows for.
        self.clock.advance(Duration::from_secs(10));
        self.links.follow_ups.push(Reconcile);
        self.settle();
    }

    /// Sends a request and handles nothing.
    pub(super) fn send<P: Primitive>(
        &self,
        payload: P::Request,
        limit: Duration,
    ) -> Recorder<Reply<Value>> {
        self.send_wire(wire_request::<P>("r-1", payload), limit)
    }

    pub(super) fn send_wire(
        &self,
        request: WireRequest,
        limit: Duration,
    ) -> Recorder<Reply<Value>> {
        let replies = Recorder::default();
        let context = DispatchContext {
            deadline: self.clock.instant() + limit,
            ..context("r-1", None)
        };
        let sink = Box::new(replies.clone());
        self.core.dispatch(request, context, sink).unwrap();
        replies
    }

    pub(super) fn handle(&mut self, message: CoreMessage) {
        self.runtime.handle(message);
        self.runtime.advance();
    }

    pub(super) fn wait_for(&mut self, replies: &Recorder<Reply<Value>>) -> Reply<Value> {
        loop {
            if let Some(reply) = replies.take().pop() {
                return reply;
            }
            let message = self.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
            self.runtime.handle(message);
            self.runtime.advance();
        }
    }

    pub(super) fn ask<P: Primitive>(&mut self, payload: P::Request) -> Reply<Value> {
        let replies = self.send::<P>(payload, Duration::from_secs(30));
        self.wait_for(&replies)
    }

    pub(super) fn metadata(&mut self, name: &str) -> Result<DocumentMetadata, String> {
        let request = DocumentMetadataRequest { path: path(name) };
        result::<DocumentMetadataPrimitive>(&self.ask::<DocumentMetadataPrimitive>(request))
    }

    pub(super) fn outline(&mut self, name: &str) -> Result<DocumentOutline, String> {
        let request = outline_request(name);
        result::<DocumentOutlinePrimitive>(&self.ask::<DocumentOutlinePrimitive>(request))
    }

    /// Changes of documents since the last call, as path and reason.
    pub(super) fn changes(&self) -> Vec<String> {
        let events = self.events.take().into_iter();
        let changes = events.filter(|event| event.topic == document_domain::topics::CHANGED);
        changes
            .map(|event| {
                let change: DocumentChangedEvent = codec::decode_value(&event.payload).unwrap();
                assert_eq!(event.scope, EventScope::Document(change.path.clone()));
                format!("{} {:?}", change.path, change.reason)
            })
            .collect()
    }

    fn list_page(&mut self, prefix: Option<&str>, page: PageRequest) -> DocumentListReply {
        let prefix = prefix.map(str::to_owned);
        let reply = self.ask::<DocumentListPrimitive>(DocumentListRequest { prefix, page });
        value::<DocumentListPrimitive>(&reply)
    }

    pub(super) fn list(&mut self) -> DocumentListReply {
        self.list_page(None, page(0, 1000))
    }

    pub(super) fn names(&mut self) -> Vec<String> {
        names(&self.list())
    }

    pub(super) fn find(&mut self, name: &str) -> DocumentSummary {
        let listed = self.list().documents.into_iter();
        let mut found = listed.filter(|document| document.path.as_str() == name);
        found
            .next()
            .unwrap_or_else(|| panic!("{name} is not listed"))
    }

    pub(super) fn status(&mut self) -> WorkspaceStatus {
        let reply = self.ask::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {});
        value::<WorkspaceStatusPrimitive>(&reply)
    }

    pub(super) fn scan_events(&self) -> Vec<WorkspaceScanUpdatedEvent> {
        let events = self.events.take().into_iter();
        let events = events.filter(|event| {
            event.topic != document_domain::topics::CHANGED
                && event.topic != history_domain::topics::CHANGED
        });
        let events = events.map(|event| {
            assert_eq!(event.topic, workspace_domain::topics::SCAN_UPDATED);
            assert_eq!(event.scope, EventScope::Workspace);
            codec::decode_value(&event.payload).unwrap()
        });
        events.collect()
    }

    pub(super) fn path(&self, name: &str) -> PathBuf {
        self.directory.path().join(name)
    }
}

pub(super) fn names(reply: &DocumentListReply) -> Vec<String> {
    let documents = reply.documents.iter();
    documents.map(|found| found.path.to_string()).collect()
}

// Listing.

#[test]
fn the_first_scan_publishes_every_document_and_one_event() {
    let directory = TempDir::new();
    init(&directory);
    directory.write("docs/a.md", "# A");
    directory.write("bad.md", [0xff]);
    let gate = Arc::new(Gate::default());
    gate.set(Some("mdctrl-scan"));
    let mut fixture = Fixture::start_on(directory, gated(&gate));
    let before = fixture.list();
    assert!(before.documents.is_empty() && !before.scan_complete);
    let status = fixture.status();
    assert_eq!(status.scan_summary.state, ScanState::Scanning);

    gate.set(None);
    fixture.settle();
    let after = fixture.list();
    assert!(after.scan_complete);
    assert_eq!(names(&after), ["bad.md", "docs/a.md"]);
    let [bad, good] = &after.documents[..] else {
        panic!("expected two documents");
    };
    assert_eq!((bad.state, bad.size), (DocumentState::Unreadable, None));
    assert!(bad.version.is_none());
    assert_eq!(
        (good.state, good.size),
        (DocumentState::Present, Some(ByteSize(3)))
    );
    assert_eq!(good.version.as_ref().unwrap().revision.0, 1);
    assert_eq!(good.title.as_deref(), Some("A"));

    let events = fixture.scan_events();
    let last = events.last().unwrap();
    assert!(last.complete);
    assert_eq!(
        (last.documents, &last.updated_at),
        (2, &after.scan_updated_at)
    );
    let status = fixture.status();
    assert_eq!(status.scan_summary.state, ScanState::Ready);
    assert_eq!(status.scan_summary.documents, 2);
    assert_eq!(status.scan_summary.updated_at, after.scan_updated_at);
    assert_eq!(status.config_summary.sections, ["workspace"]);
    assert_eq!(status.lock.unwrap().pid, std::process::id());
}

#[test]
fn pages_are_stable_and_complete() {
    let mut expected: Vec<_> = (0..25)
        .map(|number| format!("docs/{number:02}.md"))
        .collect();
    expected.extend(["docs-old/a.md", "docs.md", "中文/说明.md", "Z.md"].map(String::from));
    let owned: Vec<_> = expected.iter().map(String::as_str).collect();
    let mut fixture = Fixture::with(&owned);
    expected.sort();

    let mut collected = Vec::new();
    loop {
        let reply = fixture.list_page(None, page(u32::try_from(collected.len()).unwrap(), 7));
        assert_eq!(reply.page.total, Some(29));
        collected.extend(names(&reply));
        if !reply.page.truncated {
            break;
        }
        assert_eq!(reply.documents.len(), 7);
    }
    assert_eq!(collected, expected);

    let mut count = |prefix: &str| {
        let reply = fixture.list_page(Some(prefix), page(0, 1000));
        assert_eq!(reply.page.total, Some(reply.documents.len() as u64));
        reply.documents.len()
    };
    assert_eq!(count(""), 29);
    assert_eq!(count("docs/"), 25);
    assert_eq!(count("docs"), 27);
    assert_eq!(count("docs/1"), 10);
    assert_eq!(count("中"), 1);
    assert_eq!(count("nothing"), 0);

    let empty = fixture.list_page(None, page(0, 0));
    assert!(empty.documents.is_empty() && empty.page.truncated);
    for offset in [29, 1000, u32::MAX] {
        let beyond = fixture.list_page(None, page(offset, 10));
        assert!(beyond.documents.is_empty() && !beyond.page.truncated);
        assert_eq!(beyond.page.total, Some(29));
    }
}

/// W-25. The last timestamp belongs to one list only, and the next run starts again.
#[test]
fn a_list_without_a_later_time_is_refused_until_the_next_run() {
    const LAST: i64 = 253_402_300_799_999;
    // Reads a new document shortly before the end. Afterwards the clock is back, because there is
    // no time after the last one.
    fn add(fixture: &mut Fixture, name: &str) {
        fixture.directory.write(name, "# New\n");
        fixture.clock.advance(Duration::from_secs(10));
        fixture.clock.set_wall(LAST - 1);
        fixture.links.follow_ups.push(Reconcile);
        fixture.drain();
        fixture.clock.set_wall(LAST - 60_000);
        fixture.settle();
    }
    let millis = |time: &Timestamp| time.unix_millis().unwrap();
    let times = |fixture: &Fixture| -> Vec<_> {
        let events = fixture.scan_events();
        events
            .iter()
            .map(|event| millis(&event.updated_at))
            .collect()
    };
    let code = |fixture: &mut Fixture, offset| {
        let request = DocumentListRequest {
            prefix: None,
            page: page(offset, 2),
        };
        result::<DocumentListPrimitive>(&fixture.ask::<DocumentListPrimitive>(request))
            .map(|reply| names(&reply))
    };

    let mut fixture = Fixture::with(&["a.md", "b.md", "c.md"]);
    add(&mut fixture, "d.md");
    assert_eq!(millis(&fixture.list().scan_updated_at), LAST - 1);
    add(&mut fixture, "e.md");
    let first = fixture.list_page(None, page(0, 2));
    assert_eq!(
        (millis(&first.scan_updated_at), first.page.total),
        (LAST, Some(5))
    );
    assert_eq!(times(&fixture), [LAST - 1, LAST]);

    // Neither the next page nor the first one mixes with the list that cannot be published.
    add(&mut fixture, "f.md");
    for offset in [2, 0] {
        assert_eq!(code(&mut fixture, offset), Err("internal".to_owned()));
    }
    add(&mut fixture, "g.md");
    assert_eq!(code(&mut fixture, 0), Err("internal".to_owned()));
    assert!(times(&fixture).is_empty());
    for name in ["f.md", "g.md"] {
        let found = fixture.metadata(name).unwrap().summary;
        assert_eq!(found.title.as_deref(), Some("New"));
    }
    assert_eq!(millis(&fixture.status().scan_summary.updated_at), LAST);

    let mut fixture = Fixture::start(fixture.stop());
    fixture.settle();
    let first = fixture.list_page(None, page(0, 2));
    assert!(millis(&first.scan_updated_at) < LAST - 60_000);
    let second = fixture.list_page(None, page(2, 5));
    assert_eq!(second.scan_updated_at, first.scan_updated_at);
    let all = [names(&first), names(&second)].concat();
    assert_eq!(
        all,
        ["a.md", "b.md", "c.md", "d.md", "e.md", "f.md", "g.md"]
    );
}

#[test]
fn invalid_requests_are_refused() {
    let mut fixture = Fixture::with(&["a.md"]);
    let mut code = |prefix: Option<&str>, limit| {
        let reply = fixture.ask::<DocumentListPrimitive>(DocumentListRequest {
            prefix: prefix.map(str::to_owned),
            page: page(0, limit),
        });
        let error = reply.error().unwrap();
        let text = serde_json::to_string(&error).unwrap();
        assert!(!text.contains("etc"), "{text}");
        error.code.to_string()
    };
    assert_eq!(code(None, 1001), "protocol.limit_exceeded");
    // The codec does not look at the prefix, so the service has to refuse it.
    for prefix in INVALID_PREFIXES {
        assert_eq!(code(Some(prefix), 10), "path.rejected", "{prefix:?}");
    }
}

const INVALID_PREFIXES: [&str; 8] = ["../a", "/etc", "C:/a", "a//b", ".mdctrl/", "a\0", "//", "/"];

#[test]
fn a_prefix_may_end_inside_a_name() {
    for prefix in INVALID_PREFIXES {
        let report = document::check_prefix(prefix).unwrap_err();
        assert_eq!(
            report.primary().code().as_ref(),
            "path.rejected",
            "{prefix:?}"
        );
    }
    for prefix in ["", "docs", "docs/", "do"] {
        document::check_prefix(prefix).unwrap();
    }
}

// Changes.

#[test]
fn a_scan_finds_new_changed_renamed_and_deleted_documents() {
    let mut fixture = Fixture::with(&["a.md", "b.md", "c.md"]);
    let before = fixture.list();
    fixture.reconcile();
    assert_eq!(fixture.list(), before);
    assert!(fixture.scan_events().is_empty());

    // Another content alone changes the listing but sends no event.
    fixture.directory.write("a.md", "changed");
    fixture.reconcile();
    assert_eq!(fixture.find("a.md").size, Some(ByteSize(7)));
    assert!(fixture.list().scan_updated_at.as_str() > before.scan_updated_at.as_str());
    assert!(fixture.scan_events().is_empty());

    std::fs::rename(fixture.path("b.md"), fixture.path("B.md")).unwrap();
    std::fs::remove_file(fixture.path("c.md")).unwrap();
    fixture.directory.write("new/d.md", "");
    fixture.reconcile();
    assert_eq!(fixture.names(), ["B.md", "a.md", "new/d.md"]);
    let documents: Vec<_> = fixture
        .scan_events()
        .iter()
        .map(|event| event.documents)
        .collect();
    assert_eq!(documents, [3]);

    std::fs::remove_dir_all(fixture.path("new")).unwrap();
    fixture.reconcile();
    assert_eq!(fixture.names(), ["B.md", "a.md"]);

    // A document that is back keeps its history of versions.
    fixture.directory.write("c.md", "");
    fixture.reconcile();
    assert_eq!(
        fixture.find("c.md").version.unwrap().revision,
        before.documents[2].version.as_ref().unwrap().revision
    );
}

#[test]
fn an_excluded_document_leaves_the_list() {
    let mut fixture = Fixture::with(&["a.md", "b.md"]);
    fixture.directory.write(".gitignore", ".mdctrl/\nb.md\n");
    fixture.reconcile();
    assert_eq!(fixture.names(), ["a.md"]);
    assert_eq!(fixture.scan_events().len(), 1);
    fixture.directory.write(".gitignore", ".mdctrl/\n");
    fixture.reconcile();
    assert_eq!(fixture.names(), ["a.md", "b.md"]);
}

#[test]
fn a_lost_root_deletes_nothing() {
    let mut fixture = Fixture::with(&["a.md", "docs/b.md"]);
    let moved = TempDir::new();
    let place = moved.path().join("moved");
    let root = fixture.directory.path().to_path_buf();
    std::fs::rename(&root, &place).unwrap();
    std::fs::create_dir(&root).unwrap();
    fixture.reconcile();
    let list = fixture.list();
    assert_eq!(names(&list), ["a.md", "docs/b.md"]);
    assert!(!list.scan_complete);
    let is_unknown = |found: &DocumentSummary| found.state == DocumentState::Unknown;
    assert!(list.documents.iter().all(is_unknown));
    assert_eq!(fixture.status().scan_summary.state, ScanState::Error);
    assert_eq!(fixture.scan_events().len(), 1);

    std::fs::remove_dir(&root).unwrap();
    std::fs::rename(&place, &root).unwrap();
    fixture.reconcile();
    let list = fixture.list();
    assert!(list.scan_complete);
    assert!(!list.documents.iter().any(is_unknown));
}

#[cfg(unix)]
#[test]
fn a_closed_directory_hides_nothing_and_recovers() {
    use std::os::unix::fs::PermissionsExt;

    for mode in [0, 0o111] {
        let mut fixture = Fixture::with(&["a.md", "closed/b.md", "closed/deep/c.md"]);
        let version = fixture.find("closed/b.md").version;
        let closed = fixture.path("closed");
        let set_mode = |mode| {
            std::fs::set_permissions(&closed, std::fs::Permissions::from_mode(mode)).unwrap();
        };
        set_mode(mode);
        if std::fs::read_dir(&closed).is_ok() {
            // A privileged user can read everything.
            return;
        }
        // Deleted while nobody can see it.
        fixture.reconcile();
        let list = fixture.list();
        let summary = fixture.status().scan_summary;
        set_mode(0o755);
        assert_eq!(names(&list), ["a.md", "closed/b.md", "closed/deep/c.md"]);
        assert!(!list.scan_complete);
        assert_eq!(list.documents[0].state, DocumentState::Present);
        for document in &list.documents[1..] {
            assert_eq!(document.state, DocumentState::Unknown);
        }
        assert_eq!(list.documents[1].version, version);
        assert_eq!(summary.state, ScanState::Incomplete);
        let [region] = &summary.failed_regions[..] else {
            panic!("expected one gap: {summary:?}");
        };
        assert_eq!(region.path.as_str(), "closed");
        assert_eq!(region.reason, CoverageReason::PermissionDenied);

        std::fs::remove_file(fixture.path("closed/b.md")).unwrap();
        fixture.reconcile();
        assert_eq!(fixture.names(), ["a.md", "closed/deep/c.md"]);
        assert_eq!(
            fixture.find("closed/deep/c.md").state,
            DocumentState::Present
        );
        let summary = fixture.status().scan_summary;
        assert!(summary.complete && summary.failed_regions.is_empty());
    }
}

/// Holds threads of the scanner or of the readers at the door.
#[derive(Default)]
pub(super) struct Gate {
    closed: Mutex<Option<&'static str>>,
    changed: Condvar,
}

impl Gate {
    pub fn set(&self, closed: Option<&'static str>) {
        *self.closed.lock().unwrap() = closed;
        self.changed.notify_all();
    }

    pub(super) fn pass(&self) {
        let thread = std::thread::current();
        let is_held = |closed: &mut Option<&str>| {
            closed.is_some_and(|name| thread.name().is_some_and(|found| found.starts_with(name)))
        };
        let limit = Duration::from_secs(20);
        let closed = self.closed.lock().unwrap();
        let waited = self.changed.wait_timeout_while(closed, limit, is_held);
        assert!(!waited.unwrap().1.timed_out());
    }
}

/// Real file system whose reads, and the metadata of a scan, pass the gate.
pub(super) fn gated(gate: &Arc<Gate>) -> Arc<dyn Fs> {
    let gate = Arc::clone(gate);
    HookedFs::shared(move |access, _| {
        if matches!(access, Access::Open | Access::Metadata) {
            gate.pass();
        }
        Ok(())
    })
}

/// A read that started before the document was deleted or excluded must not bring it back.
#[test]
fn late_reads_do_not_undo_a_scan() {
    for is_deleted in [true, false] {
        let gate = Arc::new(Gate::default());
        let directory = TempDir::new();
        init(&directory);
        directory.write("a.md", "");
        let mut fixture = Fixture::start_on(directory, gated(&gate));
        fixture.settle();
        gate.set(Some("mdctrl-io"));
        fixture.directory.write("a.md", "changed");
        fixture.clock.advance(Duration::from_secs(10));
        fixture.links.follow_ups.push(Reconcile);
        fixture.runtime.advance();
        // The scan ends without waiting for documents that were known before.
        while fixture.state.borrow().is_scanning() {
            let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
            fixture.runtime.handle(message);
        }
        if is_deleted {
            std::fs::remove_file(fixture.path("a.md")).unwrap();
        } else {
            fixture.directory.write(".gitignore", ".mdctrl/\na.md\n");
        }
        fixture.links.follow_ups.push(Reconcile);
        fixture.runtime.advance();
        while fixture.state.borrow().is_scanning() {
            let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
            fixture.runtime.handle(message);
        }
        gate.set(None);
        fixture.settle();
        assert_eq!(fixture.names(), [""; 0], "deleted: {is_deleted}");
    }
}

/// The result of a read waits in the queue while the document is deleted.
#[test]
fn results_that_arrive_late_are_checked_again() {
    let mut fixture = Fixture::with(&["a.md"]);
    fixture.directory.write("a.md", "changed");
    fixture.clock.advance(Duration::from_secs(10));
    fixture.links.follow_ups.push(Reconcile);
    fixture.runtime.advance();
    let mut late = None;
    for is_first in [true, false] {
        while fixture.state.borrow().is_scanning() || is_first && late.is_none() {
            let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
            match message {
                CoreMessage::Worker(WorkerMessage::Command(command))
                    if command.name() == "workspace.read_done" =>
                {
                    late = Some(command);
                }
                message => fixture.runtime.handle(message),
            }
        }
        if is_first {
            std::fs::remove_file(fixture.path("a.md")).unwrap();
            fixture.links.follow_ups.push(Reconcile);
            fixture.runtime.advance();
        }
    }
    let late = WorkerMessage::Command(late.unwrap());
    fixture.runtime.handle(CoreMessage::Worker(late));
    fixture.settle();
    assert_eq!(fixture.names(), [""; 0]);
}

#[test]
fn a_file_that_never_rests_is_listed_and_read_later() {
    let is_restless = Arc::new(AtomicBool::new(true));
    let restless = Arc::clone(&is_restless);
    let fs = HookedFs::shared(move |access, path| {
        if access == Access::Open && path.ends_with("a.md") && restless.load(Ordering::Relaxed) {
            let size = std::fs::metadata(path)?.len();
            std::fs::write(path, "x".repeat(usize::try_from(size).unwrap() + 1))?;
        }
        Ok(())
    });
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "");
    let mut fixture = Fixture::start_on(directory, fs);
    for round in 0..2 {
        // The file is new in the first round and comes back in the second one.
        fixture.settle();
        assert_eq!(
            fixture.find("a.md").state,
            DocumentState::Unknown,
            "{round}"
        );
        assert!(fixture.list().scan_complete);
        is_restless.store(false, Ordering::Relaxed);
        fixture.clock.advance(Duration::from_millis(500));
        fixture.settle();
        assert_eq!(
            fixture.find("a.md").state,
            DocumentState::Present,
            "{round}"
        );

        std::fs::remove_file(fixture.path("a.md")).unwrap();
        fixture.reconcile();
        assert_eq!(fixture.names(), [""; 0]);
        is_restless.store(true, Ordering::Relaxed);
        fixture.directory.write("a.md", "");
        fixture.links.follow_ups.push(Reconcile);
    }
}

#[test]
fn requests_for_a_scan_are_merged_while_one_is_running() {
    let gate = Arc::new(Gate::default());
    gate.set(Some("mdctrl-scan"));
    let directory = TempDir::new();
    init(&directory);
    let mut fixture = Fixture::start_on(directory, gated(&gate));
    for _ in 0..5 {
        fixture.links.follow_ups.push(Reconcile);
        fixture.runtime.advance();
    }
    fixture.directory.write("late.md", "");
    gate.set(None);
    fixture.settle();
    assert_eq!(fixture.names(), ["late.md"]);
    assert_eq!(fixture.state.borrow().last_scan_id(), 2);
}

// Metadata and outlines.

/// Workspace with one document that uses everything that metadata and outlines show.
pub(super) fn with_text(text: &str) -> Fixture {
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", text);
    let mut fixture = Fixture::start(directory);
    fixture.settle();
    fixture
}

#[test]
fn metadata_and_outline_belong_to_the_published_version() {
    let text = "---\ntitle: 标题\ntags: [Meine Notiz, design]\nlifecycle: draft\nowner: 张三\n---\n\n\
                # 第一章 e\u{301}\n\ntext\n\n## Part\n";
    let mut fixture = with_text(text);
    let metadata = fixture.metadata("a.md").unwrap();
    let summary = &metadata.summary;
    assert_eq!(summary, &fixture.find("a.md"));
    assert_eq!(summary.title.as_deref(), Some("标题"));
    assert_eq!(summary.tags, ["design", "meine-notiz"]);
    assert_eq!(summary.lifecycle.state, DocumentLifecycleState::Draft);
    assert_eq!(metadata.frontmatter.len(), 4);

    let outline = fixture.outline("a.md").unwrap();
    assert_eq!(Some(&outline.version), summary.version.as_ref());
    let [first, second] = &outline.nodes[..] else {
        panic!("expected two headings: {outline:?}");
    };
    assert_eq!((first.level, second.level), (1, 2));
    assert_eq!(second.title, "Part");
    let ids = [first, second].map(|node| node.block_id.as_ref().unwrap().to_string());
    assert!(ids.iter().all(|id| id.starts_with('b')) && ids[0] != ids[1]);
    // Columns count characters, not bytes.
    let (start, end) = (first.source_span.start(), first.source_span.end());
    assert_eq!((start.line(), start.column()), (8, 1));
    assert_eq!((end.line(), end.column()), (8, 9));

    // The next version replaces everything at once.
    fixture.changes();
    fixture.directory.write("a.md", "# Other\n");
    fixture.reconcile();
    let metadata = fixture.metadata("a.md").unwrap();
    assert_eq!(metadata.summary.title.as_deref(), Some("Other"));
    assert!(metadata.frontmatter.is_empty() && metadata.summary.tags.is_empty());
    assert_eq!(fixture.outline("a.md").unwrap().nodes.len(), 1);
    assert_eq!(fixture.changes(), ["a.md Modified"]);
    assert_eq!(fixture.find("a.md"), metadata.summary);
}

/// D-14.
#[test]
fn contents_beyond_the_limits_are_explained() {
    let directory = TempDir::new();
    init(&directory);
    directory.write("bytes.md", [b'#', b' ', 0xff]);
    directory.write("deep.md", format!("{} text", ">".repeat(129)));
    directory.write("large.md", "x".repeat((8 << 20) + 1));
    directory.write(
        "line.md",
        format!("# Line\n\n```\n{}\n```\n", "x".repeat(70 << 10)),
    );
    directory.write("open.md", "---\ntitle: T\n\n# Open\n");
    let mut fixture = Fixture::start(directory);
    fixture.settle();
    let unreadable = |reason: &str| Err(format!("document.unreadable {reason}"));
    let mut code = |name: &str| fixture.outline(name).map(|outline| outline.nodes.len());
    assert_eq!(code("bytes.md"), unreadable("invalid_utf8"));
    assert_eq!(code("deep.md"), unreadable("parse_limit"));
    assert_eq!(code("large.md"), unreadable("size_limit"));
    assert_eq!((code("line.md"), code("open.md")), (Ok(1), Ok(1)));

    // The content is present, only without metadata.
    let deep = fixture.metadata("deep.md").unwrap();
    assert_eq!(deep.summary.state, DocumentState::Present);
    assert!(deep.summary.version.is_some() && deep.summary.title.is_none());
    assert!(deep.frontmatter.is_empty());
    let large = fixture.metadata("large.md").unwrap().summary;
    assert_eq!((large.state, large.size), (DocumentState::Unreadable, None));
}

/// Host whose parser first asks `hook`.
pub(super) fn with_parser(fs: Arc<dyn Fs>, hook: impl Fn(&str) + Send + Sync + 'static) -> Host {
    Host {
        fs,
        parse: Arc::new(move |text| {
            hook(&text);
            parse_document(text)
        }),
        ..Host::default()
    }
}

/// D-15.
#[test]
fn a_panic_of_the_parser_concerns_one_document() {
    let directory = TempDir::new();
    init(&directory);
    // More failures than there are threads.
    for number in 0..6 {
        directory.write(&format!("bad{number}.md"), format!("panic {number}"));
    }
    directory.write("good.md", "# Good");
    let host = with_parser(Arc::new(RealFs), |text| assert!(!text.starts_with("panic")));
    let mut fixture = Fixture::start_with(directory, host);
    fixture.settle();
    assert!(fixture.list().scan_complete);
    for number in 0..6 {
        let name = format!("bad{number}.md");
        assert_eq!(fixture.outline(&name).unwrap_err(), "internal");
        assert_eq!(fixture.find(&name).state, DocumentState::Present);
    }
    assert_eq!(fixture.outline("good.md").unwrap().nodes.len(), 1);
    fixture.directory.write("bad0.md", "# Better");
    fixture.reconcile();
    assert_eq!(fixture.outline("bad0.md").unwrap().nodes.len(), 1);
}

/// D-10.
#[test]
fn a_request_that_waits_too_long_can_be_repeated() {
    let gate = Arc::new(Gate::default());
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "# A");
    let parser = Arc::clone(&gate);
    let host = with_parser(Arc::new(RealFs), move |_| parser.pass());
    let mut fixture = Fixture::start_with(directory, host);
    fixture.settle();
    gate.set(Some("mdctrl-parse"));
    fixture.directory.write("a.md", "# B");
    fixture.clock.advance(Duration::from_secs(10));
    fixture.links.follow_ups.push(Reconcile);
    fixture.runtime.advance();
    run_until(&mut fixture, "workspace.read_done");
    // Metadata does not wait. It shows the version before, with the title that belongs to it.
    let metadata = fixture.metadata("a.md").unwrap().summary;
    assert_eq!(metadata.title.as_deref(), Some("A"));
    assert_eq!(metadata.version.unwrap().revision.0, 1);

    let limit = Duration::from_millis(200);
    let replies = fixture.send::<DocumentOutlinePrimitive>(outline_request("a.md"), limit);
    let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
    fixture.runtime.handle(message);
    fixture.runtime.advance();
    while let Ok(message) = fixture.inbox.try_recv() {
        fixture.runtime.handle(message);
        fixture.runtime.advance();
    }
    assert!(replies.take().is_empty());
    fixture.clock.advance(limit);
    fixture.runtime.advance();
    let reply = replies.take().pop().unwrap();
    let code = result::<DocumentOutlinePrimitive>(&reply).unwrap_err();
    assert_eq!(code, "runtime.timeout");

    gate.set(None);
    let outline = fixture.outline("a.md").unwrap();
    assert_eq!(
        (outline.nodes[0].title.as_str(), outline.version.revision.0),
        ("B", 2)
    );
}

/// D-18.
#[test]
fn a_request_reads_a_document_that_the_scan_has_not_met() {
    let gate = Arc::new(Gate::default());
    gate.set(Some("mdctrl-scan"));
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "# A");
    directory.write("b.md", "# B");
    directory.write("ignored.md", "# Ignored");
    directory.write("notes.txt", "text");
    directory.write(".gitignore", ".mdctrl/\nignored.md\n");
    let mut fixture = Fixture::start_on(directory, gated(&gate));
    let title = fixture.metadata("a.md").unwrap().summary.title;
    assert_eq!(title.as_deref(), Some("A"));
    assert_eq!(fixture.outline("b.md").unwrap().nodes.len(), 1);
    for name in [
        "missing.md",
        "no/such/directory.md",
        "ignored.md",
        "notes.txt",
    ] {
        assert_eq!(
            fixture.outline(name).unwrap_err(),
            "document.not_found",
            "{name}"
        );
        assert_eq!(
            fixture.metadata(name).unwrap_err(),
            "document.not_found",
            "{name}"
        );
    }
    assert_eq!(fixture.changes(), ["a.md Created", "b.md Created"]);
    assert!(fixture.state.borrow().is_scanning());

    // The scan finds nothing new.
    gate.set(None);
    fixture.settle();
    assert_eq!(fixture.names(), ["a.md", "b.md"]);
    assert_eq!(fixture.changes(), [""; 0]);
    assert!(fixture.list().scan_complete);
}

#[cfg(unix)]
#[test]
fn a_request_for_a_path_that_must_not_be_accessed_is_refused() {
    let mut fixture = Fixture::with(&["a.md"]);
    let target = fixture.path("a.md");
    std::os::unix::fs::symlink(target, fixture.path("link.md")).unwrap();
    for _ in 0..2 {
        let code = fixture.outline("link.md").unwrap_err();
        assert!(code.starts_with("path.rejected"), "{code}");
        let code = fixture.metadata("link.md").unwrap_err();
        assert!(code.starts_with("path.rejected"), "{code}");
    }
    assert_eq!(fixture.names(), ["a.md"]);
}

/// The answer is not known, and a name that a client made up does not get into the list.
#[test]
fn a_request_without_the_root_creates_no_document() {
    let mut fixture = Fixture::with(&["a.md"]);
    let place = TempDir::new();
    let place = place.path().join("moved");
    std::fs::create_dir_all(place.parent().unwrap()).unwrap();
    std::fs::rename(fixture.directory.path(), &place).unwrap();
    let code = fixture.outline("other.md").unwrap_err();
    assert_eq!(code, "document.state_unknown");
    fixture.settle();
    assert_eq!(fixture.names(), ["a.md"]);
    let metadata = fixture.metadata("a.md").unwrap();
    assert_eq!(metadata.summary.state, DocumentState::Unknown);
    let code = fixture.outline("a.md").unwrap_err();
    assert_eq!(code, "document.state_unknown");
    std::fs::rename(&place, fixture.directory.path()).unwrap();
}

/// The same while the root is there and only this name cannot be examined.
#[test]
fn a_request_for_a_name_that_cannot_be_examined_creates_no_document() {
    let fs = HookedFs::shared(|_, path| {
        if path.ends_with("other.md") {
            return Err(std::io::ErrorKind::PermissionDenied.into());
        }
        Ok(())
    });
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "# A");
    let mut fixture = Fixture::start_on(directory, fs);
    fixture.settle();
    for _ in 0..2 {
        let code = fixture.outline("other.md").unwrap_err();
        assert_eq!(code, "document.state_unknown");
    }
    fixture.settle();
    assert_eq!(fixture.names(), ["a.md"]);
}

/// D-21 with the real queue. The result of the first read arrives after a second one was planned.
#[test]
fn the_result_of_an_outdated_read_is_not_published() {
    let mut fixture = with_text("# A");
    fixture.changes();
    // Needs no parser, so it would be published at once.
    fixture.directory.write("a.md", [0xff]);
    fixture.links.follow_ups.push(Reconcile);
    fixture.runtime.advance();
    let late = loop {
        let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
        if is_command(&message, "workspace.read_done") {
            break message;
        }
        fixture.runtime.handle(message);
    };
    // The scan has to end before the next one starts.
    while fixture.state.borrow().is_scanning() {
        let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
        fixture.runtime.handle(message);
        fixture.runtime.advance();
    }
    fixture.directory.write("a.md", "# C, longer");
    fixture.links.follow_ups.push(Reconcile);
    fixture.runtime.advance();
    run_until(&mut fixture, "workspace.scan_batch");
    fixture.runtime.handle(late);
    fixture.settle();
    let summary = fixture.find("a.md");
    assert_eq!(summary.title.as_deref(), Some("C, longer"));
    assert_eq!(summary.version.unwrap().revision.0, 2);
    assert_eq!(fixture.changes(), ["a.md Modified"]);
}

/// Starts with `a.md` while the parser can be held up.
pub(super) fn with_slow_parser() -> (Fixture, Arc<Gate>) {
    let gate = Arc::new(Gate::default());
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "# A");
    // Old enough for its time to prove that it did not change.
    let mut options = std::fs::File::options();
    let file = options
        .write(true)
        .open(directory.path().join("a.md"))
        .unwrap();
    let time = std::time::SystemTime::now() - Duration::from_secs(3600);
    file.set_modified(time).unwrap();
    let parser = Arc::clone(&gate);
    let host = with_parser(Arc::new(RealFs), move |_| parser.pass());
    let mut fixture = Fixture::start_with(directory, host);
    fixture.settle();
    fixture.changes();
    gate.set(Some("mdctrl-parse"));
    (fixture, gate)
}

/// Runs a scan to its end while the parser is held up.
pub(super) fn scan_only(fixture: &mut Fixture) {
    fixture.links.follow_ups.push(Reconcile);
    fixture.runtime.advance();
    while fixture.state.borrow().is_scanning() || fixture.state.borrow().running_reads() > 0 {
        let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
        fixture.runtime.handle(message);
        fixture.runtime.advance();
    }
}

/// The scan that follows meets a document whose file facts equal those of the published version.
#[test]
fn a_file_that_was_put_back_while_the_other_one_was_parsed_is_read_again() {
    let (mut fixture, gate) = with_slow_parser();
    let place = TempDir::new();
    let (file, kept) = (fixture.path("a.md"), place.path().join("kept"));
    std::fs::rename(&file, &kept).unwrap();
    fixture.directory.write("a.md", "# Other");
    scan_only(&mut fixture);
    std::fs::rename(&kept, &file).unwrap();
    scan_only(&mut fixture);
    gate.set(None);
    fixture.settle();
    assert_eq!(fixture.find("a.md").title.as_deref(), Some("A"));
    assert_eq!(fixture.changes(), [""; 0]);
}

#[test]
fn a_file_that_is_deleted_while_it_is_parsed_is_not_published() {
    let (mut fixture, gate) = with_slow_parser();
    fixture.directory.write("b.md", "# B");
    // Read for a request, so no scan has met it.
    let limit = Duration::from_secs(30);
    let replies = fixture.send::<DocumentOutlinePrimitive>(outline_request("b.md"), limit);
    let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
    fixture.runtime.handle(message);
    fixture.runtime.advance();
    run_until(&mut fixture, "workspace.read_done");
    std::fs::remove_file(fixture.path("b.md")).unwrap();
    scan_only(&mut fixture);
    gate.set(None);
    let reply = fixture.wait_for(&replies);
    let code = result::<DocumentOutlinePrimitive>(&reply).unwrap_err();
    assert_eq!(code, "document.not_found");
    fixture.settle();
    assert_eq!(fixture.names(), ["a.md"]);
    assert_eq!(fixture.changes(), [""; 0]);
}

/// A model that was dropped is made again from the file, which may have changed.
#[test]
fn an_outline_does_not_need_a_cached_model() {
    let mut fixture = with_text("# A");
    fixture.changes();
    let clear = |fixture: &Fixture| fixture.state.borrow().pipeline().models().clear();
    clear(&fixture);
    let outline = fixture.outline("a.md").unwrap();
    assert_eq!((outline.nodes.len(), outline.version.revision.0), (1, 1));
    assert_eq!(fixture.changes(), [""; 0]);
    clear(&fixture);
    fixture.directory.write("a.md", "# A\n\n# B");
    let outline = fixture.outline("a.md").unwrap();
    assert_eq!((outline.nodes.len(), outline.version.revision.0), (2, 2));
    assert_eq!(fixture.changes(), ["a.md Modified"]);
}

#[test]
fn deleted_and_restored_documents_are_announced_once() {
    let mut fixture = with_text("# A");
    assert_eq!(fixture.changes(), ["a.md Created"]);
    let version = fixture.find("a.md").version;
    std::fs::remove_file(fixture.path("a.md")).unwrap();
    fixture.reconcile();
    fixture.reconcile();
    assert_eq!(fixture.changes(), ["a.md Deleted"]);
    assert_eq!(fixture.outline("a.md").unwrap_err(), "document.not_found");
    assert_eq!(fixture.metadata("a.md").unwrap_err(), "document.not_found");
    // The request finds the document before any scan does.
    fixture.directory.write("a.md", "# A");
    assert_eq!(fixture.metadata("a.md").unwrap().summary.version, version);
    assert_eq!(fixture.changes(), ["a.md Restored"]);
    fixture.directory.write("a.md", [0xff]);
    fixture.reconcile();
    fixture.directory.write("a.md", "# A");
    fixture.reconcile();
    assert_eq!(fixture.changes(), ["a.md Unreadable", "a.md Restored"]);
    assert_eq!(fixture.find("a.md").version, version);
}

/// A parser that falls behind slows down the reads, and every document is parsed in the end.
#[test]
fn a_large_workspace_is_read_no_faster_than_it_is_parsed() {
    let gate = Arc::new(Gate::default());
    gate.set(Some("mdctrl-parse"));
    let directory = TempDir::new();
    init(&directory);
    for number in 0..500 {
        directory.write(&format!("{number:03}.md"), format!("# T{number}"));
    }
    let parser = Arc::clone(&gate);
    let host = with_parser(Arc::new(RealFs), move |_| parser.pass());
    let mut fixture = Fixture::start_with(directory, host);
    run_until(&mut fixture, "workspace.scan_finished");
    while fixture.state.borrow().running_reads() > 0 {
        let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
        fixture.runtime.handle(message);
    }
    assert!(!fixture.state.borrow().pipeline().has_space());

    // A request does not wait until the parser has caught up.
    let limit = Duration::from_secs(30);
    let replies = fixture.send::<DocumentOutlinePrimitive>(outline_request("499.md"), limit);
    let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
    fixture.runtime.handle(message);
    fixture.runtime.advance();
    assert_eq!(fixture.state.borrow().running_reads(), 1);
    gate.set(None);
    let reply = fixture.wait_for(&replies);
    let outline = result::<DocumentOutlinePrimitive>(&reply).unwrap();
    assert_eq!(outline.nodes[0].title, "T499");
    fixture.settle();
    let list = fixture.list();
    assert_eq!(list.documents.len(), 500);
    for (number, document) in list.documents.iter().enumerate() {
        assert_eq!(document.title, Some(format!("T{number}")));
    }
}

/// A file that another program holds counts as unreadable after two seconds.
#[test]
fn a_file_that_stays_locked_becomes_unreadable() {
    let is_locked = Arc::new(AtomicBool::new(false));
    let locked = Arc::clone(&is_locked);
    let fs = HookedFs::shared(move |access, path| {
        if access == Access::Open && path.ends_with("a.md") && locked.load(Ordering::Relaxed) {
            return Err(std::io::ErrorKind::ResourceBusy.into());
        }
        Ok(())
    });
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "# A");
    let mut fixture = Fixture::start_on(directory, fs);
    fixture.settle();
    fixture.changes();
    is_locked.store(true, Ordering::Relaxed);
    fixture.directory.write("a.md", "# B");
    fixture.reconcile();
    let state = |fixture: &mut Fixture| fixture.metadata("a.md").unwrap().summary.state;
    let step = |fixture: &mut Fixture| {
        fixture.clock.advance(Duration::from_millis(500));
        fixture.settle();
    };
    for _ in 0..2 {
        step(&mut fixture);
        assert_eq!(state(&mut fixture), DocumentState::Present);
    }
    for _ in 0..2 {
        step(&mut fixture);
    }
    assert_eq!(state(&mut fixture), DocumentState::Unreadable);
    assert_eq!(fixture.changes(), ["a.md Unreadable"]);
    is_locked.store(false, Ordering::Relaxed);
    step(&mut fixture);
    let title = fixture.metadata("a.md").unwrap().summary.title;
    assert_eq!(title.as_deref(), Some("B"));
    assert_eq!(fixture.changes(), ["a.md Restored"]);
}

// Failures while a scan runs.

pub(super) fn is_command(message: &CoreMessage, name: &str) -> bool {
    matches!(
        message,
        CoreMessage::Worker(WorkerMessage::Command(command)) if command.name() == name
    )
}

/// Handles messages until the given command was handled.
pub(super) fn run_until(fixture: &mut Fixture, name: &str) {
    loop {
        let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
        let is_last = is_command(&message, name);
        fixture.runtime.handle(message);
        if is_last {
            return;
        }
    }
}

/// The root is replaced after the walk and before the documents are read.
#[test]
fn documents_of_a_directory_that_replaced_the_root_are_never_published() {
    for is_known in [false, true] {
        let gate = Arc::new(Gate::default());
        let directory = TempDir::new();
        init(&directory);
        directory.write("a.md", "old");
        directory.write("b.md", "old");
        if !is_known {
            gate.set(Some("mdctrl-io"));
        }
        let mut fixture = Fixture::start_on(directory, gated(&gate));
        if is_known {
            fixture.settle();
            gate.set(Some("mdctrl-io"));
            for name in ["a.md", "b.md", "c.md"] {
                fixture.directory.write(name, "changed");
            }
            fixture.clock.advance(Duration::from_secs(10));
            fixture.links.follow_ups.push(Reconcile);
            fixture.runtime.advance();
        }
        run_until(&mut fixture, "workspace.scan_finished");

        let place = TempDir::new();
        let place = place.path().join("moved");
        std::fs::create_dir_all(place.parent().unwrap()).unwrap();
        let root = fixture.directory.path().to_path_buf();
        std::fs::rename(&root, &place).unwrap();
        for name in [".mdctrl/lock", "a.md", "b.md", "c.md"] {
            fixture.directory.write(name, "from another workspace");
        }
        gate.set(None);
        fixture.settle();
        let list = fixture.list();
        assert!(!list.scan_complete);
        let known: &[&str] = if is_known { &["a.md", "b.md"] } else { &[] };
        assert_eq!(names(&list), known);
        for document in &list.documents {
            assert_eq!(document.state, DocumentState::Unknown);
            assert_eq!(document.size, Some(ByteSize(3)));
        }
        assert_eq!(fixture.status().scan_summary.state, ScanState::Error);

        std::fs::remove_dir_all(&root).unwrap();
        std::fs::rename(&place, &root).unwrap();
        fixture.reconcile();
        let list = fixture.list();
        assert!(list.scan_complete);
        assert_eq!(names(&list).len(), if is_known { 3 } else { 2 });
        for document in &list.documents {
            assert_eq!(document.state, DocumentState::Present);
            assert_ne!(document.size, Some(ByteSize(22)));
        }
    }
}

/// File system that panics in one kind of thread, at a path with this name.
fn panicking(thread: &'static str, name: &'static str, is_active: &Arc<AtomicBool>) -> Arc<dyn Fs> {
    let is_active = Arc::clone(is_active);
    HookedFs::shared(move |_, path| {
        let current = std::thread::current();
        let is_thread = current
            .name()
            .is_some_and(|found| found.starts_with(thread));
        if is_thread && path.ends_with(name) && is_active.load(Ordering::SeqCst) {
            panic!("a file system of the test panics");
        }
        Ok(())
    })
}

#[test]
fn a_panic_during_a_read_ends_only_that_read() {
    let is_active = Arc::new(AtomicBool::new(true));
    let directory = TempDir::new();
    init(&directory);
    // More failures than there are reader threads.
    for name in ["1/bad.md", "2/bad.md", "3/bad.md", "4/bad.md", "good.md"] {
        directory.write(name, "text");
    }
    let mut fixture = Fixture::start_on(directory, panicking("mdctrl-io", "bad.md", &is_active));
    fixture.settle();
    assert_eq!(fixture.names().len(), 5);
    assert_eq!(fixture.find("good.md").state, DocumentState::Present);
    assert_eq!(fixture.find("1/bad.md").state, DocumentState::Unknown);
    is_active.store(false, Ordering::SeqCst);
    fixture.reconcile();
    assert_eq!(fixture.find("4/bad.md").state, DocumentState::Present);
    assert!(fixture.list().scan_complete);
}

#[test]
fn a_panic_during_a_scan_ends_only_that_scan() {
    let is_active = Arc::new(AtomicBool::new(false));
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "text");
    let mut fixture = Fixture::start_on(directory, panicking("mdctrl-scan", "a.md", &is_active));
    fixture.settle();
    is_active.store(true, Ordering::SeqCst);
    fixture.reconcile();
    assert_eq!(fixture.names(), ["a.md"]);
    assert_eq!(fixture.find("a.md").state, DocumentState::Unknown);
    assert_eq!(fixture.status().scan_summary.state, ScanState::Error);
    is_active.store(false, Ordering::SeqCst);
    fixture.reconcile();
    assert_eq!(fixture.find("a.md").state, DocumentState::Present);
    assert!(fixture.list().scan_complete);
}

/// File system that goes on panicking in some threads, whatever they ask for.
struct Broken {
    thread: &'static str,
    /// First access that panics. Afterwards every access of the thread does.
    starts_at: Option<Access>,
    is_active: AtomicBool,
    is_failing: AtomicBool,
}

impl Broken {
    fn new(thread: &'static str, starts_at: Option<Access>, is_active: bool) -> Arc<Self> {
        Arc::new(Self {
            thread,
            starts_at,
            is_active: AtomicBool::new(is_active),
            is_failing: AtomicBool::new(false),
        })
    }

    fn set(&self, is_active: bool) {
        self.is_failing.store(false, Ordering::SeqCst);
        self.is_active.store(is_active, Ordering::SeqCst);
    }

    fn fs(self: &Arc<Self>) -> Arc<dyn Fs> {
        let this = Arc::clone(self);
        HookedFs::shared(move |access, _| {
            let current = std::thread::current();
            let is_thread = current
                .name()
                .is_some_and(|name| name.starts_with(this.thread));
            if is_thread && this.is_active.load(Ordering::SeqCst) {
                if this.starts_at.is_none_or(|starts_at| starts_at == access) {
                    this.is_failing.store(true, Ordering::SeqCst);
                }
                assert!(
                    !this.is_failing.load(Ordering::SeqCst),
                    "a file system of the test goes on panicking"
                );
            }
            Ok(())
        })
    }
}

/// The report of a failed task must not depend on what made the task fail.
#[test]
fn a_scan_that_goes_on_panicking_still_ends() {
    let broken = Broken::new("mdctrl-scan", None, true);
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "text");
    let mut fixture = Fixture::start_on(directory, broken.fs());
    // The first scan, and more scans than there are threads.
    for _ in 0..3 {
        fixture.settle();
        assert_eq!(fixture.status().scan_summary.state, ScanState::Error);
        assert!(!fixture.list().scan_complete);
        fixture.links.follow_ups.push(Reconcile);
    }
    fixture.settle();
    broken.set(false);
    fixture.reconcile();
    assert_eq!(fixture.find("a.md").state, DocumentState::Present);
    assert!(fixture.list().scan_complete);

    // Documents that are known by now do not count as deleted.
    broken.set(true);
    fixture.reconcile();
    assert_eq!(fixture.find("a.md").state, DocumentState::Unknown);
    assert_eq!(fixture.status().scan_summary.state, ScanState::Error);
    broken.set(false);
    fixture.reconcile();
    assert_eq!(fixture.find("a.md").state, DocumentState::Present);
    assert_eq!(fixture.status().scan_summary.state, ScanState::Ready);
}

#[test]
fn a_search_for_missing_documents_that_panics_deletes_nothing() {
    // The walk does not list directories through the replaced file system, but the search does.
    let broken = Broken::new("mdctrl-scan", Some(Access::ReadDir), false);
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "text");
    directory.write("b.md", "text");
    let mut fixture = Fixture::start_on(directory, broken.fs());
    fixture.settle();
    broken.set(true);
    std::fs::remove_file(fixture.path("a.md")).unwrap();
    fixture.reconcile();
    assert_eq!(fixture.find("a.md").state, DocumentState::Unknown);
    assert_eq!(fixture.find("b.md").state, DocumentState::Present);
    assert_eq!(fixture.status().scan_summary.state, ScanState::Error);
    broken.set(false);
    fixture.reconcile();
    assert_eq!(fixture.names(), ["b.md"]);
    assert!(fixture.list().scan_complete);
}

#[test]
fn reads_that_go_on_panicking_still_end_and_return_their_space() {
    let broken = Broken::new("mdctrl-io", None, true);
    let directory = TempDir::new();
    init(&directory);
    // More than all threads can read, and more bytes than may be read at the same time.
    let names: Vec<_> = (0..12).map(|number| format!("{number:02}.md")).collect();
    for name in &names {
        directory.write(name, "x".repeat(6 << 20));
    }
    let mut fixture = Fixture::start_on(directory, broken.fs());
    fixture.settle();
    assert_eq!(fixture.names(), names);
    for name in &names {
        assert_eq!(fixture.find(name).state, DocumentState::Unknown);
    }
    assert!(fixture.state.borrow().is_idle());
    broken.set(false);
    fixture.reconcile();
    for name in &names {
        assert_eq!(fixture.find(name).state, DocumentState::Present);
    }
    assert!(fixture.list().scan_complete);
}

/// The space for a read comes from the walk, but the file has grown since then.
#[test]
fn a_document_that_grows_before_its_read_is_read_completely() {
    let gate = Arc::new(Gate::default());
    gate.set(Some("mdctrl-io"));
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "");
    directory.write("b.md", "text");
    let mut fixture = Fixture::start_on(directory, gated(&gate));
    run_until(&mut fixture, "workspace.scan_finished");
    fixture.directory.write("a.md", "x".repeat(100_000));
    gate.set(None);
    fixture.settle();
    assert_eq!(fixture.find("a.md").state, DocumentState::Present);
    assert_eq!(fixture.find("a.md").size, Some(ByteSize(100_000)));
    assert!(fixture.list().scan_complete);
}

/// The rules change after the walk and before the document is read.
#[test]
fn a_document_that_is_ignored_before_its_read_is_not_listed() {
    let gate = Arc::new(Gate::default());
    gate.set(Some("mdctrl-io"));
    let directory = TempDir::new();
    init(&directory);
    directory.write("a.md", "");
    directory.write("b.md", "");
    let mut fixture = Fixture::start_on(directory, gated(&gate));
    run_until(&mut fixture, "workspace.scan_finished");
    fixture.directory.write(".gitignore", ".mdctrl/\nb.md\n");
    gate.set(None);
    fixture.settle();
    assert_eq!(fixture.names(), ["a.md"]);
    assert!(fixture.list().scan_complete);
}

// Real startup.

pub(super) struct Prepared {
    pub directory: TempDir,
    pub host: Host,
}

impl Prepared {
    pub fn new(fs: Arc<dyn Fs>) -> Self {
        let directory = TempDir::new();
        init(&directory);
        directory.write("a.md", "# A");
        directory.write("b.md", "# B");
        let host = Host {
            fs,
            ..Host::default()
        };
        Self { directory, host }
    }

    pub fn options(&self, mode: StartupMode) -> ServerOptions {
        ServerOptions {
            root_hint: None,
            cwd: self.directory.path().to_path_buf(),
            mode,
        }
    }
}

fn request<P: Primitive>(core: &ServerCore, payload: P::Request) -> Reply<Value> {
    let replies = Recorder::default();
    let sink = Box::new(replies.clone());
    core.dispatch(
        wire_request::<P>("r-1", payload),
        context("r-1", None),
        sink,
    )
    .unwrap();
    for _ in 0..2000 {
        if let Some(reply) = replies.take().pop() {
            return reply;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("no reply")
}

pub(super) fn wait_until(mut is_done: impl FnMut() -> bool) {
    for _ in 0..2000 {
        if is_done() {
            return;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
    panic!("the state was not reached");
}

#[test]
fn startup_and_requests_do_not_wait_for_the_first_scan() {
    let gate = Arc::new(Gate::default());
    gate.set(Some("mdctrl-scan"));
    let prepared = Prepared::new(gated(&gate));
    let options = prepared.options(StartupMode::Full);
    let (mut handle, _client) =
        start_with(&prepared.host, &options, catalog(), build_services).unwrap();
    let core = handle.running_mut().unwrap().core.clone();
    let list = || {
        let payload = DocumentListRequest {
            prefix: None,
            page: page(0, 10),
        };
        value::<DocumentListPrimitive>(&request::<DocumentListPrimitive>(&core, payload))
    };
    assert!(!list().scan_complete);
    gate.set(None);
    wait_until(|| list().scan_complete);
    assert_eq!(names(&list()), ["a.md", "b.md"]);
    handle.shutdown().unwrap();
}

/// Panics in both kinds of threads neither end them nor hold up the end of the server.
#[test]
fn a_server_whose_threads_panicked_shuts_down() {
    for thread in ["mdctrl-scan", "mdctrl-io"] {
        let broken = Broken::new(thread, None, true);
        let prepared = Prepared::new(broken.fs());
        let options = prepared.options(StartupMode::Full);
        let (mut handle, _client) =
            start_with(&prepared.host, &options, catalog(), build_services).unwrap();
        let core = handle.running_mut().unwrap().core.clone();
        wait_until(|| {
            let reply = request::<WorkspaceStatusPrimitive>(&core, WorkspaceStatusRequest {});
            let status = value::<WorkspaceStatusPrimitive>(&reply);
            status.scan_summary.state != ScanState::Scanning
        });
        let began = std::time::Instant::now();
        // Succeeds only if every thread ended regularly.
        handle.shutdown().unwrap();
        assert!(began.elapsed() < Duration::from_secs(10));
    }
}

/// Content of every file except the lock and the server file, which any server writes.
pub(super) fn contents(root: &Path) -> std::collections::BTreeMap<PathBuf, Vec<u8>> {
    // Every server writes these, whatever its mode.
    let own =
        ["lock", "server.json", "logs/server.log"].map(|name| Path::new(".mdctrl").join(name));
    let mut found = std::collections::BTreeMap::new();
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if !own.iter().any(|name| path.ends_with(name)) {
                found.insert(path.clone(), std::fs::read(path).unwrap());
            }
        }
    }
    found
}

#[test]
fn an_inspection_counts_documents_and_changes_nothing() {
    let mut prepared = Prepared::new(Arc::new(RealFs));
    let opened = Arc::new(Mutex::new(Vec::new()));
    let record = Arc::clone(&opened);
    prepared.host.fs = HookedFs::shared(move |access, path| {
        if access == Access::Open {
            record.lock().unwrap().push(path.to_path_buf());
        }
        Ok(())
    });
    let root = prepared.directory.path();
    let before = contents(root);
    let options = prepared.options(StartupMode::Inspect);
    let catalog = build_catalog(StartupMode::Inspect).unwrap();
    let (mut handle, _client) =
        start_with(&prepared.host, &options, catalog, build_services).unwrap();
    let core = handle.running_mut().unwrap().core.clone();
    let summary = || {
        let reply = request::<WorkspaceStatusPrimitive>(&core, WorkspaceStatusRequest {});
        value::<WorkspaceStatusPrimitive>(&reply).scan_summary
    };
    wait_until(|| summary().state == ScanState::Ready);
    assert_eq!(summary().documents, 2);
    handle.shutdown().unwrap();
    assert_eq!(contents(root), before);
    assert!(!root.join(".mdctrl/server.json").exists());
    let opened = opened.lock().unwrap();
    assert!(!opened.is_empty());
    assert!(
        opened
            .iter()
            .all(|path| path.extension().is_none_or(|found| found != "md"))
    );
}

#[test]
fn an_inspection_never_initializes() {
    for marker in [None, Some("mdctrl.toml")] {
        let directory = TempDir::new();
        directory.write("a.md", "");
        if let Some(marker) = marker {
            directory.write(marker, "");
        }
        let before = contents(directory.path());
        let options = ServerOptions {
            root_hint: None,
            cwd: directory.path().to_path_buf(),
            mode: StartupMode::Inspect,
        };
        let catalog = build_catalog(StartupMode::Inspect).unwrap();
        let host = Host {
            fs: isolated(directory.path()),
            ..Host::default()
        };
        let started = start_with(&host, &options, catalog, build_services);
        let code = started.err().unwrap().primary().code().to_string();
        let expected = match marker {
            Some(_) => "workspace.not_initialized",
            None => "workspace.not_found",
        };
        assert_eq!(code, expected);
        assert_eq!(contents(directory.path()), before);
        assert!(!directory.path().join(".mdctrl").exists());
    }
}
