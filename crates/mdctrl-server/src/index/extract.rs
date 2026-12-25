//! Texts of a document as they are searched, its anchors and its links.

use mdctrl_protocol::{AnchorId, Value};
use mdctrl_render::source::text::{code_span_text, plain_text};
use mdctrl_render::{
    BlockContent, BlockId, BlockKind, ByteSpan, DocBlock, DocModel, InlineItem, InlineKind,
    MediaId, SourceError, SourceMap,
};

use super::frontmatter;
use super::text::{Container, FieldBuilder, FieldText};
use crate::dispatch::describe_for_log;
use crate::util::Positions;
use crate::workspace::{LinkSource, materialize_link};

/// Has to grow with every change of what [`extract`] returns, because it decides whether an index
/// is up to date.
pub(super) const EXTRACT_VERSION: u32 = 3;

/// The lines after the first one are indented by four spaces.
const FOOTNOTE: Container = Container::Indented(4);

/// Everything that the index stores of a readable document.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(super) struct ExtractedDocument {
    pub title: FieldText,
    pub headings: FieldText,
    pub body: FieldText,
    /// Values of the front matter other than the title.
    pub meta: FieldText,
    /// Source without a byte order mark and with LF as line ending. Lines and columns are those of
    /// the original.
    pub source: String,
    /// Headings, each with another anchor.
    pub anchors: Vec<Anchor>,
    /// In the order of the source.
    pub links: Vec<LinkSource>,
    /// Why links are missing in `links`. Only a defect of the model leads to that.
    pub defects: Vec<String>,
}

/// Heading that a link can lead to.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Anchor {
    pub anchor: AnchorId,
    pub block: BlockId,
    pub line: u32,
}

/// Fails only when the model is defective.
pub(super) fn extract(model: &DocModel) -> Result<ExtractedDocument, SourceError> {
    let source = model.source_map.as_ref();
    let has_title = match model.metadata.frontmatter.get(frontmatter::TITLE) {
        Some(Value::String(title)) => !title.trim().is_empty(),
        _ => false,
    };
    let first = model.outline.first().map(|heading| heading.block_id);
    let mut extractor = Extractor {
        model,
        title: FieldBuilder::new(source),
        title_block: first.filter(|_| !has_title),
        headings: FieldBuilder::new(source),
        body: FieldBuilder::new(source),
    };
    extractor.blocks(&model.blocks)?;
    for footnote in &model.footnotes {
        extractor.inside(FOOTNOTE, &footnote.blocks)?;
    }
    let Extractor {
        mut title,
        headings,
        body,
        ..
    } = extractor;
    let mut meta = FieldBuilder::new(source);
    let title_field = has_title.then_some(&mut title);
    frontmatter::extract(source, &model.metadata, title_field, &mut meta)?;
    let anchors = model.outline.iter().map(|heading| {
        Ok(Anchor {
            anchor: heading.anchor.clone(),
            block: heading.block_id,
            line: source.position(heading.span.start())?.line(),
        })
    });
    let (links, defects) = links(model);
    Ok(ExtractedDocument {
        title: title.finish()?,
        headings: headings.finish()?,
        body: body.finish()?,
        meta: meta.finish()?,
        source: normalized(source),
        anchors: anchors.collect::<Result<_, _>>()?,
        links,
        defects,
    })
}

/// Reads every link. One that cannot be read does not keep the others out of the index.
fn links(model: &DocModel) -> (Vec<LinkSource>, Vec<String>) {
    // The model has those of footnotes at the end.
    let mut sorted: Vec<_> = model.links.iter().collect();
    sorted.sort_by_key(|link| link.source_span.start());
    let mut positions = Positions::new(&model.source_map);
    let (mut links, mut defects) = (Vec::with_capacity(sorted.len()), Vec::new());
    for link in sorted {
        match materialize_link(&mut positions, link) {
            Ok(link) => links.push(link),
            Err(report) => defects.push(describe_for_log(&report)),
        }
    }
    (links, defects)
}

fn normalized(source: &SourceMap) -> String {
    let text = source.as_str();
    let text = text.strip_prefix('\u{feff}').unwrap_or(text);
    text.replace("\r\n", "\n")
}

struct Extractor<'a> {
    model: &'a DocModel,
    title: FieldBuilder<'a>,
    /// Heading that is the title of the document.
    title_block: Option<BlockId>,
    headings: FieldBuilder<'a>,
    body: FieldBuilder<'a>,
}

impl Extractor<'_> {
    fn blocks(&mut self, blocks: &[DocBlock]) -> Result<(), SourceError> {
        // The parser limits the depth.
        blocks.iter().try_for_each(|block| self.block(block))
    }

    fn inside(&mut self, container: Container, blocks: &[DocBlock]) -> Result<(), SourceError> {
        for field in [&mut self.title, &mut self.headings, &mut self.body] {
            field.enter(container);
        }
        self.blocks(blocks)?;
        for field in [&mut self.title, &mut self.headings, &mut self.body] {
            field.leave();
        }
        Ok(())
    }

    fn block(&mut self, block: &DocBlock) -> Result<(), SourceError> {
        if let BlockKind::Heading { .. } = block.kind {
            if let BlockContent::Inlines(items) = &block.content {
                if self.title_block == Some(block.id) {
                    inlines(self.model, &mut self.title, items)?;
                }
                self.headings.separate();
                inlines(self.model, &mut self.headings, items)?;
            }
            return Ok(());
        }
        self.body.separate();
        match (&block.kind, &block.content) {
            (BlockKind::Html, _) => {}
            (BlockKind::Media { media: id }, _) => media(self.model, &mut self.body, *id)?,
            (_, BlockContent::Text(span)) => self.body.copy(*span)?,
            (_, BlockContent::Inlines(items)) => inlines(self.model, &mut self.body, items)?,
            (kind, BlockContent::Blocks(blocks)) => {
                if let BlockKind::Callout { title: Some(_), .. } = kind
                    && let Some(span) = callout_title(&self.model.source_map, block.span)?
                {
                    let text = plain_text(&self.model.source_map, span)?;
                    self.body.decoded(&text, span)?;
                }
                let container = match kind {
                    BlockKind::BlockQuote | BlockKind::Callout { .. } => Some(Container::Quote),
                    BlockKind::ListItem { .. } => {
                        // The range can begin with the spaces in front of the mark.
                        let raw = self.model.source_map.slice(block.span)?;
                        let item = raw.trim_start_matches(' ');
                        let spaces = u32::try_from(raw.len() - item.len()).unwrap_or_default();
                        let indentation = self.body.indentation(block.span.start() + spaces)?;
                        Some(Container::Indented(indentation + item_width(item)))
                    }
                    BlockKind::FootnoteDefinition { .. } => Some(FOOTNOTE),
                    _ => None,
                };
                match container {
                    Some(container) => self.inside(container, blocks)?,
                    None => self.blocks(blocks)?,
                }
            }
            (_, BlockContent::None) => {}
        }
        Ok(())
    }
}

/// Width of the mark of a list item, which is also the indentation of its content.
fn item_width(item: &str) -> usize {
    let digits = item.len()
        - item
            .trim_start_matches(|found: char| found.is_ascii_digit())
            .len();
    let rest = item.get(digits + 1..).unwrap_or_default();
    let spaces = rest.len() - rest.trim_start_matches(' ').len();
    // More than four belong to indented code, and an item can begin with an empty line.
    let is_mark_only = rest[spaces..].starts_with(['\r', '\n']);
    let spaces = if spaces > 4 || is_mark_only {
        1
    } else {
        spaces.max(1)
    };
    digits + 1 + spaces
}

fn inlines(
    model: &DocModel,
    field: &mut FieldBuilder<'_>,
    items: &[InlineItem],
) -> Result<(), SourceError> {
    for item in items {
        match &item.kind {
            InlineKind::Span(span) => {
                let text = if span.style.code {
                    code_span_text(&model.source_map, span.span)?
                } else {
                    plain_text(&model.source_map, span.span)?
                };
                field.decoded(&text, span.span)?;
            }
            InlineKind::Media { media: id, .. } => {
                field.space()?;
                media(model, field, *id)?;
                field.space()?;
            }
            InlineKind::Break { .. } | InlineKind::FootnoteRef { .. } | InlineKind::Html { .. } => {
                field.space()?;
            }
        }
    }
    Ok(())
}

/// Source of a formula or diagram, or the alternative text of an image.
fn media(model: &DocModel, field: &mut FieldBuilder<'_>, id: MediaId) -> Result<(), SourceError> {
    let index = usize::try_from(id.0).unwrap_or(usize::MAX);
    let Some(node) = model.media.get(index) else {
        return Ok(());
    };
    if let Some(source) = node.source {
        field.copy(source)?;
    }
    if let Some(alt) = node.alt {
        field.decoded(&plain_text(&model.source_map, alt)?, alt)?;
    }
    Ok(())
}

/// Finds the title of a callout, whose range is not a part of the model: the rest of the line after
/// `[!kind]` and the mark of a foldable callout.
fn callout_title(source: &SourceMap, block: ByteSpan) -> Result<Option<ByteSpan>, SourceError> {
    let raw = source.slice(block)?;
    let line = raw.split(['\r', '\n']).next().unwrap_or_default();
    let Some((_, rest)) = line.split_once(']') else {
        return Ok(None);
    };
    let title = rest.strip_prefix(['+', '-']).unwrap_or(rest).trim_start();
    let start = line.len() - title.len();
    let length = title.trim_end().len();
    let offset = |index: usize| u32::try_from(index).unwrap_or(u32::MAX);
    let start = block.start().saturating_add(offset(start));
    let span = ByteSpan::new(start, start.saturating_add(offset(length)))?;
    Ok((!span.is_empty()).then_some(span))
}

#[cfg(test)]
#[path = "extract_tests.rs"]
mod tests;
