//! Document errors.

use mdctrl_protocol::domain::document::errors;
use mdctrl_protocol::{DocumentPath, DocumentVersion, ErrorCode, Value};

use crate::error::{CoreError, object, text, version};

/// Failure of a document operation.
#[derive(Clone, Debug, Eq, PartialEq, thiserror::Error)]
pub enum DocumentError {
    /// The document does not exist.
    #[error("document not found: {path}")]
    NotFound {
        /// Document path.
        path: DocumentPath,
    },
    /// The document cannot be read.
    #[error("document cannot be read: {path}")]
    Unreadable {
        /// Document path.
        path: DocumentPath,
        /// English reason without local paths.
        reason: String,
    },
    /// The document has not been observed yet.
    #[error("document state is unknown: {path}")]
    StateUnknown {
        /// Document path.
        path: DocumentPath,
    },
    /// The requested version is not current.
    #[error("the requested document version is not current")]
    VersionMismatch {
        /// Requested version.
        expected: DocumentVersion,
        /// Current version.
        current: Option<DocumentVersion>,
    },
}

impl CoreError for DocumentError {
    fn code(&self) -> ErrorCode {
        match self {
            Self::NotFound { .. } => errors::NOT_FOUND,
            Self::Unreadable { .. } => errors::UNREADABLE,
            Self::StateUnknown { .. } => errors::STATE_UNKNOWN,
            Self::VersionMismatch { .. } => errors::VERSION_MISMATCH,
        }
    }

    fn details(&self) -> Option<Value> {
        Some(match self {
            Self::NotFound { path } | Self::StateUnknown { path } => object([("path", text(path))]),
            Self::Unreadable { path, reason } => {
                object([("path", text(path)), ("reason", text(reason))])
            }
            Self::VersionMismatch {
                expected,
                current: None,
            } => object([("expected", version(expected))]),
            Self::VersionMismatch {
                expected,
                current: Some(current),
            } => object([
                ("expected", version(expected)),
                ("current", version(current)),
            ]),
        })
    }
}
