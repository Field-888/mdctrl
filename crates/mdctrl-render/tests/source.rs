//! Source positions and text conversion through the public API.

use std::sync::Arc;

use mdctrl_protocol::SourcePosition;
use mdctrl_render::source::text::{
    code_span_text, info_string_text, link_target_text, normalize_label, plain_text, raw_text,
};
use mdctrl_render::{ByteSpan, MaterializedText, SourceError, SourceMap};

fn map(source: &str) -> SourceMap {
    SourceMap::new(Arc::from(source)).unwrap()
}

fn position(line: u32, column: u32) -> SourcePosition {
    SourcePosition::new(line, column).unwrap()
}

fn convert(
    source: &str,
    convert: fn(&SourceMap, ByteSpan) -> Result<MaterializedText, SourceError>,
) -> MaterializedText {
    let span = ByteSpan::new(0, source.len() as u32).unwrap();
    convert(&map(source), span).unwrap()
}

#[test]
fn positions_count_scalar_values_and_skip_line_endings() {
    let source = map("标题，a\r\n\n尾");
    assert_eq!(source.line_count(), 3);
    assert_eq!(source.position(3), Ok(position(1, 2)));
    assert_eq!(
        source.position(10),
        Ok(position(1, 5)),
        "CR is the end of the line"
    );
    assert_eq!(
        source.position(11),
        Ok(position(1, 5)),
        "LF is the end of the line"
    );
    assert_eq!(source.position(12), Ok(position(2, 1)));
    assert_eq!(
        source.position(1),
        Err(SourceError::NotCharBoundary { offset: 1 })
    );
    assert_eq!(
        source.position(17),
        Err(SourceError::OutOfBounds { offset: 17 })
    );
    assert_eq!(source.offset(position(1, 5)), Ok(10));
    assert!(source.offset(position(1, 6)).is_err());
    assert!(source.offset(position(4, 1)).is_err());
    assert_eq!(source.line_range(2), ByteSpan::new(12, 12).ok());
    assert_eq!(source.line_range(0), None);
    for offset in [0, 3, 6, 9, 10, 12, 13, 16] {
        let position = source.position(offset).unwrap();
        assert_eq!(source.offset(position), Ok(offset));
    }
}

#[test]
fn byte_order_marks_are_kept_but_not_addressable() {
    let source = map("\u{feff}a\n");
    assert_eq!(source.as_str().len(), 5);
    assert_eq!(
        source.position(0),
        Err(SourceError::OutOfBounds { offset: 0 })
    );
    assert_eq!(source.position(3), Ok(position(1, 1)));
    assert_eq!(source.line_range(1), ByteSpan::new(3, 4).ok());
    assert_eq!(map("").line_count(), 1);
    assert_eq!(map("\u{feff}").line_range(1), ByteSpan::new(3, 3).ok());
}

#[test]
fn converted_text_maps_back_to_the_source() {
    let text = convert(r"\*中&amp;b\n&#x4E2D;&unknown;", plain_text);
    assert_eq!(text.text, r"*中&b\n中&unknown;");
    let offsets = text.source_map.unwrap();
    assert_eq!(offsets.source_offset(0), Some(0));
    assert_eq!(offsets.source_offset(1), Some(2));
    assert_eq!(offsets.source_offset(2), None, "inside a character");
    assert_eq!(offsets.source_span(4, 5), ByteSpan::new(5, 10).ok());

    assert_eq!(convert("普通文本", plain_text).source_map, None);
    assert_eq!(convert("a\r\nb", plain_text).text, "a\nb");
    assert_eq!(convert("a%20b\\(c\\)", link_target_text).text, "a%20b(c)");
    assert_eq!(convert("\\*&amp;", raw_text).text, "\\*&amp;");
}

#[test]
fn code_spans_lose_one_space_of_padding() {
    let padded = convert(" `a`\nb ", code_span_text);
    assert_eq!(padded.text, "`a` b");
    let offsets = padded.source_map.unwrap();
    assert_eq!(offsets.source_span(0, 5), ByteSpan::new(1, 6).ok());
    assert_eq!(convert("  ", code_span_text).text, "  ");
    assert_eq!(convert(" a", code_span_text).text, " a");
}

#[test]
fn labels_ignore_case_and_repeated_whitespace() {
    assert_eq!(normalize_label("  Foo\n BAR "), "foo bar");
    assert_eq!(normalize_label("  Ä\t标题　A  "), "ä 标题 a");
}

#[test]
fn byte_spans_validate_and_report_lengths() {
    assert_eq!(ByteSpan::new(2, 5).unwrap().len(), 3);
    assert!(!ByteSpan::new(2, 5).unwrap().is_empty());
    assert!(ByteSpan::new(2, 2).unwrap().is_empty());
    assert_eq!(
        ByteSpan::new(5, 2),
        Err(SourceError::InvalidSpan { start: 5, end: 2 })
    );
}

#[test]
fn source_maps_cover_bom_lines_and_error_boundaries() {
    let bom = map("\u{feff}标题\r\n\n尾");
    assert_eq!(bom.as_str(), "\u{feff}标题\r\n\n尾");
    assert_eq!(bom.line_count(), 3);
    assert_eq!(bom.position(0), Err(SourceError::OutOfBounds { offset: 0 }));
    assert_eq!(bom.position(1), Err(SourceError::OutOfBounds { offset: 1 }));
    assert_eq!(bom.position(2), Err(SourceError::OutOfBounds { offset: 2 }));
    assert_eq!(
        bom.slice(ByteSpan::new(0, 3).unwrap()),
        Err(SourceError::OutOfBounds { offset: 0 })
    );
    assert_eq!(
        bom.slice(ByteSpan::new(3, 4).unwrap()),
        Err(SourceError::NotCharBoundary { offset: 4 })
    );
    assert_eq!(
        bom.offset(position(1, 1)),
        Ok(3),
        "first column maps after the BOM"
    );
    assert_eq!(bom.line_range(1), ByteSpan::new(3, 9).ok());
    assert_eq!(bom.line_range(2), ByteSpan::new(11, 11).ok());
    assert_eq!(bom.line_range(3), ByteSpan::new(12, 15).ok());
    assert_eq!(bom.line_range(4), None);
    assert_eq!(bom.slice(ByteSpan::new(3, 6).unwrap()).unwrap(), "标");
    assert_eq!(bom.slice(ByteSpan::new(12, 12).unwrap()).unwrap(), "");

    let isolated_cr = map("a\rb");
    assert_eq!(isolated_cr.line_count(), 1);
    assert_eq!(isolated_cr.line_range(1), ByteSpan::new(0, 3).ok());
    assert_eq!(isolated_cr.position(1), Ok(position(1, 2)));
    assert_eq!(isolated_cr.position(2), Ok(position(1, 3)));
    assert_eq!(
        isolated_cr.offset(position(1, 3)),
        Ok(2),
        "isolated CR is a normal source character"
    );

    let trailing = map("a\n");
    assert_eq!(trailing.line_count(), 2);
    assert_eq!(trailing.line_range(1), ByteSpan::new(0, 1).ok());
    assert_eq!(trailing.line_range(2), ByteSpan::new(2, 2).ok());
    assert_eq!(trailing.offset(position(2, 1)), Ok(2));

    let empty = map("");
    assert_eq!(empty.line_count(), 1);
    assert_eq!(empty.line_range(1), ByteSpan::new(0, 0).ok());
    assert_eq!(empty.offset(position(1, 1)), Ok(0));
    assert_eq!(empty.position(0), Ok(position(1, 1)));
    assert!(empty.offset(position(1, 2)).is_err());
    assert!(empty.offset(position(2, 1)).is_err());

    let tab = map("a\tb");
    assert_eq!(tab.position(2), Ok(position(1, 3)));

    assert_eq!(
        map("标题").offset(position(1, 3)),
        Ok(6),
        "columns count scalars, not bytes"
    );
    assert!(map("标题").offset(position(1, 4)).is_err());
    assert_eq!(
        map("a\nb").slice(ByteSpan::new(2, 3).unwrap()).unwrap(),
        "b"
    );
    assert_eq!(
        map("a\nb").slice(ByteSpan::new(3, 4).unwrap()),
        Err(SourceError::OutOfBounds { offset: 4 })
    );
}

#[test]
fn unnamed_and_named_entities_decode_with_source_mapping() {
    let source = map("x&amp;y&NotEqualTilde;&fjlig;&CounterClockwiseContourIntegral;&unknown;");
    let span = ByteSpan::new(0, source.as_str().len() as u32).unwrap();
    let text = plain_text(&source, span).unwrap();
    assert_eq!(text.text, "x&y≂̸fj∳&unknown;");
    let map = text.source_map.unwrap();
    assert_eq!(map.source_offset(0), Some(0));
    assert_eq!(map.source_offset(1), Some(1));
    assert_eq!(map.source_offset(2), Some(1 + "&amp;".len() as u32));
    assert_eq!(map.source_offset(3), Some((1 + "&amp;".len() + 1) as u32));
    let mut previous = 0;
    for offset in 0..=text.text.len() {
        if let Some(source_offset) = map.source_offset(offset) {
            assert!(source_offset >= previous, "offset {offset}");
            previous = source_offset;
        }
    }
    assert_eq!(
        map.source_offset(text.text.len()),
        Some(source.as_str().len() as u32)
    );
    let amp = "&amp;".len() as u32;
    assert_eq!(map.source_span(1, 2), ByteSpan::new(1, 1 + amp).ok());
    let whole = map.source_span(0, text.text.len()).unwrap();
    assert_eq!(whole, span);
    assert!(map.source_span(0, usize::MAX).is_none());

    let multi_text = "&NotEqualTilde;";
    let multi_start = source.as_str().find(multi_text).unwrap() as u32;
    let multi_span = ByteSpan::new(multi_start, multi_start + multi_text.len() as u32).unwrap();
    let multi = plain_text(&source, multi_span).unwrap();
    assert_eq!(multi.text, "≂̸");
    let multi_map = multi.source_map.unwrap();
    assert_eq!(multi_map.source_offset(0), Some(multi_start));
    assert_eq!(
        multi_map.source_offset(multi.text.len()),
        Some(multi_start + multi_text.len() as u32)
    );
    assert_eq!(multi_map.source_span(0, multi.text.len()), Some(multi_span));
    let first_char_end = "≂".len();
    assert_eq!(multi_map.source_offset(first_char_end), None);
    assert!(multi_map.source_span(0, first_char_end).is_none());
    for offset in 0..multi.text.len() {
        assert!(multi_map.source_span(offset, offset + 1).is_none());
    }

    let repeated = convert("&amp;&amp;", plain_text);
    assert_eq!(repeated.text, "&&");
    assert!(repeated.source_map.is_some());
    assert_eq!(convert("ab&c", plain_text).text, "ab&c");
    assert_eq!(convert("ab&c", plain_text).source_map, None);
    assert_eq!(convert(r"\\", plain_text).text, "\\");
    assert_eq!(convert(r"\*", plain_text).text, "*");
    assert_eq!(convert(r"a\ ", plain_text).text, r"a\ ");
}

#[test]
fn numeric_entities_and_escapes_cover_boundaries() {
    let cases = [
        ("&#0;", "\u{fffd}"),
        ("&#x0;", "\u{fffd}"),
        ("&#x4E2D;", "中"),
        ("&#20013;", "中"),
        ("&#xD800;", "\u{fffd}"),
        ("&#xDFFF;", "\u{fffd}"),
        ("&#x110000;", "\u{fffd}"),
        ("&#99999999;", "&#99999999;"),
        ("&#x1234567;", "&#x1234567;"),
        ("&#x4E2D", "&#x4E2D"),
        ("&amp", "&amp"),
        ("&amp;;", "&;"),
    ];
    for (input, expected) in cases {
        assert_eq!(convert(input, plain_text).text, expected, "{input}");
    }
    assert_eq!(convert(r"\&amp;", plain_text).text, "&amp;");
    assert_eq!(convert(r"\&amp;", link_target_text).text, "&amp;");
    assert_eq!(convert("a%20b\\&amp;", link_target_text).text, "a%20b&amp;");
    assert_eq!(
        convert("rust,ignore\\*&amp;", info_string_text).text,
        "rust,ignore*&"
    );
}

#[test]
fn helper_code_span_mapping_and_errors() {
    let cr = convert("a\rb", code_span_text);
    assert_eq!(cr.text, "a b");
    let crlf = convert("a\r\nb", code_span_text);
    assert_eq!(crlf.text, "a b");
    let crlf_map = crlf.source_map.unwrap();
    assert_eq!(crlf_map.source_span(1, 2), ByteSpan::new(1, 3).ok());

    let padded = convert(" a ", code_span_text);
    assert_eq!(padded.text, "a");
    let padded_map = padded.source_map.unwrap();
    assert_eq!(padded_map.source_offset(0), Some(1));
    assert_eq!(padded_map.source_offset(1), Some(2));
    assert_eq!(padded_map.source_span(0, 1), ByteSpan::new(1, 2).ok());

    let spaces = convert("  ", code_span_text);
    assert_eq!(spaces.text, "  ");
    assert_eq!(spaces.source_map, None);
    assert_eq!(convert("", code_span_text).text, "");
    assert_eq!(convert(" ", code_span_text).text, " ");

    let source = map("a");
    let bad = ByteSpan::new(1, 2).unwrap();
    assert_eq!(
        plain_text(&source, bad),
        Err(SourceError::OutOfBounds { offset: 2 })
    );
    let no_map = raw_text(&source, ByteSpan::new(0, 1).unwrap()).unwrap();
    assert_eq!(no_map.text, "a");
    assert!(no_map.source_map.is_none());
}

/// Compares both directions with counting from the start of the line.
#[test]
fn positions_of_long_lines_match_a_plain_count() {
    for unit in ["a", "é", "中", "👩", "a中é👩\t，"] {
        for prefix in ["", "\u{feff}", "x\r\n", "中\n"] {
            for suffix in ["", "\n", "\r\n尾"] {
                let line = unit.repeat(700 / unit.len());
                let source = format!("{prefix}{line}{suffix}");
                let map = map(&source);
                let start = prefix.len();
                let number = 1 + u32::try_from(prefix.matches('\n').count()).unwrap();
                let ends = line.char_indices().map(|(index, _)| index);
                let mut columns = 0;
                for (column, index) in (1..).zip(ends.chain([line.len()])) {
                    let offset = u32::try_from(start + index).unwrap();
                    assert_eq!(map.position(offset), Ok(position(number, column)));
                    assert_eq!(map.offset(position(number, column)), Ok(offset));
                    columns = column;
                }
                for column in [columns + 1, u32::MAX] {
                    assert_eq!(
                        map.offset(position(number, column)),
                        Err(SourceError::InvalidPosition {
                            line: number,
                            column
                        })
                    );
                }
            }
        }
    }
}
