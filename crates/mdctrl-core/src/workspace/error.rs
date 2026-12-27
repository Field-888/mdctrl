//! Workspace errors.

use mdctrl_protocol::domain::workspace::errors;
use mdctrl_protocol::{
    ConfigFingerprint, ErrorCode, ProtocolVersion, Timestamp, Value, WorkspaceSchemaVersion,
};

use super::config::ConfigLayerKind;
use crate::error::{CoreError, ErrorSource, number, object, text};

/// How the process that holds the lock runs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LockMode {
    /// Server inside a client process.
    Embedded,
    /// Separate server process.
    Daemon,
}

impl LockMode {
    fn as_str(self) -> &'static str {
        match self {
            Self::Embedded => "embedded",
            Self::Daemon => "daemon",
        }
    }
}

/// Public description of the process that holds the workspace lock.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LockHolder {
    /// Process identifier.
    pub pid: u32,
    /// Server mode.
    pub mode: LockMode,
    /// When the lock was taken.
    pub started_at: Timestamp,
    /// Protocol version of the holder.
    pub protocol_version: ProtocolVersion,
}

/// Failure of a workspace operation.
#[derive(Debug, thiserror::Error)]
pub enum WorkspaceError {
    /// No workspace root was found.
    #[error("no workspace was found")]
    NotFound,
    /// The root exists but is not initialized.
    #[error("the workspace is not initialized")]
    NotInitialized,
    /// Another process holds the lock.
    #[error("the workspace is in use by process {}", .holder.pid)]
    Locked {
        /// Holder of the lock.
        holder: LockHolder,
    },
    /// The configuration is invalid.
    #[error("invalid configuration: {reason}")]
    ConfigInvalid {
        /// Affected layer.
        layer: Option<ConfigLayerKind>,
        /// Dotted key path.
        key_path: Option<String>,
        /// English reason.
        reason: String,
    },
    /// The configuration changed since it was read.
    #[error("the configuration changed since it was read")]
    ConfigConflict {
        /// Fingerprint the change was based on.
        base: ConfigFingerprint,
        /// Current fingerprint.
        current: ConfigFingerprint,
    },
    /// The key is not allowed in this layer.
    #[error("configuration key `{key_path}` is not allowed here: {reason}")]
    ConfigForbidden {
        /// Affected layer.
        layer: ConfigLayerKind,
        /// Dotted key path.
        key_path: String,
        /// English reason.
        reason: String,
    },
    /// The persistent state is newer than this program.
    #[error("workspace schema {} is newer than the supported version {}", .found.0, .supported.0)]
    SchemaUnsupported {
        /// Version on disk.
        found: WorkspaceSchemaVersion,
        /// Newest supported version.
        supported: WorkspaceSchemaVersion,
    },
    /// Migrating the persistent state failed.
    #[error("migrating the workspace schema from {} to {} failed", .from.0, .to.0)]
    SchemaMigrationFailed {
        /// Version before the migration.
        from: WorkspaceSchemaVersion,
        /// Intended version.
        to: WorkspaceSchemaVersion,
        /// Cause.
        #[source]
        source: ErrorSource,
    },
    /// The persistent state is damaged or contradictory.
    #[error("the workspace state is invalid: {reason}")]
    StateInvalid {
        /// English reason without local paths.
        reason: String,
    },
    /// Part of the workspace cannot be written.
    #[error("the workspace is not writable: {area}")]
    NotWritable {
        /// Affected area without local paths.
        area: String,
    },
    /// A path is not allowed.
    #[error("path rejected: {reason}")]
    PathRejected {
        /// Input, only when it is safe to publish.
        path: Option<String>,
        /// English reason.
        reason: String,
    },
}

impl CoreError for WorkspaceError {
    fn code(&self) -> ErrorCode {
        match self {
            Self::NotFound => errors::NOT_FOUND,
            Self::NotInitialized => errors::NOT_INITIALIZED,
            Self::Locked { .. } => errors::LOCKED,
            Self::ConfigInvalid { .. } => errors::CONFIG_INVALID,
            Self::ConfigConflict { .. } => errors::CONFIG_CONFLICT,
            Self::ConfigForbidden { .. } => errors::CONFIG_FORBIDDEN,
            Self::SchemaUnsupported { .. } => errors::SCHEMA_UNSUPPORTED,
            Self::SchemaMigrationFailed { .. } => errors::SCHEMA_MIGRATION_FAILED,
            Self::StateInvalid { .. } => errors::STATE_INVALID,
            Self::NotWritable { .. } => errors::NOT_WRITABLE,
            Self::PathRejected { .. } => errors::PATH_REJECTED,
        }
    }

    fn details(&self) -> Option<Value> {
        let details = match self {
            Self::NotFound | Self::NotInitialized => return None,
            Self::Locked { holder } => object([
                ("pid", number(holder.pid.into())),
                ("mode", text(holder.mode.as_str())),
                ("started_at", text(&holder.started_at)),
                (
                    "protocol_version",
                    object([
                        ("major", number(holder.protocol_version.major.into())),
                        ("minor", number(holder.protocol_version.minor.into())),
                    ]),
                ),
            ]),
            Self::ConfigInvalid {
                layer,
                key_path,
                reason,
            } => {
                let layer = layer.map(|layer| ("layer", text(layer.as_str())));
                let key_path = key_path.as_ref().map(|path| ("key_path", text(path)));
                with_reason(reason, layer.into_iter().chain(key_path))
            }
            Self::ConfigConflict { base, current } => {
                object([("base", text(base)), ("current", text(current))])
            }
            Self::ConfigForbidden {
                layer,
                key_path,
                reason,
            } => with_reason(
                reason,
                [
                    ("layer", text(layer.as_str())),
                    ("key_path", text(key_path)),
                ],
            ),
            Self::SchemaUnsupported { found, supported } => object([
                ("found", number(found.0.into())),
                ("supported", number(supported.0.into())),
            ]),
            Self::SchemaMigrationFailed { from, to, .. } => {
                object([("from", number(from.0.into())), ("to", number(to.0.into()))])
            }
            Self::StateInvalid { reason } => with_reason(reason, []),
            Self::NotWritable { area } => object([("area", text(area))]),
            Self::PathRejected { path, reason } => {
                with_reason(reason, path.as_ref().map(|path| ("path", text(path))))
            }
        };
        Some(details)
    }
}

fn with_reason(reason: &str, entries: impl IntoIterator<Item = (&'static str, Value)>) -> Value {
    Value::Object(
        entries
            .into_iter()
            .chain([("reason", text(reason))])
            .map(|(key, value)| (key.to_owned(), value))
            .collect(),
    )
}
