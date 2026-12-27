//! Text atoms, source mapping and width-aware wrapping.

use mdctrl_protocol::SourceSpan;

use super::diagnostic::LayoutIssue;
use super::model::{LayoutSpan, ResolvedStyle};
use super::width;
use crate::doc_model::LinkId;
use crate::source::text::TextPiece;
use crate::source::{ByteSpan, SourceError, SourceMap};

/// A grapheme or conversion unit ready for line breaking.
#[derive(Clone, Debug)]
pub(crate) struct Atom {
    pub(crate) text: String,
    pub(crate) width: u32,
    pub(crate) source: Option<ByteSpan>,
    pub(crate) transformed: bool,
    pub(crate) style: ResolvedStyle,
    pub(crate) link: Option<LinkId>,
    pub(crate) tab: bool,
    pub(crate) whitespace: bool,
    pub(crate) cjk: bool,
    pub(crate) opening: bool,
    pub(crate) closing: bool,
    pub(crate) punctuation: bool,
    pub(crate) glued_prev: bool,
    pub(crate) glued_next: bool,
}

impl Atom {
    fn new(
        text: String,
        width: u32,
        source: Option<ByteSpan>,
        transformed: bool,
        style: ResolvedStyle,
        link: Option<LinkId>,
    ) -> Self {
        let whitespace = width::is_whitespace(&text);
        Self {
            cjk: width::is_cjk(&text),
            opening: width::is_opening_punctuation(&text),
            closing: width::is_closing_punctuation(&text),
            punctuation: width::is_punctuation(&text),
            text,
            width,
            source,
            transformed,
            style,
            link,
            tab: false,
            whitespace,
            glued_prev: false,
            glued_next: false,
        }
    }

    fn tab(source: Option<ByteSpan>, style: ResolvedStyle, link: Option<LinkId>) -> Self {
        Self {
            text: String::new(),
            width: 0,
            source,
            transformed: true,
            style,
            link,
            tab: true,
            whitespace: true,
            cjk: false,
            opening: false,
            closing: false,
            punctuation: false,
            glued_prev: false,
            glued_next: false,
        }
    }

    pub(crate) fn replacement(atom: &Atom) -> Self {
        Self {
            text: "\u{FFFD}".to_owned(),
            width: width::grapheme_width("\u{FFFD}"),
            source: atom.source,
            transformed: true,
            style: atom.style,
            link: atom.link,
            tab: false,
            whitespace: false,
            cjk: atom.cjk,
            opening: atom.opening,
            closing: atom.closing,
            punctuation: atom.punctuation,
            glued_prev: false,
            glued_next: false,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct ScalarUnit {
    character: char,
    source: Option<ByteSpan>,
    transformed: bool,
    unit: bool,
}

fn merge_source(first: ByteSpan, second: ByteSpan) -> Option<ByteSpan> {
    let start = first.start().min(second.start());
    let end = first.end().max(second.end());
    ByteSpan::new(start, end).ok()
}

fn combined_source(units: &[ScalarUnit]) -> Option<ByteSpan> {
    let mut sources = units.iter().filter_map(|unit| unit.source);
    let first = sources.next()?;
    let mut start = first.start();
    let mut end = first.end();
    for source in sources {
        start = start.min(source.start());
        end = end.max(source.end());
    }
    ByteSpan::new(start, end).ok()
}

/// Converts source-mapped pieces into atoms, sanitizing before grapheme
/// segmentation so transformed units do not split or inflate a grapheme.
pub(crate) fn atoms_from_pieces(
    pieces: Vec<TextPiece>,
    style: ResolvedStyle,
    link: Option<LinkId>,
) -> (Vec<Atom>, Vec<Option<ByteSpan>>) {
    let mut units: Vec<ScalarUnit> = Vec::new();
    let mut control_spans = Vec::new();
    let mut index = 0usize;
    while index < pieces.len() {
        let piece = &pieces[index];
        if !piece.transformed
            && piece.text == "\r"
            && let Some(next) = pieces.get(index + 1)
            && !next.transformed
            && next.text == "\n"
        {
            units.push(ScalarUnit {
                character: ' ',
                source: merge_source(piece.source, next.source).or(Some(piece.source)),
                transformed: true,
                unit: true,
            });
            index += 2;
            continue;
        }
        for character in piece.text.chars() {
            let (sanitized, is_control) = width::sanitize_char(character);
            if is_control {
                control_spans.push(Some(piece.source));
            }
            let changed = sanitized != character;
            let folded = sanitized == '\n';
            let (replacement, transformed) = if folded {
                (' ', true)
            } else {
                (sanitized, piece.transformed || is_control || changed)
            };
            units.push(ScalarUnit {
                character: replacement,
                source: Some(piece.source),
                transformed,
                unit: piece.transformed || is_control || changed || folded,
            });
        }
        index += 1;
    }

    let sanitized: String = units.iter().map(|unit| unit.character).collect();
    let mut atoms = Vec::new();
    let mut scalar_index = 0usize;
    for grapheme in width::graphemes(&sanitized) {
        let count = grapheme.chars().count();
        let slice = &units[scalar_index..scalar_index + count];
        scalar_index += count;
        if grapheme == "\t" {
            atoms.push(Atom::tab(combined_source(slice), style, link));
            continue;
        }
        if count > 1 && slice[0].unit {
            let grapheme_width = width::grapheme_width(grapheme);
            let first_text = slice[0].character.to_string();
            let first_width = width::grapheme_width(&first_text);
            let rest_text: String = slice[1..].iter().map(|unit| unit.character).collect();
            let rest_width = width::text_width(&rest_text);
            if first_width.saturating_add(rest_width) == grapheme_width {
                let mut first = Atom::new(
                    first_text,
                    first_width,
                    slice[0].source,
                    slice[0].transformed,
                    style,
                    link,
                );
                let mut rest = Atom::new(
                    rest_text,
                    rest_width,
                    combined_source(&slice[1..]),
                    slice[1..].iter().any(|unit| unit.transformed),
                    style,
                    link,
                );
                first.glued_next = true;
                rest.glued_prev = true;
                rest.whitespace = first.whitespace;
                rest.cjk = first.cjk;
                rest.opening = first.opening;
                rest.closing = first.closing;
                rest.punctuation = first.punctuation;
                atoms.push(first);
                atoms.push(rest);
                continue;
            }
        }
        atoms.push(Atom::new(
            grapheme.to_owned(),
            width::grapheme_width(grapheme),
            combined_source(slice),
            slice.iter().any(|unit| unit.transformed),
            style,
            link,
        ));
    }
    (atoms, control_spans)
}

/// Interprets text with a fixed source span as fallback/generated atoms.
pub(crate) fn atoms_from_text(
    text: &str,
    source: Option<ByteSpan>,
    transformed: bool,
    style: ResolvedStyle,
    link: Option<LinkId>,
) -> (Vec<Atom>, Vec<Option<ByteSpan>>) {
    let mut sanitized = String::new();
    let mut control_spans = Vec::new();
    let mut characters = text.chars().peekable();
    while let Some(character) = characters.next() {
        if character == '\r' {
            if characters.peek() == Some(&'\n') {
                characters.next();
                sanitized.push(' ');
            } else {
                control_spans.push(source);
                sanitized.push('\u{FFFD}');
            }
            continue;
        }
        if character == '\n' {
            sanitized.push(' ');
            continue;
        }
        let (replacement, is_control) = width::sanitize_char(character);
        if is_control {
            control_spans.push(source);
        }
        if replacement == '\n' || replacement == '\r' {
            sanitized.push(' ');
        } else {
            sanitized.push(replacement);
        }
    }
    let mut atoms = Vec::new();
    for grapheme in width::graphemes(&sanitized) {
        if grapheme == "\t" {
            atoms.push(Atom::tab(source, style, link));
            continue;
        }
        let grapheme = grapheme.to_owned();
        let width = width::grapheme_width(&grapheme);
        atoms.push(Atom::new(grapheme, width, source, transformed, style, link));
    }
    (atoms, control_spans)
}

/// Splits raw source text into source-mapped character pieces.
pub(crate) fn raw_pieces(
    source_map: &SourceMap,
    span: ByteSpan,
) -> Result<Vec<TextPiece>, SourceError> {
    let raw = source_map.slice(span)?;
    let base = span.start();
    let mut pieces = Vec::new();
    for (offset, character) in raw.char_indices() {
        let end = offset + character.len_utf8();
        let start = base
            .checked_add(u32::try_from(offset).unwrap_or(u32::MAX))
            .ok_or(SourceError::TooLarge { size: offset })?;
        let end = base
            .checked_add(u32::try_from(end).unwrap_or(u32::MAX))
            .ok_or(SourceError::TooLarge { size: end })?;
        pieces.push(TextPiece {
            text: character.to_string(),
            source: ByteSpan::new(start, end)?,
            transformed: false,
        });
    }
    Ok(pieces)
}

/// Converts a byte span into a validated protocol source span.
pub(crate) fn to_source_span(
    source_map: &SourceMap,
    span: ByteSpan,
) -> Result<SourceSpan, crate::layout::LayoutError> {
    let start = source_map.position(span.start())?;
    let end = source_map.position(span.end())?;
    SourceSpan::new(start, end).map_err(|_| {
        crate::layout::LayoutError::Source(SourceError::InvalidSpan {
            start: span.start(),
            end: span.end(),
        })
    })
}

/// Whether a grapheme is a generated marker with no source mapping.
pub(crate) fn generated_atom(text: &str, style: ResolvedStyle, link: Option<LinkId>) -> Atom {
    Atom::new(
        text.to_owned(),
        width::text_width(text),
        None,
        false,
        style,
        link,
    )
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum WrapMode {
    Text,
    Code,
}

pub(crate) struct WrapResult {
    pub(crate) lines: Vec<Vec<Atom>>,
    pub(crate) diagnostics: Vec<(LayoutIssue, Option<ByteSpan>)>,
}

/// Greedily wraps atoms into lines of at most `max_width` columns.
///
/// Code lines keep their leading indentation on continuation lines, and the
/// indentation is compressed on narrow widths.
pub(crate) fn wrap_atoms(
    atoms: Vec<Atom>,
    max_width: u32,
    start_column: u32,
    mode: WrapMode,
) -> WrapResult {
    let mut lines = Vec::new();
    let mut diagnostics = Vec::new();
    if atoms.is_empty() {
        return WrapResult { lines, diagnostics };
    }
    let leading_ws_count = if mode == WrapMode::Code {
        atoms.iter().take_while(|atom| atom.whitespace).count()
    } else {
        0
    };
    let continuation = if leading_ws_count > 0 {
        let mut column = start_column;
        for atom in &atoms[..leading_ws_count] {
            let width = if atom.tab {
                width::TAB_STOP - (column % width::TAB_STOP)
            } else {
                atom.width
            };
            column = column.saturating_add(width);
        }
        let width = column
            .saturating_sub(start_column)
            .min(max_width.saturating_sub(2));
        (width > 0).then(|| {
            let first = &atoms[0];
            Atom::new(
                " ".repeat(width as usize),
                width,
                None,
                false,
                first.style,
                first.link,
            )
        })
    } else {
        None
    };
    let suppress_leading_break =
        |index: usize| mode == WrapMode::Code && leading_ws_count > 0 && index <= leading_ws_count;
    let mut index = 0usize;
    let mut emitted = 0usize;
    while index < atoms.len() {
        let line_start = index;
        let mut line: Vec<Atom> = Vec::new();
        let mut line_width = 0u32;
        let mut prefix_len = 0usize;
        if emitted > 0
            && let Some(continuation) = &continuation
        {
            line.push(continuation.clone());
            line_width = continuation.width;
            prefix_len = 1;
        }
        let mut last_break: Option<usize> = None;
        loop {
            if index >= atoms.len() {
                lines.push(line);
                return WrapResult { lines, diagnostics };
            }
            let mut atom = atoms[index].clone();
            if atom.tab {
                let column = start_column.saturating_add(line_width);
                let spaces = width::TAB_STOP - (column % width::TAB_STOP);
                let original_spaces = spaces.max(1);
                let mut width = original_spaces;
                if width > max_width && line.len() == prefix_len {
                    diagnostics.push((LayoutIssue::PhysicalLimit, atom.source));
                    width = max_width.max(1);
                }
                let text = " ".repeat(width as usize);
                atom.tab = false;
                atom.whitespace = true;
                atom.cjk = false;
                atom.opening = false;
                atom.closing = false;
                atom.punctuation = false;
                atom.transformed = true;
                atom.text = text;
                atom.width = width;
            }
            if line.len() == prefix_len
                && prefix_len > 0
                && line_width.saturating_add(atom.width) > max_width
            {
                line.clear();
                line_width = 0;
                prefix_len = 0;
                last_break = None;
            }
            if atom.width > max_width && line.is_empty() {
                diagnostics.push((LayoutIssue::PhysicalLimit, atom.source));
                let replacement = Atom::replacement(&atom);
                line_width = replacement.width;
                line.push(replacement);
                index += 1;
                continue;
            }
            if line_width.saturating_add(atom.width) <= max_width {
                if line.len() > prefix_len
                    && !suppress_leading_break(index)
                    && let Some(previous) = line.last()
                    && can_break(previous, &atom)
                {
                    last_break = Some(line.len());
                }
                line_width = line_width.saturating_add(atom.width);
                line.push(atom);
                index += 1;
                continue;
            }
            if line.is_empty() {
                diagnostics.push((LayoutIssue::PhysicalLimit, atom.source));
                let replacement = Atom::replacement(&atom);
                line_width = replacement.width;
                line.push(replacement);
                index += 1;
                continue;
            }
            if mode == WrapMode::Text && atom.whitespace && !atom.glued_next {
                lines.push(line);
                emitted += 1;
                index += 1;
                break;
            }
            if mode == WrapMode::Code && atom.whitespace && !atom.glued_next {
                diagnostics.push((LayoutIssue::CodeWrap, atom.source));
                lines.push(line);
                emitted += 1;
                break;
            }
            let previous_allows_break = line.len() > prefix_len
                && !suppress_leading_break(index)
                && line
                    .last()
                    .is_some_and(|previous| can_break(previous, &atom));
            if previous_allows_break {
                if mode == WrapMode::Code {
                    diagnostics.push((LayoutIssue::CodeWrap, atom.source));
                }
                lines.push(line);
                emitted += 1;
                break;
            }
            if let Some(break_index) = last_break.filter(|break_index| *break_index > prefix_len) {
                if mode == WrapMode::Code {
                    diagnostics.push((LayoutIssue::CodeWrap, atom.source));
                }
                line.truncate(break_index);
                lines.push(line);
                emitted += 1;
                index = line_start + (break_index - prefix_len);
                break;
            }
            match mode {
                WrapMode::Code => {
                    diagnostics.push((LayoutIssue::CodeWrap, atom.source));
                    diagnostics.push((LayoutIssue::HardBreak, atom.source));
                }
                WrapMode::Text => {
                    diagnostics.push((LayoutIssue::HardBreak, atom.source));
                }
            }
            if mode == WrapMode::Text && line.len() > prefix_len {
                let mut rollback = line.len();
                if atom.closing {
                    rollback -= 1;
                }
                while rollback > prefix_len && line[rollback - 1].opening {
                    rollback -= 1;
                }
                if rollback > prefix_len && rollback < line.len() {
                    line.truncate(rollback);
                    lines.push(line);
                    emitted += 1;
                    index = line_start + (rollback - prefix_len);
                    break;
                }
            }
            lines.push(line);
            emitted += 1;
            break;
        }
    }
    WrapResult { lines, diagnostics }
}

pub(crate) fn can_break(previous: &Atom, next: &Atom) -> bool {
    if previous.glued_next || next.glued_prev {
        return false;
    }
    if next.closing || previous.opening {
        return false;
    }
    if previous.whitespace {
        return true;
    }
    if next.whitespace {
        return false;
    }
    if previous.punctuation && next.punctuation {
        return false;
    }
    previous.cjk || next.cjk
}

/// Builds layout spans from one line of atoms.
pub(crate) fn spans_from_atoms(
    atoms: &[Atom],
    source_map: &SourceMap,
) -> Result<Vec<LayoutSpan>, crate::layout::LayoutError> {
    let mut output: Vec<LayoutSpan> = Vec::new();
    let mut previous_transformed = true;
    for atom in atoms {
        let source_span = match atom.source {
            Some(span) => Some(to_source_span(source_map, span)?),
            None => None,
        };
        let can_merge = !atom.transformed
            && !previous_transformed
            && output.last().is_some_and(|previous| {
                previous.style == atom.style
                    && previous.link == atom.link
                    && match (previous.source_span, source_span) {
                        (None, None) => true,
                        (Some(previous_span), Some(next_span)) => can_merge_source(
                            previous_span,
                            next_span,
                            &previous.text,
                            &atom.text,
                            source_map,
                        )
                        .unwrap_or(false),
                        _ => false,
                    }
            });
        if can_merge {
            let Some(previous) = output.last_mut() else {
                continue;
            };
            previous.text.push_str(&atom.text);
            previous.display_width = previous.display_width.saturating_add(atom.width);
            if previous.source_span.is_some() {
                previous.source_span =
                    merged_source_span(previous.source_span, source_span, source_map)?;
            }
            continue;
        }
        output.push(LayoutSpan {
            text: atom.text.clone(),
            display_width: atom.width,
            style: atom.style,
            link: atom.link,
            source_span,
        });
        previous_transformed = atom.transformed;
    }
    Ok(output)
}

fn can_merge_source(
    previous: SourceSpan,
    next: SourceSpan,
    previous_text: &str,
    next_text: &str,
    source_map: &SourceMap,
) -> Option<bool> {
    if previous == next {
        return Some(true);
    }
    if previous.end() != next.start() && next.end() != previous.start() {
        return Some(false);
    }
    let start = previous.start().min(next.start());
    let end = previous.end().max(next.end());
    let start_offset = source_map.offset(start).ok()?;
    let end_offset = source_map.offset(end).ok()?;
    let span = ByteSpan::new(start_offset, end_offset).ok()?;
    let source_text = source_map.slice(span).ok()?;
    let candidate = if previous.end() == next.start() {
        format!("{previous_text}{next_text}")
    } else {
        format!("{next_text}{previous_text}")
    };
    Some(source_text == candidate)
}

fn merged_source_span(
    previous: Option<SourceSpan>,
    next: Option<SourceSpan>,
    source_map: &SourceMap,
) -> Result<Option<SourceSpan>, crate::layout::LayoutError> {
    let (previous, next) = match (previous, next) {
        (Some(previous), Some(next)) => (previous, next),
        (previous, _) => return Ok(previous),
    };
    if previous == next {
        return Ok(Some(previous));
    }
    let start = previous.start().min(next.start());
    let end = previous.end().max(next.end());
    let start_offset = source_map.offset(start)?;
    let end_offset = source_map.offset(end)?;
    let span = ByteSpan::new(start_offset, end_offset)?;
    Ok(Some(to_source_span(source_map, span)?))
}

/// Returns the source range covered by the atoms of one line.
pub(crate) fn line_source_span(
    atoms: &[Atom],
    source_map: &SourceMap,
) -> Result<Option<SourceSpan>, crate::layout::LayoutError> {
    let sources: Vec<ByteSpan> = atoms.iter().filter_map(|atom| atom.source).collect();
    let Some(first) = sources.first() else {
        return Ok(None);
    };
    let min_start = sources
        .iter()
        .map(|span| span.start())
        .min()
        .unwrap_or(first.start());
    let max_end = sources
        .iter()
        .map(|span| span.end())
        .max()
        .unwrap_or(first.end());
    let span = ByteSpan::new(min_start, max_end)?;
    Ok(Some(to_source_span(source_map, span)?))
}
