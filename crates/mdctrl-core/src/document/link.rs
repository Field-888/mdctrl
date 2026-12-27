//! Link classification.

use mdctrl_protocol::{AnchorId, DocumentPath, SourceSpan};

/// Kind of a classified link.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum LinkKind {
    /// Another document in the workspace.
    Document,
    /// A non-document file in the workspace.
    Resource,
    /// A target outside the workspace.
    External,
    /// A target that could not be resolved.
    Unresolved,
}

/// What the server found at a link target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResolvedTarget {
    /// A URL.
    External,
    /// A document.
    Document,
    /// Another file.
    Resource,
    /// A directory.
    Directory,
    /// Nothing.
    Missing,
    /// An internal directory such as `.mdctrl`.
    Internal,
    /// A path outside the workspace.
    OutsideWorkspace,
    /// A malformed target.
    Invalid,
}

/// Lookup result for one link.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LinkResolution {
    /// What was found.
    pub target: ResolvedTarget,
    /// Path inside the workspace.
    pub resolved_path: Option<DocumentPath>,
    /// Whether the requested anchor exists in the target.
    pub anchor_exists: bool,
}

/// Classified link.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DocumentLink {
    /// Target as written in the source.
    pub target: String,
    /// Kind.
    pub kind: LinkKind,
    /// Existing anchor inside the target document.
    pub anchor: Option<AnchorId>,
    /// Source range of the link.
    pub source_span: SourceSpan,
    /// Target path inside the workspace.
    pub resolved_path: Option<DocumentPath>,
}

impl DocumentLink {
    /// Classifies a link from its lookup result.
    pub fn classify(
        raw_target: String,
        anchor: Option<AnchorId>,
        source_span: SourceSpan,
        resolution: LinkResolution,
    ) -> Self {
        let has_valid_anchor = anchor.is_none() || resolution.anchor_exists;
        let (kind, anchor, resolved_path) = match (resolution.target, resolution.resolved_path) {
            (ResolvedTarget::External, _) => (LinkKind::External, None, None),
            (ResolvedTarget::Document, Some(path)) if has_valid_anchor => {
                (LinkKind::Document, anchor, Some(path))
            }
            (ResolvedTarget::Resource, Some(path)) => (LinkKind::Resource, None, Some(path)),
            _ => (LinkKind::Unresolved, None, None),
        };
        Self {
            target: raw_target,
            kind,
            anchor,
            source_span,
            resolved_path,
        }
    }
}
