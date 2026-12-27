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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::error::Validate;

    #[test]
    fn job_states_follow_wire_names_and_terminal_rules() {
        let cases = [
            (JobState::Queued, "queued", false),
            (JobState::Running, "running", false),
            (JobState::Cancelling, "cancelling", false),
            (JobState::Succeeded, "succeeded", true),
            (JobState::Failed, "failed", true),
            (JobState::Cancelled, "cancelled", true),
        ];
        for (state, wire, terminal) in cases {
            assert_eq!(
                serde_json::to_string(&state).unwrap(),
                format!("\"{wire}\"")
            );
            assert_eq!(state.is_terminal(), terminal);
            assert_eq!(
                serde_json::from_str::<JobState>(&format!("\"{wire}\"")).unwrap(),
                state
            );
        }
        assert!(serde_json::from_str::<JobState>("\"future\"").is_err());
    }

    #[test]
    fn job_payloads_skip_optional_fields_and_validate_results() {
        let progress = JobProgress {
            done: 1,
            total: None,
            message: None,
        };
        let value = serde_json::to_value(&progress).unwrap();
        let object = value.as_object().unwrap();
        assert!(!object.contains_key("total"));
        assert!(!object.contains_key("message"));

        let info = JobInfo {
            job_id: JobId::new("job-1").unwrap(),
            primitive: PrimitiveId::new("index.update").unwrap(),
            state: JobState::Succeeded,
            progress,
            result: Some(Value::Integer(1 << 53)),
        };
        assert!(info.validate().is_err());

        let valid = JobInfo {
            result: Some(Value::Bool(true)),
            ..info
        };
        assert!(valid.validate().is_ok());
        let encoded = serde_json::to_string(&valid).unwrap();
        assert_eq!(serde_json::from_str::<JobInfo>(&encoded).unwrap(), valid);
    }
}
