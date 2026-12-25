//! Full-text index in `index.db`, which can be built again at any time.
//!
//! One thread owns the connection that writes. Queries read published versions through
//! [`IndexHandle`]. They go on while another database is built, and wait only for the moment in which
//! the files are exchanged.

mod backlog;
mod batch;
mod extract;
mod find;
#[cfg(test)]
mod find_tests;
mod frontmatter;
mod gate;
mod job;
mod links;
#[cfg(test)]
mod links_tests;
mod open;
mod query;
mod rebuild;
mod rows;
mod schema;
mod search;
#[cfg(test)]
mod search_tests;
mod service;
mod snippet;
mod switch;
mod target;
mod task;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
mod text;
mod update;
mod writer;

use std::sync::Arc;

use mdctrl_core::ErrorReport;
use mdctrl_core::workspace::IndexWeights;
use mdctrl_protocol::domain::index::{IndexState, IndexStatus};
use mdctrl_protocol::{DocumentPath, IndexVersion};
use rusqlite::Transaction;

use self::gate::Gate;
use self::task::StatusBoard;
use crate::dispatch::{QueryContext, ServerError};

#[cfg(test)]
pub(crate) use open::IndexStep;
pub(crate) use open::{IndexAccess, IndexHook, IndexPlace, SwitchWaits};
pub(crate) use search::search_service;
pub(crate) use service::{service, start};

/// Way to the published index for every thread.
#[derive(Clone)]
pub(crate) struct IndexHandle {
    gate: Arc<Gate>,
    board: Arc<StatusBoard>,
}

/// One version of the index during one read transaction.
pub(crate) struct IndexSnapshot<'a> {
    pub transaction: Transaction<'a>,
    pub version: IndexVersion,
    pub weights: IndexWeights,
    /// Paths and titles of exactly this version.
    pub paths: Arc<PathTable>,
}

/// Every indexed path. Published together with its version.
#[derive(Debug)]
pub(crate) struct PathTable {
    pub version: IndexVersion,
    /// Sorted by the bytes of the paths.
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
    pub(crate) fn read<T>(
        &self,
        context: &QueryContext,
        read: impl FnOnce(&IndexSnapshot<'_>) -> Result<T, ErrorReport>,
    ) -> Result<T, ErrorReport> {
        let result = self.gate.read(context, read)?;
        result.ok_or_else(|| {
            let state = match self.board.status().state {
                IndexState::Error => IndexState::Error,
                // The status follows soon after the database was closed.
                _ => IndexState::Missing,
            };
            ErrorReport::new(ServerError::IndexUnavailable { state })
        })
    }

    /// Same without waiting for anybody. `None` when there is no database, while it is exchanged, and
    /// while another version is published.
    pub(crate) fn try_read<T>(
        &self,
        context: &QueryContext,
        read: impl FnOnce(&IndexSnapshot<'_>) -> Result<T, ErrorReport>,
    ) -> Option<Result<T, ErrorReport>> {
        self.gate.try_read(context, read)
    }

    /// Current state. Does not touch the database.
    pub(crate) fn status(&self) -> IndexStatus {
        self.board.status()
    }
}
