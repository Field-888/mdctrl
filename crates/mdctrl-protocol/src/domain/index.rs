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
