//! Conversion, line selection and diagnostics without a server.

use std::collections::BTreeMap;

use mdctrl_protocol::domain::common::{LinkKind, Severity};
use mdctrl_protocol::domain::view::{LineKind, ViewLink, tokens};
use mdctrl_protocol::{
    AnchorId, DocumentFingerprint, DocumentPath, DocumentRevision, DocumentVersion, SourcePosition,
    SourceSpan, StyleToken as WireToken, Viewport, codec,
};
use mdctrl_render::{
    self as render, BlockId, DocModel, LinkId, RenderDiagnostic, RenderLine, RenderLineKind,
    RenderSpan, RenderStyle, RenderView, StyleToken, layout,
};

use super::diagnostics::tag_conflict;
use super::project;
use super::viewport::{Locate, check_viewport, start_line};
use crate::dispatch::report_to_error_info;
use crate::media::placeholder_metrics;
use crate::model::parse_document;

fn model(text: &str) -> DocModel {
    parse_document(text.into()).unwrap()
}

fn position(line: u32, column: u32) -> SourcePosition {
    SourcePosition::new(line, column).unwrap()
}

fn span(start: (u32, u32), end: (u32, u32)) -> SourceSpan {
    SourceSpan::new(position(start.0, start.1), position(end.0, end.1)).unwrap()
}

fn viewport(start_line: u32, height: u32, width: u32) -> Viewport {
    Viewport {
        start_line,
        height,
        width,
    }
}

// Conversion.

const PLAIN: RenderStyle = RenderStyle {
    token: StyleToken::Text,
    emphasis: false,
    strong: false,
    strikethrough: false,
    code: false,
};

fn text_span(style: RenderStyle) -> RenderSpan {
    RenderSpan {
        text: "文a".to_owned(),
        display_width: 3,
        style,
        link: None,
        anchor: None,
        source_span: None,
    }
}

fn line(kind: RenderLineKind, spans: Vec<RenderSpan>) -> RenderLine {
    RenderLine {
        block_id: BlockId(7),
        kind,
        display_width: 3,
        source_span: Some(span((2, 1), (2, 3))),
        spans,
    }
}

fn rendered(lines: Vec<RenderLine>) -> RenderView {
    RenderView {
        document: DocumentPath::new("docs/a.md").unwrap(),
        version: DocumentVersion {
            fingerprint: DocumentFingerprint::new("f").unwrap(),
            revision: DocumentRevision(3),
        },
        viewport: viewport(4, 5, 60),
        total_lines: 90,
        lines,
        diagnostics: Vec::new(),
    }
}

/// V-01.
#[test]
fn every_field_of_a_rendered_view_is_converted() {
    let link = ViewLink {
        target: "b.md#x".to_owned(),
        kind: LinkKind::Document,
        anchor: Some(AnchorId::new("x").unwrap()),
        resolved_path: Some(DocumentPath::new("docs/b.md").unwrap()),
    };
    let linked = |id| RenderSpan {
        link: Some(LinkId(id)),
        anchor: Some(AnchorId::new("标题").unwrap()),
        source_span: Some(span((2, 1), (2, 3))),
        ..text_span(PLAIN)
    };
    let mut source = rendered(vec![line(
        RenderLineKind::Text,
        vec![linked(4), linked(5), text_span(PLAIN)],
    )]);
    let severities = [
        (render::Severity::Error, Severity::Error),
        (render::Severity::Warning, Severity::Warning),
        (render::Severity::Info, Severity::Info),
    ];
    source.diagnostics = severities
        .map(|(severity, _)| RenderDiagnostic {
            severity,
            code: "layout.code_wrap".to_owned(),
            message: "wrapped".to_owned(),
            source_span: Some(span((2, 1), (2, 3))),
            related: vec![span((1, 1), (1, 2))],
        })
        .into();

    let links = BTreeMap::from([(LinkId(4), link.clone())]);
    let view = project::view(source.clone(), &links).unwrap();
    assert_eq!(view.document, source.document);
    assert_eq!(view.version, source.version);
    assert_eq!((view.viewport, view.total_lines), (source.viewport, 90));
    assert!(view.media.is_empty());
    let [found] = &view.lines[..] else {
        panic!("expected one line");
    };
    assert_eq!(found.block_id.as_ref(), "b7");
    assert_eq!(found.display_width, 3);
    assert_eq!(found.source_span, source.lines[0].source_span);
    assert!(found.media_id.is_none());
    let [known, unknown, plain] = &found.spans[..] else {
        panic!("expected three spans");
    };
    assert_eq!((known.text.as_str(), known.display_width), ("文a", 3));
    assert_eq!(known.link.as_ref(), Some(&link));
    assert_eq!(known.anchor.as_ref().unwrap().as_ref(), "标题");
    assert_eq!(known.source_span, Some(span((2, 1), (2, 3))));
    // Text of a link that could not be resolved stays.
    assert!(unknown.link.is_none() && unknown.text == "文a");
    assert!(plain.anchor.is_none() && plain.source_span.is_none());
    for (found, (_, severity)) in view.diagnostics.iter().zip(severities) {
        assert_eq!(found.severity, severity);
        assert_eq!(found.code.as_ref(), "layout.code_wrap");
        assert_eq!(found.message, "wrapped");
        assert_eq!(found.source_span, Some(span((2, 1), (2, 3))));
        assert_eq!(found.related, [span((1, 1), (1, 2))]);
    }
    assert_eq!(view.diagnostics.len(), 3);
}

/// V-01.
#[test]
fn every_line_kind_and_style_is_converted() {
    let kinds = [
        (RenderLineKind::Text, LineKind::Text),
        (RenderLineKind::Code, LineKind::Code),
        (RenderLineKind::TableRow, LineKind::TableRow),
        (RenderLineKind::Rule, LineKind::Rule),
        (RenderLineKind::Media, LineKind::Media),
    ];
    let lines = kinds.map(|(kind, _)| line(kind, Vec::new()));
    let view = project::view(rendered(lines.into()), &BTreeMap::new()).unwrap();
    let found = view.lines.iter().map(|line| line.kind);
    assert!(found.eq(kinds.map(|(_, kind)| kind)));

    let styles: [(StyleToken, WireToken); 21] = [
        (StyleToken::Text, tokens::TEXT),
        (StyleToken::Muted, tokens::MUTED),
        (StyleToken::Accent, tokens::ACCENT),
        (StyleToken::Link, tokens::LINK),
        (StyleToken::Code, tokens::CODE),
        (StyleToken::Heading(1), tokens::HEADING1),
        (StyleToken::Heading(2), tokens::HEADING2),
        (StyleToken::Heading(3), tokens::HEADING3),
        (StyleToken::Heading(4), tokens::HEADING4),
        (StyleToken::Heading(5), tokens::HEADING5),
        (StyleToken::Heading(6), tokens::HEADING6),
        (StyleToken::Quote, tokens::QUOTE),
        (StyleToken::TableHeader, tokens::TABLE_HEADER),
        (StyleToken::Marker, tokens::MARKER),
        (StyleToken::Success, tokens::SUCCESS),
        (StyleToken::Warning, tokens::WARNING),
        (StyleToken::Danger, tokens::DANGER),
        (StyleToken::DiagnosticError, tokens::DIAGNOSTIC_ERROR),
        (StyleToken::DiagnosticWarning, tokens::DIAGNOSTIC_WARNING),
        (StyleToken::DiagnosticInfo, tokens::DIAGNOSTIC_INFO),
        // Outside of the range that render produces.
        (StyleToken::Heading(9), tokens::HEADING6),
    ];
    let spans = styles.iter().map(|(token, _)| {
        text_span(RenderStyle {
            token: *token,
            ..PLAIN
        })
    });
    let source = rendered(vec![line(RenderLineKind::Text, spans.collect())]);
    let view = project::view(source, &BTreeMap::new()).unwrap();
    for (found, (token, expected)) in view.lines[0].spans.iter().zip(&styles) {
        assert_eq!(found.style_token, *expected, "{token:?}");
    }

    // Each attribute alone, and none of the others in the message.
    let names = ["emphasis", "strong", "strikethrough", "code"];
    for (index, name) in names.into_iter().enumerate() {
        let style = RenderStyle {
            emphasis: index == 0,
            strong: index == 1,
            strikethrough: index == 2,
            code: index == 3,
            ..PLAIN
        };
        let source = rendered(vec![line(RenderLineKind::Text, vec![text_span(style)])]);
        let view = project::view(source, &BTreeMap::new()).unwrap();
        let json = String::from_utf8(codec::encode_json(&view.lines[0].spans[0]).unwrap()).unwrap();
        for other in names {
            let field = format!("\"{other}\":true");
            assert_eq!(json.contains(&field), other == name, "{json}");
            assert!(!json.contains("false"), "{json}");
        }
    }
}

// Selection of lines.

/// Start line for a position, in a viewport with one line that begins at the end.
fn line_of(model: &DocModel, width: u32, locate: Locate) -> u32 {
    let layout = layout(model, width, &placeholder_metrics(model)).unwrap();
    let hidden = viewport(u32::MAX, 1, width);
    start_line(&layout, &model.source_map, hidden, Some(locate))
}

fn text_of(model: &DocModel, width: u32, line: u32) -> String {
    let layout = layout(model, width, &placeholder_metrics(model)).unwrap();
    let spans = layout.lines[line as usize].spans.iter();
    spans.map(|span| span.text.as_str()).collect()
}

/// V-04.
#[test]
fn a_position_without_a_line_leads_to_the_text_that_follows() {
    let text = "---\ntitle: T\n---\n\n# A\n\none\n\n[ref]: b.md\n\ntwo[^1]\n\n[^1]: note\n\n\
                three\n\n[end]: c.md\n";
    let model = model(text);
    for (at, expected) in [
        ((1, 1), "A"),
        ((2, 3), "A"),
        ((4, 1), "A"),
        ((5, 1), "A"),
        ((6, 1), "one"),
        ((9, 4), "two"),
        // The note itself is shown at the end of the document.
        ((14, 1), "three"),
    ] {
        let line = line_of(&model, 40, Locate::Position(position(at.0, at.1)));
        let found = text_of(&model, 40, line);
        assert!(found.contains(expected), "{at:?} shows {found:?}");
    }
    let note = line_of(&model, 40, Locate::Position(position(13, 8)));
    assert!(text_of(&model, 40, note).contains("note"));
    // Nothing follows.
    let last = layout(&model, 40, &placeholder_metrics(&model)).unwrap();
    let after = line_of(&model, 40, Locate::Position(position(17, 2)));
    assert_eq!(after, last.total_lines - 1);
}

#[test]
fn a_position_outside_of_the_source_is_ignored() {
    let model = model("one\n\ntwo\n\nthree\n");
    let layout = layout(&model, 40, &placeholder_metrics(&model)).unwrap();
    for at in [(1, 5), (3, 90), (90, 1)] {
        let locate = Some(Locate::Position(position(at.0, at.1)));
        let start = start_line(&layout, &model.source_map, viewport(1, 2, 40), locate);
        assert_eq!(start, 1, "{at:?}");
    }
}

/// Every cell of a row is wrapped on its own, so the source order is not the order of the lines.
#[test]
fn a_position_in_a_wrapped_cell_leads_to_its_own_line() {
    let long = "alpha beta gamma delta epsilon zeta eta theta";
    let text = format!("| A | B |\n| --- | --- |\n| {long} | {long} |\n");
    let model = model(&text);
    let row = text.lines().nth(2).unwrap();
    for word in long.split(' ') {
        for (byte, _) in row.match_indices(word) {
            if row[..byte].ends_with(|before: char| before != ' ') {
                continue;
            }
            let column = u32::try_from(byte + 1).unwrap();
            let end = column + u32::try_from(word.len()).unwrap();
            let line = line_of(&model, 40, Locate::Span(span((3, column), (3, end))));
            let layout = layout(&model, 40, &placeholder_metrics(&model)).unwrap();
            let is_shown = layout.lines[line as usize].spans.iter().any(|found| {
                found.source_span.is_some_and(|it| {
                    it.start() <= position(3, column) && position(3, column) < it.end()
                })
            });
            assert!(is_shown, "{word} at {column}");
        }
    }
}

/// The range of a link starts with a bracket, which is not shown.
#[test]
fn a_link_far_inside_a_paragraph_is_found() {
    let words = "word ".repeat(60);
    let model = model(&format!("{words}[目标](b.md) {words}\n"));
    let line = line_of(&model, 40, Locate::Span(span((1, 301), (1, 311))));
    let found = text_of(&model, 40, line);
    assert!(found.contains("目标"), "{found:?}");
}

/// Render gives every line of such a block the range of the whole block.
#[test]
fn a_position_in_a_long_diagram_leads_near_its_line() {
    let nodes: String = (0..80)
        .map(|node| format!("node{node:02} --> x\n"))
        .collect();
    for (open, close) in [("```mermaid", "```"), ("$$", "$$")] {
        let model = model(&format!("before\n\n{open}\n{nodes}{close}\n\nafter\n"));
        for width in [120, 40] {
            let layout = layout(&model, width, &placeholder_metrics(&model)).unwrap();
            for node in 0..80 {
                let locate = Locate::Span(span((node + 4, 1), (node + 4, 7)));
                let requested = viewport(0, 12, width);
                let start = start_line(&layout, &model.source_map, requested, Some(locate));
                let shown = (start..start + 12).map(|line| text_of(&model, width, line));
                let text = format!("node{node:02}");
                assert!(shown.into_iter().any(|line| line.contains(&text)), "{text}");
            }
        }
    }
}

#[test]
fn the_viewport_moves_only_when_it_has_to() {
    let text: String = (1..=50).map(|line| format!("- {line}\n")).collect();
    let model = model(&text);
    let layout = layout(&model, 40, &placeholder_metrics(&model)).unwrap();
    assert_eq!(layout.total_lines, 50);
    let start = |requested: u32, height: u32, line: Option<u32>| {
        let locate = line.map(|line| Locate::Position(position(line, 3)));
        let requested = viewport(requested, height, 40);
        start_line(&layout, &model.source_map, requested, locate)
    };
    // V-08.
    assert_eq!(start(10, 9, Some(11)), 10);
    assert_eq!(start(10, 9, Some(19)), 10);
    // One line before and one after.
    assert_eq!(start(10, 9, Some(10)), 6);
    assert_eq!(start(10, 9, Some(20)), 16);
    assert_eq!(start(10, 9, Some(1)), 0);
    assert_eq!(start(10, 9, Some(50)), 41);
    assert_eq!(start(0, 80, Some(50)), 0);
    assert_eq!(start(0, 0, Some(30)), 29);
    // V-06.
    assert_eq!(start(49, 9, None), 49);
    assert_eq!(start(50, 9, None), 41);
    assert_eq!(start(u32::MAX, 9, None), 41);
    assert_eq!(start(u32::MAX, 0, None), 50);
    assert_eq!(start(u32::MAX, 80, None), 0);
}

/// Wrapped lines make the estimate wrong, so the last lines of the screen are not good enough.
#[test]
fn a_position_in_a_diagram_with_wrapped_lines_is_on_the_screen() {
    let long = format!("  a[\"{}\"]\n", "文".repeat(50));
    let model = model(&format!(
        "```mermaid\n{}  目标\n  b\n  c\n  d\n```\n",
        long.repeat(4)
    ));
    let layout = layout(&model, 40, &placeholder_metrics(&model)).unwrap();
    let locate = Some(Locate::Span(span((6, 3), (6, 5))));
    // The last height nearly reaches the end of the document.
    for height in [9, 12, 15, layout.total_lines - 4] {
        let requested = viewport(0, height, 40);
        let start = start_line(&layout, &model.source_map, requested, locate);
        let mut shown =
            (start..layout.total_lines.min(start + height)).map(|line| text_of(&model, 40, line));
        assert!(shown.any(|line| line.contains("目标")), "{height}");
        // The same request again changes nothing.
        let requested = viewport(start, height, 40);
        let again = start_line(&layout, &model.source_map, requested, locate);
        assert_eq!(again, start);
    }
}

/// Clients highlight a hit only when they see all of it.
#[test]
fn a_wrapped_target_is_shown_with_its_last_line() {
    let model = model(&format!("{}\n", "文".repeat(200)));
    let layout = layout(&model, 40, &placeholder_metrics(&model)).unwrap();
    assert_eq!(layout.total_lines, 10);
    let start = |requested: u32, height: u32, columns: (u32, u32)| {
        let locate = Some(Locate::Span(span((1, columns.0), (1, columns.1))));
        let requested = viewport(requested, height, 40);
        start_line(&layout, &model.source_map, requested, locate)
    };
    // The third line ends with column 60.
    assert_eq!(start(0, 3, (59, 61)), 0);
    assert_eq!(start(0, 3, (60, 62)), 1);
    assert_eq!(start(0, 4, (60, 62)), 0);
    // It does not fit, so nothing is gained.
    assert_eq!(start(0, 3, (60, 150)), 0);
    assert_eq!(start(2, 1, (60, 62)), 2);
}

/// V-06.
#[test]
fn a_viewport_beyond_the_limits_is_refused() {
    let code = |height, width| {
        let checked = check_viewport(viewport(0, height, width), 500);
        checked.map_err(|report| report_to_error_info(report).code.to_string())
    };
    for (height, width) in [(0, 1), (500, 1000), (1, 80)] {
        assert_eq!(code(height, width), Ok(()));
    }
    assert_eq!(code(501, 80).unwrap_err(), "protocol.limit_exceeded");
    assert_eq!(code(1, 0).unwrap_err(), "protocol.invalid_message");
    assert_eq!(code(1, 1001).unwrap_err(), "protocol.invalid_message");
}

// Diagnostics.

/// V-14.
#[test]
fn only_built_in_tags_that_are_ignored_are_reported() {
    let found = |tags: &str| tag_conflict(&model(&format!("---\n{tags}\n---\n\ntext\n"))).unwrap();
    let conflict = found("tags: [note, design, own, guide]").unwrap();
    assert_eq!(conflict.severity, Severity::Warning);
    assert_eq!(conflict.code.as_ref(), "document.tag_conflict");
    assert!(conflict.message.contains('`'), "{}", conflict.message);
    let covered = conflict.source_span.unwrap();
    assert_eq!(covered.start(), position(1, 1));
    assert!(covered.end() >= position(3, 4));
    for tags in [
        "tags: [design, own]",
        "tags: design",
        "tags: []",
        "tags: 3",
        "title: T",
        "tags: [design, 3, guide]",
    ] {
        assert_eq!(found(tags), None, "{tags}");
    }
    assert_eq!(tag_conflict(&model("text")).unwrap(), None);
}
