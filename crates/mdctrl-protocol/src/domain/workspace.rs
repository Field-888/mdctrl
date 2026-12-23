//! Workspace status, configuration summary and scan summary.

use serde::{Deserialize, Serialize};

use crate::base::{
    Access, CoverageReason, DocumentPath, Execution, ProtocolVersion, Timestamp,
    WorkspaceSchemaVersion,
};
use crate::error::always_valid;
use crate::ids::{PayloadType, PrimitiveId, WorkspaceId};
use crate::registry::{DescriptorSpec, primitives};

/// Empty payload of `workspace.status`.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceStatusRequest {}

/// Reply of `workspace.status`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceStatus {
    /// Workspace identifier.
    pub workspace_id: WorkspaceId,
    /// Version of the persistent state.
    pub schema_version: WorkspaceSchemaVersion,
    /// State of the workspace root.
    pub state: WorkspaceState,
    /// Name of the root directory.
    pub display_name: String,
    /// Configuration summary.
    pub config_summary: ConfigSummary,
    /// Scan summary.
    pub scan_summary: ScanSummary,
    /// Holder of the workspace lock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<LockInfo>,
}

/// State of the workspace root.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceState {
    /// Shared configuration and local state are present and current.
    Ready,
    /// Only the shared configuration exists.
    SharedOnly,
    /// Only the local state exists.
    LocalOnly,
    /// Local state needs migration.
    Migrating,
    /// Local state cannot be used.
    Error,
}

/// Summary of the effective configuration.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ConfigSummary {
    /// Names of the configured sections.
    pub sections: Vec<String>,
    /// Problems found while loading.
    pub warnings: Vec<ConfigWarning>,
}

/// Problem found in a configuration layer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ConfigWarning {
    /// Layer with the problem.
    pub layer: ConfigLayerKind,
    /// Dotted key path. Empty when the whole layer is affected.
    pub key_path: String,
    /// Kind of problem.
    pub kind: ConfigWarningKind,
    /// Reason of a failed reload.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

/// Configuration layer.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigLayerKind {
    /// Committed `mdctrl.toml`.
    Shared,
    /// Local configuration.
    Local,
}

/// Kind of configuration problem.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigWarningKind {
    /// The key is not known and was ignored.
    UnknownKey,
    /// The shared layer seems to contain a credential.
    SuspectedCredential,
    /// Reloading failed and the previous configuration stays in effect.
    ReloadFailed,
}

/// Summary of the workspace scan.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScanSummary {
    /// Scan progress.
    pub state: ScanState,
    /// Whether every region was covered.
    pub complete: bool,
    /// Number of known documents.
    pub documents: u64,
    /// Regions that could not be covered.
    pub failed_regions: Vec<ScanFailedRegion>,
    /// Ordering value of the published list.
    pub updated_at: Timestamp,
}

/// Scan progress.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanState {
    /// The first scan is running.
    Scanning,
    /// The scan covered everything.
    Ready,
    /// The scan finished with gaps.
    Incomplete,
    /// The scan failed.
    Error,
}

/// Region that a scan could not cover.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ScanFailedRegion {
    /// Affected path.
    pub path: DocumentPath,
    /// Why it is not covered.
    pub reason: CoverageReason,
}

/// How the server runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LockMode {
    /// Inside a client process.
    Embedded,
    /// As a separate process.
    Daemon,
}

/// Holder of the workspace lock.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct LockInfo {
    /// Process identifier.
    pub pid: u32,
    /// Server mode.
    pub mode: LockMode,
    /// When the lock was taken.
    pub started_at: Timestamp,
    /// Protocol version of the holder.
    pub protocol_version: ProtocolVersion,
}

/// Payload of `workspace.config_changed`, one event per changed layer.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceConfigChangedEvent {
    /// Changed layer.
    pub layer: ConfigLayerKind,
    /// Changed sections.
    pub sections: Vec<String>,
    /// Dotted paths of changed keys. Empty when they cannot be identified.
    pub changed_paths: Vec<String>,
    /// When the change took effect.
    pub effective_at: Timestamp,
}

/// Payload of `workspace.scan_updated`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct WorkspaceScanUpdatedEvent {
    /// Whether every region was covered.
    pub complete: bool,
    /// Number of known documents.
    pub documents: u64,
    /// Regions that could not be covered.
    pub failed_regions: Vec<ScanFailedRegion>,
    /// Ordering value of the published list.
    pub updated_at: Timestamp,
}

always_valid!(
    WorkspaceStatusRequest,
    WorkspaceStatus,
    ConfigSummary,
    ConfigWarning,
    ScanSummary,
    ScanFailedRegion,
    LockInfo,
    WorkspaceConfigChangedEvent,
    WorkspaceScanUpdatedEvent,
);

/// Error codes of the workspace domain.
pub mod errors {
    use crate::ids::{ErrorCode, string_constants};

    pub use crate::base::error::{INTERNAL, LIMIT_EXCEEDED};

    string_constants! {
        ErrorCode;
        /// No workspace root was found.
        NOT_FOUND = "workspace.not_found",
        /// The workspace is not initialized.
        NOT_INITIALIZED = "workspace.not_initialized",
        /// Another process holds the workspace lock.
        LOCKED = "workspace.locked",
        /// The configuration is invalid.
        CONFIG_INVALID = "workspace.config_invalid",
        /// The configuration changed since it was read.
        CONFIG_CONFLICT = "workspace.config_conflict",
        /// The key is not allowed in this layer.
        CONFIG_FORBIDDEN = "workspace.config_forbidden",
        /// The persistent state is newer than this program.
        SCHEMA_UNSUPPORTED = "workspace.schema_unsupported",
        /// Migrating the persistent state failed.
        SCHEMA_MIGRATION_FAILED = "workspace.schema_migration_failed",
        /// The persistent state is damaged.
        STATE_INVALID = "workspace.state_invalid",
        /// The workspace cannot be written.
        NOT_WRITABLE = "workspace.not_writable",
        /// The path is outside the workspace or not allowed.
        PATH_REJECTED = "path.rejected",
        /// The caller may not use the primitive.
        PERMISSION_DENIED = "permission.denied",
    }
}

/// Topics of the workspace domain.
pub mod topics {
    use crate::ids::{EventTopic, string_constants};

    string_constants! {
        EventTopic;
        /// A configuration layer changed.
        CONFIG_CHANGED = "workspace.config_changed",
        /// The document list or scan summary changed.
        SCAN_UPDATED = "workspace.scan_updated",
    }
}

primitives! {
    /// Reads the workspace status.
    WorkspaceStatusPrimitive(WorkspaceStatusRequest => WorkspaceStatus) = DescriptorSpec {
        id: PrimitiveId::from_static("workspace.status"),
        access: Some(Access::Read),
        execution: Execution::Unary,
        input: None,
        output: Some(PayloadType::from_static("WorkspaceStatus")),
        errors: &[
            errors::NOT_FOUND,
            errors::NOT_INITIALIZED,
            errors::LOCKED,
            errors::CONFIG_INVALID,
            errors::CONFIG_CONFLICT,
            errors::CONFIG_FORBIDDEN,
            errors::SCHEMA_UNSUPPORTED,
            errors::SCHEMA_MIGRATION_FAILED,
            errors::STATE_INVALID,
            errors::NOT_WRITABLE,
            errors::PERMISSION_DENIED,
            errors::LIMIT_EXCEEDED,
            errors::INTERNAL,
        ],
        events: &[topics::CONFIG_CHANGED, topics::SCAN_UPDATED],
        limits: &[],
    };
}
