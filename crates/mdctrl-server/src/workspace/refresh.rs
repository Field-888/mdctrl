//! Decides when the files are looked at again. Lives on the dispatcher thread.
//!
//! Hints about documents lead to reads, all others to scans. A periodic scan finds what no hint has
//! told. It runs often while nothing is watched, or when others can change the files without a hint.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use mdctrl_core::ErrorReport;
use mdctrl_protocol::DocumentPath;

use super::WorkspaceHandle;
use super::watch::{WatchAccess, WatchHints, WatchReport, WatchTree};
use crate::assembly::{ServiceContext, ServiceLinks, StartupMode};
use crate::dispatch::CommandBody;
use crate::logging::Log;
use crate::model::PathDebouncer;
use crate::util::Clock;

/// Pause between two scans while changes are watched.
const CHECK_PAUSE: Duration = Duration::from_secs(5 * 60);
/// Shortest pause between two scans while they are not.
const POLL_PAUSE: Duration = Duration::from_secs(10);
/// A walk takes at most this part of the time while nothing is watched.
const POLL_FACTOR: u32 = 20;
/// Pause before another watcher is started after a failure.
const RETRY_PAUSE: Duration = Duration::from_secs(60);
/// Changes of directories and of the configuration wait this long for others.
const QUIET: Duration = Duration::from_millis(150);

/// Timer: the periodic scan.
pub(super) struct Poll;

impl CommandBody for Poll {
    const NAME: &'static str = "workspace.poll";
}

/// Timer: a scan because of hints.
pub(super) struct Rescan;

impl CommandBody for Rescan {
    const NAME: &'static str = "workspace.rescan";
}

/// Timer: a scan that reads every document, because hints were missing again.
pub(super) struct ReadAll;

impl CommandBody for ReadAll {
    const NAME: &'static str = "workspace.read_all";
}

/// Timer: reads the documents that hints were about.
pub(super) struct ReadHinted;

impl CommandBody for ReadHinted {
    const NAME: &'static str = "workspace.read_hinted";
}

/// Timer: reads the configuration.
pub(super) struct Configure;

impl CommandBody for Configure {
    const NAME: &'static str = "workspace.configure";
}

pub(super) struct Refresh {
    clock: Arc<dyn Clock>,
    log: Log,
    links: ServiceLinks,
    /// `None` in inspection, which looks at the files once.
    tree: Option<WatchTree>,
    /// Others can change the files without a hint.
    is_remote: bool,
    is_watching: bool,
    /// No watcher is started before.
    retry_at: Option<Instant>,
    /// Why nothing is watched, as it was logged.
    last_failure: Option<String>,
    documents: PathDebouncer,
    /// Documents that are read because of a hint.
    hinted: BTreeSet<DocumentPath>,
    /// Hints are missing, so equal metadata proves nothing.
    must_read_all: bool,
    /// Directories have changed since the running scan began.
    must_rescan: bool,
    /// When hints were missing last.
    last_loss: Option<Instant>,
    walk_started: Instant,
    last_walk: Duration,
    last_end: Instant,
}

impl Refresh {
    pub(super) fn start(
        context: &ServiceContext,
        workspace: &Arc<WorkspaceHandle>,
    ) -> Result<Self, ErrorReport> {
        let host = &context.host;
        let tree = match context.mode {
            StartupMode::Full => Some(WatchTree::start(
                host.watch.clone(),
                Arc::clone(workspace),
                &context.threads,
                &context.inbox,
            )?),
            StartupMode::Inspect => None,
        };
        let now = host.clock.instant();
        Ok(Self {
            clock: Arc::clone(&host.clock),
            log: host.log.clone(),
            links: context.links.clone(),
            is_remote: tree.is_some() && (host.watch.is_remote)(&workspace.root),
            tree,
            is_watching: false,
            retry_at: None,
            last_failure: None,
            documents: PathDebouncer::default(),
            hinted: BTreeSet::new(),
            must_read_all: false,
            must_rescan: false,
            last_loss: None,
            walk_started: now,
            last_walk: Duration::ZERO,
            last_end: now,
        })
    }

    /// Notes that a scan starts, which answers every hint so far. Returns what it sets up the
    /// watcher with, and whether it has to read every document.
    pub(super) fn begin_scan(&mut self) -> (Option<WatchAccess>, bool) {
        let timers = &self.links.timers;
        timers.clear::<Poll>();
        timers.clear::<Rescan>();
        self.must_rescan = false;
        if self.must_read_all {
            timers.clear::<ReadAll>();
        }
        self.walk_started = self.clock.instant();
        let may_start = self.retry_at.is_none_or(|at| self.walk_started >= at);
        let access = self.tree.as_ref().map(|tree| tree.for_scan(may_start));
        (access, std::mem::take(&mut self.must_read_all))
    }

    /// Notes that hints are missing. The next scan reads every document.
    pub(super) fn read_all(&mut self) {
        self.must_read_all = true;
    }

    /// Notes what a walk has found out about the watcher. Returns whether another scan has to
    /// follow at once. `is_first` tells that this one reads every document in any case.
    pub(super) fn end_walk(&mut self, report: Option<WatchReport>, is_first: bool) -> bool {
        self.last_walk = self.clock.instant() - self.walk_started;
        let Some(report) = report else {
            return false;
        };
        if let Some(reason) = report.failure {
            self.lose_watcher(reason);
            return false;
        }
        if report.is_active {
            self.retry_at = None;
            self.last_failure = None;
            if !self.is_watching {
                self.log.info("changes of the workspace are watched");
            }
        }
        self.is_watching = report.is_active;
        let is_recovered = report.is_new && !is_first;
        self.must_read_all |= is_recovered;
        self.must_rescan |= report.must_repeat;
        // Nobody waits for the end of the first scan because of earlier ones.
        is_recovered || (is_first && report.must_repeat)
    }

    /// Plans the next periodic scan.
    pub(super) fn end_scan(&mut self) {
        self.last_end = self.clock.instant();
        if self.tree.is_some() {
            self.links.timers.set(self.last_end + self.pause(), Poll);
        }
        if std::mem::take(&mut self.must_rescan) {
            self.plan_rescan();
        }
    }

    /// Scans again soon. Directories that never rest take at most half of the time.
    fn plan_rescan(&self) {
        let timers = &self.links.timers;
        if !timers.is_set::<Rescan>() {
            let at = (self.clock.instant() + QUIET).max(self.last_end + self.last_walk);
            timers.set(at, Rescan);
        }
    }

    fn pause(&self) -> Duration {
        if self.is_watching && !self.is_remote {
            CHECK_PAUSE
        } else {
            POLL_PAUSE.max(self.last_walk * POLL_FACTOR)
        }
    }

    fn lose_watcher(&mut self, reason: String) {
        self.is_watching = false;
        self.retry_at = Some(self.clock.instant() + RETRY_PAUSE);
        if self.last_failure.as_ref() != Some(&reason) {
            let pause = self.pause().as_secs();
            self.log.warn(&format!(
                "changes are not watched, the files are checked every {pause} s instead: {reason}"
            ));
            self.last_failure = Some(reason);
        }
    }

    /// Sorts hints into timers. `has_below` tells whether there are documents in a directory. While
    /// a scan is running, the next one is planned at its end. Returns whether a scan has to start at
    /// once.
    pub(super) fn on_hints(
        &mut self,
        hints: WatchHints,
        is_scanning: bool,
        has_below: impl Fn(&DocumentPath) -> bool,
    ) -> bool {
        let now = self.clock.instant();
        for path in hints.documents {
            self.documents.hint(path, now);
        }
        self.plan_reads();
        if hints.must_reload {
            self.plan_configure();
        }
        if hints.must_scan || hints.gone.iter().any(has_below) {
            if is_scanning {
                self.must_rescan = true;
            } else {
                self.plan_rescan();
            }
        }
        if hints.is_overflow {
            let pause = POLL_PAUSE.max(self.last_walk * POLL_FACTOR);
            let earliest = self.last_loss.replace(now).map_or(now, |last| last + pause);
            if earliest > now {
                // Reading everything causes events as well and must not lead to itself.
                let timers = &self.links.timers;
                if !timers.is_set::<ReadAll>() {
                    timers.set(earliest, ReadAll);
                }
            } else {
                self.must_read_all = true;
                self.log
                    .warn("too many files have changed at once, every document is read again");
            }
            if hints.failure.is_none() {
                return earliest <= now;
            }
        }
        let is_lost = hints.failure.is_some();
        if let Some(reason) = hints.failure {
            self.lose_watcher(reason);
        }
        is_lost
    }

    /// Reads the configuration when nobody has changed it for a moment.
    pub(super) fn plan_configure(&self) {
        let at = self.clock.instant() + QUIET;
        self.links.timers.set(at, Configure);
    }

    fn plan_reads(&self) {
        let timers = &self.links.timers;
        match self.documents.next_deadline() {
            Some(at) => timers.set(at, ReadHinted),
            None => timers.clear::<ReadHinted>(),
        }
    }

    /// Documents whose hints have ended.
    pub(super) fn take_due(&mut self) -> Vec<DocumentPath> {
        let due = self.documents.take_due(self.clock.instant());
        self.plan_reads();
        self.hinted.extend(due.iter().cloned());
        due
    }

    /// Tells once whether a hint was the reason to read a document.
    pub(super) fn take_hinted(&mut self, path: &DocumentPath) -> bool {
        self.hinted.remove(path)
    }

    pub(super) fn forget_hinted(&mut self) {
        self.hinted.clear();
    }
}
