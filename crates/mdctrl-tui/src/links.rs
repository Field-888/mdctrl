//! Grouping of visible link spans into logical links.

use mdctrl_protocol::SourceSpan;
use mdctrl_protocol::domain::view::{View, ViewLink};

/// One selectable link made of consecutive spans with the same target.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct LinkGroup {
    /// Link target shared by all spans of the group.
    pub link: ViewLink,
}

/// Returns logical link groups and a group index for every span.
///
/// Adjacent spans with the same target and touching source ranges belong to
/// one link, so wrapped links and links split by emphasis markers are selected
/// as a single unit.
pub(crate) fn link_groups(view: &View) -> Vec<LinkGroup> {
    link_groups_and_ids(view).0
}

/// Returns span indices per line; each linked span maps to its group index.
pub(crate) fn link_group_ids(view: &View) -> Vec<Vec<Option<usize>>> {
    link_groups_and_ids(view).1
}

fn link_groups_and_ids(view: &View) -> (Vec<LinkGroup>, Vec<Vec<Option<usize>>>) {
    let mut groups: Vec<LinkGroup> = Vec::new();
    let mut ids: Vec<Vec<Option<usize>>> = Vec::with_capacity(view.lines.len());
    let mut previous: Option<(ViewLink, Option<SourceSpan>)> = None;
    for line in &view.lines {
        let mut line_ids = Vec::with_capacity(line.spans.len());
        for span in &line.spans {
            let Some(link) = &span.link else {
                line_ids.push(None);
                previous = None;
                continue;
            };
            let group = match &previous {
                Some((previous_link, previous_span))
                    if previous_link == link && touching(*previous_span, span.source_span) =>
                {
                    groups.len().saturating_sub(1)
                }
                _ => {
                    groups.push(LinkGroup { link: link.clone() });
                    groups.len().saturating_sub(1)
                }
            };
            line_ids.push(Some(group));
            previous = Some((link.clone(), span.source_span));
        }
        ids.push(line_ids);
    }
    (groups, ids)
}

fn touching(previous: Option<SourceSpan>, next: Option<SourceSpan>) -> bool {
    match (previous, next) {
        (Some(previous), Some(next)) => {
            previous.end() == next.start() || next.end() == previous.start()
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use mdctrl_protocol::domain::common::LinkKind;
    use mdctrl_protocol::domain::view::{LineKind, Span, ViewLine, tokens};
    use mdctrl_protocol::{
        BlockId, DocumentFingerprint, DocumentPath, DocumentRevision, DocumentVersion,
        SourcePosition,
    };

    use super::*;

    fn position(line: u32, column: u32) -> SourcePosition {
        SourcePosition::new(line, column).unwrap()
    }

    fn span(line: u32, start: u32, end: u32) -> SourceSpan {
        SourceSpan::new(position(line, start), position(line, end)).unwrap()
    }

    fn link(target: &str) -> ViewLink {
        ViewLink {
            target: target.to_owned(),
            kind: LinkKind::Document,
            anchor: None,
            resolved_path: Some(target.parse::<DocumentPath>().unwrap()),
        }
    }

    fn text_span(text: &str, source: Option<SourceSpan>, link: Option<ViewLink>) -> Span {
        Span {
            text: text.to_owned(),
            style_token: tokens::TEXT.clone(),
            emphasis: None,
            strong: None,
            strikethrough: None,
            code: None,
            display_width: text.chars().count() as u32,
            source_span: source,
            anchor: None,
            link,
        }
    }

    fn line(spans: Vec<Span>) -> ViewLine {
        ViewLine {
            block_id: BlockId::new("b1").unwrap(),
            kind: LineKind::Text,
            display_width: spans.iter().map(|span| span.display_width).sum(),
            source_span: None,
            media_id: None,
            spans,
        }
    }

    fn view(lines: Vec<ViewLine>) -> View {
        View {
            document: "a.md".parse().unwrap(),
            version: DocumentVersion {
                fingerprint: DocumentFingerprint::new("fp").unwrap(),
                revision: DocumentRevision(1),
            },
            viewport: mdctrl_protocol::Viewport {
                start_line: 0,
                height: 10,
                width: 80,
            },
            total_lines: lines.len() as u32,
            lines,
            media: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    #[test]
    fn three_links_on_one_line_are_three_groups() {
        let view = view(vec![line(vec![
            text_span("a", Some(span(1, 1, 2)), Some(link("a.md"))),
            text_span(" ", Some(span(1, 2, 3)), None),
            text_span("b", Some(span(1, 3, 4)), Some(link("b.md"))),
            text_span(" ", Some(span(1, 4, 5)), None),
            text_span("c", Some(span(1, 5, 6)), Some(link("c.md"))),
        ])]);
        assert_eq!(link_groups(&view).len(), 3);
        assert_eq!(
            link_group_ids(&view),
            vec![vec![Some(0), None, Some(1), None, Some(2)]]
        );
    }

    #[test]
    fn wrapped_and_emphasis_split_link_spans_share_one_group() {
        let view = view(vec![
            line(vec![
                text_span("long", Some(span(1, 1, 5)), Some(link("a.md"))),
                text_span(" ", Some(span(1, 5, 6)), Some(link("a.md"))),
            ]),
            line(vec![text_span(
                "target",
                Some(span(1, 6, 12)),
                Some(link("a.md")),
            )]),
            line(vec![text_span(
                "same",
                Some(span(2, 1, 5)),
                Some(link("a.md")),
            )]),
        ]);
        // The wrapped line's spans are contiguous across the line boundary; the
        // separated span on line 3 is a different link instance.
        let ids = link_group_ids(&view);
        assert_eq!(ids[0], vec![Some(0), Some(0)]);
        assert_eq!(ids[1], vec![Some(0)]);
        assert_eq!(ids[2], vec![Some(1)]);
        assert_eq!(link_groups(&view).len(), 2);
    }
}
