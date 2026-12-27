//! Layout coverage through the public API.

use std::sync::Arc;

use mdctrl_protocol::{SourcePosition, SourceSpan};
use mdctrl_render::keys::DocLayoutKey;
use mdctrl_render::layout::{
    MediaFallback, MediaMetric, MediaMetrics, PixelSize, layout as run_layout,
};
use mdctrl_render::{
    BlockContent, BlockId, BlockKind, ByteSpan, DocBlock, DocModel, DocSpan, InlineItem,
    InlineKind, LayoutError, LineKind, LinkId, MediaKind, ParseOptions, ResolvedStyle, StyleToken,
    TextStyle, build_doc_model, parse,
};
use unicode_segmentation::UnicodeSegmentation;
use unicode_width::UnicodeWidthStr;

fn build_model(source: &str) -> DocModel {
    let parsed = parse(Arc::from(source), &ParseOptions::default()).unwrap();
    build_doc_model(parsed).unwrap()
}

fn layout_text(source: &str, width: u32) -> mdctrl_render::DocLayout {
    let model = build_model(source);
    run_layout(&model, width, &MediaMetrics::default()).unwrap()
}

fn line_text(line: &mdctrl_render::LayoutLine) -> String {
    line.spans.iter().map(|span| span.text.as_str()).collect()
}

fn grapheme_width_sum(text: &str) -> u32 {
    UnicodeSegmentation::graphemes(text, true).fold(0u32, |total, grapheme| {
        let width = u32::try_from(UnicodeWidthStr::width(grapheme)).unwrap_or(u32::MAX);
        total.saturating_add(width)
    })
}

fn assert_line_invariants(layout: &mdctrl_render::DocLayout) {
    assert_eq!(layout.total_lines as usize, layout.lines.len());
    assert_eq!(layout.source_index.line_starts.len(), layout.lines.len());
    assert_eq!(layout.source_index.line_spans.len(), layout.lines.len());
    for line in &layout.lines {
        assert!(
            line.display_width <= layout.width,
            "line wider than layout: {line:?}"
        );
        let width: u32 = line
            .spans
            .iter()
            .fold(0u32, |total, span| total.saturating_add(span.display_width));
        assert_eq!(line.display_width, width, "span width mismatch: {line:?}");
        for span in &line.spans {
            assert_eq!(
                span.display_width,
                grapheme_width_sum(&span.text),
                "span text width mismatch: {span:?}"
            );
            assert!(
                !span.text.chars().any(forbidden),
                "forbidden character in span: {span:?}"
            );
        }
        if line.kind == LineKind::Blank {
            assert_eq!(line.display_width, 0);
            assert!(line.spans.is_empty());
            assert!(line.source_span.is_none());
        }
    }
}

fn forbidden(character: char) -> bool {
    let code = u32::from(character);
    code <= 0x1F
        || character == '\u{7F}'
        || (0x80..=0x9F).contains(&code)
        || (0x202A..=0x202E).contains(&code)
        || (0x2066..=0x2069).contains(&code)
}

fn assert_fragment_contract(model: &DocModel, layout: &mdctrl_render::DocLayout) {
    assert_line_invariants(layout);
    let slice = |span: SourceSpan| {
        let start = model.source_map.offset(span.start()).unwrap();
        let end = model.source_map.offset(span.end()).unwrap();
        model
            .source_map
            .slice(ByteSpan::new(start, end).unwrap())
            .unwrap()
    };
    for line in &layout.lines {
        if let Some(source_span) = line.source_span {
            let _ = slice(source_span);
        }
        for span in &line.spans {
            let Some(source_span) = span.source_span else {
                continue;
            };
            let raw = slice(source_span);
            let same_line = source_span.start().line() == source_span.end().line();
            let columns = source_span
                .end()
                .column()
                .saturating_sub(source_span.start().column());
            let scalars = u32::try_from(span.text.chars().count()).unwrap_or(u32::MAX);
            if same_line && columns == scalars {
                assert!(
                    raw == span.text || scalars == 1,
                    "fragment passes positional check but maps to {raw:?}: {span:?}"
                );
            }
        }
    }
}

#[test]
fn zero_width_and_invalid_blocks_fail() {
    let model = build_model("# 标题\n");
    assert_eq!(
        run_layout(&model, 0, &MediaMetrics::default()),
        Err(LayoutError::ZeroWidth)
    );

    let mut invalid = model.clone();
    invalid.blocks.push(DocBlock {
        id: BlockId(99),
        span: ByteSpan::new(0, 1).unwrap(),
        kind: BlockKind::Rule,
        content: BlockContent::Inlines(Vec::new()),
    });
    assert_eq!(
        run_layout(&invalid, 80, &MediaMetrics::default()),
        Err(LayoutError::InvalidBlockTree { block: BlockId(99) })
    );
}

#[test]
fn grapheme_widths_cover_cjk_combining_emoji_ambiguous_and_tab() {
    let inputs = [
        ("中文", 4),
        ("e\u{301}", 1),
        ("👨‍👩‍👧‍👦", 2),
        ("👍🏽", 2),
        ("🇨🇳", 2),
        ("·", 1),
        ("，", 2),
    ];
    for (text, expected) in inputs {
        let layout = layout_text(text, 20);
        assert_line_invariants(&layout);
        let line = layout
            .lines
            .iter()
            .find(|line| line.kind == LineKind::Text)
            .unwrap();
        assert_eq!(line.display_width, expected, "text {text:?}");
        assert_eq!(line_text(line), text);
    }

    let tabbed = layout_text("x\tA", 20);
    assert_line_invariants(&tabbed);
    let line = &tabbed.lines[0];
    assert_eq!(line.display_width, 5);
    assert_eq!(line_text(line), "x   A");
    let first = &line.spans[0];
    assert_eq!(first.text, "x");
    assert_eq!(first.display_width, 1);
    assert_eq!(line.spans[1].text, "   ");
    assert_eq!(line.spans[1].display_width, 3);

    let tab_second = layout_text("ab\tA", 20);
    assert_eq!(line_text(&tab_second.lines[0]), "ab  A");
    assert_eq!(tab_second.lines[0].display_width, 5);

    let tab_third = layout_text("abc\tA", 20);
    assert_eq!(line_text(&tab_third.lines[0]), "abc A");
    assert_eq!(tab_third.lines[0].display_width, 5);
}

#[test]
fn widths_and_wrapping_preserve_content_across_layout_widths() {
    let source = "# 标题标题标题\n\n中文中文中文，测试（内容）。English words and a long URL https://example.com/path/to/resource?q=1\n\n- 列表项内容\n- 第二项\n\n```rust\nlet value = \"中文中文中文\";\n```\n";
    for width in [40, 60, 80, 100, 120] {
        let layout = layout_text(source, width);
        assert_line_invariants(&layout);
        let all: String = layout.lines.iter().map(line_text).collect();
        for expected in [
            "标题标题标题",
            "中文中文中文",
            "English words",
            "列表项内容",
            "let value",
        ] {
            assert!(
                all.contains(expected),
                "missing {expected:?} at width {width}"
            );
        }
    }
}

#[test]
fn long_urls_hard_break_and_cjk_kinsoku_holds() {
    let url = "https://example.com/very/long/path/without/spaces";
    let layout = layout_text(url, 10);
    assert_line_invariants(&layout);
    assert!(
        layout
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.hard_break")
    );
    let joined: String = layout.lines.iter().map(line_text).collect();
    assert_eq!(joined, url);

    let source = "中文（测试内容），继续测试。另一段（内容）！";
    for width in [6, 8, 10, 12] {
        let layout = layout_text(source, width);
        assert_line_invariants(&layout);
        for line in &layout.lines {
            let text = line_text(line);
            let trimmed = text.trim();
            if let Some(first) = trimmed.chars().next() {
                assert!(
                    !matches!(first, '，' | '。' | '！' | '）'),
                    "closing punctuation at line start ({width}): {text:?}"
                );
            }
            if let Some(last) = trimmed.chars().last() {
                assert!(
                    !matches!(last, '（'),
                    "opening punctuation at line end ({width}): {text:?}"
                );
            }
        }
    }
}

#[test]
fn control_characters_are_replaced_without_splitting_graphemes() {
    let direct = "A\u{1b}B\u{07}C\u{7f}D\u{9b}E\u{202e}F\u{2066}G";
    let layout = layout_text(direct, 80);
    assert_line_invariants(&layout);
    let text: String = layout.lines.iter().map(line_text).collect();
    assert!(!text.chars().any(forbidden));
    assert_eq!(text.matches('\u{FFFD}').count(), 6);
    assert!(
        layout
            .diagnostics
            .iter()
            .filter(|d| d.code == "layout.control_character")
            .count()
            >= 6
    );

    let blocks = "# H\u{1b}\n\n[L\u{07}](url)\n";
    let layout = layout_text(blocks, 80);
    assert_line_invariants(&layout);
    let text: String = layout.lines.iter().map(line_text).collect();
    assert!(!text.chars().any(forbidden));
    assert_eq!(text.matches('\u{FFFD}').count(), 2);
    assert!(
        layout
            .diagnostics
            .iter()
            .filter(|d| d.code == "layout.control_character")
            .count()
            >= 2
    );

    let entities = "x&#27;y&#x9b;z";
    let layout = layout_text(entities, 80);
    let text: String = layout.lines.iter().map(line_text).collect();
    assert!(!text.chars().any(forbidden));
    assert_eq!(text, "x\u{FFFD}y\u{FFFD}z");
    assert!(
        layout
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.control_character")
    );

    let line_separators = "a\u{2028}b\u{2029}c";
    let layout = layout_text(line_separators, 80);
    let text: String = layout.lines.iter().map(line_text).collect();
    assert_eq!(text, "a b c");
    assert!(
        !layout
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.control_character")
    );

    let emoji = "a👨‍👩‍👧‍👦b";
    let layout = layout_text(emoji, 80);
    let text: String = layout.lines.iter().map(line_text).collect();
    assert_eq!(text, emoji);
    assert_eq!(layout.lines[0].display_width, 4);
    assert!(layout.diagnostics.is_empty());

    let code = "```\na\rmid\n```\n";
    let layout = layout_text(code, 80);
    let code_lines: Vec<String> = layout
        .lines
        .iter()
        .filter(|line| line.kind == LineKind::Code)
        .map(line_text)
        .collect();
    assert_eq!(code_lines, ["a", "mid"]);
    assert!(
        !layout
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.control_character")
    );

    let entity_cr = "a&#13;b";
    let layout = layout_text(entity_cr, 80);
    let text: String = layout.lines.iter().map(line_text).collect();
    assert_eq!(text, "a\u{FFFD}b");
    assert_eq!(text.chars().count(), "a\rb".chars().count());
    assert!(
        layout
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.control_character")
    );

    let combined_source = "x\u{1b}\u{301}y";
    let model = build_model(combined_source);
    let layout = run_layout(&model, 80, &MediaMetrics::default()).unwrap();
    assert_fragment_contract(&model, &layout);
    let text: String = layout.lines.iter().map(line_text).collect();
    assert_eq!(text, "x\u{FFFD}\u{301}y");
    assert_eq!(text.chars().count(), combined_source.chars().count());
    let replacement = layout
        .lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .find(|span| span.text == "\u{FFFD}")
        .unwrap();
    let source = replacement.source_span.unwrap();
    assert_eq!((source.start().column(), source.end().column()), (2, 3));
    let diagnostic = layout
        .diagnostics
        .iter()
        .find(|item| item.code == "layout.control_character")
        .unwrap();
    let source = diagnostic.span.unwrap();
    assert_eq!((source.start().column(), source.end().column()), (2, 3));

    for source in [
        "> [!NOTE] a\u{1b}b\n> body\n",
        "| h |\n|---|\n| a\u{1b}b |\n",
        "<div>a\u{1b}b</div>\n",
    ] {
        let layout = layout_text(source, 80);
        assert_line_invariants(&layout);
        let text: String = layout.lines.iter().map(line_text).collect();
        assert!(text.contains('\u{FFFD}'), "{source:?}");
        assert!(!text.chars().any(forbidden), "{source:?}");
        assert!(
            layout
                .diagnostics
                .iter()
                .any(|item| item.code == "layout.control_character"),
            "{source:?}"
        );
    }
}

#[test]
fn fragment_source_mapping_distinguishes_verbatim_and_units() {
    let source = "a&amp;b\t中文";
    let model = build_model(source);
    let layout = run_layout(&model, 80, &MediaMetrics::default()).unwrap();
    assert_line_invariants(&layout);
    let line = &layout.lines[0];
    let texts: Vec<&str> = line.spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(texts, ["a", "&", "b", " ", "中文"]);

    let check = |span: &mdctrl_render::LayoutSpan, expected_text: &str, expected_raw: &str| {
        let source_span = span.source_span.unwrap();
        let start = model.source_map.offset(source_span.start()).unwrap();
        let end = model.source_map.offset(source_span.end()).unwrap();
        let raw = model
            .source_map
            .slice(ByteSpan::new(start, end).unwrap())
            .unwrap();
        assert_eq!(span.text, expected_text);
        assert_eq!(raw, expected_raw);
    };
    check(&line.spans[0], "a", "a");
    check(&line.spans[1], "&", "&amp;");
    check(&line.spans[2], "b", "b");
    check(&line.spans[3], " ", "\t");
    check(&line.spans[4], "中文", "中文");

    let escaped = "x\\.y&#x4e2d;z";
    let model = build_model(escaped);
    let layout = run_layout(&model, 80, &MediaMetrics::default()).unwrap();
    let line = &layout.lines[0];
    let pairs: Vec<(&str, &str)> = line
        .spans
        .iter()
        .map(|span| {
            let source_span = span.source_span.unwrap();
            let start = model.source_map.offset(source_span.start()).unwrap();
            let end = model.source_map.offset(source_span.end()).unwrap();
            (
                span.text.as_str(),
                model
                    .source_map
                    .slice(ByteSpan::new(start, end).unwrap())
                    .unwrap(),
            )
        })
        .collect();
    assert_eq!(
        pairs,
        [
            ("x", "x"),
            (".", "\\."),
            ("y", "y"),
            ("中", "&#x4e2d;"),
            ("z", "z"),
        ]
    );

    let inline_code = "`a\nb`";
    let model = build_model(inline_code);
    let layout = run_layout(&model, 80, &MediaMetrics::default()).unwrap();
    let line = &layout.lines[0];
    assert_eq!(line_text(line), "a b");
    let spans: Vec<&str> = line.spans.iter().map(|span| span.text.as_str()).collect();
    assert_eq!(spans, ["a", " ", "b"]);
    assert_eq!(
        line.spans[1].source_span.map(|span| (
            span.start().line(),
            span.start().column(),
            span.end().line(),
            span.end().column()
        )),
        Some((1, 3, 2, 1))
    );
}

#[test]
fn inline_code_keeps_literal_escapes_entities_and_padding_mapping() {
    let source = r"`a\*b &amp; c`";
    let layout = layout_text(source, 80);
    assert_eq!(line_text(&layout.lines[0]), r"a\*b &amp; c");

    let model = build_model("` a `");
    let layout = run_layout(&model, 80, &MediaMetrics::default()).unwrap();
    assert_fragment_contract(&model, &layout);
    assert_eq!(line_text(&layout.lines[0]), "a");
    let span = &layout.lines[0].spans[0];
    let source_span = span.source_span.unwrap();
    let start = model.source_map.offset(source_span.start()).unwrap();
    let end = model.source_map.offset(source_span.end()).unwrap();
    assert_eq!(
        model
            .source_map
            .slice(ByteSpan::new(start, end).unwrap())
            .unwrap(),
        "a"
    );
}

#[test]
fn transformed_graphemes_keep_cluster_widths_and_fragment_mapping() {
    let zwj_entity = "&#x1F468;&#x200D;&#x1F469;&#x200D;&#x1F467;&#x200D;&#x1F466;";
    let model = build_model(zwj_entity);
    let layout = run_layout(&model, 20, &MediaMetrics::default()).unwrap();
    assert_fragment_contract(&model, &layout);
    assert_eq!(line_text(&layout.lines[0]), "👨‍👩‍👧‍👦");
    assert_eq!(layout.lines[0].display_width, 2);
    assert_eq!(layout.lines[0].spans.len(), 1);

    let combining = build_model("e&#x301;");
    let layout = run_layout(&combining, 20, &MediaMetrics::default()).unwrap();
    assert_fragment_contract(&combining, &layout);
    assert_eq!(line_text(&layout.lines[0]), "e\u{301}");
    assert_eq!(layout.lines[0].display_width, 1);
    assert_eq!(layout.lines[0].spans.len(), 1);

    let ligature = build_model("a&fjlig;b");
    let layout = run_layout(&ligature, 20, &MediaMetrics::default()).unwrap();
    assert_fragment_contract(&ligature, &layout);
    assert_eq!(line_text(&layout.lines[0]), "afjb");
    assert_eq!(layout.lines[0].display_width, 4);
}

#[test]
fn fragment_contract_and_width_invariants_hold_across_widths() {
    let sources = [
        "# 标题\n\n正文 a&amp;b\t中文 *强调* `a\\*b &amp; c` [链接](url)\n\n- [x] 任务项\n  - 嵌套项\n\n> 引用（内容），继续。\n\n> [!NOTE] 提示\n> callout 内容\n\n```rust\nlet value = \"中文中文中文\";\n```\n\n| 名称 | 数值 |\n|---|---|\n| 中文 | 123 |\n\n---\n\n<div>raw &amp; text</div>\n\n公式 $x$ 与图片 ![alt](img.png) 与脚注[^a]。\n\n$$\ny+1\n$$\n\n```mermaid\ngraph TD\n```\n\n[^a]: 脚注（内容）。\n",
        "A\u{1b}\u{301}B e&#x301; 👨‍👩‍👧‍👦 👍🏽 🇨🇳 ·，\n",
        "# 标题\n\n第一行内容较长需要换行\n\n- 列表\n",
    ];
    for source in sources {
        let model = build_model(source);
        for width in [1, 2, 5, 12, 20, 40, 60, 80, 100, 120] {
            let layout = run_layout(&model, width, &MediaMetrics::default()).unwrap();
            assert_fragment_contract(&model, &layout);
        }
    }
}

#[test]
fn deterministic_random_unicode_documents_keep_layout_invariants() {
    let pieces = [
        "a",
        "Z",
        "中",
        "文",
        "（",
        "）",
        "，",
        "。",
        "!",
        "?",
        "·",
        "\u{301}",
        "👨‍👩‍👧‍👦",
        "👍🏽",
        "🇨🇳",
        "\t",
        " ",
        "&amp;",
        "\\.",
        "\u{1b}",
        "\u{7f}",
        "\u{202e}",
        "\u{2028}",
        "&#27;",
        "\u{2029}",
        "-",
        "`",
        "*",
        "_",
        "\\",
        "[",
        "]",
        "#",
        ">",
        "|",
    ];
    let mut state = 0x1234_5678_9abc_def0u64;
    let mut next = |bound: usize| {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        usize::try_from(state >> 33).unwrap_or(0) % bound
    };
    for _ in 0..32 {
        let mut source = String::new();
        let lines = 1 + next(4);
        for line in 0..lines {
            let count = next(32);
            for _ in 0..count {
                source.push_str(pieces[next(pieces.len())]);
            }
            if line + 1 < lines {
                source.push('\n');
            }
        }
        let model = build_model(&source);
        for width in [1, 2, 5, 12, 20, 40, 80] {
            let layout = run_layout(&model, width, &MediaMetrics::default()).unwrap();
            assert_fragment_contract(&model, &layout);
        }
    }
}

#[test]
fn paragraph_heading_styles_and_links_are_resolved() {
    let source = "# 标题\n\n正文 *强调* **加粗** ~~删除~~ `代码` [链接](url) <https://x.test>\n";
    let model = build_model(source);
    let layout = run_layout(&model, 80, &MediaMetrics::default()).unwrap();
    assert_line_invariants(&layout);
    let heading = layout.lines.first().unwrap();
    assert_eq!(line_text(heading), "标题");
    assert_eq!(heading.spans[0].style.token, StyleToken::Heading(1));
    let paragraph = layout
        .lines
        .iter()
        .find(|line| line_text(line).starts_with("正文"))
        .unwrap();
    let styles: Vec<ResolvedStyle> = paragraph.spans.iter().map(|span| span.style).collect();
    assert!(styles.iter().any(|style| style.emphasis));
    assert!(styles.iter().any(|style| style.strong));
    assert!(styles.iter().any(|style| style.strikethrough));
    assert!(styles.iter().any(|style| style.code));
    assert!(styles.iter().any(|style| style.token == StyleToken::Link));
    assert!(
        paragraph
            .spans
            .iter()
            .any(|span| span.link == Some(LinkId(0)))
    );
    let link_span = paragraph
        .spans
        .iter()
        .find(|span| span.text == "链接")
        .unwrap();
    assert_eq!(link_span.link, Some(LinkId(0)));
    let autoclink = paragraph
        .spans
        .iter()
        .find(|span| span.text == "https://x.test")
        .unwrap();
    assert_eq!(autoclink.link, Some(LinkId(1)));
}

#[test]
fn lists_quotes_callouts_rules_and_footnotes_layout_in_order() {
    let source = "1. 第一项\n2. [x] 第二项\n   - 嵌套\n\n> 引用一\n>\n> 引用二\n\n> [!NOTE] 标题\n> 内容\n\n---\n\n正文[^a] 和 [^b]\n\n[^b]: B 说明\n[^a]: A 说明\n";
    let layout = layout_text(source, 40);
    assert_line_invariants(&layout);
    let lines = &layout.lines;
    let texts: Vec<String> = lines.iter().map(line_text).collect();
    assert!(texts.iter().any(|text| text.starts_with("1. 第一项")));
    assert!(texts.iter().any(|text| text.starts_with("2. [x] 第二项")));
    assert!(texts.iter().any(|text| text.contains("- 嵌套")));
    assert!(texts.iter().any(|text| text.starts_with("> 引用一")));
    assert!(texts.iter().any(|text| text.starts_with("> 引用二")));
    assert!(texts.iter().any(|text| text.starts_with("[!NOTE] 标题")));
    assert!(
        texts
            .iter()
            .any(|text| text.trim_start().starts_with("内容"))
    );
    let rule = lines
        .iter()
        .find(|line| line.kind == LineKind::Rule)
        .unwrap();
    assert_eq!(rule.display_width, 40);
    let marker = lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .find(|span| span.text.contains("2. [x] "))
        .unwrap();
    assert_eq!(marker.style.token, StyleToken::Marker);

    let note_a = texts
        .iter()
        .position(|text| text.contains("A 说明"))
        .unwrap();
    let note_b = texts
        .iter()
        .position(|text| text.contains("B 说明"))
        .unwrap();
    assert!(
        note_a < note_b,
        "footnotes must be ordered by number: {texts:?}"
    );
    let foot_refs = texts
        .iter()
        .any(|text| text.contains("[1]") && text.contains("正文"));
    assert!(foot_refs, "{texts:?}");
}

#[test]
fn code_blocks_wrap_and_html_keeps_raw_text() {
    let source = "```rust\nlet value = \"中文中文\";\n\tindent\n```\n\n<div>hello</div>\n";
    let layout = layout_text(source, 12);
    assert_line_invariants(&layout);
    let code_lines: Vec<_> = layout
        .lines
        .iter()
        .filter(|line| line.kind == LineKind::Code)
        .collect();
    assert!(code_lines.len() >= 3);
    assert!(code_lines.iter().all(|line| {
        line.spans
            .iter()
            .all(|span| span.style.token == StyleToken::Code)
    }));
    let code_text: String = code_lines.iter().map(|line| line_text(line)).collect();
    assert!(code_text.contains("let value"));
    assert!(code_text.contains("中文中文"));
    assert!(
        layout
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.code_wrap")
    );

    let html: String = layout.lines.iter().map(line_text).collect();
    assert!(html.contains("<div>hello</div>"));
    let html_span = layout
        .lines
        .iter()
        .flat_map(|line| line.spans.iter())
        .find(|span| span.text.contains("<div>"))
        .unwrap();
    assert_eq!(html_span.style.token, StyleToken::Muted);
}

#[test]
fn code_blocks_keep_indent_and_distinguish_wrap_from_hard_break() {
    let source = "```rust\n    https://example.com/very/long/path\n```\n";
    let layout = layout_text(source, 12);
    assert_line_invariants(&layout);
    let code_lines: Vec<_> = layout
        .lines
        .iter()
        .filter(|line| line.kind == LineKind::Code)
        .collect();
    assert!(code_lines.len() >= 3);
    for line in &code_lines {
        assert!(line_text(line).starts_with("    "));
        assert!(line.display_width <= 12);
    }
    let joined: String = code_lines
        .iter()
        .map(|line| line_text(line).strip_prefix("    ").unwrap().to_owned())
        .collect();
    assert_eq!(joined, "https://example.com/very/long/path");
    assert!(
        layout
            .diagnostics
            .iter()
            .any(|item| item.code == "layout.code_wrap")
    );
    assert!(
        layout
            .diagnostics
            .iter()
            .any(|item| item.code == "layout.hard_break")
    );
    for line in code_lines.iter().skip(1) {
        assert_eq!(line.spans[0].text, "    ");
        assert_eq!(line.spans[0].source_span, None);
    }

    let soft = layout_text("```\nlet value = 1 + 2 + 3;\n```\n", 12);
    assert_line_invariants(&soft);
    assert!(
        soft.diagnostics
            .iter()
            .any(|item| item.code == "layout.code_wrap")
    );
    assert!(
        !soft
            .diagnostics
            .iter()
            .any(|item| item.code == "layout.hard_break")
    );
    let joined: String = soft
        .lines
        .iter()
        .filter(|line| line.kind == LineKind::Code)
        .map(line_text)
        .collect();
    assert_eq!(joined, "let value = 1 + 2 + 3;");
}

#[test]
fn tables_compress_align_and_stack_without_losing_content() {
    let normal = "| 名称 | 数值 |\n|:--|--:|\n| 中文 | 123 |\n| a | b |\n";
    let layout = layout_text(normal, 80);
    assert_line_invariants(&layout);
    let rows: Vec<_> = layout
        .lines
        .iter()
        .filter(|line| line.kind == LineKind::TableRow)
        .collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(rows[0].spans[0].style.token, StyleToken::TableHeader);
    let row_text: Vec<String> = rows.iter().map(|line| line_text(line)).collect();
    assert!(row_text[1].contains("123"));
    assert!(row_text[1].ends_with("123"));
    assert!(
        !layout
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.table_stacked")
    );

    let wide = "| longheader | secondheader |\n|---|---|\n| alpha | beta |\n";
    let stacked = layout_text(wide, 12);
    assert_line_invariants(&stacked);
    assert!(
        stacked
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.table_stacked")
    );
    let text: String = stacked.lines.iter().map(line_text).collect();
    for expected in ["longheader", "secondheader", "alpha", "beta"] {
        assert!(text.contains(expected), "missing {expected}: {text:?}");
    }

    let compressed_source =
        "| one two three | alpha beta gamma |\n|---|---|\n| abcdef | ghijkl |\n";
    let compressed = layout_text(compressed_source, 18);
    assert_line_invariants(&compressed);
    assert!(
        compressed
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.table_compressed")
    );
    let text: String = compressed
        .lines
        .iter()
        .filter(|line| line.kind == LineKind::TableRow)
        .map(line_text)
        .collect();
    assert!(text.contains("abcdef"));
    assert!(text.contains("ghijkl"));

    let header_only = layout_text("| longheader | secondheader |\n|---|---|\n", 12);
    assert_line_invariants(&header_only);
    assert!(
        header_only
            .diagnostics
            .iter()
            .any(|item| item.code == "layout.table_stacked")
    );
    let text: String = header_only.lines.iter().map(line_text).collect();
    assert!(text.contains("longheader"));
    assert!(text.contains("secondheader"));
    assert!(
        header_only
            .lines
            .iter()
            .all(|line| line.spans[0].style.token == StyleToken::TableHeader)
    );
    assert!(
        header_only
            .lines
            .iter()
            .all(|line| line.block_id != BlockId(0))
    );

    let stacked = layout_text("| head | other |\n|---|---|\n| value | data |\n", 8);
    assert!(stacked.lines.iter().all(|line| line.block_id != BlockId(0)));
    assert!(stacked.lines.iter().any(|line| {
        line.spans
            .iter()
            .any(|span| span.style.token == StyleToken::TableHeader)
    }));
    assert!(stacked.lines.iter().any(|line| {
        line.spans
            .iter()
            .any(|span| span.style.token == StyleToken::Text)
    }));
}

#[test]
fn media_fallback_preserves_ids_spans_and_diagnostics() {
    let source = "前 $x$ 后 ![alt](img.png)\n\n$$\ny+1\n$$\n\n```mermaid\ngraph TD\n```\n";
    let model = build_model(source);
    let mut metrics = MediaMetrics::default();
    for media in &model.media {
        metrics.entries.insert(
            media.id,
            MediaMetric {
                kind: media.kind,
                intrinsic: None,
                displayable: false,
                fallback: None,
            },
        );
    }
    let layout = run_layout(&model, 20, &metrics).unwrap();
    assert_line_invariants(&layout);
    let all_text: String = layout.lines.iter().map(line_text).collect();
    assert!(all_text.contains("x"));
    assert!(all_text.contains("alt"));
    assert!(all_text.contains("img.png"));
    assert!(all_text.contains("y+1"));
    assert!(all_text.contains("graph TD"));
    let fallback_count = layout
        .diagnostics
        .iter()
        .filter(|d| d.code == "layout.media_fallback")
        .count();
    assert_eq!(fallback_count, model.media.len());
    assert!(layout.lines.iter().all(|line| line.kind != LineKind::Rule));
    assert!(
        layout
            .lines
            .iter()
            .filter(|line| line_text(line).contains("alt"))
            .all(|line| line.source_span.is_some())
    );

    let mut custom_metrics = metrics.clone();
    let first = model.media[0].id;
    custom_metrics.entries.insert(
        first,
        MediaMetric {
            kind: ModelKindHelper::mismatch(model.media[0].kind),
            intrinsic: Some(PixelSize {
                width: 100,
                height: 50,
            }),
            displayable: false,
            fallback: Some(MediaFallback::Text("CUSTOM".to_owned())),
        },
    );
    let layout = run_layout(&model, 20, &custom_metrics).unwrap();
    let text: String = layout.lines.iter().map(line_text).collect();
    assert!(text.contains("CUSTOM"));
    assert!(
        layout
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.media_unsupported")
    );
    assert!(
        layout
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.media_fallback")
    );

    let image_control = build_model("![alt](img&#27;.png)");
    assert!(
        image_control
            .media
            .iter()
            .any(|node| node.kind == MediaKind::Image)
    );
    let layout = run_layout(&image_control, 20, &MediaMetrics::default()).unwrap();
    assert_fragment_contract(&image_control, &layout);
    let text: String = layout.lines.iter().map(line_text).collect();
    assert!(text.contains("alt"));
    assert!(text.contains('\u{FFFD}'));
    assert!(!text.chars().any(forbidden));
    assert!(
        layout
            .diagnostics
            .iter()
            .any(|item| item.code == "layout.control_character")
    );

    let block_media_id = image_control.media[0].id;
    let span = image_control.media[0].span;
    let block = image_control
        .blocks
        .iter()
        .find(|block| matches!(block.kind, BlockKind::Media { .. }))
        .or_else(|| {
            image_control.blocks.iter().find(|block| {
                matches!(&block.content, BlockContent::Inlines(items) if items.iter().any(|item| matches!(item.kind, InlineKind::Media { media, .. } if media == block_media_id)))
            })
        });
    assert!(block.is_some_and(|block| block.span == span));
}

struct ModelKindHelper;

impl ModelKindHelper {
    fn mismatch(kind: MediaKind) -> MediaKind {
        match kind {
            MediaKind::Formula => MediaKind::Image,
            MediaKind::Image => MediaKind::Mermaid,
            MediaKind::Mermaid => MediaKind::Formula,
        }
    }
}

#[test]
fn invalid_media_and_task_item_inline_content_are_handled() {
    let mut model = build_model("前 $x$ 后");
    let block = model.blocks[0].id;
    model.media.clear();
    assert_eq!(
        run_layout(&model, 20, &MediaMetrics::default()),
        Err(LayoutError::InvalidBlockTree { block })
    );

    let mut model = build_model("a");
    model.blocks = vec![DocBlock {
        id: BlockId(1),
        span: ByteSpan::new(0, 1).unwrap(),
        kind: BlockKind::ListItem { task: Some(true) },
        content: BlockContent::Inlines(vec![InlineItem {
            span: ByteSpan::new(0, 1).unwrap(),
            kind: InlineKind::Span(DocSpan {
                span: ByteSpan::new(0, 1).unwrap(),
                style: TextStyle {
                    emphasis: false,
                    strong: false,
                    strikethrough: false,
                    code: false,
                },
                link: None,
            }),
        }]),
    }];
    let layout = run_layout(&model, 20, &MediaMetrics::default()).unwrap();
    assert_line_invariants(&layout);
    assert_eq!(line_text(&layout.lines[0]), "a");
}

#[test]
fn source_index_tracks_wrapped_and_blank_lines() {
    let source = "# 标题\n\n第一行内容较长需要换行\n\n- 列表\n";
    let model = build_model(source);
    let layout = run_layout(&model, 10, &MediaMetrics::default()).unwrap();
    assert_line_invariants(&layout);
    assert_eq!(
        layout.source_index.span_lines.len(),
        model.source_map.line_count() as usize
    );
    let heading_source = layout.source_index.source_range_for_line(0).unwrap();
    assert_eq!(heading_source.start().line(), 1);

    let position = |line, column| SourcePosition::new(line, column).unwrap();
    let first_line = layout.source_index.line_for_source(position(3, 1));
    assert!(first_line.is_some());
    let range = layout
        .source_index
        .lines_for_source(SourceSpan::new(position(3, 1), position(3, 3)).unwrap())
        .unwrap();
    assert!(range.start <= range.end);
    assert_eq!(layout.source_index.source_range_for_line(999), None);
    assert_eq!(layout.source_index.line_for_source(position(999, 1)), None);
    assert_eq!(
        layout
            .source_index
            .lines_for_source(SourceSpan::new(position(999, 1), position(999, 2)).unwrap()),
        None
    );

    for line in &layout.lines {
        if let Some(span) = line.source_span {
            assert!(model.source_map.offset(span.start()).is_ok());
            assert!(model.source_map.offset(span.end()).is_ok());
        }
        for span in &line.spans {
            if let Some(span) = span.source_span {
                assert!(model.source_map.offset(span.start()).is_ok());
                assert!(model.source_map.offset(span.end()).is_ok());
            }
        }
    }
}

#[test]
fn combining_entity_crlf_and_bom_keep_graheme_widths_and_mapping() {
    let combined = build_model("e&#x301;");
    let layout = run_layout(&combined, 10, &MediaMetrics::default()).unwrap();
    assert_line_invariants(&layout);
    assert_eq!(layout.lines[0].display_width, 1);
    assert_eq!(line_text(&layout.lines[0]), "e\u{301}");
    let source_spans: Vec<SourceSpan> = layout.lines[0]
        .spans
        .iter()
        .filter_map(|span| span.source_span)
        .collect();
    assert!(!source_spans.is_empty());
    for span in &source_spans {
        let start = combined.source_map.offset(span.start()).unwrap();
        let end = combined.source_map.offset(span.end()).unwrap();
        assert!(
            combined
                .source_map
                .slice(ByteSpan::new(start, end).unwrap())
                .is_ok()
        );
    }

    let plain = build_model("\u{feff}a\r\nb\n");
    let layout = run_layout(&plain, 80, &MediaMetrics::default()).unwrap();
    assert_line_invariants(&layout);
    let text: String = layout.lines.iter().map(line_text).collect();
    assert_eq!(text, "a b");
    assert_eq!(
        layout.lines[0].spans[0].source_span.unwrap().start(),
        SourcePosition::new(1, 1).unwrap()
    );

    let ordered = layout_text("9. first\n10. second\n", 80);
    let texts: Vec<String> = ordered.lines.iter().map(line_text).collect();
    let nine = texts.iter().find(|text| text.contains("first")).unwrap();
    let ten = texts.iter().find(|text| text.contains("second")).unwrap();
    assert_eq!(nine.len(), ten.len() - 1);
}

#[test]
fn physical_limit_and_narrow_decorations_emit_diagnostics() {
    let layout = layout_text("中", 1);
    assert_line_invariants(&layout);
    assert_eq!(line_text(&layout.lines[0]), "\u{FFFD}");
    assert!(
        layout
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.physical_limit")
    );

    let narrow_list = layout_text("- 中文\n> 引用\n\n---\n", 2);
    assert_line_invariants(&narrow_list);
    assert!(
        narrow_list
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.decoration_omitted")
    );
    let texts: Vec<String> = narrow_list.lines.iter().map(line_text).collect();
    assert!(texts.iter().any(|text| text == "中"));
    assert!(texts.iter().any(|text| text == "文"));
    assert!(
        !narrow_list
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.physical_limit")
    );

    let over_wide = layout_text("中", 1);
    assert!(
        over_wide
            .diagnostics
            .iter()
            .any(|d| d.code == "layout.physical_limit")
    );
}

#[test]
fn container_code_blocks_strip_source_markers_in_layout() {
    let quoted = layout_text("> ```\n> code\n> ```\n", 80);
    assert_eq!(line_text(&quoted.lines[0]), "> code");
    let listed = layout_text("- ```\n  code\n  ```\n", 80);
    assert_eq!(line_text(&listed.lines[0]), "- code");
    let indented = layout_text(">     indented\n>     line\n", 80);
    let texts: Vec<String> = indented.lines.iter().map(line_text).collect();
    assert_eq!(texts, ["> indented", ">     line"]);
}

#[test]
fn text_after_an_unclosed_fence_is_shown_once() {
    let texts = |source| -> Vec<String> {
        let layout = layout_text(source, 40);
        layout.lines.iter().map(line_text).collect()
    };
    assert_eq!(texts("> ```\n> 代码\n\n后文\n"), ["> 代码", "", "后文"]);
    assert_eq!(texts("- ```\n  代码\n- 后文\n"), ["- 代码", "- 后文"]);
    let diagram = texts("> ```mermaid\n> graph\n\n后文\n").concat();
    assert_eq!(diagram.matches("后文").count(), 1, "{diagram}");
}

#[test]
fn k04_shared_corpus_covers_all_widths_and_generated_decorations() {
    let source = "a&amp;b\t中文 x\\.y&#x4e2d;z `a\nb` x\u{1b}\u{301}y e&#x301;\n\n- item\n\n| a | b |\n|---|---|\n| c | d |\n";
    let model = build_model(source);
    for width in [40, 60, 80, 100, 120] {
        let layout = run_layout(&model, width, &MediaMetrics::default()).unwrap();
        assert_fragment_contract(&model, &layout);
        assert!(
            layout
                .lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| {
                    span.style.token == StyleToken::Marker && span.source_span.is_none()
                })
        );
        assert!(
            layout
                .lines
                .iter()
                .flat_map(|line| &line.spans)
                .any(|span| { span.text == " | " && span.source_span.is_none() })
        );
    }
    let crlf = build_model("\u{feff}a&amp;b\t中文\r\n\r\n- item\r\n");
    for width in [40, 60, 80, 100, 120] {
        let layout = run_layout(&crlf, width, &MediaMetrics::default()).unwrap();
        assert_fragment_contract(&crlf, &layout);
    }
}

#[test]
fn footnotes_sanitize_labels_and_keep_reference_content_on_narrow_widths() {
    let mut source = String::from("1[^a] 2[^b] 3[^c] 4[^d] 5[^e] 6[^f] 7[^g] 8[^h] 9[^i] [^j]\n\n");
    for label in ['a', 'b', 'c', 'd', 'e', 'f', 'g', 'h', 'i', 'j'] {
        source.push_str(&format!("[^{label}]: note {label}\n"));
    }
    let model = build_model(&source);
    let layout = run_layout(&model, 80, &MediaMetrics::default()).unwrap();
    assert_fragment_contract(&model, &layout);
    let text: String = layout.lines.iter().map(line_text).collect();
    assert!(text.contains("[10]"), "{text:?}");

    let control = build_model("a[^x\u{1b}y]");
    let layout = run_layout(&control, 80, &MediaMetrics::default()).unwrap();
    assert_fragment_contract(&control, &layout);
    let text: String = layout.lines.iter().map(line_text).collect();
    assert!(!text.chars().any(forbidden));
    assert!(text.contains('\u{FFFD}'));
    assert!(
        layout
            .diagnostics
            .iter()
            .any(|item| item.code == "layout.control_character")
    );

    let nested = build_model("> [^x\u{1b}]: note\n");
    let layout = run_layout(&nested, 80, &MediaMetrics::default()).unwrap();
    assert_fragment_contract(&nested, &layout);
    let text: String = layout.lines.iter().map(line_text).collect();
    assert!(!text.chars().any(forbidden));
    assert!(text.contains('\u{FFFD}'));
    assert!(
        layout
            .diagnostics
            .iter()
            .any(|item| item.code == "layout.control_character")
    );

    let narrow = layout_text("a[^x]\n\n[^x]: note\n", 2);
    assert_line_invariants(&narrow);
    let text: String = narrow.lines.iter().map(line_text).collect();
    assert!(!text.contains('\u{FFFD}'));
    let blank_index = narrow
        .lines
        .iter()
        .position(|line| line.kind == LineKind::Blank)
        .unwrap_or(narrow.lines.len());
    let main: String = narrow.lines[..blank_index].iter().map(line_text).collect();
    assert_eq!(main, "a[1]");
}

#[test]
fn media_fallback_fragments_obey_k04_mapping() {
    let model = build_model("![a][b]\n\n[b]: bcd\n");
    let layout = run_layout(&model, 80, &MediaMetrics::default()).unwrap();
    assert_fragment_contract(&model, &layout);
    assert_eq!(line_text(&layout.lines[0]), "a (bcd)");

    let model = build_model("$x$");
    let mut metrics = MediaMetrics::default();
    for media in &model.media {
        metrics.entries.insert(
            media.id,
            MediaMetric {
                kind: media.kind,
                intrinsic: None,
                displayable: false,
                fallback: Some(MediaFallback::Text("abc".to_owned())),
            },
        );
    }
    let layout = run_layout(&model, 80, &metrics).unwrap();
    assert_fragment_contract(&model, &layout);
    assert_eq!(line_text(&layout.lines[0]), "abc");
}

#[test]
fn kinsoku_holds_at_hard_break_boundaries() {
    for (source, expected) in [
        ("abcd）", vec!["abc", "d）"]),
        ("abcd，", vec!["abc", "d，"]),
        ("abc(defgh", vec!["abc", "(def", "gh"]),
        ("abc(中", vec!["abc", "(中"]),
    ] {
        let layout = layout_text(source, 4);
        assert_line_invariants(&layout);
        let texts: Vec<String> = layout.lines.iter().map(line_text).collect();
        assert_eq!(texts, expected, "{source:?}");
    }
}

#[test]
fn line_separator_plus_combining_mark_is_not_split_across_lines() {
    let source = "aa\u{2028}\u{301}bb";
    for width in [2, 3] {
        let model = build_model(source);
        let layout = run_layout(&model, width, &MediaMetrics::default()).unwrap();
        assert_fragment_contract(&model, &layout);
        let texts: Vec<String> = layout.lines.iter().map(line_text).collect();
        assert!(
            texts.iter().any(|text| text.contains(" \u{301}")),
            "width {width}: {texts:?}"
        );
        for text in &texts {
            assert!(
                !text.starts_with('\u{301}'),
                "combining mark at line start: {texts:?}"
            );
        }
    }
}

#[test]
fn table_tabs_use_tab_stops_and_require_no_compression_at_exact_width() {
    let source = "| a\tb | c |\n|---|---|\n| x | y |\n";
    let layout = layout_text(source, 9);
    assert_line_invariants(&layout);
    assert!(
        !layout
            .diagnostics
            .iter()
            .any(|item| item.code == "layout.table_compressed")
    );
    let rows: Vec<_> = layout
        .lines
        .iter()
        .filter(|line| line.kind == LineKind::TableRow)
        .collect();
    assert_eq!(rows.len(), 2);
    assert_eq!(rows[0].display_width, 9);
    assert_eq!(line_text(rows[0]), "a   b | c");
    assert!(rows.iter().all(|line| !line_text(line).contains('\t')));
}

#[test]
fn rule_and_callout_headers_keep_source_spans() {
    let model = build_model("para\n\n---\n\n> [!NOTE] 标题\n> 内容\n");
    let layout = run_layout(&model, 20, &MediaMetrics::default()).unwrap();
    let rule = layout
        .lines
        .iter()
        .find(|line| line.kind == LineKind::Rule)
        .unwrap();
    assert!(rule.source_span.is_some());
    let header = layout
        .lines
        .iter()
        .find(|line| line_text(line).ends_with("标题"))
        .unwrap();
    assert!(header.source_span.is_some());
    let rule_source = rule.source_span.unwrap();
    assert_eq!(rule_source.start().line(), 3);
    assert!(
        layout
            .source_index
            .line_for_source(rule_source.start())
            .is_some()
    );
}

#[test]
fn empty_footnote_definition_does_not_leave_a_blank_line() {
    let layout = layout_text("a[^x]\n\n[^x]:\n", 80);
    assert_line_invariants(&layout);
    assert_eq!(line_text(&layout.lines[0]), "a[1]");
    assert!(layout.lines.iter().all(|line| line.kind != LineKind::Blank));
}

#[test]
fn layout_is_deterministic_and_cache_keys_follow_width() {
    let model = build_model("# 标题\n\n正文内容。\n");
    let first = run_layout(&model, 20, &MediaMetrics::default()).unwrap();
    let second = run_layout(&model, 20, &MediaMetrics::default()).unwrap();
    let other_width = run_layout(&model, 10, &MediaMetrics::default()).unwrap();
    assert_eq!(first, second);
    assert_ne!(first.width, other_width.width);
    assert_eq!(first.total_lines, first.lines.len() as u32);
    assert_line_invariants(&first);
    assert_line_invariants(&other_width);

    let key = |width| DocLayoutKey {
        doc_model_key: mdctrl_render::DocModelKey {
            fingerprint: mdctrl_protocol::DocumentFingerprint::new("f").unwrap(),
            parser_version: mdctrl_render::PARSER_VERSION,
            parse_options_version: mdctrl_render::ParseOptionsVersion(1),
        },
        width,
    };
    assert_eq!(key(20), key(20));
    assert_ne!(key(20), key(10));

    fn assert_shareable<T: Send + Sync>() {}
    assert_shareable::<mdctrl_render::DocLayout>();
    assert_shareable::<MediaMetrics>();
}

#[test]
fn manual_invalid_layout_source_ranges_propagate_source_error() {
    let mut model = build_model("a");
    model.blocks = vec![DocBlock {
        id: BlockId(0),
        span: ByteSpan::new(0, 1).unwrap(),
        kind: BlockKind::Paragraph,
        content: BlockContent::Inlines(vec![InlineItem {
            span: ByteSpan::new(0, 5).unwrap(),
            kind: InlineKind::Span(DocSpan {
                span: ByteSpan::new(0, 5).unwrap(),
                style: TextStyle {
                    emphasis: false,
                    strong: false,
                    strikethrough: false,
                    code: false,
                },
                link: None,
            }),
        }]),
    }];
    assert!(matches!(
        run_layout(&model, 20, &MediaMetrics::default()),
        Err(LayoutError::Source(_))
    ));
}

/// Counting every column from the start of the source line would take minutes here.
#[test]
fn long_source_lines_take_linear_time() {
    let text = "lorem 中文，é👩 ".repeat(12_000);
    let text = text.trim_end();
    for source in [text.to_owned(), format!("```\n{text}\n```")] {
        let model = build_model(&source);
        let layout = run_layout(&model, 40, &MediaMetrics::default()).unwrap();
        assert_line_invariants(&layout);
        let shown: String = layout.lines.iter().map(line_text).collect();
        let visible = |text: &str| -> String { text.split_whitespace().collect() };
        assert!(visible(&shown) == visible(text));
        let last = layout.source_index.line_spans.iter().flatten().last();
        let columns = u32::try_from(text.chars().count()).unwrap();
        assert_eq!(last.unwrap().end().column(), columns + 1);
    }
}
