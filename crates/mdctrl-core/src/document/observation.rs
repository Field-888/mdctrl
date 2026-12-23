//! Observations reported by the server.

use mdctrl_protocol::{ByteSize, DocumentPath, DocumentVersion, Timestamp};

use super::metadata::DocumentMetadata;
use super::model::DocumentState;

/// What the server saw when it looked at a document.
#[derive(Clone, Debug, PartialEq)]
pub struct DocumentObservation {
    /// Document path.
    pub path: DocumentPath,
    /// Observed state.
    pub state: DocumentState,
    /// Version of the content.
    pub version: Option<DocumentVersion>,
    /// File size.
    pub size: Option<ByteSize>,
    /// Modification time of the file.
    pub modified_at: Option<Timestamp>,
    /// Extracted metadata.
    pub metadata: Option<DocumentMetadata>,
    /// When the observation was made.
    pub observed_at: Timestamp,
    /// What triggered the observation.
    pub source: ObservationSource,
}

/// What triggered an observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ObservationSource {
    /// First scan after start.
    InitialScan,
    /// Periodic or requested reconciliation.
    Reconcile,
    /// File system notification.
    Watch,
    /// Write performed by the server.
    ServerWrite,
    /// Git import.
    Git,
}
