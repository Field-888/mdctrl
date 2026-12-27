//! Rasterization of protocol View lines into the cell grid.

pub mod grid;
pub mod width;

use std::ops::Range;

use mdctrl_protocol::domain::common::Severity;
use mdctrl_protocol::domain::view::{Span, View, tokens};
use mdctrl_protocol::runtime::ColorDepth;
use mdctrl_protocol::{SourcePosition, SourceSpan};
use unicode_segmentation::UnicodeSegmentation;

pub use grid::CellGrid;
pub use width::{display_width, fit_width, grapheme_width, sanitize, truncate_to_width};

use crate::pane::Rect;
use crate::theme::{CellStyle, ColorChoice, Modifiers, Theme};

/// Extra highlight range applied over a View span.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenderHighlight {
    /// Source range to highlight.
    pub source_span: SourceSpan,
    /// Style overlay.
    pub style: CellStyle,
}

/// Kind of a local rendering diagnostic.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum RenderDiagnosticKind {
    /// A style token was not known and fell back to `text`.
    UnknownStyleToken,
    /// Untrusted text contained control characters.
    ControlCharacter,
    /// The server's declared width differed from the local grapheme width.
    WidthMismatch,
}

/// Diagnostic collected while rasterizing a View.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct RenderDiagnostic {
    /// Stable kind.
    pub kind: RenderDiagnosticKind,
    /// Technical explanation.
    pub message: String,
}

/// All inputs needed to render one View viewport into a cell grid.
pub struct RenderInput<'a> {
    /// View viewport returned by the server.
    pub view: &'a View,
    /// Destination rectangle. The returned grid has this width and height.
    pub area: Rect,
    /// Selected theme.
    pub theme: Theme,
    /// Terminal color depth.
    pub color_depth: ColorDepth,
    /// User color choice.
    pub color_choice: ColorChoice,
    /// Whether `NO_COLOR` is active when the choice is `Auto`.
    pub no_color: bool,
    /// Whether diagnostics are applied as style overlays.
    pub diagnostics: bool,
    /// Search or selection highlights.
    pub highlights: &'a [RenderHighlight],
    /// Selected logical link group index, if any.
    pub selected_link: Option<usize>,
}

impl<'a> RenderInput<'a> {
    /// Minimal input with colors enabled for deterministic tests.
    pub fn new(view: &'a View, area: Rect, theme: Theme) -> Self {
        Self {
            view,
            area,
            theme,
            color_depth: ColorDepth::TrueColor,
            color_choice: ColorChoice::Always,
            no_color: false,
            diagnostics: true,
            highlights: &[],
            selected_link: None,
        }
    }
}

/// Rasterizes a View viewport.
pub fn render_view(input: &RenderInput<'_>) -> CellGrid {
    render_view_with_diagnostics(input).0
}

/// Rasterizes a View viewport and reports local rendering diagnostics.
pub fn render_view_with_diagnostics(input: &RenderInput<'_>) -> (CellGrid, Vec<RenderDiagnostic>) {
    let mut grid = CellGrid::new(input.area.width, input.area.height);
    if input.area.is_empty() {
        return (grid, Vec::new());
    }
    let mut diagnostics = Vec::new();
    let link_ids = crate::links::link_group_ids(input.view);

    for (row, line) in input
        .view
        .lines
        .iter()
        .take(usize::from(input.area.height))
        .enumerate()
    {
        let y = u16::try_from(row).unwrap_or(input.area.height - 1);
        let line_groups = link_ids.get(row);
        let mut pen = 0usize;
        for (span_index, span) in line.spans.iter().enumerate() {
            let selected = line_groups
                .and_then(|groups| groups.get(span_index).copied().flatten())
                .is_some_and(|group| input.selected_link == Some(group));

            let sanitized = sanitize(&span.text);
            if matches!(sanitized, std::borrow::Cow::Owned(_)) {
                diagnostics.push(RenderDiagnostic {
                    kind: RenderDiagnosticKind::ControlCharacter,
                    message: "control characters in View span were replaced".to_owned(),
                });
            }
            let resolved = input.theme.resolve_span(
                &span.style_token,
                span.emphasis,
                span.strong,
                span.strikethrough,
                span.code,
            );
            if resolved.unknown {
                diagnostics.push(RenderDiagnostic {
                    kind: RenderDiagnosticKind::UnknownStyleToken,
                    message: format!(
                        "unknown style token `{}`; falling back to text",
                        span.style_token
                    ),
                });
            }
            let base_style = input.theme.reduce_style(
                resolved.style,
                input.color_depth,
                input.color_choice,
                input.no_color,
            );
            let declared = usize::try_from(span.display_width).unwrap_or(usize::MAX);
            let actual = display_width(&sanitized);
            if actual != declared {
                diagnostics.push(RenderDiagnostic {
                    kind: RenderDiagnosticKind::WidthMismatch,
                    message: format!(
                        "span declared width {declared} but graphemes measure {actual}"
                    ),
                });
            }
            if declared == 0 {
                pen = pen.saturating_add(declared);
                continue;
            }
            let start = pen;
            let end = pen.saturating_add(declared);
            let clipped_end = end.min(usize::from(input.area.width));
            if start >= clipped_end {
                pen = end;
                continue;
            }

            let mut column = start;

            for (byte_offset, grapheme) in sanitized.grapheme_indices(true) {
                let gw = grapheme_width(grapheme);
                if gw == 0 {
                    continue;
                }
                if column.saturating_add(gw) > clipped_end {
                    break;
                }
                let byte_end = byte_offset + grapheme.len();
                let mut style = base_style;
                if selected {
                    style.modifiers.reverse = true;
                    style.modifiers.underline = true;
                }
                if input.diagnostics
                    && let Some(overlay) = diagnostic_style_at(input, span, byte_offset, byte_end)
                {
                    style.fg = overlay.fg;
                    style.modifiers.underline = true;
                }
                if let Some(overlay) = highlight_style_at(input, span, byte_offset, byte_end) {
                    style = merge_style(style, overlay);
                }
                let Some(cell_x) = u16::try_from(column).ok() else {
                    break;
                };
                let _ = grid.set_cell(cell_x, y, grapheme, style);
                column = column.saturating_add(gw);
            }
            pen = end;
            if pen >= usize::from(input.area.width) {
                break;
            }
        }
    }

    (grid, diagnostics)
}

fn diagnostic_style_at(
    input: &RenderInput<'_>,
    span: &Span,
    byte_start: usize,
    byte_end: usize,
) -> Option<CellStyle> {
    for diagnostic in &input.view.diagnostics {
        let Some(source_span) = diagnostic.source_span else {
            continue;
        };
        let Some(range) = covered_range(span, source_span) else {
            continue;
        };
        if range.start < byte_end && byte_start < range.end {
            let token = match diagnostic.severity {
                Severity::Error => &tokens::DIAGNOSTIC_ERROR,
                Severity::Warning => &tokens::DIAGNOSTIC_WARNING,
                Severity::Info => &tokens::DIAGNOSTIC_INFO,
            };
            let resolved = input.theme.resolve_token(token);
            return Some(input.theme.reduce_style(
                resolved.style,
                input.color_depth,
                input.color_choice,
                input.no_color,
            ));
        }
    }
    None
}

fn highlight_style_at(
    input: &RenderInput<'_>,
    span: &Span,
    byte_start: usize,
    byte_end: usize,
) -> Option<CellStyle> {
    let mut merged: Option<CellStyle> = None;
    for highlight in input.highlights {
        let Some(range) = covered_range(span, highlight.source_span) else {
            continue;
        };
        if range.start < byte_end && byte_start < range.end {
            let style = input.theme.reduce_style(
                highlight.style,
                input.color_depth,
                input.color_choice,
                input.no_color,
            );
            merged = Some(match merged {
                Some(existing) => merge_style(existing, style),
                None => style,
            });
        }
    }
    merged
}

fn merge_style(base: CellStyle, overlay: CellStyle) -> CellStyle {
    CellStyle {
        fg: overlay.fg.or(base.fg),
        bg: overlay.bg.or(base.bg),
        modifiers: {
            let mut modifiers = base.modifiers;
            modifiers.merge(overlay.modifiers);
            modifiers
        },
    }
}

/// Maps the part of `span.text` covered by `target` to a byte range.
///
/// Source columns count Unicode scalar values. If the span has no source
/// range or the ranges do not overlap, returns `None`.
pub fn covered_range(span: &Span, target: SourceSpan) -> Option<Range<usize>> {
    let source = span.source_span?;
    let target_start = target.start();
    let target_end = target.end();
    if source.end() < target_start || target_end < source.start() {
        return None;
    }
    let mut line = source.start().line();
    let mut column = source.start().column();
    let mut covered: Option<Range<usize>> = None;
    for (byte_offset, c) in span.text.char_indices() {
        let position = SourcePosition::new(line, column).ok()?;
        if position >= target_start && position < target_end {
            let end = byte_offset + c.len_utf8();
            covered = Some(match covered {
                Some(range) => range.start..end,
                None => byte_offset..end,
            });
        }
        if c == '\n' {
            line = line.saturating_add(1);
            column = 1;
        } else {
            column = column.saturating_add(1);
        }
    }
    covered
}

/// Applies a style to a cell grid rectangle for interface chrome. Local text
/// is always sanitized and truncated at grapheme boundaries.
pub fn draw_text(
    grid: &mut CellGrid,
    x: u16,
    y: u16,
    max_width: usize,
    text: &str,
    style: CellStyle,
) -> usize {
    grid.put_text(x, y, text, style, max_width)
}

/// Returns a default fill style with the given foreground color and no
/// modifiers, useful for local UI chrome after color reduction.
pub fn fill_style(
    theme: Theme,
    color_depth: ColorDepth,
    choice: ColorChoice,
    no_color: bool,
) -> CellStyle {
    let base = theme.resolve_token(&tokens::TEXT).style;
    theme.reduce_style(base, color_depth, choice, no_color)
}

/// Adds a reverse modifier useful for focused borders and selected rows.
pub fn focused(style: CellStyle) -> CellStyle {
    style.with_modifiers(Modifiers {
        reverse: true,
        ..Modifiers::NONE
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use mdctrl_protocol::domain::common::LinkKind;
    use mdctrl_protocol::domain::view::{LineKind, ViewDiagnostic, ViewLine, ViewLink};
    use mdctrl_protocol::ids::{BlockId, ErrorCode, StyleToken};
    use mdctrl_protocol::{
        DocumentFingerprint, DocumentPath, DocumentRevision, DocumentVersion, Viewport,
    };

    fn version() -> DocumentVersion {
        DocumentVersion {
            fingerprint: DocumentFingerprint::new("fp").unwrap(),
            revision: DocumentRevision(1),
        }
    }

    fn span(text: &str, token: StyleToken, width: u32) -> Span {
        Span {
            text: text.to_owned(),
            style_token: token,
            emphasis: None,
            strong: None,
            strikethrough: None,
            code: None,
            display_width: width,
            source_span: None,
            anchor: None,
            link: None,
        }
    }

    fn line(spans: Vec<Span>, display_width: u32) -> ViewLine {
        ViewLine {
            block_id: BlockId::new("b1").unwrap(),
            kind: LineKind::Text,
            display_width,
            source_span: None,
            media_id: None,
            spans,
        }
    }

    fn view(lines: Vec<ViewLine>) -> View {
        View {
            document: "docs/a.md".parse::<DocumentPath>().unwrap(),
            version: version(),
            viewport: Viewport {
                start_line: 0,
                height: 10,
                width: 20,
            },
            total_lines: lines.len() as u32,
            lines,
            media: Vec::new(),
            diagnostics: Vec::new(),
        }
    }

    #[test]
    fn renders_ascii_and_cjk_using_server_widths() {
        let view = view(vec![
            line(
                vec![span("a", tokens::TEXT, 1), span("中文", tokens::TEXT, 4)],
                5,
            ),
            line(vec![span("e\u{301}", tokens::TEXT, 1)], 1),
        ]);
        let grid = render_view(&RenderInput::new(
            &view,
            Rect::new(0, 0, 10, 2),
            Theme::new(crate::theme::ThemeName::Dark),
        ));
        assert_eq!(grid.row_text(0), "a中文     ");
        assert_eq!(grid.cell(1, 0).unwrap().grapheme, "中");
        assert!(grid.cell(2, 0).unwrap().continuation);
        assert_eq!(grid.cell(3, 0).unwrap().grapheme, "文");
        assert!(grid.cell(4, 0).unwrap().continuation);
        assert_eq!(grid.cell(0, 1).unwrap().grapheme, "e\u{301}");
    }

    #[test]
    fn clips_at_area_width_without_overflow() {
        let view = view(vec![line(vec![span("abcdef", tokens::TEXT, 6)], 6)]);
        let grid = render_view(&RenderInput::new(
            &view,
            Rect::new(0, 0, 4, 1),
            Theme::new(crate::theme::ThemeName::Dark),
        ));
        assert_eq!(grid.width, 4);
        assert_eq!(grid.row_text(0), "abcd");
    }

    #[test]
    fn sanitizes_untrusted_span_text_before_placing_cells() {
        let view = view(vec![line(vec![span("a\u{1b}[31mb", tokens::TEXT, 7)], 7)]);
        let (grid, diagnostics) = render_view_with_diagnostics(&RenderInput::new(
            &view,
            Rect::new(0, 0, 12, 1),
            Theme::new(crate::theme::ThemeName::Dark),
        ));
        assert!(!grid.row_has_control(0));
        assert_eq!(grid.row_text(0), "a\u{FFFD}[31mb     ");
        assert!(
            diagnostics
                .iter()
                .any(|diag| diag.kind == RenderDiagnosticKind::ControlCharacter)
        );
    }

    #[test]
    fn unknown_tokens_fall_back_to_text_and_record_a_diagnostic() {
        let unknown = StyleToken::new("future_token").unwrap();
        let view = view(vec![line(vec![span("x", unknown, 1)], 1)]);
        let theme = Theme::new(crate::theme::ThemeName::Dark);
        let (grid, diagnostics) =
            render_view_with_diagnostics(&RenderInput::new(&view, Rect::new(0, 0, 4, 1), theme));
        assert_eq!(
            grid.cell(0, 0).unwrap().style,
            theme.resolve_token(&tokens::TEXT).style
        );
        assert!(
            diagnostics
                .iter()
                .any(|diag| diag.kind == RenderDiagnosticKind::UnknownStyleToken)
        );
    }

    #[test]
    fn selected_links_and_diagnostic_ranges_are_overlaid() {
        let mut linked = span("link", tokens::LINK, 4);
        linked.link = Some(ViewLink {
            target: "docs/b.md".to_owned(),
            kind: LinkKind::Document,
            anchor: None,
            resolved_path: Some("docs/b.md".parse().unwrap()),
        });
        let source_span = SourceSpan::new(
            SourcePosition::new(1, 1).unwrap(),
            SourcePosition::new(1, 5).unwrap(),
        )
        .unwrap();
        linked.source_span = Some(source_span);
        let mut source = line(vec![linked], 4);
        source.source_span = Some(source_span);
        let mut view = view(vec![source]);
        view.diagnostics.push(ViewDiagnostic {
            severity: Severity::Warning,
            code: ErrorCode::new("link.broken").unwrap(),
            message: "broken".to_owned(),
            source_span: Some(
                SourceSpan::new(
                    SourcePosition::new(1, 1).unwrap(),
                    SourcePosition::new(1, 3).unwrap(),
                )
                .unwrap(),
            ),
            related: Vec::new(),
        });
        let mut input = RenderInput::new(
            &view,
            Rect::new(0, 0, 8, 1),
            Theme::new(crate::theme::ThemeName::Dark),
        );
        input.selected_link = Some(0);
        let grid = render_view(&input);
        assert!(grid.cell(0, 0).unwrap().style.modifiers.reverse);
        assert!(grid.cell(0, 0).unwrap().style.modifiers.underline);
        assert_ne!(
            grid.cell(0, 0).unwrap().style,
            grid.cell(3, 0).unwrap().style
        );
    }

    #[test]
    fn covered_range_maps_scalar_columns_to_byte_offsets() {
        let mut linked = span("中文abc", tokens::TEXT, 7);
        linked.source_span = Some(
            SourceSpan::new(
                SourcePosition::new(2, 3).unwrap(),
                SourcePosition::new(2, 9).unwrap(),
            )
            .unwrap(),
        );
        let target = SourceSpan::new(
            SourcePosition::new(2, 4).unwrap(),
            SourcePosition::new(2, 7).unwrap(),
        )
        .unwrap();
        let range = covered_range(&linked, target).unwrap();
        assert_eq!(&linked.text[range], "文ab");
        assert_eq!(covered_range(&linked, target), Some(3..8));
    }

    #[test]
    fn line_and_span_widths_do_not_overflow_even_when_inconsistent() {
        let view = view(vec![line(
            vec![span("中", tokens::TEXT, 1), span("abcdef", tokens::TEXT, 2)],
            3,
        )]);
        let grid = render_view(&RenderInput::new(
            &view,
            Rect::new(0, 0, 8, 1),
            Theme::new(crate::theme::ThemeName::Dark),
        ));
        // Server declared width 1 for a wide grapheme; it is clipped rather than overlapping.
        assert_eq!(grid.width, 8);
        assert!(!grid.row_has_control(0));
    }

    #[test]
    fn widths_and_color_modes_render_without_overflow_or_control_leaks() {
        let view = view(vec![
            line(
                vec![
                    span("中文", tokens::TEXT, 4),
                    span(" quick ", tokens::TEXT, 7),
                    span("链接", tokens::LINK, 4),
                ],
                15,
            ),
            line(
                vec![span("abc", tokens::CODE, 3), span(" é", tokens::TEXT, 2)],
                5,
            ),
        ]);
        let modes = [
            (ColorDepth::TrueColor, ColorChoice::Always, false),
            (ColorDepth::Ansi256, ColorChoice::Always, false),
            (ColorDepth::Ansi16, ColorChoice::Always, false),
            (ColorDepth::Mono, ColorChoice::Always, false),
            (ColorDepth::TrueColor, ColorChoice::Never, false),
            (ColorDepth::TrueColor, ColorChoice::Auto, true),
        ];
        for width in [120u16, 100, 80, 60, 40] {
            for (depth, choice, no_color) in modes {
                for theme in [
                    crate::theme::ThemeName::Dark,
                    crate::theme::ThemeName::Light,
                ] {
                    let mut input =
                        RenderInput::new(&view, Rect::new(0, 0, width, 2), Theme::new(theme));
                    input.color_depth = depth;
                    input.color_choice = choice;
                    input.no_color = no_color;
                    let (grid, _diagnostics) = render_view_with_diagnostics(&input);
                    assert_eq!(grid.width, width);
                    assert_eq!(grid.height, 2);
                    for row in 0..grid.height {
                        assert!(!grid.row_has_control(row));
                        assert_eq!(display_width(&grid.row_text(row)), usize::from(width));
                    }
                }
            }
        }
    }
}
