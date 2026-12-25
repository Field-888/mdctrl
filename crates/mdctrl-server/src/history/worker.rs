//! The thread that owns `history.db`.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use mdctrl_core::SeriesPolicy;
use mdctrl_protocol::{DocumentPath, Timestamp};

use super::open::{HistoryDatabase, HistoryPlace, describe};
use super::queue::{HistoryQueue, Work};
use super::service::HistoryReport;
use super::writer::{Remedy, WriteFailure, Writer};
use super::{HistoryAck, HistoryInput, HistoryResult};
use crate::dispatch::{WorkerInbox, WorkerMessage};

/// How long the time of the last look at a document stays in memory.
const TOUCH_PAUSE: Duration = Duration::from_secs(5);

pub(super) struct Worker {
    place: HistoryPlace,
    writer: Option<Writer>,
    touches: BTreeMap<DocumentPath, Timestamp>,
    /// When the touches are written, even if there is nothing else to write.
    touch_at: Option<Instant>,
}

impl Worker {
    pub(super) fn new(
        place: HistoryPlace,
        database: HistoryDatabase,
        policy: SeriesPolicy,
    ) -> Self {
        let writer = match database {
            HistoryDatabase::Ready {
                connection,
                binding,
                ..
            } => Some(Writer::new(&place, connection, binding, policy)),
            HistoryDatabase::Unavailable => None,
        };
        Self {
            place,
            writer,
            touches: BTreeMap::new(),
            touch_at: None,
        }
    }

    /// Records until the queue is stopped, and everything that was accepted before.
    pub(super) fn run(mut self, queue: &HistoryQueue, inbox: &WorkerInbox) {
        loop {
            let Work {
                inputs,
                touches,
                is_last,
            } = queue.take(self.touch_at);
            let acks = self.record(&inputs);
            for input in &inputs {
                self.touches.remove(&input.path);
            }
            self.touches.extend(touches);
            self.write_touches(is_last || !inputs.is_empty());
            if !acks.is_empty() {
                inbox.send(WorkerMessage::Command(Box::new(HistoryReport { acks })));
            }
            if is_last {
                break;
            }
        }
        if let Some(Err(error)) = self.writer.map(Writer::close) {
            let reason = describe(&error);
            self.place
                .log
                .error(&format!("cannot close history.db: {reason}"));
        }
    }

    fn record(&mut self, inputs: &[HistoryInput]) -> Vec<HistoryAck> {
        if inputs.is_empty() {
            return Vec::new();
        }
        let lagged = |input: &HistoryInput| HistoryAck {
            seq: input.seq,
            path: input.path.clone(),
            result: HistoryResult::Lagged,
        };
        let Some(writer) = &mut self.writer else {
            return inputs.iter().map(lagged).collect();
        };
        match write_all(writer, &self.place, inputs) {
            Ok(acks) => acks,
            Err(failure) => {
                let reason = failure.reason;
                self.place
                    .log
                    .error(&format!("cannot write the history: {reason}"));
                inputs.iter().map(lagged).collect()
            }
        }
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
}

/// Writes observations. One that can never be recorded does not stop the others.
fn write_all(
    writer: &mut Writer,
    place: &HistoryPlace,
    inputs: &[HistoryInput],
) -> Result<Vec<HistoryAck>, WriteFailure> {
    match writer.write(inputs) {
        Err(failure) if failure.remedy == Remedy::Discard && !failure.is_uncertain => {}
        result => return result,
    }
    let mut acks = Vec::with_capacity(inputs.len());
    for input in inputs {
        match writer.write(std::slice::from_ref(input)) {
            Ok(written) => acks.extend(written),
            Err(failure) if failure.remedy == Remedy::Discard && !failure.is_uncertain => {
                let (path, reason) = (&input.path, failure.reason);
                place.log.error(&format!(
                    "an observation of {path} cannot be recorded: {reason}"
                ));
                acks.push(HistoryAck {
                    seq: input.seq,
                    path: path.clone(),
                    result: HistoryResult::Refused,
                });
            }
            Err(failure) => return Err(failure),
        }
    }
    Ok(acks)
}
