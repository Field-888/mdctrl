//! Index status and manual job state for the index panel.

use std::collections::BTreeMap;

use mdctrl_protocol::domain::index::{IndexJobResult, IndexStatus, IndexTask};
use mdctrl_protocol::runtime::{JobInfo, JobProgress, JobState};
use mdctrl_protocol::{ErrorInfo, JobId, PrimitiveId};

/// State shown in the index panel.
#[derive(Clone, Debug, Default)]
pub(crate) struct IndexPanelState {
    /// Latest `index.status` reply.
    pub status: Option<IndexStatus>,
    /// Manual jobs accepted by this session.
    pub manual_jobs: BTreeMap<JobId, JobInfo>,
    /// Last completed manual job result.
    pub last_result: Option<IndexJobResult>,
    /// Last panel operation or status error.
    pub error: Option<ErrorInfo>,
    /// Whether an index status request is in flight.
    pub loading: bool,
}

impl IndexPanelState {
    /// Marks the start of an index status request.
    pub(crate) fn begin_status(&mut self) {
        self.loading = true;
    }

    /// Applies an index status reply.
    pub(crate) fn apply_status(&mut self, status: IndexStatus) {
        self.status = Some(status);
        self.loading = false;
        self.error = None;
    }

    /// Records a failed status request.
    pub(crate) fn fail_status(&mut self, error: ErrorInfo) {
        self.loading = false;
        self.error = Some(error);
    }

    /// Records a failed index operation without hiding existing status.
    pub(crate) fn fail_operation(&mut self, error: ErrorInfo) {
        self.error = Some(error);
    }

    /// Inserts a newly accepted manual job before its first event.
    pub(crate) fn accepted_job(&mut self, job_id: JobId, primitive: PrimitiveId) {
        self.manual_jobs.insert(
            job_id.clone(),
            JobInfo {
                job_id,
                primitive,
                state: JobState::Queued,
                progress: JobProgress::default(),
                result: None,
            },
        );
        self.error = None;
    }

    /// Applies a manual job snapshot or event. Returns whether it became terminal.
    pub(crate) fn apply_job(&mut self, info: JobInfo) -> bool {
        let terminal = info.state.is_terminal();
        if terminal
            && let Some(result) = &info.result
            && let Ok(decoded) = mdctrl_protocol::codec::decode_value::<IndexJobResult>(result)
        {
            self.last_result = Some(decoded);
        }
        self.manual_jobs.insert(info.job_id.clone(), info);
        while self.manual_jobs.len() > 8 {
            let Some(oldest) = self
                .manual_jobs
                .iter()
                .find(|(_, job)| job.state.is_terminal())
                .map(|(id, _)| id.clone())
            else {
                break;
            };
            self.manual_jobs.remove(&oldest);
        }
        terminal
    }

    /// Removes a manual job record.
    pub(crate) fn remove_job(&mut self, job_id: &JobId) {
        self.manual_jobs.remove(job_id);
    }

    /// Returns the currently cancelable manual job.
    pub(crate) fn cancelable_job(&self) -> Option<&JobInfo> {
        self.manual_jobs.values().find(|job| {
            matches!(job.state, JobState::Queued | JobState::Running)
                && job.primitive.as_ref().starts_with("index.")
        })
    }

    /// Returns the automatic or manual task reported by `index.status`.
    pub(crate) fn active_task(&self) -> Option<&IndexTask> {
        self.status.as_ref().and_then(|status| status.task.as_ref())
    }

    /// Returns whether any manual job is still non-terminal.
    pub(crate) fn has_running_manual_job(&self) -> bool {
        self.manual_jobs
            .values()
            .any(|job| !job.state.is_terminal() && job.primitive.as_ref().starts_with("index."))
    }
}

#[cfg(test)]
mod tests {
    use mdctrl_protocol::Primitive;
    use mdctrl_protocol::domain::index::{
        IndexCoverage, IndexState, IndexTaskKind, IndexUpdatePrimitive,
    };
    use mdctrl_protocol::{IndexVersion, Timestamp};

    use super::*;

    fn job(id: &str, state: JobState) -> JobInfo {
        JobInfo {
            job_id: JobId::new(id).unwrap(),
            primitive: IndexUpdatePrimitive::descriptor().id.clone(),
            state,
            progress: JobProgress::default(),
            result: None,
        }
    }

    #[test]
    fn manual_jobs_track_cancelable_and_terminal_states() {
        let mut panel = IndexPanelState::default();
        let id = JobId::new("job-1").unwrap();
        panel.accepted_job(id.clone(), IndexUpdatePrimitive::descriptor().id.clone());
        assert!(panel.cancelable_job().is_some());
        assert!(panel.has_running_manual_job());
        assert!(!panel.apply_job(job("job-1", JobState::Running)));
        assert!(panel.cancelable_job().is_some());
        assert!(!panel.apply_job(job("job-1", JobState::Cancelling)));
        assert!(panel.cancelable_job().is_none());
        assert!(panel.has_running_manual_job());
        assert!(panel.apply_job(job("job-1", JobState::Cancelled)));
        assert!(!panel.has_running_manual_job());
    }

    #[test]
    fn automatic_tasks_are_not_cancelable_manual_jobs() {
        let mut panel = IndexPanelState::default();
        panel.apply_status(IndexStatus {
            state: IndexState::Missing,
            task: Some(IndexTask {
                kind: IndexTaskKind::Building,
                job_id: JobId::new("auto-1").unwrap(),
                progress: mdctrl_protocol::domain::index::IndexTaskProgress {
                    done: 1,
                    total: Some(2),
                    phase: None,
                },
            }),
            index_version: IndexVersion(0),
            documents: 0,
            updated_at: Timestamp::new("2026-01-02T03:04:05.006Z").unwrap(),
            coverage: IndexCoverage {
                complete: false,
                failed_regions: Vec::new(),
                updated_at: Timestamp::new("2026-01-02T03:04:05.006Z").unwrap(),
            },
            last_error: None,
        });
        assert!(panel.cancelable_job().is_none());
        assert!(!panel.has_running_manual_job());
        assert_eq!(panel.active_task().unwrap().progress.done, 1);
    }
}
