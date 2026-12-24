//! Media placeholder. MVP1 shows formulas, diagrams and images as text.
//!
//! This module never reads files, uses the network or starts a renderer. The media stage replaces
//! it behind the same [`MediaMetrics`] type.

use mdctrl_render::{DocModel, MediaMetric, MediaMetrics};

/// Marks every media node as not displayable, so the layout uses its default text.
#[cfg_attr(
    not(test),
    expect(dead_code, reason = "called by the view service, SV-06")
)]
pub(crate) fn placeholder_metrics(model: &DocModel) -> MediaMetrics {
    let entries = model.media.iter().map(|node| {
        let metric = MediaMetric {
            kind: node.kind,
            intrinsic: None,
            displayable: false,
            fallback: None,
        };
        (node.id, metric)
    });
    MediaMetrics {
        cell: None,
        entries: entries.collect(),
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Arc;

    use mdctrl_protocol::{
        DocumentFingerprint, DocumentRevision, DocumentVersion, SourceSpan, Viewport,
    };
    use mdctrl_render::{
        BlockContent, BlockId, BlockKind, ByteSpan, DocLayoutKey, DocMetadata, DocModelError,
        DocModelKey, InlineKind, MediaId, MediaKind, MediaNode, PARSER_VERSION, ParseError,
        ParseOptions, ParseOptionsVersion, ParseOutput, RenderError, RenderLineKind, SourceMap,
        ViewInput, build_doc_model, layout as run_layout, parse, render_view,
    };

    use super::*;

    fn model_with_media() -> DocModel {
        let span = ByteSpan::new(0, 3).unwrap();
        let node = |id, kind| MediaNode {
            id: MediaId(id),
            kind,
            source: Some(span),
            target: Some(span),
            alt: Some(span),
            span,
        };
        DocModel {
            source_map: Arc::new(SourceMap::new(Arc::from("$x$")).unwrap()),
            blocks: Vec::new(),
            footnotes: Vec::new(),
            metadata: DocMetadata::default(),
            outline: Vec::new(),
            links: Vec::new(),
            media: vec![
                node(0, MediaKind::Formula),
                node(1, MediaKind::Image),
                node(2, MediaKind::Mermaid),
            ],
            diagnostics: Vec::new(),
        }
    }

    fn build_model(source: &str) -> DocModel {
        let parsed = parse(Arc::from(source), &ParseOptions::default()).unwrap();
        build_doc_model(parsed).unwrap()
    }

    fn to_source_span(model: &DocModel, span: ByteSpan) -> SourceSpan {
        SourceSpan::new(
            model.source_map.position(span.start()).unwrap(),
            model.source_map.position(span.end()).unwrap(),
        )
        .unwrap()
    }

    fn media_owners(model: &DocModel) -> BTreeMap<MediaId, BlockId> {
        let mut owners = BTreeMap::new();
        let mut stack: Vec<&mdctrl_render::DocBlock> = model.blocks.iter().collect();
        while let Some(block) = stack.pop() {
            if let BlockKind::Media { media } = &block.kind {
                owners.insert(*media, block.id);
            }
            match &block.content {
                BlockContent::Blocks(children) => stack.extend(children),
                BlockContent::Inlines(items) => {
                    for item in items {
                        if let InlineKind::Media { media, .. } = item.kind {
                            owners.insert(media, block.id);
                        }
                    }
                }
                BlockContent::Text(_) | BlockContent::None => {}
            }
        }
        owners
    }

    fn view_document(
        model: &DocModel,
        layout: &mdctrl_render::DocLayout,
    ) -> mdctrl_render::RenderView {
        render_view(ViewInput {
            document: "a.md".parse().unwrap(),
            version: DocumentVersion {
                fingerprint: DocumentFingerprint::new("f").unwrap(),
                revision: DocumentRevision(1),
            },
            viewport: Viewport {
                start_line: 0,
                height: 64,
                width: layout.width,
            },
            doc_model: model,
            layout,
        })
        .unwrap()
    }

    #[test]
    fn every_media_node_gets_a_text_only_metric() {
        let _: fn(&DocModel) -> MediaMetrics = placeholder_metrics;
        let model = model_with_media();
        let metrics = placeholder_metrics(&model);
        assert_eq!(metrics.cell, None);
        assert_eq!(metrics.entries.len(), 3);
        for node in &model.media {
            let metric = &metrics.entries[&node.id];
            assert_eq!(metric.kind, node.kind);
            assert_eq!(metric.intrinsic, None);
            assert!(!metric.displayable);
            assert_eq!(metric.fallback, None);
        }
        assert_eq!(metrics.entries[&MediaId(0)].kind, MediaKind::Formula);
        assert_eq!(metrics.entries[&MediaId(1)].kind, MediaKind::Image);
        assert_eq!(metrics.entries[&MediaId(2)].kind, MediaKind::Mermaid);

        let empty = build_model("");
        let empty_metrics = placeholder_metrics(&empty);
        assert_eq!(empty_metrics.cell, None);
        assert!(empty_metrics.entries.is_empty());
        assert_eq!(empty_metrics, MediaMetrics::default());
    }

    #[test]
    fn parse_failures_reach_the_server_as_render_errors() {
        let _: fn(ParseOutput) -> Result<DocModel, DocModelError> = build_doc_model;
        let mut options = ParseOptions::default();
        options.limits.max_source_bytes = 1;
        let error = parse(Arc::from("# a"), &options).unwrap_err();
        assert!(matches!(
            RenderError::from(error),
            RenderError::Parse(ParseError::InputTooLarge { size: 3, limit: 1 })
        ));
    }

    #[test]
    fn placeholder_metrics_drive_text_downgrade_without_side_effects() {
        let source = "行内 $x$ 和 ![inline alt](missing/inline.png)\n\n![block alt](missing/block.png)\n\n$$\ny+1\n$$\n\n```mermaid\ngraph TD\n```\n";
        let model = build_model(source);
        assert!(
            model
                .media
                .iter()
                .any(|node| node.kind == MediaKind::Formula)
        );
        assert!(model.media.iter().any(|node| node.kind == MediaKind::Image));
        assert!(
            model
                .media
                .iter()
                .any(|node| node.kind == MediaKind::Mermaid)
        );
        let model_before = model.clone();

        let metrics = placeholder_metrics(&model);
        assert_eq!(metrics, placeholder_metrics(&model));
        assert_eq!(metrics.cell, None);
        assert_eq!(metrics.entries.len(), model.media.len());
        for node in &model.media {
            let metric = &metrics.entries[&node.id];
            assert_eq!(metric.kind, node.kind);
            assert_eq!(metric.intrinsic, None);
            assert!(!metric.displayable);
            assert_eq!(metric.fallback, None);
        }

        let layout = run_layout(&model, 80, &metrics).unwrap();
        let layout_again = run_layout(&model, 80, &metrics).unwrap();
        assert_eq!(layout, layout_again);
        assert_eq!(model, model_before);
        let all_text = layout
            .lines
            .iter()
            .map(|line| {
                line.spans
                    .iter()
                    .map(|span| span.text.as_str())
                    .collect::<Vec<_>>()
                    .join("")
            })
            .collect::<Vec<_>>()
            .join("\n");
        for expected in [
            "x",
            "inline alt",
            "missing/inline.png",
            "block alt",
            "missing/block.png",
            "y+1",
            "graph TD",
        ] {
            assert!(all_text.contains(expected), "missing {expected:?}");
        }
        let fallback_count = layout
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.code == "layout.media_fallback")
            .count();
        assert_eq!(fallback_count, model.media.len());
        assert!(
            layout
                .diagnostics
                .iter()
                .all(|diagnostic| diagnostic.code != "layout.media_unsupported")
        );
        let owners = media_owners(&model);
        for node in &model.media {
            let owner = owners[&node.id];
            let expected = to_source_span(&model, node.span);
            assert!(
                layout.lines.iter().any(|line| {
                    line.kind == mdctrl_render::LineKind::Text
                        && line.block_id == owner
                        && line
                            .spans
                            .iter()
                            .any(|span| span.source_span == Some(expected))
                }),
                "missing fallback line for media {:?}",
                node.id
            );
            assert!(layout.diagnostics.iter().any(|diagnostic| {
                diagnostic.code == "layout.media_fallback" && diagnostic.span == Some(expected)
            }));
        }

        let view = view_document(&model, &layout);
        assert_eq!(view.total_lines, layout.total_lines);
        assert_eq!(view.lines.len(), layout.lines.len());
        assert!(
            view.lines
                .iter()
                .all(|line| line.kind != RenderLineKind::Media)
        );
        assert!(
            view.lines
                .iter()
                .any(|line| line.kind == RenderLineKind::Text && line.source_span.is_some())
        );
        for node in &model.media {
            let owner = owners[&node.id];
            let expected = to_source_span(&model, node.span);
            assert!(view.lines.iter().any(|line| {
                line.block_id == owner
                    && line
                        .spans
                        .iter()
                        .any(|span| span.source_span == Some(expected))
            }));
        }
        assert!(
            view.diagnostics
                .iter()
                .any(|diagnostic| diagnostic.code == "layout.media_fallback")
        );
        assert_eq!(view, view_document(&model, &layout));
        assert_eq!(model, model_before);
    }

    #[test]
    fn cache_keys_depend_on_content_options_and_width_only() {
        let key = |fingerprint: &str, options, width| DocLayoutKey {
            doc_model_key: DocModelKey {
                fingerprint: DocumentFingerprint::new(fingerprint).unwrap(),
                parser_version: PARSER_VERSION,
                parse_options_version: ParseOptionsVersion(options),
            },
            width,
        };
        assert_eq!(key("a", 1, 80), key("a", 1, 80));
        for other in [key("b", 1, 80), key("a", 2, 80), key("a", 1, 81)] {
            assert_ne!(other, key("a", 1, 80));
        }
    }
}
