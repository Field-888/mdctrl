use super::super::testing::checked;
use super::super::text::{FieldText, SEPARATOR};
use crate::model::parse_document;

/// Text and source range of every segment, as `text@line:column-line:column`. Segments that stand
/// for a whole range have `~` instead of `@`.
fn segments(field: &FieldText) -> Vec<String> {
    let describe = |segment: &super::super::text::TextSegment| {
        let range = segment.text.start as usize..segment.text.end as usize;
        let (start, end) = (segment.source.start(), segment.source.end());
        let mark = if segment.is_linear { '@' } else { '~' };
        format!(
            "{}{mark}{}:{}-{}:{}",
            &field.text[range],
            start.line(),
            start.column(),
            end.line(),
            end.column()
        )
    };
    field.segments.iter().map(describe).collect()
}

fn body(source: &str) -> FieldText {
    checked(source).body
}

/// Text with visible separators.
fn text(field: &FieldText) -> String {
    field.text.replace(SEPARATOR, "|")
}

#[test]
fn text_keeps_its_way_back_to_the_source() {
    let field = body("见 **中文**检索 &amp; 排序\n");
    assert_eq!(field.text, "见 中文检索 & 排序");
    let expected = [
        "见 @1:1-1:3",
        "中文@1:5-1:7",
        "检索 @1:9-1:12",
        "&~1:12-1:17",
        " 排序@1:17-1:20",
    ];
    assert_eq!(segments(&field), expected);

    let field = body("a\\*b `` c`d `` e&#x6587;\n");
    assert_eq!(field.text, "a*b c`d e文");
    let field = body("组合 e\u{301} 与 é，👩‍👩‍👧 与 🇨🇳\n");
    assert_eq!(segments(&field), ["组合 e\u{301} 与 é，👩‍👩‍👧 与 🇨🇳@1:1-1:21"]);
}

#[test]
fn every_kind_of_block_belongs_to_one_field() {
    let source = "\
# 一级 `码`

段落 ![替代](a.png \"题\") 与[链接](https://example.com/x \"y\")。

- 甲
  - 乙
- [ ] 丙

> 引用

| 左 | 右 |
| --- | --- |
| 上 | 下 |

```rust
fn main() {}
let x = 1;
```

$$
E = mc^2
$$

```mermaid
graph TD
```

<div>标签</div>

> [!note] 提示 **标题**
> 内容

注[^1]

[ref]: https://example.com

## 二级

[^1]: 脚注文字
";
    let texts = checked(source);
    assert_eq!(texts.title.text, "一级 码");
    assert_eq!(text(&texts.headings), "一级 码|二级");
    let body = text(&texts.body);
    let parts: Vec<_> = body.split('|').map(str::trim).collect();
    let expected = [
        "段落 替代  与链接。",
        "甲",
        "乙",
        "丙",
        "引用",
        "左",
        "右",
        "上",
        "下",
        "fn main() {} let x = 1;",
        "E = mc^2",
        "graph TD",
        // Shown like this as well.
        "提示 **标题**",
        "内容",
        "注",
        "脚注文字",
    ];
    assert_eq!(parts, expected);
}

/// The marks of a quote and the indentation of a list are no part of the lines inside.
#[test]
fn lines_do_not_contain_the_marks_of_their_containers() {
    for (source, expected) in [
        (
            "> ```\n> 第一\n> 第二\n> ```\n",
            ["第一@2:3-2:5", "第二@3:3-3:5"],
        ),
        (
            "> [!tip]\n> ```\n> 第一\n>第二\n> ```\n",
            ["第一@3:3-3:5", "第二@4:2-4:4"],
        ),
        (
            "> $$\n> 第一\n> 第二\n> $$\n",
            ["第一@2:3-2:5", "第二@3:3-3:5"],
        ),
        ("> 看 `第一\n> 第二`\n", ["第一@1:6-1:8", "第二@2:3-2:5"]),
        (
            "> ![第一\n> 第二](x.png)\n",
            ["第一@1:5-1:7", "第二@2:3-2:5"],
        ),
        (
            "- ```\n  第一\n  第二\n  ```\n",
            ["第一@2:3-2:5", "第二@3:3-3:5"],
        ),
        (
            "10. > - ```\n    >   第一\n    >   第二\n    >   ```\n",
            ["第一@2:9-2:11", "第二@3:9-3:11"],
        ),
        (
            " - ```\n   第一\n   第二\n   ```\n",
            ["第一@2:4-2:6", "第二@3:4-3:6"],
        ),
        (
            "- a\n    - b\n        - > ```\n          > 第一\n          > 第二\n",
            ["第一@4:13-4:15", "第二@5:13-5:15"],
        ),
        (
            "见[^1]\n\n[^1]: a\n\n    > $$\n    > 第一\n    > 第二\n    > $$\n",
            ["第一@6:7-6:9", "第二@7:7-7:9"],
        ),
        ("> > 第一\n> 第二\n", ["第一@1:5-1:7", "第二@2:3-2:5"]),
    ] {
        let field = body(source);
        let mut found = segments(&field);
        found.retain(|segment| segment.contains('第'));
        assert_eq!(found, expected, "{source:?}");
        assert!(!field.text.contains('>'), "{source:?}");
    }
    // These belong to the content.
    let field = body("> ```\n> > 甲\n>   乙\n> ```\n\n- ```\n  > 丙\n  ```\n\n```\n> 丁\n```\n");
    assert_eq!(text(&field).trim_end(), "> 甲   乙 |> 丙 |> 丁");
}

#[test]
fn text_after_an_unclosed_fence_is_extracted_once() {
    assert_eq!(text(&body("> ```\n> 甲\n\n乙\n")), "甲 |乙");
    assert_eq!(text(&body("- ```\n  甲\n- 乙\n")), "甲 |乙");
}

/// Words are found across a soft line break, but never across two blocks.
#[test]
fn blocks_are_separated_and_lines_are_not() {
    assert_eq!(text(&body("全中\n文\n")), "全中 文");
    assert_eq!(text(&body("全中\r\n文\r\n")), "全中 文");
    assert_eq!(text(&body("全中\n\n文\n")), "全中|文");
    assert_eq!(
        segments(&body("> 全中\n> 文\n")),
        ["全中@1:3-1:5", "文@2:3-2:4"]
    );
    assert_eq!(
        segments(&body("```\n一\n\n二\n```\n")),
        ["一@2:1-2:2", "二@4:1-4:2"]
    );
}

#[test]
fn unusual_white_space_and_control_characters_become_spaces() {
    let field = body("中\u{3000}文\u{a0}检\u{2003}索\u{1}引\u{7f}a\tb\n");
    assert_eq!(field.text, "中 文 检 索 引 a\tb");
    let expected = [
        "中@1:1-1:2",
        " ~1:2-1:3",
        "文@1:3-1:4",
        " ~1:4-1:5",
        "检@1:5-1:6",
        " ~1:6-1:7",
        "索@1:7-1:8",
        " ~1:8-1:9",
        "引@1:9-1:10",
        " ~1:10-1:11",
        "a\tb@1:11-1:14",
    ];
    assert_eq!(segments(&field), expected);
}

#[test]
fn a_byte_order_mark_and_windows_line_endings_do_not_shift_positions() {
    let source = "\u{feff}# 标题\r\n\r\n第一行\r\n第二行\r\n";
    let texts = checked(source);
    assert_eq!(segments(&texts.title), ["标题@1:3-1:5"]);
    assert_eq!(segments(&texts.body), ["第一行@3:1-3:4", "第二行@4:1-4:4"]);
    assert_eq!(texts.source, "# 标题\n\n第一行\n第二行\n");
}

#[test]
fn documents_without_text_are_empty() {
    for source in [
        "",
        "\u{feff}",
        "\n\n",
        "[a]: https://example.com\n",
        "---\n---\n",
    ] {
        let texts = checked(source);
        for field in [&texts.title, &texts.headings, &texts.body, &texts.meta] {
            assert_eq!(field, &FieldText::default(), "{source:?}");
        }
    }
}

/// A title in the front matter replaces the first heading, which is still a heading.
#[test]
fn the_title_comes_from_the_same_place_as_in_the_document() {
    let texts = checked("---\ntitle: 元标题\n---\n# 首标题\n");
    assert_eq!(segments(&texts.title), ["元标题@2:8-2:11"]);
    assert_eq!(texts.headings.text, "首标题");
    assert_eq!(texts.meta.text, "");

    let texts = checked("---\ntitle: 3\n---\n# 首标题\n");
    assert_eq!(segments(&texts.title), ["首标题@4:3-4:6"]);
    assert_eq!(segments(&texts.meta), ["3@2:8-2:9"]);

    assert_eq!(segments(&checked("标题\n===\n").title), ["标题@1:1-1:3"]);
}

/// Counting every position from the start of its line would take minutes here.
#[test]
fn long_lines_take_linear_time() {
    let source = "中&amp;".repeat(200_000);
    let field = body(&source);
    assert_eq!(field.segments.len(), 400_000);
}

/// Every combination of these pieces has to keep the way back to the source.
#[test]
fn any_mixture_of_syntax_keeps_the_mapping() {
    let pieces = [
        "中文",
        "a",
        " ",
        "\n",
        "\n\n",
        "**",
        "`",
        "``",
        "[",
        "](x)",
        "![",
        "&amp;",
        "&#0;",
        "\\",
        "|",
        "> ",
        "- ",
        "# ",
        "> [!tip]- 题\n",
        "```\n",
        "$",
        "$$\n",
        "\r\n",
        "\r",
        "\t",
        "\u{3000}",
        "\u{1}",
        "[^1]",
        "[^1]: ",
        "<b>",
        "---\n",
        "+++\n",
        "title: x\n",
        "k: [a, \"b\"]\n",
        "k = '中'\n",
        "\u{feff}",
        "é",
        "e\u{301}",
        "👩‍👩‍👧",
        "| a | b |\n| - | - |\n",
        "~~",
        "[[x|",
        "]]",
        "    ",
    ];
    // Xorshift, so that a failure can be repeated.
    let mut seed = 0x2545_f491_4f6c_dd1d_u64;
    let mut next = |limit: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        usize::try_from(seed % 1_000_003).unwrap() % limit
    };
    let mut checked_sources = 0;
    for _ in 0..4_000 {
        let count = 1 + next(24);
        let source: String = (0..count).map(|_| pieces[next(pieces.len())]).collect();
        // Such a document is listed without a content.
        if parse_document(source.as_str().into()).is_err() {
            continue;
        }
        if std::panic::catch_unwind(|| checked(&source)).is_err() {
            panic!("{source:?}");
        }
        checked_sources += 1;
    }
    assert!(checked_sources > 3_900, "{checked_sources}");
}
