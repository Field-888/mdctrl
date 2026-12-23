//! Document list, metadata, outline, links and view requests.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::common::{HistoryState, LinkKind};
use super::view::View;
use crate::base::{
    Access, ByteSize, DocumentPath, DocumentVersion, Execution, IndexVersion, PageInfo,
    PageRequest, SourcePosition, SourceSpan, Timestamp, Viewport,
};
use crate::error::{LimitKind, Validate, ValidationError, always_valid, validate_fields};
use crate::ids::{AnchorId, BlockId, ErrorCode, PayloadType, PrimitiveId};
use crate::registry::{DescriptorSpec, primitives};
use crate::runtime::ThemeMode;
use crate::value::Value;

/// Observed state of a document.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentState {
    /// The document exists and was read.
    Present,
    /// The document exists but cannot be read.
    Unreadable,
    /// The document was deleted.
    Deleted,
    /// Not observed yet, or a value added by a later version.
    #[serde(other)]
    Unknown,
}

/// Editorial state declared in front matter.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentLifecycleState {
    /// Work in progress.
    Draft,
    /// Under review.
    Review,
    /// Confirmed.
    Confirmed,
    /// No longer maintained.
    Archived,
    /// Not declared, or a value added by a later version.
    #[serde(other)]
    Unknown,
}

/// Editorial life cycle.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentLifecycle {
    /// Declared state.
    pub state: DocumentLifecycleState,
    /// Last review.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reviewed_at: Option<Timestamp>,
    /// Responsible person or group.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner: Option<String>,
}

/// Document entry shown in lists.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentSummary {
    /// Document path.
    pub path: DocumentPath,
    /// Title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// Observed state.
    pub state: DocumentState,
    /// Published version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<DocumentVersion>,
    /// File size.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<ByteSize>,
    /// Modification time of the file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub modified_at: Option<Timestamp>,
    /// Editorial life cycle.
    pub lifecycle: DocumentLifecycle,
    /// Built-in tag first, then custom tags.
    pub tags: Vec<String>,
}

/// Request of `document.list`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentListRequest {
    /// Byte prefix of the paths to list. Checked with
    /// [`validate_path_prefix`](crate::validate::validate_path_prefix), not by [`Validate`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub prefix: Option<String>,
    /// Requested page.
    pub page: PageRequest,
}

/// Reply of `document.list`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentListReply {
    /// Documents in path order.
    pub documents: Vec<DocumentSummary>,
    /// Page position.
    pub page: PageInfo,
    /// Whether the scan covered every region.
    pub scan_complete: bool,
    /// Identifies the list this page was taken from.
    pub scan_updated_at: Timestamp,
}

/// Request of `document.metadata`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentMetadataRequest {
    /// Document path.
    pub path: DocumentPath,
}

/// Reply of `document.metadata`.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct DocumentMetadata {
    /// Document entry.
    pub summary: DocumentSummary,
    /// Original front matter.
    pub frontmatter: BTreeMap<String, Value>,
}

/// Request of `document.outline`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentOutlineRequest {
    /// Document path.
    pub path: DocumentPath,
}

/// Reply of `document.outline`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentOutline {
    /// Version the outline belongs to.
    pub version: DocumentVersion,
    /// Headings in document order.
    pub nodes: Vec<OutlineNode>,
}

/// Heading of a document.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct OutlineNode {
    /// Heading level, 1 to 6.
    pub level: u8,
    /// Heading text.
    pub title: String,
    /// Anchor of the heading.
    pub anchor: AnchorId,
    /// Layout block of the heading.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub block_id: Option<BlockId>,
    /// Source range.
    pub source_span: SourceSpan,
}

/// Request of `document.links`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentLinksRequest {
    /// Document path.
    pub path: DocumentPath,
    /// Requested page.
    pub page: PageRequest,
}

/// Reply of `document.links`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentLinks {
    /// Outgoing links in source order.
    pub links: Vec<DocumentLink>,
    /// Page position.
    pub page: PageInfo,
    /// Index that answered the query.
    pub index_version: IndexVersion,
}

/// Outgoing link.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentLink {
    /// Target as written in the source.
    pub target: String,
    /// Resolved kind.
    pub kind: LinkKind,
    /// Anchor inside the target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnchorId>,
    /// Source range of the link.
    pub source_span: SourceSpan,
    /// Target path inside the workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<DocumentPath>,
}

/// Request of `document.backlinks`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentBacklinksRequest {
    /// Document path.
    pub path: DocumentPath,
    /// Requested page.
    pub page: PageRequest,
}

/// Reply of `document.backlinks`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentBacklinks {
    /// Incoming links by source path and position.
    pub backlinks: Vec<Backlink>,
    /// Page position.
    pub page: PageInfo,
    /// Index that answered the query.
    pub index_version: IndexVersion,
}

/// Incoming link.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Backlink {
    /// Document that contains the link.
    pub source: DocumentPath,
    /// Source range of the link.
    pub source_span: SourceSpan,
    /// Anchor the link points to.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnchorId>,
}

/// Request of `document.view`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentViewRequest {
    /// Document path.
    pub path: DocumentPath,
    /// Requested part of the layout.
    pub viewport: Viewport,
    /// Exact version. Absent means the latest one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<DocumentVersion>,
    /// Background brightness.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme_mode: Option<ThemeMode>,
    /// Position to show. Excludes `source_span`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_position: Option<SourcePosition>,
    /// Range to show. Excludes `source_position`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_span: Option<SourceSpan>,
}

impl Validate for DocumentViewRequest {
    fn validate(&self) -> Result<(), ValidationError> {
        if self.source_position.is_some() && self.source_span.is_some() {
            return Err(ValidationError::invalid(
                "source_position and source_span are mutually exclusive",
            ));
        }
        Ok(())
    }
}

/// Why a document changed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DocumentChangedReason {
    /// First observation.
    Created,
    /// New content.
    Modified,
    /// Deleted.
    Deleted,
    /// No longer readable.
    Unreadable,
    /// Present again after deletion or a read failure.
    Restored,
    /// Merged from another version.
    Merged,
}

/// Payload of `document.changed`.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct DocumentChangedEvent {
    /// Document path.
    pub path: DocumentPath,
    /// New version.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<DocumentVersion>,
    /// New state.
    pub state: DocumentState,
    /// Why it changed.
    pub reason: DocumentChangedReason,
    /// Whether history recorded the change.
    pub history_state: HistoryState,
    /// When the change was observed.
    pub changed_at: Timestamp,
}

always_valid!(
    DocumentLifecycle,
    DocumentSummary,
    DocumentListRequest,
    DocumentListReply,
    DocumentMetadataRequest,
    DocumentOutlineRequest,
    DocumentOutline,
    OutlineNode,
    DocumentLinksRequest,
    DocumentLinks,
    DocumentLink,
    DocumentBacklinksRequest,
    DocumentBacklinks,
    Backlink,
    DocumentChangedEvent,
);
validate_fields!(DocumentMetadata { frontmatter });

/// Error codes of the document domain.
pub mod errors {
    use crate::ids::{ErrorCode, string_constants};

    pub use super::super::index::errors::UNAVAILABLE as INDEX_UNAVAILABLE;
    pub use super::super::workspace::errors::{PATH_REJECTED, PERMISSION_DENIED};
    pub use crate::base::error::{INTERNAL, LIMIT_EXCEEDED};

    string_constants! {
        ErrorCode;
        /// The document does not exist.
        NOT_FOUND = "document.not_found",
        /// The document cannot be read.
        UNREADABLE = "document.unreadable",
        /// The document has not been observed yet.
        STATE_UNKNOWN = "document.state_unknown",
        /// The requested version is not current.
        VERSION_MISMATCH = "document.version_mismatch",
    }
}

/// Topics of the document domain.
pub mod topics {
    use crate::ids::{EventTopic, string_constants};

    string_constants! {
        EventTopic;
        /// A document changed.
        CHANGED = "document.changed",
    }
}

const CONTENT_ERRORS: &[ErrorCode] = &[
    errors::NOT_FOUND,
    errors::UNREADABLE,
    errors::STATE_UNKNOWN,
    errors::VERSION_MISMATCH,
    errors::PATH_REJECTED,
    crate::runtime::errors::TIMEOUT,
    crate::runtime::errors::CANCELLED,
    errors::PERMISSION_DENIED,
    errors::LIMIT_EXCEEDED,
    errors::INTERNAL,
];

const VIEW_ERRORS: &[ErrorCode] = &[
    errors::NOT_FOUND,
    errors::UNREADABLE,
    errors::STATE_UNKNOWN,
    errors::VERSION_MISMATCH,
    errors::PATH_REJECTED,
    crate::base::error::INVALID_MESSAGE,
    crate::runtime::errors::TIMEOUT,
    crate::runtime::errors::CANCELLED,
    errors::PERMISSION_DENIED,
    errors::LIMIT_EXCEEDED,
    errors::INTERNAL,
];

const LINK_ERRORS: &[ErrorCode] = &[
    errors::INDEX_UNAVAILABLE,
    errors::NOT_FOUND,
    errors::PATH_REJECTED,
    errors::PERMISSION_DENIED,
    errors::LIMIT_EXCEEDED,
    errors::INTERNAL,
];

const LIST_ERRORS: &[ErrorCode] = &[
    errors::PATH_REJECTED,
    errors::PERMISSION_DENIED,
    errors::LIMIT_EXCEEDED,
    errors::INTERNAL,
];

const fn read(
    id: &'static str,
    input: &'static str,
    output: &'static str,
    errors: &'static [ErrorCode],
    limits: &'static [LimitKind],
) -> DescriptorSpec {
    DescriptorSpec {
        id: PrimitiveId::from_static(id),
        access: Some(Access::Read),
        execution: Execution::Unary,
        input: Some(PayloadType::from_static(input)),
        output: Some(PayloadType::from_static(output)),
        errors,
        events: &[],
        limits,
    }
}

primitives! {
    /// Lists documents.
    DocumentListPrimitive(DocumentListRequest => DocumentListReply) = read(
        "document.list",
        "DocumentListRequest",
        "DocumentListReply",
        LIST_ERRORS,
        &[LimitKind::PathBytes, LimitKind::ResultCount],
    );
    /// Reads summary and front matter.
    DocumentMetadataPrimitive(DocumentMetadataRequest => DocumentMetadata) = read(
        "document.metadata",
        "DocumentMetadataRequest",
        "DocumentMetadata",
        CONTENT_ERRORS,
        &[LimitKind::PathBytes, LimitKind::MetadataBytes],
    );
    /// Reads the headings.
    DocumentOutlinePrimitive(DocumentOutlineRequest => DocumentOutline) = read(
        "document.outline",
        "DocumentOutlineRequest",
        "DocumentOutline",
        CONTENT_ERRORS,
        &[LimitKind::PathBytes],
    );
    /// Reads one viewport of the layout.
    DocumentViewPrimitive(DocumentViewRequest => View) = read(
        "document.view",
        "DocumentViewRequest",
        "View",
        VIEW_ERRORS,
        &[LimitKind::PathBytes, LimitKind::ViewLines],
    );
    /// Lists outgoing links.
    DocumentLinksPrimitive(DocumentLinksRequest => DocumentLinks) = read(
        "document.links",
        "DocumentLinksRequest",
        "DocumentLinks",
        LINK_ERRORS,
        &[LimitKind::PathBytes, LimitKind::ResultCount],
    );
    /// Lists incoming links.
    DocumentBacklinksPrimitive(DocumentBacklinksRequest => DocumentBacklinks) = read(
        "document.backlinks",
        "DocumentBacklinksRequest",
        "DocumentBacklinks",
        LINK_ERRORS,
        &[LimitKind::PathBytes, LimitKind::ResultCount],
    );
}
