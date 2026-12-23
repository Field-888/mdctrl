//! Document aggregate.

use mdctrl_protocol::{ByteSize, DocumentPath, DocumentVersion, Timestamp};

use super::error::DocumentError;
use super::metadata::{DocumentLifecycle, DocumentMetadata, TagSet};
use super::observation::DocumentObservation;
use crate::error::ErrorReport;

/// Observed state of a document.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DocumentState {
    /// The document exists and was read.
    Present,
    /// The document exists but cannot be read.
    Unreadable,
    /// The current state is not known.
    Unknown,
    /// The document was deleted.
    Deleted,
}

/// Current state of one document.
#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    path: DocumentPath,
    state: DocumentState,
    version: Option<DocumentVersion>,
    size: Option<ByteSize>,
    modified_at: Option<Timestamp>,
    metadata: DocumentMetadata,
}

/// Document entry shown in lists.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocumentSummary {
    /// Document path.
    pub path: DocumentPath,
    /// Title.
    pub title: Option<String>,
    /// Observed state.
    pub state: DocumentState,
    /// Last readable version.
    pub version: Option<DocumentVersion>,
    /// Last known size.
    pub size: Option<ByteSize>,
    /// Last known modification time.
    pub modified_at: Option<Timestamp>,
    /// Editorial life cycle.
    pub lifecycle: DocumentLifecycle,
    /// Classified tags.
    pub tags: TagSet,
}

impl Document {
    /// Creates a document from its first observation.
    pub fn from_observation(observation: &DocumentObservation) -> Self {
        let mut document = Self {
            path: observation.path.clone(),
            state: observation.state,
            version: None,
            size: None,
            modified_at: None,
            metadata: DocumentMetadata::default(),
        };
        document.observe(observation);
        document
    }

    /// Applies an observation of the same path.
    ///
    /// A `Present` observation replaces every value. Other states keep the last readable values.
    pub fn observe(&mut self, observation: &DocumentObservation) {
        self.state = observation.state;
        if observation.state == DocumentState::Present {
            self.version = observation.version.clone();
            self.size = observation.size;
            self.modified_at = observation.modified_at.clone();
            self.metadata = observation.metadata.clone().unwrap_or_default();
        }
    }

    /// Checks content identity for an exact request. Revisions are ignored.
    pub fn check_exact_version(&self, expected: &DocumentVersion) -> Result<(), ErrorReport> {
        match &self.version {
            Some(current) if current.matches_fingerprint(expected) => Ok(()),
            current => Err(ErrorReport::new(DocumentError::VersionMismatch {
                expected: expected.clone(),
                current: current.clone(),
            })),
        }
    }

    /// Returns the list entry.
    pub fn summary(&self) -> DocumentSummary {
        DocumentSummary {
            path: self.path.clone(),
            title: self.metadata.title.clone(),
            state: self.state,
            version: self.version.clone(),
            size: self.size,
            modified_at: self.modified_at.clone(),
            lifecycle: self.metadata.lifecycle.clone(),
            tags: self.metadata.tags.clone(),
        }
    }

    /// Document path.
    pub fn path(&self) -> &DocumentPath {
        &self.path
    }

    /// Observed state.
    pub fn state(&self) -> DocumentState {
        self.state
    }

    /// Last readable version.
    pub fn version(&self) -> Option<&DocumentVersion> {
        self.version.as_ref()
    }

    /// Last known size.
    pub fn size(&self) -> Option<ByteSize> {
        self.size
    }

    /// Last known modification time.
    pub fn modified_at(&self) -> Option<&Timestamp> {
        self.modified_at.as_ref()
    }

    /// Last readable metadata.
    pub fn metadata(&self) -> &DocumentMetadata {
        &self.metadata
    }
}
