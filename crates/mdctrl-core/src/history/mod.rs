//! Append-only document history.

mod error;
mod model;
mod node;
mod observe;

pub use error::HistoryError;
pub use model::{History, HistoryHead, HistoryTree};
pub use node::{HistoryChange, HistoryNode, HistoryNodeKind, HistoryNodeRole, HistoryNodeStatus};
pub use observe::{HistoryIdSource, ObservationContext, ObservationOutcome, SeriesPolicy};
