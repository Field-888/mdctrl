//! `comrak` adapter. This is the only module that references `comrak`.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::sync::Arc;

use comrak::nodes::{
    AstNode as ComrakNode, LineColumn, ListType, NodeCode, NodeCodeBlock, NodeMath, NodeValue,
    Sourcepos, TableAlignment as ComrakTableAlignment,
};
use comrak::options::BrokenLinkReference;
use comrak::{Arena, Options, ResolvedReference, parse_document};

use super::diagnostic::{self, ParseIssue};
use super::options::ParseOptions;
use super::{
    Ast, AstNode, AstNodeId, CalloutAttributes, CodeAttributes, FrontmatterAttributes,
    FrontmatterFormat, LinkAttributes, LinkTarget, ListAttributes, MathAttributes, NodeAttributes,
    NodeKind, ParseDiagnostic, ParseError, ParseOutput, ReferenceAttributes,
    TableAlignment as RenderTableAlignment, TableAttributes,
};
use crate::source::text::{normalize_label, plain_text};
use crate::source::{ByteSpan, SourceMap};

const BOM: &str = "\u{feff}";
const WARN_DEPTH: usize = 64;
const MAX_LINE_BYTES: usize = 64 * 1024;

struct LineIndex {
    starts: Vec<usize>,
    ends: Vec<usize>,
    len: usize,
}

impl LineIndex {
    fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut starts = Vec::new();
        let mut ends = Vec::new();
        let mut line_start = 0;
        let mut index = 0;
        while index < bytes.len() {
            match bytes[index] {
                b'\r' => {
                    starts.push(line_start);
                    ends.push(index);
                    if bytes.get(index + 1) == Some(&b'\n') {
                        index += 2;
                    } else {
                        index += 1;
                    }
                    line_start = index;
                }
                b'\n' => {
                    starts.push(line_start);
                    ends.push(index);
                    index += 1;
                    line_start = index;
                }
                _ => index += 1,
            }
        }
        starts.push(line_start);
        ends.push(bytes.len());
        Self {
            starts,
            ends,
            len: bytes.len(),
        }
    }

    fn line_count(&self) -> usize {
        self.starts.len()
    }

    fn start(&self, index: usize) -> Option<usize> {
        self.starts.get(index).copied()
    }

    fn content_end(&self, index: usize) -> Option<usize> {
        self.ends.get(index).copied()
    }

    fn index_at(&self, offset: usize) -> Option<usize> {
        let index = self.starts.partition_point(|start| *start <= offset);
        index
            .checked_sub(1)
            .filter(|index| *index < self.starts.len())
    }

    fn terminator_end(&self, index: usize) -> usize {
        self.starts.get(index + 1).copied().unwrap_or(self.len)
    }

    fn next_start(&self, index: usize) -> Option<usize> {
        self.starts.get(index + 1).copied()
    }
}

fn failure(message: impl Into<String>, span: Option<ByteSpan>) -> ParseError {
    ParseError::ParserFailure {
        message: message.into(),
        span,
    }
}

fn span_opt(start: usize, end: usize) -> Option<ByteSpan> {
    let start = u32::try_from(start).ok()?;
    let end = u32::try_from(end).ok()?;
    ByteSpan::new(start, end).ok()
}

fn span(start: usize, end: usize, message: &str) -> Result<ByteSpan, ParseError> {
    span_opt(start, end).ok_or_else(|| failure(message, None))
}

fn subspan(outer: ByteSpan, relative_start: usize, relative_end: usize) -> Option<ByteSpan> {
    let start = (outer.start() as usize).checked_add(relative_start)?;
    let end = (outer.start() as usize).checked_add(relative_end)?;
    if end > outer.end() as usize {
        return None;
    }
    span_opt(start, end)
}

fn sourcepos_start(
    source: &str,
    content_start: usize,
    lines: &LineIndex,
    position: LineColumn,
) -> Result<usize, String> {
    let line_index = position
        .line
        .checked_sub(1)
        .filter(|index| *index < lines.line_count())
        .ok_or_else(|| format!("source line {} is out of bounds", position.line))?;
    if position.line == 1 && position.column == 1 && content_start > 0 {
        return Ok(content_start);
    }
    if position.column == 0 {
        return Err(format!(
            "source start column is zero at line {}",
            position.line
        ));
    }
    let line_start = lines.starts[line_index];
    let offset = line_start
        .checked_add(position.column - 1)
        .filter(|offset| *offset <= source.len())
        .ok_or_else(|| {
            format!(
                "source start position {}:{} is out of bounds",
                position.line, position.column
            )
        })?;
    if !source.is_char_boundary(offset) {
        return Err(format!(
            "source start position {}:{} is not a character boundary",
            position.line, position.column
        ));
    }
    Ok(offset)
}

fn sourcepos_end(source: &str, lines: &LineIndex, position: LineColumn) -> Result<usize, String> {
    let line_index = position
        .line
        .checked_sub(1)
        .filter(|index| *index < lines.line_count())
        .ok_or_else(|| format!("source line {} is out of bounds", position.line))?;
    let line_start = lines.starts[line_index];
    if position.column == 0 {
        return Ok(if line_index == 0 {
            line_start
        } else {
            lines.ends[line_index - 1]
        });
    }
    let line_end = lines.terminator_end(line_index);
    let offset = line_start
        .checked_add(position.column - 1)
        .filter(|offset| *offset < line_end)
        .ok_or_else(|| {
            format!(
                "source end position {}:{} is out of bounds",
                position.line, position.column
            )
        })?;
    let mut character_start = offset;
    while character_start > line_start && !source.is_char_boundary(character_start) {
        character_start -= 1;
    }
    if !source.is_char_boundary(character_start) {
        return Err(format!(
            "source end position {}:{} is not a character boundary",
            position.line, position.column
        ));
    }
    let character = source[character_start..].chars().next().ok_or_else(|| {
        format!(
            "source end position {}:{} is empty",
            position.line, position.column
        )
    })?;
    let character_end = character_start + character.len_utf8();
    if offset >= character_end {
        return Err(format!(
            "source end position {}:{} is not inside a character",
            position.line, position.column
        ));
    }
    Ok(character_end)
}

fn sourcepos_span(
    source: &str,
    content_start: usize,
    lines: &LineIndex,
    sourcepos: Sourcepos,
) -> Result<ByteSpan, ParseError> {
    let start = sourcepos_start(source, content_start, lines, sourcepos.start)
        .map_err(|message| failure(message, None))?;
    let end = sourcepos_end(source, lines, sourcepos.end)
        .map_err(|message| failure(message, span_opt(start, start)))?;
    if end < start {
        return Err(failure(
            format!("source range ends before it starts: {start}..{end}"),
            span_opt(start, end),
        ));
    }
    span(start, end, "source range does not fit into a byte span")
}

/// Converts the position of a block, which cannot pass the end of its last line.
///
/// `comrak` counts the columns of an expanded tab in front of HTML blocks, and places the cells that
/// a short table row lacks after the end of the line.
fn block_sourcepos_span(
    source: &str,
    content_start: usize,
    lines: &LineIndex,
    mut sourcepos: Sourcepos,
) -> Result<ByteSpan, ParseError> {
    let Sourcepos { start, end } = sourcepos;
    let line = end.line.saturating_sub(1);
    if let (Some(line_start), Some(line_end)) = (lines.start(line), lines.content_end(line)) {
        let length = line_end - line_start;
        if start.line == end.line && start.column > length {
            return span(line_end, line_end, "block does not fit into a byte span");
        }
        sourcepos.end.column = end.column.min(length);
    }
    sourcepos_span(source, content_start, lines, sourcepos)
}

fn trim_range(value: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = value.as_bytes();
    let mut start = start;
    let mut end = end;
    while start < end && bytes.get(start).is_some_and(u8::is_ascii_whitespace) {
        start += 1;
    }
    while end > start && bytes.get(end - 1).is_some_and(u8::is_ascii_whitespace) {
        end -= 1;
    }
    (start, end)
}

fn find_matching_bracket(bytes: &[u8], content_start: usize) -> Option<usize> {
    let mut depth = 1usize;
    let mut index = content_start;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 2,
            b'[' => {
                depth += 1;
                index += 1;
            }
            b']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
                index += 1;
            }
            _ => index += 1,
        }
    }
    None
}

fn find_unescaped(bytes: &[u8], start: usize, target: u8) -> Option<usize> {
    let mut index = start;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index += 2;
            continue;
        }
        if bytes[index] == target {
            return Some(index);
        }
        index += 1;
    }
    None
}

fn skip_inline_whitespace(bytes: &[u8], mut index: usize) -> usize {
    while bytes
        .get(index)
        .is_some_and(|byte| matches!(byte, b' ' | b'\t' | b'\r' | b'\n'))
    {
        index += 1;
    }
    index
}

struct InlineDestination {
    target_start: usize,
    target_end: usize,
    title: Option<(usize, usize)>,
}

fn parse_inline_destination(bytes: &[u8], open_paren: usize) -> Option<InlineDestination> {
    let mut index = skip_inline_whitespace(bytes, open_paren + 1);
    let (target_start, target_end) = if bytes.get(index) == Some(&b'<') {
        index += 1;
        let start = index;
        while index < bytes.len() {
            match bytes[index] {
                b'\\' => index += 2,
                b'>' => break,
                b'\r' | b'\n' => return None,
                _ => index += 1,
            }
        }
        if bytes.get(index) != Some(&b'>') {
            return None;
        }
        let end = index;
        index += 1;
        (start, end)
    } else {
        let start = index;
        let mut depth = 0usize;
        while index < bytes.len() {
            match bytes[index] {
                b'\\' => index = (index + 2).min(bytes.len()),
                b' ' | b'\t' | b'\r' | b'\n' if depth == 0 => break,
                b'(' => {
                    depth += 1;
                    index += 1;
                }
                b')' => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    index += 1;
                }
                _ => index += 1,
            }
        }
        (start, index)
    };
    index = skip_inline_whitespace(bytes, index);
    let mut title = None;
    if let Some(opener) = bytes
        .get(index)
        .copied()
        .filter(|byte| matches!(byte, b'"' | b'\'' | b'('))
    {
        let closer = if opener == b'(' { b')' } else { opener };
        index += 1;
        let start = index;
        while index < bytes.len() {
            if bytes[index] == b'\\' {
                index = (index + 2).min(bytes.len());
                continue;
            }
            if bytes[index] == closer {
                break;
            }
            index += 1;
        }
        if bytes.get(index) != Some(&closer) {
            return None;
        }
        title = Some((start, index));
        index += 1;
        index = skip_inline_whitespace(bytes, index);
    }
    if bytes.get(index) != Some(&b')') {
        return None;
    }
    Some(InlineDestination {
        target_start,
        target_end,
        title,
    })
}

struct ParsedLinkSyntax {
    target: LinkTarget,
    alt: Option<ByteSpan>,
}

fn parse_link_syntax(
    source: &str,
    node_span: ByteSpan,
    is_image: bool,
) -> Option<ParsedLinkSyntax> {
    let raw = source.get(node_span.start() as usize..node_span.end() as usize)?;
    let bytes = raw.as_bytes();
    let open = if is_image {
        if !raw.starts_with("![") {
            return None;
        }
        1
    } else {
        if !raw.starts_with('[') {
            return None;
        }
        0
    };
    let inner_start = open + 1;
    let close = find_matching_bracket(bytes, inner_start)?;
    let alt = if is_image {
        Some(subspan(node_span, inner_start, close)?)
    } else {
        None
    };
    let after = close + 1;
    let target = if bytes.get(after) == Some(&b'(') {
        let destination = parse_inline_destination(bytes, after)?;
        let target_span = subspan(node_span, destination.target_start, destination.target_end)?;
        let title_span = match destination.title {
            Some((start, end)) => Some(subspan(node_span, start, end)?),
            None => None,
        };
        LinkTarget::Inline {
            target: target_span,
            title: title_span,
        }
    } else if bytes.get(after) == Some(&b'[') {
        let second_start = after + 1;
        let second_close = find_unescaped(bytes, second_start, b']')?;
        let label = if second_close > second_start {
            subspan(node_span, second_start, second_close)?
        } else {
            subspan(node_span, inner_start, close)?
        };
        LinkTarget::Reference { label, title: None }
    } else {
        LinkTarget::Reference {
            label: subspan(node_span, inner_start, close)?,
            title: None,
        }
    };
    Some(ParsedLinkSyntax { target, alt })
}

fn normalized_span_label(source_map: &SourceMap, value: ByteSpan) -> Result<String, ParseError> {
    let text = plain_text(source_map, value)
        .map_err(|error| failure(format!("cannot decode label: {error}"), Some(value)))?;
    Ok(normalize_label(&text.text))
}

fn normalized_text_label(
    source_map: &SourceMap,
    node_span: ByteSpan,
    start: usize,
    end: usize,
    fallback: &str,
) -> String {
    subspan(node_span, start, end)
        .and_then(|label| plain_text(source_map, label).ok())
        .map_or_else(
            || normalize_label(fallback),
            |text| normalize_label(&text.text),
        )
}

fn math_content_span(source: &str, node_span: ByteSpan, math: &NodeMath) -> Option<ByteSpan> {
    let raw = source.get(node_span.start() as usize..node_span.end() as usize)?;
    let bytes = raw.as_bytes();
    let left;
    let right;
    if !math.dollar_math {
        if raw.starts_with("$`") && raw.ends_with("`$") {
            left = 2;
            right = 2;
        } else if raw.starts_with('$') && raw.ends_with('$') {
            left = 1;
            right = 1;
        } else {
            return None;
        }
    } else if (raw.starts_with("\\(") && raw.ends_with("\\)"))
        || (raw.starts_with("\\[") && raw.ends_with("\\]"))
    {
        left = 2;
        right = 2;
    } else if raw.starts_with('$') {
        let count = bytes.iter().take_while(|byte| **byte == b'$').count();
        if !(1..=2).contains(&count) {
            return None;
        }
        if bytes.len() < count * 2 {
            return None;
        }
        if !bytes[bytes.len() - count..]
            .iter()
            .all(|byte| *byte == b'$')
        {
            return None;
        }
        left = count;
        right = count;
    } else {
        return None;
    };
    if bytes.len() < left + right {
        return None;
    }
    let content_start = node_span.start() as usize + left;
    let content_end = node_span.end() as usize - right;
    if content_start > content_end
        || !source.is_char_boundary(content_start)
        || !source.is_char_boundary(content_end)
    {
        return None;
    }
    span_opt(content_start, content_end)
}

fn code_block_layout(
    source: &str,
    lines: &LineIndex,
    node_span: ByteSpan,
    block: &NodeCodeBlock,
) -> Option<(ByteSpan, ByteSpan, Option<ByteSpan>)> {
    if !block.fenced {
        return Some((node_span, node_span, None));
    }
    let bytes = source.as_bytes();
    let start = node_span.start() as usize;
    let first_line = lines.index_at(start)?;
    let first_line_end = lines.content_end(first_line)?;
    let mut fence_start = start;
    if bytes.get(fence_start) != Some(&block.fence_char) {
        while fence_start < first_line_end && bytes.get(fence_start) != Some(&block.fence_char) {
            fence_start += 1;
        }
    }
    if bytes.get(fence_start) != Some(&block.fence_char) {
        return None;
    }
    let mut fence_end = fence_start;
    while fence_end < first_line_end && bytes.get(fence_end) == Some(&block.fence_char) {
        fence_end += 1;
    }
    if fence_end - fence_start < block.fence_length {
        return None;
    }
    let mut info_start = fence_end;
    while info_start < first_line_end
        && bytes
            .get(info_start)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
    {
        info_start += 1;
    }
    let mut info_end = first_line_end;
    while info_end > info_start
        && bytes
            .get(info_end - 1)
            .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
    {
        info_end -= 1;
    }
    let info = if info_start < info_end {
        Some(span_opt(info_start, info_end)?)
    } else {
        None
    };
    let content_start = lines.next_start(first_line)?;
    if block.closed {
        // A closed block ends with its closing fence. The indentation in front of the fence belongs
        // to the containers and may be of any width.
        let last_offset = node_span.end().saturating_sub(1) as usize;
        let closing_index = lines
            .index_at(last_offset)
            .filter(|index| *index > first_line)?;
        let content_end = lines.start(closing_index)?;
        let closing_line = bytes.get(content_end..lines.content_end(closing_index)?)?;
        if !ends_with_fence(closing_line, block.fence_char, block.fence_length) {
            return None;
        }
        let content = span_opt(content_start, content_end)?;
        Some((node_span, content, info))
    } else {
        // An unclosed block ends with its innermost container. `comrak` keeps one line of text for
        // each line of the block, but may report the end of the block too early.
        let content_lines = text_line_count(&block.literal);
        if content_lines == 0 {
            let content = span_opt(node_span.end() as usize, node_span.end() as usize)?;
            return Some((node_span, content, info));
        }
        let last_line = first_line
            .checked_add(content_lines)
            .filter(|index| *index < lines.line_count())?;
        let content_end = lines.terminator_end(last_line);
        let extended = span_opt(node_span.start() as usize, content_end)?;
        let content = span_opt(content_start, content_end)?;
        Some((extended, content, info))
    }
}

/// Number of lines in `text`. The last line may lack its line ending.
fn text_line_count(text: &str) -> usize {
    let lines = LineIndex::new(text);
    let ends_with_line_ending = lines.starts.last() == Some(&lines.len);
    lines.line_count() - usize::from(ends_with_line_ending)
}

/// Extends the ranges of containers that end before their last child does.
///
/// Children always follow their parent in `nodes`.
fn cover_children(nodes: &mut [AstNode]) -> Result<(), ParseError> {
    for id in (0..nodes.len()).rev() {
        let node = &nodes[id];
        let end = node
            .children
            .iter()
            .map(|child| nodes[*child as usize].span.end())
            .fold(node.span.end(), u32::max);
        if end > node.span.end() {
            let start = node.span.start() as usize;
            nodes[id].span = span(
                start,
                end as usize,
                "container does not fit into a byte span",
            )?;
        }
    }
    Ok(())
}

fn ends_with_fence(line: &[u8], fence_char: u8, fence_length: usize) -> bool {
    line.iter()
        .rev()
        .skip_while(|byte| matches!(byte, b' ' | b'\t'))
        .take_while(|byte| **byte == fence_char)
        .count()
        >= fence_length
}

fn frontmatter_layout(
    source: &str,
    lines: &LineIndex,
    node_span: ByteSpan,
) -> Option<(FrontmatterFormat, ByteSpan)> {
    let start = node_span.start() as usize;
    let raw = source.get(start..node_span.end() as usize)?;
    let (format, delimiter) = if raw.starts_with("---") {
        (FrontmatterFormat::Yaml, "---")
    } else if raw.starts_with("+++") {
        (FrontmatterFormat::Toml, "+++")
    } else {
        return None;
    };
    let first_line = lines.index_at(start)?;
    let first_end = lines.content_end(first_line)?;
    let opening = source.get(start..first_end)?;
    if opening != delimiter {
        return None;
    }
    let content_start = lines.next_start(first_line)?;
    let last_offset = node_span.end().saturating_sub(1) as usize;
    let last_line = lines.index_at(last_offset)?;
    let mut closing_start = None;
    let mut line = first_line + 1;
    while line <= last_line {
        let line_start = lines.start(line)?;
        let line_end = lines.content_end(line)?;
        if source.get(line_start..line_end) == Some(delimiter) {
            closing_start = Some(line_start);
            break;
        }
        line += 1;
    }
    let closing_start = closing_start?;
    if closing_start < content_start {
        return None;
    }
    let content = span_opt(content_start, closing_start)?;
    Some((format, content))
}

fn callout_kind_span(source: &str, node_span: ByteSpan) -> Option<ByteSpan> {
    let raw = source.get(node_span.start() as usize..node_span.end() as usize)?;
    let line_end = raw.find(['\r', '\n']).unwrap_or(raw.len());
    let line = raw.get(..line_end)?;
    let header_start = line.find("[!")? + 2;
    let close = line.get(header_start..)?.find(']')? + header_start;
    let payload_end = line
        .get(header_start..close)?
        .find('|')
        .map_or(close, |pipe| header_start + pipe);
    let (start, end) = trim_range(line, header_start, payload_end);
    if start >= end {
        return None;
    }
    subspan(node_span, start, end)
}

fn wiki_target_span(source: &str, node_span: ByteSpan) -> Option<ByteSpan> {
    let raw = source.get(node_span.start() as usize..node_span.end() as usize)?;
    let inner_start = if raw.starts_with("![[") {
        3
    } else if raw.starts_with("[[") {
        2
    } else {
        return None;
    };
    if !raw.ends_with("]]") {
        return None;
    }
    let inner_end = raw.len() - 2;
    if inner_start > inner_end {
        return None;
    }
    let inner = raw.get(inner_start..inner_end)?;
    let (start, end) = if let Some(pipe) = inner.find('|') {
        trim_range(raw, inner_start, inner_start + pipe)
    } else {
        trim_range(raw, inner_start, inner_end)
    };
    if start >= end {
        return None;
    }
    subspan(node_span, start, end)
}

fn footnote_label_span(source: &str, node_span: ByteSpan) -> Option<ByteSpan> {
    let raw = source.get(node_span.start() as usize..node_span.end() as usize)?;
    let marker = raw.find("[^")?;
    let start = marker + 2;
    let line_end = raw
        .get(start..)?
        .find(['\r', '\n'])
        .map_or(raw.len(), |offset| start + offset);
    let close = raw.get(start..line_end)?.find(']')? + start;
    if close == start {
        return None;
    }
    subspan(node_span, start, close)
}

fn map_table_alignment(value: ComrakTableAlignment) -> RenderTableAlignment {
    match value {
        ComrakTableAlignment::None => RenderTableAlignment::None,
        ComrakTableAlignment::Left => RenderTableAlignment::Left,
        ComrakTableAlignment::Center => RenderTableAlignment::Center,
        ComrakTableAlignment::Right => RenderTableAlignment::Right,
    }
}

struct Mapped {
    kind: NodeKind,
    span: ByteSpan,
    attributes: NodeAttributes,
    include_children: bool,
    skip_callout_title: bool,
    collect_text: bool,
}

impl Mapped {
    fn new(kind: NodeKind, span: ByteSpan, attributes: NodeAttributes) -> Self {
        Self {
            kind,
            span,
            attributes,
            include_children: true,
            skip_callout_title: false,
            collect_text: false,
        }
    }

    fn leaf(kind: NodeKind, span: ByteSpan, attributes: NodeAttributes) -> Self {
        let mut mapped = Self::new(kind, span, attributes);
        mapped.include_children = false;
        mapped
    }

    fn fallback(span: ByteSpan) -> Self {
        Self::leaf(NodeKind::Text, span, NodeAttributes::default())
    }
}

struct Job<'a> {
    node: &'a ComrakNode<'a>,
    depth: usize,
    parent: AstNodeId,
    scan_refs: bool,
    footnote_only: bool,
}

struct Converter<'a> {
    source: &'a str,
    content_start: usize,
    lines: LineIndex,
    options: &'a ParseOptions,
    nodes: Vec<AstNode>,
    diagnostics: Vec<ParseDiagnostic>,
    warned_depth: bool,
    has_unclosed_code: bool,
    footnote_labels: Vec<ByteSpan>,
    text_spans: Vec<ByteSpan>,
    footnote_text_spans: Vec<ByteSpan>,
}

impl<'a> Converter<'a> {
    fn new(source: &'a str, options: &'a ParseOptions) -> Self {
        let content_start = if source.starts_with(BOM) {
            BOM.len()
        } else {
            0
        };
        Self {
            source,
            content_start,
            lines: LineIndex::new(source),
            options,
            nodes: Vec::new(),
            diagnostics: Vec::new(),
            warned_depth: false,
            has_unclosed_code: false,
            footnote_labels: Vec::new(),
            text_spans: Vec::new(),
            footnote_text_spans: Vec::new(),
        }
    }

    fn raw(&self, value: ByteSpan) -> &'a str {
        &self.source[value.start() as usize..value.end() as usize]
    }

    fn span(&self, sourcepos: Sourcepos) -> Result<ByteSpan, ParseError> {
        sourcepos_span(self.source, self.content_start, &self.lines, sourcepos)
    }

    fn span_option(&self, sourcepos: Sourcepos) -> Option<ByteSpan> {
        self.span(sourcepos).ok()
    }

    fn push_diagnostic(&mut self, issue: ParseIssue, span: Option<ByteSpan>) {
        self.diagnostics.push(diagnostic::diagnostic(issue, span));
    }

    fn fallback(&mut self, span: ByteSpan, issue: Option<ParseIssue>) -> Mapped {
        if let Some(issue) = issue {
            self.push_diagnostic(issue, Some(span));
        }
        Mapped::fallback(span)
    }

    fn convert_root<'b>(&mut self, root: &'b ComrakNode<'b>) -> Result<Ast, ParseError> {
        let root_span = span(
            self.content_start,
            self.source.len(),
            "document span does not fit into a byte span",
        )?;
        if self.options.limits.max_nodes == 0 {
            return Err(ParseError::NodeLimitExceeded {
                limit: 0,
                span: Some(root_span),
            });
        }
        self.nodes.push(AstNode {
            kind: NodeKind::Document,
            span: root_span,
            children: Vec::new(),
            attributes: NodeAttributes::default(),
        });
        let mut stack = Vec::new();
        let mut root_children: Vec<&'b ComrakNode<'b>> = root.children().collect();
        for child in root_children.drain(..).rev() {
            stack.push(Job {
                node: child,
                depth: 1,
                parent: 0,
                scan_refs: true,
                footnote_only: false,
            });
        }
        while let Some(job) = stack.pop() {
            if job.depth > self.options.limits.max_depth {
                let trigger = self.span_option(job.node.data().sourcepos);
                return Err(ParseError::DepthLimitExceeded {
                    limit: self.options.limits.max_depth,
                    span: trigger,
                });
            }
            if job.depth > WARN_DEPTH && !self.warned_depth {
                if let Some(trigger) = self.span_option(job.node.data().sourcepos) {
                    self.push_diagnostic(ParseIssue::DeepNesting, Some(trigger));
                }
                self.warned_depth = true;
            }
            let mapped = self.map_node(job.node)?;
            let kind = mapped.kind;
            let node_span = mapped.span;
            let include_children = mapped.include_children;
            let skip_callout_title = mapped.skip_callout_title;
            let collect_text = mapped.collect_text;
            if self.nodes.len() >= self.options.limits.max_nodes {
                return Err(ParseError::NodeLimitExceeded {
                    limit: self.options.limits.max_nodes,
                    span: Some(node_span),
                });
            }
            let id = u32::try_from(self.nodes.len())
                .map_err(|_| failure("syntax tree has too many nodes", Some(node_span)))?;
            self.nodes.push(AstNode {
                kind,
                span: node_span,
                children: Vec::new(),
                attributes: mapped.attributes,
            });
            self.nodes[job.parent as usize].children.push(id);
            if include_children {
                let child_scan = job.scan_refs
                    && !matches!(
                        kind,
                        NodeKind::Link | NodeKind::Image | NodeKind::WikiLink | NodeKind::Autolink
                    );
                let child_footnote_only =
                    job.footnote_only || (job.scan_refs && matches!(kind, NodeKind::Link));
                let mut children: Vec<&ComrakNode<'_>> = job
                    .node
                    .children()
                    .filter(|child| {
                        !skip_callout_title
                            || !matches!(&child.data().value, NodeValue::CalloutTitle)
                    })
                    .collect();
                for child in children.drain(..).rev() {
                    stack.push(Job {
                        node: child,
                        depth: job.depth + 1,
                        parent: id,
                        scan_refs: child_scan,
                        footnote_only: child_footnote_only,
                    });
                }
            }
            if job.scan_refs && collect_text {
                self.text_spans.push(node_span);
            } else if job.footnote_only && collect_text {
                self.footnote_text_spans.push(node_span);
            }
        }
        if self.has_unclosed_code {
            cover_children(&mut self.nodes)?;
        }
        Ok(Ast {
            nodes: std::mem::take(&mut self.nodes),
            root: 0,
        })
    }

    fn map_node<'b>(&mut self, node: &'b ComrakNode<'b>) -> Result<Mapped, ParseError> {
        let data = node.data();
        let value = &data.value;
        let base_span = if value.block() {
            block_sourcepos_span(self.source, self.content_start, &self.lines, data.sourcepos)?
        } else {
            self.span(data.sourcepos)?
        };
        match value {
            NodeValue::Document => Ok(Mapped::new(
                NodeKind::Document,
                base_span,
                NodeAttributes::default(),
            )),
            NodeValue::FrontMatter(_) => {
                let Some((format, content)) =
                    frontmatter_layout(self.source, &self.lines, base_span)
                else {
                    return Ok(self.fallback(base_span, Some(ParseIssue::InvalidFrontmatter)));
                };
                let attributes = NodeAttributes {
                    frontmatter: Some(FrontmatterAttributes { format, content }),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::leaf(NodeKind::Frontmatter, base_span, attributes))
            }
            NodeValue::BlockQuote => Ok(Mapped::new(
                NodeKind::BlockQuote,
                base_span,
                NodeAttributes::default(),
            )),
            NodeValue::List(list) => {
                let attributes = NodeAttributes {
                    list: Some(ListAttributes {
                        ordered: matches!(list.list_type, ListType::Ordered),
                        start: u32::try_from(list.start).unwrap_or(u32::MAX),
                        tight: list.tight,
                    }),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::new(NodeKind::List, base_span, attributes))
            }
            NodeValue::Item(_) => Ok(Mapped::new(
                NodeKind::ListItem,
                base_span,
                NodeAttributes::default(),
            )),
            NodeValue::TaskItem(task) => {
                let attributes = NodeAttributes {
                    task: Some(task.symbol.is_some()),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::new(NodeKind::ListItem, base_span, attributes))
            }
            NodeValue::CodeBlock(block) => {
                let Some((layout_span, content, info)) =
                    code_block_layout(self.source, &self.lines, base_span, block)
                else {
                    return Ok(self.fallback(base_span, Some(ParseIssue::UnsupportedSyntax)));
                };
                self.has_unclosed_code |= block.fenced && !block.closed;
                let mut info = info;
                if let Some(info_span) = info {
                    let info_text = self.raw(info_span);
                    let first_token = info_text.split_whitespace().next().unwrap_or("");
                    if block.fenced && first_token.eq_ignore_ascii_case("math") {
                        if self.options.extensions.math {
                            let attributes = NodeAttributes {
                                math: Some(MathAttributes { content }),
                                ..NodeAttributes::default()
                            };
                            return Ok(Mapped::leaf(NodeKind::MathBlock, layout_span, attributes));
                        }
                        self.push_diagnostic(ParseIssue::ExtensionDisabled, Some(info_span));
                        info = None;
                    } else if first_token.eq_ignore_ascii_case("mermaid")
                        && !self.options.extensions.mermaid
                    {
                        self.push_diagnostic(ParseIssue::ExtensionDisabled, Some(info_span));
                        info = None;
                    }
                }
                let attributes = NodeAttributes {
                    code: Some(CodeAttributes {
                        content,
                        fenced: block.fenced,
                        info,
                    }),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::leaf(NodeKind::CodeBlock, layout_span, attributes))
            }
            NodeValue::HtmlBlock(_) => Ok(Mapped::leaf(
                NodeKind::HtmlBlock,
                base_span,
                NodeAttributes::default(),
            )),
            NodeValue::Paragraph => {
                let children: Vec<&'b ComrakNode<'b>> = node.children().collect();
                if children.len() == 1 {
                    let child = children[0];
                    let child_data = child.data();
                    if let NodeValue::Math(math) = &child_data.value
                        && math.display_math
                    {
                        let math_span = self.span(child_data.sourcepos)?;
                        let Some(content) = math_content_span(self.source, math_span, math) else {
                            return Ok(self.fallback(math_span, Some(ParseIssue::InvalidMath)));
                        };
                        let attributes = NodeAttributes {
                            math: Some(MathAttributes { content }),
                            ..NodeAttributes::default()
                        };
                        return Ok(Mapped::leaf(NodeKind::MathBlock, math_span, attributes));
                    }
                }
                Ok(Mapped::new(
                    NodeKind::Paragraph,
                    base_span,
                    NodeAttributes::default(),
                ))
            }
            NodeValue::Heading(heading) => {
                let attributes = NodeAttributes {
                    level: Some(heading.level.clamp(1, 6)),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::new(NodeKind::Heading, base_span, attributes))
            }
            NodeValue::ThematicBreak => Ok(Mapped::leaf(
                NodeKind::ThematicBreak,
                base_span,
                NodeAttributes::default(),
            )),
            NodeValue::FootnoteDefinition(_) => {
                let Some(label) = footnote_label_span(self.source, base_span) else {
                    return Ok(self.fallback(base_span, Some(ParseIssue::UnsupportedSyntax)));
                };
                self.footnote_labels.push(label);
                let attributes = NodeAttributes {
                    footnote_label: Some(label),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::new(
                    NodeKind::FootnoteDefinition,
                    base_span,
                    attributes,
                ))
            }
            NodeValue::Table(table) => {
                let mut alignments: Vec<RenderTableAlignment> = table
                    .alignments
                    .iter()
                    .copied()
                    .map(map_table_alignment)
                    .collect();
                if alignments.len() < table.num_columns {
                    alignments.resize(table.num_columns, RenderTableAlignment::None);
                }
                let attributes = NodeAttributes {
                    table: Some(TableAttributes { alignments }),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::new(NodeKind::Table, base_span, attributes))
            }
            NodeValue::TableRow(_) => Ok(Mapped::new(
                NodeKind::TableRow,
                base_span,
                NodeAttributes::default(),
            )),
            NodeValue::TableCell => Ok(Mapped::new(
                NodeKind::TableCell,
                base_span,
                NodeAttributes::default(),
            )),
            NodeValue::Text(_) => {
                let mut mapped = Mapped::leaf(NodeKind::Text, base_span, NodeAttributes::default());
                mapped.collect_text = true;
                Ok(mapped)
            }
            NodeValue::SoftBreak | NodeValue::LineBreak => {
                let offset = break_offset(self.source, base_span);
                let zero_span = span_opt(offset, offset)
                    .ok_or_else(|| failure("break offset is out of bounds", Some(base_span)))?;
                let kind = if matches!(value, NodeValue::SoftBreak) {
                    NodeKind::SoftBreak
                } else {
                    NodeKind::HardBreak
                };
                Ok(Mapped::leaf(kind, zero_span, NodeAttributes::default()))
            }
            NodeValue::Code(code) => {
                let Some(content) = code_span_content(base_span, code) else {
                    return Ok(self.fallback(base_span, Some(ParseIssue::UnsupportedSyntax)));
                };
                let attributes = NodeAttributes {
                    code: Some(CodeAttributes {
                        content,
                        fenced: false,
                        info: None,
                    }),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::leaf(NodeKind::Code, base_span, attributes))
            }
            NodeValue::HtmlInline(_) => Ok(Mapped::leaf(
                NodeKind::HtmlInline,
                base_span,
                NodeAttributes::default(),
            )),
            NodeValue::Emph => Ok(Mapped::new(
                NodeKind::Emphasis,
                base_span,
                NodeAttributes::default(),
            )),
            NodeValue::Strong => Ok(Mapped::new(
                NodeKind::Strong,
                base_span,
                NodeAttributes::default(),
            )),
            NodeValue::Strikethrough => Ok(Mapped::new(
                NodeKind::Strikethrough,
                base_span,
                NodeAttributes::default(),
            )),
            NodeValue::Link(_) => {
                let raw = self.raw(base_span);
                let is_angle = raw.starts_with('<') && raw.ends_with('>');
                let is_bare = !raw.starts_with('[') && !raw.starts_with('<');
                let target = if is_angle {
                    let Some(inner) = subspan(base_span, 1, raw.len().saturating_sub(1)) else {
                        return Ok(self.fallback(base_span, Some(ParseIssue::UnsupportedSyntax)));
                    };
                    inner
                } else if is_bare {
                    base_span
                } else {
                    let Some(parsed) = parse_link_syntax(self.source, base_span, false) else {
                        return Ok(self.fallback(base_span, Some(ParseIssue::UnsupportedSyntax)));
                    };
                    let attributes = NodeAttributes {
                        link: Some(LinkAttributes {
                            target: parsed.target,
                            alt: None,
                        }),
                        ..NodeAttributes::default()
                    };
                    return Ok(Mapped::new(NodeKind::Link, base_span, attributes));
                };
                let attributes = NodeAttributes {
                    link: Some(LinkAttributes {
                        target: LinkTarget::Inline {
                            target,
                            title: None,
                        },
                        alt: None,
                    }),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::new(NodeKind::Autolink, base_span, attributes))
            }
            NodeValue::Image(_) => {
                if !self.options.extensions.images {
                    self.push_diagnostic(ParseIssue::ExtensionDisabled, Some(base_span));
                    return Ok(Mapped::fallback(base_span));
                }
                let Some(parsed) = parse_link_syntax(self.source, base_span, true) else {
                    return Ok(self.fallback(base_span, Some(ParseIssue::UnsupportedSyntax)));
                };
                let attributes = NodeAttributes {
                    link: Some(LinkAttributes {
                        target: parsed.target,
                        alt: parsed.alt,
                    }),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::new(NodeKind::Image, base_span, attributes))
            }
            NodeValue::FootnoteReference(_) => {
                let Some(label) = footnote_label_span(self.source, base_span) else {
                    return Ok(self.fallback(base_span, Some(ParseIssue::UnsupportedSyntax)));
                };
                let attributes = NodeAttributes {
                    footnote_label: Some(label),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::leaf(
                    NodeKind::FootnoteReference,
                    base_span,
                    attributes,
                ))
            }
            NodeValue::Math(math) => {
                let Some(content) = math_content_span(self.source, base_span, math) else {
                    return Ok(self.fallback(base_span, Some(ParseIssue::InvalidMath)));
                };
                let attributes = NodeAttributes {
                    math: Some(MathAttributes { content }),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::leaf(NodeKind::MathInline, base_span, attributes))
            }
            NodeValue::WikiLink(_) => {
                if !self.options.extensions.wikilinks {
                    self.push_diagnostic(ParseIssue::ExtensionDisabled, Some(base_span));
                    return Ok(Mapped::fallback(base_span));
                }
                let Some(target) = wiki_target_span(self.source, base_span) else {
                    return Ok(self.fallback(base_span, Some(ParseIssue::InvalidWikiLink)));
                };
                let attributes = NodeAttributes {
                    link: Some(LinkAttributes {
                        target: LinkTarget::Inline {
                            target,
                            title: None,
                        },
                        alt: None,
                    }),
                    ..NodeAttributes::default()
                };
                Ok(Mapped::new(NodeKind::WikiLink, base_span, attributes))
            }
            NodeValue::Callout(_) => {
                let Some(kind_span) = callout_kind_span(self.source, base_span) else {
                    self.push_diagnostic(ParseIssue::InvalidCallout, Some(base_span));
                    let mut mapped =
                        Mapped::new(NodeKind::BlockQuote, base_span, NodeAttributes::default());
                    mapped.skip_callout_title = true;
                    return Ok(mapped);
                };
                let mut title = None;
                for child in node.children() {
                    let child_data = child.data();
                    if matches!(child_data.value, NodeValue::CalloutTitle) {
                        title = Some(self.span(child_data.sourcepos)?);
                        break;
                    }
                }
                let attributes = NodeAttributes {
                    callout: Some(CalloutAttributes {
                        kind: kind_span,
                        title,
                    }),
                    ..NodeAttributes::default()
                };
                let mut mapped = Mapped::new(NodeKind::Callout, base_span, attributes);
                mapped.skip_callout_title = true;
                Ok(mapped)
            }
            _ => Ok(self.fallback(base_span, Some(ParseIssue::UnsupportedSyntax))),
        }
    }
}

fn break_offset(source: &str, node_span: ByteSpan) -> usize {
    let bytes = &source.as_bytes()[node_span.start() as usize..node_span.end() as usize];
    bytes
        .iter()
        .position(|byte| matches!(byte, b'\r' | b'\n'))
        .map_or(node_span.start() as usize, |offset| {
            node_span.start() as usize + offset
        })
}

fn code_span_content(node_span: ByteSpan, code: &NodeCode) -> Option<ByteSpan> {
    let start = node_span.start() as usize + code.num_backticks;
    let end = (node_span.end() as usize).checked_sub(code.num_backticks)?;
    if start > end {
        return None;
    }
    span_opt(start, end)
}

fn comrak_options(source: &str, content_start: usize, options: &ParseOptions) -> Options<'static> {
    let extensions = &options.extensions;
    let mut comrak = Options::default();
    comrak.extension.table = extensions.tables;
    comrak.extension.tasklist = extensions.tasklist;
    comrak.extension.strikethrough = extensions.strikethrough;
    comrak.extension.autolink = extensions.autolink;
    comrak.extension.footnotes = extensions.footnotes;
    comrak.extension.ofm_callouts = extensions.callouts;
    comrak.extension.math_dollars = extensions.math;
    comrak.extension.math_code = extensions.math;
    comrak.extension.math_latex = extensions.math;
    comrak.extension.wikilinks_title_after_pipe = extensions.wikilinks;
    comrak.parse.leave_footnote_definitions = true;
    if extensions.frontmatter {
        let rest = source.get(content_start..).unwrap_or("");
        if rest.starts_with("---") {
            comrak.extension.front_matter_delimiter = Some("---".to_owned());
        } else if rest.starts_with("+++") {
            comrak.extension.front_matter_delimiter = Some("+++".to_owned());
        }
    }
    comrak
}

struct ParsedDefinition {
    span: ByteSpan,
    label: ByteSpan,
    target: ByteSpan,
    title: Option<ByteSpan>,
    title_continuation: bool,
}

fn parse_definition_line(
    source: &str,
    line_start: usize,
    line_end: usize,
) -> Option<ParsedDefinition> {
    let bytes = source.as_bytes();
    let mut index = line_start;
    let mut spaces = 0;
    while index < line_end && bytes.get(index) == Some(&b' ') && spaces < 4 {
        index += 1;
        spaces += 1;
    }
    if spaces > 3 || bytes.get(index) != Some(&b'[') {
        return None;
    }
    let definition_start = index;
    index += 1;
    if bytes.get(index) == Some(&b'^') {
        return None;
    }
    let label_start = index;
    while index < line_end {
        match bytes.get(index) {
            Some(b'\\') => index += 2,
            Some(b'[') => return None,
            Some(b']') => break,
            Some(_) => index += 1,
            None => break,
        }
    }
    if index >= line_end || bytes.get(index) != Some(&b']') {
        return None;
    }
    let label_end = index;
    index += 1;
    if bytes.get(index) != Some(&b':') {
        return None;
    }
    index += 1;
    while index < line_end && matches!(bytes.get(index), Some(b' ' | b'\t')) {
        index += 1;
    }
    if index >= line_end {
        return None;
    }
    let target_start;
    let target_end;
    if bytes.get(index) == Some(&b'<') {
        index += 1;
        target_start = index;
        while index < line_end {
            match bytes.get(index) {
                Some(b'\\') => index += 2,
                Some(b'>') => break,
                Some(_) => index += 1,
                None => break,
            }
        }
        if index >= line_end || bytes.get(index) != Some(&b'>') {
            return None;
        }
        target_end = index;
        index += 1;
    } else {
        target_start = index;
        let mut depth = 0usize;
        while index < line_end {
            match bytes.get(index) {
                Some(b'\\') => index += 2,
                Some(b' ' | b'\t') if depth == 0 => break,
                Some(b'(') => {
                    depth += 1;
                    index += 1;
                }
                Some(b')') => {
                    if depth == 0 {
                        break;
                    }
                    depth -= 1;
                    index += 1;
                }
                Some(_) => index += 1,
                None => break,
            }
        }
        target_end = index;
        if target_end == target_start {
            return None;
        }
    }
    let mut definition_end = index;
    while index < line_end && matches!(bytes.get(index), Some(b' ' | b'\t')) {
        index += 1;
    }
    let mut title = None;
    let mut title_continuation = false;
    if let Some(opener) = (index < line_end)
        .then(|| bytes.get(index).copied())
        .flatten()
        .filter(|byte| matches!(byte, b'"' | b'\'' | b'('))
    {
        let closer = if opener == b'(' { b')' } else { opener };
        index += 1;
        let title_start = index;
        while index < line_end {
            match bytes.get(index) {
                Some(b'\\') => index += 2,
                Some(byte) if *byte == closer => break,
                Some(_) => index += 1,
                None => break,
            }
        }
        if index >= line_end || bytes.get(index) != Some(&closer) {
            return None;
        }
        let title_end = index;
        index += 1;
        let title_close_end = index;
        while index < line_end && matches!(bytes.get(index), Some(b' ' | b'\t')) {
            index += 1;
        }
        if index < line_end {
            return None;
        }
        title = Some(span_opt(title_start, title_end)?);
        definition_end = title_close_end;
    } else if index < line_end {
        return None;
    } else {
        title_continuation = true;
    }
    if label_start == label_end
        || target_end == target_start
        || !source.is_char_boundary(label_start)
        || !source.is_char_boundary(label_end)
        || !source.is_char_boundary(target_start)
        || !source.is_char_boundary(target_end)
    {
        return None;
    }
    Some(ParsedDefinition {
        span: span_opt(definition_start, definition_end)?,
        label: span_opt(label_start, label_end)?,
        target: span_opt(target_start, target_end)?,
        title,
        title_continuation,
    })
}

fn parse_definition_title_line(
    source: &str,
    line_start: usize,
    line_end: usize,
) -> Option<(ByteSpan, usize)> {
    let bytes = source.as_bytes();
    let mut index = line_start;
    let mut spaces = 0;
    while index < line_end && bytes.get(index) == Some(&b' ') && spaces < 4 {
        index += 1;
        spaces += 1;
    }
    if spaces > 3 {
        return None;
    }
    let opener = bytes
        .get(index)
        .copied()
        .filter(|byte| matches!(byte, b'"' | b'\'' | b'('))?;
    let closer = if opener == b'(' { b')' } else { opener };
    index += 1;
    let title_start = index;
    while index < line_end {
        match bytes.get(index) {
            Some(b'\\') => index += 2,
            Some(byte) if *byte == closer => break,
            Some(_) => index += 1,
            None => break,
        }
    }
    if index >= line_end || bytes.get(index) != Some(&closer) {
        return None;
    }
    let title_end = index;
    index += 1;
    let close_end = index;
    while index < line_end && matches!(bytes.get(index), Some(b' ' | b'\t')) {
        index += 1;
    }
    if index < line_end {
        return None;
    }
    Some((span_opt(title_start, title_end)?, close_end))
}

fn strip_content_markers(source: &str, mut start: usize, line_end: usize) -> usize {
    let bytes = source.as_bytes();
    loop {
        let mut cursor = start;
        let mut spaces = 0;
        while cursor < line_end && bytes.get(cursor) == Some(&b' ') && spaces < 4 {
            cursor += 1;
            spaces += 1;
        }
        if spaces > 3 {
            break;
        }
        if cursor < line_end && bytes.get(cursor) == Some(&b'>') {
            cursor += 1;
            if cursor < line_end && matches!(bytes.get(cursor), Some(b' ' | b'\t')) {
                cursor += 1;
            }
            start = cursor;
            continue;
        }
        let mut next_start = None;
        if cursor < line_end && matches!(bytes.get(cursor), Some(b'-' | b'+' | b'*')) {
            let after = cursor + 1;
            if after < line_end && matches!(bytes.get(after), Some(b' ' | b'\t')) {
                next_start = Some(after + 1);
            }
        } else {
            let mut digits = cursor;
            let mut count = 0usize;
            while digits < line_end
                && bytes.get(digits).is_some_and(u8::is_ascii_digit)
                && count < 10
            {
                digits += 1;
                count += 1;
            }
            if count > 0 && digits < line_end && matches!(bytes.get(digits), Some(b'.' | b')')) {
                let after = digits + 1;
                if after < line_end && matches!(bytes.get(after), Some(b' ' | b'\t')) {
                    next_start = Some(after + 1);
                }
            }
        }
        if let Some(next) = next_start {
            start = next;
            continue;
        }
        break;
    }
    start
}

/// Returns the start of the content if a footnote definition starts at `start`.
fn footnote_content_start(
    source: &str,
    footnote_spans: &[ByteSpan],
    start: usize,
    line_end: usize,
) -> Option<usize> {
    let line = source.get(start..line_end)?;
    let marker = line.trim_start_matches(' ');
    if !marker.starts_with("[^") {
        return None;
    }
    let marker_start = start + line.len() - marker.len();
    let footnote = footnote_spans
        .iter()
        .find(|span| span.start() as usize == marker_start)?;
    let label = footnote_label_span(source, *footnote)?;
    let content = source.get(label.end() as usize..line_end)?;
    let content = content.strip_prefix("]:")?.trim_start_matches([' ', '\t']);
    Some(line_end - content.len())
}

fn scan_link_definitions<'b>(
    source: &str,
    lines: &LineIndex,
    content_start: usize,
    root: &'b ComrakNode<'b>,
) -> Result<Vec<ParsedDefinition>, ParseError> {
    let mut hard_blockers = Vec::new();
    let mut paragraphs = Vec::new();
    let mut footnote_spans = Vec::new();
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        let data = node.data();
        // A setext heading is a paragraph until its underline, and can follow definitions too.
        let is_paragraph = match &data.value {
            NodeValue::Paragraph => true,
            NodeValue::Heading(heading) => heading.setext,
            _ => false,
        };
        let is_footnote = matches!(&data.value, NodeValue::FootnoteDefinition(_));
        let is_hard_blocker = !is_paragraph
            && matches!(
                &data.value,
                NodeValue::CodeBlock(_)
                    | NodeValue::HtmlBlock(_)
                    | NodeValue::FrontMatter(_)
                    | NodeValue::Heading(_)
                    | NodeValue::Table(_)
                    | NodeValue::ThematicBreak
            );
        if is_paragraph || is_hard_blocker || is_footnote {
            let node_span = block_sourcepos_span(source, content_start, lines, data.sourcepos)?;
            if is_paragraph {
                paragraphs.push(node_span);
            } else if is_footnote {
                footnote_spans.push(node_span);
            } else {
                hard_blockers.push(node_span);
            }
        }
        drop(data);
        let mut children: Vec<&'b ComrakNode<'b>> = node.children().collect();
        for child in children.drain(..).rev() {
            stack.push(child);
        }
    }

    let mut definitions = Vec::new();
    let mut last_extracted_paragraph: Option<ByteSpan> = None;
    let mut last_extracted_end_line: Option<usize> = None;
    let mut line = 0usize;
    while line < lines.line_count() {
        let (Some(raw_start), Some(line_end)) = (lines.start(line), lines.content_end(line)) else {
            line += 1;
            continue;
        };
        let line_start = raw_start.max(content_start);
        let mut candidate = strip_content_markers(source, line_start, line_end);
        while let Some(content) =
            footnote_content_start(source, &footnote_spans, candidate, line_end)
        {
            candidate = strip_content_markers(source, content, line_end);
        }
        let mut parsed = parse_definition_line(source, candidate, line_end)
            .map(|definition| (definition, candidate));
        if parsed.is_none()
            && footnote_spans.iter().any(|span| {
                (span.start() as usize) <= line_start && line_start < (span.end() as usize)
            })
            && let Some(offset) = source
                .get(line_start..line_end)
                .and_then(|text| text.find(|character| !matches!(character, ' ' | '\t')))
        {
            let trimmed = line_start + offset;
            let candidate = strip_content_markers(source, trimmed, line_end);
            parsed = parse_definition_line(source, candidate, line_end)
                .map(|definition| (definition, candidate));
        }
        let Some((mut definition, definition_candidate)) = parsed else {
            line += 1;
            continue;
        };
        let container_prefix = &source[line_start..definition_candidate];
        let definition_start = definition.span.start() as usize;
        if hard_blockers.iter().any(|node_span| {
            (node_span.start() as usize) <= definition_start
                && definition_start < (node_span.end() as usize)
        }) {
            line += 1;
            continue;
        }
        let containing_paragraph = paragraphs.iter().copied().find(|node_span| {
            (node_span.start() as usize) <= definition_start
                && definition_start < (node_span.end() as usize)
        });
        if let Some(paragraph) = containing_paragraph {
            let starts_paragraph = definition_start == paragraph.start() as usize;
            let follows_definition = last_extracted_paragraph == Some(paragraph)
                && last_extracted_end_line
                    .is_some_and(|end_line| end_line.saturating_add(1) == line);
            if !starts_paragraph && !follows_definition {
                line += 1;
                continue;
            }
        }
        let mut definition_end_line = line;
        if definition.title.is_none()
            && definition.title_continuation
            && let Some(next_line) = line.checked_add(1)
            && next_line < lines.line_count()
            && let (Some(next_raw_start), Some(next_end)) =
                (lines.start(next_line), lines.content_end(next_line))
        {
            let next_start = next_raw_start.max(content_start);
            let next_candidate = strip_content_markers(source, next_start, next_end);
            let next_prefix = &source[next_start..next_candidate];
            let next_text = source.get(next_start..next_end).unwrap_or("");
            let next_blocked = hard_blockers.iter().any(|node_span| {
                (node_span.start() as usize) <= next_candidate
                    && next_candidate < (node_span.end() as usize)
            });
            if !next_blocked
                && same_container_prefix(container_prefix, next_prefix, next_text)
                && let Some((title, close_end)) =
                    parse_definition_title_line(source, next_candidate, next_end)
                && let Some(full_span) = span_opt(definition.span.start() as usize, close_end)
            {
                definition.title = Some(title);
                definition.span = full_span;
                definition_end_line = next_line;
            }
        }
        definitions.push(definition);
        last_extracted_paragraph = containing_paragraph;
        last_extracted_end_line = Some(definition_end_line);
        line = definition_end_line.saturating_add(1);
    }
    Ok(definitions)
}

fn same_container_prefix(prefix: &str, next_prefix: &str, next_line: &str) -> bool {
    if prefix == next_prefix {
        return true;
    }
    if prefix.is_empty() || prefix.contains('>') || !next_prefix.is_empty() {
        return false;
    }
    let indent = next_line
        .bytes()
        .take_while(|byte| matches!(byte, b' ' | b'\t'))
        .count();
    indent >= prefix.len()
}

fn build_reference_callback_map(
    source: &str,
    source_map: &SourceMap,
    definitions: &[ParsedDefinition],
) -> Result<HashMap<String, ResolvedReference>, ParseError> {
    let mut map: HashMap<String, ResolvedReference> = HashMap::new();
    for definition in definitions {
        let key = normalized_span_label(source_map, definition.label)?;
        let raw_key = source
            .get(definition.label.start() as usize..definition.label.end() as usize)
            .map(normalize_label)
            .filter(|raw_key| raw_key != &key);
        let url = source
            .get(definition.target.start() as usize..definition.target.end() as usize)
            .unwrap_or("")
            .to_owned();
        let title = definition
            .title
            .and_then(|title| source.get(title.start() as usize..title.end() as usize))
            .unwrap_or("")
            .to_owned();
        for candidate in std::iter::once(key).chain(raw_key) {
            if let Entry::Vacant(entry) = map.entry(candidate) {
                entry.insert(ResolvedReference {
                    url: url.clone(),
                    title: title.clone(),
                });
            }
        }
    }
    Ok(map)
}

fn install_reference_callback(
    options: &mut Options<'static>,
    references: HashMap<String, ResolvedReference>,
) {
    let references = Arc::new(references);
    options.parse.broken_link_callback = Some(Arc::new(move |broken: BrokenLinkReference<'_>| {
        references.get(broken.normalized).cloned()
    }));
}

fn blank_definitions(source: &str, definitions: &[ParsedDefinition]) -> Result<String, ParseError> {
    let mut bytes = source.as_bytes().to_vec();
    for definition in definitions {
        let start = definition.span.start() as usize;
        let end = definition.span.end() as usize;
        let Some(full_slice) = source.as_bytes().get(start..end) else {
            return Err(failure(
                "reference definition span is out of bounds",
                Some(definition.span),
            ));
        };
        if bytes.get(start..end).is_none() {
            return Err(failure(
                "reference definition span is out of bounds",
                Some(definition.span),
            ));
        }
        let mut cursor = start;
        let mut first_segment = true;
        while cursor < end {
            let mut segment_end = cursor;
            while segment_end < end
                && !matches!(full_slice.get(segment_end - start), Some(b'\r' | b'\n'))
            {
                segment_end += 1;
            }
            let blank_start = if first_segment {
                cursor
            } else {
                strip_content_markers(source, cursor, segment_end)
            };
            if blank_start < segment_end
                && let Some(slice) = bytes.get_mut(blank_start..segment_end)
            {
                for byte in slice {
                    if !matches!(*byte, b'\r' | b'\n') {
                        *byte = b' ';
                    }
                }
            }
            first_segment = false;
            if segment_end >= end {
                break;
            }
            if full_slice.get(segment_end - start) == Some(&b'\r')
                && full_slice.get(segment_end - start + 1) == Some(&b'\n')
            {
                cursor = segment_end + 2;
            } else {
                cursor = segment_end + 1;
            }
        }
    }
    String::from_utf8(bytes).map_err(|_| failure("failed to blank reference definitions", None))
}

/// A byte that is replaced before the source is parsed again. All offsets stay the same.
#[derive(Clone, Copy, Debug)]
struct Mask {
    offset: usize,
    replacement: u8,
}

/// Finds the bytes of paragraphs for which `comrak` reports wrong positions.
fn position_masks<'b>(
    source: &str,
    lines: &LineIndex,
    content_start: usize,
    root: &'b ComrakNode<'b>,
) -> Vec<Mask> {
    let mut masks = Vec::new();
    for node in root.descendants() {
        let data = node.data();
        let is_paragraph = matches!(&data.value, NodeValue::Paragraph);
        if !is_paragraph && !matches!(&data.value, NodeValue::Heading(_)) {
            continue;
        }
        let Ok(block) = block_sourcepos_span(source, content_start, lines, data.sourcepos) else {
            continue;
        };
        let in_container = node
            .parent()
            .is_some_and(|parent| !matches!(&parent.data().value, NodeValue::Document));
        if is_paragraph && in_container {
            mask_continuation_tabs(source, lines, block, &mut masks);
        }
        if node
            .descendants()
            .any(|child| matches!(&child.data().value, NodeValue::WikiLink(_)))
        {
            mask_multiline_wikilinks(source, block, &mut masks);
        }
    }
    masks
}

/// Masks tabs in front of the second and later lines of a paragraph.
///
/// A container may use up only some columns of a tab. `comrak` then counts the other columns as
/// bytes of the line. The indentation of these lines has no meaning, unless less of it would let the
/// line start another block.
fn mask_continuation_tabs(
    source: &str,
    lines: &LineIndex,
    paragraph: ByteSpan,
    masks: &mut Vec<Mask>,
) {
    let Some(first_line) = lines.index_at(paragraph.start() as usize) else {
        return;
    };
    for index in first_line + 1..lines.line_count() {
        let (Some(start), Some(end)) = (lines.start(index), lines.content_end(index)) else {
            return;
        };
        if start >= paragraph.end() as usize {
            return;
        }
        let line = &source[start..end];
        let text = line.trim_start_matches([' ', '\t', '>']);
        if may_start_block(text) {
            continue;
        }
        let indentation = line[..line.len() - text.len()].bytes().enumerate().rev();
        masks.extend(
            indentation
                .take_while(|(_, byte)| *byte != b'>')
                .filter(|(_, byte)| *byte == b'\t')
                .map(|(offset, _)| Mask {
                    offset: start + offset,
                    replacement: b' ',
                }),
        );
    }
}

/// Whether a line could be more than the text of a paragraph. May be true for plain text.
fn may_start_block(text: &str) -> bool {
    let only = |allowed: &[u8]| {
        text.bytes()
            .all(|byte| matches!(byte, b' ' | b'\t') || allowed.contains(&byte))
    };
    let ends_marker = |rest: &str| rest.is_empty() || rest.starts_with([' ', '\t']);
    let digits = text.trim_start_matches(|character: char| character.is_ascii_digit());
    text.starts_with(['#', '<'])
        || text.starts_with("```")
        || text.starts_with("~~~")
        || (text.starts_with("[^") && text.contains("]:"))
        || text.strip_prefix(['-', '+', '*']).is_some_and(ends_marker)
        || (digits.len() < text.len() && digits.starts_with(['.', ')']))
        || only(b"*")
        || only(b"_")
        || only(b"=")
        || only(b"-:|")
}

/// Masks the outer brackets of wiki links that span lines.
///
/// A wiki link has to end on its line. `comrak` accepts line breaks in it, but then reports wrong
/// positions for the link and for the rest of the paragraph.
fn mask_multiline_wikilinks(source: &str, block: ByteSpan, masks: &mut Vec<Mask>) {
    let bytes = &source.as_bytes()[..block.end() as usize];
    let mut index = block.start() as usize;
    while index < bytes.len() {
        match bytes[index] {
            b'\\' => index += 1,
            b'[' if bytes.get(index + 1) == Some(&b'[') => {
                if let Some(end) = multiline_wikilink_end(bytes, index + 2) {
                    // A comma is punctuation like the brackets, but has no meaning.
                    masks.extend([index, end].map(|offset| Mask {
                        offset,
                        replacement: b',',
                    }));
                }
            }
            _ => {}
        }
        index += 1;
    }
}

/// Returns the offset of the last bracket if the wiki link contains a line break.
fn multiline_wikilink_end(bytes: &[u8], start: usize) -> Option<usize> {
    let mut index = start;
    let mut multiline = false;
    let mut label = false;
    loop {
        match *bytes.get(index)? {
            b'\\' if bytes.get(index + 1).is_some_and(u8::is_ascii_punctuation) => index += 1,
            b'\r' | b'\n' => multiline = true,
            b'|' if !label => label = true,
            b'[' | b'|' => return None,
            b']' => return (multiline && bytes.get(index + 1) == Some(&b']')).then_some(index + 1),
            _ => {}
        }
        index += 1;
    }
}

fn apply_masks(source: String, masks: &[Mask]) -> Result<String, ParseError> {
    let mut bytes = source.into_bytes();
    for mask in masks {
        // Blanked definitions stay blank.
        if let Some(byte) = bytes.get_mut(mask.offset)
            && *byte != b' '
        {
            *byte = mask.replacement;
        }
    }
    String::from_utf8(bytes).map_err(|_| failure("failed to mask the source", None))
}

fn definition_parent(ast: &Ast, definition_span: ByteSpan) -> (AstNodeId, usize) {
    let mut best = (ast.root, 0usize);
    let mut stack = vec![(ast.root, 0usize)];
    while let Some((id, depth)) = stack.pop() {
        let Some(node) = ast.nodes.get(id as usize) else {
            continue;
        };
        if matches!(
            node.kind,
            NodeKind::Document
                | NodeKind::BlockQuote
                | NodeKind::ListItem
                | NodeKind::Callout
                | NodeKind::FootnoteDefinition
        ) && node.span.start() <= definition_span.start()
            && definition_span.end() <= node.span.end()
            && (id == ast.root || depth > best.1)
        {
            best = (id, depth);
        }
        for child in node.children.iter().rev() {
            stack.push((*child, depth.saturating_add(1)));
        }
    }
    best
}

fn insert_link_reference_definitions(
    source_map: &SourceMap,
    ast: &mut Ast,
    diagnostics: &mut Vec<ParseDiagnostic>,
    options: &ParseOptions,
    definitions: Vec<ParsedDefinition>,
) -> Result<HashMap<String, ByteSpan>, ParseError> {
    let mut first: HashMap<String, ByteSpan> = HashMap::new();
    for definition in definitions {
        let key = normalized_span_label(source_map, definition.label)?;
        match first.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(definition.label);
            }
            Entry::Occupied(_) => diagnostics.push(diagnostic::diagnostic(
                ParseIssue::DuplicateLinkReferenceDefinition,
                Some(definition.label),
            )),
        }
        let (parent, parent_depth) = definition_parent(ast, definition.span);
        let node_depth = parent_depth.saturating_add(1);
        if node_depth > options.limits.max_depth {
            return Err(ParseError::DepthLimitExceeded {
                limit: options.limits.max_depth,
                span: Some(definition.span),
            });
        }
        if ast.nodes.len() >= options.limits.max_nodes {
            return Err(ParseError::NodeLimitExceeded {
                limit: options.limits.max_nodes,
                span: Some(definition.span),
            });
        }
        let id = u32::try_from(ast.nodes.len())
            .map_err(|_| failure("syntax tree has too many nodes", Some(definition.span)))?;
        let attributes = NodeAttributes {
            reference: Some(ReferenceAttributes {
                label: definition.label,
                target: definition.target,
                title: definition.title,
            }),
            ..NodeAttributes::default()
        };
        ast.nodes.push(AstNode {
            kind: NodeKind::LinkReferenceDefinition,
            span: definition.span,
            children: Vec::new(),
            attributes,
        });
        let Some(parent_node) = ast.nodes.get_mut(parent as usize) else {
            return Err(failure(
                "reference definition parent is missing",
                Some(definition.span),
            ));
        };
        parent_node.children.push(id);
    }
    Ok(first)
}

fn diagnose_footnote_definitions(
    source_map: &SourceMap,
    mut spans: Vec<ByteSpan>,
    diagnostics: &mut Vec<ParseDiagnostic>,
) -> Result<HashMap<String, ByteSpan>, ParseError> {
    spans.sort_by_key(|value| value.start());
    let mut definitions = HashMap::new();
    for label in spans {
        let key = normalized_span_label(source_map, label)?;
        match definitions.entry(key) {
            Entry::Vacant(entry) => {
                entry.insert(label);
            }
            Entry::Occupied(_) => diagnostics.push(diagnostic::diagnostic(
                ParseIssue::DuplicateFootnoteDefinition,
                Some(label),
            )),
        }
    }
    Ok(definitions)
}

fn is_checkbox_content(value: &str) -> bool {
    matches!(value, " " | "x" | "X")
}

fn find_dollar_close(bytes: &[u8], start: usize, run: usize) -> Option<usize> {
    let mut index = start;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index += 2;
            continue;
        }
        if bytes[index] == b'$' {
            let mut end = index;
            while end < bytes.len() && bytes[end] == b'$' {
                end += 1;
            }
            if end - index == run && !bytes.get(end).is_some_and(|byte| byte.is_ascii_digit()) {
                return Some(index);
            }
            index = end;
            continue;
        }
        index += 1;
    }
    None
}

fn diagnose_text_span(
    source: &str,
    node_span: ByteSpan,
    source_map: &SourceMap,
    link_definitions: &HashMap<String, ByteSpan>,
    footnote_definitions: &HashMap<String, ByteSpan>,
    options: &ParseOptions,
    diagnostics: &mut Vec<ParseDiagnostic>,
) {
    let Some(raw) = source.get(node_span.start() as usize..node_span.end() as usize) else {
        return;
    };
    let bytes = raw.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            if matches!(bytes.get(index + 1), Some(b'(' | b'[')) {
                let closer = if bytes[index + 1] == b'(' {
                    "\\)"
                } else {
                    "\\]"
                };
                if let Some(relative) = raw.get(index + 2..).and_then(|rest| rest.find(closer)) {
                    let end = index + 2 + relative + 2;
                    let issue = if options.extensions.math {
                        ParseIssue::InvalidMath
                    } else {
                        ParseIssue::ExtensionDisabled
                    };
                    if let Some(diag_span) = subspan(node_span, index, end) {
                        diagnostics.push(diagnostic::diagnostic(issue, Some(diag_span)));
                    }
                    index = end;
                    continue;
                }
                if options.extensions.math
                    && let Some(diag_span) = subspan(node_span, index, index + 2)
                {
                    diagnostics.push(diagnostic::diagnostic(
                        ParseIssue::InvalidMath,
                        Some(diag_span),
                    ));
                }
                index += 2;
                continue;
            }
            index += 2;
            continue;
        }
        if bytes[index] == b'[' {
            if bytes.get(index..index + 2) == Some(b"[^") {
                let start = index + 2;
                let line_end = bytes[start..]
                    .iter()
                    .position(|byte| matches!(byte, b'\r' | b'\n'))
                    .map_or(bytes.len(), |offset| start + offset);
                if let Some(close_offset) =
                    bytes[start..line_end].iter().position(|byte| *byte == b']')
                {
                    let close = start + close_offset;
                    if close > start {
                        let full = subspan(node_span, index, close + 1);
                        let label = subspan(node_span, start, close);
                        if !options.extensions.footnotes {
                            diagnostics
                                .push(diagnostic::diagnostic(ParseIssue::ExtensionDisabled, full));
                        } else if let Some(_label) = label {
                            let key = normalized_text_label(
                                source_map,
                                node_span,
                                start,
                                close,
                                raw.get(start..close).unwrap_or(""),
                            );
                            if !footnote_definitions.contains_key(&key) {
                                diagnostics.push(diagnostic::diagnostic(
                                    ParseIssue::MissingFootnoteDefinition,
                                    full,
                                ));
                            }
                        }
                        index = close + 1;
                        continue;
                    }
                }
            }
            let opener_length = if raw[index..].starts_with("![[") {
                3
            } else if raw[index..].starts_with("[[") {
                2
            } else {
                0
            };
            if opener_length > 0 {
                if let Some(relative) = raw[index + opener_length..].find("]]") {
                    let end = index + opener_length + relative + 2;
                    let full = subspan(node_span, index, end);
                    let issue = if options.extensions.wikilinks {
                        ParseIssue::InvalidWikiLink
                    } else {
                        ParseIssue::ExtensionDisabled
                    };
                    diagnostics.push(diagnostic::diagnostic(issue, full));
                    index = end;
                    continue;
                }
                if options.extensions.wikilinks {
                    let full = subspan(node_span, index, index + opener_length);
                    diagnostics.push(diagnostic::diagnostic(ParseIssue::InvalidWikiLink, full));
                }
                index += opener_length;
                continue;
            }
        }
        if bytes[index] == b'$' {
            let mut end = index;
            while inner_byte(bytes, end) == Some(b'$') {
                end += 1;
            }
            let run = end - index;
            if run > 2 {
                if options.extensions.math {
                    let full = subspan(node_span, index, end);
                    diagnostics.push(diagnostic::diagnostic(ParseIssue::InvalidMath, full));
                }
                index = end;
                continue;
            }
            if run == 1 && bytes.get(end).is_some_and(|byte| byte.is_ascii_digit()) {
                index = end;
                continue;
            }
            if let Some(close) = find_dollar_close(bytes, end, run) {
                let full = subspan(node_span, index, close + run);
                let issue = if options.extensions.math {
                    ParseIssue::InvalidMath
                } else {
                    ParseIssue::ExtensionDisabled
                };
                diagnostics.push(diagnostic::diagnostic(issue, full));
                index = close + run;
                continue;
            }
            if options.extensions.math {
                let full = subspan(node_span, index, end);
                diagnostics.push(diagnostic::diagnostic(ParseIssue::InvalidMath, full));
            }
            index = end;
            continue;
        }
        if bytes.get(index..index + 2) == Some(b"~~") {
            if !options.extensions.strikethrough
                && let Some(relative) = raw.get(index + 2..).and_then(|rest| rest.find("~~"))
            {
                let end = index + 2 + relative + 2;
                let full = subspan(node_span, index, end);
                diagnostics.push(diagnostic::diagnostic(ParseIssue::ExtensionDisabled, full));
                index = end;
                continue;
            }
            index += 2;
            continue;
        }
        if !options.extensions.autolink {
            let rest = raw.get(index..).unwrap_or("");
            let scheme = if rest.starts_with("https://") {
                Some("https://")
            } else if rest.starts_with("http://") {
                Some("http://")
            } else if rest.starts_with("www.") {
                Some("www.")
            } else {
                None
            };
            if scheme.is_some() {
                let end = bytes[index..]
                    .iter()
                    .position(|byte| byte.is_ascii_whitespace() || matches!(byte, b'<' | b'>'))
                    .map_or(bytes.len(), |offset| index + offset);
                let full = subspan(node_span, index, end);
                diagnostics.push(diagnostic::diagnostic(ParseIssue::ExtensionDisabled, full));
                index = end.max(index + 1);
                continue;
            }
        }
        if bytes[index] == b'[' {
            let close = find_matching_bracket(bytes, index + 1);
            if let Some(close) = close {
                let content = raw.get(index + 1..close).unwrap_or("");
                if content.starts_with('!') {
                    let absolute = node_span.start() as usize + index;
                    let line_start = source
                        .get(..absolute)
                        .and_then(|prefix| prefix.rfind(['\r', '\n']))
                        .map_or(0, |offset| offset + 1);
                    let line_prefix = source.get(line_start..absolute).unwrap_or("");
                    let is_quote_callout = line_prefix.contains('>')
                        && line_prefix
                            .chars()
                            .all(|character| character == '>' || character.is_whitespace());
                    if is_quote_callout {
                        let full = subspan(node_span, index, close + 1);
                        let issue = if options.extensions.callouts {
                            ParseIssue::InvalidCallout
                        } else {
                            ParseIssue::ExtensionDisabled
                        };
                        diagnostics.push(diagnostic::diagnostic(issue, full));
                    }
                    index = close + 1;
                    continue;
                }
                if is_checkbox_content(content) {
                    if !options.extensions.tasklist
                        && let Some(full) = subspan(node_span, index, close + 1)
                    {
                        diagnostics.push(diagnostic::diagnostic(
                            ParseIssue::ExtensionDisabled,
                            Some(full),
                        ));
                    }
                    index = close + 1;
                    continue;
                }
                let after = close + 1;
                if bytes.get(after) == Some(&b'(') {
                    index = after + 1;
                    continue;
                }
                if bytes.get(after) == Some(&b'[') {
                    if let Some(second_close) = find_unescaped(bytes, after + 1, b']') {
                        let second_start = after + 1;
                        let (label_start, label_end, label) = if second_close > second_start {
                            (
                                second_start,
                                second_close,
                                raw.get(second_start..second_close).unwrap_or(""),
                            )
                        } else {
                            (index + 1, close, raw.get(index + 1..close).unwrap_or(""))
                        };
                        if !label.is_empty() {
                            let key = normalized_text_label(
                                source_map,
                                node_span,
                                label_start,
                                label_end,
                                label,
                            );
                            if !link_definitions.contains_key(&key)
                                && let Some(full) = subspan(node_span, after, second_close + 1)
                            {
                                diagnostics.push(diagnostic::diagnostic(
                                    ParseIssue::MissingLinkReference,
                                    Some(full),
                                ));
                            }
                        }
                        index = second_close + 1;
                        continue;
                    }
                    index = after + 1;
                    continue;
                }
                if !content.is_empty() {
                    let key =
                        normalized_text_label(source_map, node_span, index + 1, close, content);
                    if !link_definitions.contains_key(&key)
                        && let Some(full) = subspan(node_span, index, close + 1)
                    {
                        diagnostics.push(diagnostic::diagnostic(
                            ParseIssue::MissingLinkReference,
                            Some(full),
                        ));
                    }
                }
                index = close + 1;
                continue;
            }
        }
        index += 1;
    }
}

fn inner_byte(bytes: &[u8], index: usize) -> Option<u8> {
    bytes.get(index).copied()
}

fn diagnose_footnote_only_span(
    source: &str,
    node_span: ByteSpan,
    source_map: &SourceMap,
    footnote_definitions: &HashMap<String, ByteSpan>,
    options: &ParseOptions,
    diagnostics: &mut Vec<ParseDiagnostic>,
) {
    let Some(raw) = source.get(node_span.start() as usize..node_span.end() as usize) else {
        return;
    };
    let bytes = raw.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if bytes[index] == b'\\' {
            index = (index + 2).min(bytes.len());
            continue;
        }
        if bytes[index] == b'[' && bytes.get(index + 1) == Some(&b'^') {
            let start = index + 2;
            let line_end = bytes[start..]
                .iter()
                .position(|byte| matches!(byte, b'\r' | b'\n'))
                .map_or(bytes.len(), |offset| start + offset);
            if let Some(close_offset) = bytes[start..line_end].iter().position(|byte| *byte == b']')
            {
                let close = start + close_offset;
                if close > start {
                    let full = subspan(node_span, index, close + 1);
                    if !options.extensions.footnotes {
                        diagnostics
                            .push(diagnostic::diagnostic(ParseIssue::ExtensionDisabled, full));
                    } else if subspan(node_span, start, close).is_some() {
                        let key = normalized_text_label(
                            source_map,
                            node_span,
                            start,
                            close,
                            raw.get(start..close).unwrap_or(""),
                        );
                        if !footnote_definitions.contains_key(&key) {
                            diagnostics.push(diagnostic::diagnostic(
                                ParseIssue::MissingFootnoteDefinition,
                                full,
                            ));
                        }
                    }
                    index = close + 1;
                    continue;
                }
            }
        }
        index += 1;
    }
}

fn diagnose_text_spans(
    source: &str,
    source_map: &SourceMap,
    text_spans: &[ByteSpan],
    link_definitions: &HashMap<String, ByteSpan>,
    footnote_definitions: &HashMap<String, ByteSpan>,
    options: &ParseOptions,
    diagnostics: &mut Vec<ParseDiagnostic>,
) {
    for node_span in text_spans {
        diagnose_text_span(
            source,
            *node_span,
            source_map,
            link_definitions,
            footnote_definitions,
            options,
            diagnostics,
        );
    }
}

fn is_table_delimiter(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() || !trimmed.contains('|') || !trimmed.contains('-') {
        return false;
    }
    let mut cells = 0usize;
    for cell in trimmed.trim_matches('|').split('|') {
        let cell = cell.trim();
        let cell = cell.strip_prefix(':').unwrap_or(cell);
        let cell = cell.strip_suffix(':').unwrap_or(cell);
        if cell.is_empty() || !cell.bytes().all(|byte| byte == b'-') {
            return false;
        }
        cells += 1;
    }
    cells > 0
}

fn diagnose_disabled_tables(
    source: &str,
    lines: &LineIndex,
    content_start: usize,
    ast: &Ast,
    options: &ParseOptions,
    diagnostics: &mut Vec<ParseDiagnostic>,
) {
    if options.extensions.tables {
        return;
    }
    let opaque: Vec<ByteSpan> = ast
        .nodes
        .iter()
        .filter(|node| {
            matches!(
                node.kind,
                NodeKind::CodeBlock
                    | NodeKind::MathBlock
                    | NodeKind::HtmlBlock
                    | NodeKind::Frontmatter
            )
        })
        .map(|node| node.span)
        .collect();
    let mut line = 0usize;
    while line + 1 < lines.line_count() {
        let (Some(header_start), Some(header_end)) = (lines.start(line), lines.content_end(line))
        else {
            line += 1;
            continue;
        };
        let (Some(delimiter_end), Some(delimiter_start)) =
            (lines.content_end(line + 1), lines.start(line + 1))
        else {
            line += 1;
            continue;
        };
        let header_start = header_start.max(content_start);
        if opaque.iter().any(|node_span| {
            (node_span.start() as usize) < delimiter_end
                && (node_span.end() as usize) > header_start
        }) {
            line += 1;
            continue;
        }
        let header_content = strip_content_markers(source, header_start, header_end);
        let delimiter_content = strip_content_markers(source, delimiter_start, delimiter_end);
        let Some(header) = source.get(header_content..header_end) else {
            line += 1;
            continue;
        };
        let Some(delimiter) = source.get(delimiter_content..delimiter_end) else {
            line += 1;
            continue;
        };
        if header.contains('|') && is_table_delimiter(delimiter) {
            if let Some(full) = span_opt(header_start, delimiter_end) {
                diagnostics.push(diagnostic::diagnostic(
                    ParseIssue::ExtensionDisabled,
                    Some(full),
                ));
            }
            line += 2;
        } else {
            line += 1;
        }
    }
}

fn diagnose_frontmatter(
    source: &str,
    lines: &LineIndex,
    content_start: usize,
    options: &ParseOptions,
    diagnostics: &mut Vec<ParseDiagnostic>,
) {
    let Some(first_line_end) = lines.content_end(0) else {
        return;
    };
    let Some(first_line) = source.get(content_start..first_line_end) else {
        return;
    };
    let delimiter = match first_line {
        "---" => Some("---"),
        "+++" => Some("+++"),
        _ => None,
    };
    let looks_malformed = delimiter.is_none()
        && (first_line
            .strip_prefix("---")
            .or_else(|| first_line.strip_prefix("+++"))
            .is_some_and(|rest| {
                !rest.is_empty() && !rest.chars().all(|character| matches!(character, '-' | '+'))
            }));
    let marker_span = span_opt(content_start, first_line_end);
    if looks_malformed {
        if options.extensions.frontmatter {
            diagnostics.push(diagnostic::diagnostic(
                ParseIssue::InvalidFrontmatter,
                marker_span,
            ));
        }
        return;
    }
    let Some(delimiter) = delimiter else {
        return;
    };
    let mut closing_line = None;
    let mut line = 1usize;
    while line < lines.line_count() {
        let (Some(line_start), Some(line_end)) = (lines.start(line), lines.content_end(line))
        else {
            line += 1;
            continue;
        };
        if source.get(line_start..line_end) == Some(delimiter) {
            closing_line = Some(line);
            break;
        }
        line += 1;
    }
    if closing_line.is_some() {
        if !options.extensions.frontmatter {
            diagnostics.push(diagnostic::diagnostic(
                ParseIssue::ExtensionDisabled,
                marker_span,
            ));
        }
        return;
    }
    if options.extensions.frontmatter
        && lines.line_count() > 1
        && (delimiter == "+++"
            || (1..lines.line_count()).any(|line| {
                lines
                    .start(line)
                    .zip(lines.content_end(line))
                    .and_then(|(start, end)| source.get(start..end))
                    .is_some_and(|text| text.contains(':'))
            }))
    {
        diagnostics.push(diagnostic::diagnostic(
            ParseIssue::InvalidFrontmatter,
            marker_span,
        ));
    }
}

fn diagnose_long_lines(
    lines: &LineIndex,
    content_start: usize,
    diagnostics: &mut Vec<ParseDiagnostic>,
) {
    for line in 0..lines.line_count() {
        let (Some(start), Some(end)) = (lines.start(line), lines.content_end(line)) else {
            continue;
        };
        let start = start.max(content_start);
        if end.saturating_sub(start) > MAX_LINE_BYTES
            && let Some(full) = span_opt(start, end)
        {
            diagnostics.push(diagnostic::diagnostic(ParseIssue::LineTooLong, Some(full)));
        }
    }
}

struct Converted {
    ast: Ast,
    diagnostics: Vec<ParseDiagnostic>,
    footnote_labels: Vec<ByteSpan>,
    text_spans: Vec<ByteSpan>,
    footnote_text_spans: Vec<ByteSpan>,
}

enum FirstPass {
    Ready(Converted),
    Rewrite {
        definitions: Vec<ParsedDefinition>,
        masks: Vec<Mask>,
    },
}

fn convert_parsed<'b>(
    source: &str,
    options: &ParseOptions,
    root: &'b ComrakNode<'b>,
) -> Result<Converted, ParseError> {
    let mut converter = Converter::new(source, options);
    let ast = converter.convert_root(root)?;
    Ok(Converted {
        ast,
        diagnostics: converter.diagnostics,
        footnote_labels: converter.footnote_labels,
        text_spans: converter.text_spans,
        footnote_text_spans: converter.footnote_text_spans,
    })
}

/// Parses Markdown through `comrak` and converts it into the render AST.
pub(super) fn parse(
    source: Arc<str>,
    source_map: Arc<SourceMap>,
    options: &ParseOptions,
) -> Result<ParseOutput, ParseError> {
    let content_start = if source.starts_with(BOM) {
        BOM.len()
    } else {
        0
    };
    let lines = LineIndex::new(&source);
    let first_comrak_options = comrak_options(&source, content_start, options);

    let first_pass = {
        let arena = Arena::new();
        let root = parse_document(&arena, &source, &first_comrak_options);
        let definitions = scan_link_definitions(&source, &lines, content_start, root)?;
        let masks = position_masks(&source, &lines, content_start, root);
        if definitions.is_empty() && masks.is_empty() {
            FirstPass::Ready(convert_parsed(&source, options, root)?)
        } else {
            FirstPass::Rewrite { definitions, masks }
        }
    };

    let (mut ast, mut diagnostics, footnote_labels, text_spans, footnote_text_spans, definitions) =
        match first_pass {
            FirstPass::Ready(converted) => (
                converted.ast,
                converted.diagnostics,
                converted.footnote_labels,
                converted.text_spans,
                converted.footnote_text_spans,
                Vec::new(),
            ),
            FirstPass::Rewrite { definitions, masks } => {
                let callback_map =
                    build_reference_callback_map(&source, &source_map, &definitions)?;
                let rewritten = apply_masks(blank_definitions(&source, &definitions)?, &masks)?;
                let mut second_options = comrak_options(&rewritten, content_start, options);
                install_reference_callback(&mut second_options, callback_map);
                let converted = {
                    let arena = Arena::new();
                    let root = parse_document(&arena, &rewritten, &second_options);
                    convert_parsed(&rewritten, options, root)?
                };
                (
                    converted.ast,
                    converted.diagnostics,
                    converted.footnote_labels,
                    converted.text_spans,
                    converted.footnote_text_spans,
                    definitions,
                )
            }
        };

    diagnose_long_lines(&lines, content_start, &mut diagnostics);
    diagnose_frontmatter(&source, &lines, content_start, options, &mut diagnostics);
    diagnose_disabled_tables(
        &source,
        &lines,
        content_start,
        &ast,
        options,
        &mut diagnostics,
    );
    let link_definitions = insert_link_reference_definitions(
        &source_map,
        &mut ast,
        &mut diagnostics,
        options,
        definitions,
    )?;
    let footnote_definitions =
        diagnose_footnote_definitions(&source_map, footnote_labels, &mut diagnostics)?;
    diagnose_text_spans(
        &source,
        &source_map,
        &text_spans,
        &link_definitions,
        &footnote_definitions,
        options,
        &mut diagnostics,
    );
    for span in &footnote_text_spans {
        diagnose_footnote_only_span(
            &source,
            *span,
            &source_map,
            &footnote_definitions,
            options,
            &mut diagnostics,
        );
    }

    let starts: Vec<u32> = ast.nodes.iter().map(|node| node.span.start()).collect();
    for node in &mut ast.nodes {
        node.children.sort_by_key(|id| starts[*id as usize]);
    }
    diagnostics.sort_by(|left, right| {
        let left_span = left
            .span
            .map(|span| (span.start(), span.end()))
            .unwrap_or((u32::MAX, u32::MAX));
        let right_span = right
            .span
            .map(|span| (span.start(), span.end()))
            .unwrap_or((u32::MAX, u32::MAX));
        left_span
            .cmp(&right_span)
            .then_with(|| left.code.cmp(&right.code))
    });
    diagnostics.dedup_by(|left, right| left.code == right.code && left.span == right.span);

    Ok(ParseOutput {
        source_map,
        ast,
        diagnostics,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mapped(
        source: &str,
        line: usize,
        column: usize,
        end_line: usize,
        end_column: usize,
    ) -> Result<ByteSpan, ParseError> {
        let lines = LineIndex::new(source);
        let content_start = if source.starts_with(BOM) {
            BOM.len()
        } else {
            0
        };
        sourcepos_span(
            source,
            content_start,
            &lines,
            Sourcepos {
                start: LineColumn { line, column },
                end: LineColumn {
                    line: end_line,
                    column: end_column,
                },
            },
        )
    }

    #[test]
    fn inclusive_end_columns_advance_one_scalar() {
        assert_eq!(mapped("标题", 1, 1, 1, 1).unwrap(), span_opt(0, 3).unwrap());
        assert_eq!(
            mapped("# 标题", 1, 3, 1, 8).unwrap(),
            span_opt(2, 8).unwrap()
        );
        assert_eq!(
            mapped("a\r\nb", 1, 1, 1, 1).unwrap(),
            span_opt(0, 1).unwrap()
        );
        assert_eq!(mapped("a\nb", 2, 1, 2, 1).unwrap(), span_opt(2, 3).unwrap());
    }

    #[test]
    fn isolated_cr_starts_a_comrak_line() {
        let source = "a\rb\r\nc";
        assert_eq!(mapped(source, 1, 1, 1, 1).unwrap(), span_opt(0, 1).unwrap());
        assert_eq!(mapped(source, 2, 1, 2, 1).unwrap(), span_opt(2, 3).unwrap());
        assert_eq!(mapped(source, 3, 1, 3, 1).unwrap(), span_opt(5, 6).unwrap());
    }

    #[test]
    fn bom_first_column_maps_to_content_start() {
        let source = "\u{feff}abc";
        assert_eq!(mapped(source, 1, 1, 1, 1), Ok(span_opt(3, 3).unwrap()));
        assert_eq!(mapped(source, 1, 4, 1, 4), Ok(span_opt(3, 4).unwrap()));
    }

    #[test]
    fn invalid_positions_and_boundaries_fail() {
        assert!(matches!(
            mapped("好", 1, 2, 1, 2),
            Err(ParseError::ParserFailure { .. })
        ));
        assert!(mapped("a", 2, 1, 2, 1).is_err());
        assert!(mapped("a", 1, 1, 1, 2).is_err());
        assert_eq!(mapped("a\nb\n", 2, 1, 3, 0), Ok(span_opt(2, 3).unwrap()));
    }
}
