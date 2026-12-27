//! The thread that owns `history.db`.
//!
//! Every observation passes the queue of [`Waiting`] ones. As long as the database works, it leaves
//! the queue at once. After a failure the queue is replayed in the same order with growing pauses.
//! When observations may be missing nevertheless, the dispatcher compares the whole workspace with
//! the database. History is up to date again when a round of this comparison is recorded.

use std::collections::{BTreeMap, BTreeSet};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::time::{Duration, Instant};

use mdctrl_core::SeriesPolicy;
use mdctrl_protocol::{DocumentPath, Timestamp};

use super::lag::{Omitted, Waiting};
use super::open::{HistoryDatabase, HistoryPlace, LaunchBinding, OpenError, bind, era, open};
use super::queue::{BATCH, HistoryQueue, Work};
use super::service::HistoryReport;
use super::writer::{Remedy, WriteFailure, Writer};
use super::{HistoryAck, HistoryInput, HistoryNotice, HistoryResult};
use crate::dispatch::{WorkerInbox, WorkerMessage, describe_for_log};
use crate::util::sqlite::describe;

/// How long the time of the last look at a document stays in memory.
const TOUCH_PAUSE: Duration = Duration::from_secs(5);
/// Pauses after the first, second and later failures.
const PAUSES: [u64; 5] = [1, 2, 5, 10, 30];
/// Shortest pause between two attempts.
pub(super) const FIRST_PAUSE: Duration = Duration::from_secs(PAUSES[0]);

pub(super) struct Worker {
    place: HistoryPlace,
    policy: SeriesPolicy,
    writer: Option<Writer>,
    /// Kept while there is no connection.
    binding: Option<LaunchBinding>,
    /// Era of the database that was opened last.
    era: Option<String>,
    /// Era of a database that contradicts itself. The next connection needs another one.
    damaged: Option<String>,
    waiting: Waiting,
    omitted: Omitted,
    must_reconcile: bool,
    /// Round that the dispatcher works on.
    round: Option<u64>,
    last_round: u64,
    /// Failures since the last success.
    failures: usize,
    last_attempt: Instant,
    /// The dispatcher does not know yet that everything is recorded.
    is_recovering: bool,
    touches: BTreeMap<DocumentPath, Timestamp>,
    /// When the touches are written, even if there is nothing else to write.
    touch_at: Option<Instant>,
}

impl Worker {
    /// Without a database the first attempt is due after [`FIRST_PAUSE`].
    pub(super) fn new(
        place: HistoryPlace,
        database: HistoryDatabase,
        policy: SeriesPolicy,
    ) -> Self {
        let (writer, binding): (_, Option<LaunchBinding>) = match database {
            HistoryDatabase::Ready {
                connection,
                binding,
                ..
            } => {
                let writer = Writer::new(&place, connection, binding.clone(), policy.clone());
                (Some(writer), Some(binding))
            }
            HistoryDatabase::Unavailable => (None, None),
        };
        let is_unavailable = writer.is_none();
        Self {
            era: binding.as_ref().map(|binding| binding.id_era.clone()),
            last_attempt: place.clock.instant(),
            place,
            policy,
            writer,
            binding,
            damaged: None,
            waiting: Waiting::default(),
            omitted: Omitted::default(),
            must_reconcile: false,
            round: None,
            last_round: 0,
            failures: usize::from(is_unavailable),
            is_recovering: is_unavailable,
            touches: BTreeMap::new(),
            touch_at: None,
        }
    }

    /// Records until the queue is stopped, and everything that was accepted before.
    pub(super) fn run(mut self, queue: &HistoryQueue, inbox: &WorkerInbox) {
        let log = self.place.log.clone();
        let ended = catch_unwind(AssertUnwindSafe(move || {
            loop {
                let work = queue.take(self.touch_at);
                let is_last = work.is_last;
                let report = self.process(work);
                if !report.acks.is_empty() || report.notice.is_some() {
                    inbox.send(WorkerMessage::Command(Box::new(report)));
                }
                if is_last {
                    return self.close();
                }
            }
        }));
        if ended.is_err() {
            log.error("the history thread panicked, nothing is recorded until the next start");
            queue.close();
            let report = HistoryReport {
                acks: Vec::new(),
                notice: Some(HistoryNotice::Failed),
            };
            inbox.send(WorkerMessage::Command(Box::new(report)));
        }
    }

    pub(super) fn process(&mut self, work: Work) -> HistoryReport {
        let was_working = self.writer.is_some() && self.waiting.is_empty();
        self.note_omitted(work.omitted);
        if work.reconciled.is_some() && work.reconciled == self.round {
            self.round = None;
        }
        let mut unanswered = BTreeSet::new();
        for input in &work.inputs {
            self.touches.remove(&input.path);
            unanswered.insert(input.seq);
            self.waiting.push(input.clone());
        }
        let omitted = self.waiting.take_omitted();
        self.note_omitted(omitted);
        self.touches.extend(work.touches);

        let now = self.place.clock.instant();
        let has_rested = now.saturating_duration_since(self.last_attempt) >= FIRST_PAUSE;
        let is_due = was_working
            || work.is_replay
            || work.is_last
            || (!work.inputs.is_empty() && has_rested);
        let mut acks = Vec::new();
        let mut notice = None;
        if is_due {
            let is_idle = !work.has_more && !work.is_last;
            notice = match self.recover(&mut acks) {
                Ok(()) => self.conclude(is_idle),
                Err(failure) => Err(failure),
            }
            .unwrap_or_else(|failure| Some(self.fail(failure, now)));
        }
        if self.waiting.is_empty() && self.writer.is_some() {
            self.write_touches(work.is_last || !work.inputs.is_empty());
        } else {
            self.touch_at = None;
        }
        if let Some(policy) = work.policy {
            if let Some(writer) = &mut self.writer {
                writer.set_policy(policy.clone());
            }
            self.policy = policy;
        }
        for ack in &acks {
            unanswered.remove(&ack.seq);
        }
        let inputs = work.inputs.into_iter();
        let inputs = inputs.filter(|input| unanswered.contains(&input.seq));
        acks.extend(inputs.map(|input| HistoryAck {
            seq: input.seq,
            path: input.path,
            result: HistoryResult::Lagged,
        }));
        HistoryReport { acks, notice }
    }

    fn note_omitted(&mut self, omitted: Omitted) {
        self.omitted.add(omitted);
        self.must_reconcile |= omitted.deferred > 0;
    }

    /// Records everything that waits. Connects before, if there is no connection.
    fn recover(&mut self, acks: &mut Vec<HistoryAck>) -> Result<(), WriteFailure> {
        let writer = match self.writer.take() {
            Some(writer) => writer,
            None => self.connect()?,
        };
        let writer = self.writer.insert(writer);
        let uncertain = self.waiting.uncertain();
        if uncertain > 0 {
            if let Some(found) = writer.verify(&self.waiting.front(uncertain))? {
                self.waiting.take(uncertain);
                acks.extend(found);
            }
            self.waiting.set_uncertain(0);
        }
        while !self.waiting.is_empty() {
            let batch = self.waiting.front(BATCH);
            let written = acks.len();
            let result = write_all(writer, &self.place, &batch, acks);
            self.waiting.take(acks.len() - written);
            if let Err((failure, count)) = result {
                if failure.is_uncertain {
                    self.waiting.set_uncertain(count);
                }
                return Err(failure);
            }
        }
        Ok(())
    }

    fn connect(&mut self) -> Result<Writer, WriteFailure> {
        let mut connection = open(&self.place, self.damaged.as_deref()).map_err(|error| {
            let reason = match error {
                OpenError::Invalid(report) => describe_for_log(&report),
                OpenError::Unavailable(reason) => reason,
            };
            WriteFailure::new(Remedy::Reopen, &reason)
        })?;
        self.damaged = None;
        self.era = era(&connection)?;
        let (binding, is_new) = bind(&mut connection, self.binding.as_ref())?;
        if is_new {
            // Other documents may differ from what this database knows.
            self.must_reconcile = true;
            self.round = None;
        }
        self.binding = Some(binding.clone());
        let policy = self.policy.clone();
        Ok(Writer::new(&self.place, connection, binding, policy))
    }

    /// Decides what is left to do after everything that waited is recorded.
    fn conclude(&mut self, is_idle: bool) -> Result<Option<HistoryNotice>, WriteFailure> {
        if self.round.is_none() && self.must_reconcile && is_idle {
            let known = match &self.writer {
                Some(writer) => writer.known()?,
                None => Vec::new(),
            };
            self.log_omitted();
            self.failures = 0;
            self.must_reconcile = false;
            self.last_round += 1;
            self.round = Some(self.last_round);
            self.is_recovering = true;
            return Ok(Some(HistoryNotice::ReconcileNeeded {
                round: self.last_round,
                known,
            }));
        }
        self.failures = 0;
        if self.round.is_none() && !self.must_reconcile && self.is_recovering {
            self.log_omitted();
            self.is_recovering = false;
            return Ok(Some(HistoryNotice::Synced));
        }
        Ok(None)
    }

    fn log_omitted(&mut self) {
        let Omitted { merged, deferred } = std::mem::take(&mut self.omitted);
        if (merged, deferred) != (0, 0) {
            self.place.log.warn(&format!(
                "history was behind: {merged} observations were merged, {deferred} were not kept"
            ));
        }
    }

    fn fail(&mut self, failure: WriteFailure, now: Instant) -> HistoryNotice {
        match failure.remedy {
            Remedy::Wait => {}
            Remedy::Reopen | Remedy::Discard => self.writer = None,
            Remedy::Replace => {
                self.writer = None;
                self.damaged = self.era.clone();
            }
        }
        // What the round has found out is in the queue, but the round is not complete.
        self.must_reconcile |= self.round.take().is_some();
        let pause = Duration::from_secs(PAUSES[self.failures.min(PAUSES.len() - 1)]);
        self.failures += 1;
        self.last_attempt = now;
        self.is_recovering = true;
        let (reason, count) = (failure.reason, self.waiting.len());
        self.place.log.error(&format!(
            "cannot write the history, {count} observations wait: {reason}"
        ));
        HistoryNotice::RetryAt(now + pause)
    }

    /// Writes the touches if they are due. They are lost after a failure, which changes no record.
    fn write_touches(&mut self, is_due: bool) {
        let now = Instant::now();
        if self.touches.is_empty() {
            self.touch_at = None;
        } else if !is_due && self.touch_at.is_none_or(|at| at > now) {
            self.touch_at.get_or_insert(now + TOUCH_PAUSE);
        } else {
            self.touch_at = None;
            let touches = std::mem::take(&mut self.touches);
            if let Some(writer) = &mut self.writer
                && let Err(failure) = writer.touch(&touches)
            {
                let reason = failure.reason;
                self.place
                    .log
                    .warn(&format!("cannot write observation times: {reason}"));
            }
        }
    }

    fn close(mut self) {
        self.log_omitted();
        let count = self.waiting.len();
        if count > 0 {
            self.place
                .log
                .error(&format!("{count} observations were not recorded"));
        }
        if let Some(Err(error)) = self.writer.map(Writer::close) {
            let reason = describe(&error);
            self.place
                .log
                .error(&format!("cannot close history.db: {reason}"));
        }
    }
}

/// Writes observations in one transaction. One that can never be recorded does not stop the others.
///
/// `acks` receives an answer for every observation at the front that needs no further attempt. The
/// number in the error is the size of the transaction that failed.
fn write_all(
    writer: &mut Writer,
    place: &HistoryPlace,
    inputs: &[HistoryInput],
    acks: &mut Vec<HistoryAck>,
) -> Result<(), (WriteFailure, usize)> {
    let is_refused =
        |failure: &WriteFailure| failure.remedy == Remedy::Discard && !failure.is_uncertain;
    match writer.write(inputs) {
        Ok(written) => {
            acks.extend(written);
            return Ok(());
        }
        Err(failure) if is_refused(&failure) => {}
        Err(failure) => return Err((failure, inputs.len())),
    }
    for input in inputs {
        match writer.write(std::slice::from_ref(input)) {
            Ok(written) => acks.extend(written),
            Err(failure) if is_refused(&failure) => {
                let (path, reason) = (&input.path, failure.reason);
                place.log.for_path(path).error(&format!(
                    "an observation of {path} cannot be recorded: {reason}"
                ));
                acks.push(HistoryAck {
                    seq: input.seq,
                    path: path.clone(),
                    result: HistoryResult::Refused,
                });
            }
            Err(failure) => return Err((failure, 1)),
        }
    }
    Ok(())
}

#[cfg(test)]
#[path = "worker_tests.rs"]
mod tests;
