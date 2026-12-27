//! Scan results become published documents on the dispatcher thread.
//!
//! A scan has three parts. The walk reports what exists. Documents that it did not meet are looked
//! up in directory listings, and only a listing without the name proves a deletion. New documents
//! are read. The scan is complete when every new document has its first observation.
//!
//! Nothing is published here. Every finding goes to the [`Pipeline`].

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use mdctrl_core::workspace::{IndexWeights, Tokenizer};
use mdctrl_core::{
    BusEvent, ConfigLayerKind, DocumentState, ErrorReport, EventTopic, ObservationSource,
};
use mdctrl_protocol::domain::workspace::{
    self as wire, ScanState, ScanSummary, WorkspaceConfigChangedEvent, topics,
};
use mdctrl_protocol::{CoverageReason, DocumentPath, EventScope, Timestamp, Value};

use super::catalog::{Listing, PublishedDocument, ScanProgress, WorkspaceSnapshot};
use super::config::{AssembleConfig, ConfigRead, ConfigStore, ReloadFailure, changes};
use super::path::WorkspaceHandle;
use super::read::{ReadOutcome, UnreadableReason};
use super::refresh::Refresh;
use super::rules::ScanRules;
use super::scan::{
    Absence, Coverage, FileStamp, ScanBatch, ScanConfirmed, ScanEntry, ScanFinished, ScanTask,
};
use super::watch::WatchHints;
use crate::assembly::{
    DocumentChanged, Pipeline, Priority, PriorityPool, READ_THREADS, ServiceContext, ServiceLinks,
    StartupMode, WorkerPool, report_end,
};
use crate::dispatch::{CancelToken, CommandBody, Found, redact_key_path, replace_paths};
use crate::history::{HistoryAck, HistoryNotice, KnownPath, ReplayLagged};
use crate::logging::Log;
use crate::model::{Gap, MAX_DOCUMENT_BYTES, ModelCache, ModelRequest, Observed, ParseDone, Seen};
use crate::util::{Clock, to_timestamp};

/// Longest time that a change waits before clients can see it in the list.
const MERGE_WINDOW: Duration = Duration::from_millis(250);
/// Pause before a file that kept changing is read again.
const RETRY_PAUSE: Duration = Duration::from_millis(500);
/// A file that another program holds for this long counts as not readable.
const BUSY_LIMIT: Duration = Duration::from_secs(2);
/// A file changed this shortly before it was read may have changed again with the same time.
const COARSE_TIME_MS: i64 = 2_000;

const SCAN_CAPACITY: usize = 4;
/// Documents compared with the history between two other messages.
const COMPARE_STEP: usize = 256;
/// The comparison pauses while this many observations wait for the history thread.
const MAX_RESUBMITTED: usize = 1024;
const MAX_READS: usize = 256;
const MAX_READ_BYTES: u64 = 64 * 1024 * 1024;

/// Timer: replaces the listing.
pub(super) struct RefreshListing;

impl CommandBody for RefreshListing {
    const NAME: &'static str = "workspace.refresh_listing";
}

/// Timer: publishes documents that history has not answered in time.
pub(super) struct PublishLate;

impl CommandBody for PublishLate {
    const NAME: &'static str = "workspace.publish_late";
}

/// Timer: compares the next documents with the history.
pub(super) struct CompareHistory;

impl CommandBody for CompareHistory {
    const NAME: &'static str = "workspace.compare_history";
}

/// Comparison of the whole workspace with a history that may miss observations.
struct Reconciliation {
    round: u64,
    known: BTreeMap<DocumentPath, KnownPath>,
    phase: ReconcilePhase,
}

enum ReconcilePhase {
    /// The documents are not complete before the running scan ends.
    Waiting,
    /// Documents that are left. The value tells whether a scan has to look for others.
    Comparing(BTreeSet<DocumentPath>, bool),
    /// A scan finds out what became of the documents that only history knows.
    Searching,
}

/// Timer: reads the documents again that were not stable.
pub(super) struct RetryReads;

impl CommandBody for RetryReads {
    const NAME: &'static str = "workspace.retry_reads";
}

/// A request waits for a document that is not published yet or whose model is not loaded.
pub(crate) struct Demand {
    pub path: DocumentPath,
}

impl CommandBody for Demand {
    const NAME: &'static str = "workspace.demand";
}

/// What the index has to know about a change of the state.
#[derive(Default)]
struct Findings {
    /// Documents whose published state was replaced or removed.
    published: BTreeSet<DocumentPath>,
    /// Other files that may have appeared or disappeared, at or below these paths.
    files: BTreeSet<DocumentPath>,
    /// Set when the configuration has other ones.
    weights: Option<IndexWeights>,
    /// Same for the tokenizer.
    tokenizer: Option<Tokenizer>,
    /// A scan has ended, and every document that it has met was published.
    has_scanned: bool,
}

/// Bus event: the state has changed in a way that concerns the index.
pub(crate) struct WorkspaceNews {
    findings: Findings,
    topic: EventTopic,
}

impl WorkspaceNews {
    pub(crate) const TOPIC: &'static str = "workspace.news";

    /// Documents whose published state was replaced or removed.
    pub(crate) fn published(&self) -> &BTreeSet<DocumentPath> {
        &self.findings.published
    }

    /// Files that may have appeared or disappeared, at or below these paths. Documents are not
    /// among them.
    pub(crate) fn files(&self) -> &BTreeSet<DocumentPath> {
        &self.findings.files
    }

    /// Present when the configuration has other ones.
    pub(crate) fn weights(&self) -> Option<&IndexWeights> {
        self.findings.weights.as_ref()
    }

    /// Present when the configuration has another one.
    pub(crate) fn tokenizer(&self) -> Option<Tokenizer> {
        self.findings.tokenizer
    }

    /// A scan has ended, and every document that it has met was published.
    pub(crate) fn has_scanned(&self) -> bool {
        self.findings.has_scanned
    }
}

impl BusEvent for WorkspaceNews {
    fn topic(&self) -> EventTopic {
        self.topic.clone()
    }
}

/// Result of a document read.
pub(super) struct ReadDone {
    pub path: DocumentPath,
    pub generation: u64,
    pub outcome: ReadOutcome,
    pub read_at: Timestamp,
    /// The root is not the opened directory any more.
    pub is_root_lost: bool,
}

impl CommandBody for ReadDone {
    const NAME: &'static str = "workspace.read_done";
}

struct ReadTask {
    workspace: Arc<WorkspaceHandle>,
    planned: PlannedRead,
}

#[derive(Clone, Debug, Eq, PartialEq)]
struct PlannedRead {
    path: DocumentPath,
    generation: u64,
    /// Bytes reserved for the content.
    space: u64,
    priority: Priority,
}

/// Reads that are waiting or running, at most one per document.
///
/// A read is running until its result was taken out of the queue of the dispatcher. So the limit
/// also covers contents that wait there.
///
/// Reads that a request waits for go first and have a budget of their own.
#[derive(Default)]
struct ReadQueue {
    waiting: BTreeMap<DocumentPath, PlannedRead>,
    /// Waiting reads that a request waits for.
    urgent: BTreeSet<DocumentPath>,
    running: BTreeMap<DocumentPath, PlannedRead>,
    background_bytes: u64,
    urgent_bytes: u64,
}

impl ReadQueue {
    /// Plans a read. A read that is waiting already takes it over and keeps its number. Otherwise
    /// `next_generation` supplies one.
    ///
    /// If a file with a known size has grown, the read says so and is planned again.
    fn schedule(
        &mut self,
        path: &DocumentPath,
        size: u64,
        priority: Priority,
        next_generation: impl FnOnce() -> u64,
    ) {
        // A larger file is refused after its metadata was read.
        let space = size.min(MAX_DOCUMENT_BYTES);
        if let Some(waiting) = self.waiting.get_mut(path) {
            waiting.space = space;
            waiting.priority = waiting.priority.max(priority);
        } else {
            let planned = PlannedRead {
                path: path.clone(),
                generation: next_generation(),
                space,
                priority,
            };
            self.waiting.insert(path.clone(), planned);
        }
        if priority == Priority::Interactive {
            self.urgent.insert(path.clone());
        }
    }

    /// Makes a waiting read urgent.
    fn promote(&mut self, path: &DocumentPath) {
        if let Some(waiting) = self.waiting.get_mut(path) {
            waiting.priority = Priority::Interactive;
            self.urgent.insert(path.clone());
        }
    }

    fn is_pending(&self, path: &DocumentPath) -> bool {
        self.waiting.contains_key(path) || self.running.contains_key(path)
    }

    /// Drops the read of a document that has not started.
    fn discard(&mut self, path: &DocumentPath) {
        self.waiting.remove(path);
        self.urgent.remove(path);
    }

    fn discard_all(&mut self) {
        self.waiting.clear();
        self.urgent.clear();
    }

    /// Takes the next read that fits into the limits.
    fn start_next(&mut self, has_space: bool) -> Option<PlannedRead> {
        let mut urgent = self.urgent.iter();
        let next = urgent.find(|path| {
            let waiting = self.waiting.get(*path);
            waiting.is_some_and(|read| self.fits(read, self.urgent_bytes))
        });
        let next = next.or_else(|| {
            // Checked first, because this runs after every message and the queue can be long.
            if !has_space || self.running.len() >= MAX_READS {
                return None;
            }
            let mut waiting = self.waiting.iter();
            let found = waiting.find(|(_, read)| {
                read.priority == Priority::Background && self.fits(read, self.background_bytes)
            });
            found.map(|(path, _)| path)
        });
        let path = next?.clone();
        self.urgent.remove(&path);
        let read = self.waiting.remove(&path)?;
        *self.bytes(read.priority) += read.space;
        self.running.insert(path, read.clone());
        Some(read)
    }

    fn fits(&self, read: &PlannedRead, used: u64) -> bool {
        !self.running.contains_key(&read.path) && used + read.space <= MAX_READ_BYTES
    }

    fn bytes(&mut self, priority: Priority) -> &mut u64 {
        match priority {
            Priority::Interactive => &mut self.urgent_bytes,
            Priority::Background => &mut self.background_bytes,
        }
    }

    /// Ends a read and returns its space.
    fn finish(&mut self, path: &DocumentPath) {
        if let Some(read) = self.running.remove(path) {
            *self.bytes(read.priority) -= read.space;
        }
    }
}

struct ActiveScan {
    id: u64,
    source: ObservationSource,
    cancel: CancelToken,
    seen: BTreeSet<DocumentPath>,
    /// Set when the walk has ended.
    coverage: Option<Coverage>,
    is_confirmed: bool,
    /// The root was replaced while the scan was running.
    is_root_lost: bool,
    /// A part of the scan ended because of a defect.
    is_aborted: bool,
    /// New documents without an observation, and documents whose absence is not published yet.
    awaited: BTreeSet<DocumentPath>,
    /// Documents that were read while the scan was running.
    read_meanwhile: BTreeSet<DocumentPath>,
    /// Documents counted without reading them.
    counted: u64,
    /// Equal metadata proves nothing.
    reads_all: bool,
    started: Instant,
}

/// State of the workspace service.
pub(crate) struct WorkspaceState {
    mode: StartupMode,
    clock: Arc<dyn Clock>,
    log: Log,
    links: ServiceLinks,
    workspace: Arc<WorkspaceHandle>,
    scanner: WorkerPool<ScanTask>,
    readers: PriorityPool<ReadTask>,
    reads: ReadQueue,
    unstable: BTreeSet<DocumentPath>,
    /// Documents that another program holds, with the time when that was noticed.
    busy: BTreeMap<DocumentPath, Instant>,
    pipeline: Pipeline,
    changed: Vec<DocumentChanged>,
    /// Collected since the last look.
    findings: Findings,
    /// Topic of [`WorkspaceNews`].
    news_topic: EventTopic,
    active: Option<ActiveScan>,
    /// Another scan that starts when the active one has ended.
    is_requested: bool,
    last_scan_id: u64,
    /// A scan has ended since the start.
    has_scanned: bool,
    refresh: Refresh,
    config: ConfigStore,
    assemble_config: AssembleConfig,
    reconciliation: Option<Reconciliation>,
}

impl Drop for WorkspaceState {
    fn drop(&mut self) {
        if let Some(scan) = &self.active {
            scan.cancel.cancel();
        }
    }
}

impl WorkspaceState {
    /// Starts the threads and the first scan.
    pub(crate) fn start(context: &mut ServiceContext) -> Result<Self, ErrorReport> {
        let pipeline = Pipeline::start(context)?;
        let host = &context.host;
        let root = context.workspace.root().path();
        let rules = ScanRules::new(root, &context.config.active().effective)?;
        let workspace = WorkspaceHandle::new(Arc::clone(&host.fs), context.anchor.clone(), rules);
        let workspace = Arc::new(workspace);
        let refresh = Refresh::start(context, &workspace)?;
        let log = host.log.clone();
        let scanner = WorkerPool::start(
            &context.threads,
            "mdctrl-scan",
            1,
            SCAN_CAPACITY,
            &context.inbox,
            move |task: ScanTask, inbox| task.run(inbox, &log),
        )?;
        let (clock, log) = (Arc::clone(&host.clock), host.log.clone());
        // Inspection never reads a document.
        let read_threads = match context.mode {
            StartupMode::Full => READ_THREADS,
            StartupMode::Inspect => 0,
        };
        let readers = PriorityPool::start(
            &context.threads,
            "mdctrl-io",
            read_threads,
            read_threads,
            &context.inbox,
            move |task: ReadTask, inbox| {
                let PlannedRead { path, space, .. } = &task.planned;
                let done = |outcome, read_at, is_root_lost| ReadDone {
                    path: path.clone(),
                    generation: task.planned.generation,
                    outcome,
                    read_at,
                    is_root_lost,
                };
                let work = || {
                    let workspace = &task.workspace;
                    let (outcome, read_at) = workspace.read(path, *space, clock.as_ref());
                    let is_root_lost = matches!(outcome, ReadOutcome::Unknown(_))
                        && !workspace.is_root_available();
                    Some(done(outcome, read_at, is_root_lost))
                };
                // Without a report the document would count as being read for ever.
                let failed = || {
                    let outcome = ReadOutcome::Unknown(CoverageReason::ReadFailed);
                    done(outcome, clock.now(), false)
                };
                report_end(inbox, &log, work, failed);
            },
        )?;
        let mut state = Self {
            mode: context.mode,
            clock: Arc::clone(&host.clock),
            log: host.log.clone(),
            links: context.links.clone(),
            workspace,
            scanner,
            readers,
            reads: ReadQueue::default(),
            unstable: BTreeSet::new(),
            busy: BTreeMap::new(),
            pipeline,
            changed: Vec::new(),
            findings: Findings::default(),
            news_topic: EventTopic::new(WorkspaceNews::TOPIC).map_err(ErrorReport::new)?,
            active: None,
            is_requested: false,
            last_scan_id: 0,
            has_scanned: false,
            refresh,
            config: context.config.clone(),
            assemble_config: host.assemble_config,
            reconciliation: None,
        };
        state.scan();
        Ok(state)
    }

    pub(crate) fn listing(&self) -> Result<Arc<Listing>, ErrorReport> {
        self.pipeline.catalog.listing()
    }

    /// Published state of a document, including deleted ones.
    pub(crate) fn document(&self, path: &DocumentPath) -> Option<&Arc<PublishedDocument>> {
        self.pipeline.catalog.get(path)
    }

    pub(crate) fn snapshot(&self) -> WorkspaceSnapshot {
        self.pipeline.catalog.snapshot()
    }

    /// Access to the files under the current rules.
    pub(crate) fn workspace(&self) -> &Arc<WorkspaceHandle> {
        &self.workspace
    }

    pub(crate) fn models(&self) -> &Arc<ModelCache> {
        self.pipeline.models()
    }

    /// Changes that subscribers have to know, in the order of their publication.
    pub(super) fn take_changed(&mut self) -> Vec<DocumentChanged> {
        std::mem::take(&mut self.changed)
    }

    /// What concerns the index since the last look.
    pub(super) fn take_news(&mut self) -> Option<WorkspaceNews> {
        let findings = std::mem::take(&mut self.findings);
        let is_empty = findings.published.is_empty()
            && findings.files.is_empty()
            && findings.weights.is_none()
            && findings.tokenizer.is_none()
            && !findings.has_scanned;
        (!is_empty).then(|| WorkspaceNews {
            findings,
            topic: self.news_topic.clone(),
        })
    }

    /// Scan summary for `workspace.status`.
    pub(crate) fn summary(&self) -> ScanSummary {
        self.pipeline.catalog.summary().clone()
    }

    /// Requests a scan. Requests that arrive while one is running are merged into one more scan.
    pub(super) fn scan(&mut self) {
        if self.active.is_some() {
            self.is_requested = true;
            return;
        }
        self.last_scan_id += 1;
        let (watch, reads_all) = self.refresh.begin_scan();
        let scan = ActiveScan {
            id: self.last_scan_id,
            source: if self.has_scanned {
                ObservationSource::Reconcile
            } else {
                ObservationSource::InitialScan
            },
            cancel: CancelToken::default(),
            seen: BTreeSet::new(),
            coverage: None,
            is_confirmed: false,
            is_root_lost: false,
            is_aborted: false,
            awaited: BTreeSet::new(),
            read_meanwhile: BTreeSet::new(),
            counted: 0,
            reads_all,
            started: self.clock.instant(),
        };
        self.scanner.submit(ScanTask::Enumerate {
            scan_id: scan.id,
            workspace: Arc::clone(&self.workspace),
            cancel: scan.cancel.clone(),
            // Inspection uses what the start has found.
            config: (self.mode == StartupMode::Full).then_some(self.assemble_config),
            watch,
        });
        self.active = Some(scan);
    }

    /// Starts over with other rules.
    fn restart_scan(&mut self) {
        if let Some(scan) = self.active.take() {
            scan.cancel.cancel();
            if scan.reads_all {
                self.refresh.read_all();
            }
        }
        // The new scan answers every request.
        self.is_requested = false;
        self.scan();
    }

    /// Follows the hints of the watcher.
    pub(super) fn on_hints(&mut self, mut hints: WatchHints) {
        self.findings.files.append(&mut hints.files);
        // It may have been a file or a directory with files.
        self.findings.files.extend(hints.gone.iter().cloned());
        let pipeline = &self.pipeline;
        let is_scanning = self.active.is_some();
        if self
            .refresh
            .on_hints(hints, is_scanning, |path| pipeline.has_below(path))
        {
            self.scan();
        }
    }

    /// Reads every document again.
    pub(super) fn read_all(&mut self) {
        self.refresh.read_all();
        self.scan();
    }

    pub(super) fn read_hinted(&mut self) {
        for path in self.refresh.take_due() {
            self.read(&path);
        }
        self.settle();
    }

    pub(super) fn configure(&mut self) {
        self.scanner.submit(ScanTask::Configure {
            workspace: Arc::clone(&self.workspace),
            config: self.assemble_config,
        });
    }

    /// Puts the configuration into effect if it has changed. If it is not valid, the previous one
    /// stays.
    pub(super) fn on_config(&mut self, read: ConfigRead) {
        self.scanner.pump();
        let Some(found) = read.found else {
            return;
        };
        if read.is_glance {
            let is_current = matches!(&found, Ok((active, _)) if self.config.is_current(active));
            if !is_current {
                self.refresh.plan_configure();
            }
            return;
        }
        let (active, rules) = match found {
            Ok(found) => found,
            Err((layer, report)) => return self.reject_config(layer, &report),
        };
        let had_failed = self.config.failure().is_some();
        let Some(old) = self.config.replace(active) else {
            if had_failed {
                self.log.info("the configuration files are valid again");
            }
            return;
        };
        let active = self.config.active();
        let (old, new) = (&old.effective, &active.effective);
        for change in changes(old, new) {
            let redact = |paths: Vec<String>| {
                let paths = paths.iter().map(|path| redact_key_path(path));
                paths.collect()
            };
            let event = WorkspaceConfigChangedEvent {
                layer: wire_layer(change.layer),
                sections: redact(change.sections),
                changed_paths: redact(change.key_paths),
                effective_at: self.clock.now(),
            };
            let events = &self.links.events;
            events.publish(topics::CONFIG_CHANGED, EventScope::Workspace, &event);
        }
        if old.index.weights != new.index.weights {
            self.findings.weights = Some(new.index.weights.clone());
        }
        if old.index.tokenizer != new.index.tokenizer {
            self.findings.tokenizer = Some(new.index.tokenizer);
        }
        if old.logging != new.logging {
            self.log.reload(&new.logging);
        }
        self.log.info("the configuration was reloaded");
        if old.history.series != new.history.series {
            self.pipeline.set_series(&new.history.series);
        }
        let changes_rules = old.workspace != new.workspace
            || old.index.include_ignored != new.index.include_ignored;
        if changes_rules {
            self.workspace = Arc::new(self.workspace.with_rules(rules));
            // The old rules have let these files be read. Another read replaces the result.
            let running = self.reads.running.values();
            let running: Vec<_> = running
                .map(|read| (read.path.clone(), read.space))
                .collect();
            for (path, size) in running {
                schedule(&mut self.reads, &mut self.pipeline, &path, size);
            }
            self.restart_scan();
        }
    }

    fn reject_config(&mut self, layer: ConfigLayerKind, report: &ErrorReport) {
        let details = report.primary().details();
        let key_path = match &details {
            Some(Value::Object(details)) => match details.get("key_path") {
                Some(Value::String(path)) => redact_key_path(path),
                _ => String::new(),
            },
            _ => String::new(),
        };
        let failure = ReloadFailure {
            layer,
            key_path,
            // Clients never see absolute paths.
            message: replace_paths(&report.primary().to_string(), |_| "<path>".to_owned()),
        };
        // Every scan reads the files again.
        if self.config.fail(failure) {
            self.log.failed("reloading the configuration", report);
        }
    }

    pub(super) fn on_batch(&mut self, batch: ScanBatch) {
        let Some(scan) = self.active.as_mut().filter(|scan| scan.id == batch.scan_id) else {
            return;
        };
        if scan.is_root_lost {
            return;
        }
        if self.mode == StartupMode::Inspect {
            scan.counted += u64::try_from(batch.entries.len()).unwrap_or_default();
            return;
        }
        for ScanEntry { path, stamp } in batch.entries {
            let must_read = match self.pipeline.catalog.get(&path) {
                // A deleted document that is back counts as new.
                None => true,
                Some(published) => {
                    scan.reads_all
                        || published.document.state() != DocumentState::Present
                        || published.stamp != Some(stamp)
                        // Another content was read since. These facts are about the older one.
                        || self.pipeline.is_coming(&path)
                        || is_recent(&stamp, &published.observed_at)
                }
            };
            if !self.pipeline.catalog.has(&path) {
                scan.awaited.insert(path.clone());
            }
            if must_read {
                schedule(&mut self.reads, &mut self.pipeline, &path, stamp.size);
            }
            scan.seen.insert(path);
        }
        self.start_reads();
    }

    pub(super) fn on_finished(&mut self, finished: ScanFinished) {
        let Some(scan) = self
            .active
            .as_mut()
            .filter(|scan| scan.id == finished.scan_id)
        else {
            let is_new = finished.watch.is_some_and(|report| report.is_new);
            if is_new && self.has_scanned && self.active.is_some() {
                // Only this scan could tell that hints are missing. The active one may have
                // trusted equal metadata.
                self.refresh.read_all();
                self.is_requested = true;
            }
            return;
        };
        let coverage = finished.coverage;
        scan.is_aborted |= coverage.is_aborted;
        let is_first = scan.source == ObservationSource::InitialScan;
        self.is_requested |= self.refresh.end_walk(finished.watch, is_first);
        if coverage.is_root_lost || scan.is_root_lost {
            scan.coverage = Some(coverage);
            self.lose_root();
            self.settle();
            return;
        }
        let mut unproven = Vec::new();
        let mut unseen = Vec::new();
        for path in self.pipeline.existing() {
            if scan.seen.contains(&path) {
                // The walk met it, perhaps before a failure.
            } else if coverage.is_aborted || is_uncovered(&path, &coverage) {
                unproven.push(path);
            } else {
                unseen.push(path);
            }
        }
        // Documents of an earlier run. Without a proof nothing is said about them.
        for path in self.pipeline.unresolved() {
            if !scan.seen.contains(&path) && !coverage.is_aborted && !is_uncovered(&path, &coverage)
            {
                unseen.push(path);
            }
        }
        scan.coverage = Some(coverage);
        scan.is_confirmed = unseen.is_empty();
        let source = scan.source;
        if !unseen.is_empty() {
            self.scanner.submit(ScanTask::Confirm {
                scan_id: scan.id,
                workspace: Arc::clone(&self.workspace),
                cancel: scan.cancel.clone(),
                paths: unseen,
            });
        }
        let now = self.clock.now();
        for path in unproven {
            self.conclude(&path, Gap::Unknown, &now, source);
        }
        self.settle();
    }

    pub(super) fn on_confirmed(&mut self, confirmed: ScanConfirmed) {
        self.scanner.pump();
        let Some(scan) = self
            .active
            .as_mut()
            .filter(|scan| scan.id == confirmed.scan_id)
        else {
            return;
        };
        scan.is_confirmed = true;
        scan.is_aborted |= confirmed.is_aborted;
        if confirmed.is_root_lost || scan.is_root_lost {
            self.lose_root();
            self.settle();
            return;
        }
        let source = scan.source;
        let now = self.clock.now();
        for (path, absence) in confirmed.results {
            match absence {
                Absence::Deleted => self.conclude(&path, Gap::Deleted, &now, source),
                Absence::Unknown if self.pipeline.is_known(&path) => {
                    self.conclude(&path, Gap::Unknown, &now, source);
                }
                // Only history knows it. A later scan tries again.
                Absence::Unknown => {}
                Absence::Listed => {
                    if !self.pipeline.catalog.has(&path)
                        && let Some(scan) = &mut self.active
                    {
                        scan.awaited.insert(path.clone());
                    }
                    self.read(&path);
                }
                // The rules leave it out now. That is not a deletion.
                Absence::Unlisted => self.forget(&path, Found::Missing),
            }
        }
        self.settle();
    }

    /// Marks every document as unknown, because the root is not the opened directory any more.
    ///
    /// Reads in progress are given up. Their results may come from another directory, and new
    /// documents would only be published to say that nothing is known about them.
    fn lose_root(&mut self) {
        self.reads.discard_all();
        self.unstable.clear();
        self.busy.clear();
        self.refresh.forget_hinted();
        self.pipeline.abandon_all();
        let source = match &mut self.active {
            Some(scan) => {
                scan.is_root_lost = true;
                // Nothing is left to find out, whether the search was started or not.
                scan.is_confirmed = true;
                scan.awaited.clear();
                scan.source
            }
            None => ObservationSource::Reconcile,
        };
        let now = self.clock.now();
        for path in self.pipeline.existing() {
            self.accept_gap(&path, Gap::Unknown, &now, source);
        }
    }

    /// Accepts a finding of the scan itself. The scan ends after it is published, so the list and
    /// the state of the scan change together.
    fn accept_gap(
        &mut self,
        path: &DocumentPath,
        gap: Gap,
        now: &Timestamp,
        source: ObservationSource,
    ) {
        self.accept(path, Observed::Gap(gap), now.clone(), source);
        if self.pipeline.is_coming(path)
            && let Some(scan) = &mut self.active
        {
            scan.awaited.insert(path.clone());
        }
    }

    fn accept(
        &mut self,
        path: &DocumentPath,
        observed: Observed,
        at: Timestamp,
        source: ObservationSource,
    ) {
        let seen = Seen {
            observed,
            at,
            source,
        };
        self.pipeline.accept(path, seen);
    }

    /// Plans a read of a file whose size may have changed.
    fn read(&mut self, path: &DocumentPath) {
        schedule(
            &mut self.reads,
            &mut self.pipeline,
            path,
            MAX_DOCUMENT_BYTES,
        );
    }

    /// Accepts what the scan found out about a document that it did not meet.
    ///
    /// A read at the same time may have seen something newer, or may be about to report something
    /// older. The order is not known, so the document is read once more.
    fn conclude(
        &mut self,
        path: &DocumentPath,
        gap: Gap,
        now: &Timestamp,
        source: ObservationSource,
    ) {
        let was_read = self
            .active
            .as_ref()
            .is_some_and(|scan| scan.read_meanwhile.contains(path));
        if was_read || self.reads.is_pending(path) {
            self.read(path);
        } else {
            self.accept_gap(path, gap, now, source);
        }
    }

    /// Removes a document that exists but does not belong to the workspace.
    fn forget(&mut self, path: &DocumentPath, found: Found) {
        self.reads.discard(path);
        self.unstable.remove(path);
        self.busy.remove(path);
        self.refresh.take_hinted(path);
        self.pipeline.forget(path, found);
    }

    /// Loads a document for a request that waits for it.
    pub(super) fn demand(&mut self, path: &DocumentPath) {
        self.pipeline.demand(path);
        self.reads.promote(path);
        self.readers.promote(|task| task.planned.path == *path);
        self.settle();
    }

    /// Finds the model of a content for the index.
    pub(super) fn request_model(&mut self, request: ModelRequest) {
        self.pipeline.request_model(request);
        self.settle();
    }

    pub(super) fn on_parsed(&mut self, done: ParseDone) {
        self.pipeline.parse_finished(done);
        self.settle();
    }

    pub(crate) fn on_history(&mut self, acks: &[HistoryAck], notice: Option<HistoryNotice>) {
        for ack in acks {
            self.pipeline.history_finished(ack);
        }
        if let Some(notice) = notice {
            // Every notice ends the round before it.
            self.reconciliation = None;
            let timers = &self.links.timers;
            timers.clear::<ReplayLagged>();
            timers.clear::<CompareHistory>();
            let is_synced = matches!(notice, HistoryNotice::Synced);
            self.pipeline.set_history_behind(!is_synced);
            match notice {
                HistoryNotice::RetryAt(at) => timers.set(at, ReplayLagged),
                HistoryNotice::ReconcileNeeded { round, known } => {
                    let known = known.into_iter().map(|known| (known.path.clone(), known));
                    self.reconciliation = Some(Reconciliation {
                        round,
                        known: known.collect(),
                        phase: ReconcilePhase::Waiting,
                    });
                }
                HistoryNotice::Synced | HistoryNotice::Failed => {}
            }
        }
        self.settle();
    }

    pub(crate) fn replay_history(&mut self) {
        self.pipeline.replay_history();
    }

    /// Returns whether history does not contain everything that was published.
    pub(super) fn is_history_behind(&self) -> bool {
        self.pipeline.is_history_behind()
    }

    pub(super) fn publish_late(&mut self) {
        self.pipeline.publish_late();
        self.settle();
    }

    /// Compares the next documents. The rest follows later, so that nobody has to wait.
    pub(super) fn compare_history(&mut self) {
        if let Some(Reconciliation { known, phase, .. }) = &mut self.reconciliation
            && let ReconcilePhase::Comparing(rest, must_search) = phase
        {
            for _ in 0..COMPARE_STEP {
                let Some(path) = rest.pop_first() else {
                    break;
                };
                *must_search |= self.pipeline.reconcile(&path, known.get(&path));
            }
        }
        self.settle();
    }

    /// Goes on with the comparison if nothing holds it up.
    fn advance_reconciliation(&mut self) {
        let is_scanning = self.active.is_some();
        let Some(reconciliation) = &mut self.reconciliation else {
            return;
        };
        if let ReconcilePhase::Waiting = reconciliation.phase
            && !is_scanning
        {
            let published = self.pipeline.catalog.paths();
            let paths = published.chain(reconciliation.known.keys());
            let paths = paths.cloned().collect();
            reconciliation.phase = ReconcilePhase::Comparing(paths, false);
        }
        let is_done = match &reconciliation.phase {
            ReconcilePhase::Waiting => false,
            ReconcilePhase::Comparing(rest, _) if !rest.is_empty() => {
                if self.pipeline.resubmitted() < MAX_RESUBMITTED {
                    self.links.timers.set(self.clock.instant(), CompareHistory);
                }
                false
            }
            ReconcilePhase::Comparing(_, false) => true,
            ReconcilePhase::Comparing(_, true) => {
                reconciliation.phase = ReconcilePhase::Searching;
                self.scan();
                false
            }
            ReconcilePhase::Searching => !is_scanning,
        };
        if is_done && let Some(Reconciliation { round, .. }) = self.reconciliation.take() {
            self.pipeline.finish_round(round);
        }
    }

    pub(crate) fn observe_view(&mut self, path: &DocumentPath, at: &Timestamp) {
        self.pipeline.observe_view(path, at);
    }

    pub(super) fn on_read(&mut self, done: ReadDone) {
        let ReadDone {
            path,
            generation,
            outcome,
            read_at,
            is_root_lost,
        } = done;
        self.reads.finish(&path);
        // A newer read is planned, or the document was discarded.
        if self.pipeline.is_current(&path, generation) {
            if is_root_lost {
                self.lose_root();
                // Only a scan can report the state, and only a scan notices when the root is back.
                if self.active.is_none() {
                    self.scan();
                }
            } else if outcome == ReadOutcome::Larger {
                // Still without an observation, so a scan goes on waiting for it.
                self.read(&path);
            } else {
                self.pipeline.end_read(&path);
                self.observe(&path, outcome, read_at);
                if let Some(scan) = &mut self.active {
                    scan.read_meanwhile.insert(path);
                }
            }
        }
        self.settle();
    }

    fn observe(&mut self, path: &DocumentPath, outcome: ReadOutcome, read_at: Timestamp) {
        let busy_since = self.busy.remove(path);
        let is_hinted = self.refresh.take_hinted(path);
        let gap = |gap| Observed::Gap(gap);
        let observed = match outcome {
            ReadOutcome::Readable(content) => Observed::Content(content),
            ReadOutcome::Unreadable(reason) => gap(Gap::Unreadable(reason)),
            // Asked for by a request only. A name that may not exist does not become a document.
            ReadOutcome::Unknown(_) if !self.is_member(path) => {
                return self.pipeline.settle_without_document(path, Found::Unknown);
            }
            ReadOutcome::Unknown(_) => gap(Gap::Unknown),
            ReadOutcome::Missing => gap(Gap::Deleted),
            // The caller reads it again.
            ReadOutcome::Larger => return,
            ReadOutcome::Rejected => return self.forget(path, Found::Rejected),
            ReadOutcome::Excluded => return self.forget(path, Found::Missing),
            ReadOutcome::Unstable | ReadOutcome::Busy => {
                let now = self.clock.instant();
                if self.unstable.is_empty() {
                    self.links.timers.set(now + RETRY_PAUSE, RetryReads);
                }
                self.unstable.insert(path.clone());
                let mut is_unreadable = false;
                if outcome == ReadOutcome::Busy {
                    let since = busy_since.unwrap_or(now);
                    self.busy.insert(path.clone(), since);
                    is_unreadable = now.duration_since(since) >= BUSY_LIMIT;
                }
                if is_unreadable {
                    gap(Gap::Unreadable(UnreadableReason::PermissionDenied))
                } else if self.pipeline.catalog.has(path) {
                    // It may never rest, so the index does not wait for it.
                    return self.pipeline.give_up_request(path);
                } else {
                    // The document is listed, so a file that never rests does not hold up the scan.
                    gap(Gap::Unknown)
                }
            }
        };
        let source = match &self.active {
            _ if is_hinted => ObservationSource::Watch,
            Some(scan) => scan.source,
            None => ObservationSource::Reconcile,
        };
        self.accept(path, observed, read_at, source);
    }

    /// Returns whether the document is published, about to be, or was found by the scan.
    fn is_member(&self, path: &DocumentPath) -> bool {
        let is_seen = |scan: &ActiveScan| scan.seen.contains(path);
        self.pipeline.is_known(path) || self.active.as_ref().is_some_and(is_seen)
    }

    pub(super) fn retry_reads(&mut self) {
        for path in std::mem::take(&mut self.unstable) {
            if self.pipeline.is_known(&path) {
                self.read(&path);
            }
        }
        self.settle();
    }

    fn start_reads(&mut self) {
        while let Some(planned) = self.reads.start_next(self.pipeline.has_space()) {
            let priority = planned.priority;
            let task = ReadTask {
                workspace: Arc::clone(&self.workspace),
                planned,
            };
            self.readers.submit(task, priority);
        }
    }

    /// Does what the pipeline asked for.
    fn attend(&mut self) {
        let news = self.pipeline.take_news();
        self.changed.extend(news.changed);
        self.findings.published.extend(news.published);
        if let Some(scan) = &mut self.active {
            for path in &news.settled {
                scan.awaited.remove(path);
            }
        }
        for path in &news.needed {
            self.read(path);
        }
        self.start_reads();
    }

    /// Ends the scan if nothing is left to do, and makes sure that changes become visible.
    ///
    /// Every handler that hands findings to the pipeline ends with this.
    fn settle(&mut self) {
        self.attend();
        let is_done = self.active.as_ref().is_some_and(|scan| {
            scan.coverage.is_some() && scan.is_confirmed && scan.awaited.is_empty()
        });
        if is_done && let Some(scan) = self.active.take() {
            let coverage = scan.coverage.unwrap_or_default();
            let state = if scan.is_root_lost || scan.is_aborted {
                ScanState::Error
            } else if coverage.has_other_gap || !coverage.failed_regions.is_empty() {
                ScanState::Incomplete
            } else {
                ScanState::Ready
            };
            self.pipeline.catalog.set_progress(ScanProgress {
                state,
                failed_regions: coverage.failed_regions,
                counted: (self.mode == StartupMode::Inspect).then_some(scan.counted),
            });
            if state == ScanState::Error && scan.reads_all {
                self.refresh.read_all();
            }
            self.log_scan(state, scan.started);
            self.has_scanned = true;
            self.findings.has_scanned = true;
            self.refresh_listing();
            self.refresh.end_scan();
            if std::mem::take(&mut self.is_requested) {
                self.scan();
            }
        } else if self.pipeline.catalog.is_changed()
            && !self.links.timers.is_set::<RefreshListing>()
        {
            // Later changes do not move the end of the window.
            let at = self.clock.instant() + MERGE_WINDOW;
            self.links.timers.set(at, RefreshListing);
        }
        self.advance_reconciliation();
        match self.pipeline.next_deadline() {
            Some(at) => self.links.timers.set(at, PublishLate),
            None => self.links.timers.clear::<PublishLate>(),
        }
    }

    /// Only the first scan and those without a result are of interest to everybody.
    fn log_scan(&self, state: ScanState, started: Instant) {
        let documents = self.pipeline.catalog.existing().count();
        let duration = self.clock.instant() - started;
        let message = format!("a scan ended as {state:?} with {documents} documents");
        if self.has_scanned {
            self.log.debug(&message);
        } else {
            self.log.info_after(&message, duration);
        }
    }

    pub(super) fn refresh_listing(&mut self) {
        self.links.timers.clear::<RefreshListing>();
        let catalog = &mut self.pipeline.catalog;
        if let Some(event) = catalog.refresh(self.clock.as_ref(), &self.log) {
            let topic = topics::SCAN_UPDATED;
            self.links
                .events
                .publish(topic, EventScope::Workspace, &event);
        }
    }

    #[cfg(test)]
    pub(crate) fn is_scanning(&self) -> bool {
        self.active.is_some()
    }

    #[cfg(test)]
    pub(crate) fn is_reconciling(&self) -> bool {
        self.reconciliation.is_some()
    }

    #[cfg(test)]
    pub(crate) fn last_scan_id(&self) -> u64 {
        self.last_scan_id
    }

    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool {
        let has_reads = !self.reads.running.is_empty() || !self.reads.waiting.is_empty();
        // Space that is not returned would hold up later reads.
        assert!(has_reads || (self.reads.background_bytes, self.reads.urgent_bytes) == (0, 0));
        // Either the history is complete, or it waits for the next attempt.
        let is_recorded =
            !self.pipeline.is_history_behind() || self.links.timers.is_set::<ReplayLagged>();
        self.active.is_none() && !has_reads && self.pipeline.is_idle() && is_recorded
    }

    #[cfg(test)]
    pub(crate) fn running_reads(&self) -> usize {
        self.reads.running.len()
    }

    #[cfg(test)]
    pub(crate) fn pipeline(&self) -> &Pipeline {
        &self.pipeline
    }
}

pub(super) fn wire_layer(layer: ConfigLayerKind) -> wire::ConfigLayerKind {
    match layer {
        ConfigLayerKind::Shared => wire::ConfigLayerKind::Shared,
        ConfigLayerKind::Local => wire::ConfigLayerKind::Local,
    }
}

/// Plans a read and registers its number. Takes both parts, because a scan is borrowed meanwhile.
fn schedule(reads: &mut ReadQueue, pipeline: &mut Pipeline, path: &DocumentPath, size: u64) {
    let priority = pipeline.priority(path);
    reads.schedule(path, size, priority, || pipeline.begin_read(path));
}

/// Returns whether the scan could not examine the location of a path.
///
/// Unknown rules do not count. The directory was read, only its rules were not.
fn is_uncovered(path: &DocumentPath, coverage: &Coverage) -> bool {
    let is_gap = |region: &DocumentPath| {
        coverage
            .failed_regions
            .get(region)
            .is_some_and(|reason| *reason != CoverageReason::RuleUnavailable)
    };
    let mut region = Some(path.clone());
    while let Some(current) = region {
        if is_gap(&current) {
            return true;
        }
        region = current.parent();
    }
    false
}

/// Returns whether the file changed so shortly before it was read that equal facts prove nothing.
fn is_recent(stamp: &FileStamp, read_at: &Timestamp) -> bool {
    let modified = stamp.modified.map(to_timestamp);
    let modified = modified.and_then(|time| time.unix_millis().ok());
    match (modified, read_at.unix_millis()) {
        (Some(modified), Ok(read_at)) => read_at.saturating_sub(modified) < COARSE_TIME_MS,
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn path(number: u64) -> DocumentPath {
        DocumentPath::new(format!("{number:04}.md")).unwrap()
    }

    fn plan(queue: &mut ReadQueue, number: u64, size: u64, priority: Priority) {
        queue.schedule(&path(number), size, priority, || number);
    }

    /// Reads that start at the same time never need more memory than allowed, whether the sizes
    /// are known, unknown or wrong.
    #[test]
    fn reads_in_progress_stay_inside_their_budget() {
        for size in [3 * 1024 * 1024, MAX_DOCUMENT_BYTES, u64::MAX] {
            for priority in [Priority::Background, Priority::Interactive] {
                let mut queue = ReadQueue::default();
                for number in 0..100 {
                    plan(&mut queue, number, size, priority);
                }
                let mut started = 0;
                let mut running = std::collections::VecDeque::new();
                loop {
                    while let Some(read) = queue.start_next(true) {
                        started += 1;
                        running.push_back(read);
                    }
                    let reserved: u64 = running.iter().map(|read| read.space).sum();
                    assert!(reserved <= MAX_READ_BYTES);
                    assert_eq!(reserved, queue.background_bytes + queue.urgent_bytes);
                    // The space is free again only after the result was taken.
                    let Some(read) = running.pop_front() else {
                        break;
                    };
                    queue.finish(&read.path);
                }
                assert_eq!(started, 100);
                assert_eq!((queue.background_bytes, queue.urgent_bytes), (0, 0));
            }
        }
    }

    #[test]
    fn a_document_is_never_read_twice_at_the_same_time() {
        let mut queue = ReadQueue::default();
        plan(&mut queue, 1, 1, Priority::Background);
        assert_eq!(queue.start_next(true).unwrap().space, 1);
        queue.schedule(&path(1), 5, Priority::Background, || 7);
        // Merged with the read that waits already.
        queue.schedule(&path(1), 6, Priority::Background, || panic!("a new number"));
        assert_eq!(queue.start_next(true), None);
        queue.finish(&path(1));
        let next = queue.start_next(true).unwrap();
        assert_eq!((next.generation, next.space), (7, 6));
        queue.schedule(&path(1), 5, Priority::Background, || 8);
        queue.discard_all();
        queue.finish(&path(1));
        assert_eq!(queue.start_next(true), None);
        assert!(queue.running.is_empty());
    }

    #[test]
    fn requested_documents_are_read_first() {
        let mut queue = ReadQueue::default();
        for number in 0..5 {
            plan(&mut queue, number, 1, Priority::Background);
        }
        queue.promote(&path(3));
        queue.promote(&path(9));
        plan(&mut queue, 4, 1, Priority::Interactive);
        let mut next = |has_space| queue.start_next(has_space).map(|read| read.path);
        assert_eq!(next(false), Some(path(3)));
        assert_eq!(next(false), Some(path(4)));
        // The parser is behind, so nothing else is read.
        assert_eq!(next(false), None);
        assert_eq!(next(true), Some(path(0)));
    }
}
