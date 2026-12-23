//! Conversion of observations to history nodes.

use mdctrl_protocol::{ChangeId, DurationMs, HistoryNodeId, ProvenanceId, Timestamp};

use super::model::{History, HistoryHead, HistoryTree};
use super::node::{
    HistoryChange, HistoryNode, HistoryNodeKind, HistoryNodeRole, HistoryNodeStatus,
};
use crate::document::{DocumentObservation, DocumentState};

/// Source of new identifiers, implemented by the server.
pub trait HistoryIdSource {
    /// Returns an unused node identifier.
    fn next_node_id(&mut self) -> HistoryNodeId;
    /// Returns an unused change identifier.
    fn next_change_id(&mut self) -> ChangeId;
}

/// When consecutive modifications share one node.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SeriesPolicy {
    /// Longest pause between two changes.
    pub idle_ms: DurationMs,
    /// Longest time from the first to the last change.
    pub span_ms: DurationMs,
    /// Most changes in one node.
    pub max_changes: u32,
}

/// Settings of one observation.
#[derive(Clone, Copy, Debug)]
pub struct ObservationContext<'a> {
    /// Series limits.
    pub series: &'a SeriesPolicy,
    /// Provenance of a server write. MVP1 has no writes and does not record it.
    pub provenance_id: Option<&'a ProvenanceId>,
}

/// What an observation changed.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ObservationOutcome {
    /// Node that received the change.
    pub node_id: Option<HistoryNodeId>,
    /// Recorded change.
    pub change_id: Option<ChangeId>,
    /// Whether the node is new.
    pub created_node: bool,
    /// Whether the change was appended to an existing node.
    pub appended_change: bool,
    /// Position after the observation.
    pub head: HistoryHead,
}

impl History {
    /// Records an observation. Always succeeds because it only changes memory.
    pub fn observe(
        &mut self,
        observation: &DocumentObservation,
        context: &ObservationContext<'_>,
        ids: &mut dyn HistoryIdSource,
    ) -> ObservationOutcome {
        let tree = self
            .trees
            .entry(observation.path.clone())
            .or_insert_with(|| {
                HistoryTree::new(observation.path.clone(), observation.observed_at.clone())
            });
        tree.last_observed_at = observation.observed_at.clone();
        let recorded = match tree.pending_kind(observation) {
            Some(HistoryNodeKind::Modified) if tree.can_append(observation, context.series) => {
                tree.append_change(observation, ids)
            }
            Some(kind) => Some(tree.create_node(kind, observation, ids)),
            None => None,
        };
        tree.current.state = observation.state;
        if observation.state == DocumentState::Present {
            tree.current.version = observation.version.clone();
        }
        let head = tree.current.clone();
        match recorded {
            Some(recorded) => {
                tree.last_changed_at = observation.observed_at.clone();
                ObservationOutcome {
                    node_id: Some(recorded.node_id),
                    change_id: Some(recorded.change_id),
                    created_node: recorded.is_new_node,
                    appended_change: !recorded.is_new_node,
                    head,
                }
            }
            None => ObservationOutcome {
                node_id: None,
                change_id: None,
                created_node: false,
                appended_change: false,
                head,
            },
        }
    }
}

struct Recorded {
    node_id: HistoryNodeId,
    change_id: ChangeId,
    is_new_node: bool,
}

impl HistoryTree {
    /// Decides which change the observation represents, if any.
    fn pending_kind(&self, observation: &DocumentObservation) -> Option<HistoryNodeKind> {
        let base = self.nodes.last().and_then(HistoryNode::state);
        match observation.state {
            DocumentState::Unknown => None,
            state if state != DocumentState::Present && base == Some(state) => None,
            DocumentState::Unreadable => Some(HistoryNodeKind::Unreadable),
            DocumentState::Deleted => Some(HistoryNodeKind::Deleted),
            DocumentState::Present => match base {
                None => Some(HistoryNodeKind::Created),
                Some(DocumentState::Unreadable | DocumentState::Deleted) => {
                    Some(HistoryNodeKind::Restored)
                }
                Some(_) => {
                    let is_same_content = observation
                        .version
                        .as_ref()
                        .zip(self.current.version.as_ref())
                        .is_some_and(|(new, current)| new.matches_fingerprint(current));
                    (!is_same_content).then_some(HistoryNodeKind::Modified)
                }
            },
        }
    }

    fn can_append(&self, observation: &DocumentObservation, policy: &SeriesPolicy) -> bool {
        let Some(node) = self.nodes.last() else {
            return false;
        };
        let latest = node.ended_at.as_ref().unwrap_or(&node.started_at);
        node.kind == Some(HistoryNodeKind::Modified)
            && node.status == HistoryNodeStatus::Active
            && node.change_count < policy.max_changes
            && is_within(latest, &observation.observed_at, policy.idle_ms)
            && is_within(&node.started_at, &observation.observed_at, policy.span_ms)
    }

    fn append_change(
        &mut self,
        observation: &DocumentObservation,
        ids: &mut dyn HistoryIdSource,
    ) -> Option<Recorded> {
        let node = self.nodes.last_mut()?;
        let change_id = ids.next_change_id();
        node.changes.push(change(
            change_id.clone(),
            node.id.clone(),
            HistoryNodeKind::Modified,
            observation,
        ));
        node.change_count += 1;
        node.ended_at = Some(observation.observed_at.clone());
        if observation.version.is_some() {
            node.version = observation.version.clone();
        }
        Some(Recorded {
            node_id: node.id.clone(),
            change_id,
            is_new_node: false,
        })
    }

    fn create_node(
        &mut self,
        kind: HistoryNodeKind,
        observation: &DocumentObservation,
        ids: &mut dyn HistoryIdSource,
    ) -> Recorded {
        let node_id = ids.next_node_id();
        let change_id = ids.next_change_id();
        let is_readable = observation.state == DocumentState::Present;
        self.nodes.push(HistoryNode {
            id: node_id.clone(),
            path: observation.path.clone(),
            role: HistoryNodeRole::Observation,
            kind: Some(kind),
            state: Some(observation.state),
            version: observation.version.clone().filter(|_| is_readable),
            parent_ids: self.current.node_id.iter().cloned().collect(),
            started_at: observation.observed_at.clone(),
            ended_at: (kind == HistoryNodeKind::Modified).then(|| observation.observed_at.clone()),
            change_count: 1,
            status: HistoryNodeStatus::Active,
            changes: vec![change(
                change_id.clone(),
                node_id.clone(),
                kind,
                observation,
            )],
        });
        self.current.node_id = Some(node_id.clone());
        Recorded {
            node_id,
            change_id,
            is_new_node: true,
        }
    }
}

fn change(
    id: ChangeId,
    node_id: HistoryNodeId,
    kind: HistoryNodeKind,
    observation: &DocumentObservation,
) -> HistoryChange {
    HistoryChange {
        id,
        node_id,
        path: observation.path.clone(),
        kind,
        observed_at: observation.observed_at.clone(),
        version: observation.version.clone(),
        size: observation.size,
        source: observation.source,
    }
}

/// Compares elapsed time with a limit. A clock that moved backwards counts as no time.
fn is_within(start: &Timestamp, end: &Timestamp, limit: DurationMs) -> bool {
    let (Ok(start), Ok(end)) = (start.unix_millis(), end.unix_millis()) else {
        return false;
    };
    u64::try_from(end - start).unwrap_or(0) <= limit.0
}
