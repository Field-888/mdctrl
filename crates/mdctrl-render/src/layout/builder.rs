//! Block layout and line construction.

use std::collections::{HashMap, HashSet};

use mdctrl_protocol::SourceSpan;

use super::LayoutError;
use super::diagnostic::{self, LayoutIssue};
use super::media::{MediaFallback, MediaMetrics};
use super::model::{DocLayout, LayoutDiagnostic, LayoutLine, LineKind, ResolvedStyle, StyleToken};
use super::source_index::SourceIndex;
use super::text::{self, Atom, WrapMode};
use super::width;
use crate::doc_model::{
    BlockContent, BlockId, BlockKind, DocBlock, DocModel, FootnoteBlock, InlineItem, InlineKind,
    LinkId, MediaId, MediaKind, TextStyle,
};
use crate::parse::TableAlignment;
use crate::source::ByteSpan;
use crate::source::text::{
    TextPiece, code_span_text_pieces, link_target_text, plain_text, plain_text_pieces,
};

#[derive(Clone)]
struct PrefixPart {
    text: String,
    style: ResolvedStyle,
}

#[derive(Clone)]
enum SourcePrefix {
    Quote,
    Spaces(usize),
}

#[derive(Clone)]
struct PrefixLayer {
    first: Vec<PrefixPart>,
    rest: Vec<PrefixPart>,
    used: bool,
    source_prefix: Option<SourcePrefix>,
}

struct LayoutBuilder<'a> {
    model: &'a DocModel,
    width: u32,
    media: &'a MediaMetrics,
    lines: Vec<LayoutLine>,
    diagnostics: Vec<LayoutDiagnostic>,
    prefixes: Vec<PrefixLayer>,
    piece_cache: HashMap<(u32, u32, bool), Vec<TextPiece>>,
    decoration_reported: HashSet<BlockId>,
    defined_footnotes: HashSet<u32>,
    block_spans: HashMap<BlockId, ByteSpan>,
    active_prefix_limit: Option<u32>,
}

impl<'a> LayoutBuilder<'a> {
    fn new(model: &'a DocModel, width: u32, media: &'a MediaMetrics) -> Self {
        let defined_footnotes = model
            .footnotes
            .iter()
            .filter_map(|note| note.number)
            .collect();
        let mut block_spans = HashMap::new();
        let mut stack: Vec<&DocBlock> = model
            .blocks
            .iter()
            .chain(model.footnotes.iter().flat_map(|note| note.blocks.iter()))
            .collect();
        while let Some(block) = stack.pop() {
            block_spans.insert(block.id, block.span);
            if let BlockContent::Blocks(children) = &block.content {
                stack.extend(children);
            }
        }
        Self {
            model,
            width,
            media,
            lines: Vec::new(),
            diagnostics: Vec::new(),
            prefixes: Vec::new(),
            piece_cache: HashMap::new(),
            decoration_reported: HashSet::new(),
            defined_footnotes,
            block_spans,
            active_prefix_limit: None,
        }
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

    fn marker_style() -> ResolvedStyle {
        Self::base_style(StyleToken::Marker)
    }

    fn resolve_style(base: StyleToken, style: TextStyle, link: Option<LinkId>) -> ResolvedStyle {
        let token = if base == StyleToken::Text && link.is_some() {
            StyleToken::Link
        } else {
            base
        };
        ResolvedStyle {
            token,
            emphasis: style.emphasis,
            strong: style.strong,
            strikethrough: style.strikethrough,
            code: style.code,
        }
    }

    fn source_span(&self, span: ByteSpan) -> Result<SourceSpan, LayoutError> {
        text::to_source_span(&self.model.source_map, span)
    }

    fn push_diagnostic(
        &mut self,
        issue: LayoutIssue,
        span: Option<ByteSpan>,
        related: Vec<ByteSpan>,
    ) -> Result<(), LayoutError> {
        let span = match span {
            Some(span) => Some(self.source_span(span)?),
            None => None,
        };
        let related = related
            .into_iter()
            .map(|span| self.source_span(span))
            .collect::<Result<Vec<_>, _>>()?;
        self.diagnostics
            .push(diagnostic::diagnostic(issue, span, related));
        Ok(())
    }

    fn record_control_spans(&mut self, spans: &[Option<ByteSpan>]) -> Result<(), LayoutError> {
        for span in spans {
            self.push_diagnostic(LayoutIssue::ControlCharacter, *span, Vec::new())?;
        }
        Ok(())
    }

    fn pieces(&mut self, span: ByteSpan, code: bool) -> Result<Vec<TextPiece>, LayoutError> {
        let key = (span.start(), span.end(), code);
        if let Some(pieces) = self.piece_cache.get(&key) {
            return Ok(pieces.clone());
        }
        let pieces = if code {
            code_span_text_pieces(&self.model.source_map, span)?
        } else {
            plain_text_pieces(&self.model.source_map, span)?
        };
        self.piece_cache.insert(key, pieces.clone());
        Ok(pieces)
    }

    fn raw_prefix_width(&self) -> u32 {
        self.prefixes.iter().fold(0u32, |total, layer| {
            let parts = if layer.used {
                &layer.rest
            } else {
                &layer.first
            };
            parts.iter().fold(total, |total, part| {
                total.saturating_add(width::text_width(&part.text))
            })
        })
    }

    fn allowed_prefix_width(&self) -> u32 {
        self.active_prefix_limit
            .unwrap_or_else(|| self.width.saturating_sub(1))
    }

    fn compressed_prefix_width(&self) -> u32 {
        self.raw_prefix_width().min(self.allowed_prefix_width())
    }

    fn take_prefix_atoms(&mut self, block_id: BlockId) -> Result<(Vec<Atom>, u32), LayoutError> {
        let mut atoms = Vec::new();
        for layer in &mut self.prefixes {
            let parts = if layer.used {
                &layer.rest
            } else {
                &layer.first
            };
            for part in parts {
                atoms.push(text::generated_atom(&part.text, part.style, None));
            }
            layer.used = true;
        }
        let mut total: u32 = atoms.iter().map(|atom| atom.width).sum();
        let allowed = self.allowed_prefix_width();
        if total > allowed {
            if self.decoration_reported.insert(block_id) {
                let span = match self.block_spans.get(&block_id).copied() {
                    Some(span) => Some(self.source_span(span)?),
                    None => None,
                };
                self.diagnostics.push(diagnostic::diagnostic(
                    LayoutIssue::DecorationOmitted,
                    span,
                    Vec::new(),
                ));
            }
            while total > allowed {
                let Some(last) = atoms.last_mut() else {
                    break;
                };
                if last.text.is_empty() {
                    atoms.pop();
                    continue;
                }
                let graphemes = width::graphemes(&last.text);
                let Some(last_grapheme) = graphemes.last() else {
                    atoms.pop();
                    continue;
                };
                let removed = width::grapheme_width(last_grapheme);
                let remaining_len = last.text.len().saturating_sub(last_grapheme.len());
                last.text.truncate(remaining_len);
                last.width = last.width.saturating_sub(removed);
                total = total.saturating_sub(removed);
                if last.text.is_empty() {
                    atoms.pop();
                }
            }
        }
        Ok((atoms, total))
    }

    fn emit_line_atoms(
        &mut self,
        block_id: BlockId,
        kind: LineKind,
        atoms: Vec<Atom>,
        source_override: Option<ByteSpan>,
    ) -> Result<(), LayoutError> {
        let (prefix_atoms, _prefix_width) = self.take_prefix_atoms(block_id)?;
        let mut all_atoms = prefix_atoms;
        all_atoms.extend(atoms);
        let display_width = all_atoms
            .iter()
            .fold(0u32, |total, atom| total.saturating_add(atom.width));
        let spans = text::spans_from_atoms(&all_atoms, &self.model.source_map)?;
        let line_source = match text::line_source_span(&all_atoms, &self.model.source_map)? {
            Some(span) => Some(span),
            None => match source_override {
                Some(span) => Some(self.source_span(span)?),
                None => None,
            },
        };
        self.lines.push(LayoutLine {
            block_id,
            kind,
            display_width,
            source_span: line_source,
            spans,
        });
        Ok(())
    }

    fn emit_blank(&mut self, block_id: BlockId) {
        self.lines.push(LayoutLine {
            block_id,
            kind: LineKind::Blank,
            display_width: 0,
            source_span: None,
            spans: Vec::new(),
        });
    }

    fn emit_flow(
        &mut self,
        block_id: BlockId,
        kind: LineKind,
        segments: Vec<Vec<Atom>>,
        mode: WrapMode,
        forced_source: Option<ByteSpan>,
    ) -> Result<(), LayoutError> {
        let reserved = segments
            .iter()
            .flat_map(|segment| segment.iter())
            .map(|atom| {
                if atom.tab {
                    width::TAB_STOP
                } else {
                    atom.width
                }
            })
            .max()
            .unwrap_or(0)
            .min(self.width);
        let allowed = if reserved == 0 {
            self.width
        } else {
            self.width.saturating_sub(reserved)
        };
        let previous = self.active_prefix_limit.replace(allowed);
        let result = self.emit_flow_inner(block_id, kind, segments, mode, forced_source);
        self.active_prefix_limit = previous;
        result
    }

    fn emit_flow_inner(
        &mut self,
        block_id: BlockId,
        kind: LineKind,
        segments: Vec<Vec<Atom>>,
        mode: WrapMode,
        forced_source: Option<ByteSpan>,
    ) -> Result<(), LayoutError> {
        if segments.is_empty() {
            self.emit_line_atoms(block_id, kind, Vec::new(), forced_source)?;
            return Ok(());
        }
        for segment in segments {
            if segment.is_empty() {
                self.emit_line_atoms(block_id, kind, Vec::new(), forced_source)?;
                continue;
            }
            let prefix_width = self.compressed_prefix_width();
            let max_width = self.width.saturating_sub(prefix_width).max(1);
            let wrapped = text::wrap_atoms(segment, max_width, prefix_width, mode);
            self.record_wrap_diagnostics(wrapped.diagnostics)?;
            if wrapped.lines.is_empty() {
                self.emit_line_atoms(block_id, kind, Vec::new(), forced_source)?;
            } else {
                for line in wrapped.lines {
                    self.emit_line_atoms(block_id, kind, line, forced_source)?;
                }
            }
        }
        Ok(())
    }

    fn record_wrap_diagnostics(
        &mut self,
        diagnostics: Vec<(LayoutIssue, Option<ByteSpan>)>,
    ) -> Result<(), LayoutError> {
        for (issue, span) in diagnostics {
            let span = match span {
                Some(span) => Some(self.source_span(span)?),
                None => None,
            };
            self.diagnostics
                .push(diagnostic::diagnostic(issue, span, Vec::new()));
        }
        Ok(())
    }

    fn inline_segments(
        &mut self,
        block_id: BlockId,
        items: &[InlineItem],
        base_token: StyleToken,
    ) -> Result<Vec<Vec<Atom>>, LayoutError> {
        let mut segments: Vec<Vec<Atom>> = vec![Vec::new()];
        for item in items {
            match &item.kind {
                InlineKind::Span(span) => {
                    let style = Self::resolve_style(base_token, span.style, span.link);
                    let pieces = self.pieces(span.span, span.style.code)?;
                    let (atoms, controls) = text::atoms_from_pieces(pieces, style, span.link);
                    self.record_control_spans(&controls)?;
                    if let Some(current) = segments.last_mut() {
                        current.extend(atoms);
                    }
                }
                InlineKind::Break { hard } => {
                    if *hard {
                        segments.push(Vec::new());
                    } else {
                        let newline = self.newline_span(item.span);
                        let style = Self::base_style(base_token);
                        let (atoms, controls) =
                            text::atoms_from_text(" ", newline, true, style, None);
                        self.record_control_spans(&controls)?;
                        if let Some(current) = segments.last_mut() {
                            current.extend(atoms);
                        }
                    }
                }
                InlineKind::Media { media, link } => {
                    let style_token = if base_token == StyleToken::Text && link.is_some() {
                        StyleToken::Link
                    } else {
                        base_token
                    };
                    let style = Self::base_style(style_token);
                    let atoms = self.inline_media_atoms(block_id, *media, *link, style)?;
                    if let Some(current) = segments.last_mut() {
                        current.extend(atoms);
                    }
                }
                InlineKind::FootnoteRef { label, number } => {
                    let text_value = if self.defined_footnotes.contains(number) {
                        format!("[{number}]")
                    } else {
                        format!("[^{label}]")
                    };
                    let style = Self::base_style(base_token);
                    let (atoms, controls) =
                        text::atoms_from_text(&text_value, Some(item.span), true, style, None);
                    self.record_control_spans(&controls)?;
                    if let Some(current) = segments.last_mut() {
                        current.extend(atoms);
                    }
                }
                InlineKind::Html { raw_span } => {
                    let pieces = text::raw_pieces(&self.model.source_map, *raw_span)?;
                    let style = Self::base_style(StyleToken::Muted);
                    let (atoms, controls) = text::atoms_from_pieces(pieces, style, None);
                    self.record_control_spans(&controls)?;
                    if let Some(current) = segments.last_mut() {
                        current.extend(atoms);
                    }
                }
            }
        }
        Ok(segments)
    }

    fn newline_span(&self, zero_span: ByteSpan) -> Option<ByteSpan> {
        let bytes = self.model.source_map.as_str().as_bytes();
        let start = zero_span.start() as usize;
        let length = match (bytes.get(start), bytes.get(start + 1)) {
            (Some(b'\r'), Some(b'\n')) => 2,
            (Some(b'\r' | b'\n'), _) => 1,
            _ => 0,
        };
        ByteSpan::new(zero_span.start(), zero_span.start() + length as u32).ok()
    }

    fn media_source_text(
        &mut self,
        block_id: BlockId,
        media_id: MediaId,
    ) -> Result<(String, ByteSpan), LayoutError> {
        let Some(media_node) = self
            .model
            .media
            .get(media_id.0 as usize)
            .filter(|node| node.id == media_id)
        else {
            return Err(LayoutError::InvalidBlockTree { block: block_id });
        };
        let span = media_node.span;
        let metric = self.media.entries.get(&media_id);
        if metric.is_some_and(|metric| metric.kind != media_node.kind) {
            let some_span = Some(self.source_span(span)?);
            self.diagnostics.push(diagnostic::diagnostic(
                LayoutIssue::MediaUnsupported,
                some_span,
                Vec::new(),
            ));
        }
        let fallback = metric.and_then(|metric| metric.fallback.as_ref());
        let mut text_value = match fallback {
            Some(MediaFallback::Text(text)) | Some(MediaFallback::Source(text)) => text.clone(),
            None => match media_node.kind {
                MediaKind::Formula => match media_node.source {
                    Some(source) => self.model.source_map.slice(source)?.to_owned(),
                    None => "[formula]".to_owned(),
                },
                MediaKind::Mermaid => match media_node.source {
                    Some(source) => self.model.source_map.slice(source)?.to_owned(),
                    None => "[mermaid]".to_owned(),
                },
                MediaKind::Image => {
                    let alt = match media_node.alt {
                        Some(alt) => Some(plain_text(&self.model.source_map, alt)?.text),
                        None => None,
                    };
                    let target = match media_node.target {
                        Some(target) => {
                            Some(link_target_text(&self.model.source_map, target)?.text)
                        }
                        None => None,
                    };
                    match (
                        alt.filter(|alt| !alt.is_empty()),
                        target.filter(|target| !target.is_empty()),
                    ) {
                        (Some(alt), Some(target)) => format!("{alt} ({target})"),
                        (Some(alt), None) => alt,
                        (None, Some(target)) => target,
                        (None, None) => "[image]".to_owned(),
                    }
                }
            },
        };
        if text_value.is_empty() {
            text_value = match media_node.kind {
                MediaKind::Formula => "[formula]".to_owned(),
                MediaKind::Mermaid => "[mermaid]".to_owned(),
                MediaKind::Image => "[image]".to_owned(),
            };
        }
        let source_span = self.source_span(span)?;
        self.diagnostics.push(diagnostic::diagnostic(
            LayoutIssue::MediaFallback,
            Some(source_span),
            Vec::new(),
        ));
        Ok((text_value, span))
    }

    fn inline_media_atoms(
        &mut self,
        block_id: BlockId,
        media_id: MediaId,
        link: Option<LinkId>,
        style: ResolvedStyle,
    ) -> Result<Vec<Atom>, LayoutError> {
        let (text_value, span) = self.media_source_text(block_id, media_id)?;
        let (atoms, controls) = text::atoms_from_text(&text_value, Some(span), true, style, link);
        self.record_control_spans(&controls)?;
        Ok(atoms)
    }

    fn layout_inline_block(
        &mut self,
        block: &DocBlock,
        items: &[InlineItem],
        base_token: StyleToken,
        kind: LineKind,
    ) -> Result<(), LayoutError> {
        if items.is_empty() {
            self.emit_line_atoms(block.id, kind, Vec::new(), Some(block.span))?;
            return Ok(());
        }
        let segments = self.inline_segments(block.id, items, base_token)?;
        self.emit_flow(block.id, kind, segments, WrapMode::Text, Some(block.span))
    }

    fn layout_blocks(
        &mut self,
        blocks: &[DocBlock],
        base_token: StyleToken,
        separate: bool,
    ) -> Result<(), LayoutError> {
        let mut previous: Option<BlockId> = None;
        for block in blocks {
            let before = self.lines.len();
            self.layout_block(block, base_token)?;
            if self.lines.len() > before {
                if separate
                    && let Some(previous) = previous
                    && self
                        .lines
                        .get(before.saturating_sub(1))
                        .is_none_or(|line| line.kind != LineKind::Blank)
                {
                    self.lines.insert(
                        before,
                        LayoutLine {
                            block_id: previous,
                            kind: LineKind::Blank,
                            display_width: 0,
                            source_span: None,
                            spans: Vec::new(),
                        },
                    );
                }
                previous = Some(block.id);
            }
        }
        Ok(())
    }

    fn layout_block(
        &mut self,
        block: &DocBlock,
        base_token: StyleToken,
    ) -> Result<(), LayoutError> {
        match (&block.kind, &block.content) {
            (BlockKind::Paragraph, BlockContent::Inlines(items)) => {
                self.layout_inline_block(block, items, base_token, LineKind::Text)
            }
            (BlockKind::Heading { level }, BlockContent::Inlines(items)) => {
                if !(1..=6).contains(level) {
                    return Err(LayoutError::InvalidBlockTree { block: block.id });
                }
                self.layout_inline_block(block, items, StyleToken::Heading(*level), LineKind::Text)
            }
            (BlockKind::BlockQuote, BlockContent::Blocks(children)) => {
                let style = Self::base_style(StyleToken::Quote);
                self.prefixes.push(PrefixLayer {
                    first: vec![PrefixPart {
                        text: "> ".to_owned(),
                        style,
                    }],
                    rest: vec![PrefixPart {
                        text: "> ".to_owned(),
                        style,
                    }],
                    used: false,
                    source_prefix: Some(SourcePrefix::Quote),
                });
                let result = self.layout_blocks(children, StyleToken::Quote, true);
                self.prefixes.pop();
                result
            }
            (
                BlockKind::List {
                    ordered,
                    start,
                    tight,
                },
                BlockContent::Blocks(children),
            ) => self.layout_list(block.id, children, *ordered, *start, *tight, base_token),
            (BlockKind::List { .. }, BlockContent::Inlines(items)) => {
                self.layout_inline_block(block, items, base_token, LineKind::Text)
            }
            (BlockKind::ListItem { task: _ }, BlockContent::Blocks(children)) => {
                self.layout_blocks(children, base_token, false)
            }
            (BlockKind::ListItem { task: _ }, BlockContent::Inlines(items)) => {
                self.layout_inline_block(block, items, base_token, LineKind::Text)
            }
            (BlockKind::Code { .. }, BlockContent::Text(content)) => self.layout_raw_lines(
                block,
                *content,
                StyleToken::Code,
                LineKind::Code,
                WrapMode::Code,
            ),
            (BlockKind::Table { alignments }, BlockContent::Blocks(rows)) => {
                self.layout_table(block, rows, alignments, base_token)
            }
            (BlockKind::TableRow, BlockContent::Blocks(children)) => {
                self.layout_blocks(children, base_token, false)
            }
            (BlockKind::TableCell, BlockContent::Inlines(items)) => {
                self.layout_inline_block(block, items, base_token, LineKind::Text)
            }
            (BlockKind::Rule, BlockContent::None) => self.layout_rule(block),
            (BlockKind::Callout { kind, title }, BlockContent::Blocks(children)) => {
                self.layout_callout(block, kind, title.as_deref(), children)
            }
            (BlockKind::Media { media }, BlockContent::None) => {
                self.layout_media_block(block, *media, base_token)
            }
            (BlockKind::Html, BlockContent::Text(content)) => self.layout_raw_lines(
                block,
                *content,
                StyleToken::Muted,
                LineKind::Text,
                WrapMode::Text,
            ),
            (BlockKind::FootnoteDefinition { label }, BlockContent::Blocks(children)) => {
                let marker = self.sanitized_prefix_text(&format!("[^{label}] "), block.span)?;
                let width = width::text_width(&marker);
                let style = Self::marker_style();
                self.prefixes.push(PrefixLayer {
                    first: vec![PrefixPart {
                        text: marker,
                        style,
                    }],
                    rest: vec![PrefixPart {
                        text: " ".repeat(width as usize),
                        style,
                    }],
                    used: false,
                    source_prefix: None,
                });
                let result = self.layout_blocks(children, base_token, true);
                self.prefixes.pop();
                result
            }
            (BlockKind::Paragraph, _)
            | (BlockKind::Heading { .. }, _)
            | (BlockKind::BlockQuote, _)
            | (BlockKind::List { .. }, _)
            | (BlockKind::ListItem { .. }, _)
            | (BlockKind::Code { .. }, _)
            | (BlockKind::Table { .. }, _)
            | (BlockKind::TableRow, _)
            | (BlockKind::TableCell, _)
            | (BlockKind::Rule, _)
            | (BlockKind::Callout { .. }, _)
            | (BlockKind::Media { .. }, _)
            | (BlockKind::Html, _)
            | (BlockKind::FootnoteDefinition { .. }, _) => {
                Err(LayoutError::InvalidBlockTree { block: block.id })
            }
        }
    }

    fn layout_list(
        &mut self,
        _list_id: BlockId,
        children: &[DocBlock],
        ordered: bool,
        start: u32,
        tight: bool,
        base_token: StyleToken,
    ) -> Result<(), LayoutError> {
        let items: Vec<&DocBlock> = children.iter().collect();
        for item in &items {
            if !matches!(item.kind, BlockKind::ListItem { .. }) {
                return Err(LayoutError::InvalidBlockTree { block: item.id });
            }
        }
        let max_number = if ordered {
            let count = u32::try_from(items.len()).unwrap_or(u32::MAX);
            start.saturating_add(count.saturating_sub(1))
        } else {
            0
        };
        let digits = if ordered {
            max_number.to_string().len()
        } else {
            0
        };
        for (index, item) in items.iter().enumerate() {
            let BlockKind::ListItem { task } = item.kind else {
                return Err(LayoutError::InvalidBlockTree { block: item.id });
            };
            let number = if ordered {
                start.saturating_add(u32::try_from(index).unwrap_or(u32::MAX))
            } else {
                1
            };
            let mut marker = if ordered {
                format!("{number:>digits$}. ")
            } else {
                "- ".to_owned()
            };
            let source_indent = width::text_width(&marker) as usize;
            if let Some(done) = task {
                marker.push_str(if done { "[x] " } else { "[ ] " });
            }
            let marker_width = width::text_width(&marker);
            let style = Self::marker_style();
            self.prefixes.push(PrefixLayer {
                first: vec![PrefixPart {
                    text: marker,
                    style,
                }],
                rest: vec![PrefixPart {
                    text: " ".repeat(marker_width as usize),
                    style,
                }],
                used: false,
                source_prefix: Some(SourcePrefix::Spaces(source_indent)),
            });
            let before = self.lines.len();
            let mut result = match &item.content {
                BlockContent::Blocks(blocks) => self.layout_blocks(blocks, base_token, false),
                BlockContent::Inlines(items) => {
                    self.layout_inline_block(item, items, base_token, LineKind::Text)
                }
                BlockContent::Text(_) | BlockContent::None => {
                    self.layout_inline_block(item, &[], base_token, LineKind::Text)
                }
            };
            if result.is_ok() && self.lines.len() == before {
                result = self.emit_line_atoms(item.id, LineKind::Text, Vec::new(), Some(item.span));
            }
            self.prefixes.pop();
            result?;
            if !tight && index + 1 < items.len() {
                self.emit_blank(item.id);
            }
        }
        Ok(())
    }

    fn layout_raw_lines(
        &mut self,
        block: &DocBlock,
        content: ByteSpan,
        token: StyleToken,
        kind: LineKind,
        mode: WrapMode,
    ) -> Result<(), LayoutError> {
        let lines = self.split_source_lines(content);
        if lines.is_empty() {
            self.emit_flow(block.id, kind, Vec::new(), mode, Some(content))?;
            return Ok(());
        }
        let style = Self::base_style(token);
        for line_span in lines {
            let line_span = self.strip_source_prefixes(line_span)?;
            let pieces = text::raw_pieces(&self.model.source_map, line_span)?;
            let (atoms, controls) = text::atoms_from_pieces(pieces, style, None);
            self.record_control_spans(&controls)?;
            self.emit_flow(block.id, kind, vec![atoms], mode, Some(line_span))?;
        }
        Ok(())
    }

    fn strip_source_prefixes(&self, mut span: ByteSpan) -> Result<ByteSpan, LayoutError> {
        for layer in &self.prefixes {
            let Some(kind) = &layer.source_prefix else {
                continue;
            };
            let raw = self.model.source_map.slice(span)?;
            let bytes = raw.as_bytes();
            let consumed = match kind {
                SourcePrefix::Quote => {
                    let mut index = 0usize;
                    let mut spaces = 0usize;
                    while index < bytes.len() && bytes[index] == b' ' && spaces < 3 {
                        index += 1;
                        spaces += 1;
                    }
                    if bytes.get(index) != Some(&b'>') {
                        0
                    } else {
                        index += 1;
                        if bytes
                            .get(index)
                            .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
                        {
                            index += 1;
                        }
                        index
                    }
                }
                SourcePrefix::Spaces(count) => {
                    let available = bytes.iter().take_while(|byte| **byte == b' ').count();
                    if available >= *count { *count } else { 0 }
                }
            };
            if consumed > 0 {
                let consumed =
                    u32::try_from(consumed).map_err(|_| LayoutError::LineCountOverflow)?;
                let start = span
                    .start()
                    .checked_add(consumed)
                    .ok_or(LayoutError::LineCountOverflow)?;
                span = ByteSpan::new(start, span.end())?;
            }
        }
        Ok(span)
    }

    fn strip_source_prefix_text<'b>(&self, mut line: &'b str) -> &'b str {
        for layer in &self.prefixes {
            let Some(kind) = &layer.source_prefix else {
                continue;
            };
            let bytes = line.as_bytes();
            let consumed = match kind {
                SourcePrefix::Quote => {
                    let mut index = 0usize;
                    let mut spaces = 0usize;
                    while index < bytes.len() && bytes[index] == b' ' && spaces < 3 {
                        index += 1;
                        spaces += 1;
                    }
                    if bytes.get(index) != Some(&b'>') {
                        0
                    } else {
                        index += 1;
                        if bytes
                            .get(index)
                            .is_some_and(|byte| matches!(byte, b' ' | b'\t'))
                        {
                            index += 1;
                        }
                        index
                    }
                }
                SourcePrefix::Spaces(count) => {
                    let available = bytes.iter().take_while(|byte| **byte == b' ').count();
                    if available >= *count { *count } else { 0 }
                }
            };
            if consumed > 0 {
                line = &line[consumed..];
            }
        }
        line
    }

    fn split_source_lines(&self, span: ByteSpan) -> Vec<ByteSpan> {
        let bytes = self.model.source_map.as_str().as_bytes();
        let start = span.start() as usize;
        let end = span.end() as usize;
        let mut lines = Vec::new();
        let mut line_start = start;
        let mut index = start;
        while index < end {
            match bytes[index] {
                b'\r' | b'\n' => {
                    if let Ok(line) = ByteSpan::new(line_start as u32, index as u32) {
                        lines.push(line);
                    }
                    if bytes[index] == b'\r' && index + 1 < end && bytes[index + 1] == b'\n' {
                        index += 2;
                    } else {
                        index += 1;
                    }
                    line_start = index;
                }
                _ => index += 1,
            }
        }
        if (line_start < end || lines.is_empty())
            && let Ok(line) = ByteSpan::new(line_start as u32, end as u32)
        {
            lines.push(line);
        }
        lines
    }

    fn layout_rule(&mut self, block: &DocBlock) -> Result<(), LayoutError> {
        let available = self
            .width
            .saturating_sub(self.compressed_prefix_width())
            .max(1);
        if available < 3 && self.decoration_reported.insert(block.id) {
            self.push_diagnostic(LayoutIssue::DecorationOmitted, Some(block.span), Vec::new())?;
        }
        let style = Self::base_style(StyleToken::Muted);
        let atom = text::generated_atom(&"─".repeat(available as usize), style, None);
        self.emit_line_atoms(block.id, LineKind::Rule, vec![atom], Some(block.span))
    }

    fn sanitized_prefix_text(
        &mut self,
        text: &str,
        source: ByteSpan,
    ) -> Result<String, LayoutError> {
        let mut sanitized = String::with_capacity(text.len());
        let mut controls = Vec::new();
        for character in text.chars() {
            let (replacement, is_control) = width::sanitize_char(character);
            if is_control {
                controls.push(Some(source));
            }
            sanitized.push(if replacement == '\n' {
                ' '
            } else {
                replacement
            });
        }
        self.record_control_spans(&controls)?;
        Ok(sanitized)
    }

    fn callout_header_span(&self, block: &DocBlock) -> ByteSpan {
        let start = block.span.start() as usize;
        let end = block.span.end() as usize;
        let first_line_len = self
            .model
            .source_map
            .as_str()
            .get(start..end)
            .and_then(|raw| raw.find(['\r', '\n']))
            .and_then(|length| u32::try_from(length).ok());
        first_line_len
            .and_then(|length| ByteSpan::new(block.span.start(), block.span.start() + length).ok())
            .unwrap_or(block.span)
    }

    fn layout_callout(
        &mut self,
        block: &DocBlock,
        kind: &str,
        title: Option<&str>,
        children: &[DocBlock],
    ) -> Result<(), LayoutError> {
        let mut header = format!("[!{kind}]");
        if let Some(title) = title.filter(|title| !title.is_empty()) {
            header.push(' ');
            header.push_str(title);
        }
        let header_span = self.callout_header_span(block);
        let style = Self::base_style(StyleToken::Quote);
        let (atoms, controls) = text::atoms_from_text(&header, None, false, style, None);
        let controls: Vec<Option<ByteSpan>> = controls
            .into_iter()
            .map(|span| span.or(Some(header_span)))
            .collect();
        self.record_control_spans(&controls)?;
        self.emit_flow(
            block.id,
            LineKind::Text,
            vec![atoms],
            WrapMode::Text,
            Some(header_span),
        )?;
        let style = Self::base_style(StyleToken::Quote);
        self.prefixes.push(PrefixLayer {
            first: vec![PrefixPart {
                text: "  ".to_owned(),
                style,
            }],
            rest: vec![PrefixPart {
                text: "  ".to_owned(),
                style,
            }],
            used: false,
            source_prefix: None,
        });
        let result = self.layout_blocks(children, StyleToken::Quote, true);
        self.prefixes.pop();
        result
    }

    fn layout_media_block(
        &mut self,
        block: &DocBlock,
        media: MediaId,
        base_token: StyleToken,
    ) -> Result<(), LayoutError> {
        let (text_value, span) = self.media_source_text(block.id, media)?;
        let style = Self::base_style(base_token);
        let mut lines = split_text_lines(&text_value);
        while lines.len() > 1 && lines.first().is_some_and(|line| line.is_empty()) {
            lines.remove(0);
        }
        while lines.len() > 1 && lines.last().is_some_and(|line| line.is_empty()) {
            lines.pop();
        }
        if lines.is_empty() {
            let (atoms, controls) = text::atoms_from_text("", Some(span), true, style, None);
            self.record_control_spans(&controls)?;
            self.emit_flow(
                block.id,
                LineKind::Text,
                vec![atoms],
                WrapMode::Text,
                Some(span),
            )?;
            return Ok(());
        }
        for line in lines {
            let line = self.strip_source_prefix_text(line);
            let (atoms, controls) = text::atoms_from_text(line, Some(span), true, style, None);
            self.record_control_spans(&controls)?;
            self.emit_flow(
                block.id,
                LineKind::Text,
                vec![atoms],
                WrapMode::Text,
                Some(span),
            )?;
        }
        Ok(())
    }

    fn layout_table(
        &mut self,
        table: &DocBlock,
        rows: &[DocBlock],
        alignments: &[TableAlignment],
        base_token: StyleToken,
    ) -> Result<(), LayoutError> {
        if rows.is_empty() {
            return Ok(());
        }
        let mut row_cells: Vec<Vec<&DocBlock>> = Vec::with_capacity(rows.len());
        let mut columns = alignments.len();
        for row in rows {
            if !matches!(row.kind, BlockKind::TableRow) {
                return Err(LayoutError::InvalidBlockTree { block: row.id });
            }
            let BlockContent::Blocks(cells) = &row.content else {
                return Err(LayoutError::InvalidBlockTree { block: row.id });
            };
            for cell in cells {
                if !matches!(cell.kind, BlockKind::TableCell) {
                    return Err(LayoutError::InvalidBlockTree { block: cell.id });
                }
            }
            columns = columns.max(cells.len());
            row_cells.push(cells.iter().collect());
        }
        if columns == 0 {
            return Ok(());
        }
        let mut cell_data: Vec<Vec<Vec<Vec<Atom>>>> = Vec::with_capacity(rows.len());
        for (row_index, cells) in row_cells.iter().enumerate() {
            let mut row_data = Vec::with_capacity(columns);
            for column in 0..columns {
                let Some(cell) = cells.get(column).copied() else {
                    row_data.push(vec![Vec::new()]);
                    continue;
                };
                let BlockContent::Inlines(items) = &cell.content else {
                    return Err(LayoutError::InvalidBlockTree { block: cell.id });
                };
                let token = if row_index == 0 {
                    StyleToken::TableHeader
                } else {
                    base_token
                };
                row_data.push(self.inline_segments(cell.id, items, token)?);
            }
            cell_data.push(row_data);
        }
        let mut min_widths = vec![1u32; columns];
        let mut natural_widths = vec![1u32; columns];
        for row in &cell_data {
            for (column, segments) in row.iter().enumerate() {
                min_widths[column] = min_widths[column].max(min_fragment_width(segments).max(1));
                natural_widths[column] = natural_widths[column].max(natural_width(segments).max(1));
            }
        }
        let separator_total = u32::try_from(columns.saturating_sub(1))
            .unwrap_or(u32::MAX)
            .saturating_mul(3);
        let available = self
            .width
            .saturating_sub(self.compressed_prefix_width())
            .max(1);
        let min_total = min_widths
            .iter()
            .fold(separator_total, |total, width| total.saturating_add(*width));
        if min_total > available {
            return self.layout_table_stacked(table, rows, &row_cells, &cell_data, columns);
        }
        let natural_total = natural_widths
            .iter()
            .fold(separator_total, |total, width| total.saturating_add(*width));
        let widths = if natural_total <= available {
            natural_widths.clone()
        } else {
            let min_sum = min_widths
                .iter()
                .fold(0u32, |total, width| total.saturating_add(*width));
            let mut remaining = available
                .saturating_sub(separator_total)
                .saturating_sub(min_sum);
            let weights: Vec<u32> = min_widths
                .iter()
                .zip(&natural_widths)
                .map(|(min, natural)| natural.saturating_sub(*min))
                .collect();
            let total_weight = weights.iter().fold(0u64, |total, weight| {
                total.saturating_add(u64::from(*weight))
            });
            let mut allocated = vec![0u32; columns];
            if total_weight > 0 {
                for (index, weight) in weights.iter().enumerate() {
                    let share = (u64::from(remaining) * u64::from(*weight))
                        .checked_div(total_weight)
                        .and_then(|value| u32::try_from(value).ok())
                        .unwrap_or(u32::MAX);
                    allocated[index] = share.min(*weight);
                }
                let used = allocated
                    .iter()
                    .fold(0u32, |total, width| total.saturating_add(*width));
                remaining = remaining.saturating_sub(used);
                for (index, weight) in weights.iter().enumerate() {
                    if remaining == 0 {
                        break;
                    }
                    if allocated[index] < *weight {
                        allocated[index] += 1;
                        remaining -= 1;
                    }
                }
            }
            min_widths
                .iter()
                .zip(allocated)
                .map(|(min, extra)| min.saturating_add(extra))
                .collect()
        };
        if widths
            .iter()
            .zip(&natural_widths)
            .any(|(width, natural)| width < natural)
        {
            let span = Some(self.source_span(table.span)?);
            self.diagnostics.push(diagnostic::diagnostic(
                LayoutIssue::TableCompressed,
                span,
                Vec::new(),
            ));
        }
        let prefix_width = self.compressed_prefix_width();
        let mut column_starts = Vec::with_capacity(columns);
        let mut column_start = prefix_width;
        for width in &widths {
            column_starts.push(column_start);
            column_start = column_start.saturating_add(*width).saturating_add(3);
        }
        for (row_index, row) in rows.iter().enumerate() {
            let mut wrapped_cells: Vec<Vec<Vec<Atom>>> = Vec::with_capacity(columns);
            for (column, width) in widths.iter().enumerate() {
                let segments = &cell_data[row_index][column];
                wrapped_cells.push(self.wrap_cell_segments(
                    segments,
                    *width,
                    column_starts[column],
                )?);
            }
            let row_height = wrapped_cells.iter().map(Vec::len).max().unwrap_or(1);
            for line_index in 0..row_height {
                let mut line_atoms = Vec::new();
                for column in 0..columns {
                    let width = widths[column];
                    let cell_atoms = wrapped_cells[column]
                        .get(line_index)
                        .cloned()
                        .unwrap_or_default();
                    let content_width = cell_atoms
                        .iter()
                        .fold(0u32, |total, atom| total.saturating_add(atom.width));
                    let padding = width.saturating_sub(content_width);
                    let (left, right) = match alignments
                        .get(column)
                        .copied()
                        .unwrap_or(TableAlignment::None)
                    {
                        TableAlignment::Center => (padding / 2, padding - padding / 2),
                        TableAlignment::Right => (padding, 0),
                        TableAlignment::None | TableAlignment::Left => (0, padding),
                    };
                    let token = if row_index == 0 {
                        StyleToken::TableHeader
                    } else {
                        base_token
                    };
                    let padding_style = Self::base_style(token);
                    if left > 0 {
                        line_atoms.push(text::generated_atom(
                            &" ".repeat(left as usize),
                            padding_style,
                            None,
                        ));
                    }
                    line_atoms.extend(cell_atoms);
                    if right > 0 {
                        line_atoms.push(text::generated_atom(
                            &" ".repeat(right as usize),
                            padding_style,
                            None,
                        ));
                    }
                    if column + 1 < columns {
                        let separator_style = Self::base_style(StyleToken::Muted);
                        line_atoms.push(text::generated_atom(" | ", separator_style, None));
                    }
                }
                self.emit_line_atoms(row.id, LineKind::TableRow, line_atoms, Some(row.span))?;
            }
        }
        Ok(())
    }

    fn wrap_cell_segments(
        &mut self,
        segments: &[Vec<Atom>],
        width: u32,
        start_column: u32,
    ) -> Result<Vec<Vec<Atom>>, LayoutError> {
        let mut lines = Vec::new();
        for segment in segments {
            if segment.is_empty() {
                lines.push(Vec::new());
                continue;
            }
            let wrapped =
                text::wrap_atoms(segment.clone(), width.max(1), start_column, WrapMode::Text);
            self.record_wrap_diagnostics(wrapped.diagnostics)?;
            if wrapped.lines.is_empty() {
                lines.push(Vec::new());
            } else {
                lines.extend(wrapped.lines);
            }
        }
        if lines.is_empty() {
            lines.push(Vec::new());
        }
        Ok(lines)
    }

    fn layout_table_stacked(
        &mut self,
        table: &DocBlock,
        rows: &[DocBlock],
        row_cells: &[Vec<&DocBlock>],
        cell_data: &[Vec<Vec<Vec<Atom>>>],
        columns: usize,
    ) -> Result<(), LayoutError> {
        let span = Some(self.source_span(table.span)?);
        self.diagnostics.push(diagnostic::diagnostic(
            LayoutIssue::TableStacked,
            span,
            Vec::new(),
        ));
        if rows.len() <= 1 {
            if let Some(header_row) = row_cells.first() {
                for (column, cell) in header_row.iter().enumerate().take(columns) {
                    self.emit_flow(
                        cell.id,
                        LineKind::Text,
                        cell_data[0][column].clone(),
                        WrapMode::Text,
                        Some(cell.span),
                    )?;
                }
            }
            return Ok(());
        }
        for row_index in 1..rows.len() {
            for (column, segments) in cell_data[row_index].iter().enumerate().take(columns) {
                let header_cell = row_cells
                    .first()
                    .and_then(|cells| cells.get(column).copied());
                if let Some(header_cell) = header_cell {
                    let segments = cell_data[0][column].clone();
                    self.emit_flow(
                        header_cell.id,
                        LineKind::Text,
                        segments,
                        WrapMode::Text,
                        Some(header_cell.span),
                    )?;
                } else {
                    let style = Self::base_style(StyleToken::TableHeader);
                    let atom = text::generated_atom(&format!("Column {}", column + 1), style, None);
                    self.emit_flow(
                        rows[0].id,
                        LineKind::Text,
                        vec![vec![atom]],
                        WrapMode::Text,
                        None,
                    )?;
                }
                let segments = segments.clone();
                if let Some(value_cell) = row_cells[row_index].get(column).copied() {
                    self.emit_flow(
                        value_cell.id,
                        LineKind::Text,
                        segments,
                        WrapMode::Text,
                        Some(value_cell.span),
                    )?;
                } else {
                    self.emit_flow(
                        rows[row_index].id,
                        LineKind::Text,
                        segments,
                        WrapMode::Text,
                        None,
                    )?;
                }
            }
        }
        Ok(())
    }

    fn layout_footnotes(&mut self) -> Result<(), LayoutError> {
        let mut notes: Vec<&FootnoteBlock> = self
            .model
            .footnotes
            .iter()
            .filter(|note| note.number.is_some() && !note.blocks.is_empty())
            .collect();
        notes.sort_by_key(|note| note.number);
        if notes.is_empty() {
            return Ok(());
        }
        if let Some(previous) = self.lines.last().map(|line| line.block_id) {
            self.emit_blank(previous);
        }
        for note in notes {
            let number = note.number.unwrap_or(0);
            let marker = format!("[{number}] ");
            let marker_width = width::text_width(&marker);
            let style = Self::marker_style();
            self.prefixes.push(PrefixLayer {
                first: vec![PrefixPart {
                    text: marker,
                    style,
                }],
                rest: vec![PrefixPart {
                    text: " ".repeat(marker_width as usize),
                    style,
                }],
                used: false,
                source_prefix: None,
            });
            let result = self.layout_blocks(&note.blocks, StyleToken::Text, true);
            self.prefixes.pop();
            result?;
        }
        Ok(())
    }

    fn finish(self) -> Result<DocLayout, LayoutError> {
        let total_lines =
            u32::try_from(self.lines.len()).map_err(|_| LayoutError::LineCountOverflow)?;
        let line_starts: Vec<_> = self
            .lines
            .iter()
            .map(|line| line.source_span.map(|span| span.start()))
            .collect();
        let line_spans: Vec<_> = self.lines.iter().map(|line| line.source_span).collect();
        let mut span_lines: Vec<Option<super::LineRange>> =
            vec![None; self.model.source_map.line_count() as usize];
        for (index, line) in self.lines.iter().enumerate() {
            let Some(span) = line.source_span else {
                continue;
            };
            let index = u32::try_from(index).map_err(|_| LayoutError::LineCountOverflow)?;
            let start_line = span.start().line().saturating_sub(1) as usize;
            let mut last_line = span.end().line().saturating_sub(1) as usize;
            if span.end().column() == 1 && span.end().line() > span.start().line() {
                last_line = last_line.saturating_sub(1);
            }
            if start_line >= span_lines.len() {
                continue;
            }
            let end_line = last_line.min(span_lines.len().saturating_sub(1));
            for entry in span_lines.iter_mut().take(end_line + 1).skip(start_line) {
                let range = entry.get_or_insert(super::LineRange {
                    start: index,
                    end: index.saturating_add(1),
                });
                range.start = range.start.min(index);
                range.end = range.end.max(index.saturating_add(1));
            }
        }
        Ok(DocLayout {
            width: self.width,
            lines: self.lines,
            total_lines,
            diagnostics: self.diagnostics,
            source_index: SourceIndex {
                line_starts,
                line_spans,
                span_lines,
            },
        })
    }
}

fn split_text_lines(text: &str) -> Vec<&str> {
    let mut lines = Vec::new();
    let mut start = 0usize;
    let bytes = text.as_bytes();
    let mut index = 0usize;
    while index < bytes.len() {
        if matches!(bytes[index], b'\r' | b'\n') {
            lines.push(&text[start..index]);
            if bytes[index] == b'\r' && index + 1 < bytes.len() && bytes[index + 1] == b'\n' {
                index += 2;
            } else {
                index += 1;
            }
            start = index;
        } else {
            index += 1;
        }
    }
    if start < text.len() || lines.is_empty() {
        lines.push(&text[start..]);
    }
    lines
}

fn min_fragment_width(segments: &[Vec<Atom>]) -> u32 {
    let mut best = 1u32;
    for atoms in segments {
        let mut current = 0u32;
        for (index, atom) in atoms.iter().enumerate() {
            if atom.whitespace {
                current = 0;
                continue;
            }
            if index > 0 && !atoms[index - 1].whitespace && text::can_break(&atoms[index - 1], atom)
            {
                current = 0;
            }
            current = current.saturating_add(atom.width);
            best = best.max(current);
        }
    }
    best
}

fn natural_width(segments: &[Vec<Atom>]) -> u32 {
    segments
        .iter()
        .map(|atoms| {
            atoms.iter().fold(0u32, |column, atom| {
                if atom.tab {
                    let spaces = width::TAB_STOP - (column % width::TAB_STOP);
                    column.saturating_add(spaces.max(1))
                } else {
                    column.saturating_add(atom.width)
                }
            })
        })
        .max()
        .unwrap_or(0)
        .max(1)
}

/// Runs block layout.
pub(super) fn build(
    model: &DocModel,
    width: u32,
    media: &MediaMetrics,
) -> Result<DocLayout, LayoutError> {
    if width == 0 {
        return Err(LayoutError::ZeroWidth);
    }
    let mut builder = LayoutBuilder::new(model, width, media);
    builder.layout_blocks(&model.blocks, StyleToken::Text, true)?;
    builder.layout_footnotes()?;
    builder.finish()
}
