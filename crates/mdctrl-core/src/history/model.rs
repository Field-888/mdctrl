//! History aggregate.

use std::collections::BTreeMap;

use mdctrl_protocol::{DocumentPath, DocumentVersion, HistoryNodeId, Timestamp};

use super::node::HistoryNode;
use crate::document::DocumentState;

/// History of every observed document.
#[derive(Debug, Default)]
pub struct History {
    pub(super) trees: BTreeMap<DocumentPath, HistoryTree>,
}

impl History {
    /// Creates an empty history.
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns the history of one document.
    pub fn tree(&self, path: &DocumentPath) -> Option<&HistoryTree> {
        self.trees.get(path)
    }

    /// Iterates over all documents in path order.
    pub fn trees(&self) -> impl Iterator<Item = &HistoryTree> + '_ {
        self.trees.values()
    }
}

/// History of one document.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoryTree {
    pub(super) path: DocumentPath,
    pub(super) nodes: Vec<HistoryNode>,
    pub(super) current: HistoryHead,
    pub(super) first_seen_at: Timestamp,
    pub(super) last_observed_at: Timestamp,
    pub(super) last_changed_at: Timestamp,
}

impl HistoryTree {
    pub(super) fn new(path: DocumentPath, observed_at: Timestamp) -> Self {
        Self {
            path,
            nodes: Vec::new(),
            current: HistoryHead {
                node_id: None,
                state: DocumentState::Unknown,
                version: None,
            },
            first_seen_at: observed_at.clone(),
            last_observed_at: observed_at.clone(),
            last_changed_at: observed_at,
        }
    }

    /// Document path.
    pub fn path(&self) -> &DocumentPath {
        &self.path
    }

    /// Nodes in creation order.
    pub fn nodes(&self) -> &[HistoryNode] {
        &self.nodes
    }

    /// Current position.
    pub fn current(&self) -> &HistoryHead {
        &self.current
    }

    /// First observation.
    pub fn first_seen_at(&self) -> &Timestamp {
        &self.first_seen_at
    }

    /// Latest observation.
    pub fn last_observed_at(&self) -> &Timestamp {
        &self.last_observed_at
    }

    /// Latest recorded change.
    pub fn last_changed_at(&self) -> &Timestamp {
        &self.last_changed_at
    }
}

/// Current position in a document history.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct HistoryHead {
    /// Latest node.
    pub node_id: Option<HistoryNodeId>,
    /// Latest observed state.
    pub state: DocumentState,
    /// Latest readable version.
    pub version: Option<DocumentVersion>,
}
