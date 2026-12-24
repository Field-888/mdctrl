//! View state. The interface owns focus, modes, selection, and cached views.

pub(crate) mod context;
pub(crate) mod navigation;
pub(crate) mod tree;

use std::collections::BTreeMap;
use std::time::Instant;

use mdctrl_protocol::domain::index::IndexStatus;
use mdctrl_protocol::domain::view::View;
use mdctrl_protocol::domain::workspace::WorkspaceStatus;
use mdctrl_protocol::runtime::JobInfo;
use mdctrl_protocol::{
    DocumentPath, ErrorInfo, JobId, SubscriptionId, ViewGeneration, Viewport, Warning,
};

use context::ContextState;
pub(crate) use navigation::Location;
use navigation::NavigationStack;
use tree::FileTreeState;

use crate::input::{InputMode, TextInput};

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

/// Tab shown in the context pane.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum ContextTab {
    /// Document outline.
    Outline,
    /// Incoming links.
    Backlinks,
    /// Document metadata.
    Metadata,
}

impl ContextTab {
    /// Label shown in the pane title and overlay.
    pub const fn label(self) -> &'static str {
        match self {
            Self::Outline => "Outline",
            Self::Backlinks => "Backlinks",
            Self::Metadata => "Metadata",
        }
    }
}

/// A status message with an expiry time.
#[derive(Clone, Debug)]
pub(crate) struct Toast {
    pub message: String,
    pub expires_at: Instant,
}

/// Partial redraw hints. A frame redraws when at least one flag is set.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) struct DirtyFlags(u8);

impl DirtyFlags {
    pub(crate) const DOCUMENT: Self = Self(1 << 0);
    pub(crate) const TREE: Self = Self(1 << 1);
    pub(crate) const CONTEXT: Self = Self(1 << 2);
    pub(crate) const STATUS: Self = Self(1 << 3);
    pub(crate) const OVERLAY: Self = Self(1 << 4);
    pub(crate) const ALL: Self = Self(0xff);

    #[cfg(test)]
    pub(crate) const fn mark(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub(crate) const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub(crate) const fn any(self) -> bool {
        !self.is_empty()
    }

    #[cfg(test)]
    pub(crate) const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub(crate) fn clear(&mut self) {
        self.0 = 0;
    }

    pub(crate) fn set(&mut self, other: Self) {
        self.0 |= other.0;
    }
}

impl std::ops::BitOr for DirtyFlags {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

/// Cached document view and its pending request generation.
#[derive(Clone, Debug)]
pub(crate) struct DocumentViewState {
    pub path: DocumentPath,
    pub view: Option<View>,
    pub requested_generation: ViewGeneration,
    pub pending: bool,
    pub scroll: u32,
    pub selected_link: Option<usize>,
    pub stale: bool,
    /// Recently accepted views for local scroll cache hits.
    pub cache: Vec<View>,
}

impl DocumentViewState {
    pub(crate) fn new(path: DocumentPath, generation: ViewGeneration) -> Self {
        Self {
            path,
            view: None,
            requested_generation: generation,
            pending: true,
            scroll: 0,
            selected_link: None,
            stale: false,
            cache: Vec::new(),
        }
    }

    /// Stores a view in the bounded viewport cache.
    pub(crate) fn cache_view(&mut self, view: View) {
        let version_changed = self
            .view
            .as_ref()
            .is_some_and(|current| current.version != view.version);
        if version_changed {
            self.cache.clear();
        }
        self.cache
            .retain(|cached| cached.viewport != view.viewport || cached.version != view.version);
        self.cache.push(view);
        if self.cache.len() > 8 {
            self.cache.remove(0);
        }
    }

    /// Looks up a cached view for the requested viewport.
    pub(crate) fn cached_view(&self, viewport: Viewport) -> Option<View> {
        let version = self.view.as_ref().map(|view| &view.version)?;
        self.cache
            .iter()
            .find(|cached| &cached.version == version && cached.viewport == viewport)
            .cloned()
    }

    /// Number of lines in the whole document, or zero before the first view.
    pub(crate) fn total_lines(&self) -> u32 {
        self.view.as_ref().map_or(0, |view| view.total_lines)
    }

    /// Current viewport height, used for clamping scroll.
    pub(crate) fn viewport_height(&self) -> u32 {
        self.view
            .as_ref()
            .map_or(1, |view| view.viewport.height.max(1))
    }

    /// Scrolls by a relative number of lines, clamping to the document.
    pub(crate) fn scroll_by(&mut self, delta: i32) {
        let max = self.total_lines().saturating_sub(self.viewport_height());
        let current = i64::from(self.scroll);
        let next = (current + i64::from(delta)).clamp(0, i64::from(max)) as u32;
        self.scroll = next;
    }

    /// Sets the scroll offset to the start or end of the document.
    pub(crate) fn scroll_to_edge(&mut self, end: bool) {
        if end {
            self.scroll = self.total_lines().saturating_sub(self.viewport_height());
        } else {
            self.scroll = 0;
        }
    }

    /// Clamps the selected link to the number of links in the current view.
    pub(crate) fn link_count(&self) -> usize {
        self.view.as_ref().map_or(0, |view| {
            view.lines
                .iter()
                .flat_map(|line| line.spans.iter())
                .filter(|span| span.link.is_some())
                .count()
        })
    }

    /// Selects the next or previous link, wrapping around.
    pub(crate) fn select_link(&mut self, delta: i32) {
        let count = self.link_count();
        if count == 0 {
            self.selected_link = None;
            return;
        }
        let next = match self.selected_link {
            None if delta >= 0 => 0,
            None => count - 1,
            Some(current) => {
                let count = i64::try_from(count).unwrap_or(i64::MAX);
                (i64::try_from(current).unwrap_or(0) + i64::from(delta)).rem_euclid(count) as usize
            }
        };
        self.selected_link = Some(next);
    }
}

/// All interface state for one session.
pub(crate) struct ViewSession {
    pub mode: InputMode,
    pub focus: PaneId,
    pub context_tab: ContextTab,
    pub search_input: TextInput,
    pub path: Option<DocumentPath>,
    pub document: Option<DocumentViewState>,
    pub dirty: DirtyFlags,
    pub subscriptions: Vec<SubscriptionId>,
    pub workspace_status: Option<WorkspaceStatus>,
    pub index_status: Option<IndexStatus>,
    pub tree: FileTreeState,
    pub context: ContextState,
    pub navigation: NavigationStack,
    pub warnings: Vec<Warning>,
    pub status_message: Option<String>,
    pub toasts: Vec<Toast>,
    pub manual_jobs: BTreeMap<JobId, JobInfo>,
    pub scroll_offset: usize,
    pub tree_scroll: usize,
    pub context_scroll: usize,
    pub search_selection: usize,
    pub generation_counter: u64,
    overlay_stack: Vec<(InputMode, PaneId)>,
}

impl ViewSession {
    pub(crate) fn new(mode: InputMode, focus: PaneId, context_tab: ContextTab) -> Self {
        Self {
            mode,
            focus,
            context_tab,
            search_input: TextInput::default(),
            path: None,
            document: None,
            dirty: DirtyFlags::ALL,
            subscriptions: Vec::new(),
            workspace_status: None,
            index_status: None,
            tree: FileTreeState::default(),
            context: ContextState::default(),
            navigation: NavigationStack::default(),
            warnings: Vec::new(),
            status_message: None,
            toasts: Vec::new(),
            manual_jobs: BTreeMap::new(),
            scroll_offset: 0,
            tree_scroll: 0,
            context_scroll: 0,
            search_selection: 0,
            generation_counter: 0,
            overlay_stack: Vec::new(),
        }
    }

    pub(crate) fn next_generation(&mut self) -> ViewGeneration {
        self.generation_counter = self.generation_counter.saturating_add(1);
        ViewGeneration(self.generation_counter)
    }

    /// Opens an overlay mode, remembering the mode and focus to restore.
    pub(crate) fn push_mode(&mut self, mode: InputMode, focus: Option<PaneId>) {
        if self.mode != mode || focus.is_some_and(|pane| pane != self.focus) {
            self.overlay_stack.push((self.mode, self.focus));
        }
        self.mode = mode;
        if let Some(pane) = focus {
            self.focus = pane;
        }
        self.dirty.set(DirtyFlags::OVERLAY);
    }

    /// Closes one overlay layer, restoring the previous mode and focus.
    pub(crate) fn close_overlay(&mut self) {
        if let Some((mode, focus)) = self.overlay_stack.pop() {
            self.mode = mode;
            self.focus = focus;
        } else {
            match self.mode {
                InputMode::Normal => {
                    if let Some(document) = self.document.as_mut() {
                        document.selected_link = None;
                    }
                }
                _ => self.mode = InputMode::Normal,
            }
        }
        self.dirty.set(DirtyFlags::OVERLAY | DirtyFlags::STATUS);
    }

    /// Returns to normal mode and clears the overlay stack.
    pub(crate) fn reset_mode(&mut self) {
        self.mode = InputMode::Normal;
        self.overlay_stack.clear();
        self.dirty.set(DirtyFlags::ALL);
    }

    pub(crate) fn add_toast(&mut self, message: impl Into<String>, expires_at: Instant) {
        self.toasts.retain(|toast| toast.expires_at > expires_at);
        self.toasts.push(Toast {
            message: message.into(),
            expires_at,
        });
        self.dirty.set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
    }

    pub(crate) fn prune_toasts(&mut self, now: Instant) {
        let before = self.toasts.len();
        self.toasts.retain(|toast| toast.expires_at > now);
        if self.toasts.len() != before {
            self.dirty.set(DirtyFlags::STATUS | DirtyFlags::OVERLAY);
        }
    }

    pub(crate) fn active_manual_job(&self) -> Option<&JobInfo> {
        self.manual_jobs
            .values()
            .find(|job| !job.state.is_terminal() && job.primitive.as_ref().starts_with("index."))
    }

    pub(crate) fn set_status(&mut self, message: impl Into<String>) {
        self.status_message = Some(message.into());
        self.dirty.set(DirtyFlags::STATUS);
    }

    pub(crate) fn set_error(&mut self, error: &ErrorInfo) {
        self.status_message = Some(format!("{}: {}", error.code, error.message));
        self.dirty.set(DirtyFlags::STATUS);
    }

    pub(crate) fn open_document(&mut self, path: DocumentPath, generation: ViewGeneration) {
        if self.path.as_ref() == Some(&path) && self.document.is_some() {
            if let Some(document) = self.document.as_mut() {
                document.stale = true;
                document.pending = true;
                document.requested_generation = generation;
            }
        } else {
            self.path = Some(path.clone());
            self.document = Some(DocumentViewState::new(path, generation));
        }
        self.dirty
            .set(DirtyFlags::DOCUMENT | DirtyFlags::STATUS | DirtyFlags::CONTEXT);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::input::{ConfirmKind, SearchKind};
    use std::time::Duration;

    #[test]
    fn dirty_flags_form_a_small_bitset() {
        let mut dirty = DirtyFlags::default();
        assert!(!dirty.any());
        dirty.set(DirtyFlags::DOCUMENT);
        assert!(dirty.contains(DirtyFlags::DOCUMENT));
        assert!(!dirty.contains(DirtyFlags::STATUS));
        dirty = dirty.mark(DirtyFlags::STATUS);
        assert!(dirty.any());
        dirty.clear();
        assert!(dirty.is_empty());
    }

    #[test]
    fn overlays_restore_the_previous_mode_and_focus_one_layer_at_a_time() {
        let mut state = ViewSession::new(InputMode::Normal, PaneId::Document, ContextTab::Outline);
        state.push_mode(InputMode::IndexPanel, None);
        assert_eq!(state.mode, InputMode::IndexPanel);
        state.push_mode(InputMode::Confirm(ConfirmKind::RebuildIndex), None);
        assert_eq!(state.mode, InputMode::Confirm(ConfirmKind::RebuildIndex));
        state.close_overlay();
        assert_eq!(state.mode, InputMode::IndexPanel);
        state.close_overlay();
        assert_eq!(state.mode, InputMode::Normal);
        assert_eq!(state.focus, PaneId::Document);
    }

    #[test]
    fn search_restores_the_focus_that_was_active_before_it() {
        let mut state = ViewSession::new(InputMode::Normal, PaneId::FileTree, ContextTab::Outline);
        state.push_mode(InputMode::Search(SearchKind::FullText), None);
        assert_eq!(state.mode, InputMode::Search(SearchKind::FullText));
        state.search_input.insert_char('q');
        state.close_overlay();
        assert_eq!(state.mode, InputMode::Normal);
        assert_eq!(state.focus, PaneId::FileTree);
        assert_eq!(state.search_input.text(), "q");
    }

    #[test]
    fn document_scroll_clamps_to_the_last_viewport() {
        let mut document = DocumentViewState::new("a.md".parse().unwrap(), ViewGeneration(1));
        document.scroll_by(5);
        assert_eq!(document.scroll, 0);
        document.scroll_to_edge(true);
        assert_eq!(document.scroll, 0);
    }

    #[test]
    fn toasts_expire_without_affecting_the_document() {
        let mut state = ViewSession::new(InputMode::Normal, PaneId::Document, ContextTab::Outline);
        let now = Instant::now();
        state.add_toast("saved", now + Duration::from_secs(3));
        assert_eq!(state.toasts.len(), 1);
        state.prune_toasts(now + Duration::from_secs(1));
        assert_eq!(state.toasts.len(), 1);
        state.prune_toasts(now + Duration::from_secs(4));
        assert!(state.toasts.is_empty());
    }
}
