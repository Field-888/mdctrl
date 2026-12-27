//! Tasks of the index thread and the jobs of clients behind them.

use std::collections::BTreeSet;

use mdctrl_core::ErrorReport;
use mdctrl_protocol::domain::index::IndexTaskKind;
use mdctrl_protocol::runtime::JobProgress;
use mdctrl_protocol::{DocumentPath, ErrorInfo, JobId};

use super::backlog::Cut;
use crate::dispatch::{CancelToken, JobOutcome, JobTicket, ServerError, report_to_error_info};

/// Work that was registered on the status board.
pub(super) struct Task {
    pub job_id: JobId,
    pub kind: IndexTaskKind,
    /// `None` when the server has started it.
    pub job: Option<Job>,
    /// The only documents that it is about.
    pub paths: Option<BTreeSet<DocumentPath>>,
    /// `None` as long as the documents are not known. The next list belongs to it.
    pub cut: Option<Cut>,
}

impl Task {
    /// Returns whether it replaces a database that can be read, only because the configuration has
    /// another tokenizer.
    pub(super) fn is_for_tokenizer(&self) -> bool {
        self.kind == IndexTaskKind::Rebuilding && self.job.is_none()
    }
}

/// Job of a client. Always ends exactly once, at the latest when it is dropped.
pub(super) struct Job(Option<JobTicket>);

impl Job {
    pub(super) fn new(ticket: JobTicket) -> Self {
        Self(Some(ticket))
    }

    /// Gives up a job that was not accepted. Nobody hears of it.
    pub(super) fn reject(mut self) {
        self.0 = None;
    }

    pub(super) fn run(&self) {
        if let Some(ticket) = &self.0 {
            ticket.sink.running();
        }
    }

    pub(super) fn advance(&self, progress: JobProgress) {
        if let Some(ticket) = &self.0 {
            ticket.sink.progress(progress);
        }
    }

    pub(super) fn finish(mut self, outcome: JobOutcome) {
        self.end(outcome);
    }

    fn end(&mut self, outcome: JobOutcome) {
        if let Some(ticket) = self.0.take() {
            ticket.sink.finish(outcome);
        }
    }
}

impl Drop for Job {
    fn drop(&mut self) {
        let is_cancelled = |ticket: &JobTicket| ticket.cancel.is_cancelled();
        let outcome = if self.0.as_ref().is_some_and(is_cancelled) {
            JobOutcome::Cancelled
        } else {
            JobOutcome::Failed(index_failed("the index thread has ended"))
        };
        self.end(outcome);
    }
}

/// Says when the work has to stop, because the server ends or the client does not want it.
#[derive(Clone)]
pub(super) struct Halt {
    server: CancelToken,
    job: Option<CancelToken>,
}

impl Halt {
    pub(super) fn new(server: &CancelToken, job: Option<&Job>) -> Self {
        let ticket = job.and_then(|job| job.0.as_ref());
        Self {
            server: server.clone(),
            job: ticket.map(|ticket| ticket.cancel.clone()),
        }
    }

    pub(super) fn is_cancelled(&self) -> bool {
        self.server.is_cancelled() || self.job.as_ref().is_some_and(CancelToken::is_cancelled)
    }

    /// Returns whether a client can end the work, which nobody announces.
    pub(super) fn has_client(&self) -> bool {
        self.job.is_some()
    }
}

pub(super) fn index_failed(reason: &str) -> ErrorInfo {
    report_to_error_info(ErrorReport::new(ServerError::IndexFailed {
        reason: reason.to_owned(),
    }))
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use super::*;
    use crate::dispatch::testing::{JobCall, Recorder};

    fn job(calls: &Recorder<JobCall>) -> (Job, CancelToken) {
        let cancel = CancelToken::default();
        let ticket = JobTicket {
            job_id: JobId::new("job-1").unwrap(),
            cancel: cancel.clone(),
            sink: Arc::new(calls.clone()),
        };
        (Job::new(ticket), cancel)
    }

    #[test]
    fn a_job_ends_exactly_once() {
        let calls = Recorder::default();
        job(&calls).0.finish(JobOutcome::Cancelled);
        assert_eq!(calls.take(), [JobCall::Finish(JobOutcome::Cancelled)]);
        job(&calls).0.reject();
        assert_eq!(calls.take(), []);
        drop(job(&calls));
        let calls_of_lost = calls.take();
        assert!(matches!(
            &calls_of_lost[..],
            [JobCall::Finish(JobOutcome::Failed(error))] if error.code.as_ref() == "index.failed"
        ));
        let (job, cancel) = job(&calls);
        cancel.cancel();
        drop(job);
        assert_eq!(calls.take(), [JobCall::Finish(JobOutcome::Cancelled)]);
    }
}
