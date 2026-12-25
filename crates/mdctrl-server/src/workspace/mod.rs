//! Workspace discovery, locking, initialization, configuration, scanning and watching.

mod anchor;
#[cfg(test)]
mod boundary_tests;
mod catalog;
mod changes;
mod config;
mod fs;
mod git_rules;
mod init;
mod leftovers;
mod link_target;
mod lock;
mod meta;
mod open;
mod path;
mod read;
mod refresh;
#[cfg(all(test, unix))]
mod replacement_tests;
mod resources;
mod root;
mod rules;
mod scan;
#[cfg(test)]
mod scan_tests;
mod server_file;
mod service;
mod state;
#[cfg(test)]
pub(crate) mod testing;
#[cfg(test)]
mod tests;
mod watch;

use crate::dispatch::CommandBody;

pub(crate) use anchor::Anchor;
pub(crate) use catalog::{Catalog, Listing, PublishedDocument, ScanProgress, WorkspaceSnapshot};
pub(crate) use changes::{ChangeError, Changes};
pub(crate) use config::ConfigStore;
pub(crate) use fs::{Appending, Fs, FsKind, probe, read_direct};
pub(crate) use link_target::{
    LinkSource, TargetEvidence, TargetPath, classify_link, materialize_link, resolve_link,
    resolve_target, shown_target,
};
pub(crate) use lock::WorkspaceLock;
pub(crate) use meta::{random_hex, state_invalid};
pub(crate) use open::{Host, OpenedWorkspace, initialize, open};
pub(crate) use path::WorkspaceHandle;
pub(crate) use read::{SourceBytes, UnreadableReason};
pub(crate) use resources::Resources;
pub(crate) use server_file::{ServerFile, ServerState};
pub(crate) use service::{SharedState, handle, service, start};
#[cfg(test)]
pub(crate) use state::WorkspaceState;
pub(crate) use state::{Demand, WorkspaceNews};
#[cfg(test)]
pub(crate) use watch::{WatchHost, WatchSignal, testing as watch_testing};

/// Compares the whole workspace with the published state again.
pub(crate) struct Reconcile;

impl CommandBody for Reconcile {
    const NAME: &'static str = "workspace.reconcile";
}
