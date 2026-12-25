//! Full-text index in `index.db`, which can be built again at any time.
//!
//! One thread owns the connection that writes. Queries read published versions through
//! [`IndexHandle`]. Incremental updates, manual tasks and the exchange of a database in use follow
//! with SV-15 and SV-16.

mod extract;
mod frontmatter;
mod gate;
mod open;
mod rebuild;
mod rows;
mod schema;
mod service;
mod task;
#[cfg(test)]
mod testing;
#[cfg(test)]
mod tests;
mod text;
mod writer;

use std::sync::Arc;

use mdctrl_core::ErrorReport;
use mdctrl_core::workspace::IndexWeights;
use mdctrl_protocol::domain::index::IndexStatus;
use mdctrl_protocol::{DocumentPath, IndexVersion};
use rusqlite::Transaction;

use self::gate::Gate;
use self::task::StatusBoard;
use crate::dispatch::{QueryContext, ServerError};

#[cfg(test)]
pub(crate) use open::IndexStep;
pub(crate) use open::{IndexAccess, IndexHook, IndexPlace};
pub(crate) use service::{service, start};

/// Way to the published index for every thread.
#[derive(Clone)]
pub(crate) struct IndexHandle {
    gate: Arc<Gate>,
    board: Arc<StatusBoard>,
}

/// One version of the index during one read transaction.
#[cfg_attr(not(test), expect(dead_code, reason = "used by searches, SV-11"))]
pub(crate) struct IndexSnapshot<'a> {
    pub transaction: Transaction<'a>,
    pub version: IndexVersion,
    #[cfg_attr(test, expect(dead_code, reason = "used by searches, SV-11"))]
    pub weights: IndexWeights,
    /// Paths and titles of exactly this version.
    pub paths: Arc<PathTable>,
}

/// Every indexed path. Published together with its version.
#[derive(Debug)]
pub(crate) struct PathTable {
    pub version: IndexVersion,
    /// Sorted by the bytes of the paths.
    #[cfg_attr(not(test), expect(dead_code, reason = "used by SV-12"))]
    pub entries: Vec<PathEntry>,
}

#[derive(Debug, Eq, PartialEq)]
pub(crate) struct PathEntry {
    pub path: DocumentPath,
    pub title: Option<String>,
}

impl IndexHandle {
    /// Runs `read` inside one read transaction. Fails with `index.unavailable` when there is no
    /// database.
    ///
    /// Statements are interrupted when nobody waits for the result any more, and then the failure
    /// is a timeout or a cancellation, whatever `read` returned.
    #[cfg_attr(not(test), expect(dead_code, reason = "used by searches, SV-11"))]
    pub(crate) fn read<T>(
        &self,
        context: &QueryContext,
        read: impl FnOnce(&IndexSnapshot<'_>) -> Result<T, ErrorReport>,
    ) -> Result<T, ErrorReport> {
        let result = self.gate.read(context, read)?;
        result.ok_or_else(|| {
            ErrorReport::new(ServerError::IndexUnavailable {
                state: self.board.status().state,
            })
        })
    }

    /// Current state. Does not touch the database.
    pub(crate) fn status(&self) -> IndexStatus {
        self.board.status()
    }
}
