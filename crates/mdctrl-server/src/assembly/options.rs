//! Public startup and initialization options.

use std::path::PathBuf;

use mdctrl_protocol::domain::workspace::WorkspaceState;
use mdctrl_protocol::{WorkspaceId, WorkspaceSchemaVersion};

/// Options of [`init_workspace`](super::init_workspace).
#[derive(Clone, Debug)]
pub struct InitOptions {
    /// Explicit workspace directory. Takes precedence over `cwd`.
    pub root_hint: Option<PathBuf>,
    /// Directory to initialize when no hint is given.
    pub cwd: PathBuf,
}

/// Options of [`start_embedded`](super::start_embedded).
#[derive(Clone, Debug)]
pub struct ServerOptions {
    /// Explicit start point of the root search. Takes precedence over `cwd`.
    pub root_hint: Option<PathBuf>,
    /// Start point of the upward root search.
    pub cwd: PathBuf,
    /// What the server offers.
    pub mode: StartupMode,
}

/// What an embedded server offers.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum StartupMode {
    /// Reading and search. Completes local state and runs background work.
    #[default]
    Full,
    /// Reports existing state only and changes nothing.
    Inspect,
}

/// What an initialization did. Contains no absolute paths.
#[derive(Clone, Debug)]
pub struct InitReport {
    /// State after the initialization.
    pub state: WorkspaceState,
    /// Workspace identifier.
    pub workspace_id: WorkspaceId,
    /// Version of the persistent state.
    pub schema_version: WorkspaceSchemaVersion,
    /// Items that were created.
    pub created: Vec<InitItem>,
    /// Items that existed already.
    pub skipped: Vec<InitItem>,
}

/// Part of a workspace that an initialization creates.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum InitItem {
    /// `.mdctrl/`
    LocalStateDir,
    /// Local configuration.
    LocalConfig,
    /// Workspace metadata.
    MetaFile,
    /// `mdctrl.toml`
    SharedConfig,
    /// Entry in `.gitignore`.
    GitIgnore,
}
