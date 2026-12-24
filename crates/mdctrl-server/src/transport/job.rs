//! Session jobs and their `runtime.job.*` events.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Weak};

use mdctrl_protocol::runtime::{JobInfo, JobProgress, JobState, topics};
use mdctrl_protocol::{EventTopic, JobId, PrimitiveId, Value};

use super::endpoint::Endpoint;
use crate::dispatch::{CancelToken, JobOutcome, JobSink, JobTicket};

/// Most terminal job records kept for one session.
const MAX_TERMINAL_RECORDS: usize = 64;

/// One job event before it is filtered and queued by the endpoint.
pub(super) type JobEvent = (EventTopic, JobInfo);

struct JobRecord {
    job_id: JobId,
    primitive: PrimitiveId,
    state: JobState,
    progress: JobProgress,
    result: Option<Value>,
    cancel_requested: bool,
    accepted: bool,
    cancel: CancelToken,
    queued_info: JobInfo,
    pending: VecDeque<JobEvent>,
}

impl JobRecord {
    fn info(&self) -> JobInfo {
        JobInfo {
            job_id: self.job_id.clone(),
            primitive: self.primitive.clone(),
            state: self.state,
            progress: self.progress.clone(),
            result: self.result.clone(),
        }
    }
}

/// Result of `runtime.job.cancel` for an accepted job.
pub(super) struct JobCancelOutcome {
    pub info: JobInfo,
    pub event: Option<JobEvent>,
}

/// Jobs registered by this session. Automatic server tasks never enter this table.
#[derive(Default)]
pub(super) struct JobTable {
    jobs: HashMap<JobId, JobRecord>,
    terminal_order: VecDeque<JobId>,
}

impl JobTable {
    /// Creates a staging record and returns the cancellation token shared with the job.
    pub(super) fn stage(&mut self, job_id: JobId, primitive: PrimitiveId) -> CancelToken {
        let cancel = CancelToken::default();
        let queued_info = JobInfo {
            job_id: job_id.clone(),
            primitive: primitive.clone(),
            state: JobState::Queued,
            progress: JobProgress::default(),
            result: None,
        };
        self.jobs.insert(
            job_id.clone(),
            JobRecord {
                job_id,
                primitive,
                state: JobState::Queued,
                progress: JobProgress::default(),
                result: None,
                cancel_requested: false,
                accepted: false,
                cancel: cancel.clone(),
                queued_info,
                pending: VecDeque::new(),
            },
        );
        cancel
    }

    /// Converts a staging record into a visible job and returns the events to publish.
    pub(super) fn promote(&mut self, job_id: &JobId) -> Vec<JobEvent> {
        let (events, terminal) = {
            let Some(record) = self.jobs.get_mut(job_id) else {
                return Vec::new();
            };
            if record.accepted {
                return Vec::new();
            }
            record.accepted = true;
            let mut events = Vec::with_capacity(record.pending.len() + 1);
            events.push((topics::JOB_QUEUED, record.queued_info.clone()));
            events.extend(record.pending.drain(..));
            (events, record.state.is_terminal())
        };
        if terminal {
            self.record_terminal(job_id);
        }
        events
    }

    /// Drops a staging record after the service rejected the job request.
    pub(super) fn remove_unaccepted(&mut self, job_id: &JobId) {
        if self.jobs.get(job_id).is_some_and(|record| !record.accepted) {
            self.jobs.remove(job_id);
        }
    }

    pub(super) fn running(&mut self, job_id: &JobId) {
        let Some(record) = self.jobs.get_mut(job_id) else {
            return;
        };
        if record.state == JobState::Queued {
            record.state = JobState::Running;
        }
    }

    pub(super) fn progress(&mut self, job_id: &JobId, progress: JobProgress) -> Option<JobEvent> {
        let record = self.jobs.get_mut(job_id)?;
        if record.state.is_terminal() {
            return None;
        }
        if record.state == JobState::Queued {
            record.state = JobState::Running;
        }
        if progress.done < record.progress.done {
            return None;
        }
        record.progress = progress;
        let info = record.info();
        if record.accepted {
            Some((topics::JOB_PROGRESS, info))
        } else {
            record
                .pending
                .retain(|(topic, _)| *topic != topics::JOB_PROGRESS);
            record.pending.push_back((topics::JOB_PROGRESS, info));
            None
        }
    }

    pub(super) fn finish(&mut self, job_id: &JobId, outcome: JobOutcome) -> Option<JobEvent> {
        let (topic, state, result) = match outcome {
            JobOutcome::Succeeded(value) => {
                (topics::JOB_COMPLETED, JobState::Succeeded, Some(value))
            }
            JobOutcome::Failed(_) => (topics::JOB_FAILED, JobState::Failed, None),
            JobOutcome::Cancelled => (topics::JOB_CANCELLED, JobState::Cancelled, None),
        };
        let (event, terminal) = {
            let record = self.jobs.get_mut(job_id)?;
            if record.state.is_terminal() {
                return None;
            }
            record.state = state;
            record.result = result;
            let info = record.info();
            if record.accepted {
                (Some((topic, info)), true)
            } else {
                record.pending.push_back((topic, info));
                (None, false)
            }
        };
        if terminal {
            self.record_terminal(job_id);
        }
        event
    }

    pub(super) fn status(&self, job_id: &JobId) -> Option<JobInfo> {
        self.jobs
            .get(job_id)
            .filter(|record| record.accepted)
            .map(JobRecord::info)
    }

    pub(super) fn cancel(&mut self, job_id: &JobId) -> Option<JobCancelOutcome> {
        let record = self.jobs.get_mut(job_id)?;
        if !record.accepted {
            return None;
        }
        if record.state.is_terminal() {
            return Some(JobCancelOutcome {
                info: record.info(),
                event: None,
            });
        }
        let was_cancelling = record.cancel_requested || record.state == JobState::Cancelling;
        record.cancel_requested = true;
        record.state = JobState::Cancelling;
        record.cancel.cancel();
        let info = record.info();
        let event = if was_cancelling {
            None
        } else {
            Some((topics::JOB_CANCELLING, info.clone()))
        };
        Some(JobCancelOutcome { info, event })
    }

    /// Requests cancellation of every non-terminal job, without publishing events.
    pub(super) fn cancel_all(&mut self) {
        for record in self.jobs.values_mut() {
            if !record.state.is_terminal() {
                record.cancel_requested = true;
                record.cancel.cancel();
            }
        }
    }

    pub(super) fn clear(&mut self) {
        self.cancel_all();
        self.jobs.clear();
        self.terminal_order.clear();
    }

    fn record_terminal(&mut self, job_id: &JobId) {
        self.terminal_order.push_back(job_id.clone());
        while self.terminal_order.len() > MAX_TERMINAL_RECORDS {
            let Some(oldest) = self.terminal_order.pop_front() else {
                break;
            };
            let removable = self
                .jobs
                .get(&oldest)
                .is_some_and(|record| record.state.is_terminal());
            if removable {
                self.jobs.remove(&oldest);
            }
        }
    }
}

/// Receives callbacks from the index service and forwards them to the endpoint.
#[allow(
    dead_code,
    reason = "called through JobSink by the index service, SV-15"
)]
pub(super) struct EndpointJobSink {
    endpoint: Weak<Endpoint>,
    job_id: JobId,
}

impl EndpointJobSink {
    pub(super) fn new(endpoint: Weak<Endpoint>, job_id: JobId) -> Self {
        Self { endpoint, job_id }
    }
}

impl JobSink for EndpointJobSink {
    fn running(&self) {
        if let Some(endpoint) = self.endpoint.upgrade() {
            endpoint.job_running(&self.job_id);
        }
    }

    fn progress(&self, progress: JobProgress) {
        if let Some(endpoint) = self.endpoint.upgrade() {
            endpoint.job_progress(&self.job_id, progress);
        }
    }

    fn finish(&self, outcome: JobOutcome) {
        if let Some(endpoint) = self.endpoint.upgrade() {
            endpoint.job_finish(&self.job_id, outcome);
        }
    }
}

pub(super) fn job_ticket(
    endpoint: Weak<Endpoint>,
    job_id: JobId,
    cancel: CancelToken,
) -> JobTicket {
    let sink: Arc<dyn JobSink> = Arc::new(EndpointJobSink::new(endpoint, job_id.clone()));
    JobTicket {
        job_id,
        cancel,
        sink,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn start_job(table: &mut JobTable, number: u32) -> JobId {
        let job_id = JobId::new(format!("job-{number}")).unwrap();
        let primitive = PrimitiveId::new("index.update").unwrap();
        let _cancel = table.stage(job_id.clone(), primitive);
        table.promote(&job_id);
        job_id
    }

    #[test]
    fn terminal_records_keep_the_latest_64() {
        let mut table = JobTable::default();
        for number in 0..65 {
            let job_id = start_job(&mut table, number);
            table.finish(&job_id, JobOutcome::Succeeded(Value::Null));
        }
        assert!(table.status(&JobId::new("job-0").unwrap()).is_none());
        assert!(table.status(&JobId::new("job-1").unwrap()).is_some());
        assert!(
            table
                .status(&JobId::new("job-64").unwrap())
                .is_some_and(|info| info.state == JobState::Succeeded)
        );
    }

    #[test]
    fn state_and_progress_never_move_backwards() {
        let mut table = JobTable::default();
        let job_id = start_job(&mut table, 0);
        table.running(&job_id);
        let event = table
            .progress(
                &job_id,
                JobProgress {
                    done: 5,
                    total: Some(10),
                    message: None,
                },
            )
            .unwrap();
        assert_eq!(event.1.progress.done, 5);
        assert!(
            table
                .progress(
                    &job_id,
                    JobProgress {
                        done: 3,
                        total: None,
                        message: None,
                    },
                )
                .is_none()
        );
        let cancelling = table.cancel(&job_id).unwrap();
        assert_eq!(cancelling.info.state, JobState::Cancelling);
        assert_eq!(cancelling.event.unwrap().0, topics::JOB_CANCELLING);
        assert!(table.cancel(&job_id).unwrap().event.is_none());
        let finished = table.finish(&job_id, JobOutcome::Cancelled).unwrap();
        assert_eq!(finished.0, topics::JOB_CANCELLED);
        assert!(
            table
                .finish(&job_id, JobOutcome::Succeeded(Value::Null))
                .is_none()
        );
        assert!(table.progress(&job_id, JobProgress::default()).is_none());
        assert_eq!(table.status(&job_id).unwrap().state, JobState::Cancelled);
    }
}
