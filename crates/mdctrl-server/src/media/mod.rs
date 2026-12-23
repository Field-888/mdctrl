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
    use std::sync::Arc;

    use mdctrl_protocol::DocumentFingerprint;
    use mdctrl_render::{
        ByteSpan, DocLayoutKey, DocMetadata, DocModelError, DocModelKey, MediaId, MediaKind,
        MediaNode, PARSER_VERSION, ParseError, ParseOptions, ParseOptionsVersion, ParseOutput,
        RenderError, SourceMap, ViewInput, build_doc_model, layout, parse, render_view,
    };

    use super::*;

    fn model_with_media() -> DocModel {
        let span = ByteSpan::new(0, 3).unwrap();
        let node = |id, kind| MediaNode {
            id: MediaId(id),
            kind,
            source: Some(span),
            target: None,
            alt: None,
            span,
        };
        DocModel {
            source_map: Arc::new(SourceMap::new(Arc::from("$x$")).unwrap()),
            blocks: Vec::new(),
            footnotes: Vec::new(),
            metadata: DocMetadata::default(),
            outline: Vec::new(),
            links: Vec::new(),
            media: vec![node(0, MediaKind::Formula), node(1, MediaKind::Image)],
            diagnostics: Vec::new(),
        }
    }

    #[test]
    fn every_media_node_gets_a_text_only_metric() {
        let metrics = placeholder_metrics(&model_with_media());
        assert_eq!(metrics.cell, None);
        assert_eq!(metrics.entries.len(), 2);
        for metric in metrics.entries.values() {
            assert!(!metric.displayable && metric.intrinsic.is_none());
            assert_eq!(metric.fallback, None);
        }
        assert_eq!(metrics.entries[&MediaId(1)].kind, MediaKind::Image);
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
    fn metrics_feed_the_layout_and_view_stages() {
        let model = model_with_media();
        let metrics = placeholder_metrics(&model);
        let layout = layout(&model, 80, &metrics).unwrap();
        let view = render_view(ViewInput {
            document: "a.md".parse().unwrap(),
            version: mdctrl_protocol::DocumentVersion {
                fingerprint: DocumentFingerprint::new("f").unwrap(),
                revision: mdctrl_protocol::DocumentRevision(1),
            },
            viewport: mdctrl_protocol::Viewport {
                start_line: 0,
                height: 10,
                width: layout.width,
            },
            doc_model: &model,
            layout: &layout,
        });
        assert_eq!(view.unwrap().total_lines, 0);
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
