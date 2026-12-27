//! Viewport projection coverage through the public API.

use std::sync::Arc;

use mdctrl_protocol::{
    AnchorId, DocumentFingerprint, DocumentPath, DocumentRevision, DocumentVersion, SourcePosition,
    SourceSpan, Viewport,
};
use mdctrl_render::{
    BlockId, ByteSpan, DocDiagnostic, DocLayout, DocModel, LayoutDiagnostic, LayoutError,
    LayoutLine, LayoutSpan, LineKind, LineRange, LinkId, MediaMetrics, OutlineNode, ParseOptions,
    RenderLineKind, RenderStyle, RenderView, ResolvedStyle, Severity, SourceIndex, StyleToken,
    ViewError, ViewInput, build_doc_model, layout as run_layout, parse, render_view,
};

fn build_model(source: &str) -> DocModel {
    let parsed = parse(Arc::from(source), &ParseOptions::default()).unwrap();
    build_doc_model(parsed).unwrap()
}

fn document() -> DocumentPath {
    DocumentPath::new("doc.md").unwrap()
}

fn version() -> DocumentVersion {
    DocumentVersion {
        fingerprint: DocumentFingerprint::new("f").unwrap(),
        revision: DocumentRevision(7),
    }
}

fn viewport(start_line: u32, height: u32, width: u32) -> Viewport {
    Viewport {
        start_line,
        height,
        width,
    }
}

fn project(
    model: &DocModel,
    layout: &DocLayout,
    viewport: Viewport,
) -> Result<RenderView, ViewError> {
    render_view(ViewInput {
        document: document(),
        version: version(),
        viewport,
        doc_model: model,
        layout,
    })
}

fn bytes(start: u32, end: u32) -> ByteSpan {
    ByteSpan::new(start, end).unwrap()
}

fn source_span(start_line: u32, start_column: u32, end_line: u32, end_column: u32) -> SourceSpan {
    SourceSpan::new(
        SourcePosition::new(start_line, start_column).unwrap(),
        SourcePosition::new(end_line, end_column).unwrap(),
    )
    .unwrap()
}

fn base_style(token: StyleToken) -> ResolvedStyle {
    ResolvedStyle {
        token,
        emphasis: false,
        strong: false,
        strikethrough: false,
        code: false,
    }
}

fn text_span(
    text: &str,
    width: u32,
    style: ResolvedStyle,
    link: Option<LinkId>,
    span: Option<SourceSpan>,
) -> LayoutSpan {
    LayoutSpan {
        text: text.to_owned(),
        display_width: width,
        style,
        link,
        source_span: span,
    }
}

fn text_line(
    block_id: BlockId,
    kind: LineKind,
    width: u32,
    span: Option<SourceSpan>,
    spans: Vec<LayoutSpan>,
) -> LayoutLine {
    LayoutLine {
        block_id,
        kind,
        display_width: width,
        source_span: span,
        spans,
    }
}

fn empty_source_index(fill: usize) -> SourceIndex {
    SourceIndex {
        line_starts: vec![None; fill],
        line_spans: vec![None; fill],
        span_lines: Vec::new(),
    }
}

#[test]
fn width_errors_are_checked_in_contract_order() {
    let model = build_model("# 标题\n");
    assert_eq!(
        run_layout(&model, 0, &MediaMetrics::default()),
        Err(LayoutError::ZeroWidth)
    );
    let layout = run_layout(&model, 20, &MediaMetrics::default()).unwrap();

    assert_eq!(
        project(&model, &layout, viewport(0, 1, 0)),
        Err(ViewError::InvalidViewport)
    );
    assert_eq!(
        project(&model, &layout, viewport(0, 1, 21)),
        Err(ViewError::WidthMismatch)
    );

    let zero_layout = DocLayout {
        width: 0,
        lines: Vec::new(),
        total_lines: 0,
        diagnostics: Vec::new(),
        source_index: empty_source_index(0),
    };
    assert_eq!(
        project(&model, &zero_layout, viewport(0, 1, 0)),
        Err(ViewError::InvalidViewport)
    );
    assert_eq!(
        project(&model, &zero_layout, viewport(0, 1, 1)),
        Err(ViewError::WidthMismatch)
    );
}

#[test]
fn slicing_handles_bounds_zero_height_and_overflow() {
    let model = build_model("正文\n");
    let block_id = BlockId(0);
    let spans: Vec<Option<SourceSpan>> = (0..5)
        .map(|line| Some(source_span(line + 1, 1, line + 1, 2)))
        .collect();
    let lines = (0..5)
        .map(|index| {
            text_line(
                block_id,
                LineKind::Text,
                1,
                spans[index],
                vec![text_span(
                    &index.to_string(),
                    1,
                    base_style(StyleToken::Text),
                    None,
                    spans[index],
                )],
            )
        })
        .collect::<Vec<_>>();
    let layout = DocLayout {
        width: 10,
        lines,
        total_lines: 5,
        diagnostics: Vec::new(),
        source_index: SourceIndex {
            line_starts: spans
                .iter()
                .map(|span| span.map(SourceSpan::start))
                .collect(),
            line_spans: spans,
            span_lines: vec![None; 6],
        },
    };
    let layout_before = layout.clone();

    let top = project(&model, &layout, viewport(0, 2, 10)).unwrap();
    assert_eq!(top.document, document());
    assert_eq!(top.version, version());
    assert_eq!(top.viewport, viewport(0, 2, 10));
    assert_eq!(top.total_lines, 5);
    assert_eq!(
        top.lines
            .iter()
            .map(|line| line.spans[0].text.as_str())
            .collect::<Vec<_>>(),
        ["0", "1"]
    );

    let middle = project(&model, &layout, viewport(2, 2, 10)).unwrap();
    assert_eq!(
        middle
            .lines
            .iter()
            .map(|line| line.spans[0].text.as_str())
            .collect::<Vec<_>>(),
        ["2", "3"]
    );

    let tail = project(&model, &layout, viewport(4, 99, 10)).unwrap();
    assert_eq!(tail.lines.len(), 1);
    assert_eq!(tail.lines[0].spans[0].text, "4");

    for start in [5, 9, u32::MAX] {
        let empty = project(&model, &layout, viewport(start, 2, 10)).unwrap();
        assert!(empty.lines.is_empty());
        assert_eq!(empty.total_lines, 5);
    }
    for start in [0, 2, 5] {
        let empty = project(&model, &layout, viewport(start, 0, 10)).unwrap();
        assert!(empty.lines.is_empty());
        assert_eq!(empty.total_lines, 5);
    }
    let saturated = project(&model, &layout, viewport(u32::MAX, u32::MAX, 10)).unwrap();
    assert!(saturated.lines.is_empty());
    assert_eq!(layout, layout_before);
}

#[test]
fn lines_and_spans_are_projected_without_rewriting_layout_data() {
    let model = build_model("# 标题\n\n正文\n");
    let outline = &model.outline[0];
    let heading_block = outline.block_id;
    let body_block = model
        .blocks
        .iter()
        .find(|block| block.id != heading_block)
        .unwrap()
        .id;
    let anchor = outline.anchor.clone();
    let heading_source = source_span(1, 3, 1, 5);
    let body_source = source_span(3, 1, 3, 3);
    let blank_source = source_span(3, 2, 3, 3);
    let mut heading_style = base_style(StyleToken::Heading(2));
    heading_style.emphasis = true;
    heading_style.strong = true;
    heading_style.strikethrough = true;
    heading_style.code = true;
    let mut table_style = base_style(StyleToken::TableHeader);
    table_style.strong = true;

    let layout = DocLayout {
        width: 20,
        lines: vec![
            text_line(
                heading_block,
                LineKind::Text,
                10,
                Some(heading_source),
                vec![
                    text_span(
                        "标题",
                        4,
                        heading_style,
                        Some(LinkId(0)),
                        Some(heading_source),
                    ),
                    text_span("附", 2, base_style(StyleToken::Text), None, None),
                ],
            ),
            text_line(
                body_block,
                LineKind::Text,
                3,
                Some(body_source),
                vec![text_span(
                    "伪标",
                    3,
                    base_style(StyleToken::Heading(1)),
                    None,
                    Some(body_source),
                )],
            ),
            text_line(
                body_block,
                LineKind::Code,
                4,
                Some(body_source),
                vec![text_span(
                    "code",
                    4,
                    base_style(StyleToken::Code),
                    None,
                    Some(body_source),
                )],
            ),
            text_line(
                body_block,
                LineKind::TableRow,
                5,
                Some(body_source),
                vec![text_span(
                    "a | b",
                    5,
                    table_style,
                    Some(LinkId(9)),
                    Some(body_source),
                )],
            ),
            text_line(
                body_block,
                LineKind::Rule,
                20,
                None,
                vec![text_span(
                    &"─".repeat(20),
                    20,
                    base_style(StyleToken::Muted),
                    None,
                    None,
                )],
            ),
            text_line(
                body_block,
                LineKind::Blank,
                5,
                Some(blank_source),
                vec![text_span(
                    "ignored",
                    7,
                    base_style(StyleToken::Text),
                    None,
                    Some(blank_source),
                )],
            ),
        ],
        total_lines: 6,
        diagnostics: Vec::new(),
        source_index: empty_source_index(6),
    };

    let view = project(&model, &layout, viewport(0, 10, 20)).unwrap();
    assert_eq!(view.lines.len(), 6);
    for (render, layout_line) in view.lines.iter().zip(&layout.lines) {
        assert_eq!(render.block_id, layout_line.block_id);
        assert_eq!(render.source_span, layout_line.source_span);
        if layout_line.kind == LineKind::Blank {
            assert_eq!(render.kind, RenderLineKind::Text);
            assert_eq!(render.display_width, 0);
            assert!(render.spans.is_empty());
            continue;
        }
        assert_eq!(render.display_width, layout_line.display_width);
        assert_eq!(render.spans.len(), layout_line.spans.len());
        for (render_span, layout_span) in render.spans.iter().zip(&layout_line.spans) {
            assert_eq!(render_span.text, layout_span.text);
            assert_eq!(render_span.display_width, layout_span.display_width);
            assert_eq!(render_span.link, layout_span.link);
            assert_eq!(render_span.source_span, layout_span.source_span);
            assert_eq!(
                render_span.style,
                RenderStyle {
                    token: layout_span.style.token,
                    emphasis: layout_span.style.emphasis,
                    strong: layout_span.style.strong,
                    strikethrough: layout_span.style.strikethrough,
                    code: layout_span.style.code,
                }
            );
        }
    }

    let heading = &view.lines[0];
    assert_eq!(heading.kind, RenderLineKind::Text);
    assert_eq!(heading.display_width, 10);
    assert_eq!(heading.spans[0].anchor.as_ref(), Some(&anchor));
    assert_eq!(heading.spans[1].anchor, None);
    assert_eq!(
        heading.spans[0].style,
        RenderStyle {
            token: StyleToken::Heading(2),
            emphasis: true,
            strong: true,
            strikethrough: true,
            code: true,
        }
    );
    assert_eq!(view.lines[1].spans[0].anchor, None);
    assert_eq!(view.lines[2].kind, RenderLineKind::Code);
    assert_eq!(view.lines[3].kind, RenderLineKind::TableRow);
    assert_eq!(view.lines[3].spans[0].link, Some(LinkId(9)));
    assert_eq!(view.lines[4].kind, RenderLineKind::Rule);
    assert_eq!(view.lines[5].kind, RenderLineKind::Text);
}

#[test]
fn heading_anchors_cover_heading_content_and_exclude_decorations() {
    let source = "# 标题标题标题标题 *强调* `代码` [链接](url)\n\n正文\n";
    let model = build_model(source);
    let layout = run_layout(&model, 8, &MediaMetrics::default()).unwrap();
    let anchor = model.outline[0].anchor.clone();
    let heading_block = model.outline[0].block_id;
    let body_block = model
        .outline
        .first()
        .and_then(|_| model.blocks.iter().find(|block| block.id != heading_block))
        .unwrap()
        .id;

    let view = project(&model, &layout, viewport(0, u32::MAX, 8)).unwrap();
    let heading_lines: Vec<_> = view
        .lines
        .iter()
        .filter(|line| line.block_id == heading_block && !line.spans.is_empty())
        .collect();
    assert!(heading_lines.len() >= 2);
    for line in &heading_lines {
        assert!(
            line.spans
                .iter()
                .all(|span| span.anchor.as_ref() == Some(&anchor))
        );
    }
    for line in view.lines.iter().filter(|line| line.block_id == body_block) {
        assert!(line.spans.iter().all(|span| span.anchor.is_none()));
    }

    let html_heading = build_model("# <span>标题</span>\n");
    let anchor = html_heading.outline[0].anchor.clone();
    let heading_block = html_heading.outline[0].block_id;
    let html_layout = run_layout(&html_heading, 40, &MediaMetrics::default()).unwrap();
    let view = project(&html_heading, &html_layout, viewport(0, 10, 40)).unwrap();
    let heading_spans: Vec<_> = view
        .lines
        .iter()
        .filter(|line| line.block_id == heading_block)
        .flat_map(|line| line.spans.iter())
        .collect();
    assert!(
        heading_spans
            .iter()
            .any(|span| !matches!(span.style.token, StyleToken::Heading(_))
                && span.source_span.is_some())
    );
    assert!(
        heading_spans
            .iter()
            .filter(|span| span.source_span.is_some())
            .all(|span| span.anchor.as_ref() == Some(&anchor))
    );

    let quoted_heading = build_model("> # 标题\n");
    let anchor = quoted_heading.outline[0].anchor.clone();
    let heading_block = quoted_heading.outline[0].block_id;
    let quoted_layout = run_layout(&quoted_heading, 40, &MediaMetrics::default()).unwrap();
    let view = project(&quoted_heading, &quoted_layout, viewport(0, 10, 40)).unwrap();
    let heading_spans: Vec<_> = view
        .lines
        .iter()
        .filter(|line| line.block_id == heading_block)
        .flat_map(|line| line.spans.iter())
        .collect();
    assert!(
        heading_spans
            .iter()
            .any(|span| span.style.token == StyleToken::Quote && span.source_span.is_none())
    );
    assert!(
        heading_spans
            .iter()
            .any(|span| span.source_span.is_some() && span.anchor.as_ref() == Some(&anchor))
    );
    assert!(
        heading_spans
            .iter()
            .any(|span| span.source_span.is_none() && span.anchor.is_none())
    );
}

#[test]
fn diagnostics_are_filtered_by_visible_lines_and_document_start() {
    let mut model = build_model("skip\na\nb\n");
    let layout = DocLayout {
        width: 10,
        lines: vec![
            text_line(
                BlockId(0),
                LineKind::Text,
                1,
                Some(source_span(2, 1, 2, 2)),
                vec![text_span(
                    "a",
                    1,
                    base_style(StyleToken::Text),
                    None,
                    Some(source_span(2, 1, 2, 2)),
                )],
            ),
            text_line(
                BlockId(0),
                LineKind::Text,
                1,
                Some(source_span(3, 1, 3, 2)),
                vec![text_span(
                    "b",
                    1,
                    base_style(StyleToken::Text),
                    None,
                    Some(source_span(3, 1, 3, 2)),
                )],
            ),
        ],
        total_lines: 2,
        diagnostics: vec![
            LayoutDiagnostic {
                code: "layout.document".to_owned(),
                severity: Severity::Warning,
                message: "layout document".to_owned(),
                span: None,
                related: vec![source_span(2, 1, 2, 2)],
            },
            LayoutDiagnostic {
                code: "layout.line2".to_owned(),
                severity: Severity::Error,
                message: "layout line 2".to_owned(),
                span: Some(source_span(2, 1, 2, 2)),
                related: vec![source_span(3, 1, 3, 2)],
            },
            LayoutDiagnostic {
                code: "layout.line3".to_owned(),
                severity: Severity::Info,
                message: "layout line 3".to_owned(),
                span: Some(source_span(3, 1, 3, 2)),
                related: Vec::new(),
            },
            LayoutDiagnostic {
                code: "layout.unmapped".to_owned(),
                severity: Severity::Warning,
                message: "layout unmapped".to_owned(),
                span: Some(source_span(1, 1, 1, 5)),
                related: Vec::new(),
            },
        ],
        source_index: SourceIndex {
            line_starts: vec![
                Some(SourcePosition::new(2, 1).unwrap()),
                Some(SourcePosition::new(3, 1).unwrap()),
            ],
            line_spans: vec![Some(source_span(2, 1, 2, 2)), Some(source_span(3, 1, 3, 2))],
            span_lines: vec![
                None,
                Some(LineRange { start: 0, end: 1 }),
                Some(LineRange { start: 1, end: 2 }),
                None,
            ],
        },
    };
    let diagnostic = |severity, code: &str, message: &str, span, related| DocDiagnostic {
        severity,
        code: code.to_owned(),
        message: message.to_owned(),
        span,
        related,
    };
    model.diagnostics = vec![
        diagnostic(
            Severity::Error,
            "model.document",
            "model document",
            None,
            Vec::new(),
        ),
        diagnostic(
            Severity::Warning,
            "model.line2",
            "model line 2",
            Some(bytes(5, 6)),
            vec![bytes(7, 8), bytes(100, 101)],
        ),
        diagnostic(
            Severity::Info,
            "model.line3",
            "model line 3",
            Some(bytes(7, 8)),
            Vec::new(),
        ),
        diagnostic(
            Severity::Warning,
            "model.invalid",
            "model invalid",
            Some(bytes(100, 101)),
            vec![bytes(100, 101)],
        ),
        diagnostic(
            Severity::Warning,
            "model.unmapped",
            "model unmapped",
            Some(bytes(0, 4)),
            Vec::new(),
        ),
    ];

    let top = project(&model, &layout, viewport(0, 1, 10)).unwrap();
    let codes = |view: &RenderView| -> Vec<String> {
        view.diagnostics
            .iter()
            .map(|item| item.code.clone())
            .collect()
    };
    assert_eq!(
        codes(&top),
        [
            "model.document",
            "model.line2",
            "model.invalid",
            "model.unmapped",
            "layout.document",
            "layout.line2",
            "layout.unmapped",
        ]
    );
    let model_line2 = top
        .diagnostics
        .iter()
        .find(|item| item.code == "model.line2")
        .unwrap();
    assert_eq!(model_line2.severity, Severity::Warning);
    assert_eq!(model_line2.message, "model line 2");
    assert_eq!(model_line2.source_span, Some(source_span(2, 1, 2, 2)));
    assert_eq!(model_line2.related, [source_span(3, 1, 3, 2)]);
    let model_invalid = top
        .diagnostics
        .iter()
        .find(|item| item.code == "model.invalid")
        .unwrap();
    assert_eq!(model_invalid.source_span, None);
    assert!(model_invalid.related.is_empty());
    let layout_document = top
        .diagnostics
        .iter()
        .find(|item| item.code == "layout.document")
        .unwrap();
    assert_eq!(layout_document.severity, Severity::Warning);
    assert_eq!(layout_document.related, [source_span(2, 1, 2, 2)]);
    let layout_line2 = top
        .diagnostics
        .iter()
        .find(|item| item.code == "layout.line2")
        .unwrap();
    assert_eq!(layout_line2.severity, Severity::Error);
    assert_eq!(layout_line2.message, "layout line 2");
    assert_eq!(layout_line2.related, [source_span(3, 1, 3, 2)]);

    let second = project(&model, &layout, viewport(1, 1, 10)).unwrap();
    assert_eq!(codes(&second), ["model.line3", "layout.line3"]);

    let zero_height = project(&model, &layout, viewport(0, 0, 10)).unwrap();
    assert!(zero_height.lines.is_empty());
    assert_eq!(
        codes(&zero_height),
        [
            "model.document",
            "model.invalid",
            "model.unmapped",
            "layout.document",
            "layout.unmapped",
        ]
    );

    let beyond = project(&model, &layout, viewport(2, 1, 10)).unwrap();
    assert!(beyond.lines.is_empty());
    assert!(beyond.diagnostics.is_empty());

    let all = project(&model, &layout, viewport(0, 10, 10)).unwrap();
    assert_eq!(
        codes(&all),
        [
            "model.document",
            "model.line2",
            "model.line3",
            "model.invalid",
            "model.unmapped",
            "layout.document",
            "layout.line2",
            "layout.line3",
            "layout.unmapped",
        ]
    );
}

#[test]
fn real_pipeline_projection_covers_line_kinds_and_is_deterministic() {
    let source = "# 标题\n\n正文 *强调* **加粗** ~~删除~~ `代码` [链接](url)\n\n- 列表项\n\n```rust\nlet value = \"中文\";\n```\n\n| 名称 | 数值 |\n|---|---|\n| 中文 | 123 |\n\n---\n";
    let mut model = build_model(source);
    let mut layout = run_layout(&model, 20, &MediaMetrics::default()).unwrap();
    layout.diagnostics.push(LayoutDiagnostic {
        code: "layout.test".to_owned(),
        severity: Severity::Warning,
        message: "layout test".to_owned(),
        span: None,
        related: Vec::new(),
    });
    model_diagnostic_fixture(&mut model);
    let model_before = model.clone();
    let layout_before = layout.clone();

    let request = viewport(0, u32::MAX, 20);
    let first = project(&model, &layout, request).unwrap();
    let second = project(&model, &layout, request).unwrap();
    assert_eq!(first, second);
    assert_eq!(model, model_before);
    assert_eq!(layout, layout_before);

    assert_eq!(first.document, document());
    assert_eq!(first.version, version());
    assert_eq!(first.viewport, request);
    assert_eq!(first.total_lines, layout.total_lines);
    assert_eq!(first.lines.len(), layout.lines.len());
    assert!(
        first
            .diagnostics
            .iter()
            .any(|item| item.code == "layout.test")
    );
    assert!(
        first
            .diagnostics
            .iter()
            .any(|item| item.code == "doc_model.test")
    );
    assert!(
        first
            .lines
            .iter()
            .all(|line| line.kind != RenderLineKind::Media)
    );
    assert!(
        first
            .lines
            .iter()
            .any(|line| line.kind == RenderLineKind::Code)
    );
    assert!(
        first
            .lines
            .iter()
            .any(|line| line.kind == RenderLineKind::TableRow)
    );
    assert!(
        first
            .lines
            .iter()
            .any(|line| line.kind == RenderLineKind::Rule)
    );
    assert!(
        first
            .lines
            .iter()
            .any(|line| line.kind == RenderLineKind::Text
                && line.display_width == 0
                && line.spans.is_empty())
    );
    for (render, layout_line) in first.lines.iter().zip(&layout.lines) {
        assert_eq!(render.block_id, layout_line.block_id);
        assert_eq!(render.display_width, layout_line.display_width);
        assert_eq!(render.source_span, layout_line.source_span);
    }

    for start in 0..=layout.total_lines.saturating_add(2) {
        for height in [0, 1, 2, 5, u32::MAX] {
            let request = viewport(start, height, 20);
            let projected = project(&model, &layout, request).unwrap();
            assert_eq!(projected, project(&model, &layout, request).unwrap());
            assert_eq!(projected.total_lines, layout.total_lines);
            let expected_start = start.min(layout.total_lines) as usize;
            let expected_end = start.saturating_add(height).min(layout.total_lines) as usize;
            assert_eq!(
                projected.lines.len(),
                expected_end.saturating_sub(expected_start)
            );
            for (render, layout_line) in projected
                .lines
                .iter()
                .zip(&layout.lines[expected_start..expected_end])
            {
                assert_eq!(render.block_id, layout_line.block_id);
                assert_eq!(render.display_width, layout_line.display_width);
                assert_eq!(render.source_span, layout_line.source_span);
                if layout_line.kind == LineKind::Blank {
                    assert_eq!(render.kind, RenderLineKind::Text);
                    assert!(render.spans.is_empty());
                } else {
                    assert_eq!(render.spans.len(), layout_line.spans.len());
                    for (span, layout_span) in render.spans.iter().zip(&layout_line.spans) {
                        assert_eq!(span.text, layout_span.text);
                        assert_eq!(span.display_width, layout_span.display_width);
                        assert_eq!(span.link, layout_span.link);
                        assert_eq!(span.source_span, layout_span.source_span);
                    }
                }
            }
        }
    }
    assert_eq!(model, model_before);
    assert_eq!(layout, layout_before);

    fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<RenderView>();
    assert_send_sync::<mdctrl_render::RenderLine>();
    assert_send_sync::<mdctrl_render::RenderSpan>();
    assert_send_sync::<mdctrl_render::RenderDiagnostic>();
    assert_send_sync::<ViewInput<'_>>();
    assert_send_sync::<OutlineNode>();
    assert_send_sync::<AnchorId>();
}

fn model_diagnostic_fixture(model: &mut DocModel) {
    model.diagnostics.push(DocDiagnostic {
        code: "doc_model.test".to_owned(),
        severity: Severity::Warning,
        message: "doc model test".to_owned(),
        span: None,
        related: Vec::new(),
    });
}
