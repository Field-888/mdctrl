//! Responsive three-pane layout.
//!
//! Layout computation is a pure function of the terminal rectangle, the focus
//! and the configured bounds. Borders are single-line cells included in the
//! pane rectangles; the rendering layer uses [`Rect::inner`] for content.

pub use crate::state::{ContextTab, PaneId};

/// Rectangle in terminal cells.
#[derive(Clone, Copy, Debug, Default, Eq, Hash, PartialEq)]
pub struct Rect {
    /// Left column.
    pub x: u16,
    /// Top row.
    pub y: u16,
    /// Width in cells.
    pub width: u16,
    /// Height in cells.
    pub height: u16,
}

impl Rect {
    /// Builds a rectangle.
    pub const fn new(x: u16, y: u16, width: u16, height: u16) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Column after the right edge.
    pub const fn right(self) -> u16 {
        self.x.saturating_add(self.width)
    }

    /// Row after the bottom edge.
    pub const fn bottom(self) -> u16 {
        self.y.saturating_add(self.height)
    }

    /// Whether the rectangle has no cells.
    pub const fn is_empty(self) -> bool {
        self.width == 0 || self.height == 0
    }

    /// Whether a point lies inside the rectangle.
    pub const fn contains(self, x: u16, y: u16) -> bool {
        x >= self.x && x < self.right() && y >= self.y && y < self.bottom()
    }

    /// Shrinks the rectangle by one cell on every side, stopping at empty.
    pub const fn inner(self) -> Self {
        if self.width <= 2 || self.height <= 2 {
            return Self::new(self.x, self.y, 0, 0);
        }
        Self::new(self.x + 1, self.y + 1, self.width - 2, self.height - 2)
    }

    /// Whether two rectangles share at least one cell.
    pub const fn intersects(self, other: Self) -> bool {
        self.x < other.right()
            && other.x < self.right()
            && self.y < other.bottom()
            && other.y < self.bottom()
    }
}

/// Layout breakpoints derived from the terminal width.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub enum LayoutMode {
    /// Navigation, document and context side by side.
    ThreePane,
    /// Navigation and document side by side; context is an overlay.
    TwoPane,
    /// Document only; navigation and context are overlays.
    SinglePane,
    /// Very narrow terminal: document or a minimal hint.
    Tiny,
}

/// Width bounds of the layout. Defaults implement the MVP1 breakpoints.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct LayoutBounds {
    /// Minimum navigation pane width.
    pub nav_min: u16,
    /// Maximum navigation pane width.
    pub nav_max: u16,
    /// Default navigation pane width.
    pub nav_default: u16,
    /// Minimum context pane width.
    pub context_min: u16,
    /// Maximum context pane width.
    pub context_max: u16,
    /// Default context pane width.
    pub context_default: u16,
    /// Minimum document pane width in normal layouts.
    pub document_min: u16,
}

impl Default for LayoutBounds {
    fn default() -> Self {
        Self {
            nav_min: 24,
            nav_max: 32,
            nav_default: 28,
            context_min: 28,
            context_max: 36,
            context_default: 32,
            document_min: 40,
        }
    }
}

/// Computed pane rectangles.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct PaneLayout {
    /// Layout mode selected from the terminal width.
    pub mode: LayoutMode,
    /// Navigation pane when shown inline.
    pub file_tree: Option<Rect>,
    /// Document pane. Present whenever the terminal is non-empty.
    pub document: Rect,
    /// Context pane when shown inline.
    pub context: Option<Rect>,
    /// Status line when the terminal is tall enough.
    pub status: Option<Rect>,
    /// Floating overlay for a focused pane that is hidden in this mode.
    pub overlay: Option<Rect>,
    /// Panes that are directly visible without an overlay, in tab order.
    pub visible_tabs: Vec<PaneId>,
}

impl PaneLayout {
    /// Returns the pane that actually owns focus after fallback.
    ///
    /// A hidden focused pane keeps focus only when it is shown as an overlay;
    /// otherwise focus falls back to the document pane.
    pub fn effective_focus(&self, requested: PaneId) -> PaneId {
        if requested == PaneId::Status {
            return PaneId::Document;
        }
        if self.overlay.is_some() && !self.visible_tabs.contains(&requested) {
            return requested;
        }
        if self.visible_tabs.contains(&requested) {
            requested
        } else {
            PaneId::Document
        }
    }

    /// Returns whether a pane is shown inline.
    pub fn shows_inline(&self, pane: PaneId) -> bool {
        match pane {
            PaneId::FileTree => self.file_tree.is_some(),
            PaneId::Document => !self.document.is_empty(),
            PaneId::Context => self.context.is_some(),
            PaneId::Status => self.status.is_some(),
        }
    }
}

/// Computes the pane layout for a terminal rectangle.
pub fn compute_layout(
    area: Rect,
    focus: PaneId,
    _context_tab: ContextTab,
    bounds: LayoutBounds,
) -> PaneLayout {
    let mode = match area.width {
        0..=59 => LayoutMode::Tiny,
        60..=79 => LayoutMode::SinglePane,
        80..=119 => LayoutMode::TwoPane,
        _ => LayoutMode::ThreePane,
    };
    if area.width == 0 || area.height == 0 {
        return PaneLayout {
            mode,
            file_tree: None,
            document: Rect::new(area.x, area.y, 0, 0),
            context: None,
            status: None,
            overlay: None,
            visible_tabs: Vec::new(),
        };
    }

    let status_height = u16::from(area.height >= 5);
    let content_height = area.height.saturating_sub(status_height);
    let status =
        (status_height == 1).then(|| Rect::new(area.x, area.y + content_height, area.width, 1));

    let mut layout = match mode {
        LayoutMode::ThreePane => {
            let nav = clamp_width(bounds.nav_default, bounds.nav_min, bounds.nav_max);
            let context = clamp_width(
                bounds.context_default,
                bounds.context_min,
                bounds.context_max,
            );
            let (nav, context) = fit_three_pane(area.width, nav, context, &bounds);
            let nav_rect = Rect::new(area.x, area.y, nav, content_height);
            let document_rect = Rect::new(
                area.x + nav,
                area.y,
                area.width - nav - context,
                content_height,
            );
            let context_rect = Rect::new(
                area.x + nav + document_rect.width,
                area.y,
                context,
                content_height,
            );
            PaneLayout {
                mode,
                file_tree: Some(nav_rect),
                document: document_rect,
                context: Some(context_rect),
                status,
                overlay: None,
                visible_tabs: vec![PaneId::FileTree, PaneId::Document, PaneId::Context],
            }
        }
        LayoutMode::TwoPane => {
            let mut nav = clamp_width(bounds.nav_default, bounds.nav_min, bounds.nav_max);
            if area.width < nav + bounds.document_min {
                nav = area.width.saturating_sub(bounds.document_min);
            }
            // Even very narrow two-pane windows keep the document usable.
            nav = nav.min(area.width);
            let nav_rect = Rect::new(area.x, area.y, nav, content_height);
            let document_rect = Rect::new(area.x + nav, area.y, area.width - nav, content_height);
            PaneLayout {
                mode,
                file_tree: Some(nav_rect),
                document: document_rect,
                context: None,
                status,
                overlay: None,
                visible_tabs: vec![PaneId::FileTree, PaneId::Document],
            }
        }
        LayoutMode::SinglePane | LayoutMode::Tiny => PaneLayout {
            mode,
            file_tree: None,
            document: Rect::new(area.x, area.y, area.width, content_height),
            context: None,
            status,
            overlay: None,
            visible_tabs: vec![PaneId::Document],
        },
    };

    if focus != PaneId::Status && !layout.shows_inline(focus) && !layout.document.is_empty() {
        layout.overlay = Some(overlay_rect(area, content_height, layout.document));
    }
    layout
}

fn clamp_width(value: u16, min: u16, max: u16) -> u16 {
    value.clamp(min.min(max), max.max(min))
}

fn fit_three_pane(width: u16, mut nav: u16, mut context: u16, bounds: &LayoutBounds) -> (u16, u16) {
    let min_nav = bounds.nav_min.min(bounds.nav_max);
    let min_context = bounds.context_min.min(bounds.context_max);
    let needed = |nav: u16, context: u16, doc_min: u16| {
        u32::from(nav) + u32::from(context) + u32::from(doc_min)
    };
    if needed(nav, context, bounds.document_min) > u32::from(width) {
        context = min_context;
    }
    if needed(nav, context, bounds.document_min) > u32::from(width) {
        nav = min_nav;
    }
    if needed(nav, context, bounds.document_min) > u32::from(width) {
        let overflow = needed(nav, context, bounds.document_min) - u32::from(width);
        let context_shrink = context.saturating_sub(min_context).min(overflow as u16);
        context -= context_shrink;
        let remaining = overflow.saturating_sub(u32::from(context_shrink)) as u16;
        nav = nav.saturating_sub(remaining).max(1);
    }
    if needed(nav, context, 0) > u32::from(width) {
        let overflow = needed(nav, context, 0) - u32::from(width);
        context = context.saturating_sub(overflow as u16);
    }
    (nav, context)
}

fn overlay_rect(area: Rect, content_height: u16, _document: Rect) -> Rect {
    let width = area.width.clamp(1, 60);
    let height = content_height.clamp(1, area.height.max(1));
    let x = area.x + (area.width - width) / 2;
    let y = area.y + (content_height.saturating_sub(height)) / 2;
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn layout(width: u16, height: u16, focus: PaneId) -> PaneLayout {
        compute_layout(
            Rect::new(0, 0, width, height),
            focus,
            ContextTab::Outline,
            LayoutBounds::default(),
        )
    }

    #[test]
    fn breakpoints_select_the_expected_mode() {
        assert_eq!(
            layout(120, 24, PaneId::Document).mode,
            LayoutMode::ThreePane
        );
        assert_eq!(layout(100, 24, PaneId::Document).mode, LayoutMode::TwoPane);
        assert_eq!(layout(80, 24, PaneId::Document).mode, LayoutMode::TwoPane);
        assert_eq!(
            layout(60, 24, PaneId::Document).mode,
            LayoutMode::SinglePane
        );
        assert_eq!(layout(40, 24, PaneId::Document).mode, LayoutMode::Tiny);
    }

    #[test]
    fn three_pane_layout_respects_bounds_and_non_overlap() {
        for width in [120, 140, 200] {
            let area = Rect::new(0, 0, width, 30);
            let computed = compute_layout(
                area,
                PaneId::Document,
                ContextTab::Outline,
                LayoutBounds::default(),
            );
            let nav = computed.file_tree.unwrap();
            let document = computed.document;
            let context = computed.context.unwrap();
            let status = computed.status.unwrap();
            assert!((24..=32).contains(&nav.width));
            assert!((28..=36).contains(&context.width));
            assert!(document.width >= 40);
            assert_eq!(nav.x, 0);
            assert_eq!(document.x, nav.right());
            assert_eq!(context.x, document.right());
            assert_eq!(status.y, 29);
            assert_eq!(status.height, 1);
            assert!(!nav.intersects(document));
            assert!(!document.intersects(context));
            assert!(!document.intersects(status));
            for rect in [nav, document, context, status] {
                assert!(rect.x >= area.x);
                assert!(rect.y >= area.y);
                assert!(rect.right() <= area.right());
                assert!(rect.bottom() <= area.bottom());
            }
        }
    }

    #[test]
    fn two_pane_hides_context_and_opens_it_as_an_overlay() {
        let computed = layout(100, 24, PaneId::Context);
        assert!(computed.file_tree.is_some());
        assert!(computed.context.is_none());
        let overlay = computed.overlay.unwrap();
        assert!(!overlay.is_empty());
        assert_eq!(computed.effective_focus(PaneId::Context), PaneId::Context);
        let normal = layout(100, 24, PaneId::Document);
        assert!(normal.overlay.is_none());
        assert_eq!(normal.effective_focus(PaneId::Context), PaneId::Document);
    }

    #[test]
    fn narrow_layouts_start_with_the_document_and_fall_back_focus() {
        for width in [60, 59, 40, 20] {
            let computed = layout(width, 24, PaneId::Document);
            assert!(computed.file_tree.is_none());
            assert!(computed.context.is_none());
            assert_eq!(computed.document.width, width);
            assert_eq!(computed.effective_focus(PaneId::FileTree), PaneId::Document);
            assert_eq!(computed.effective_focus(PaneId::Context), PaneId::Document);
        }
        let overlay = layout(40, 10, PaneId::FileTree);
        assert_eq!(overlay.effective_focus(PaneId::FileTree), PaneId::FileTree);
    }

    #[test]
    fn heights_below_five_hide_the_status_line_and_tiny_areas_pause() {
        assert!(layout(120, 5, PaneId::Document).status.is_some());
        assert!(layout(120, 4, PaneId::Document).status.is_none());
        assert!(layout(120, 3, PaneId::Document).status.is_none());
        let tiny = layout(1, 1, PaneId::Document);
        assert_eq!(tiny.mode, LayoutMode::Tiny);
        assert!(!tiny.document.is_empty());
        let empty = layout(0, 24, PaneId::Document);
        assert!(empty.document.is_empty());
        assert!(empty.visible_tabs.is_empty());
        assert!(layout(40, 0, PaneId::Document).document.is_empty());
    }

    #[test]
    fn overlays_stay_inside_the_terminal_and_do_not_change_the_underlying_layout() {
        for (width, height) in [(100, 24), (60, 24), (40, 10), (3, 2)] {
            let area = Rect::new(0, 0, width, height);
            let with_overlay = layout(width, height, PaneId::Context);
            let without = layout(width, height, PaneId::Document);
            assert_eq!(with_overlay.document, without.document);
            if let Some(overlay) = with_overlay.overlay {
                assert!(overlay.x >= area.x);
                assert!(overlay.y >= area.y);
                assert!(overlay.right() <= area.right());
                assert!(overlay.bottom() <= area.bottom());
            }
        }
    }

    #[test]
    fn minimum_height_still_produces_a_document_rectangle() {
        let area = Rect::new(0, 0, 40, 3);
        let computed = compute_layout(
            area,
            PaneId::Document,
            ContextTab::Outline,
            LayoutBounds::default(),
        );
        assert!(!computed.document.is_empty());
        assert!(computed.status.is_none());
    }

    #[test]
    fn status_focus_falls_back_to_document() {
        let computed = layout(120, 24, PaneId::Status);
        assert_eq!(computed.effective_focus(PaneId::Status), PaneId::Document);
    }

    #[test]
    fn three_pane_layout_matches_snapshot() {
        let computed = layout(120, 24, PaneId::Document);
        insta::assert_debug_snapshot!("three_pane_120x24", computed);
    }
}
