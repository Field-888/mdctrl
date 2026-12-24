//! Pipeline signatures and viewport projection through the public API.

use std::sync::Arc;

use mdctrl_protocol::{
    AnchorId, DocumentFingerprint, DocumentPath, DocumentRevision, DocumentVersion, SourcePosition,
    SourceSpan, Viewport,
};
use mdctrl_render::{
    Ast, AstNode, BlockContent, BlockId, BlockKind, ByteSpan, DocBlock, DocDiagnostic, DocLayout,
    DocModel, DocModelError, LayoutError, LayoutLine, LayoutSpan, LineKind, LineRange,
    MediaMetrics, NodeAttributes, NodeKind, OutlineNode, ParseError, ParseLimits, ParseOptions,
    ParseOutput, RenderLineKind, RenderView, ResolvedStyle, Severity, SourceIndex, SourceMap,
    StyleToken, ViewError, ViewInput, build_doc_model, layout, parse, render_view,
};

fn bytes(start: u32, end: u32) -> ByteSpan {
    ByteSpan::new(start, end).unwrap()
}

fn line_span(line: u32, columns: u32) -> SourceSpan {
    SourceSpan::new(
        SourcePosition::new(line, 1).unwrap(),
        SourcePosition::new(line, columns + 1).unwrap(),
    )
    .unwrap()
}

fn node(kind: NodeKind, children: Vec<u32>) -> AstNode {
    AstNode {
        kind,
        span: bytes(0, 0),
        children,
        attributes: NodeAttributes::default(),
    }
}

fn output(source: &str, nodes: Vec<AstNode>) -> ParseOutput {
    ParseOutput {
        source_map: Arc::new(SourceMap::new(Arc::from(source)).unwrap()),
        ast: Ast { nodes, root: 0 },
        diagnostics: Vec::new(),
    }
}

fn empty_model(source: &str) -> DocModel {
    build_doc_model(output(source, vec![node(NodeKind::Document, Vec::new())])).unwrap()
}

/// `# 标题`, a blank line and `正文`, laid out by hand.
fn sample() -> (DocModel, DocLayout) {
    let mut model = empty_model("# 标题\n\n正文");
    model.outline.push(OutlineNode {
        level: 1,
        title: "标题".to_owned(),
        anchor: AnchorId::new("标题").unwrap(),
        block_id: BlockId(0),
        span: bytes(0, 8),
    });
    let diagnostic = |code: &str, span| DocDiagnostic {
        code: code.to_owned(),
        severity: Severity::Warning,
        message: String::new(),
        span,
        related: Vec::new(),
    };
    model.diagnostics = vec![
        diagnostic("test.body", Some(bytes(10, 16))),
        diagnostic("test.document", None),
    ];
    let line = |block, kind, text: &str, token, span| LayoutLine {
        block_id: BlockId(block),
        kind,
        display_width: 4,
        source_span: span,
        spans: vec![LayoutSpan {
            text: text.to_owned(),
            display_width: 4,
            style: ResolvedStyle {
                token,
                emphasis: false,
                strong: false,
                strikethrough: false,
                code: false,
            },
            link: None,
            source_span: span,
        }],
    };
    let spans = [Some(line_span(1, 4)), None, Some(line_span(3, 2))];
    let range = |start| {
        Some(LineRange {
            start,
            end: start + 1,
        })
    };
    let layout = DocLayout {
        width: 20,
        lines: vec![
            line(0, LineKind::Text, "标题", StyleToken::Heading(1), spans[0]),
            line(0, LineKind::Blank, "x", StyleToken::Text, spans[1]),
            line(1, LineKind::Text, "正文", StyleToken::Text, spans[2]),
        ],
        total_lines: 3,
        diagnostics: Vec::new(),
        source_index: SourceIndex {
            line_starts: spans
                .iter()
                .map(|span| span.map(SourceSpan::start))
                .collect(),
            line_spans: spans.to_vec(),
            span_lines: vec![range(0), None, range(2)],
        },
    };
    (model, layout)
}

fn view(viewport: Viewport) -> Result<RenderView, ViewError> {
    let (model, layout) = sample();
    render_view(ViewInput {
        document: DocumentPath::new("a.md").unwrap(),
        version: DocumentVersion {
            fingerprint: DocumentFingerprint::new("f").unwrap(),
            revision: DocumentRevision(1),
        },
        viewport,
        doc_model: &model,
        layout: &layout,
    })
}

fn viewport(start_line: u32, height: u32, width: u32) -> Viewport {
    Viewport {
        start_line,
        height,
        width,
    }
}

#[test]
fn size_is_checked_before_parsing_and_normal_markdown_parses() {
    let options = ParseOptions {
        limits: ParseLimits {
            max_source_bytes: 3,
            ..ParseLimits::default()
        },
        ..ParseOptions::default()
    };
    assert_eq!(
        parse(Arc::from("abcd"), &options),
        Err(ParseError::InputTooLarge { size: 4, limit: 3 })
    );
    let parsed = parse(Arc::from("abc"), &options).unwrap();
    assert_eq!(
        parsed.ast.nodes[parsed.ast.root as usize].kind,
        NodeKind::Document
    );
    assert!(!parsed.ast.nodes.is_empty());
}

#[test]
fn invalid_ast_is_rejected_instead_of_dropped() {
    let nodes = vec![
        node(NodeKind::Document, vec![1]),
        node(NodeKind::Text, Vec::new()),
    ];
    assert_eq!(
        build_doc_model(output("a", nodes)),
        Err(DocModelError::InvalidAstNode { node: 1 })
    );

    let mut model = empty_model("a\nb");
    let metrics = MediaMetrics::default();
    assert_eq!(layout(&model, 0, &metrics), Err(LayoutError::ZeroWidth));
    assert_eq!(
        layout(&model, 80, &metrics)
            .unwrap()
            .source_index
            .span_lines
            .len(),
        2
    );
    model.blocks.push(DocBlock {
        id: BlockId(0),
        span: bytes(0, 1),
        kind: BlockKind::Rule,
        content: BlockContent::Inlines(Vec::new()),
    });
    assert_eq!(
        layout(&model, 80, &metrics),
        Err(LayoutError::InvalidBlockTree { block: BlockId(0) })
    );
}

#[test]
fn viewport_selects_lines_anchors_and_diagnostics() {
    let codes = |view: &RenderView| -> Vec<String> {
        view.diagnostics
            .iter()
            .map(|item| item.code.clone())
            .collect()
    };
    let top = view(viewport(0, 2, 20)).unwrap();
    assert_eq!((top.lines.len(), top.total_lines), (2, 3));
    assert_eq!(top.lines[0].spans[0].anchor, AnchorId::new("标题").ok());
    let blank = &top.lines[1];
    assert_eq!((blank.kind, blank.display_width), (RenderLineKind::Text, 0));
    assert!(blank.spans.is_empty());
    assert_eq!(codes(&top), ["test.document"]);

    let rest = view(viewport(2, u32::MAX, 20)).unwrap();
    assert_eq!(rest.lines.len(), 1);
    assert_eq!(rest.lines[0].spans[0].anchor, None);
    assert_eq!(codes(&rest), ["test.body"]);

    assert!(view(viewport(9, 5, 20)).unwrap().lines.is_empty());
    assert_eq!(view(viewport(0, 1, 0)), Err(ViewError::InvalidViewport));
    assert_eq!(view(viewport(0, 1, 21)), Err(ViewError::WidthMismatch));
}

#[test]
fn source_index_finds_lines_in_both_directions() {
    let index = sample().1.source_index;
    let position = |line, column| SourcePosition::new(line, column).unwrap();
    assert_eq!(index.line_for_source(position(1, 3)), Some(0));
    assert_eq!(
        index.line_for_source(position(1, 5)),
        None,
        "ends are exclusive"
    );
    assert_eq!(index.source_range_for_line(2), Some(line_span(3, 2)));
    assert_eq!(index.source_range_for_line(1), None);
    let lines = |start, end| index.lines_for_source(SourceSpan::new(start, end).unwrap());
    let range = |start, end| Some(LineRange { start, end });
    assert_eq!(lines(position(1, 1), position(3, 2)), range(0, 3));
    assert_eq!(lines(position(1, 1), position(3, 1)), range(0, 1));
    assert_eq!(lines(position(2, 1), position(3, 1)), None);
    assert_eq!(lines(position(3, 1), position(3, 1)), range(2, 3));
}
