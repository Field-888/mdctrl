//! Source positions and text conversion through the public API.

use std::sync::Arc;

use mdctrl_protocol::SourcePosition;
use mdctrl_render::source::text::{
    code_span_text, link_target_text, normalize_label, plain_text, raw_text,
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
}
