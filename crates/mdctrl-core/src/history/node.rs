//! History nodes and changes.

use mdctrl_protocol::{
    ByteSize, ChangeId, DocumentPath, DocumentVersion, HistoryNodeId, Timestamp,
};

use crate::document::{DocumentState, ObservationSource};

/// Role of a node.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryNodeRole {
    /// Created from observations.
    Observation,
    /// Created from a Git commit. Not produced in MVP1.
    Commit,
}

/// Kind of change a node records.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryNodeKind {
    /// First readable observation.
    Created,
    /// Changed content.
    Modified,
    /// Deleted.
    Deleted,
    /// Not readable.
    Unreadable,
    /// Readable again.
    Restored,
    /// Merged. Not produced in MVP1.
    Merged,
}

/// Status of a node.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum HistoryNodeStatus {
    /// Part of the visible history.
    Active,
    /// Absorbed by a commit.
    Absorbed,
    /// No longer reachable.
    Abandoned,
    /// Replaced by rewritten history.
    Archived,
}

/// Step in the history of a document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoryNode {
    pub(super) id: HistoryNodeId,
    pub(super) path: DocumentPath,
    pub(super) role: HistoryNodeRole,
    pub(super) kind: Option<HistoryNodeKind>,
    pub(super) state: Option<DocumentState>,
    pub(super) version: Option<DocumentVersion>,
    pub(super) parent_ids: Vec<HistoryNodeId>,
    pub(super) started_at: Timestamp,
    pub(super) ended_at: Option<Timestamp>,
    pub(super) change_count: u32,
    pub(super) status: HistoryNodeStatus,
    pub(super) changes: Vec<HistoryChange>,
}

impl HistoryNode {
    /// Node identifier.
    pub fn id(&self) -> &HistoryNodeId {
        &self.id
    }

    /// Document path.
    pub fn path(&self) -> &DocumentPath {
        &self.path
    }

    /// Node role.
    pub fn role(&self) -> HistoryNodeRole {
        self.role
    }

    /// Kind of change. Absent for commit nodes.
    pub fn kind(&self) -> Option<HistoryNodeKind> {
        self.kind
    }

    /// Document state after the node. Absent for commit nodes.
    pub fn state(&self) -> Option<DocumentState> {
        self.state
    }

    /// Last readable version recorded by the node.
    pub fn version(&self) -> Option<&DocumentVersion> {
        self.version.as_ref()
    }

    /// Previous nodes.
    pub fn parent_ids(&self) -> &[HistoryNodeId] {
        &self.parent_ids
    }

    /// Time of the first change.
    pub fn started_at(&self) -> &Timestamp {
        &self.started_at
    }

    /// Time of the latest change of a modification series.
    pub fn ended_at(&self) -> Option<&Timestamp> {
        self.ended_at.as_ref()
    }

    /// Number of recorded changes.
    pub fn change_count(&self) -> u32 {
        self.change_count
    }

    /// Node status.
    pub fn status(&self) -> HistoryNodeStatus {
        self.status
    }

    /// Recorded changes, oldest first.
    pub fn changes(&self) -> &[HistoryChange] {
        &self.changes
    }
}

/// One recorded change.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoryChange {
    /// Change identifier.
    pub id: ChangeId,
    /// Node that contains the change.
    pub node_id: HistoryNodeId,
    /// Document path.
    pub path: DocumentPath,
    /// Kind of change.
    pub kind: HistoryNodeKind,
    /// When the change was observed.
    pub observed_at: Timestamp,
    /// Observed version.
    pub version: Option<DocumentVersion>,
    /// Observed size.
    pub size: Option<ByteSize>,
    /// What triggered the observation.
    pub source: ObservationSource,
}
