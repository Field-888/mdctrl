//! Persistent document history (SV-07, SV-08).

use mdctrl_core::{DocumentObservation, DocumentState, HistoryNodeKind};
use mdctrl_protocol::domain::common::HistoryState;

/// What history made of an observation.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct HistoryAck {
    pub state: HistoryState,
    /// Recorded change. `None` when nothing is new, or when the observation is not recorded yet.
    pub change: Option<HistoryNodeKind>,
}

/// Receives every observation before it is published.
pub(crate) trait Recorder {
    /// Records an observation. `None` when the answer follows later under the same number.
    fn observe(&mut self, id: u64, observation: &DocumentObservation) -> Option<HistoryAck>;
}

/// Stand-in until SV-07. Answers like a history that is empty at the start and never fails.
pub(crate) struct NoHistory;

impl Recorder for NoHistory {
    fn observe(&mut self, _: u64, observation: &DocumentObservation) -> Option<HistoryAck> {
        Some(HistoryAck {
            state: HistoryState::Synced,
            // Read only for the first observation of a document.
            change: match observation.state {
                DocumentState::Present => Some(HistoryNodeKind::Created),
                DocumentState::Unreadable => Some(HistoryNodeKind::Unreadable),
                DocumentState::Deleted => Some(HistoryNodeKind::Deleted),
                DocumentState::Unknown => None,
            },
        })
    }
}
