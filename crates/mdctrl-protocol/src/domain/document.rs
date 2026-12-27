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
    /// Target as written in the source. The server cuts a very long one, which then ends with `…`.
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
    DocumentLinksRequest,
    DocumentLinks,
    DocumentLink,
    DocumentBacklinksRequest,
    DocumentBacklinks,
    Backlink,
    DocumentChangedEvent,
);
validate_fields!(DocumentMetadata { frontmatter });

impl Validate for DocumentOutline {
    fn validate(&self) -> Result<(), ValidationError> {
        self.nodes.validate()
    }
}

impl Validate for OutlineNode {
    fn validate(&self) -> Result<(), ValidationError> {
        if !(1..=6).contains(&self.level) {
            return Err(ValidationError::invalid(
                "outline heading level must be between 1 and 6",
            ));
        }
        Ok(())
    }
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::{Access, PrimitiveKind, SourcePosition};
    use crate::error::Validate;
    use crate::ids::ErrorCode;

    fn timestamp(millis: i64) -> Timestamp {
        Timestamp::from_unix_millis(millis).unwrap()
    }

    fn position(line: u32, column: u32) -> SourcePosition {
        SourcePosition::new(line, column).unwrap()
    }

    fn span(line: u32, start: u32, end: u32) -> SourceSpan {
        SourceSpan::new(position(line, start), position(line, end)).unwrap()
    }

    fn summary() -> DocumentSummary {
        DocumentSummary {
            path: DocumentPath::new("docs/a.md").unwrap(),
            title: Some("标题".to_owned()),
            state: DocumentState::Present,
            version: Some(DocumentVersion {
                fingerprint: crate::base::DocumentFingerprint::new("fp-1").unwrap(),
                revision: crate::base::DocumentRevision(1),
            }),
            size: Some(ByteSize(12)),
            modified_at: Some(timestamp(3)),
            lifecycle: DocumentLifecycle {
                state: DocumentLifecycleState::Review,
                reviewed_at: Some(timestamp(2)),
                owner: Some("owner".to_owned()),
            },
            tags: vec!["design".to_owned(), "custom".to_owned()],
        }
    }

    #[test]
    fn document_fields_preserve_control_characters_for_k06() {
        let raw = "A\u{1b}B\u{07}C\u{7f}D\u{9b}E\u{202e}F\u{2066}G\rH\nI\u{2028}J\tK👨‍👩‍👧‍👦";
        let mut summary = summary();
        summary.title = Some(raw.to_owned());
        let metadata = DocumentMetadata {
            summary,
            frontmatter: BTreeMap::new(),
        };
        let decoded: DocumentMetadata =
            serde_json::from_str(&serde_json::to_string(&metadata).unwrap()).unwrap();
        assert_eq!(decoded.summary.title.as_deref(), Some(raw));

        let links = DocumentLinks {
            links: vec![DocumentLink {
                target: raw.to_owned(),
                kind: LinkKind::External,
                anchor: None,
                source_span: span(1, 1, 2),
                resolved_path: None,
            }],
            page: PageInfo {
                truncated: false,
                total: Some(1),
            },
            index_version: IndexVersion(1),
        };
        let decoded: DocumentLinks =
            serde_json::from_str(&serde_json::to_string(&links).unwrap()).unwrap();
        assert_eq!(decoded.links[0].target, raw);
    }

    #[test]
    fn outline_levels_must_be_in_range() {
        let node = OutlineNode {
            level: 1,
            title: "标题".to_owned(),
            anchor: AnchorId::new("标题").unwrap(),
            block_id: Some(BlockId::new("b0").unwrap()),
            source_span: SourceSpan::new(position(1, 1), position(1, 4)).unwrap(),
        };
        assert!(node.validate().is_ok());
        for level in [0, 7, 255] {
            let mut invalid = node.clone();
            invalid.level = level;
            assert!(invalid.validate().is_err(), "level {level}");
            let outline = DocumentOutline {
                version: DocumentVersion {
                    fingerprint: crate::base::DocumentFingerprint::new("fp").unwrap(),
                    revision: crate::base::DocumentRevision(1),
                },
                nodes: vec![invalid],
            };
            assert!(outline.validate().is_err(), "outline level {level}");
        }
    }

    #[test]
    fn document_requests_keep_optional_prefixes_and_view_exclusivity() {
        let list = DocumentListRequest {
            prefix: Some("../docs/".to_owned()),
            page: PageRequest {
                offset: 0,
                limit: 10,
            },
        };
        assert!(list.validate().is_ok());
        let encoded = serde_json::to_string(&list).unwrap();
        assert!(encoded.contains(r#""prefix":"../docs/""#));
        assert_eq!(
            serde_json::from_str::<DocumentListRequest>(&encoded).unwrap(),
            list
        );
        let no_prefix = DocumentListRequest {
            prefix: None,
            ..list
        };
        assert!(
            !serde_json::to_string(&no_prefix)
                .unwrap()
                .contains("prefix")
        );

        let viewport = Viewport {
            start_line: 0,
            height: 24,
            width: 80,
        };
        let path = DocumentPath::new("docs/a.md").unwrap();
        let valid_position = DocumentViewRequest {
            path: path.clone(),
            viewport,
            version: None,
            theme_mode: Some(ThemeMode::Dark),
            source_position: Some(position(1, 1)),
            source_span: None,
        };
        assert!(valid_position.validate().is_ok());
        let valid_span = DocumentViewRequest {
            source_position: None,
            source_span: Some(span(1, 1, 3)),
            ..valid_position.clone()
        };
        assert!(valid_span.validate().is_ok());
        let both = DocumentViewRequest {
            source_position: Some(position(1, 1)),
            source_span: Some(span(1, 1, 3)),
            ..valid_position
        };
        assert!(both.validate().is_err());
        let minimal: DocumentViewRequest = serde_json::from_str(
            r#"{"path":"docs/a.md","viewport":{"start_line":0,"height":1,"width":80}}"#,
        )
        .unwrap();
        assert!(minimal.version.is_none());
        assert!(minimal.theme_mode.is_none());
        assert!(minimal.source_position.is_none());
        assert!(minimal.source_span.is_none());

        let metadata = DocumentMetadataRequest { path: path.clone() };
        assert_eq!(
            serde_json::from_str::<DocumentMetadataRequest>(
                &serde_json::to_string(&metadata).unwrap()
            )
            .unwrap(),
            metadata
        );
        assert_eq!(metadata.path.as_str(), "docs/a.md");
        let outline = DocumentOutlineRequest { path: path.clone() };
        assert_eq!(
            serde_json::from_str::<DocumentOutlineRequest>(
                &serde_json::to_string(&outline).unwrap()
            )
            .unwrap(),
            outline
        );
        let page = PageRequest {
            offset: 0,
            limit: 5,
        };
        for request in [
            serde_json::to_string(&DocumentLinksRequest {
                path: path.clone(),
                page,
            })
            .unwrap(),
            serde_json::to_string(&DocumentBacklinksRequest { path, page }).unwrap(),
        ] {
            assert!(request.contains(r#""page":"#));
        }
    }

    #[test]
    fn document_summary_and_metadata_validate_nested_values() {
        let summary = summary();
        let encoded = serde_json::to_string(&summary).unwrap();
        assert_eq!(
            serde_json::from_str::<DocumentSummary>(&encoded).unwrap(),
            summary
        );

        let unknown = serde_json::from_str::<DocumentState>("\"future\"").unwrap();
        assert_eq!(unknown, DocumentState::Unknown);
        let lifecycle = serde_json::from_str::<DocumentLifecycleState>("\"future\"").unwrap();
        assert_eq!(lifecycle, DocumentLifecycleState::Unknown);

        let metadata = DocumentMetadata {
            summary: summary.clone(),
            frontmatter: BTreeMap::from([("title".to_owned(), Value::String("标题".to_owned()))]),
        };
        assert!(metadata.validate().is_ok());
        let encoded = serde_json::to_string(&metadata).unwrap();
        assert_eq!(
            serde_json::from_str::<DocumentMetadata>(&encoded).unwrap(),
            metadata
        );

        let invalid = DocumentMetadata {
            summary,
            frontmatter: BTreeMap::from([("bad".to_owned(), Value::Integer(1 << 53))]),
        };
        assert!(invalid.validate().is_err());
    }

    #[test]
    fn outline_links_and_changed_events_round_trip() {
        let outline = DocumentOutline {
            version: DocumentVersion {
                fingerprint: crate::base::DocumentFingerprint::new("fp-1").unwrap(),
                revision: crate::base::DocumentRevision(2),
            },
            nodes: vec![OutlineNode {
                level: 1,
                title: "标题".to_owned(),
                anchor: AnchorId::new("标题").unwrap(),
                block_id: Some(BlockId::new("b1").unwrap()),
                source_span: span(1, 1, 4),
            }],
        };
        assert_eq!(
            serde_json::from_str::<DocumentOutline>(&serde_json::to_string(&outline).unwrap())
                .unwrap(),
            outline
        );

        let link = DocumentLink {
            target: "docs/b.md#part".to_owned(),
            kind: LinkKind::Document,
            anchor: Some(AnchorId::new("part").unwrap()),
            source_span: span(2, 2, 8),
            resolved_path: Some(DocumentPath::new("docs/b.md").unwrap()),
        };
        let links = DocumentLinks {
            links: vec![link.clone()],
            page: PageInfo {
                truncated: false,
                total: Some(1),
            },
            index_version: IndexVersion(4),
        };
        assert_eq!(
            serde_json::from_str::<DocumentLinks>(&serde_json::to_string(&links).unwrap()).unwrap(),
            links
        );
        let backlinks = DocumentBacklinks {
            backlinks: vec![Backlink {
                source: DocumentPath::new("docs/b.md").unwrap(),
                source_span: span(5, 1, 5),
                anchor: Some(AnchorId::new("标题").unwrap()),
            }],
            page: PageInfo {
                truncated: false,
                total: Some(1),
            },
            index_version: IndexVersion(4),
        };
        assert_eq!(
            serde_json::from_str::<DocumentBacklinks>(&serde_json::to_string(&backlinks).unwrap())
                .unwrap(),
            backlinks
        );

        let event = DocumentChangedEvent {
            path: DocumentPath::new("docs/a.md").unwrap(),
            version: Some(DocumentVersion {
                fingerprint: crate::base::DocumentFingerprint::new("fp-2").unwrap(),
                revision: crate::base::DocumentRevision(3),
            }),
            state: DocumentState::Present,
            reason: DocumentChangedReason::Restored,
            history_state: HistoryState::Lagged,
            changed_at: timestamp(8),
        };
        let encoded = serde_json::to_string(&event).unwrap();
        assert!(encoded.contains(r#""reason":"restored""#));
        assert!(encoded.contains(r#""history_state":"lagged""#));
        assert_eq!(
            serde_json::from_str::<DocumentChangedEvent>(&encoded).unwrap(),
            event
        );
    }

    #[test]
    fn document_error_constants_and_descriptors_follow_contract() {
        for code in [
            errors::NOT_FOUND,
            errors::UNREADABLE,
            errors::STATE_UNKNOWN,
            errors::VERSION_MISMATCH,
            errors::PATH_REJECTED,
            errors::INDEX_UNAVAILABLE,
            errors::PERMISSION_DENIED,
            errors::LIMIT_EXCEEDED,
            errors::INTERNAL,
        ] {
            assert_eq!(ErrorCode::new(code.as_ref()).unwrap(), code);
        }
        assert_eq!(topics::CHANGED.as_ref(), "document.changed");

        let descriptors = descriptors();
        assert_eq!(descriptors.len(), 6);
        let mut ids: Vec<_> = descriptors
            .iter()
            .map(|descriptor| descriptor.id.to_string())
            .collect();
        ids.sort();
        assert_eq!(
            ids,
            [
                "document.backlinks",
                "document.links",
                "document.list",
                "document.metadata",
                "document.outline",
                "document.view",
            ]
        );
        for descriptor in descriptors {
            assert_eq!(descriptor.kind, PrimitiveKind::Service);
            assert_eq!(descriptor.access, Some(Access::Read));
            assert_eq!(descriptor.execution, Execution::Unary);
            assert!(descriptor.validate().is_ok());
            assert!(descriptor.input.is_some());
            assert!(descriptor.output.is_some());
        }
        let view = descriptors
            .iter()
            .find(|descriptor| descriptor.id.as_ref() == "document.view")
            .unwrap();
        assert!(view.errors.contains(&crate::base::error::INVALID_MESSAGE));
        assert!(view.errors.contains(&crate::runtime::errors::TIMEOUT));
        assert!(view.errors.contains(&crate::runtime::errors::CANCELLED));
        let links = descriptors
            .iter()
            .find(|descriptor| descriptor.id.as_ref() == "document.links")
            .unwrap();
        assert!(links.errors.contains(&errors::INDEX_UNAVAILABLE));
        assert!(links.errors.contains(&errors::NOT_FOUND));
        let list = descriptors
            .iter()
            .find(|descriptor| descriptor.id.as_ref() == "document.list")
            .unwrap();
        assert!(list.errors.contains(&errors::PATH_REJECTED));
        assert!(list.errors.contains(&errors::LIMIT_EXCEEDED));
        assert_eq!(list.limits, [LimitKind::PathBytes, LimitKind::ResultCount]);
    }
}
