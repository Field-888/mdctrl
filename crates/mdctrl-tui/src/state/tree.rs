//! File tree state derived from the flat document list.

use std::collections::BTreeSet;

use mdctrl_protocol::domain::document::{DocumentState, DocumentSummary};
use mdctrl_protocol::{DocumentPath, ErrorInfo, Timestamp};

/// Directory path relative to the workspace, without a trailing slash.
#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct DirKey(pub String);

impl DirKey {
    pub(crate) fn as_str(&self) -> &str {
        &self.0
    }
}

/// Identity of one tree node.
#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(crate) enum TreeKey {
    /// Directory node.
    Dir(DirKey),
    /// Document node.
    Document(DocumentPath),
}

/// Node in the local file tree.
#[derive(Clone, Debug)]
pub(crate) struct TreeNode {
    /// Segment shown in the tree.
    pub name: String,
    /// Stable key used for selection and expansion.
    pub key: TreeKey,
    /// Summary for documents, `None` for directories.
    pub document: Option<DocumentSummary>,
    /// Child nodes.
    pub children: Vec<TreeNode>,
}

impl TreeNode {
    pub(crate) fn is_dir(&self) -> bool {
        matches!(self.key, TreeKey::Dir(_))
    }
}

/// One row visible in the current expanded tree.
#[derive(Clone, Copy, Debug)]
pub(crate) struct TreeRow<'a> {
    /// Node shown on this row.
    pub node: &'a TreeNode,
    /// Indentation depth.
    pub depth: u16,
    /// Whether the node is currently expanded.
    pub expanded: bool,
}

/// Local tree and its interaction state.
#[derive(Clone, Debug, Default)]
pub(crate) struct FileTreeState {
    /// Visible roots.
    pub roots: Vec<TreeNode>,
    /// Currently selected node.
    pub selected: Option<TreeKey>,
    /// Expanded directories.
    pub expanded: BTreeSet<DirKey>,
    /// Whether the server scan covered every region.
    pub scan_complete: bool,
    /// Version of the list currently shown.
    pub scan_updated_at: Option<Timestamp>,
    /// Largest event timestamp received.
    pub latest_event: Option<Timestamp>,
    /// Whether more than the supported number of documents exist.
    pub truncated: bool,
    /// A summary newer than the displayed list for the open document.
    pub current_summary: Option<DocumentSummary>,
    /// Load again even without a newer event.
    pub refresh_pending: bool,
    /// Last load error.
    pub error: Option<ErrorInfo>,
}

impl FileTreeState {
    /// Replaces the tree with summaries and keeps selection/expansion when possible.
    pub(crate) fn replace_documents(&mut self, documents: &[DocumentSummary]) {
        self.roots = build_tree(documents);
        self.restore_selection();
    }

    fn restore_selection(&mut self) {
        let rows = self.visible_rows();
        if let Some(selected) = &self.selected
            && rows.iter().any(|row| &row.node.key == selected)
        {
            return;
        }
        if let Some(TreeKey::Document(path)) = &self.selected {
            let parent = parent_dir_key(path.as_str());
            if let Some(parent) = parent
                && rows
                    .iter()
                    .any(|row| row.node.key == TreeKey::Dir(DirKey(parent.clone())))
            {
                self.selected = Some(TreeKey::Dir(DirKey(parent)));
                return;
            }
        }
        self.selected = rows.first().map(|row| row.node.key.clone());
    }

    /// Returns currently visible rows in display order.
    pub(crate) fn visible_rows(&self) -> Vec<TreeRow<'_>> {
        let mut rows = Vec::new();
        visit_rows(&self.roots, 0, &self.expanded, &mut rows);
        rows
    }

    /// Returns the visible row index of the selection.
    pub(crate) fn selected_visible_index(&self) -> Option<usize> {
        let selected = self.selected.as_ref()?;
        self.visible_rows()
            .iter()
            .position(|row| &row.node.key == selected)
    }

    /// Selects the document node when present.
    pub(crate) fn select_document(&mut self, path: &DocumentPath) {
        let key = TreeKey::Document(path.clone());
        if self.visible_rows().iter().any(|row| row.node.key == key) {
            self.selected = Some(key);
        }
    }

    /// Moves the selection by a relative delta, clamped to the visible rows.
    pub(crate) fn select_delta(&mut self, delta: i32) {
        let rows = self.visible_rows();
        if rows.is_empty() {
            self.selected = None;
            return;
        }
        let current = self.selected_visible_index().unwrap_or(0);
        let max = rows.len().saturating_sub(1);
        let next = (current as i64 + i64::from(delta)).clamp(0, max as i64) as usize;
        self.selected = Some(rows[next].node.key.clone());
    }

    /// Selects the first or last visible row.
    pub(crate) fn select_edge(&mut self, end: bool) {
        let rows = self.visible_rows();
        self.selected =
            if end { rows.last() } else { rows.first() }.map(|row| row.node.key.clone());
    }

    /// Expands the selected directory. Returns whether the tree changed.
    pub(crate) fn expand_selected(&mut self) -> bool {
        let Some(key) = self.selected.clone() else {
            return false;
        };
        let TreeKey::Dir(dir) = key else {
            return false;
        };
        self.expanded.insert(dir)
    }

    /// Collapses the selected directory or moves to its parent directory.
    pub(crate) fn collapse_selected(&mut self) -> bool {
        let Some(key) = self.selected.clone() else {
            return false;
        };
        match key {
            TreeKey::Dir(dir) => {
                if self.expanded.remove(&dir) {
                    return true;
                }
                if let Some(parent) = parent_dir_key(dir.as_str()) {
                    let parent_key = TreeKey::Dir(DirKey(parent));
                    if self
                        .visible_rows()
                        .iter()
                        .any(|row| row.node.key == parent_key)
                    {
                        self.selected = Some(parent_key);
                    }
                }
                true
            }
            TreeKey::Document(path) => {
                if let Some(parent) = parent_dir_key(path.as_str()) {
                    let parent_key = TreeKey::Dir(DirKey(parent));
                    if self
                        .visible_rows()
                        .iter()
                        .any(|row| row.node.key == parent_key)
                    {
                        self.selected = Some(parent_key);
                        return true;
                    }
                }
                false
            }
        }
    }

    /// Toggles the selected directory. Returns whether the tree changed.
    pub(crate) fn toggle_selected(&mut self) -> bool {
        let Some(TreeKey::Dir(dir)) = self.selected.clone() else {
            return false;
        };
        if self.expanded.contains(&dir) {
            self.expanded.remove(&dir);
        } else {
            self.expanded.insert(dir);
        }
        true
    }

    /// Updates a document summary's state and version after a document event.
    pub(crate) fn update_document_state(
        &mut self,
        path: &DocumentPath,
        state: DocumentState,
        version: Option<&mdctrl_protocol::DocumentVersion>,
    ) -> bool {
        let changed = update_node_state(&mut self.roots, path, state, version);
        if let Some(current) = &mut self.current_summary
            && &current.path == path
        {
            current.state = state;
            if version.is_some() {
                current.version = version.cloned();
            }
        }
        changed
    }

    /// Returns the document path when the selected node is a document.
    pub(crate) fn selected_document(&self) -> Option<DocumentPath> {
        match &self.selected {
            Some(TreeKey::Document(path)) => Some(path.clone()),
            _ => None,
        }
    }

    /// Clears the current-document summary when switching paths.
    pub(crate) fn clear_current_summary(&mut self) {
        self.current_summary = None;
    }

    /// Replaces the newer summary of the open path after metadata arrives.
    pub(crate) fn reconcile_summary(&mut self, summary: DocumentSummary) -> bool {
        if self
            .current_summary
            .as_ref()
            .is_none_or(|current| current.path != summary.path)
        {
            self.current_summary = Some(summary.clone());
        } else if let Some(current) = &mut self.current_summary
            && should_replace_summary(current, &summary)
        {
            *current = summary.clone();
        }
        self.update_node_summary_only(summary)
    }

    fn update_node_summary_only(&mut self, summary: DocumentSummary) -> bool {
        update_node_summary(&mut self.roots, &summary)
    }
}

fn build_tree(documents: &[DocumentSummary]) -> Vec<TreeNode> {
    let mut roots = Vec::new();
    for summary in documents {
        let segments: Vec<&str> = summary.path.as_str().split('/').collect();
        insert_node(&mut roots, &segments, "", summary);
    }
    roots
}

fn insert_node(
    children: &mut Vec<TreeNode>,
    segments: &[&str],
    directory_prefix: &str,
    summary: &DocumentSummary,
) {
    let Some((first, rest)) = segments.split_first() else {
        return;
    };
    if rest.is_empty() {
        let key = TreeKey::Document(summary.path.clone());
        if let Some(existing) = children.iter_mut().find(|node| node.key == key) {
            existing.document = Some(summary.clone());
            existing.name = (*first).to_owned();
        } else {
            children.push(TreeNode {
                name: (*first).to_owned(),
                key,
                document: Some(summary.clone()),
                children: Vec::new(),
            });
        }
        return;
    }
    let dir_path = if directory_prefix.is_empty() {
        (*first).to_owned()
    } else {
        format!("{directory_prefix}/{first}")
    };
    let key = TreeKey::Dir(DirKey(dir_path.clone()));
    let index = match children.iter().position(|node| node.key == key) {
        Some(index) => index,
        None => {
            children.push(TreeNode {
                name: (*first).to_owned(),
                key,
                document: None,
                children: Vec::new(),
            });
            children.len() - 1
        }
    };
    insert_node(&mut children[index].children, rest, &dir_path, summary);
}

fn visit_rows<'a>(
    nodes: &'a [TreeNode],
    depth: u16,
    expanded: &BTreeSet<DirKey>,
    rows: &mut Vec<TreeRow<'a>>,
) {
    for node in nodes {
        let is_expanded = match &node.key {
            TreeKey::Dir(dir) => expanded.contains(dir),
            TreeKey::Document(_) => false,
        };
        rows.push(TreeRow {
            node,
            depth,
            expanded: is_expanded,
        });
        if is_expanded {
            visit_rows(&node.children, depth.saturating_add(1), expanded, rows);
        }
    }
}

pub(crate) fn parent_dir_key(path: &str) -> Option<String> {
    path.rsplit_once('/').map(|(parent, _)| parent.to_owned())
}

fn summary_revision(summary: &DocumentSummary) -> Option<u64> {
    summary.version.as_ref().map(|version| version.revision.0)
}

fn should_replace_summary(existing: &DocumentSummary, incoming: &DocumentSummary) -> bool {
    match (summary_revision(existing), summary_revision(incoming)) {
        (_, None) => false,
        (None, Some(_)) => true,
        (Some(old), Some(new)) => new >= old,
    }
}

fn update_node_state(
    nodes: &mut [TreeNode],
    path: &DocumentPath,
    state: DocumentState,
    version: Option<&mdctrl_protocol::DocumentVersion>,
) -> bool {
    let mut changed = false;
    for node in nodes {
        if let Some(existing) = &mut node.document
            && &existing.path == path
        {
            if existing.state != state {
                existing.state = state;
                changed = true;
            }
            if let Some(version) = version {
                existing.version = Some(version.clone());
                changed = true;
            }
        }
        changed |= update_node_state(&mut node.children, path, state, version);
    }
    changed
}

fn update_node_summary(nodes: &mut [TreeNode], incoming: &DocumentSummary) -> bool {
    let mut changed = false;
    for node in nodes {
        if let Some(existing) = &mut node.document
            && existing.path == incoming.path
            && should_replace_summary(existing, incoming)
        {
            *existing = incoming.clone();
            changed = true;
        }
        changed |= update_node_summary(&mut node.children, incoming);
    }
    changed
}

/// Returns the display name for a node's document status suffix.
pub(crate) fn state_suffix(state: DocumentState) -> &'static str {
    match state {
        DocumentState::Present => "",
        DocumentState::Unreadable => " (unreadable)",
        DocumentState::Deleted => " (deleted)",
        DocumentState::Unknown => " (unknown)",
    }
}

#[cfg(test)]
mod tests {
    use mdctrl_protocol::domain::document::{
        DocumentLifecycle, DocumentLifecycleState, DocumentSummary,
    };
    use mdctrl_protocol::{DocumentFingerprint, DocumentRevision, DocumentVersion};

    use super::*;

    fn summary(path: &str, title: Option<&str>, revision: u64) -> DocumentSummary {
        DocumentSummary {
            path: path.parse().unwrap(),
            title: title.map(str::to_owned),
            state: DocumentState::Present,
            version: Some(DocumentVersion {
                fingerprint: DocumentFingerprint::new("fp").unwrap(),
                revision: DocumentRevision(revision),
            }),
            size: None,
            modified_at: None,
            lifecycle: DocumentLifecycle {
                state: DocumentLifecycleState::Unknown,
                reviewed_at: None,
                owner: None,
            },
            tags: Vec::new(),
        }
    }

    #[test]
    fn builds_directories_from_document_paths() {
        let mut tree = FileTreeState::default();
        tree.replace_documents(&[
            summary("docs/a.md", None, 1),
            summary("docs/nested/b.md", None, 1),
            summary("root.md", None, 1),
        ]);
        let rows = tree.visible_rows();
        let keys: Vec<String> = rows
            .iter()
            .map(|row| match &row.node.key {
                TreeKey::Dir(dir) => format!("d:{}", dir.as_str()),
                TreeKey::Document(path) => format!("f:{}", path.as_str()),
            })
            .collect();
        assert_eq!(keys, ["d:docs", "f:root.md"]);
        assert!(tree.expand_selected());
        let keys: Vec<String> = tree
            .visible_rows()
            .iter()
            .map(|row| match &row.node.key {
                TreeKey::Dir(dir) => format!("d:{}", dir.as_str()),
                TreeKey::Document(path) => format!("f:{}", path.as_str()),
            })
            .collect();
        assert_eq!(
            keys,
            ["d:docs", "f:docs/a.md", "d:docs/nested", "f:root.md"]
        );
        assert_eq!(tree.selected_document(), None);
        tree.select_delta(2);
        assert!(tree.expand_selected());
        let rows = tree.visible_rows();
        assert!(
            rows.iter().any(|row| {
                row.node.key == TreeKey::Document("docs/nested/b.md".parse().unwrap())
            })
        );
    }

    #[test]
    fn collapse_moves_a_document_selection_to_its_parent_or_closes_directory() {
        let mut tree = FileTreeState::default();
        tree.replace_documents(&[summary("docs/a.md", None, 1)]);
        assert!(tree.expand_selected());
        tree.select_delta(1);
        assert_eq!(tree.selected_document(), Some("docs/a.md".parse().unwrap()));
        assert!(tree.collapse_selected());
        assert_eq!(tree.selected, Some(TreeKey::Dir(DirKey("docs".to_owned()))));
        assert!(tree.collapse_selected());
        assert!(tree.expanded.is_empty());
        assert!(tree.collapse_selected());
    }

    #[test]
    fn replacing_documents_restores_selection_and_falls_back_to_parent() {
        let mut tree = FileTreeState::default();
        tree.replace_documents(&[summary("docs/a.md", None, 1), summary("docs/b.md", None, 1)]);
        let _ = tree.expand_selected();
        tree.select_delta(1);
        tree.replace_documents(&[
            summary("docs/a.md", None, 1),
            summary("docs/b.md", None, 1),
            summary("docs/c.md", None, 1),
        ]);
        assert_eq!(tree.selected_document(), Some("docs/a.md".parse().unwrap()));
        tree.select_delta(2);
        assert_eq!(tree.selected_document(), Some("docs/c.md".parse().unwrap()));
        tree.replace_documents(&[summary("docs/a.md", None, 1)]);
        assert_eq!(tree.selected, Some(TreeKey::Dir(DirKey("docs".to_owned()))));
    }

    #[test]
    fn metadata_summaries_only_replace_older_revisions() {
        let mut tree = FileTreeState::default();
        tree.replace_documents(&[summary("docs/a.md", Some("old"), 3)]);
        let _ = tree.expand_selected();
        assert!(!tree.reconcile_summary(summary("docs/a.md", Some("older"), 2)));
        assert!(tree.reconcile_summary(summary("docs/a.md", Some("new"), 4)));
        tree.select_delta(1);
        let rows = tree.visible_rows();
        let document = rows[1].node.document.as_ref().unwrap();
        assert_eq!(document.title.as_deref(), Some("new"));
        assert_eq!(
            tree.current_summary.as_ref().unwrap().title.as_deref(),
            Some("new")
        );
    }

    #[test]
    fn status_suffixes_are_stable() {
        assert_eq!(state_suffix(DocumentState::Present), "");
        assert_eq!(state_suffix(DocumentState::Unreadable), " (unreadable)");
        assert_eq!(state_suffix(DocumentState::Deleted), " (deleted)");
        assert_eq!(state_suffix(DocumentState::Unknown), " (unknown)");
    }
}
