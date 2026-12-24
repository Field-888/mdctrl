//! History events. History queries are added in a later stage.

use serde::{Deserialize, Serialize};

use crate::base::{DocumentPath, Timestamp};
use crate::error::always_valid;
use crate::ids::{HistoryNodeId, ProvenanceId};

/// What changed in the history.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum HistoryChangedReason {
    /// A node was created.
    Node,
    /// A change was appended to a node.
    Change,
    /// Nodes were absorbed or archived.
    Integrate,
    /// A Git reference moved.
    Ref,
    /// A provenance record was added.
    Provenance,
    /// Two paths were linked as one document.
    Identity,
}

/// Payload of `history.changed`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct HistoryChangedEvent {
    /// What changed.
    pub reason: HistoryChangedReason,
    /// Affected document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<DocumentPath>,
    /// Affected node.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub node_id: Option<HistoryNodeId>,
    /// Nodes absorbed by an integration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub absorbed_node_ids: Option<Vec<HistoryNodeId>>,
    /// Nodes archived by an integration.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archived_node_ids: Option<Vec<HistoryNodeId>>,
    /// Added provenance record.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provenance_id: Option<ProvenanceId>,
    /// Previous path of a linked document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_from: Option<DocumentPath>,
    /// Current path of a linked document.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub identity_to: Option<DocumentPath>,
    /// When the change was observed.
    pub observed_at: Timestamp,
}

always_valid!(HistoryChangedEvent);

/// Error codes of the history domain.
pub mod errors {
    use crate::ids::{ErrorCode, string_constants};

    string_constants! {
        ErrorCode;
        /// The document has no history.
        NOT_FOUND = "history.not_found",
        /// The node does not exist.
        NODE_NOT_FOUND = "history.node_not_found",
        /// The provenance record does not exist.
        PROVENANCE_NOT_FOUND = "history.provenance_not_found",
        /// The history store cannot be used.
        UNAVAILABLE = "history.unavailable",
    }
}

/// Warning codes of the history domain.
pub mod warnings {
    use crate::ids::{ErrorCode, string_constants};

    string_constants! {
        ErrorCode;
        /// Some observations are not recorded yet.
        LAGGED = "history.lagged",
    }
}

/// Topics of the history domain.
pub mod topics {
    use crate::ids::{EventTopic, string_constants};

    string_constants! {
        EventTopic;
        /// The history changed.
        CHANGED = "history.changed",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::Timestamp;
    use crate::ids::ErrorCode;

    fn timestamp(millis: i64) -> Timestamp {
        Timestamp::from_unix_millis(millis).unwrap()
    }

    #[test]
    fn history_event_round_trips_with_optional_fields() {
        let minimal = HistoryChangedEvent {
            reason: HistoryChangedReason::Change,
            path: Some(DocumentPath::new("docs/a.md").unwrap()),
            node_id: Some(HistoryNodeId::new("n-1").unwrap()),
            absorbed_node_ids: None,
            archived_node_ids: None,
            provenance_id: None,
            identity_from: None,
            identity_to: None,
            observed_at: timestamp(1),
        };
        let encoded = serde_json::to_string(&minimal).unwrap();
        assert!(encoded.contains(r#""reason":"change""#));
        assert!(!encoded.contains("absorbed_node_ids"));
        assert_eq!(
            serde_json::from_str::<HistoryChangedEvent>(&encoded).unwrap(),
            minimal
        );

        let full = HistoryChangedEvent {
            reason: HistoryChangedReason::Integrate,
            path: None,
            node_id: None,
            absorbed_node_ids: Some(vec![HistoryNodeId::new("n-2").unwrap()]),
            archived_node_ids: Some(vec![HistoryNodeId::new("n-3").unwrap()]),
            provenance_id: Some(ProvenanceId::new("p-1").unwrap()),
            identity_from: Some(DocumentPath::new("old.md").unwrap()),
            identity_to: Some(DocumentPath::new("new.md").unwrap()),
            observed_at: timestamp(2),
        };
        let encoded = serde_json::to_string(&full).unwrap();
        assert_eq!(
            serde_json::from_str::<HistoryChangedEvent>(&encoded).unwrap(),
            full
        );
    }

    #[test]
    fn history_constants_and_reason_names_follow_contract() {
        for (reason, wire) in [
            (HistoryChangedReason::Node, "node"),
            (HistoryChangedReason::Change, "change"),
            (HistoryChangedReason::Integrate, "integrate"),
            (HistoryChangedReason::Ref, "ref"),
            (HistoryChangedReason::Provenance, "provenance"),
            (HistoryChangedReason::Identity, "identity"),
        ] {
            assert_eq!(
                serde_json::to_string(&reason).unwrap(),
                format!("\"{wire}\"")
            );
        }
        for code in [
            errors::NOT_FOUND,
            errors::NODE_NOT_FOUND,
            errors::PROVENANCE_NOT_FOUND,
            errors::UNAVAILABLE,
            warnings::LAGGED,
        ] {
            assert_eq!(ErrorCode::new(code.as_ref()).unwrap(), code);
        }
        assert_eq!(warnings::LAGGED.as_ref(), "history.lagged");
        assert_eq!(topics::CHANGED.as_ref(), "history.changed");
    }
}
