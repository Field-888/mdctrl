//! Job payloads.

use serde::{Deserialize, Serialize};

use crate::error::{always_valid, validate_fields};
use crate::ids::{JobId, PrimitiveId};
use crate::value::Value;

/// Reply of every job primitive.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Accepted {
    /// New job.
    pub job_id: JobId,
}

/// Request of `runtime.job.status`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JobStatusRequest {
    /// Job to query.
    pub job_id: JobId,
}

/// Request of `runtime.job.cancel`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct JobCancelRequest {
    /// Job to cancel.
    pub job_id: JobId,
}

/// Life cycle of a job.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobState {
    /// Waiting to run.
    Queued,
    /// Running.
    Running,
    /// Cancellation was requested.
    Cancelling,
    /// Finished with a result.
    Succeeded,
    /// Finished with an error.
    Failed,
    /// Stopped by cancellation.
    Cancelled,
}

impl JobState {
    /// Returns whether the job can no longer change.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Failed | Self::Cancelled)
    }
}

/// Progress of a job.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct JobProgress {
    /// Finished units of work.
    pub done: u64,
    /// Total units, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// English description of the current step.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Snapshot of a job. Also the payload of every `runtime.job.*` event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct JobInfo {
    /// Job identifier.
    pub job_id: JobId,
    /// Primitive that started the job.
    pub primitive: PrimitiveId,
    /// Current state.
    pub state: JobState,
    /// Latest progress.
    pub progress: JobProgress,
    /// Result of a succeeded job, decoded with
    /// [`decode_job_result`](crate::codec::decode_job_result).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
}

always_valid!(Accepted, JobStatusRequest, JobCancelRequest, JobProgress);
validate_fields!(JobInfo { result });
