//! History errors.

use mdctrl_protocol::domain::history::errors;
use mdctrl_protocol::{DocumentPath, ErrorCode, HistoryNodeId, ProvenanceId, Value};

use crate::error::{CoreError, ErrorSource, object, text};

/// Failure of a history operation.
#[derive(Debug, thiserror::Error)]
pub enum HistoryError {
    /// The document has no history.
    #[error("no history for document: {path}")]
    NotFound {
        /// Document path.
        path: DocumentPath,
    },
    /// The node does not exist.
    #[error("history node not found: {node_id}")]
    NodeNotFound {
        /// Requested node.
        node_id: HistoryNodeId,
    },
    /// The provenance record does not exist.
    #[error("provenance record not found: {provenance_id}")]
    ProvenanceNotFound {
        /// Requested record.
        provenance_id: ProvenanceId,
    },
    /// The history store cannot be used.
    #[error("history is unavailable: {reason}")]
    Unavailable {
        /// English reason without local paths.
        reason: String,
        /// Cause, kept for logs only.
        #[source]
        source: Option<ErrorSource>,
    },
}

impl CoreError for HistoryError {
    fn code(&self) -> ErrorCode {
        match self {
            Self::NotFound { .. } => errors::NOT_FOUND,
            Self::NodeNotFound { .. } => errors::NODE_NOT_FOUND,
            Self::ProvenanceNotFound { .. } => errors::PROVENANCE_NOT_FOUND,
            Self::Unavailable { .. } => errors::UNAVAILABLE,
        }
    }

    fn details(&self) -> Option<Value> {
        Some(match self {
            Self::NotFound { path } => object([("path", text(path))]),
            Self::NodeNotFound { node_id } => object([("node_id", text(node_id))]),
            Self::ProvenanceNotFound { provenance_id } => {
                object([("provenance_id", text(provenance_id))])
            }
            Self::Unavailable { reason, .. } => object([("reason", text(reason))]),
        })
    }
}
