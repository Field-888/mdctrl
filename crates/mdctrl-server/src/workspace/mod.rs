//! Workspace discovery, locking, initialization, configuration and scanning (SV-02, SV-04, SV-14).

mod config;
mod fs;
mod init;
mod lock;
mod meta;
mod open;
mod root;
mod server_file;
#[cfg(test)]
mod tests;

use crate::dispatch::CommandBody;

pub(crate) use config::ConfigStore;
pub(crate) use lock::WorkspaceLock;
pub(crate) use open::{Host, OpenedWorkspace, initialize, open};
pub(crate) use server_file::{ServerFile, ServerState};

/// Compares the whole workspace with the published state again.
pub(crate) struct Reconcile;

impl CommandBody for Reconcile {
    const NAME: &'static str = "workspace.reconcile";
}
