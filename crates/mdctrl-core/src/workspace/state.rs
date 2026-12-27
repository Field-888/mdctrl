//! Workspace root markers and state.

/// Files that mark a workspace root.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RootMarkers {
    /// `mdctrl.toml` exists.
    pub has_shared_config: bool,
    /// `.mdctrl/` exists.
    pub has_local_state: bool,
}

/// State of a workspace root.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum WorkspaceState {
    /// Both markers exist and the local state is current.
    Ready,
    /// Only the shared configuration exists.
    SharedOnly,
    /// Only the local state exists.
    LocalOnly,
    /// The local state is older and needs migration.
    Migrating,
    /// The local state is newer or damaged.
    Error,
}
