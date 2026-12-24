//! Outline, backlinks and metadata state for the context pane.

use std::collections::BTreeMap;

use mdctrl_protocol::domain::document::{
    Backlink, DocumentBacklinks, DocumentMetadata, DocumentOutline, DocumentSummary, OutlineNode,
};
use mdctrl_protocol::{DocumentPath, DocumentVersion, ErrorInfo, IndexVersion, PageInfo, Value};

/// Outline of the open document.
#[derive(Clone, Debug, Default)]
pub(crate) struct OutlineState {
    /// Path of the loaded outline.
    pub path: Option<DocumentPath>,
    /// Version the outline belongs to.
    pub version: Option<DocumentVersion>,
    /// Headings in document order.
    pub nodes: Vec<OutlineNode>,
    /// Selected node index.
    pub selected: usize,
    /// Whether a request is in flight.
    pub loading: bool,
    /// Last request error.
    pub error: Option<ErrorInfo>,
    /// Whether the outline is known to be stale.
    pub stale: bool,
}

impl OutlineState {
    /// Marks a new request for `path`, clearing stale entries when switching paths.
    pub(crate) fn begin(&mut self, path: &DocumentPath) {
        if self.path.as_ref() != Some(path) {
            self.path = Some(path.clone());
            self.version = None;
            self.nodes.clear();
            self.selected = 0;
            self.error = None;
        }
        self.loading = true;
        self.stale = false;
    }

    /// Applies an outline response for `path`.
    pub(crate) fn apply(&mut self, path: &DocumentPath, outline: DocumentOutline) {
        if self.path.as_ref() != Some(path) {
            return;
        }
        self.version = Some(outline.version);
        self.nodes = outline.nodes;
        self.loading = false;
        self.error = None;
        self.stale = false;
        self.selected = self.selected.min(self.nodes.len().saturating_sub(1));
    }

    /// Records an outline error for `path`.
    pub(crate) fn fail(&mut self, path: &DocumentPath, error: ErrorInfo) {
        if self.path.as_ref() != Some(path) {
            return;
        }
        self.loading = false;
        self.error = Some(error);
    }

    /// Moves the outline selection.
    pub(crate) fn select_delta(&mut self, delta: i32) {
        if self.nodes.is_empty() {
            self.selected = 0;
            return;
        }
        let max = self.nodes.len().saturating_sub(1) as i64;
        self.selected = (self.selected as i64 + i64::from(delta)).clamp(0, max) as usize;
    }

    /// Returns the selected outline node.
    pub(crate) fn selected_node(&self) -> Option<&OutlineNode> {
        self.nodes.get(self.selected)
    }

    /// Finds a heading by anchor.
    pub(crate) fn find_anchor(&self, anchor: &mdctrl_protocol::AnchorId) -> Option<&OutlineNode> {
        self.nodes.iter().find(|node| &node.anchor == anchor)
    }

    /// Clears the outline when switching to a path without a response yet.
    pub(crate) fn clear(&mut self) {
        self.path = None;
        self.version = None;
        self.nodes.clear();
        self.selected = 0;
        self.loading = false;
        self.error = None;
        self.stale = false;
    }
}

/// Incoming links of the open document.
#[derive(Clone, Debug, Default)]
pub(crate) struct BacklinksState {
    /// Path the backlinks belong to.
    pub path: Option<DocumentPath>,
    /// Backlinks in server order.
    pub backlinks: Vec<Backlink>,
    /// Page position.
    pub page: Option<PageInfo>,
    /// Index version that answered the query.
    pub index_version: Option<IndexVersion>,
    /// Selected backlink index.
    pub selected: usize,
    /// Whether a request is in flight.
    pub loading: bool,
    /// Last request error.
    pub error: Option<ErrorInfo>,
    /// Whether the result is known to lag behind the index.
    pub stale: bool,
}

impl BacklinksState {
    /// Marks a new request for `path`.
    pub(crate) fn begin(&mut self, path: &DocumentPath) {
        if self.path.as_ref() != Some(path) {
            self.path = Some(path.clone());
            self.backlinks.clear();
            self.page = None;
            self.index_version = None;
            self.selected = 0;
            self.error = None;
        }
        self.loading = true;
        self.stale = false;
    }

    /// Applies a backlinks response for `path`.
    pub(crate) fn apply(&mut self, path: &DocumentPath, reply: DocumentBacklinks) {
        if self.path.as_ref() != Some(path) {
            return;
        }
        self.backlinks = reply.backlinks;
        self.page = Some(reply.page);
        self.index_version = Some(reply.index_version);
        self.selected = self.selected.min(self.backlinks.len().saturating_sub(1));
        self.loading = false;
        self.error = None;
        self.stale = false;
    }

    /// Records a backlinks error for `path`.
    pub(crate) fn fail(&mut self, path: &DocumentPath, error: ErrorInfo) {
        if self.path.as_ref() != Some(path) {
            return;
        }
        self.loading = false;
        self.error = Some(error);
    }

    /// Moves the backlink selection.
    pub(crate) fn select_delta(&mut self, delta: i32) {
        if self.backlinks.is_empty() {
            self.selected = 0;
            return;
        }
        let max = self.backlinks.len().saturating_sub(1) as i64;
        self.selected = (self.selected as i64 + i64::from(delta)).clamp(0, max) as usize;
    }

    /// Returns the selected backlink.
    pub(crate) fn selected_backlink(&self) -> Option<&Backlink> {
        self.backlinks.get(self.selected)
    }

    /// Marks previous backlinks as stale when the index changes.
    pub(crate) fn mark_stale(&mut self) {
        if self.path.is_some() {
            self.stale = true;
        }
    }

    /// Clears the state.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

/// Metadata of the open document.
#[derive(Clone, Debug, Default)]
pub(crate) struct MetadataState {
    /// Path the metadata belongs to.
    pub path: Option<DocumentPath>,
    /// Summary returned with metadata.
    pub summary: Option<DocumentSummary>,
    /// Original front matter.
    pub frontmatter: Option<BTreeMap<String, Value>>,
    /// Whether a request is in flight.
    pub loading: bool,
    /// Last request error.
    pub error: Option<ErrorInfo>,
}

impl MetadataState {
    /// Marks a new request for `path`.
    pub(crate) fn begin(&mut self, path: &DocumentPath) {
        if self.path.as_ref() != Some(path) {
            self.path = Some(path.clone());
            self.summary = None;
            self.frontmatter = None;
            self.error = None;
        }
        self.loading = true;
    }

    /// Applies a metadata response for `path`.
    pub(crate) fn apply(&mut self, path: &DocumentPath, metadata: DocumentMetadata) {
        if self.path.as_ref() != Some(path) {
            return;
        }
        self.summary = Some(metadata.summary);
        self.frontmatter = Some(metadata.frontmatter);
        self.loading = false;
        self.error = None;
    }

    /// Records a metadata error for `path`.
    pub(crate) fn fail(&mut self, path: &DocumentPath, error: ErrorInfo) {
        if self.path.as_ref() != Some(path) {
            return;
        }
        self.loading = false;
        self.error = Some(error);
    }

    /// Clears the state.
    pub(crate) fn clear(&mut self) {
        *self = Self::default();
    }
}

/// All context-pane state.
#[derive(Clone, Debug, Default)]
pub(crate) struct ContextState {
    /// Outline tab.
    pub outline: OutlineState,
    /// Backlinks tab.
    pub backlinks: BacklinksState,
    /// Metadata tab.
    pub metadata: MetadataState,
}

impl ContextState {
    /// Clears all tabs.
    pub(crate) fn clear(&mut self) {
        self.outline.clear();
        self.backlinks.clear();
        self.metadata.clear();
    }
}
