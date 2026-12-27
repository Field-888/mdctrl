//! Parser coverage through the public API.

use std::sync::Arc;

use mdctrl_render::parse::{FrontmatterFormat, LinkTarget, ParseDiagnostic};
use mdctrl_render::{
    ByteSpan, ExtensionSet, NodeKind, ParseError, ParseLimits, ParseOptions, ParseOutput, Severity,
    parse,
};

fn options() -> ParseOptions {
    ParseOptions::default()
}

fn parse_ok(source: &str, options: &ParseOptions) -> ParseOutput {
    parse(Arc::from(source), options).unwrap()
}

fn bytes(start: u32, end: u32) -> ByteSpan {
    ByteSpan::new(start, end).unwrap()
}

fn raw(output: &ParseOutput, span: ByteSpan) -> &str {
    output.source_map.slice(span).expect("valid source span")
}

fn find(output: &ParseOutput, kind: NodeKind) -> Vec<&mdctrl_render::AstNode> {
    output
        .ast
        .nodes
        .iter()
        .filter(|node| node.kind == kind)
        .collect()
}

fn codes(output: &ParseOutput) -> Vec<&str> {
    output
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.as_str())
        .collect()
}

fn diagnostic<'a>(output: &'a ParseOutput, code: &str) -> &'a ParseDiagnostic {
    output
        .diagnostics
        .iter()
        .find(|diagnostic| diagnostic.code == code)
        .unwrap_or_else(|| panic!("missing diagnostic {code}: {:?}", output.diagnostics))
}

#[test]
fn commonmark_blocks_and_inlines_map_to_render_ast() {
    let source = "# 标题\n\n正文 *强调* **加粗** `代码`\n\n> 引用\n\n---\n\n[链接](目标 \"标题\") ![替代](图.png \"说明\")\n\n<div>\n块\n</div>\n\n行内 <span>内容</span>\n";
    let output = parse_ok(source, &options());
    let kinds: Vec<NodeKind> = output.ast.nodes.iter().map(|node| node.kind).collect();
    for expected in [
        NodeKind::Document,
        NodeKind::Heading,
        NodeKind::Paragraph,
        NodeKind::Emphasis,
        NodeKind::Strong,
        NodeKind::Code,
        NodeKind::BlockQuote,
        NodeKind::ThematicBreak,
        NodeKind::Link,
        NodeKind::Image,
        NodeKind::HtmlBlock,
        NodeKind::HtmlInline,
    ] {
        assert!(kinds.contains(&expected), "missing {expected:?}: {kinds:?}");
    }
    let heading = find(&output, NodeKind::Heading)[0];
    assert_eq!(heading.attributes.level, Some(1));
    assert_eq!(raw(&output, heading.span), "# 标题");
    let code = find(&output, NodeKind::Code)[0];
    let code_attrs = code.attributes.code.as_ref().unwrap();
    assert_eq!(raw(&output, code_attrs.content), "代码");
    assert!(!code_attrs.fenced && code_attrs.info.is_none());

    let link = find(&output, NodeKind::Link)[0];
    let link_attrs = link.attributes.link.as_ref().unwrap();
    let LinkTarget::Inline { target, title } = &link_attrs.target else {
        panic!("expected inline link")
    };
    assert_eq!(raw(&output, *target), "目标");
    assert_eq!(raw(&output, title.unwrap()), "标题");

    let image = find(&output, NodeKind::Image)[0];
    let image_attrs = image.attributes.link.as_ref().unwrap();
    assert_eq!(raw(&output, image_attrs.alt.unwrap()), "替代");
    let LinkTarget::Inline { target, title } = &image_attrs.target else {
        panic!("expected inline image")
    };
    assert_eq!(raw(&output, *target), "图.png");
    assert_eq!(raw(&output, title.unwrap()), "说明");

    let html_block = find(&output, NodeKind::HtmlBlock)[0];
    assert_eq!(raw(&output, html_block.span), "<div>\n块\n</div>");
    let html_inline = find(&output, NodeKind::HtmlInline);
    assert_eq!(html_inline.len(), 2);
    assert_eq!(raw(&output, html_inline[0].span), "<span>");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn code_blocks_track_fences_indentation_and_info() {
    let source = "```rust extra\nfn main() {}\n```\n\n    indented\n    line\n";
    let output = parse_ok(source, &options());
    let blocks = find(&output, NodeKind::CodeBlock);
    assert_eq!(blocks.len(), 2);
    let fenced = blocks[0].attributes.code.as_ref().unwrap();
    assert!(fenced.fenced);
    assert_eq!(raw(&output, fenced.info.unwrap()), "rust extra");
    assert_eq!(raw(&output, fenced.content), "fn main() {}\n");
    assert_eq!(
        raw(&output, blocks[0].span),
        "```rust extra\nfn main() {}\n```"
    );

    let indented = blocks[1].attributes.code.as_ref().unwrap();
    assert!(!indented.fenced && indented.info.is_none());
    assert_eq!(raw(&output, indented.content), "indented\n    line");
}

#[test]
fn gfm_tables_tasks_strike_autolinks_and_footnotes() {
    let source = "| 左 | 中 | 右 |\n|:--|:-:|--:|\n| 1 | 2 | 3 |\n\n- [x] 完成\n- [ ] 未完成\n\n~~删除~~ https://example.com <https://x.test>\n\n脚注[^a]\n\n[^a]: 说明\n";
    let output = parse_ok(source, &options());

    let table = find(&output, NodeKind::Table)[0];
    let table_attrs = table.attributes.table.as_ref().unwrap();
    assert_eq!(table_attrs.alignments.len(), 3);
    assert_eq!(
        table_attrs.alignments[0],
        mdctrl_render::TableAlignment::Left
    );
    assert_eq!(
        table_attrs.alignments[1],
        mdctrl_render::TableAlignment::Center
    );
    assert_eq!(
        table_attrs.alignments[2],
        mdctrl_render::TableAlignment::Right
    );
    assert_eq!(find(&output, NodeKind::TableRow).len(), 2);
    assert_eq!(find(&output, NodeKind::TableCell).len(), 6);

    let items = find(&output, NodeKind::ListItem);
    assert_eq!(items.len(), 2);
    assert_eq!(items[0].attributes.task, Some(true));
    assert_eq!(items[1].attributes.task, Some(false));
    let list = find(&output, NodeKind::List)[0];
    let list_attrs = list.attributes.list.as_ref().unwrap();
    assert!(!list_attrs.ordered && list_attrs.tight);

    assert_eq!(find(&output, NodeKind::Strikethrough).len(), 1);
    let autolinks = find(&output, NodeKind::Autolink);
    assert_eq!(autolinks.len(), 2);
    let link_attrs = autolinks[0].attributes.link.as_ref().unwrap();
    let LinkTarget::Inline { target, .. } = &link_attrs.target else {
        panic!("autolink target")
    };
    assert_eq!(raw(&output, *target), "https://example.com");
    let second_attrs = autolinks[1].attributes.link.as_ref().unwrap();
    let LinkTarget::Inline { target, .. } = &second_attrs.target else {
        panic!("angle autolink target")
    };
    assert_eq!(raw(&output, *target), "https://x.test");

    let definition = find(&output, NodeKind::FootnoteDefinition)[0];
    let label = definition.attributes.footnote_label.unwrap();
    assert_eq!(raw(&output, label), "a");
    let reference = find(&output, NodeKind::FootnoteReference)[0];
    assert_eq!(
        raw(&output, reference.attributes.footnote_label.unwrap()),
        "a"
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn frontmatter_supports_yaml_and_toml() {
    for (source, format) in [
        ("---\ntitle: x\n---\n\n正文\n", FrontmatterFormat::Yaml),
        ("+++\ntitle = 'x'\n+++\n\n正文\n", FrontmatterFormat::Toml),
    ] {
        let output = parse_ok(source, &options());
        let frontmatter = find(&output, NodeKind::Frontmatter)[0];
        let attrs = frontmatter.attributes.frontmatter.as_ref().unwrap();
        assert_eq!(attrs.format, format);
        let expected = if format == FrontmatterFormat::Yaml {
            "title: x\n"
        } else {
            "title = 'x'\n"
        };
        assert_eq!(raw(&output, attrs.content), expected);
        assert!(
            raw(&output, frontmatter.span).starts_with(if format == FrontmatterFormat::Yaml {
                "---"
            } else {
                "+++"
            })
        );
    }
}

#[test]
fn callouts_math_mermaid_and_wikilinks_are_project_extensions() {
    let source = "> [!WARNING] 标题\n> 正文\n\n前 $x + y$ 后\n\n$$\nz = 1\n$$\n\n```mermaid\ngraph TD\n```\n\n[[目标|显示]] ![[图片.png|替代]]\n";
    let output = parse_ok(source, &options());

    let callout = find(&output, NodeKind::Callout)[0];
    let attrs = callout.attributes.callout.as_ref().unwrap();
    assert_eq!(raw(&output, attrs.kind), "WARNING");
    assert_eq!(raw(&output, attrs.title.unwrap()), "标题");

    let math_inline = find(&output, NodeKind::MathInline)[0];
    assert_eq!(
        raw(
            &output,
            math_inline.attributes.math.as_ref().unwrap().content
        ),
        "x + y"
    );
    let math_block = find(&output, NodeKind::MathBlock)[0];
    assert_eq!(
        raw(
            &output,
            math_block.attributes.math.as_ref().unwrap().content
        ),
        "\nz = 1\n"
    );

    let code = find(&output, NodeKind::CodeBlock)[0];
    assert_eq!(
        raw(
            &output,
            code.attributes.code.as_ref().unwrap().info.unwrap()
        ),
        "mermaid"
    );

    let wikis = find(&output, NodeKind::WikiLink);
    assert_eq!(wikis.len(), 2);
    for (wiki, target_text) in wikis.iter().zip(["目标", "图片.png"]) {
        let attrs = wiki.attributes.link.as_ref().unwrap();
        let LinkTarget::Inline { target, .. } = &attrs.target else {
            panic!("wiki target")
        };
        assert_eq!(raw(&output, *target), target_text);
    }
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn spans_handle_cjk_crlf_isolated_cr_bom_tabs_and_breaks() {
    let source = "\u{feff}# 标题\r\n\r\n段落\r换行  \n尾\t标";
    let output = parse_ok(source, &options());
    let heading = find(&output, NodeKind::Heading)[0];
    assert_eq!(heading.span, bytes(3, 11));
    assert_eq!(raw(&output, heading.span), "# 标题");
    assert_eq!(
        output.ast.nodes[output.ast.root as usize].span,
        bytes(3, source.len() as u32)
    );

    let paragraph = find(&output, NodeKind::Paragraph)[0];
    assert_eq!(raw(&output, paragraph.span), "段落\r换行  \n尾\t标");
    let soft = find(&output, NodeKind::SoftBreak);
    assert_eq!(soft.len(), 1);
    assert!(soft[0].span.is_empty());
    assert_eq!(soft[0].span.start(), source.find('换').unwrap() as u32 - 1);
    let hard = find(&output, NodeKind::HardBreak);
    assert_eq!(hard.len(), 1);
    assert!(hard[0].span.is_empty());
    assert_eq!(
        hard[0].span.start(),
        source.find("  \n").unwrap() as u32 + 2
    );

    let cjk = parse_ok("a标题b", &options());
    let text = find(&cjk, NodeKind::Text)[0];
    assert_eq!(text.span, bytes(0, 8));
}

#[test]
fn disabled_extensions_degrade_without_losing_the_document() {
    let mut options = options();
    options.extensions = ExtensionSet {
        frontmatter: false,
        tables: false,
        tasklist: false,
        strikethrough: false,
        autolink: false,
        footnotes: false,
        callouts: false,
        math: false,
        mermaid: false,
        wikilinks: false,
        images: false,
    };
    let source = "---\na: 1\n---\n\n| a | b |\n|---|---|\n| 1 | 2 |\n\n- [x] task\n\n~~del~~ https://example.com\n\n> [!NOTE]\n> body\n\n$x$ [[Target]] ![[img.png|alt]] ![image](a.png)\n\n```mermaid\nx\n```\n\n[^f]\n\n[^f]: note\n";
    let output = parse_ok(source, &options);
    assert_eq!(find(&output, NodeKind::Frontmatter).len(), 0);
    assert_eq!(find(&output, NodeKind::Table).len(), 0);
    assert_eq!(find(&output, NodeKind::Strikethrough).len(), 0);
    assert_eq!(find(&output, NodeKind::Autolink).len(), 0);
    assert_eq!(find(&output, NodeKind::Callout).len(), 0);
    assert_eq!(find(&output, NodeKind::MathInline).len(), 0);
    assert_eq!(find(&output, NodeKind::WikiLink).len(), 0);
    assert_eq!(find(&output, NodeKind::Image).len(), 0);
    assert_eq!(find(&output, NodeKind::FootnoteDefinition).len(), 0);
    let code = find(&output, NodeKind::CodeBlock)[0];
    assert!(code.attributes.code.as_ref().unwrap().info.is_none());
    assert!(!output.diagnostics.is_empty());
    assert!(
        output
            .diagnostics
            .iter()
            .any(|item| item.code == "parse.extension_disabled")
    );
    assert!(
        output
            .ast
            .nodes
            .iter()
            .any(|node| node.kind == NodeKind::Text)
    );
    for diagnostic in &output.diagnostics {
        assert_eq!(diagnostic.severity, Severity::Warning);
        assert!(diagnostic.span.is_some(), "{diagnostic:?}");
    }
}

#[test]
fn duplicate_and_missing_definitions_are_diagnosed() {
    let source =
        "[a]: /one\n[a]: /two\n\n[a] [missing]\n\n[^f]: one\n[^f]: two\n\n[^f] [^missing]\n";
    let output = parse_ok(source, &options());
    assert_eq!(find(&output, NodeKind::LinkReferenceDefinition).len(), 2);
    assert_eq!(find(&output, NodeKind::FootnoteDefinition).len(), 2);
    assert!(codes(&output).contains(&"parse.duplicate_link_reference_definition"));
    assert!(codes(&output).contains(&"parse.duplicate_footnote_definition"));
    assert!(codes(&output).contains(&"parse.missing_link_reference"));
    assert!(codes(&output).contains(&"parse.missing_footnote_definition"));
    assert_eq!(
        diagnostic(&output, "parse.duplicate_link_reference_definition").span,
        Some(bytes(11, 12))
    );
    assert!(output.diagnostics.windows(2).all(|pair| {
        let left = pair[0].span.map(|span| span.start()).unwrap_or(u32::MAX);
        let right = pair[1].span.map(|span| span.start()).unwrap_or(u32::MAX);
        left <= right
    }));
}

#[test]
fn reference_targets_preserve_label_spans() {
    let source = "[文字][标签] ![图][图标签]\n\n[标签]: /目标 \"标题\"\n[图标签]: /图.png\n";
    let output = parse_ok(source, &options());
    let link = find(&output, NodeKind::Link)[0];
    let attrs = link.attributes.link.as_ref().unwrap();
    let LinkTarget::Reference { label, title } = &attrs.target else {
        panic!("expected reference link")
    };
    assert_eq!(raw(&output, *label), "标签");
    assert!(title.is_none());
    let definition = &find(&output, NodeKind::LinkReferenceDefinition)[0];
    let reference = definition.attributes.reference.as_ref().unwrap();
    assert_eq!(raw(&output, reference.label), "标签");
    assert_eq!(raw(&output, reference.target), "/目标");
    assert_eq!(raw(&output, reference.title.unwrap()), "标题");
}

#[test]
fn link_definitions_survive_inside_containers_and_before_paragraph_text() {
    let source = "[ref]: /url\ntext\n\n[ref]\n";
    let output = parse_ok(source, &options());
    let definitions = find(&output, NodeKind::LinkReferenceDefinition);
    assert_eq!(definitions.len(), 1);
    assert_eq!(raw(&output, definitions[0].span), "[ref]: /url");
    let paragraph = find(&output, NodeKind::Paragraph)[0];
    assert_eq!(raw(&output, paragraph.span), "text");
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);

    let quoted = parse_ok("> [q]: /url\n>\n> [q]\n", &options());
    let definition = find(&quoted, NodeKind::LinkReferenceDefinition)[0];
    assert_eq!(raw(&quoted, definition.span), "[q]: /url");
    let quote = find(&quoted, NodeKind::BlockQuote)[0];
    assert!(
        quote.children.iter().any(
            |child| quoted.ast.nodes[*child as usize].kind == NodeKind::LinkReferenceDefinition
        )
    );
    assert!(quoted.diagnostics.is_empty(), "{:?}", quoted.diagnostics);

    let listed = parse_ok("- [q]: /url\n  text\n\n[q]\n", &options());
    let definition = find(&listed, NodeKind::LinkReferenceDefinition)[0];
    assert_eq!(raw(&listed, definition.span), "[q]: /url");
    assert_eq!(
        find(&listed, NodeKind::Paragraph)[0].span,
        bytes(14, 18),
        "paragraph spans follow the definition after blanking"
    );
    assert!(listed.diagnostics.is_empty(), "{:?}", listed.diagnostics);
}

#[test]
fn unreferenced_and_duplicate_footnote_definitions_are_retained() {
    let unreferenced = parse_ok("[^u]: unused\n", &options());
    let definition = find(&unreferenced, NodeKind::FootnoteDefinition)[0];
    assert_eq!(
        raw(&unreferenced, definition.attributes.footnote_label.unwrap()),
        "u"
    );
    assert!(unreferenced.diagnostics.is_empty());

    let duplicates = parse_ok("[^u]: one\n[^u]: two\n", &options());
    assert_eq!(find(&duplicates, NodeKind::FootnoteDefinition).len(), 2);
    assert!(
        codes(&duplicates).contains(&"parse.duplicate_footnote_definition"),
        "{:?}",
        duplicates.diagnostics
    );
}

#[test]
fn reference_definition_title_can_follow_the_next_line() {
    let output = parse_ok("[a]: /url\n  \"Title\"\n\n[a]\n", &options());
    let definition = find(&output, NodeKind::LinkReferenceDefinition)[0];
    let reference = definition.attributes.reference.as_ref().unwrap();
    assert_eq!(raw(&output, reference.target), "/url");
    assert_eq!(raw(&output, reference.title.unwrap()), "Title");
    assert_eq!(raw(&output, definition.span), "[a]: /url\n  \"Title\"");

    let quoted = parse_ok("> [a]: /url\n> \"Title\"\n>\n> [a]\n", &options());
    let definition = find(&quoted, NodeKind::LinkReferenceDefinition)[0];
    let reference = definition.attributes.reference.as_ref().unwrap();
    assert_eq!(raw(&quoted, reference.title.unwrap()), "Title");
    assert!(quoted.diagnostics.is_empty(), "{:?}", quoted.diagnostics);
}

#[test]
fn definitions_inside_code_blocks_are_not_reference_definitions() {
    let output = parse_ok("```\n[a]: /url\n```\n\n[a]\n", &options());
    assert_eq!(find(&output, NodeKind::LinkReferenceDefinition).len(), 0);
    assert_eq!(find(&output, NodeKind::CodeBlock).len(), 1);
    assert!(codes(&output).contains(&"parse.missing_link_reference"));
}

#[test]
fn disabled_tables_do_not_scan_code_blocks() {
    let mut options = options();
    options.extensions.tables = false;
    let source = "```\n| a | b |\n|---|---|\n```\n";
    let output = parse_ok(source, &options);
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn long_lines_and_deep_nesting_emit_warnings() {
    let long = format!("{}\n", "a".repeat(64 * 1024 + 1));
    let output = parse_ok(&long, &options());
    let warning = diagnostic(&output, "parse.line_too_long");
    assert_eq!(warning.span, Some(bytes(0, (64 * 1024 + 1) as u32)));

    let mut source = String::new();
    for _ in 0..65 {
        source.push_str("> ");
    }
    source.push_str("x\n");
    let output = parse_ok(&source, &options());
    assert!(codes(&output).contains(&"parse.deep_nesting"));
}

#[test]
fn fatal_limits_do_not_return_partial_output() {
    let mut options = options();
    options.limits.max_source_bytes = 3;
    assert_eq!(
        parse(Arc::from("abcd"), &options),
        Err(ParseError::InputTooLarge { size: 4, limit: 3 })
    );

    let mut options = self::options();
    options.limits.max_nodes = 2;
    assert!(matches!(
        parse(Arc::from("# a\n\nb"), &options),
        Err(ParseError::NodeLimitExceeded {
            limit: 2,
            span: Some(_)
        })
    ));

    let mut options = self::options();
    options.limits.max_depth = 1;
    assert!(matches!(
        parse(Arc::from("> # a"), &options),
        Err(ParseError::DepthLimitExceeded {
            limit: 1,
            span: Some(_)
        })
    ));

    let mut options = self::options();
    options.limits.max_depth = 0;
    assert!(matches!(
        parse(Arc::from("[a]: /url"), &options),
        Err(ParseError::DepthLimitExceeded {
            limit: 0,
            span: Some(_)
        })
    ));

    let mut options = self::options();
    options.limits.max_nodes = 1;
    assert!(matches!(
        parse(Arc::from("[a]: /url"), &options),
        Err(ParseError::NodeLimitExceeded {
            limit: 1,
            span: Some(_)
        })
    ));
}

#[test]
fn parsing_is_deterministic_and_options_are_independent() {
    let source = "# 标题\n\n正文 [a] $x$\n\n[a]: /url\n";
    let first = parse_ok(source, &options());
    let second = parse_ok(source, &options());
    assert_eq!(first, second);
    assert!(Arc::strong_count(&first.source_map) >= 1);
}

#[test]
fn math_variants_cover_code_latex_and_fenced_forms() {
    let output = parse_ok(
        "$`1 + 1`$ and \\(x\\)\n\n\\[y\\]\n\n```math\nz = 1\n```\n",
        &options(),
    );
    let inline = find(&output, NodeKind::MathInline);
    assert_eq!(inline.len(), 2);
    assert_eq!(
        raw(&output, inline[0].attributes.math.as_ref().unwrap().content),
        "1 + 1"
    );
    assert_eq!(
        raw(&output, inline[1].attributes.math.as_ref().unwrap().content),
        "x"
    );
    let blocks = find(&output, NodeKind::MathBlock);
    assert_eq!(blocks.len(), 2);
    assert_eq!(
        raw(&output, blocks[0].attributes.math.as_ref().unwrap().content),
        "y"
    );
    assert_eq!(
        raw(&output, blocks[1].attributes.math.as_ref().unwrap().content),
        "z = 1\n"
    );
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn malformed_extensions_recover_with_diagnostics() {
    let output = parse_ok(
        "---\ntitle: x\n\n$$unclosed\n\n[[unclosed\n\n> [!NOTE]title\n> body\n",
        &options(),
    );
    let codes = codes(&output);
    assert!(codes.contains(&"parse.invalid_frontmatter"), "{codes:?}");
    assert!(codes.contains(&"parse.invalid_math"), "{codes:?}");
    assert!(codes.contains(&"parse.invalid_wikilink"), "{codes:?}");
    assert!(codes.contains(&"parse.invalid_callout"), "{codes:?}");
    assert!(
        output
            .ast
            .nodes
            .iter()
            .any(|node| node.kind == NodeKind::Text)
    );
}

#[test]
fn thematic_break_at_start_is_not_frontmatter() {
    let output = parse_ok("---\n\n正文\n", &options());
    assert_eq!(find(&output, NodeKind::Frontmatter).len(), 0);
    assert_eq!(find(&output, NodeKind::ThematicBreak).len(), 1);
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn disabled_table_syntax_has_a_targeted_diagnostic() {
    let mut options = options();
    options.extensions.tables = false;
    let source = "| a | b |\n|---|---|\n| 1 | 2 |\n";
    let output = parse_ok(source, &options);
    let diagnostic = diagnostic(&output, "parse.extension_disabled");
    assert_eq!(diagnostic.span, Some(bytes(0, 19)));
    assert_eq!(find(&output, NodeKind::Table).len(), 0);
}

#[test]
fn bom_frontmatter_and_definition_spans_start_after_bom() {
    let output = parse_ok("\u{feff}---\na: 1\n---\n\n[a]: /url\n", &options());
    let frontmatter = find(&output, NodeKind::Frontmatter)[0];
    assert_eq!(frontmatter.span, bytes(3, 15));
    let definition = find(&output, NodeKind::LinkReferenceDefinition)[0];
    let reference = definition.attributes.reference.as_ref().unwrap();
    assert_eq!(raw(&output, reference.label), "a");
    assert_eq!(raw(&output, reference.target), "/url");
}

#[test]
fn empty_source_has_document_root() {
    let output = parse_ok("", &options());
    assert_eq!(output.ast.nodes.len(), 1);
    let root = &output.ast.nodes[output.ast.root as usize];
    assert_eq!(root.kind, NodeKind::Document);
    assert_eq!(root.span, bytes(0, 0));
    assert!(output.diagnostics.is_empty());
}

#[test]
fn child_spans_stay_within_parent_spans() {
    let samples = [
        "a  \n",
        "a\\\nb",
        "> [!NOTE] title\n> body\n",
        "> a\n",
        "- [x] done\n",
        "- a\n- b\n\n1. c\n",
        "| a | b |\n|---|---|\n| 1 | 2 |\n",
        "[^a]: note\n\n[^a]\n",
        "> [a]: /url\n>\n> [a]\n",
        "- [a]: /url\n  text\n\n[a]\n",
        "```rust\nfn main() {}\n```\n",
        "$$\nx\n$$\n",
    ];
    for source in samples {
        let output = parse_ok(source, &options());
        for (index, node) in output.ast.nodes.iter().enumerate() {
            for child in &node.children {
                let child_span = output.ast.nodes[*child as usize].span;
                assert!(
                    child_span.start() >= node.span.start() && child_span.end() <= node.span.end(),
                    "child {child} ({child_span:?}) outside parent {index} ({:?}) in {source:?}",
                    node.span
                );
            }
        }
    }
}

#[test]
fn container_code_blocks_and_reference_edges_parse_safely() {
    let quoted = parse_ok("> ```\n> code\n> ```\n", &options());
    let code = find(&quoted, NodeKind::CodeBlock);
    assert_eq!(code.len(), 1);
    assert_eq!(
        raw(&quoted, code[0].attributes.code.as_ref().unwrap().content),
        "> code\n"
    );
    assert!(quoted.diagnostics.is_empty(), "{:?}", quoted.diagnostics);

    let listed = parse_ok("- ```\n  code\n  ```\n", &options());
    let code = find(&listed, NodeKind::CodeBlock);
    assert_eq!(code.len(), 1);
    assert_eq!(
        raw(&listed, code[0].attributes.code.as_ref().unwrap().content),
        "  code\n"
    );

    let listed_definition = parse_ok("[a]: /url\n- \"item\"\n", &options());
    let definitions = find(&listed_definition, NodeKind::LinkReferenceDefinition);
    assert_eq!(definitions.len(), 1);
    assert!(
        definitions[0]
            .attributes
            .reference
            .as_ref()
            .unwrap()
            .title
            .is_none()
    );
    assert_eq!(raw(&listed_definition, definitions[0].span), "[a]: /url");
    assert_eq!(find(&listed_definition, NodeKind::List).len(), 1);

    let quoted_definition = parse_ok("[a]: /url\n> \"Title\"\n", &options());
    let definitions = find(&quoted_definition, NodeKind::LinkReferenceDefinition);
    assert_eq!(definitions.len(), 1);
    assert!(
        definitions[0]
            .attributes
            .reference
            .as_ref()
            .unwrap()
            .title
            .is_none()
    );
    assert_eq!(find(&quoted_definition, NodeKind::BlockQuote).len(), 1);
    assert!(!find(&quoted_definition, NodeKind::Text).is_empty());
}

#[test]
fn frontmatter_trailing_spaces_and_disabled_quoted_tables_are_diagnosed() {
    let output = parse_ok("---\ntitle: x\n---   \n\nbody\n", &options());
    assert!(codes(&output).contains(&"parse.invalid_frontmatter"));
    assert_eq!(find(&output, NodeKind::Frontmatter).len(), 0);

    let mut options = options();
    options.extensions.tables = false;
    let output = parse_ok("> | a | b |\n> |---|---|\n> | 1 | 2 |\n", &options);
    assert!(codes(&output).contains(&"parse.extension_disabled"));
}

#[test]
fn ordinary_callout_and_currency_text_do_not_emit_false_diagnostics() {
    let output = parse_ok("text [!NOTE] inline\n\nprice $5 and $10\n", &options());
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn missing_footnote_inside_link_is_diagnosed() {
    let output = parse_ok("[link [^missing]](url)\n", &options());
    let diagnostic = diagnostic(&output, "parse.missing_footnote_definition");
    assert_eq!(diagnostic.span, Some(bytes(6, 16)));
}

#[test]
fn entity_and_escape_reference_labels_resolve() {
    for source in [
        "[a&amp;b]: /url\n\n[a&amp;b]\n",
        "[a\\*b]: /url\n\n[a\\*b]\n",
    ] {
        let output = parse_ok(source, &options());
        let link = find(&output, NodeKind::Link);
        assert_eq!(link.len(), 1, "{source:?}");
        assert!(matches!(
            link[0].attributes.link.as_ref().unwrap().target,
            LinkTarget::Reference { .. }
        ));
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    }
}

#[test]
fn output_types_are_shareable() {
    fn assert_shareable<T: Send + Sync>() {}
    assert_shareable::<ParseOutput>();
    assert_shareable::<ParseOptions>();
    assert_shareable::<ParseLimits>();
}

#[test]
fn closing_fences_may_be_indented_by_their_containers() {
    for (source, content) in [
        ("10. a\n\n    ```rs\n    x\n    ```\n", "    x\n"),
        (
            "- a\n  - b\n    - c\n\n      ~~~rs\n      x\n      ~~~  \n",
            "      x\n",
        ),
        ("-\t```rs\n\tx\n\t```\n", "\tx\n"),
        ("> 10. a\n>\n>     ```rs\n>     x\n>     ```\n", ">     x\n"),
        ("10. ```rs\r\n    中文\r\n    ```\r\n", "    中文\r\n"),
        // Without a container this much indentation is content.
        ("```rs\nx\n    ```\n```\n", "x\n    ```\n"),
        ("10. ```rs\n    ```\n", ""),
    ] {
        let output = parse_ok(source, &options());
        let blocks = find(&output, NodeKind::CodeBlock);
        assert_eq!(blocks.len(), 1, "{source:?}");
        let code = blocks[0].attributes.code.as_ref().unwrap();
        assert_eq!(raw(&output, code.content), content, "{source:?}");
        assert_eq!(raw(&output, code.info.unwrap()), "rs", "{source:?}");
        assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
    }
}

/// The end of a container also ends a code block that lacks its closing fence.
#[test]
fn unclosed_fences_end_with_their_container() {
    for (source, code, content) in [
        ("> ```rs\n> 中\n\n后\n", "```rs\n> 中\n", "> 中\n"),
        ("> ```rs\n> 中\n后\n", "```rs\n> 中\n", "> 中\n"),
        ("> ```rs\n后\n", "```rs", ""),
        ("- ```rs\n  中\n- 后\n", "```rs\n  中\n", "  中\n"),
        // The empty line still belongs to the item.
        (
            "- ```rs\r\n  中\r\n\r\n后\r\n",
            "```rs\r\n  中\r\n\r\n",
            "  中\r\n\r\n",
        ),
        (
            "> - ```rs\n>   中\n>\n> 后\n",
            "```rs\n>   中\n>\n",
            ">   中\n>\n",
        ),
        (
            "- - ~~~rs\n    中\n\n  后\n",
            "~~~rs\n    中\n\n",
            "    中\n\n",
        ),
        (
            "[^1]: ```rs\n    中\n\n后[^1]\n",
            "```rs\n    中\n\n",
            "    中\n\n",
        ),
        ("> [!tip]\n> ```rs\n> 中\n\n后\n", "```rs\n> 中\n", "> 中\n"),
        // Nothing but the end of the document ends these.
        ("后\n\n```rs\n中\n\n", "```rs\n中\n\n", "中\n\n"),
        ("后\n\n> ```rs\n> 中", "```rs\n> 中", "> 中"),
    ] {
        let output = parse_ok(source, &options());
        let blocks = find(&output, NodeKind::CodeBlock);
        assert_eq!(blocks.len(), 1, "{source:?}");
        assert_eq!(raw(&output, blocks[0].span), code, "{source:?}");
        let attributes = blocks[0].attributes.code.as_ref().unwrap();
        assert_eq!(raw(&output, attributes.content), content, "{source:?}");
        assert_eq!(raw(&output, attributes.info.unwrap()), "rs", "{source:?}");
        let texts = find(&output, NodeKind::Text);
        assert!(texts.iter().any(|text| raw(&output, text.span) == "后"));
        for node in &output.ast.nodes {
            for child in &node.children {
                let child = &output.ast.nodes[*child as usize];
                assert!(
                    node.span.start() <= child.span.start() && child.span.end() <= node.span.end(),
                    "{source:?}: {child:?} is not inside {node:?}"
                );
            }
        }
    }

    let math = parse_ok("> ```math\n> x\n\n后\n", &options());
    let block = find(&math, NodeKind::MathBlock)[0];
    let content = block.attributes.math.as_ref().unwrap().content;
    assert_eq!(raw(&math, content), "> x\n");
}

#[test]
fn wiki_links_across_lines_are_text() {
    let source = "前 [[甲\n乙]] *丙* [[丁|戊]]\n己 ![[a|b\r\nc]] `d`\n\n[[庚]]\n";
    let output = parse_ok(source, &options());
    let spans = |kind| -> Vec<&str> {
        let nodes = find(&output, kind);
        nodes.iter().map(|node| raw(&output, node.span)).collect()
    };
    assert_eq!(spans(NodeKind::WikiLink), ["[[丁|戊]]", "[[庚]]"]);
    assert_eq!(spans(NodeKind::Emphasis), ["*丙*"]);
    assert_eq!(spans(NodeKind::Code), ["`d`"]);
    assert_eq!(
        spans(NodeKind::Text).concat(),
        "前 [[甲乙]] 丙 戊己 ![[a|bc]] 庚"
    );
    assert_eq!(codes(&output), ["parse.invalid_wikilink"; 2]);

    for source in [
        "[[\n]]",
        "> [[ab\n> cd]] *y*",
        "# a\n[[a\nb]]\n===\n",
        "[a]: /url\n[[a\nb]] [a]",
        "~~\u{3000}> \u{1}> [!tip]- 题\n$$\n]]---\n| a | b |\n| - | - |\n]]\u{feff}<b>é\u{1}![+++\n\u{feff}<b>",
    ] {
        parse_ok(source, &options());
    }
}

/// The text around the wiki link keeps its meaning.
#[test]
fn wiki_links_across_lines_leave_other_syntax_alone() {
    let output = parse_ok(
        "[[a\nb]] [t [[c\nd]] u](x) `[[e\nf]]` \\[[g\nh]]\n",
        &options(),
    );
    let links = find(&output, NodeKind::Link);
    assert_eq!(links.len(), 1);
    assert_eq!(raw(&output, links[0].span), "[t [[c\nd]] u](x)");
    let code = find(&output, NodeKind::Code);
    assert_eq!(raw(&output, code[0].span), "`[[e\nf]]`");
}

#[test]
fn labels_with_brackets_do_not_define_references() {
    for source in ["[[é]: b", "[[a|b]: c", "[[|é]:<b>"] {
        let output = parse_ok(source, &options());
        assert!(find(&output, NodeKind::LinkReferenceDefinition).is_empty());
        assert_eq!(raw(&output, output.ast.nodes[1].span), source);
    }
    let escaped = parse_ok("[\\[a]: b", &options());
    assert_eq!(find(&escaped, NodeKind::LinkReferenceDefinition).len(), 1);
}

#[test]
fn definitions_at_the_start_of_footnotes_are_found() {
    for (source, link) in [
        ("[^1]: [a]: /url\n\n    [a] 中[^1]\n", "[a]"),
        ("> [^1]:[a]:。\n> )[^1] [a]\\", "[a]"),
    ] {
        let output = parse_ok(source, &options());
        let definitions = find(&output, NodeKind::LinkReferenceDefinition);
        assert_eq!(definitions.len(), 1, "{source:?}");
        let links = find(&output, NodeKind::Link);
        assert_eq!(links.len(), 1, "{source:?}");
        assert_eq!(raw(&output, links[0].span), link, "{source:?}");
    }
}

#[test]
fn short_table_rows_end_at_the_end_of_the_line() {
    for end in ["", "\n", "\r\n", "\n\n后"] {
        let source = format!("| a | b | c |\n|---|---|---|\n| 中{end}");
        let output = parse_ok(&source, &options());
        let cells: Vec<&str> = find(&output, NodeKind::TableCell)
            .iter()
            .map(|cell| raw(&output, cell.span))
            .collect();
        assert_eq!(cells, [" a ", " b ", " c ", " 中", "", ""], "{source:?}");
    }
}

#[test]
fn definitions_with_angle_brackets_leave_nothing_behind() {
    for definition in [
        "[a]: <https://example.com/中>",
        "[a]:<u>  ",
        "[a]: <u> \"t\"",
    ] {
        let output = parse_ok(&format!("{definition}\n\n[a]\n"), &options());
        let definitions = find(&output, NodeKind::LinkReferenceDefinition);
        assert_eq!(raw(&output, definitions[0].span), definition.trim_end());
        let kinds: Vec<NodeKind> = output.ast.nodes.iter().map(|node| node.kind).collect();
        assert_eq!(
            kinds,
            [
                NodeKind::Document,
                NodeKind::Paragraph,
                NodeKind::Link,
                NodeKind::Text,
                NodeKind::LinkReferenceDefinition
            ],
            "{definition:?}"
        );
    }
}

#[test]
fn html_blocks_indented_with_tabs_end_at_the_end_of_the_line() {
    for end in ["", "\n", "\r\n", "\n\n后\n"] {
        let source = format!("- a\n\n\t<div>\n\t中</div>{end}");
        let output = parse_ok(&source, &options());
        let html = find(&output, NodeKind::HtmlBlock);
        assert_eq!(
            raw(&output, html[0].span),
            "<div>\n\t中</div>",
            "{source:?}"
        );
        let item = find(&output, NodeKind::ListItem);
        assert_eq!(raw(&output, item[0].span), "- a\n\n\t<div>\n\t中</div>");
    }
}

#[test]
fn definitions_before_an_underlined_heading_are_found() {
    let output = parse_ok("[a]: /url\n标题 [a]\n===\n", &options());
    let headings = find(&output, NodeKind::Heading);
    assert_eq!(raw(&output, headings[0].span), "标题 [a]\n===");
    let texts = find(&output, NodeKind::Text);
    assert_eq!(raw(&output, texts[0].span), "标题 ");
    assert_eq!(find(&output, NodeKind::LinkReferenceDefinition).len(), 1);
    assert!(output.diagnostics.is_empty(), "{:?}", output.diagnostics);
}

#[test]
fn lines_after_a_partly_used_tab_keep_their_position() {
    for (source, texts) in [
        ("- a\n\t- b\n\t中文\n", vec!["a", "b", "中文"]),
        ("1. a\n\t- b\n\t*中* c\n", vec!["a", "b", "中", " c"]),
        ("- a\n\t> b\n\t中文", vec!["a", "b", "中文"]),
        ("- a\n\t- b\n\t[^1] c\n\n[^1]: d", vec!["a", "b", " c", "d"]),
        ("- [^1]: a\r\n\t中 `b`\r\n", vec!["a", "中 "]),
        (
            "- a\n\t- b\n\t[[中\n\t文]]\n",
            vec!["a", "b", "[[中", "文]]"],
        ),
        // Less indentation would make these lines a heading, a list or an underline.
        ("> b\n\t# c\n", vec!["b", "# c"]),
        ("> b\n\t- c\n", vec!["b", "- c"]),
        ("- b\n\t\t===\n", vec!["b", "==="]),
    ] {
        let output = parse_ok(source, &options());
        let found: Vec<&str> = find(&output, NodeKind::Text)
            .iter()
            .map(|text| raw(&output, text.span))
            .collect();
        assert_eq!(found, texts, "{source:?}");
    }
}
