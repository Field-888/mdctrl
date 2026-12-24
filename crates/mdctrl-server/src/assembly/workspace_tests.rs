//! Scans, the document list and the status with the real workspace and document services.
//!
//! The dispatcher is driven step by step on the test thread, with a manual clock.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, SystemTime};

use mdctrl_core::{Bus, ErrorReport};
use mdctrl_protocol::domain::document::{
    self as document_domain, DocumentListPrimitive, DocumentListReply, DocumentListRequest,
    DocumentState, DocumentSummary,
};
use mdctrl_protocol::domain::index::IndexStatusPrimitive;
use mdctrl_protocol::domain::workspace::{
    self as workspace_domain, ScanState, WorkspaceScanUpdatedEvent, WorkspaceStatus,
    WorkspaceStatusPrimitive, WorkspaceStatusRequest,
};
use mdctrl_protocol::{
    ByteSize, CoverageReason, EventScope, PageRequest, Primitive, PrimitiveRegistry, Reply, Value,
    codec, runtime,
};

use super::catalog::{ServiceSpec, build_catalog, register_services};
use super::options::{InitOptions, ServerOptions, StartupMode};
use super::runtime::{QueryJob, Runtime, RuntimeState, ServiceLinks};
use super::services::{IMPLEMENTED, build_services};
use super::start::{LIMITS, ServiceContext, start_with};
use super::subscriptions::{EventOutlet, FollowUpQueue, PathSignals, TimerQueue};
use super::threads::{Threads, WorkerPool};
use crate::dispatch::testing::{Recorder, TestCore, context, wire_request};
use crate::dispatch::{
    CoreMessage, DispatchContext, ServerCore, ServerEvent, WorkerMessage, internal,
};
use crate::logging::Log;
use crate::util::testing::TempDir;
use crate::util::{Clock, ManualClock, to_timestamp};
use crate::workspace::testing::{Access, Fs, HookedFs, RealFs, isolated};
use crate::workspace::{Host, Reconcile, SharedState, WorkspaceLock, initialize, open};
use crate::{document, workspace};

const WINDOW: Duration = Duration::from_millis(250);

fn init(directory: &TempDir) {
    let options = InitOptions {
        root_hint: None,
        cwd: directory.path().to_path_buf(),
    };
    initialize(&Host::default(), &options).unwrap();
}

/// Catalog without the service primitives that later tasks implement.
pub(super) fn catalog() -> PrimitiveRegistry {
    let mut catalog = PrimitiveRegistry::new();
    let finished = [
        WorkspaceStatusPrimitive::descriptor(),
        DocumentListPrimitive::descriptor(),
    ];
    for descriptor in runtime::descriptors().iter().copied().chain(finished) {
        catalog.register(descriptor.clone()).unwrap();
    }
    catalog
}

fn page(offset: u32, limit: u32) -> PageRequest {
    PageRequest { offset, limit }
}

fn value<P: Primitive>(reply: &Reply<Value>) -> P::Reply {
    assert!(reply.error().is_none(), "{:?}", reply.error());
    codec::decode_value(reply.data().unwrap()).unwrap()
}

struct Fixture {
    directory: TempDir,
    clock: Arc<ManualClock>,
    runtime: Runtime,
    core: ServerCore,
    inbox: Receiver<CoreMessage>,
    state: SharedState,
    links: ServiceLinks,
    events: Recorder<ServerEvent>,
    _lock: WorkspaceLock,
}

impl Fixture {
    /// Starts the services. The first scan is running, but none of its results are handled.
    fn start(directory: TempDir) -> Self {
        Self::start_on(directory, Arc::new(RealFs))
    }

    fn start_on(directory: TempDir, fs: Arc<dyn Fs>) -> Self {
        let now = to_timestamp(SystemTime::now()).unix_millis().unwrap();
        let clock = Arc::new(ManualClock::new(now));
        let host = Host {
            fs,
            clock: Arc::<ManualClock>::clone(&clock),
            ..Host::default()
        };
        let (lock, opened) = open(&host, directory.path(), StartupMode::Full).unwrap();
        let catalog = catalog();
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
        let context = ServiceContext {
            mode: StartupMode::Full,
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
        let state = workspace::start(&context).unwrap();
        let services = vec![
            workspace::service(&context, &state),
            document::service(&state, LIMITS.max_results),
        ];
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
            _lock: lock,
        }
    }

    /// Workspace with these empty documents.
    fn with(names: &[&str]) -> Self {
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
    fn settle(&mut self) {
        self.runtime.advance();
        while !self.state.borrow().is_idle() {
            match self.inbox.recv_timeout(Duration::from_secs(20)) {
                Ok(message) => self.runtime.handle(message),
                Err(RecvTimeoutError::Timeout) => panic!("the scan does not end"),
                Err(RecvTimeoutError::Disconnected) => panic!("the workers are gone"),
            }
            self.runtime.advance();
        }
        self.clock.advance(WINDOW);
        self.runtime.advance();
    }

    fn reconcile(&mut self) {
        // Longer than the resolution of file times that the scan allows for.
        self.clock.advance(Duration::from_secs(10));
        self.links.follow_ups.push(Reconcile);
        self.settle();
    }

    fn ask<P: Primitive>(&mut self, payload: P::Request) -> Reply<Value> {
        let replies = Recorder::default();
        let request = wire_request::<P>("r-1", payload);
        let context = DispatchContext {
            deadline: self.clock.instant() + Duration::from_secs(30),
            ..context("r-1", None)
        };
        let sink = Box::new(replies.clone());
        self.core.dispatch(request, context, sink).unwrap();
        loop {
            if let Some(reply) = replies.take().pop() {
                return reply;
            }
            let message = self.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
            self.runtime.handle(message);
        }
    }

    fn list_page(&mut self, prefix: Option<&str>, page: PageRequest) -> DocumentListReply {
        let prefix = prefix.map(str::to_owned);
        let reply = self.ask::<DocumentListPrimitive>(DocumentListRequest { prefix, page });
        value::<DocumentListPrimitive>(&reply)
    }

    fn list(&mut self) -> DocumentListReply {
        self.list_page(None, page(0, 1000))
    }

    fn names(&mut self) -> Vec<String> {
        names(&self.list())
    }

    fn find(&mut self, name: &str) -> DocumentSummary {
        let listed = self.list().documents.into_iter();
        let mut found = listed.filter(|document| document.path.as_str() == name);
        found
            .next()
            .unwrap_or_else(|| panic!("{name} is not listed"))
    }

    fn status(&mut self) -> WorkspaceStatus {
        let reply = self.ask::<WorkspaceStatusPrimitive>(WorkspaceStatusRequest {});
        value::<WorkspaceStatusPrimitive>(&reply)
    }

    fn scan_events(&self) -> Vec<WorkspaceScanUpdatedEvent> {
        let events = self.events.take().into_iter();
        let events = events.map(|event| {
            assert_eq!(event.topic, workspace_domain::topics::SCAN_UPDATED);
            assert_eq!(event.scope, EventScope::Workspace);
            codec::decode_value(&event.payload).unwrap()
        });
        events.collect()
    }

    fn path(&self, name: &str) -> PathBuf {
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
    // Titles need the parser of a later task and are not invented.
    assert_eq!(good.title, None);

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

    fn pass(&self) {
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

// Failures while a scan runs.

/// Handles messages until the given command was handled.
fn run_until(fixture: &mut Fixture, name: &str) {
    loop {
        let message = fixture.inbox.recv_timeout(Duration::from_secs(20)).unwrap();
        let is_last = matches!(
            &message,
            CoreMessage::Worker(WorkerMessage::Command(command)) if command.name() == name
        );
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

/// The index service is a stand-in, because its task comes later.
pub(super) fn with_index(context: ServiceContext) -> Result<Vec<ServiceSpec>, ErrorReport> {
    let mut services = build_services(context)?;
    services.push(
        ServiceSpec::new("index", |scope| {
            scope.query::<IndexStatusPrimitive>(|_| Err(internal("not part of this test")))
        })
        .query::<IndexStatusPrimitive>(),
    );
    Ok(services)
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
    let mut found = std::collections::BTreeMap::new();
    let mut directories = vec![root.to_path_buf()];
    while let Some(directory) = directories.pop() {
        for entry in std::fs::read_dir(directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                directories.push(path);
            } else if !path.ends_with(".mdctrl/lock") && !path.ends_with(".mdctrl/server.json") {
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
    let (mut handle, _client) = start_with(&prepared.host, &options, catalog, with_index).unwrap();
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
        let started = start_with(&host, &options, catalog, with_index);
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

#[test]
fn only_finished_primitives_are_declared_as_implemented() {
    let known: Vec<_> = catalog()
        .descriptors()
        .map(|found| found.id.to_string())
        .collect();
    assert!(
        IMPLEMENTED
            .iter()
            .all(|id| known.iter().any(|found| found == id))
    );
    let is_domain = |id: &str| {
        let descriptors = document_domain::descriptors();
        descriptors.iter().any(|found| found.id.as_ref() == id)
    };
    // The list lacks titles until documents are parsed.
    assert!(!IMPLEMENTED.iter().any(|id| is_domain(id)));
}
