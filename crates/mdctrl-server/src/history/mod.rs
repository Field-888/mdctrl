//! Persistent document history in `history.db`.
//!
//! The dispatcher hands over every observation before it is published and never waits. One thread
//! owns the database, records the observations in order and reports what they led to.

mod ids;
mod lag;
mod open;
mod queue;
mod replay;
mod schema;
mod service;
#[cfg(test)]
mod testing;
mod worker;
mod writer;

use std::time::Instant;

use mdctrl_core::workspace::HistorySeriesConfig;
use mdctrl_core::{
    DocumentObservation, DocumentState, ErrorReport, HistoryNodeKind, ObservationSource,
    SeriesPolicy,
};
use mdctrl_protocol::{ByteSize, DocumentPath, DocumentVersion, HistoryNodeId, Timestamp};

use self::queue::HistoryQueue;
use self::worker::{FIRST_PAUSE, Worker};
use crate::assembly::ServiceContext;

#[cfg(test)]
pub(crate) use open::Step;
pub(crate) use open::{HistoryDatabase, HistoryPlace, KnownPath, StepHook};
pub(crate) use service::{ObserveView, ReplayLagged, service};

const THREAD: &str = "mdctrl-history";

/// Number of an observation in this process run, whether or not there is a database. It is never
/// used twice.
#[derive(Clone, Copy, Debug, Default, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) struct InputSeq(pub u64);

/// Observation as history records it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct HistoryInput {
    pub seq: InputSeq,
    pub path: DocumentPath,
    pub state: DocumentState,
    pub version: Option<DocumentVersion>,
    pub size: Option<ByteSize>,
    pub observed_at: Timestamp,
    pub source: ObservationSource,
}

impl HistoryInput {
    pub(crate) fn new(seq: InputSeq, observation: &DocumentObservation) -> Self {
        Self {
            seq,
            path: observation.path.clone(),
            state: observation.state,
            version: observation.version.clone(),
            size: observation.size,
            observed_at: observation.observed_at.clone(),
            source: observation.source,
        }
    }
}

/// Change that an observation led to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Recorded {
    pub kind: HistoryNodeKind,
    pub node_id: HistoryNodeId,
    /// The change began the node.
    pub is_new_node: bool,
    pub observed_at: Timestamp,
}

/// What became of an observation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) enum HistoryResult {
    /// Recorded. `None` when it repeats what was known.
    Committed(Option<Recorded>),
    /// Not recorded yet.
    Lagged,
    /// Never recorded, because of a defect that concerns this document only.
    Refused,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct HistoryAck {
    pub seq: InputSeq,
    pub path: DocumentPath,
    pub result: HistoryResult,
}

/// How far the history thread is. Sent after the answers to observations.
#[derive(Debug)]
pub(crate) enum HistoryNotice {
    /// Observations are missing. Send [`ReplayLagged`] at this time.
    RetryAt(Instant),
    /// Compare the workspace with these documents and hand over every difference.
    ReconcileNeeded { round: u64, known: Vec<KnownPath> },
    /// Everything is recorded.
    Synced,
    /// The thread has ended because of a defect. Nothing is recorded any more.
    Failed,
}

/// Receives every observation before it is published.
pub(crate) trait Recorder {
    /// Records an observation. `None` when the answer follows later under the same number.
    fn observe(&mut self, input: HistoryInput) -> Option<HistoryResult>;

    /// Notes that the last observation of a document still holds.
    fn touch(&mut self, path: &DocumentPath, at: &Timestamp);

    /// Tries again to record what is missing.
    fn replay(&mut self);

    /// Notes that every difference of this round was handed over.
    fn reconciled(&mut self, round: u64);

    /// Uses another policy once everything that was accepted before is recorded.
    fn set_policy(&mut self, policy: SeriesPolicy);
}

pub(crate) fn series_policy(series: &HistorySeriesConfig) -> SeriesPolicy {
    SeriesPolicy {
        idle_ms: series.idle_ms,
        span_ms: series.span_ms,
        max_changes: series.max_changes,
    }
}

/// Side of the dispatcher. Dropping it ends the thread, which records everything it has accepted.
pub(crate) struct HistoryHandle(HistoryQueue);

impl HistoryHandle {
    /// Starts the thread.
    pub(crate) fn start(
        context: &ServiceContext,
        place: HistoryPlace,
        database: HistoryDatabase,
    ) -> Result<Self, ErrorReport> {
        let policy = series_policy(&context.config.active().effective.history.series);
        if matches!(database, HistoryDatabase::Unavailable) {
            let at = context.host.clock.instant() + FIRST_PAUSE;
            context.links.timers.set(at, ReplayLagged);
        }
        let queue = HistoryQueue::default();
        // Exists before the thread, so that a failure ends it.
        let handle = Self(queue.clone());
        let worker = Worker::new(place, database, policy);
        context
            .threads
            .spawn_worker(THREAD, context.inbox.clone(), move |inbox| {
                worker.run(&queue, inbox);
            })?;
        Ok(handle)
    }
}

impl Drop for HistoryHandle {
    fn drop(&mut self) {
        self.0.stop();
    }
}

impl Recorder for HistoryHandle {
    fn observe(&mut self, input: HistoryInput) -> Option<HistoryResult> {
        (!self.0.push(input)).then_some(HistoryResult::Lagged)
    }

    fn touch(&mut self, path: &DocumentPath, at: &Timestamp) {
        self.0.touch(path, at);
    }

    fn replay(&mut self) {
        self.0.replay();
    }

    fn reconciled(&mut self, round: u64) {
        self.0.reconciled(round);
    }

    fn set_policy(&mut self, policy: SeriesPolicy) {
        self.0.set_policy(policy);
    }
}
