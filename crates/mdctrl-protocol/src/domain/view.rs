//! Semantic view of a document.

use serde::{Deserialize, Deserializer, Serialize};

use super::common::{LinkKind, Severity};
use crate::base::{DocumentPath, DocumentVersion, SourceSpan, Viewport};
use crate::error::always_valid;
use crate::ids::{AnchorId, BlockId, ErrorCode, ResourceId, StyleToken};

/// Visible part of a document layout.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct View {
    /// Document path.
    pub document: DocumentPath,
    /// Version of the document.
    pub version: DocumentVersion,
    /// Part that was returned. May differ from the requested one.
    pub viewport: Viewport,
    /// Number of lines in the whole layout.
    pub total_lines: u32,
    /// Lines of the viewport.
    pub lines: Vec<ViewLine>,
    /// Media of the viewport. Empty in MVP1.
    pub media: Vec<MediaDescriptor>,
    /// Diagnostics that belong to the viewport.
    pub diagnostics: Vec<ViewDiagnostic>,
}

/// Kind of a view line.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LineKind {
    /// Text, including blank lines.
    Text,
    /// Code.
    Code,
    /// Table row.
    TableRow,
    /// Thematic break.
    Rule,
    /// Reserved media row. Not produced in MVP1.
    Media,
}

/// One layout line.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ViewLine {
    /// Block the line belongs to.
    pub block_id: BlockId,
    /// Line kind.
    pub kind: LineKind,
    /// Width in terminal cells.
    pub display_width: u32,
    /// Source range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_span: Option<SourceSpan>,
    /// Media shown on the line. Absent in MVP1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media_id: Option<ResourceId>,
    /// Styled text.
    pub spans: Vec<Span>,
}

/// Styled text inside a line.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct Span {
    /// Text to show.
    pub text: String,
    /// Semantic style role.
    pub style_token: StyleToken,
    /// Emphasis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emphasis: Option<bool>,
    /// Strong emphasis.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strong: Option<bool>,
    /// Strikethrough.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub strikethrough: Option<bool>,
    /// Inline code.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<bool>,
    /// Width in terminal cells.
    pub display_width: u32,
    /// Source range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_span: Option<SourceSpan>,
    /// Anchor defined here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnchorId>,
    /// Link target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link: Option<ViewLink>,
}

/// Link target of a span.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ViewLink {
    /// Target as written in the source. The server cuts a very long one, which then ends with `…`.
    pub target: String,
    /// Resolved kind.
    pub kind: LinkKind,
    /// Anchor inside the target.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnchorId>,
    /// Target path inside the workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_path: Option<DocumentPath>,
}

/// Diagnostic shown with a view.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct ViewDiagnostic {
    /// Severity.
    pub severity: Severity,
    /// Stable code.
    pub code: ErrorCode,
    /// English message.
    pub message: String,
    /// Source range.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_span: Option<SourceSpan>,
    /// Related source ranges.
    #[serde(
        default,
        deserialize_with = "deserialize_related",
        skip_serializing_if = "Vec::is_empty"
    )]
    pub related: Vec<SourceSpan>,
}

fn deserialize_related<'de, D>(deserializer: D) -> Result<Vec<SourceSpan>, D::Error>
where
    D: Deserializer<'de>,
{
    Ok(Option::<Vec<SourceSpan>>::deserialize(deserializer)?.unwrap_or_default())
}

/// Media referenced by a view.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub struct MediaDescriptor {
    /// Resource identifier.
    pub id: ResourceId,
    /// Media kind.
    pub kind: MediaKind,
    /// Resource state.
    pub state: MediaState,
    /// Alternative text.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub alt: Option<String>,
    /// Cells reserved in the layout.
    pub reserved: MediaExtent,
    /// Cells the resource needs.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub actual: Option<MediaExtent>,
    /// Text shown instead of the resource.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback: Option<MediaFallback>,
}

/// Kind of media.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaKind {
    /// Mathematical formula.
    Formula,
    /// Mermaid diagram.
    Mermaid,
    /// Image.
    Image,
}

/// State of a media resource.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaState {
    /// Being produced.
    Pending,
    /// Available.
    Ready,
    /// Could not be produced.
    Failed,
}

/// Size in terminal cells.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Hash, Serialize, Deserialize)]
pub struct MediaExtent {
    /// Columns.
    pub columns: u32,
    /// Rows.
    pub rows: u32,
}

/// Text shown instead of a media resource.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MediaFallback {
    /// Plain text.
    Text(String),
    /// Media source code.
    Source(String),
}

always_valid!(
    View,
    ViewLine,
    Span,
    ViewLink,
    ViewDiagnostic,
    MediaDescriptor,
    MediaExtent,
    MediaFallback,
);

/// Known style tokens.
pub mod tokens {
    use crate::ids::{StyleToken, string_constants};

    string_constants! {
        StyleToken;
        /// Body text. Also the fallback for unknown tokens.
        TEXT = "text",
        /// Less important text.
        MUTED = "muted",
        /// Accent.
        ACCENT = "accent",
        /// Link text.
        LINK = "link",
        /// Code.
        CODE = "code",
        /// Level 1 heading.
        HEADING1 = "heading1",
        /// Level 2 heading.
        HEADING2 = "heading2",
        /// Level 3 heading.
        HEADING3 = "heading3",
        /// Level 4 heading.
        HEADING4 = "heading4",
        /// Level 5 heading.
        HEADING5 = "heading5",
        /// Level 6 heading.
        HEADING6 = "heading6",
        /// Block quote.
        QUOTE = "quote",
        /// Table header.
        TABLE_HEADER = "table_header",
        /// List marker.
        MARKER = "marker",
        /// Success.
        SUCCESS = "success",
        /// Warning.
        WARNING = "warning",
        /// Danger.
        DANGER = "danger",
        /// Diagnostic with error severity.
        DIAGNOSTIC_ERROR = "diagnostic_error",
        /// Diagnostic with warning severity.
        DIAGNOSTIC_WARNING = "diagnostic_warning",
        /// Informational diagnostic.
        DIAGNOSTIC_INFO = "diagnostic_info",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::base::{
        DocumentFingerprint, DocumentRevision, DocumentVersion, SourcePosition, SourceSpan,
        Viewport,
    };
    use crate::ids::{ErrorCode, ResourceId, StyleToken};

    fn span(line: u32, start: u32, end: u32) -> SourceSpan {
        SourceSpan::new(
            SourcePosition::new(line, start).unwrap(),
            SourcePosition::new(line, end).unwrap(),
        )
        .unwrap()
    }

    fn view(media: Vec<MediaDescriptor>) -> View {
        View {
            document: DocumentPath::new("docs/a.md").unwrap(),
            version: DocumentVersion {
                fingerprint: DocumentFingerprint::new("fp-1").unwrap(),
                revision: DocumentRevision(1),
            },
            viewport: Viewport {
                start_line: 0,
                height: 24,
                width: 80,
            },
            total_lines: 1,
            lines: vec![ViewLine {
                block_id: BlockId::new("b1").unwrap(),
                kind: LineKind::Text,
                display_width: 4,
                source_span: Some(span(1, 1, 5)),
                media_id: None,
                spans: vec![Span {
                    text: "正文".to_owned(),
                    style_token: StyleToken::new("text").unwrap(),
                    emphasis: None,
                    strong: Some(true),
                    strikethrough: None,
                    code: None,
                    display_width: 4,
                    source_span: Some(span(1, 1, 3)),
                    anchor: Some(AnchorId::new("正文").unwrap()),
                    link: Some(ViewLink {
                        target: "docs/b.md".to_owned(),
                        kind: LinkKind::Document,
                        anchor: None,
                        resolved_path: Some(DocumentPath::new("docs/b.md").unwrap()),
                    }),
                }],
            }],
            media,
            diagnostics: vec![ViewDiagnostic {
                severity: Severity::Warning,
                code: ErrorCode::new("document.tag_conflict").unwrap(),
                message: "multiple built-in tags".to_owned(),
                source_span: Some(span(1, 1, 1)),
                related: vec![span(1, 2, 2)],
            }],
        }
    }

    #[test]
    fn view_round_trips_and_keeps_empty_media_shape() {
        let view = view(Vec::new());
        let encoded = serde_json::to_string(&view).unwrap();
        assert!(encoded.contains(r#""media":[]"#));
        assert!(!encoded.contains("media_id"));
        let decoded: View = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, view);
        assert!(decoded.media.is_empty());
        assert_eq!(
            decoded.diagnostics[0].code.as_ref(),
            "document.tag_conflict"
        );
        assert_eq!(serde_json::to_value(decoded.lines[0].kind).unwrap(), "text");
    }

    #[test]
    fn view_fields_preserve_control_characters_for_k06() {
        let mut view = view(Vec::new());
        let raw = "A\u{1b}B\u{07}C\u{7f}D\u{9b}E\u{202e}F\u{2066}G\rH\nI\u{2028}J\tK👨‍👩‍👧‍👦";
        view.lines[0].spans[0].text = raw.to_owned();
        view.lines[0].spans[0].link.as_mut().unwrap().target = raw.to_owned();
        view.diagnostics[0].message = raw.to_owned();
        let encoded = serde_json::to_string(&view).unwrap();
        let decoded: View = serde_json::from_str(&encoded).unwrap();
        assert_eq!(decoded, view);
        assert_eq!(decoded.lines[0].spans[0].text, raw);
        assert_eq!(decoded.lines[0].spans[0].link.as_ref().unwrap().target, raw);
        assert_eq!(decoded.diagnostics[0].message, raw);
        assert!(decoded.media.is_empty());
        assert!(decoded.lines.iter().all(|line| line.media_id.is_none()));
    }

    #[test]
    fn line_kinds_render_media_and_styles_follow_wire_shapes() {
        for (kind, wire) in [
            (LineKind::Text, "text"),
            (LineKind::Code, "code"),
            (LineKind::TableRow, "table_row"),
            (LineKind::Rule, "rule"),
            (LineKind::Media, "media"),
        ] {
            assert_eq!(serde_json::to_string(&kind).unwrap(), format!("\"{wire}\""));
        }
        assert!(serde_json::from_str::<LineKind>("\"future\"").is_err());

        let descriptor = MediaDescriptor {
            id: ResourceId::new("res-1").unwrap(),
            kind: MediaKind::Formula,
            state: MediaState::Pending,
            alt: None,
            reserved: MediaExtent {
                columns: 10,
                rows: 2,
            },
            actual: None,
            fallback: Some(MediaFallback::Source("x^2".to_owned())),
        };
        let encoded = serde_json::to_string(&descriptor).unwrap();
        assert_eq!(
            serde_json::from_str::<MediaDescriptor>(&encoded).unwrap(),
            descriptor
        );
        assert!(encoded.contains(r#""kind":"formula""#));
        assert!(encoded.contains(r#""state":"pending""#));
        let fallback = MediaFallback::Text("fallback".to_owned());
        assert_eq!(
            serde_json::from_str::<MediaFallback>(&serde_json::to_string(&fallback).unwrap())
                .unwrap(),
            fallback
        );

        let tokens = [
            tokens::TEXT,
            tokens::MUTED,
            tokens::ACCENT,
            tokens::LINK,
            tokens::CODE,
            tokens::HEADING1,
            tokens::HEADING2,
            tokens::HEADING3,
            tokens::HEADING4,
            tokens::HEADING5,
            tokens::HEADING6,
            tokens::QUOTE,
            tokens::TABLE_HEADER,
            tokens::MARKER,
            tokens::SUCCESS,
            tokens::WARNING,
            tokens::DANGER,
            tokens::DIAGNOSTIC_ERROR,
            tokens::DIAGNOSTIC_WARNING,
            tokens::DIAGNOSTIC_INFO,
        ];
        for token in tokens {
            assert_eq!(StyleToken::new(token.as_ref()).unwrap(), token);
        }
    }

    #[test]
    fn view_diagnostic_related_is_optional_on_the_wire() {
        let missing: ViewDiagnostic =
            serde_json::from_str(r#"{"severity":"warning","code":"x.y","message":"m"}"#).unwrap();
        assert!(missing.related.is_empty());
        let empty: ViewDiagnostic = serde_json::from_str(
            r#"{"severity":"warning","code":"x.y","message":"m","related":null}"#,
        )
        .unwrap();
        assert!(empty.related.is_empty());
        let encoded = serde_json::to_string(&missing).unwrap();
        assert!(!encoded.contains("\"related\""), "{encoded}");
    }

    #[test]
    fn optional_span_and_line_fields_are_omitted_when_absent() {
        let span = Span {
            text: String::new(),
            style_token: StyleToken::new("text").unwrap(),
            emphasis: None,
            strong: None,
            strikethrough: None,
            code: None,
            display_width: 0,
            source_span: None,
            anchor: None,
            link: None,
        };
        let value = serde_json::to_value(&span).unwrap();
        let object = value.as_object().unwrap();
        for field in [
            "emphasis",
            "strong",
            "strikethrough",
            "code",
            "source_span",
            "anchor",
            "link",
        ] {
            assert!(!object.contains_key(field), "unexpected {field}");
        }
        let line = ViewLine {
            block_id: BlockId::new("b1").unwrap(),
            kind: LineKind::Text,
            display_width: 0,
            source_span: None,
            media_id: None,
            spans: Vec::new(),
        };
        let value = serde_json::to_value(&line).unwrap();
        let object = value.as_object().unwrap();
        assert!(!object.contains_key("source_span"));
        assert!(!object.contains_key("media_id"));
    }
}
