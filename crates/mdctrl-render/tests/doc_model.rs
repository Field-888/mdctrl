//! Semantic document model coverage through the public API.

use std::sync::Arc;

use mdctrl_core::{BuiltinTag, DocumentLifecycleState, TagSet};
use mdctrl_protocol::{AnchorId, DocumentFingerprint, Timestamp, Value};
use mdctrl_render::keys::{
    DocLayoutKey, DocModelKey, PARSER_VERSION, ParseOptionsVersion, ParserVersion,
};
use mdctrl_render::parse::TableAlignment;
use mdctrl_render::source::text::{link_target_text, raw_text};
use mdctrl_render::{
    Ast, AstNode, BlockContent, BlockId, BlockKind, ByteSpan, DocBlock, DocModel, DocModelError,
    InlineItem, InlineKind, LinkSyntax, MediaId, MediaKind, NodeAttributes, NodeKind, ParseOutput,
    Severity, SourceMap, build_doc_model, parse,
};

fn build(source: &str) -> DocModel {
    let parsed = parse(Arc::from(source), &Default::default()).unwrap();
    build_doc_model(parsed).unwrap()
}

fn raw(model: &DocModel, span: ByteSpan) -> &str {
    model.source_map.slice(span).unwrap()
}

fn all_blocks(model: &DocModel) -> Vec<&DocBlock> {
    let mut output = Vec::new();
    let mut stack: Vec<&DocBlock> = model
        .blocks
        .iter()
        .chain(model.footnotes.iter().flat_map(|note| note.blocks.iter()))
        .collect();
    stack.reverse();
    while let Some(block) = stack.pop() {
        output.push(block);
        if let BlockContent::Blocks(children) = &block.content {
            for child in children.iter().rev() {
                stack.push(child);
            }
        }
    }
    output
}

fn inlines(block: &DocBlock) -> &[InlineItem] {
    match &block.content {
        BlockContent::Inlines(items) => items,
        _ => panic!("expected inline content: {block:?}"),
    }
}

fn spans(items: &[InlineItem]) -> Vec<&mdctrl_render::DocSpan> {
    items
        .iter()
        .filter_map(|item| match &item.kind {
            InlineKind::Span(span) => Some(span),
            _ => None,
        })
        .collect()
}

fn diagnostic_codes(model: &DocModel) -> Vec<&str> {
    model
        .diagnostics
        .iter()
        .map(|diagnostic| diagnostic.code.as_str())
        .collect()
}

fn manual_output(source: &str, nodes: Vec<AstNode>) -> ParseOutput {
    ParseOutput {
        source_map: Arc::new(SourceMap::new(Arc::from(source)).unwrap()),
        ast: Ast { nodes, root: 0 },
        diagnostics: Vec::new(),
    }
}

fn node(kind: NodeKind, span: ByteSpan, children: Vec<u32>) -> AstNode {
    AstNode {
        kind,
        span,
        children,
        attributes: NodeAttributes::default(),
    }
}

#[test]
fn yaml_and_toml_metadata_match_and_cover_the_full_block() {
    let yaml_source = "---\ntitle: 文档\ntags: [overview, design, custom_tag]\nlifecycle: draft\nowner: 张三\nreviewed_at: 2026-01-02T03:04:05.000Z\n---\n\n正文\n";
    let toml_source = "+++\ntitle = \"文档\"\ntags = [\"overview\", \"design\", \"custom_tag\"]\nlifecycle = \"draft\"\nowner = \"张三\"\nreviewed_at = \"2026-01-02T03:04:05.000Z\"\n\n[extra]\nitems = [\"a\", \"b\"]\nnote = \"\"\"line1\nline2\"\"\"\n+++\n\n正文\n";
    let yaml = build(yaml_source);
    let toml = build(toml_source);

    assert_eq!(yaml.metadata.title, Some("文档".to_owned()));
    assert_eq!(toml.metadata.title, yaml.metadata.title);
    assert_eq!(yaml.metadata.tags.builtin, Some(BuiltinTag::Overview));
    assert_eq!(toml.metadata.tags, yaml.metadata.tags);
    assert_eq!(yaml.metadata.tags.custom, ["custom-tag"]);
    assert_eq!(yaml.metadata.lifecycle.state, DocumentLifecycleState::Draft);
    assert_eq!(yaml.metadata.lifecycle, toml.metadata.lifecycle);
    assert_eq!(
        yaml.metadata.lifecycle.reviewed_at,
        Some(Timestamp::new("2026-01-02T03:04:05.000Z").unwrap())
    );
    assert_eq!(yaml.metadata.lifecycle.owner.as_deref(), Some("张三"));
    assert_eq!(
        yaml.metadata.tags,
        TagSet {
            builtin: Some(BuiltinTag::Overview),
            custom: vec!["custom-tag".to_owned()],
        }
    );

    let yaml_span = yaml.metadata.frontmatter_span.unwrap();
    let toml_span = toml.metadata.frontmatter_span.unwrap();
    assert!(raw(&yaml, yaml_span).starts_with("---\n"));
    assert!(raw(&yaml, yaml_span).ends_with("\n---"));
    assert!(raw(&toml, toml_span).starts_with("+++\n"));
    assert!(raw(&toml, toml_span).ends_with("\n+++"));
    assert_eq!(
        raw_text(&yaml.source_map, yaml_span).unwrap().text,
        raw(&yaml, yaml_span)
    );
    assert_eq!(
        toml.metadata.frontmatter.get("title"),
        Some(&Value::String("文档".to_owned()))
    );
    assert!(matches!(
        toml.metadata.frontmatter.get("extra"),
        Some(Value::Object(entries)) if entries.contains_key("items") && entries.contains_key("note")
    ));
    assert!(yaml.diagnostics.is_empty(), "{:?}", yaml.diagnostics);
    assert!(toml.diagnostics.is_empty(), "{:?}", toml.diagnostics);

    let classification = TagSet::classify(&[
        "overview".to_owned(),
        "design".to_owned(),
        "Custom_One".to_owned(),
    ]);
    assert_eq!(classification.ignored_builtin, [BuiltinTag::Design]);
    assert_eq!(classification.tags.custom, ["custom-one"]);
}

#[test]
fn metadata_errors_keep_the_body_and_fall_back_to_headings() {
    let invalid_yaml = build("---\ntitle: [unterminated\n---\n\n正文\n");
    assert!(invalid_yaml.metadata.frontmatter.is_empty());
    assert!(invalid_yaml.metadata.frontmatter_span.is_some());
    assert!(diagnostic_codes(&invalid_yaml).contains(&"doc_model.metadata_invalid"));
    assert_eq!(invalid_yaml.blocks.len(), 1);
    assert_eq!(invalid_yaml.blocks[0].kind, BlockKind::Paragraph);

    let non_object = build("---\n- a\n- b\n---\n\n# 标题\n");
    assert!(non_object.metadata.frontmatter.is_empty());
    assert_eq!(non_object.metadata.title.as_deref(), Some("标题"));
    assert!(diagnostic_codes(&non_object).contains(&"doc_model.metadata_invalid"));

    let invalid_fields = build(
        "---\ntitle: [bad]\ntags: 3\nlifecycle: 5\nreviewed_at: bad\nowner: 7\n---\n\n# Fallback\n",
    );
    assert_eq!(invalid_fields.metadata.title.as_deref(), Some("Fallback"));
    assert_eq!(invalid_fields.metadata.tags, TagSet::default());
    assert_eq!(invalid_fields.metadata.lifecycle, Default::default());
    assert_eq!(
        invalid_fields.metadata.frontmatter.get("title"),
        Some(&Value::Array(vec![Value::String("bad".to_owned())]))
    );
    let metadata_errors = invalid_fields
        .diagnostics
        .iter()
        .filter(|diagnostic| diagnostic.code == "doc_model.metadata_invalid")
        .count();
    assert_eq!(metadata_errors, 5);
    assert!(
        invalid_fields
            .diagnostics
            .iter()
            .all(|diagnostic| diagnostic.severity == Severity::Warning)
    );

    let invalid_toml = build("+++\ntitle = \n+++\n\n正文\n");
    assert!(invalid_toml.metadata.frontmatter.is_empty());
    assert!(invalid_toml.metadata.frontmatter_span.is_some());
    assert!(diagnostic_codes(&invalid_toml).contains(&"doc_model.metadata_invalid"));
    assert_eq!(invalid_toml.blocks.len(), 1);
}

#[test]
fn oversized_frontmatter_is_rejected_but_the_body_survives() {
    let mut source = String::from("---\ntitle: x\n");
    while source.len() < 64 * 1024 + 32 {
        source.push_str("key: value\n");
    }
    source.push_str("---\n\n正文\n");
    let model = build(&source);
    assert!(model.metadata.frontmatter.is_empty());
    assert!(model.metadata.frontmatter_span.is_some());
    assert!(
        model
            .diagnostics
            .iter()
            .any(|d| d.code == "doc_model.metadata_invalid" && d.message.contains("64 KiB"))
    );
    assert_eq!(model.blocks.len(), 1);
    assert_eq!(model.blocks[0].kind, BlockKind::Paragraph);
}

#[test]
fn metadata_title_priority_tags_and_lifecycle_are_normalized() {
    let from_frontmatter =
        build("---\ntitle: Front\ntags: single_tag\nlifecycle: CONFIRMED\n---\n\n# Heading\n");
    assert_eq!(from_frontmatter.metadata.title.as_deref(), Some("Front"));
    assert_eq!(from_frontmatter.metadata.tags.custom, ["single-tag"]);
    assert_eq!(
        from_frontmatter.metadata.lifecycle.state,
        DocumentLifecycleState::Confirmed
    );

    let fallback = build("---\ntitle: \"   \"\n---\n\n# First *heading* `code`\n\n# Second\n");
    assert_eq!(
        fallback.metadata.title.as_deref(),
        Some("First heading code")
    );
    assert_eq!(fallback.outline.len(), 2);

    let lifecycle = build(
        "---\nlifecycle: unknown-state\nreviewed_at: 2026-01-02T03:04:05.000Z\nowner: 张三\n---\n",
    );
    assert_eq!(
        lifecycle.metadata.lifecycle.state,
        DocumentLifecycleState::Unknown
    );
    assert_eq!(
        lifecycle.metadata.lifecycle.reviewed_at,
        Some(Timestamp::new("2026-01-02T03:04:05.000Z").unwrap())
    );
    assert_eq!(lifecycle.metadata.lifecycle.owner.as_deref(), Some("张三"));
    assert!(lifecycle.diagnostics.is_empty());

    let no_frontmatter = build("# 标题\n");
    assert_eq!(no_frontmatter.metadata.title.as_deref(), Some("标题"));
    assert!(no_frontmatter.metadata.frontmatter_span.is_none());
    assert_eq!(no_frontmatter.metadata.frontmatter, Default::default());
}

#[test]
fn block_tree_preserves_structure_and_preorder_ids() {
    let source = "# 标题\n\n> 引用\n>\n> - [x] 完成\n> - [ ] 未完成\n\n| a | b |\n|:--|--:|\n| 1 | 2 |\n\n```rust extra\nfn main() {}\n```\n\n<div>html</div>\n\n---\n\n> [!WARNING] 提醒\n> 正文\n";
    let model = build(source);
    let blocks = all_blocks(&model);
    let ids: Vec<BlockId> = blocks.iter().map(|block| block.id).collect();
    let expected: Vec<BlockId> = (0..ids.len() as u32).map(BlockId).collect();
    assert_eq!(ids, expected);

    let heading = blocks
        .iter()
        .find(|block| matches!(block.kind, BlockKind::Heading { level: 1 }))
        .unwrap();
    assert!(matches!(heading.content, BlockContent::Inlines(_)));

    let lists: Vec<&DocBlock> = blocks
        .iter()
        .copied()
        .filter(|block| matches!(block.kind, BlockKind::List { .. }))
        .collect();
    assert_eq!(lists.len(), 1);
    assert_eq!(
        lists[0].kind,
        BlockKind::List {
            ordered: false,
            start: 1,
            tight: true
        }
    );
    let list_items: Vec<&DocBlock> = blocks
        .iter()
        .copied()
        .filter(|block| matches!(block.kind, BlockKind::ListItem { .. }))
        .collect();
    assert_eq!(list_items.len(), 2);
    assert_eq!(list_items[0].kind, BlockKind::ListItem { task: Some(true) });
    assert_eq!(
        list_items[1].kind,
        BlockKind::ListItem { task: Some(false) }
    );

    let table = blocks
        .iter()
        .find(|block| matches!(block.kind, BlockKind::Table { .. }))
        .unwrap();
    assert_eq!(
        table.kind,
        BlockKind::Table {
            alignments: vec![TableAlignment::Left, TableAlignment::Right]
        }
    );
    assert_eq!(
        blocks
            .iter()
            .filter(|block| block.kind == BlockKind::TableRow)
            .count(),
        2
    );
    assert_eq!(
        blocks
            .iter()
            .filter(|block| block.kind == BlockKind::TableCell)
            .count(),
        4
    );

    let code = blocks
        .iter()
        .find(|block| matches!(block.kind, BlockKind::Code { .. }))
        .unwrap();
    assert_eq!(
        code.kind,
        BlockKind::Code {
            language: Some("rust".to_owned())
        }
    );
    let BlockContent::Text(content) = code.content else {
        panic!("code content")
    };
    assert_eq!(raw(&model, content), "fn main() {}\n");
    assert_eq!(raw(&model, code.span), "```rust extra\nfn main() {}\n```");

    let html = blocks
        .iter()
        .find(|block| block.kind == BlockKind::Html)
        .unwrap();
    assert_eq!(raw(&model, html.span), "<div>html</div>");
    assert_eq!(
        blocks
            .iter()
            .filter(|block| block.kind == BlockKind::Rule)
            .count(),
        1
    );

    let callout = blocks
        .iter()
        .find(|block| matches!(block.kind, BlockKind::Callout { .. }))
        .unwrap();
    assert_eq!(
        callout.kind,
        BlockKind::Callout {
            kind: "WARNING".to_owned(),
            title: Some("提醒".to_owned())
        }
    );
    assert!(matches!(callout.content, BlockContent::Blocks(_)));
    assert_eq!(model.outline.len(), 1);
    assert_eq!(model.outline[0].block_id, heading.id);
    assert_eq!(model.outline[0].anchor, AnchorId::new("标题").unwrap());
}

#[test]
fn inline_flattening_merges_styles_links_breaks_and_html() {
    let source = "正文 *强调* **加粗** ~~删除~~ `代码` [链接](目标#片段) <https://x.test> [[目标|显示]] <span>html</span>\n软换行  \n硬换行\n";
    let model = build(source);
    assert_eq!(model.blocks.len(), 1);
    let items = inlines(&model.blocks[0]);
    let spans = spans(items);
    let emphasis = spans
        .iter()
        .find(|span| span.style.emphasis)
        .expect("emphasis span");
    assert_eq!(raw(&model, emphasis.span), "强调");
    let strong = spans
        .iter()
        .find(|span| span.style.strong)
        .expect("strong span");
    assert_eq!(raw(&model, strong.span), "加粗");
    let strike = spans
        .iter()
        .find(|span| span.style.strikethrough)
        .expect("strikethrough span");
    assert_eq!(raw(&model, strike.span), "删除");
    let code = spans
        .iter()
        .find(|span| span.style.code)
        .expect("code span");
    assert_eq!(raw(&model, code.span), "代码");

    let link_span = spans
        .iter()
        .find(|span| span.link.is_some())
        .expect("linked span");
    assert_eq!(raw(&model, link_span.span), "链接");
    let link = model.links[link_span.link.unwrap().0 as usize];
    assert_eq!(link.syntax, LinkSyntax::Inline);
    assert_eq!(raw(&model, link.target), "目标#片段");
    assert_eq!(raw(&model, link.anchor.unwrap()), "片段");

    let autolink = model
        .links
        .iter()
        .find(|link| link.syntax == LinkSyntax::Autolink)
        .expect("autolink");
    assert_eq!(raw(&model, autolink.target), "https://x.test");
    let wiki = model
        .links
        .iter()
        .find(|link| link.syntax == LinkSyntax::Wiki)
        .expect("wiki link");
    assert_eq!(raw(&model, wiki.target), "目标");

    assert!(
        items
            .iter()
            .any(|item| matches!(item.kind, InlineKind::Break { hard: false }))
    );
    assert!(
        items
            .iter()
            .any(|item| matches!(item.kind, InlineKind::Break { hard: true }))
    );
    for item in items {
        if matches!(item.kind, InlineKind::Break { .. }) {
            assert!(item.span.is_empty());
        }
    }
    let html = items
        .iter()
        .find_map(|item| match &item.kind {
            InlineKind::Html { raw_span } => Some(*raw_span),
            _ => None,
        })
        .expect("inline html");
    assert_eq!(raw(&model, html), "<span>");
    assert!(
        diagnostic_codes(&model).is_empty(),
        "{:?}",
        model.diagnostics
    );

    let merged = build_doc_model(manual_output(
        "ab",
        vec![
            node(NodeKind::Document, ByteSpan::new(0, 2).unwrap(), vec![1]),
            node(
                NodeKind::Paragraph,
                ByteSpan::new(0, 2).unwrap(),
                vec![2, 3],
            ),
            node(NodeKind::Text, ByteSpan::new(0, 1).unwrap(), Vec::new()),
            node(NodeKind::Text, ByteSpan::new(1, 2).unwrap(), Vec::new()),
        ],
    ))
    .unwrap();
    let merged_items = inlines(&merged.blocks[0]);
    assert_eq!(merged_items.len(), 1);
    assert_eq!(merged_items[0].span, ByteSpan::new(0, 2).unwrap());
}

#[test]
fn reference_links_resolve_definition_targets_and_missing_links_degrade() {
    let source = "[文字][ref] ![图][img]\n\n[ref]: /目标#片段 \"T\"\n[img]: /图.png\n";
    let model = build(source);
    let reference = model
        .links
        .iter()
        .find(|link| link.syntax == LinkSyntax::Reference)
        .expect("reference link");
    assert_eq!(raw(&model, reference.target), "/目标#片段");
    assert_eq!(raw(&model, reference.anchor.unwrap()), "片段");
    assert_eq!(reference.source_span, ByteSpan::new(0, 13).unwrap());
    assert!(
        model
            .links
            .iter()
            .any(|link| link.syntax == LinkSyntax::Image)
    );
    assert_eq!(model.media.len(), 1);
    assert_eq!(model.media[0].kind, MediaKind::Image);
    assert_eq!(raw(&model, model.media[0].target.unwrap()), "/图.png");
    assert!(diagnostic_codes(&model).is_empty());

    let missing = build("[missing]\n");
    assert_eq!(missing.links.len(), 0);
    assert_eq!(inlines(&missing.blocks[0]).len(), 1);
    assert_eq!(
        raw(&missing, inlines(&missing.blocks[0])[0].span),
        "[missing]"
    );
    assert!(diagnostic_codes(&missing).contains(&"parse.missing_link_reference"));
}

#[test]
fn media_nodes_cover_formulas_mermaid_and_images() {
    let source = "行内 $x$ 与 [![alt](img.png)](https://x)\n\n$$\ny\n$$\n\n```mermaid\ngraph TD\n```\n\n![folded](pic.png)\n";
    let model = build(source);

    let media: Vec<(MediaKind, String)> = model
        .media
        .iter()
        .map(|node| (node.kind, raw(&model, node.span).to_owned()))
        .collect();
    assert_eq!(
        media,
        vec![
            (MediaKind::Formula, "$x$".to_owned()),
            (MediaKind::Image, "![alt](img.png)".to_owned()),
            (MediaKind::Formula, "$$\ny\n$$".to_owned()),
            (MediaKind::Mermaid, "```mermaid\ngraph TD\n```".to_owned()),
            (MediaKind::Image, "![folded](pic.png)".to_owned()),
        ]
    );
    assert_eq!(raw(&model, model.media[0].source.unwrap()), "x");
    assert_eq!(model.media[0].target, None);
    assert_eq!(model.media[0].alt, None);
    assert_eq!(raw(&model, model.media[1].alt.unwrap()), "alt");
    assert_eq!(raw(&model, model.media[2].source.unwrap()), "\ny\n");
    assert_eq!(raw(&model, model.media[3].source.unwrap()), "graph TD\n");
    assert_eq!(raw(&model, model.media[4].target.unwrap()), "pic.png");

    let folded = model
        .blocks
        .iter()
        .find(|block| {
            matches!(
                block.kind,
                BlockKind::Media { media } if model.media[media.0 as usize].kind == MediaKind::Image
            )
        })
        .expect("folded image block");
    assert_eq!(folded.content, BlockContent::None);
    assert_eq!(folded.kind, BlockKind::Media { media: MediaId(4) });

    let paragraph_items = inlines(&model.blocks[0]);
    let media_items: Vec<_> = paragraph_items
        .iter()
        .filter_map(|item| match &item.kind {
            InlineKind::Media { media, link } => Some((*media, *link)),
            _ => None,
        })
        .collect();
    assert_eq!(media_items.len(), 2);
    assert_eq!(media_items[0], (MediaId(0), None));
    assert_eq!(media_items[1].0, MediaId(1));
    assert_eq!(
        media_items[1].1.map(|id| model.links[id.0 as usize].syntax),
        Some(LinkSyntax::Inline)
    );
    assert_eq!(
        model
            .links
            .iter()
            .filter(|link| link.syntax == LinkSyntax::Image)
            .count(),
        2
    );
}

#[test]
fn outlines_anchors_and_titles_are_generated_and_deduplicated() {
    let source = "# 标题 *强调* `代码`\n\n## 标题-强调-代码\n\n### 标题-强调-代码\n\n# !!!\n";
    let model = build(source);
    let titles: Vec<&str> = model
        .outline
        .iter()
        .map(|node| node.title.as_str())
        .collect();
    assert_eq!(
        titles,
        ["标题 强调 代码", "标题-强调-代码", "标题-强调-代码", "!!!"]
    );
    let anchors: Vec<&str> = model
        .outline
        .iter()
        .map(|node| node.anchor.as_ref())
        .collect();
    assert_eq!(
        anchors,
        [
            "标题-强调-代码",
            "标题-强调-代码-2",
            "标题-强调-代码-3",
            "section"
        ]
    );
    assert_eq!(model.metadata.title.as_deref(), Some("标题 强调 代码"));
    assert_eq!(model.outline.len(), 4);
    for outline in &model.outline {
        let block = all_blocks(&model)
            .into_iter()
            .find(|block| block.id == outline.block_id)
            .unwrap();
        assert_eq!(block.span, outline.span);
        assert_eq!(
            block.kind,
            BlockKind::Heading {
                level: outline.level
            }
        );
    }
    assert_eq!(
        model
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "doc_model.duplicate_anchor")
            .count(),
        2
    );
    assert!(
        model
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "doc_model.duplicate_anchor")
            .all(|diagnostic| diagnostic.span.is_some())
    );
}

#[test]
fn footnotes_are_numbered_once_and_retain_all_definitions() {
    let source = "a[^b] b[^a] c[^b] d[^missing]\n\n[^a]: A\n[^b]: B\n[^u]: U\n[^a]: duplicate\n";
    let model = build(source);
    let refs: Vec<(String, u32)> = inlines(&model.blocks[0])
        .iter()
        .filter_map(|item| match &item.kind {
            InlineKind::FootnoteRef { label, number } => Some((label.clone(), *number)),
            _ => None,
        })
        .collect();
    assert_eq!(
        refs,
        [
            ("b".to_owned(), 1),
            ("a".to_owned(), 2),
            ("b".to_owned(), 1),
            ("missing".to_owned(), 3),
        ]
    );
    let notes: Vec<(&str, Option<u32>)> = model
        .footnotes
        .iter()
        .map(|note| (note.label.as_str(), note.number))
        .collect();
    assert_eq!(
        notes,
        [("a", Some(2)), ("b", Some(1)), ("u", None), ("a", None),]
    );
    assert!(
        diagnostic_codes(&model).contains(&"parse.duplicate_footnote_definition"),
        "{:?}",
        model.diagnostics
    );
    assert!(diagnostic_codes(&model).contains(&"parse.missing_footnote_definition"));
    assert_eq!(model.footnotes[0].blocks.len(), 1);
}

#[test]
fn links_with_escapes_entities_space_and_anchor_materialize() {
    let source = "---\ntags: [overview, design]\n---\n\n[目标](<a b&amp;c#片段>)\n";
    let model = build(source);
    let link = &model.links[0];
    assert_eq!(raw(&model, link.target), "a b&amp;c#片段");
    let materialized = link_target_text(&model.source_map, link.target)
        .unwrap()
        .text;
    assert_eq!(materialized, "a b&c#片段");
    assert_eq!(raw(&model, link.anchor.unwrap()), "片段");

    let classification = TagSet::classify(&["overview".to_owned(), "design".to_owned()]);
    assert_eq!(classification.ignored_builtin, [BuiltinTag::Design]);
    assert_eq!(classification.tags.builtin, Some(BuiltinTag::Overview));
    assert_eq!(model.metadata.tags.builtin, Some(BuiltinTag::Overview));
    assert!(model.metadata.tags.custom.is_empty());
    assert_eq!(
        model.metadata.frontmatter.get("tags"),
        Some(&Value::Array(vec![
            Value::String("overview".to_owned()),
            Value::String("design".to_owned()),
        ]))
    );
}

#[test]
fn degraded_inline_list_item_and_manual_ast_are_handled() {
    let mut list = node(NodeKind::List, ByteSpan::new(0, 3).unwrap(), vec![2]);
    list.attributes.list = Some(mdctrl_render::parse::ListAttributes {
        ordered: false,
        start: 5,
        tight: true,
    });
    let output = manual_output(
        "- a",
        vec![
            node(NodeKind::Document, ByteSpan::new(0, 3).unwrap(), vec![1]),
            list,
            node(NodeKind::ListItem, ByteSpan::new(0, 3).unwrap(), vec![3]),
            node(NodeKind::Text, ByteSpan::new(2, 3).unwrap(), Vec::new()),
        ],
    );
    let model = build_doc_model(output).unwrap();
    assert_eq!(
        model.blocks[0].kind,
        BlockKind::List {
            ordered: false,
            start: 1,
            tight: true
        }
    );
    let BlockContent::Blocks(items) = &model.blocks[0].content else {
        panic!("list blocks");
    };
    assert_eq!(items[0].kind, BlockKind::ListItem { task: None });
    assert!(matches!(items[0].content, BlockContent::Inlines(_)));
}

#[test]
fn invalid_ast_and_source_ranges_return_errors() {
    let missing_root = build_doc_model(manual_output(
        "a",
        vec![node(
            NodeKind::Paragraph,
            ByteSpan::new(0, 1).unwrap(),
            Vec::new(),
        )],
    ));
    assert_eq!(missing_root, Err(DocModelError::InvalidAstNode { node: 0 }));

    let missing_child = build_doc_model(manual_output(
        "a",
        vec![node(
            NodeKind::Document,
            ByteSpan::new(0, 1).unwrap(),
            vec![7],
        )],
    ));
    assert_eq!(
        missing_child,
        Err(DocModelError::InvalidAstNode { node: 7 })
    );

    let missing_heading_level = build_doc_model(manual_output(
        "a",
        vec![
            node(NodeKind::Document, ByteSpan::new(0, 1).unwrap(), vec![1]),
            node(NodeKind::Heading, ByteSpan::new(0, 1).unwrap(), Vec::new()),
        ],
    ));
    assert_eq!(
        missing_heading_level,
        Err(DocModelError::InvalidAstNode { node: 1 })
    );

    let missing_image_attrs = build_doc_model(manual_output(
        "a",
        vec![
            node(NodeKind::Document, ByteSpan::new(0, 1).unwrap(), vec![1]),
            node(NodeKind::Paragraph, ByteSpan::new(0, 1).unwrap(), vec![2]),
            node(NodeKind::Image, ByteSpan::new(0, 1).unwrap(), Vec::new()),
        ],
    ));
    assert_eq!(
        missing_image_attrs,
        Err(DocModelError::InvalidAstNode { node: 2 })
    );

    let bad_source_range = build_doc_model(manual_output(
        "a",
        vec![
            node(NodeKind::Document, ByteSpan::new(0, 1).unwrap(), vec![1]),
            node(NodeKind::Paragraph, ByteSpan::new(0, 1).unwrap(), vec![2]),
            node(NodeKind::Text, ByteSpan::new(0, 5).unwrap(), Vec::new()),
        ],
    ));
    assert!(matches!(bad_source_range, Err(DocModelError::Source(_))));

    let output = manual_output(
        "a",
        vec![node(
            NodeKind::Document,
            ByteSpan::new(0, 1).unwrap(),
            Vec::new(),
        )],
    );
    assert!(build_doc_model(output).is_ok());
}

#[test]
fn cache_keys_and_shareability_follow_the_contract() {
    let fingerprint = |value: &str| DocumentFingerprint::new(value).unwrap();
    let key = |value: &str, parser, options, width| DocLayoutKey {
        doc_model_key: DocModelKey {
            fingerprint: fingerprint(value),
            parser_version: ParserVersion(parser),
            parse_options_version: ParseOptionsVersion(options),
        },
        width,
    };
    assert_eq!(key("a", "0", 1, 80), key("a", "0", 1, 80));
    for other in [
        key("b", "0", 1, 80),
        key("a", "1", 1, 80),
        key("a", "0", 2, 80),
        key("a", "0", 1, 81),
    ] {
        assert_ne!(other, key("a", "0", 1, 80));
    }
    assert_eq!(PARSER_VERSION, ParserVersion("1"));

    fn assert_shareable<T: Send + Sync>() {}
    assert_shareable::<DocModel>();
    assert_shareable::<DocModelKey>();
}

#[test]
fn building_is_deterministic_and_releases_the_ast() {
    let source = "---\ntitle: T\n---\n\n# 标题\n\n正文 [a] $x$\n\n[a]: /url\n";
    let first = build(source);
    let second = build(source);
    assert_eq!(first, second);
    assert_eq!(first.metadata.title.as_deref(), Some("T"));
}

#[test]
fn container_code_reference_and_footnote_edges_build() {
    let quoted = build("> ```\n> code\n> ```\n");
    assert!(all_blocks(&quoted).iter().any(|block| {
        matches!(block.kind, BlockKind::Code { .. })
            && matches!(&block.content, BlockContent::Text(span) if raw(&quoted, *span) == "> code\n")
    }));

    let definition_list = build("[a]: /url\n- \"item\"\n\n[a]\n");
    assert_eq!(definition_list.links.len(), 1);
    assert!(all_blocks(&definition_list).iter().any(|block| {
        matches!(block.kind, BlockKind::Paragraph)
            && raw(&definition_list, block.span) == "\"item\""
    }));
    let definition_quote = build("[a]: /url\n> \"Title\"\n\n[a]\n");
    assert_eq!(definition_quote.links.len(), 1);
    assert!(all_blocks(&definition_quote).iter().any(|block| {
        matches!(block.kind, BlockKind::Paragraph)
            && raw(&definition_quote, block.span) == "\"Title\""
    }));

    for source in [
        "[a&amp;b]: /url\n\n[a&amp;b]\n",
        "[a\\*b]: /url\n\n[a\\*b]\n",
    ] {
        let model = build(source);
        assert_eq!(model.links.len(), 1, "{source:?}");
        assert_eq!(raw(&model, model.links[0].target), "/url");
    }

    let footnote_definition = build("[^a]:\n    [ref]: /url\n\n[ref]\n");
    assert_eq!(footnote_definition.links.len(), 1);
    assert_eq!(
        raw(&footnote_definition, footnote_definition.links[0].target),
        "/url"
    );

    let footnote_label = build("[^a&amp;b]: note\n\n[^a&amp;b]\n");
    assert_eq!(footnote_label.footnotes[0].number, Some(1));
    assert!(all_blocks(&footnote_label).iter().any(|block| {
        inlines(block).iter().any(|item| {
            matches!(
                &item.kind,
                InlineKind::FootnoteRef { label, number: 1 } if label == "a&b"
            )
        })
    }));

    let missing_in_link = build("[link [^missing]](url)\n");
    assert!(diagnostic_codes(&missing_in_link).contains(&"parse.missing_footnote_definition"));
    assert!(all_blocks(&missing_in_link).iter().any(|block| {
        inlines(block).iter().any(|item| {
            matches!(
                &item.kind,
                InlineKind::FootnoteRef { label, number: 1 } if label == "missing"
            )
        })
    }));

    for (source, expected) in [
        ("[x](foo&#35;bar)\n", "bar"),
        ("[x](foo&num;bar)\n", "bar"),
        ("[x](foo\\#bar)\n", "bar"),
    ] {
        let model = build(source);
        let anchor = model.links[0].anchor.unwrap();
        assert_eq!(raw(&model, anchor), expected, "{source:?}");
    }
}

#[test]
fn empty_document_and_untyped_source_still_build() {
    let empty = build("");
    assert!(empty.blocks.is_empty());
    assert!(empty.footnotes.is_empty());
    assert!(empty.links.is_empty());
    assert!(empty.media.is_empty());
    assert!(empty.outline.is_empty());
    assert_eq!(empty.metadata, Default::default());
    assert!(empty.source_map.as_str().is_empty());

    let error = build_doc_model(manual_output(
        "a",
        vec![
            node(NodeKind::Document, ByteSpan::new(0, 1).unwrap(), vec![1]),
            node(NodeKind::Paragraph, ByteSpan::new(0, 1).unwrap(), vec![2]),
            node(NodeKind::Text, ByteSpan::new(0, 1).unwrap(), Vec::new()),
        ],
    ));
    assert!(error.is_ok());
}
