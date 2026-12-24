//! Conversion of rendered lines to the protocol.
//!
//! Spans are copied one by one. Clients rely on the way render divides them, because it tells
//! which parts of a text correspond to the source character by character.

use std::collections::BTreeMap;

use mdctrl_core::ErrorReport;
use mdctrl_protocol::domain::common::Severity;
use mdctrl_protocol::domain::view::{
    LineKind, Span, View, ViewDiagnostic, ViewLine, ViewLink, tokens,
};
use mdctrl_protocol::{BlockId, ErrorCode, StyleToken as WireToken};
use mdctrl_render::{
    self as render, LinkId, RenderDiagnostic, RenderLine, RenderLineKind, RenderSpan, RenderView,
    StyleToken,
};

use crate::dispatch::internal;

/// Converts a view. A span whose link is not in `links` has none.
pub(super) fn view(
    rendered: RenderView,
    links: &BTreeMap<LinkId, ViewLink>,
) -> Result<View, ErrorReport> {
    let RenderView {
        document,
        version,
        viewport,
        total_lines,
        lines,
        diagnostics,
    } = rendered;
    let lines = lines.into_iter().map(|found| line(found, links));
    Ok(View {
        document,
        version,
        viewport,
        total_lines,
        lines: lines.collect::<Result<_, _>>()?,
        media: Vec::new(),
        diagnostics: diagnostics
            .into_iter()
            .map(diagnostic)
            .collect::<Result<_, _>>()?,
    })
}

/// Name of a block, valid within one version of a document. Outlines use the same names.
pub(crate) fn block_id(id: render::BlockId) -> Result<BlockId, ErrorReport> {
    BlockId::new(format!("b{}", id.0)).map_err(internal)
}

fn line(line: RenderLine, links: &BTreeMap<LinkId, ViewLink>) -> Result<ViewLine, ErrorReport> {
    let RenderLine {
        block_id: id,
        kind,
        display_width,
        source_span,
        spans,
    } = line;
    Ok(ViewLine {
        block_id: block_id(id)?,
        kind: match kind {
            RenderLineKind::Text => LineKind::Text,
            RenderLineKind::Code => LineKind::Code,
            RenderLineKind::TableRow => LineKind::TableRow,
            RenderLineKind::Rule => LineKind::Rule,
            RenderLineKind::Media => LineKind::Media,
        },
        display_width,
        source_span,
        media_id: None,
        spans: spans.into_iter().map(|found| span(found, links)).collect(),
    })
}

fn span(span: RenderSpan, links: &BTreeMap<LinkId, ViewLink>) -> Span {
    let RenderSpan {
        text,
        display_width,
        style,
        link,
        anchor,
        source_span,
    } = span;
    let only_true = |value: bool| value.then_some(true);
    Span {
        text,
        style_token: token(style.token),
        emphasis: only_true(style.emphasis),
        strong: only_true(style.strong),
        strikethrough: only_true(style.strikethrough),
        code: only_true(style.code),
        display_width,
        source_span,
        anchor,
        link: link.and_then(|id| links.get(&id)).cloned(),
    }
}

fn token(token: StyleToken) -> WireToken {
    match token {
        StyleToken::Text => tokens::TEXT,
        StyleToken::Muted => tokens::MUTED,
        StyleToken::Accent => tokens::ACCENT,
        StyleToken::Link => tokens::LINK,
        StyleToken::Code => tokens::CODE,
        StyleToken::Heading(0 | 1) => tokens::HEADING1,
        StyleToken::Heading(2) => tokens::HEADING2,
        StyleToken::Heading(3) => tokens::HEADING3,
        StyleToken::Heading(4) => tokens::HEADING4,
        StyleToken::Heading(5) => tokens::HEADING5,
        StyleToken::Heading(6..) => tokens::HEADING6,
        StyleToken::Quote => tokens::QUOTE,
        StyleToken::TableHeader => tokens::TABLE_HEADER,
        StyleToken::Marker => tokens::MARKER,
        StyleToken::Success => tokens::SUCCESS,
        StyleToken::Warning => tokens::WARNING,
        StyleToken::Danger => tokens::DANGER,
        StyleToken::DiagnosticError => tokens::DIAGNOSTIC_ERROR,
        StyleToken::DiagnosticWarning => tokens::DIAGNOSTIC_WARNING,
        StyleToken::DiagnosticInfo => tokens::DIAGNOSTIC_INFO,
    }
}

fn diagnostic(diagnostic: RenderDiagnostic) -> Result<ViewDiagnostic, ErrorReport> {
    let RenderDiagnostic {
        severity,
        code,
        message,
        source_span,
        related,
    } = diagnostic;
    Ok(ViewDiagnostic {
        severity: match severity {
            render::Severity::Error => Severity::Error,
            render::Severity::Warning => Severity::Warning,
            render::Severity::Info => Severity::Info,
        },
        code: ErrorCode::new(code).map_err(internal)?,
        message,
        source_span,
        related,
    })
}
