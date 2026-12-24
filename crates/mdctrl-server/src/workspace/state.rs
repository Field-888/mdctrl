//! Scan results become published documents on the dispatcher thread.
//!
//! A scan has three parts. The walk reports what exists. Documents that it did not meet are looked
//! up in directory listings, and only a listing without the name proves a deletion. New documents
//! are read. The scan is complete when every new document has its first observation.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use mdctrl_core::{DocumentState, ErrorReport, ObservationSource};
use mdctrl_protocol::domain::workspace::{ScanState, ScanSummary, topics};
use mdctrl_protocol::{CoverageReason, DocumentPath, EventScope, Timestamp};

use super::catalog::{Catalog, Listing, Observed, ScanProgress};
use super::path::WorkspaceHandle;
use super::read::{MAX_DOCUMENT_BYTES, ReadOutcome};
use super::rules::ScanRules;
use super::scan::{
    Absence, Coverage, FileStamp, ScanBatch, ScanConfirmed, ScanEntry, ScanFinished, ScanTask,
};
use crate::assembly::{ServiceContext, ServiceLinks, StartupMode, WorkerPool, report_end};
use crate::dispatch::{CancelToken, CommandBody};
use crate::logging::Log;
use crate::util::{Clock, to_timestamp};

/// Longest time that a change waits before clients can see it in the list.
const MERGE_WINDOW: Duration = Duration::from_millis(250);
/// Pause before a file that kept changing is read again.
const RETRY_PAUSE: Duration = Duration::from_millis(500);
/// A file changed this shortly before it was read may have changed again with the same time.
const COARSE_TIME_MS: i64 = 2_000;

const SCAN_CAPACITY: usize = 4;
const READ_THREADS: usize = 2;
const MAX_READS: usize = 256;
const MAX_READ_BYTES: u64 = 64 * 1024 * 1024;

/// Timer: replaces the listing.
pub(super) struct RefreshListing;

impl CommandBody for RefreshListing {
    const NAME: &'static str = "workspace.refresh_listing";
}

/// Timer: reads the documents again that were not stable.
pub(super) struct RetryReads;

impl CommandBody for RetryReads {
    const NAME: &'static str = "workspace.retry_reads";
}

/// Result of a document read.
pub(super) struct ReadDone {
    pub path: DocumentPath,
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
    path: DocumentPath,
    /// Bytes reserved for the content.
    space: u64,
}

/// Reads that are waiting or running, at most one per document.
///
/// A read is running until its result was taken out of the queue of the dispatcher. So the limit
/// also covers contents that wait there.
#[derive(Default)]
struct ReadQueue {
    waiting: BTreeMap<DocumentPath, u64>,
    running: BTreeMap<DocumentPath, u64>,
    /// Running reads whose results nobody wants.
    unwanted: BTreeSet<DocumentPath>,
    running_bytes: u64,
}

impl ReadQueue {
    /// Plans a read of a file with a known size. If the file has grown, the read says so and is
    /// planned again.
    fn schedule(&mut self, path: DocumentPath, size: u64) {
        // A larger file is refused after its metadata was read.
        self.waiting.insert(path, size.min(MAX_DOCUMENT_BYTES));
    }

    /// Plans a read of a file whose size may have changed.
    fn schedule_unknown(&mut self, path: DocumentPath) {
        self.schedule(path, MAX_DOCUMENT_BYTES);
    }

    fn is_pending(&self, path: &DocumentPath) -> bool {
        self.waiting.contains_key(path) || self.running.contains_key(path)
    }

    /// Drops every read.
    fn discard_all(&mut self) {
        self.waiting.clear();
        self.unwanted.extend(self.running.keys().cloned());
    }

    /// Drops every read of a document.
    fn discard(&mut self, path: &DocumentPath) {
        self.waiting.remove(path);
        if self.running.contains_key(path) {
            self.unwanted.insert(path.clone());
        }
    }

    /// Takes the next read that fits into the limits.
    fn start_next(&mut self) -> Option<(DocumentPath, u64)> {
        if self.running.len() >= MAX_READS {
            return None;
        }
        let is_startable = |path: &DocumentPath, size: u64| {
            !self.running.contains_key(path)
                && (self.running.is_empty() || self.running_bytes + size <= MAX_READ_BYTES)
        };
        let (path, size) = self
            .waiting
            .iter()
            .find(|(path, size)| is_startable(path, **size))
            .map(|(path, size)| (path.clone(), *size))?;
        self.waiting.remove(&path);
        self.running.insert(path.clone(), size);
        self.running_bytes += size;
        Some((path, size))
    }

    /// Ends a read. Returns whether its result counts, that is, no newer read is waiting and the
    /// document was not discarded.
    fn finish(&mut self, path: &DocumentPath) -> bool {
        self.running_bytes -= self.running.remove(path).unwrap_or_default();
        let is_unwanted = self.unwanted.remove(path);
        !is_unwanted && !self.waiting.contains_key(path)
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
    /// New documents without an observation.
    first_reads: BTreeSet<DocumentPath>,
    /// Documents that were read while the scan was running.
    read_meanwhile: BTreeSet<DocumentPath>,
    /// Documents counted without reading them.
    counted: u64,
}

/// State of the workspace service.
pub(crate) struct WorkspaceState {
    mode: StartupMode,
    clock: Arc<dyn Clock>,
    log: Log,
    links: ServiceLinks,
    workspace: Arc<WorkspaceHandle>,
    scanner: WorkerPool<ScanTask>,
    readers: WorkerPool<ReadTask>,
    reads: ReadQueue,
    unstable: BTreeSet<DocumentPath>,
    catalog: Catalog,
    active: Option<ActiveScan>,
    /// Another scan that starts when the active one has ended.
    is_requested: bool,
    last_scan_id: u64,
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
    pub(crate) fn start(context: &ServiceContext) -> Result<Self, ErrorReport> {
        let host = &context.host;
        let root = context.workspace.root().path();
        let rules = ScanRules::new(root, &context.config.active().effective)?;
        let workspace = WorkspaceHandle::new(Arc::clone(&host.fs), context.anchor.clone(), rules);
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
        let readers = WorkerPool::start(
            &context.threads,
            "mdctrl-io",
            read_threads,
            MAX_READS,
            &context.inbox,
            move |task: ReadTask, inbox| {
                let done = |outcome, read_at, is_root_lost| ReadDone {
                    path: task.path.clone(),
                    outcome,
                    read_at,
                    is_root_lost,
                };
                let work = || {
                    let workspace = &task.workspace;
                    let (outcome, read_at) = workspace.read(&task.path, task.space, clock.as_ref());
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
            workspace: Arc::new(workspace),
            scanner,
            readers,
            reads: ReadQueue::default(),
            unstable: BTreeSet::new(),
            catalog: Catalog::new(host.clock.as_ref()),
            active: None,
            is_requested: false,
            last_scan_id: 0,
        };
        state.scan();
        Ok(state)
    }

    pub(crate) fn listing(&self) -> Result<Arc<Listing>, ErrorReport> {
        self.catalog.listing()
    }

    /// Scan summary for `workspace.status`.
    pub(crate) fn summary(&self) -> ScanSummary {
        self.catalog.summary().clone()
    }

    /// Requests a scan. Requests that arrive while one is running are merged into one more scan.
    pub(super) fn scan(&mut self) {
        if self.active.is_some() {
            self.is_requested = true;
            return;
        }
        self.last_scan_id += 1;
        let is_first = self.last_scan_id == 1;
        let scan = ActiveScan {
            id: self.last_scan_id,
            source: if is_first {
                ObservationSource::InitialScan
            } else {
                ObservationSource::Reconcile
            },
            cancel: CancelToken::default(),
            seen: BTreeSet::new(),
            coverage: None,
            is_confirmed: false,
            is_root_lost: false,
            is_aborted: false,
            first_reads: BTreeSet::new(),
            read_meanwhile: BTreeSet::new(),
            counted: 0,
        };
        self.scanner.submit(ScanTask::Enumerate {
            scan_id: scan.id,
            workspace: Arc::clone(&self.workspace),
            cancel: scan.cancel.clone(),
        });
        self.active = Some(scan);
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
            let must_read = match self.catalog.get(&path) {
                // A deleted document that is back counts as new.
                None => true,
                Some(published) => {
                    published.document.state() != DocumentState::Present
                        || published.stamp != Some(stamp)
                        || is_recent(&stamp, &published.observed_at)
                }
            };
            if !self.catalog.has(&path) {
                scan.first_reads.insert(path.clone());
            }
            if must_read {
                self.reads.schedule(path.clone(), stamp.size);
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
            return;
        };
        let coverage = finished.coverage;
        scan.is_aborted |= coverage.is_aborted;
        if coverage.is_root_lost || scan.is_root_lost {
            scan.coverage = Some(coverage);
            self.lose_root();
            self.settle();
            return;
        }
        let mut unproven = Vec::new();
        let mut unseen = Vec::new();
        for path in self.catalog.existing() {
            if scan.seen.contains(path) {
                // The walk met it, perhaps before a failure.
            } else if coverage.is_aborted || is_uncovered(path, &coverage) {
                unproven.push(path.clone());
            } else {
                unseen.push(path.clone());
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
            self.conclude(&path, Observed::Unknown, &now, source);
        }
        self.start_reads();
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
                Absence::Deleted => self.conclude(&path, Observed::Deleted, &now, source),
                Absence::Unknown => self.conclude(&path, Observed::Unknown, &now, source),
                Absence::Listed => self.reads.schedule_unknown(path),
                // The rules leave it out now. That is not a deletion.
                Absence::Unlisted => self.forget(&path),
            }
        }
        self.start_reads();
        self.settle();
    }

    /// Marks every document as unknown, because the root is not the opened directory any more.
    ///
    /// Reads in progress are given up. Their results may come from another directory, and new
    /// documents would only be published to say that nothing is known about them.
    fn lose_root(&mut self) {
        self.reads.discard_all();
        self.unstable.clear();
        let source = match &mut self.active {
            Some(scan) => {
                scan.is_root_lost = true;
                // Nothing is left to find out, whether the search was started or not.
                scan.is_confirmed = true;
                scan.first_reads.clear();
                scan.source
            }
            None => ObservationSource::Reconcile,
        };
        let now = self.clock.now();
        let known: Vec<_> = self.catalog.existing().cloned().collect();
        for path in known {
            self.catalog
                .publish(&path, Observed::Unknown, now.clone(), source);
        }
    }

    /// Publishes what the scan found out about a document that it did not meet.
    ///
    /// A read at the same time may have seen something newer, or may be about to report something
    /// older. The order is not known, so the document is read once more.
    fn conclude(
        &mut self,
        path: &DocumentPath,
        observed: Observed,
        now: &Timestamp,
        source: ObservationSource,
    ) {
        let was_read = self
            .active
            .as_ref()
            .is_some_and(|scan| scan.read_meanwhile.contains(path));
        if was_read || self.reads.is_pending(path) {
            self.reads.schedule_unknown(path.clone());
        } else {
            self.catalog.publish(path, observed, now.clone(), source);
        }
    }

    /// Removes a document that exists but does not belong to the workspace.
    fn forget(&mut self, path: &DocumentPath) {
        self.reads.discard(path);
        self.unstable.remove(path);
        self.catalog.remove(path);
    }

    pub(super) fn on_read(&mut self, done: ReadDone) {
        self.readers.pump();
        let ReadDone {
            path,
            outcome,
            read_at,
            is_root_lost,
        } = done;
        let is_wanted = self.reads.finish(&path);
        if is_wanted && is_root_lost {
            self.lose_root();
            // Only a scan can report the state, and only a scan notices when the root is back.
            if self.active.is_none() {
                self.scan();
            }
        } else if is_wanted && outcome == ReadOutcome::Larger {
            // Still without an observation, so a scan goes on waiting for it.
            self.reads.schedule_unknown(path);
        } else if is_wanted {
            self.observe(&path, outcome, read_at);
            if let Some(scan) = &mut self.active {
                scan.first_reads.remove(&path);
                scan.read_meanwhile.insert(path);
            }
        }
        self.start_reads();
        self.settle();
    }

    fn observe(&mut self, path: &DocumentPath, outcome: ReadOutcome, read_at: Timestamp) {
        let is_known = self.catalog.has(path);
        let observed = match outcome {
            ReadOutcome::Readable(bytes) => Observed::Present(bytes),
            ReadOutcome::Unreadable(reason) => Observed::Unreadable(reason),
            ReadOutcome::Unknown(_) => Observed::Unknown,
            ReadOutcome::Missing if is_known => Observed::Deleted,
            // It came and went before anyone saw it.
            ReadOutcome::Missing => return,
            // The caller reads it again.
            ReadOutcome::Larger => return,
            ReadOutcome::Rejected | ReadOutcome::Excluded => return self.forget(path),
            ReadOutcome::Unstable => {
                if self.unstable.is_empty() {
                    let at = self.clock.instant() + RETRY_PAUSE;
                    self.links.timers.set(at, RetryReads);
                }
                self.unstable.insert(path.clone());
                if is_known {
                    return;
                }
                // The document is listed, so a file that never rests does not hold up the scan.
                Observed::Unknown
            }
        };
        let source = match &self.active {
            Some(scan) => scan.source,
            None => ObservationSource::Reconcile,
        };
        self.catalog.publish(path, observed, read_at, source);
    }

    pub(super) fn retry_reads(&mut self) {
        for path in std::mem::take(&mut self.unstable) {
            if self.catalog.has(&path) {
                self.reads.schedule_unknown(path);
            }
        }
        self.start_reads();
    }

    fn start_reads(&mut self) {
        while let Some((path, space)) = self.reads.start_next() {
            self.readers.submit(ReadTask {
                workspace: Arc::clone(&self.workspace),
                path,
                space,
            });
        }
    }

    /// Ends the scan if nothing is left to do, and makes sure that changes become visible.
    fn settle(&mut self) {
        let is_done = self.active.as_ref().is_some_and(|scan| {
            scan.coverage.is_some() && scan.is_confirmed && scan.first_reads.is_empty()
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
            self.catalog.set_progress(ScanProgress {
                state,
                failed_regions: coverage.failed_regions,
                counted: (self.mode == StartupMode::Inspect).then_some(scan.counted),
            });
            self.refresh_listing();
            if std::mem::take(&mut self.is_requested) {
                self.scan();
            }
        } else if self.catalog.is_changed() && !self.links.timers.is_set::<RefreshListing>() {
            // Later changes do not move the end of the window.
            let at = self.clock.instant() + MERGE_WINDOW;
            self.links.timers.set(at, RefreshListing);
        }
    }

    pub(super) fn refresh_listing(&mut self) {
        self.links.timers.clear::<RefreshListing>();
        if let Some(event) = self.catalog.refresh(self.clock.as_ref(), &self.log) {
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
    pub(crate) fn last_scan_id(&self) -> u64 {
        self.last_scan_id
    }

    #[cfg(test)]
    pub(crate) fn is_idle(&self) -> bool {
        let has_reads = !self.reads.running.is_empty() || !self.reads.waiting.is_empty();
        // Space that is not returned would hold up later reads.
        assert!(has_reads || self.reads.running_bytes == 0);
        self.active.is_none() && !has_reads
    }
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

    /// Reads that start at the same time never need more memory than allowed, whether the sizes
    /// are known, unknown or wrong.
    #[test]
    fn reads_in_progress_stay_inside_their_budget() {
        for is_known in [true, false] {
            let mut queue = ReadQueue::default();
            for number in 0..100 {
                if is_known {
                    queue.schedule(path(number), 3 * 1024 * 1024);
                } else {
                    queue.schedule_unknown(path(number));
                }
            }
            let mut started = 0;
            let mut running = std::collections::VecDeque::new();
            loop {
                while let Some(read) = queue.start_next() {
                    started += 1;
                    running.push_back(read);
                }
                let reserved: u64 = running.iter().map(|(_, space)| space).sum();
                assert!(reserved <= MAX_READ_BYTES);
                assert_eq!(reserved, queue.running_bytes);
                // The space is free again only after the result was taken.
                let Some((path, _)) = running.pop_front() else {
                    break;
                };
                assert!(queue.finish(&path));
            }
            assert_eq!((started, queue.running_bytes), (100, 0));
        }
    }

    #[test]
    fn a_document_is_never_read_twice_at_the_same_time() {
        let mut queue = ReadQueue::default();
        queue.schedule(path(1), 1);
        assert_eq!(queue.start_next(), Some((path(1), 1)));
        queue.schedule_unknown(path(1));
        assert_eq!(queue.start_next(), None);
        // A newer read is waiting, so this result does not count.
        assert!(!queue.finish(&path(1)));
        assert_eq!(queue.start_next(), Some((path(1), MAX_DOCUMENT_BYTES)));
        queue.discard_all();
        assert!(!queue.finish(&path(1)));
        assert!(queue.running.is_empty() && queue.unwanted.is_empty());
    }
}
