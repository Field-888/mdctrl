//! Document model builder.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use mdctrl_protocol::AnchorId;

use super::diagnostic;
use super::metadata::{self, FrontmatterInput};
use super::{
    BlockContent, BlockId, BlockKind, DocBlock, DocDiagnostic, DocLink, DocMetadata, DocModel,
    DocModelError, DocSpan, FootnoteBlock, InlineItem, InlineKind, LinkId, LinkSyntax, MediaId,
    MediaKind, MediaNode, OutlineNode, TextStyle, anchor,
};
use crate::parse::{Ast, AstNode, AstNodeId, LinkTarget, NodeKind, ParseOutput};
use crate::source::text::{
    code_span_text, info_string_text, link_target_text, normalize_label, plain_text,
};
use crate::source::{ByteSpan, SourceMap};

#[derive(Clone, Copy)]
struct LinkDefinition {
    target: ByteSpan,
}

struct Builder {
    source_map: Arc<SourceMap>,
    diagnostics: Vec<DocDiagnostic>,
    metadata: DocMetadata,
    frontmatter: Option<FrontmatterInput>,
    link_definitions: HashMap<String, LinkDefinition>,
    footnote_first_nodes: HashMap<String, AstNodeId>,
    footnote_numbers: HashMap<String, u32>,
    next_footnote_number: u32,
    missing_footnote_spans: Vec<ByteSpan>,
    links: Vec<DocLink>,
    media: Vec<MediaNode>,
    outline: Vec<OutlineNode>,
    footnotes: Vec<FootnoteBlock>,
    footnote_meta: Vec<(String, bool)>,
    used_anchors: HashSet<String>,
    first_heading_title: Option<String>,
    next_block_id: u32,
}

struct BlockFrame {
    span: ByteSpan,
    kind: FrameKind,
    children: Vec<DocBlock>,
    remaining: Vec<AstNodeId>,
}

enum FrameKind {
    Root,
    Container {
        block_id: BlockId,
        block_kind: BlockKind,
    },
    FootnoteTop {
        label: String,
        key: String,
        is_first: bool,
    },
}

enum InlineWork {
    Enter(AstNodeId),
    RestoreStyle(TextStyle),
    RestoreLink(Option<LinkId>),
}

/// Builds the semantic model from a parsed document.
pub(super) fn build(output: ParseOutput) -> Result<DocModel, DocModelError> {
    let ParseOutput {
        source_map,
        ast,
        diagnostics,
    } = output;
    let mut builder = Builder::new(source_map, diagnostics);
    builder.prescan(&ast)?;
    builder.parse_metadata()?;
    let blocks = builder.build_blocks(&ast)?;
    builder.finalize(blocks)
}

impl Builder {
    fn new(
        source_map: Arc<SourceMap>,
        parse_diagnostics: Vec<crate::parse::ParseDiagnostic>,
    ) -> Self {
        let mut diagnostics = Vec::with_capacity(parse_diagnostics.len());
        let mut missing_footnote_spans = Vec::new();
        for diagnostic in parse_diagnostics {
            if diagnostic.code == "parse.missing_footnote_definition"
                && let Some(span) = diagnostic.span
            {
                missing_footnote_spans.push(span);
            }
            diagnostics.push(DocDiagnostic {
                code: diagnostic.code,
                severity: diagnostic.severity,
                message: diagnostic.message,
                span: diagnostic.span,
                related: Vec::new(),
            });
        }
        missing_footnote_spans.sort_by_key(|span| span.start());
        missing_footnote_spans.dedup();
        Self {
            source_map,
            diagnostics,
            metadata: DocMetadata::default(),
            frontmatter: None,
            link_definitions: HashMap::new(),
            footnote_first_nodes: HashMap::new(),
            footnote_numbers: HashMap::new(),
            next_footnote_number: 1,
            missing_footnote_spans,
            links: Vec::new(),
            media: Vec::new(),
            outline: Vec::new(),
            footnotes: Vec::new(),
            footnote_meta: Vec::new(),
            used_anchors: HashSet::new(),
            first_heading_title: None,
            next_block_id: 0,
        }
    }

    fn prescan(&mut self, ast: &Ast) -> Result<(), DocModelError> {
        let root = ast
            .nodes
            .get(ast.root as usize)
            .ok_or(DocModelError::InvalidAstNode { node: ast.root })?;
        if root.kind != NodeKind::Document {
            return Err(DocModelError::InvalidAstNode { node: ast.root });
        }
        let mut visited = vec![false; ast.nodes.len()];
        visited[ast.root as usize] = true;
        let mut stack = vec![ast.root];
        while let Some(node_id) = stack.pop() {
            let node = ast
                .nodes
                .get(node_id as usize)
                .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
            match node.kind {
                NodeKind::Frontmatter => {
                    let attrs = node
                        .attributes
                        .frontmatter
                        .as_ref()
                        .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                    if self.frontmatter.is_none() {
                        self.frontmatter = Some(FrontmatterInput {
                            format: attrs.format,
                            content: attrs.content,
                            span: node.span,
                        });
                    }
                }
                NodeKind::LinkReferenceDefinition => {
                    let attrs = node
                        .attributes
                        .reference
                        .as_ref()
                        .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                    let key = self.normalized_label(attrs.label)?;
                    self.link_definitions.entry(key).or_insert(LinkDefinition {
                        target: attrs.target,
                    });
                }
                NodeKind::FootnoteDefinition => {
                    let label = self.footnote_label(node, node_id)?;
                    let key = normalize_label(&label);
                    self.footnote_first_nodes.entry(key).or_insert(node_id);
                }
                _ => {}
            }
            for child in node.children.iter().rev() {
                let child_id = *child;
                if ast.nodes.get(child_id as usize).is_none() {
                    return Err(DocModelError::InvalidAstNode { node: child_id });
                }
                if visited[child_id as usize] {
                    return Err(DocModelError::InvalidAstNode { node: child_id });
                }
                visited[child_id as usize] = true;
                stack.push(child_id);
            }
        }
        Ok(())
    }

    fn normalized_label(&self, span: ByteSpan) -> Result<String, DocModelError> {
        let text = plain_text(&self.source_map, span)?;
        Ok(normalize_label(&text.text))
    }

    fn footnote_label(&self, node: &AstNode, node_id: AstNodeId) -> Result<String, DocModelError> {
        let span = node
            .attributes
            .footnote_label
            .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
        Ok(plain_text(&self.source_map, span)?.text)
    }

    fn parse_metadata(&mut self) -> Result<(), DocModelError> {
        self.metadata =
            metadata::parse_metadata(&self.source_map, self.frontmatter, &mut self.diagnostics)?;
        Ok(())
    }

    fn alloc_block_id(&mut self, node: AstNodeId) -> Result<BlockId, DocModelError> {
        let id = BlockId(self.next_block_id);
        self.next_block_id = self
            .next_block_id
            .checked_add(1)
            .ok_or(DocModelError::InvalidAstNode { node })?;
        Ok(id)
    }

    fn build_blocks(&mut self, ast: &Ast) -> Result<Vec<DocBlock>, DocModelError> {
        let root = ast
            .nodes
            .get(ast.root as usize)
            .ok_or(DocModelError::InvalidAstNode { node: ast.root })?;
        let mut remaining = root.children.clone();
        remaining.reverse();
        let mut frames = vec![BlockFrame {
            span: root.span,
            kind: FrameKind::Root,
            children: Vec::new(),
            remaining,
        }];
        loop {
            let next = frames.last_mut().and_then(|frame| frame.remaining.pop());
            let Some(node_id) = next else {
                let frame = frames.pop().ok_or(DocModelError::UnbalancedBlockStack)?;
                match frame.kind {
                    FrameKind::Root => {
                        return Ok(frame.children);
                    }
                    FrameKind::Container {
                        block_id,
                        block_kind,
                    } => {
                        let block = DocBlock {
                            id: block_id,
                            span: frame.span,
                            kind: block_kind,
                            content: BlockContent::Blocks(frame.children),
                        };
                        let parent = frames
                            .last_mut()
                            .ok_or(DocModelError::UnbalancedBlockStack)?;
                        parent.children.push(block);
                    }
                    FrameKind::FootnoteTop {
                        label,
                        key,
                        is_first,
                    } => {
                        self.footnotes.push(FootnoteBlock {
                            label,
                            number: None,
                            blocks: frame.children,
                            span: frame.span,
                        });
                        self.footnote_meta.push((key, is_first));
                    }
                }
                continue;
            };
            let node = ast
                .nodes
                .get(node_id as usize)
                .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
            match node.kind {
                NodeKind::Frontmatter | NodeKind::LinkReferenceDefinition => {}
                NodeKind::BlockQuote => {
                    self.begin_container(&mut frames, node_id, node, BlockKind::BlockQuote)?;
                }
                NodeKind::List => {
                    let list = node
                        .attributes
                        .list
                        .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                    let kind = BlockKind::List {
                        ordered: list.ordered,
                        start: if list.ordered { list.start } else { 1 },
                        tight: list.tight,
                    };
                    self.begin_container(&mut frames, node_id, node, kind)?;
                }
                NodeKind::ListItem => {
                    let task = node.attributes.task;
                    if is_inline_only(ast, node) {
                        let block_id = self.alloc_block_id(node_id)?;
                        let (items, _) = self.flatten_inlines(ast, &node.children, false)?;
                        push_block(
                            &mut frames,
                            DocBlock {
                                id: block_id,
                                span: node.span,
                                kind: BlockKind::ListItem { task },
                                content: BlockContent::Inlines(items),
                            },
                        )?;
                    } else {
                        self.begin_container(
                            &mut frames,
                            node_id,
                            node,
                            BlockKind::ListItem { task },
                        )?;
                    }
                }
                NodeKind::Table => {
                    let table = node
                        .attributes
                        .table
                        .as_ref()
                        .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                    self.begin_container(
                        &mut frames,
                        node_id,
                        node,
                        BlockKind::Table {
                            alignments: table.alignments.clone(),
                        },
                    )?;
                }
                NodeKind::TableRow => {
                    self.begin_container(&mut frames, node_id, node, BlockKind::TableRow)?;
                }
                NodeKind::Callout => {
                    let callout = node
                        .attributes
                        .callout
                        .as_ref()
                        .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                    let kind = plain_text(&self.source_map, callout.kind)?.text;
                    let title = match callout.title {
                        Some(span) => Some(plain_text(&self.source_map, span)?.text),
                        None => None,
                    };
                    self.begin_container(
                        &mut frames,
                        node_id,
                        node,
                        BlockKind::Callout { kind, title },
                    )?;
                }
                NodeKind::FootnoteDefinition => {
                    let label = self.footnote_label(node, node_id)?;
                    let key = normalize_label(&label);
                    let top_level = frames
                        .last()
                        .is_some_and(|frame| matches!(frame.kind, FrameKind::Root));
                    if top_level {
                        let is_first = self.footnote_first_nodes.get(&key) == Some(&node_id);
                        let mut remaining = node.children.clone();
                        remaining.reverse();
                        frames.push(BlockFrame {
                            span: node.span,
                            kind: FrameKind::FootnoteTop {
                                label,
                                key,
                                is_first,
                            },
                            children: Vec::new(),
                            remaining,
                        });
                    } else {
                        self.begin_container(
                            &mut frames,
                            node_id,
                            node,
                            BlockKind::FootnoteDefinition { label },
                        )?;
                    }
                }
                NodeKind::Paragraph => {
                    let block_id = self.alloc_block_id(node_id)?;
                    let folded = if node.children.len() == 1 {
                        let image_id = node.children[0];
                        ast.nodes
                            .get(image_id as usize)
                            .filter(|image| image.kind == NodeKind::Image)
                            .map(|image| (image_id, image))
                    } else {
                        None
                    };
                    let block = if let Some((image_id, image)) = folded {
                        let (media_id, _) = self.create_image_media(image_id, image)?;
                        DocBlock {
                            id: block_id,
                            span: node.span,
                            kind: BlockKind::Media { media: media_id },
                            content: BlockContent::None,
                        }
                    } else {
                        let (items, _) = self.flatten_inlines(ast, &node.children, false)?;
                        DocBlock {
                            id: block_id,
                            span: node.span,
                            kind: BlockKind::Paragraph,
                            content: BlockContent::Inlines(items),
                        }
                    };
                    push_block(&mut frames, block)?;
                }
                NodeKind::Heading => {
                    let level = node
                        .attributes
                        .level
                        .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                    if !(1..=6).contains(&level) {
                        return Err(DocModelError::InvalidAstNode { node: node_id });
                    }
                    let block_id = self.alloc_block_id(node_id)?;
                    let (items, title) = self.flatten_inlines(ast, &node.children, true)?;
                    if self.first_heading_title.is_none() {
                        self.first_heading_title = Some(title.clone());
                    }
                    let base = anchor::base_anchor(&title);
                    let (candidate, duplicate) =
                        anchor::unique_anchor(&base, &mut self.used_anchors);
                    if duplicate {
                        self.diagnostics.push(diagnostic::duplicate_anchor(
                            format!(
                                "heading anchor `{candidate}` was adjusted because `{base}` is already used"
                            ),
                            Some(node.span),
                        ));
                    }
                    let anchor = AnchorId::new(candidate)
                        .map_err(|_| DocModelError::InvalidAstNode { node: node_id })?;
                    self.outline.push(OutlineNode {
                        level,
                        title,
                        anchor,
                        block_id,
                        span: node.span,
                    });
                    push_block(
                        &mut frames,
                        DocBlock {
                            id: block_id,
                            span: node.span,
                            kind: BlockKind::Heading { level },
                            content: BlockContent::Inlines(items),
                        },
                    )?;
                }
                NodeKind::TableCell => {
                    let block_id = self.alloc_block_id(node_id)?;
                    let (items, _) = self.flatten_inlines(ast, &node.children, false)?;
                    push_block(
                        &mut frames,
                        DocBlock {
                            id: block_id,
                            span: node.span,
                            kind: BlockKind::TableCell,
                            content: BlockContent::Inlines(items),
                        },
                    )?;
                }
                NodeKind::CodeBlock => {
                    let code = node
                        .attributes
                        .code
                        .as_ref()
                        .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                    let language = match code.info {
                        Some(info) => {
                            let text = info_string_text(&self.source_map, info)?.text;
                            text.split_whitespace().next().map(str::to_owned)
                        }
                        None => None,
                    };
                    let block_id = self.alloc_block_id(node_id)?;
                    let block = if language
                        .as_deref()
                        .is_some_and(|language| language.eq_ignore_ascii_case("mermaid"))
                    {
                        let media_id = self.add_media(
                            MediaKind::Mermaid,
                            Some(code.content),
                            None,
                            None,
                            node.span,
                        )?;
                        DocBlock {
                            id: block_id,
                            span: node.span,
                            kind: BlockKind::Media { media: media_id },
                            content: BlockContent::None,
                        }
                    } else {
                        DocBlock {
                            id: block_id,
                            span: node.span,
                            kind: BlockKind::Code { language },
                            content: BlockContent::Text(code.content),
                        }
                    };
                    push_block(&mut frames, block)?;
                }
                NodeKind::MathBlock => {
                    let math = node
                        .attributes
                        .math
                        .as_ref()
                        .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                    let block_id = self.alloc_block_id(node_id)?;
                    let media_id = self.add_media(
                        MediaKind::Formula,
                        Some(math.content),
                        None,
                        None,
                        node.span,
                    )?;
                    push_block(
                        &mut frames,
                        DocBlock {
                            id: block_id,
                            span: node.span,
                            kind: BlockKind::Media { media: media_id },
                            content: BlockContent::None,
                        },
                    )?;
                }
                NodeKind::HtmlBlock => {
                    let block_id = self.alloc_block_id(node_id)?;
                    push_block(
                        &mut frames,
                        DocBlock {
                            id: block_id,
                            span: node.span,
                            kind: BlockKind::Html,
                            content: BlockContent::Text(node.span),
                        },
                    )?;
                }
                NodeKind::ThematicBreak => {
                    let block_id = self.alloc_block_id(node_id)?;
                    push_block(
                        &mut frames,
                        DocBlock {
                            id: block_id,
                            span: node.span,
                            kind: BlockKind::Rule,
                            content: BlockContent::None,
                        },
                    )?;
                }
                NodeKind::Text => {
                    if node.span.is_empty() {
                        return Err(DocModelError::InvalidAstNode { node: node_id });
                    }
                    let block_id = self.alloc_block_id(node_id)?;
                    push_block(
                        &mut frames,
                        DocBlock {
                            id: block_id,
                            span: node.span,
                            kind: BlockKind::Paragraph,
                            content: BlockContent::Inlines(vec![InlineItem {
                                span: node.span,
                                kind: InlineKind::Span(DocSpan {
                                    span: node.span,
                                    style: TextStyle::default(),
                                    link: None,
                                }),
                            }]),
                        },
                    )?;
                }
                _ => return Err(DocModelError::InvalidAstNode { node: node_id }),
            }
        }
    }

    fn begin_container(
        &mut self,
        frames: &mut Vec<BlockFrame>,
        node_id: AstNodeId,
        node: &AstNode,
        block_kind: BlockKind,
    ) -> Result<(), DocModelError> {
        let block_id = self.alloc_block_id(node_id)?;
        let mut remaining = node.children.clone();
        remaining.reverse();
        frames.push(BlockFrame {
            span: node.span,
            kind: FrameKind::Container {
                block_id,
                block_kind,
            },
            children: Vec::new(),
            remaining,
        });
        Ok(())
    }

    fn add_media(
        &mut self,
        kind: MediaKind,
        source: Option<ByteSpan>,
        target: Option<ByteSpan>,
        alt: Option<ByteSpan>,
        span: ByteSpan,
    ) -> Result<MediaId, DocModelError> {
        let id = MediaId(
            u32::try_from(self.media.len())
                .map_err(|_| DocModelError::InvalidAstNode { node: u32::MAX })?,
        );
        self.media.push(MediaNode {
            id,
            kind,
            source,
            target,
            alt,
            span,
        });
        Ok(id)
    }

    fn add_link(
        &mut self,
        target: ByteSpan,
        syntax: LinkSyntax,
        source_span: ByteSpan,
    ) -> Result<LinkId, DocModelError> {
        let anchor = self.anchor_span(target)?;
        let id = LinkId(
            u32::try_from(self.links.len())
                .map_err(|_| DocModelError::InvalidAstNode { node: u32::MAX })?,
        );
        self.links.push(DocLink {
            target,
            anchor,
            syntax,
            source_span,
        });
        Ok(id)
    }

    fn anchor_span(&self, target: ByteSpan) -> Result<Option<ByteSpan>, DocModelError> {
        let materialized = link_target_text(&self.source_map, target)?;
        let Some(index) = materialized.text.find('#') else {
            return Ok(None);
        };
        let after = index + 1;
        let start = match &materialized.source_map {
            Some(source_map) => source_map.source_offset(after),
            None => target.start().checked_add(
                u32::try_from(after)
                    .map_err(|_| DocModelError::InvalidAstNode { node: u32::MAX })?,
            ),
        }
        .ok_or(DocModelError::InvalidAstNode { node: u32::MAX })?;
        if start >= target.end() {
            return Ok(None);
        }
        Ok(Some(ByteSpan::new(start, target.end()).map_err(|_| {
            DocModelError::InvalidAstNode { node: u32::MAX }
        })?))
    }

    fn resolve_target(&self, target: &LinkTarget) -> Result<Option<ByteSpan>, DocModelError> {
        match target {
            LinkTarget::Inline { target, .. } => Ok(Some(*target)),
            LinkTarget::Reference { label, .. } => {
                let key = self.normalized_label(*label)?;
                Ok(self
                    .link_definitions
                    .get(&key)
                    .map(|definition| definition.target))
            }
        }
    }

    fn create_image_media(
        &mut self,
        node_id: AstNodeId,
        node: &AstNode,
    ) -> Result<(MediaId, Option<LinkId>), DocModelError> {
        let attrs = node
            .attributes
            .link
            .as_ref()
            .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
        let target = self.resolve_target(&attrs.target)?;
        let media = self.add_media(MediaKind::Image, None, target, attrs.alt, node.span)?;
        let link = match target {
            Some(target) => Some(self.add_link(target, LinkSyntax::Image, node.span)?),
            None => None,
        };
        Ok((media, link))
    }

    fn flatten_inlines(
        &mut self,
        ast: &Ast,
        roots: &[AstNodeId],
        materialize_plain: bool,
    ) -> Result<(Vec<InlineItem>, String), DocModelError> {
        let mut items = Vec::new();
        let mut style = TextStyle::default();
        let mut link: Option<LinkId> = None;
        let mut stack: Vec<InlineWork> = roots
            .iter()
            .rev()
            .map(|id| InlineWork::Enter(*id))
            .collect();
        while let Some(work) = stack.pop() {
            match work {
                InlineWork::RestoreStyle(previous) => style = previous,
                InlineWork::RestoreLink(previous) => link = previous,
                InlineWork::Enter(node_id) => {
                    let node = ast
                        .nodes
                        .get(node_id as usize)
                        .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                    match node.kind {
                        NodeKind::Text => {
                            self.emit_text(node_id, node, &mut items, style, link)?;
                        }
                        NodeKind::Code => {
                            let code = node
                                .attributes
                                .code
                                .as_ref()
                                .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                            let mut code_style = style;
                            code_style.code = true;
                            push_doc_span(
                                &mut items,
                                node.span,
                                DocSpan {
                                    span: code.content,
                                    style: code_style,
                                    link,
                                },
                                node_id,
                            )?;
                        }
                        NodeKind::SoftBreak => items.push(InlineItem {
                            span: node.span,
                            kind: InlineKind::Break { hard: false },
                        }),
                        NodeKind::HardBreak => items.push(InlineItem {
                            span: node.span,
                            kind: InlineKind::Break { hard: true },
                        }),
                        NodeKind::HtmlInline => items.push(InlineItem {
                            span: node.span,
                            kind: InlineKind::Html {
                                raw_span: node.span,
                            },
                        }),
                        NodeKind::FootnoteReference => {
                            let span = node
                                .attributes
                                .footnote_label
                                .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                            let label = plain_text(&self.source_map, span)?.text;
                            let number = self.footnote_number(&label)?;
                            items.push(InlineItem {
                                span: node.span,
                                kind: InlineKind::FootnoteRef { label, number },
                            });
                        }
                        NodeKind::Emphasis | NodeKind::Strong | NodeKind::Strikethrough => {
                            let previous = style;
                            match node.kind {
                                NodeKind::Emphasis => style.emphasis = true,
                                NodeKind::Strong => style.strong = true,
                                NodeKind::Strikethrough => style.strikethrough = true,
                                _ => {}
                            }
                            stack.push(InlineWork::RestoreStyle(previous));
                            push_inline_children(&mut stack, &node.children);
                        }
                        NodeKind::Link | NodeKind::Autolink | NodeKind::WikiLink => {
                            let attrs = node
                                .attributes
                                .link
                                .as_ref()
                                .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                            let target = self.resolve_target(&attrs.target)?;
                            let syntax = match node.kind {
                                NodeKind::Link => {
                                    if matches!(&attrs.target, LinkTarget::Reference { .. }) {
                                        LinkSyntax::Reference
                                    } else {
                                        LinkSyntax::Inline
                                    }
                                }
                                NodeKind::Autolink => LinkSyntax::Autolink,
                                NodeKind::WikiLink => LinkSyntax::Wiki,
                                _ => return Err(DocModelError::InvalidAstNode { node: node_id }),
                            };
                            if let Some(target) = target {
                                let link_id = self.add_link(target, syntax, node.span)?;
                                let previous = link;
                                link = Some(link_id);
                                stack.push(InlineWork::RestoreLink(previous));
                            }
                            push_inline_children(&mut stack, &node.children);
                        }
                        NodeKind::Image => {
                            let (media, _) = self.create_image_media(node_id, node)?;
                            items.push(InlineItem {
                                span: node.span,
                                kind: InlineKind::Media { media, link },
                            });
                        }
                        NodeKind::MathInline | NodeKind::MathBlock => {
                            let math = node
                                .attributes
                                .math
                                .as_ref()
                                .ok_or(DocModelError::InvalidAstNode { node: node_id })?;
                            let media = self.add_media(
                                MediaKind::Formula,
                                Some(math.content),
                                None,
                                None,
                                node.span,
                            )?;
                            items.push(InlineItem {
                                span: node.span,
                                kind: InlineKind::Media { media, link: None },
                            });
                        }
                        _ => return Err(DocModelError::InvalidAstNode { node: node_id }),
                    }
                }
            }
        }
        let plain = if materialize_plain {
            self.materialize_plain(&items)?
        } else {
            String::new()
        };
        Ok((items, plain))
    }

    fn emit_text(
        &mut self,
        node_id: AstNodeId,
        node: &AstNode,
        items: &mut Vec<InlineItem>,
        style: TextStyle,
        link: Option<LinkId>,
    ) -> Result<(), DocModelError> {
        let mut references: Vec<ByteSpan> = self
            .missing_footnote_spans
            .iter()
            .copied()
            .filter(|span| span.start() >= node.span.start() && span.end() <= node.span.end())
            .collect();
        if !self.footnote_first_nodes.is_empty() {
            references.extend(self.defined_footnote_refs(node.span)?);
        }
        references.sort_by_key(|span| span.start());
        references.dedup();
        if references.is_empty() {
            return push_doc_span(
                items,
                node.span,
                DocSpan {
                    span: node.span,
                    style,
                    link,
                },
                node_id,
            );
        }
        let mut cursor = node.span.start();
        for span in references {
            if span.start() < cursor {
                continue;
            }
            if span.start() > cursor {
                let part = ByteSpan::new(cursor, span.start())
                    .map_err(|_| DocModelError::InvalidAstNode { node: node_id })?;
                push_doc_span(
                    items,
                    part,
                    DocSpan {
                        span: part,
                        style,
                        link,
                    },
                    node_id,
                )?;
            }
            let label = self.missing_footnote_label(span)?;
            let number = self.footnote_number(&label)?;
            items.push(InlineItem {
                span,
                kind: InlineKind::FootnoteRef { label, number },
            });
            cursor = span.end();
        }
        if cursor < node.span.end() {
            let part = ByteSpan::new(cursor, node.span.end())
                .map_err(|_| DocModelError::InvalidAstNode { node: node_id })?;
            push_doc_span(
                items,
                part,
                DocSpan {
                    span: part,
                    style,
                    link,
                },
                node_id,
            )?;
        }
        Ok(())
    }

    fn defined_footnote_refs(&self, span: ByteSpan) -> Result<Vec<ByteSpan>, DocModelError> {
        let raw = self.source_map.slice(span)?;
        let bytes = raw.as_bytes();
        let mut references = Vec::new();
        let mut index = 0usize;
        while index < bytes.len() {
            if bytes[index] == b'\\' {
                index = (index + 2).min(bytes.len());
                continue;
            }
            if bytes[index] == b'[' && bytes.get(index + 1) == Some(&b'^') {
                let start = index + 2;
                let mut end = start;
                let mut close = None;
                while end < bytes.len() {
                    if bytes[end] == b'\\' {
                        end = (end + 2).min(bytes.len());
                        continue;
                    }
                    if bytes[end] == b']' {
                        close = Some(end);
                        break;
                    }
                    if matches!(bytes[end], b'\r' | b'\n') {
                        break;
                    }
                    end += 1;
                }
                if let Some(close) = close
                    && close > start
                {
                    let label_start = self.span_offset(span, start)?;
                    let label_end = self.span_offset(span, close)?;
                    let label_span = ByteSpan::new(label_start, label_end)
                        .map_err(|_| DocModelError::InvalidAstNode { node: u32::MAX })?;
                    let label = plain_text(&self.source_map, label_span)?.text;
                    if self
                        .footnote_first_nodes
                        .contains_key(&normalize_label(&label))
                    {
                        let full_start = self.span_offset(span, index)?;
                        let full_end = self.span_offset(span, close + 1)?;
                        let full = ByteSpan::new(full_start, full_end)
                            .map_err(|_| DocModelError::InvalidAstNode { node: u32::MAX })?;
                        references.push(full);
                    }
                    index = close + 1;
                    continue;
                }
            }
            index += 1;
        }
        Ok(references)
    }

    fn span_offset(&self, span: ByteSpan, relative: usize) -> Result<u32, DocModelError> {
        let relative = u32::try_from(relative)
            .map_err(|_| DocModelError::InvalidAstNode { node: u32::MAX })?;
        let offset = span
            .start()
            .checked_add(relative)
            .ok_or(DocModelError::InvalidAstNode { node: u32::MAX })?;
        if offset > span.end() {
            return Err(DocModelError::InvalidAstNode { node: u32::MAX });
        }
        Ok(offset)
    }

    fn missing_footnote_label(&self, span: ByteSpan) -> Result<String, DocModelError> {
        let raw = self.source_map.slice(span)?;
        if raw.starts_with("[^") && raw.ends_with(']') {
            let start = span
                .start()
                .checked_add(2)
                .ok_or(DocModelError::InvalidAstNode { node: u32::MAX })?;
            let end = span
                .end()
                .checked_sub(1)
                .ok_or(DocModelError::InvalidAstNode { node: u32::MAX })?;
            let inner = ByteSpan::new(start, end)
                .map_err(|_| DocModelError::InvalidAstNode { node: u32::MAX })?;
            Ok(plain_text(&self.source_map, inner)?.text)
        } else {
            Ok(raw.to_owned())
        }
    }

    fn footnote_number(&mut self, label: &str) -> Result<u32, DocModelError> {
        let key = normalize_label(label);
        if let Some(number) = self.footnote_numbers.get(&key) {
            return Ok(*number);
        }
        let number = self.next_footnote_number;
        self.next_footnote_number = number
            .checked_add(1)
            .ok_or(DocModelError::InvalidAstNode { node: u32::MAX })?;
        self.footnote_numbers.insert(key, number);
        Ok(number)
    }

    fn materialize_plain(&self, items: &[InlineItem]) -> Result<String, DocModelError> {
        let mut text = String::new();
        for item in items {
            match &item.kind {
                InlineKind::Span(span) => {
                    let materialized = if span.style.code {
                        code_span_text(&self.source_map, span.span)?
                    } else {
                        plain_text(&self.source_map, span.span)?
                    };
                    text.push_str(&materialized.text);
                }
                InlineKind::Break { .. } => text.push(' '),
                InlineKind::Media { media, .. } => {
                    if let Some(node) = self.media.get(media.0 as usize) {
                        match node.kind {
                            MediaKind::Formula | MediaKind::Mermaid => {
                                if let Some(source) = node.source {
                                    text.push_str(&plain_text(&self.source_map, source)?.text);
                                }
                            }
                            MediaKind::Image => {
                                if let Some(alt) = node.alt {
                                    text.push_str(&plain_text(&self.source_map, alt)?.text);
                                }
                            }
                        }
                    }
                }
                InlineKind::FootnoteRef { label, .. } => {
                    text.push_str("[^");
                    text.push_str(label);
                    text.push(']');
                }
                InlineKind::Html { raw_span } => {
                    text.push_str(&plain_text(&self.source_map, *raw_span)?.text);
                }
            }
        }
        Ok(text.split_whitespace().collect::<Vec<_>>().join(" "))
    }

    fn finalize(mut self, blocks: Vec<DocBlock>) -> Result<DocModel, DocModelError> {
        if self.metadata.title.is_none() {
            self.metadata.title = self.first_heading_title.take();
        }
        for (index, (key, is_first)) in self.footnote_meta.iter().enumerate() {
            if *is_first
                && let Some(number) = self.footnote_numbers.get(key).copied()
                && let Some(note) = self.footnotes.get_mut(index)
            {
                note.number = Some(number);
            }
        }
        self.diagnostics.sort_by(|left, right| {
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
        let model = DocModel {
            source_map: Arc::clone(&self.source_map),
            blocks,
            footnotes: self.footnotes,
            metadata: self.metadata,
            outline: self.outline,
            links: self.links,
            media: self.media,
            diagnostics: self.diagnostics,
        };
        validate_model(&model)?;
        Ok(model)
    }
}

fn is_inline_kind(kind: NodeKind) -> bool {
    matches!(
        kind,
        NodeKind::Text
            | NodeKind::SoftBreak
            | NodeKind::HardBreak
            | NodeKind::Emphasis
            | NodeKind::Strong
            | NodeKind::Strikethrough
            | NodeKind::Code
            | NodeKind::Link
            | NodeKind::Image
            | NodeKind::Autolink
            | NodeKind::WikiLink
            | NodeKind::MathInline
            | NodeKind::FootnoteReference
            | NodeKind::HtmlInline
    )
}

fn is_inline_only(ast: &Ast, node: &AstNode) -> bool {
    !node.children.is_empty()
        && node.children.iter().all(|child| {
            ast.nodes
                .get(*child as usize)
                .is_some_and(|node| is_inline_kind(node.kind))
        })
}

fn push_block(frames: &mut [BlockFrame], block: DocBlock) -> Result<(), DocModelError> {
    frames
        .last_mut()
        .ok_or(DocModelError::UnbalancedBlockStack)?
        .children
        .push(block);
    Ok(())
}

fn push_inline_children(stack: &mut Vec<InlineWork>, children: &[AstNodeId]) {
    for child in children.iter().rev() {
        stack.push(InlineWork::Enter(*child));
    }
}

fn push_doc_span(
    items: &mut Vec<InlineItem>,
    item_span: ByteSpan,
    doc_span: DocSpan,
    node: AstNodeId,
) -> Result<(), DocModelError> {
    if let Some(InlineItem {
        span: previous_item,
        kind: InlineKind::Span(previous),
    }) = items.last_mut()
        && previous.style == doc_span.style
        && previous.link == doc_span.link
        && previous.span.end() == doc_span.span.start()
    {
        previous.span = ByteSpan::new(previous.span.start(), doc_span.span.end())
            .map_err(|_| DocModelError::InvalidAstNode { node })?;
        *previous_item = ByteSpan::new(previous_item.start(), item_span.end())
            .map_err(|_| DocModelError::InvalidAstNode { node })?;
        return Ok(());
    }
    items.push(InlineItem {
        span: item_span,
        kind: InlineKind::Span(doc_span),
    });
    Ok(())
}

fn validate_model(model: &DocModel) -> Result<(), DocModelError> {
    let mut block_ids = HashSet::new();
    let mut footnote_reference_numbers = HashSet::new();
    let mut stack: Vec<&DocBlock> = model
        .blocks
        .iter()
        .chain(model.footnotes.iter().flat_map(|note| note.blocks.iter()))
        .collect();
    while let Some(block) = stack.pop() {
        if !block_ids.insert(block.id) {
            return Err(DocModelError::DuplicateBlockId { id: block.id });
        }
        model.source_map.slice(block.span)?;
        if !valid_block_content(block) {
            return Err(DocModelError::InvalidBlockContent { block: block.id });
        }
        if let BlockKind::Media { media } = &block.kind
            && model
                .media
                .get(media.0 as usize)
                .is_none_or(|node| node.id != *media)
        {
            return Err(DocModelError::InvalidBlockContent { block: block.id });
        }
        match &block.content {
            BlockContent::Blocks(children) => {
                for child in children {
                    stack.push(child);
                }
            }
            BlockContent::Inlines(items) => {
                validate_inlines(block.id, items, model, &mut footnote_reference_numbers)?;
            }
            BlockContent::Text(span) => {
                model.source_map.slice(*span)?;
            }
            BlockContent::None => {}
        }
    }
    for (index, media) in model.media.iter().enumerate() {
        let expected = MediaId(
            u32::try_from(index).map_err(|_| DocModelError::InvalidAstNode { node: u32::MAX })?,
        );
        if media.id != expected {
            return Err(DocModelError::InvalidBlockContent { block: BlockId(0) });
        }
        if let Some(source) = media.source {
            model.source_map.slice(source)?;
        }
        if let Some(target) = media.target {
            model.source_map.slice(target)?;
        }
        if let Some(alt) = media.alt {
            model.source_map.slice(alt)?;
        }
        model.source_map.slice(media.span)?;
    }
    for link in &model.links {
        model.source_map.slice(link.target)?;
        if let Some(anchor) = link.anchor {
            model.source_map.slice(anchor)?;
        }
        model.source_map.slice(link.source_span)?;
    }
    let mut footnote_numbers = HashSet::new();
    for note in &model.footnotes {
        model.source_map.slice(note.span)?;
        if let Some(number) = note.number
            && (!footnote_numbers.insert(number) || !footnote_reference_numbers.contains(&number))
        {
            return Err(DocModelError::InvalidFootnoteReference {
                label: note.label.clone(),
            });
        }
    }
    for outline in &model.outline {
        if !block_ids.contains(&outline.block_id) {
            return Err(DocModelError::InvalidBlockContent {
                block: outline.block_id,
            });
        }
    }
    Ok(())
}

fn valid_block_content(block: &DocBlock) -> bool {
    matches!(
        (&block.kind, &block.content),
        (BlockKind::Paragraph, BlockContent::Inlines(_))
            | (BlockKind::Heading { .. }, BlockContent::Inlines(_))
            | (BlockKind::BlockQuote, BlockContent::Blocks(_))
            | (BlockKind::List { .. }, BlockContent::Blocks(_))
            | (BlockKind::ListItem { .. }, BlockContent::Blocks(_))
            | (BlockKind::ListItem { .. }, BlockContent::Inlines(_))
            | (BlockKind::Code { .. }, BlockContent::Text(_))
            | (BlockKind::Table { .. }, BlockContent::Blocks(_))
            | (BlockKind::TableRow, BlockContent::Blocks(_))
            | (BlockKind::TableCell, BlockContent::Inlines(_))
            | (BlockKind::Rule, BlockContent::None)
            | (BlockKind::Callout { .. }, BlockContent::Blocks(_))
            | (BlockKind::Media { .. }, BlockContent::None)
            | (BlockKind::Html, BlockContent::Text(_))
            | (
                BlockKind::FootnoteDefinition { .. },
                BlockContent::Blocks(_)
            )
    )
}

fn validate_inlines(
    block_id: BlockId,
    items: &[InlineItem],
    model: &DocModel,
    footnote_reference_numbers: &mut HashSet<u32>,
) -> Result<(), DocModelError> {
    for item in items {
        model.source_map.slice(item.span)?;
        match &item.kind {
            InlineKind::Span(span) => {
                model.source_map.slice(span.span)?;
                if let Some(link) = span.link
                    && (link.0 as usize) >= model.links.len()
                {
                    return Err(DocModelError::InvalidBlockContent { block: block_id });
                }
            }
            InlineKind::Break { .. } => {
                if !item.span.is_empty() {
                    return Err(DocModelError::InvalidBlockContent { block: block_id });
                }
            }
            InlineKind::Media { media, link } => {
                if model
                    .media
                    .get(media.0 as usize)
                    .is_none_or(|node| node.id != *media)
                {
                    return Err(DocModelError::InvalidBlockContent { block: block_id });
                }
                if let Some(link) = link
                    && (link.0 as usize) >= model.links.len()
                {
                    return Err(DocModelError::InvalidBlockContent { block: block_id });
                }
            }
            InlineKind::FootnoteRef { label, number } => {
                if *number == 0 {
                    return Err(DocModelError::InvalidFootnoteReference {
                        label: label.clone(),
                    });
                }
                footnote_reference_numbers.insert(*number);
            }
            InlineKind::Html { raw_span } => {
                model.source_map.slice(*raw_span)?;
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::doc_model::DocMetadata;

    fn empty_model() -> DocModel {
        DocModel {
            source_map: Arc::new(SourceMap::new(Arc::from("")).unwrap()),
            blocks: Vec::new(),
            footnotes: Vec::new(),
            metadata: DocMetadata::default(),
            outline: Vec::new(),
            links: Vec::new(),
            media: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    #[test]
    fn invalid_block_content_and_footnote_numbers_are_rejected() {
        let span = ByteSpan::new(0, 0).unwrap();
        let mut bad_block = empty_model();
        bad_block.blocks.push(DocBlock {
            id: BlockId(0),
            span,
            kind: BlockKind::Rule,
            content: BlockContent::Inlines(Vec::new()),
        });
        assert_eq!(
            validate_model(&bad_block),
            Err(DocModelError::InvalidBlockContent { block: BlockId(0) })
        );

        let mut bad_note = empty_model();
        bad_note.footnotes.push(FootnoteBlock {
            label: "note".to_owned(),
            number: Some(1),
            blocks: Vec::new(),
            span,
        });
        assert_eq!(
            validate_model(&bad_note),
            Err(DocModelError::InvalidFootnoteReference {
                label: "note".to_owned()
            })
        );
    }
}
