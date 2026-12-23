//! View state. Clients tasks 5 to 7 add the session, document, tree and search state.

/// Pane that can hold the focus.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum PaneId {
    /// Documents of the workspace.
    FileTree,
    /// The open document.
    Document,
    /// Outline, backlinks and metadata.
    Context,
    /// Status line.
    Status,
}
