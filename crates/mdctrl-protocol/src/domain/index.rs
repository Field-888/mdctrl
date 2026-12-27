//! Index status and index jobs.

use serde::{Deserialize, Serialize};

use super::workspace::ScanFailedRegion;
use crate::base::{Access, DocumentPath, ErrorInfo, Execution, IndexVersion, Timestamp};
use crate::error::{always_valid, validate_fields};
use crate::ids::{JobId, PayloadType, PrimitiveId};
use crate::registry::{DescriptorSpec, JobPrimitive, primitives};
use crate::runtime::Accepted;

/// Empty payload of `index.status`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct IndexStatusRequest {}

/// Request of `index.update`.
#[derive(Clone, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct IndexUpdateRequest {
    /// Exact documents to update. Absent means every changed document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paths: Option<Vec<DocumentPath>>,
}

/// Empty payload of `index.rebuild`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct IndexRebuildRequest {}

/// State of the published index.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexState {
    /// No index exists.
    Missing,
    /// The index matches the scan.
    Ready,
    /// The index is usable but behind.
    Stale,
    /// The index cannot be used.
    Error,
}

/// Kind of index task.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IndexTaskKind {
    /// First build.
    Building,
    /// Incremental update.
    Updating,
    /// Full rebuild.
    Rebuilding,
}

/// Running index task, automatic or manual.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct IndexTask {
    /// Kind of task.
    pub kind: IndexTaskKind,
    /// Job of the task.
    pub job_id: JobId,
    /// Current progress.
    pub progress: IndexTaskProgress,
}

/// Progress of an index task.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct IndexTaskProgress {
    /// Finished documents.
    pub done: u64,
    /// Total documents, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
    /// Current phase.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub phase: Option<String>,
}

/// Coverage of the indexed data.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct IndexCoverage {
    /// Whether every region is indexed.
    pub complete: bool,
    /// Regions that are not indexed.
    pub failed_regions: Vec<ScanFailedRegion>,
    /// When coverage was determined.
    pub updated_at: Timestamp,
}

/// Reply of `index.status`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexStatus {
    /// State of the published index.
    pub state: IndexState,
    /// Running task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task: Option<IndexTask>,
    /// Published version. Zero when no index exists.
    pub index_version: IndexVersion,
    /// Number of indexed documents.
    pub documents: u64,
    /// When the status last changed.
    pub updated_at: Timestamp,
    /// Coverage of the indexed data.
    pub coverage: IndexCoverage,
    /// Error of the latest failed task.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_error: Option<ErrorInfo>,
}

/// Result of `index.update` and `index.rebuild`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct IndexJobResult {
    /// State after the job.
    pub state: IndexState,
    /// Version after the job.
    pub index_version: IndexVersion,
    /// Number of updated documents.
    pub updated: u64,
    /// Number of unchanged documents.
    pub skipped: u64,
    /// Number of documents that failed.
    pub errors: u64,
    /// Coverage after the job.
    pub coverage: IndexCoverage,
}

/// Payload of `index.updated`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct IndexUpdatedEvent {
    /// New version.
    pub index_version: IndexVersion,
    /// New state.
    pub state: IndexState,
    /// New coverage.
    pub coverage: IndexCoverage,
    /// When the version was published.
    pub updated_at: Timestamp,
}

/// Payload of `index.failed`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct IndexFailedEvent {
    /// Failed job.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job_id: Option<JobId>,
    /// Reason.
    pub error: ErrorInfo,
}

always_valid!(
    IndexStatusRequest,
    IndexUpdateRequest,
    IndexRebuildRequest,
    IndexTask,
    IndexTaskProgress,
    IndexCoverage,
    IndexJobResult,
    IndexUpdatedEvent,
);
validate_fields!(IndexStatus { last_error });
validate_fields!(IndexFailedEvent { error });

/// Error codes of the index domain.
pub mod errors {
    use crate::ids::{ErrorCode, string_constants};

    pub use super::super::workspace::errors::{PATH_REJECTED, PERMISSION_DENIED};
    pub use crate::base::error::{INTERNAL, LIMIT_EXCEEDED};

    string_constants! {
        ErrorCode;
        /// No usable index exists.
        UNAVAILABLE = "index.unavailable",
        /// Another index task is running.
        BUSY = "index.busy",
        /// The index task failed.
        FAILED = "index.failed",
    }
}

/// Warning codes of the index domain.
pub mod warnings {
    use crate::ids::{ErrorCode, string_constants};

    string_constants! {
        ErrorCode;
        /// Pinyin matching is configured but not available.
        PINYIN_UNSUPPORTED = "index.pinyin_unsupported",
    }
}

/// Topics of the index domain.
pub mod topics {
    use crate::ids::{EventTopic, string_constants};

    string_constants! {
        EventTopic;
        /// A new index version was published.
        UPDATED = "index.updated",
        /// An index task failed.
        FAILED = "index.failed",
    }
}

primitives! {
    /// Reads the index status.
    IndexStatusPrimitive(IndexStatusRequest => IndexStatus) = DescriptorSpec {
        id: PrimitiveId::from_static("index.status"),
        access: Some(Access::Read),
        execution: Execution::Unary,
        input: None,
        output: Some(PayloadType::from_static("IndexStatus")),
        errors: &[errors::PERMISSION_DENIED, errors::LIMIT_EXCEEDED, errors::INTERNAL],
        events: &[],
        limits: &[],
    };
    /// Updates the index incrementally.
    IndexUpdatePrimitive(IndexUpdateRequest => Accepted) = DescriptorSpec {
        id: PrimitiveId::from_static("index.update"),
        access: Some(Access::Write),
        execution: Execution::Job,
        input: Some(PayloadType::from_static("IndexUpdateRequest")),
        output: Some(PayloadType::from_static("Accepted")),
        errors: &[
            errors::BUSY,
            errors::FAILED,
            errors::PATH_REJECTED,
            errors::PERMISSION_DENIED,
            errors::LIMIT_EXCEEDED,
            errors::INTERNAL,
        ],
        events: &[topics::UPDATED, topics::FAILED],
        limits: &[],
    };
    /// Rebuilds the index.
    IndexRebuildPrimitive(IndexRebuildRequest => Accepted) = DescriptorSpec {
        id: PrimitiveId::from_static("index.rebuild"),
        access: Some(Access::Write),
        execution: Execution::Job,
        input: None,
        output: Some(PayloadType::from_static("Accepted")),
        errors: &[
            errors::BUSY,
            errors::FAILED,
            errors::PERMISSION_DENIED,
            errors::LIMIT_EXCEEDED,
            errors::INTERNAL,
        ],
        events: &[topics::UPDATED, topics::FAILED],
        limits: &[],
    };
}

impl JobPrimitive for IndexUpdatePrimitive {
    type Result = IndexJobResult;
}

impl JobPrimitive for IndexRebuildPrimitive {
    type Result = IndexJobResult;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::{PrimitiveKind, ProtocolVersion};
    use crate::error::Validate;
    use crate::ids::ErrorCode;
    use crate::value::Value;

    fn timestamp(millis: i64) -> Timestamp {
        Timestamp::from_unix_millis(millis).unwrap()
    }

    fn coverage() -> IndexCoverage {
        IndexCoverage {
            complete: true,
            failed_regions: Vec::new(),
            updated_at: timestamp(1),
        }
    }

    #[test]
    fn index_requests_round_trip_with_optional_paths() {
        assert_eq!(serde_json::to_string(&IndexStatusRequest {}).unwrap(), "{}");
        assert_eq!(
            serde_json::to_string(&IndexRebuildRequest {}).unwrap(),
            "{}"
        );
        let request = IndexUpdateRequest {
            paths: Some(vec![DocumentPath::new("docs/a.md").unwrap()]),
        };
        let encoded = serde_json::to_string(&request).unwrap();
        assert_eq!(
            serde_json::from_str::<IndexUpdateRequest>(&encoded).unwrap(),
            request
        );
        let no_paths = IndexUpdateRequest { paths: None };
        assert!(!serde_json::to_string(&no_paths).unwrap().contains("paths"));
    }

    #[test]
    fn index_status_task_progress_is_separate_from_job_progress() {
        let task = IndexTask {
            kind: IndexTaskKind::Building,
            job_id: JobId::new("auto-1").unwrap(),
            progress: IndexTaskProgress {
                done: 2,
                total: Some(5),
                phase: Some("scan".to_owned()),
            },
        };
        let encoded = serde_json::to_string(&task).unwrap();
        assert!(encoded.contains(r#""phase":"scan""#));
        assert_eq!(serde_json::from_str::<IndexTask>(&encoded).unwrap(), task);
        let without_phase = IndexTask {
            progress: IndexTaskProgress {
                phase: None,
                ..task.progress
            },
            ..task
        };
        assert!(
            !serde_json::to_string(&without_phase)
                .unwrap()
                .contains("phase")
        );

        let status = IndexStatus {
            state: IndexState::Stale,
            task: Some(without_phase),
            index_version: IndexVersion(3),
            documents: 5,
            updated_at: timestamp(2),
            coverage: coverage(),
            last_error: Some(ErrorInfo {
                code: ErrorCode::new("internal").unwrap(),
                message: "failed".to_owned(),
                retryable: false,
                details: None,
                hint: None,
            }),
        };
        assert!(status.validate().is_ok());
        let encoded = serde_json::to_string(&status).unwrap();
        assert_eq!(
            serde_json::from_str::<IndexStatus>(&encoded).unwrap(),
            status
        );
        let no_task = IndexStatus {
            task: None,
            ..status
        };
        assert!(
            !serde_json::to_string(&no_task)
                .unwrap()
                .contains("\"task\"")
        );
        let invalid = IndexStatus {
            last_error: Some(ErrorInfo {
                code: ErrorCode::new("internal").unwrap(),
                message: "failed".to_owned(),
                retryable: false,
                details: Some(Value::Integer(1 << 53)),
                hint: None,
            }),
            ..no_task
        };
        assert!(invalid.validate().is_err());
        assert_eq!(
            serde_json::to_string(&IndexTaskKind::Rebuilding).unwrap(),
            "\"rebuilding\""
        );
    }

    #[test]
    fn index_job_result_and_events_round_trip() {
        let result = IndexJobResult {
            state: IndexState::Ready,
            index_version: IndexVersion(4),
            updated: 2,
            skipped: 1,
            errors: 0,
            coverage: coverage(),
        };
        let encoded = serde_json::to_string(&result).unwrap();
        assert_eq!(
            serde_json::from_str::<IndexJobResult>(&encoded).unwrap(),
            result
        );

        let updated = IndexUpdatedEvent {
            index_version: IndexVersion(4),
            state: IndexState::Ready,
            coverage: coverage(),
            updated_at: timestamp(3),
        };
        let encoded = serde_json::to_string(&updated).unwrap();
        assert_eq!(
            serde_json::from_str::<IndexUpdatedEvent>(&encoded).unwrap(),
            updated
        );
        let failed = IndexFailedEvent {
            job_id: None,
            error: ErrorInfo {
                code: ErrorCode::new("index.failed").unwrap(),
                message: "failed".to_owned(),
                retryable: false,
                details: None,
                hint: None,
            },
        };
        assert!(failed.validate().is_ok());
        let encoded = serde_json::to_string(&failed).unwrap();
        assert!(!encoded.contains("job_id"));
        assert_eq!(
            serde_json::from_str::<IndexFailedEvent>(&encoded).unwrap(),
            failed
        );
    }

    #[test]
    fn index_constants_and_descriptors_follow_contract() {
        for code in [
            errors::UNAVAILABLE,
            errors::BUSY,
            errors::FAILED,
            errors::PATH_REJECTED,
            errors::PERMISSION_DENIED,
            errors::LIMIT_EXCEEDED,
            errors::INTERNAL,
            warnings::PINYIN_UNSUPPORTED,
        ] {
            assert_eq!(ErrorCode::new(code.as_ref()).unwrap(), code);
        }
        assert_eq!(topics::UPDATED.as_ref(), "index.updated");
        assert_eq!(topics::FAILED.as_ref(), "index.failed");

        let descriptors = descriptors();
        assert_eq!(descriptors.len(), 3);
        for descriptor in descriptors {
            assert_eq!(descriptor.kind, PrimitiveKind::Service);
            assert!(descriptor.validate().is_ok());
            assert_eq!(descriptor.since, ProtocolVersion::CURRENT);
        }
        let status = descriptors
            .iter()
            .find(|descriptor| descriptor.id.as_ref() == "index.status")
            .unwrap();
        assert_eq!(status.access, Some(Access::Read));
        assert_eq!(status.execution, Execution::Unary);
        assert!(!status.errors.contains(&errors::UNAVAILABLE));
        let update = descriptors
            .iter()
            .find(|descriptor| descriptor.id.as_ref() == "index.update")
            .unwrap();
        assert_eq!(update.access, Some(Access::Write));
        assert_eq!(update.execution, Execution::Job);
        assert!(update.errors.contains(&errors::BUSY));
        assert!(update.errors.contains(&errors::FAILED));
        assert!(update.errors.contains(&errors::PATH_REJECTED));
        assert!(!update.errors.contains(&errors::UNAVAILABLE));
        assert_eq!(update.events, [topics::UPDATED, topics::FAILED]);
        let rebuild = descriptors
            .iter()
            .find(|descriptor| descriptor.id.as_ref() == "index.rebuild")
            .unwrap();
        assert_eq!(rebuild.access, Some(Access::Write));
        assert_eq!(rebuild.execution, Execution::Job);
        assert!(rebuild.errors.contains(&errors::BUSY));
        assert!(rebuild.errors.contains(&errors::FAILED));
        assert!(!rebuild.errors.contains(&errors::PATH_REJECTED));
        assert!(!rebuild.errors.contains(&errors::UNAVAILABLE));

        fn assert_job<P: JobPrimitive<Result = IndexJobResult>>() {}
        assert_job::<IndexUpdatePrimitive>();
        assert_job::<IndexRebuildPrimitive>();
    }
}
