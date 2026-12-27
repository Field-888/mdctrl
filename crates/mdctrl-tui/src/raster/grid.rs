//! Cell grid: the stable snapshot surface between rasterization and a terminal.
//!
//! Cells store one grapheme cluster, its style and its occupied width. A wide
//! grapheme occupies its first cell and marks the following cell as a
//! continuation, so no output backend can split or overlap it.

use unicode_segmentation::UnicodeSegmentation;

use crate::pane::Rect;
use crate::raster::width::{grapheme_width, sanitize};
use crate::theme::CellStyle;

/// One cell of the grid.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Cell {
    /// One grapheme cluster. Empty for blank and continuation cells.
    pub grapheme: String,
    /// Style of the cell.
    pub style: CellStyle,
    /// Width occupied by this grapheme (1 or 2; 0 for a continuation).
    pub width: u8,
    /// Whether this cell is the trailing cell of a wide grapheme.
    pub continuation: bool,
}

impl Cell {
    /// A blank cell occupying one column.
    pub(crate) fn blank(style: CellStyle) -> Self {
        Self {
            grapheme: String::new(),
            style,
            width: 1,
            continuation: false,
        }
    }

    /// A continuation cell belonging to a wide grapheme.
    pub(crate) fn continuation(style: CellStyle) -> Self {
        Self {
            grapheme: String::new(),
            style,
            width: 0,
            continuation: true,
        }
    }

    /// Whether the cell contains no visible grapheme.
    pub fn is_blank(&self) -> bool {
        self.grapheme.is_empty() && !self.continuation
    }
}

/// Grid of styled cells with a fixed width and height.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CellGrid {
    /// Width in cells.
    pub width: u16,
    /// Height in cells.
    pub height: u16,
    /// Row-major cells. Renderers should prefer `cell()` and `set_cell()`.
    pub cells: Vec<Cell>,
}

impl CellGrid {
    /// Creates an empty grid.
    pub fn new(width: u16, height: u16) -> Self {
        let style = CellStyle::default();
        let len = usize::from(width) * usize::from(height);
        Self {
            width,
            height,
            cells: vec![Cell::blank(style); len],
        }
    }

    /// Total number of cells.
    pub fn len(&self) -> usize {
        self.cells.len()
    }

    /// Whether the grid has no cells.
    pub fn is_empty(&self) -> bool {
        self.cells.is_empty()
    }

    fn index(&self, x: u16, y: u16) -> Option<usize> {
        if x >= self.width || y >= self.height {
            return None;
        }
        Some(usize::from(y) * usize::from(self.width) + usize::from(x))
    }

    /// Returns a cell.
    pub fn cell(&self, x: u16, y: u16) -> Option<&Cell> {
        self.index(x, y).and_then(|index| self.cells.get(index))
    }

    /// Returns a mutable cell without checking invariants. Used by the
    /// rendering pipeline after it has validated the coordinates.
    pub(crate) fn cell_mut(&mut self, x: u16, y: u16) -> Option<&mut Cell> {
        let index = self.index(x, y)?;
        self.cells.get_mut(index)
    }

    /// Clears a wide grapheme that starts at or overlaps `(x, y)`.
    fn clear_grapheme_at(&mut self, x: u16, y: u16) {
        let Some(index) = self.index(x, y) else {
            return;
        };
        let style = self.cells[index].style;
        if self.cells[index].continuation {
            if x > 0
                && let Some(prev_index) = self.index(x - 1, y)
            {
                let prev_style = self.cells[prev_index].style;
                if self.cells[prev_index].width == 2 {
                    self.cells[prev_index] = Cell::blank(prev_style);
                }
            }
            self.cells[index] = Cell::blank(style);
            return;
        }
        if self.cells[index].width == 2
            && x + 1 < self.width
            && let Some(next_index) = self.index(x + 1, y)
        {
            let next_style = self.cells[next_index].style;
            if self.cells[next_index].continuation {
                self.cells[next_index] = Cell::blank(next_style);
            }
        }
        self.cells[index] = Cell::blank(style);
    }

    /// Writes one grapheme cluster at `(x, y)`.
    ///
    /// Returns `false` when the grapheme does not fit inside the grid, in
    /// which case the grid is left unchanged.
    pub fn set_cell(&mut self, x: u16, y: u16, grapheme: &str, style: CellStyle) -> bool {
        let width = grapheme_width(grapheme);
        if width == 0 || width > 2 {
            return false;
        }
        let width_u16 = width as u16;
        if x.saturating_add(width_u16) > self.width || y >= self.height {
            return false;
        }
        // The destination might be the continuation cell of a wide grapheme
        // starting at x - 1.
        if let Some(index) = self.index(x, y)
            && self.cells[index].continuation
            && x > 0
            && let Some(prev) = self.index(x - 1, y)
            && self.cells[prev].width == 2
        {
            self.clear_grapheme_at(x - 1, y);
        }
        self.clear_grapheme_at(x, y);
        if width == 2 {
            self.clear_grapheme_at(x + 1, y);
        }
        let Some(index) = self.index(x, y) else {
            return false;
        };
        self.cells[index] = Cell {
            grapheme: grapheme.to_owned(),
            style,
            width: width as u8,
            continuation: false,
        };
        if width == 2
            && let Some(next) = self.index(x + 1, y)
        {
            self.cells[next] = Cell::continuation(style);
        }
        true
    }

    /// Writes sanitized local text at `(x, y)`, limited to `max_width` cells.
    /// Returns the number of cells used.
    pub fn put_text(
        &mut self,
        x: u16,
        y: u16,
        text: &str,
        style: CellStyle,
        max_width: usize,
    ) -> usize {
        let sanitized = sanitize(text);
        let mut used = 0usize;
        for grapheme in sanitized.graphemes(true) {
            let width = grapheme_width(grapheme);
            if width == 0 {
                continue;
            }
            if used + width > max_width {
                break;
            }
            let Some(cell_x) = x.checked_add(u16::try_from(used).unwrap_or(u16::MAX)) else {
                break;
            };
            if !self.set_cell(cell_x, y, grapheme, style) {
                break;
            }
            used += width;
        }
        used
    }

    /// Fills a rectangle with blank cells (and the given style).
    pub fn clear_rect(&mut self, area: Rect, style: CellStyle) {
        for y in area.y..area.bottom().min(self.height) {
            for x in area.x..area.right().min(self.width) {
                if let Some(cell) = self.cell_mut(x, y) {
                    *cell = Cell::blank(style);
                }
            }
        }
    }

    /// Returns a stable text representation of one row for snapshots and
    /// assertions. Continuation cells are skipped; blank cells are spaces.
    pub fn row_text(&self, y: u16) -> String {
        let mut row = String::new();
        if y >= self.height {
            return row;
        }
        for x in 0..self.width {
            if let Some(cell) = self.cell(x, y) {
                if cell.continuation {
                    continue;
                }
                if cell.grapheme.is_empty() {
                    row.push(' ');
                } else {
                    row.push_str(&cell.grapheme);
                }
            }
        }
        row
    }

    /// Returns all rows as stable text.
    pub fn rows(&self) -> Vec<String> {
        (0..self.height).map(|y| self.row_text(y)).collect()
    }

    /// Returns rows that differ from a previous grid.
    pub fn diff_rows(&self, previous: &CellGrid) -> Vec<u16> {
        if self.width != previous.width || self.height != previous.height {
            return (0..self.height).collect();
        }
        let width = usize::from(self.width);
        let mut rows = Vec::new();
        for y in 0..usize::from(self.height) {
            let start = y * width;
            let end = start + width;
            if self.cells[start..end] != previous.cells[start..end] {
                rows.push(y as u16);
            }
        }
        rows
    }

    /// Returns whether a cell row contains any control character (diagnostic
    /// assertion used by display-safety tests).
    pub fn row_has_control(&self, y: u16) -> bool {
        if y >= self.height {
            return false;
        }
        (0..self.width).any(|x| {
            self.cell(x, y)
                .is_some_and(|cell| cell.grapheme.chars().any(char::is_control))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::CellStyle;

    #[test]
    fn wide_graphemes_occupy_two_cells_and_mark_a_continuation() {
        let mut grid = CellGrid::new(6, 1);
        assert!(grid.set_cell(0, 0, "中", CellStyle::default()));
        let first = grid.cell(0, 0).unwrap();
        let second = grid.cell(1, 0).unwrap();
        assert_eq!(first.width, 2);
        assert!(!first.continuation);
        assert!(second.continuation);
        assert_eq!(second.width, 0);
    }

    #[test]
    fn overwriting_half_of_a_wide_grapheme_clears_the_other_half() {
        let mut grid = CellGrid::new(4, 1);
        assert!(grid.set_cell(0, 0, "中", CellStyle::default()));
        assert!(grid.set_cell(1, 0, "a", CellStyle::default()));
        assert!(grid.cell(0, 0).unwrap().is_blank());
        assert_eq!(grid.cell(1, 0).unwrap().grapheme, "a");
        assert!(grid.set_cell(1, 0, "あ", CellStyle::default()));
        assert!(grid.set_cell(2, 0, "b", CellStyle::default()));
        assert!(grid.cell(3, 0).unwrap().is_blank());
    }

    #[test]
    fn text_writes_stop_at_the_width_limit_and_never_overflow() {
        let mut grid = CellGrid::new(6, 1);
        let used = grid.put_text(1, 0, "中文abc", CellStyle::default(), 5);
        assert_eq!(used, 5);
        assert_eq!(grid.cell(1, 0).unwrap().grapheme, "中");
        assert_eq!(grid.cell(3, 0).unwrap().grapheme, "文");
        assert_eq!(grid.cell(5, 0).unwrap().grapheme, "a");
        assert!(!grid.set_cell(5, 0, "中", CellStyle::default()));
        assert_eq!(grid.cell(5, 0).unwrap().grapheme, "a");
    }

    #[test]
    fn put_text_sanitizes_controls_before_placing_graphemes() {
        let mut grid = CellGrid::new(10, 1);
        grid.put_text(0, 0, "a\u{1b}b\u{7f}c", CellStyle::default(), 10);
        assert!(!grid.row_has_control(0));
        assert_eq!(grid.row_text(0), "a\u{FFFD}b\u{FFFD}c     ");
    }

    #[test]
    fn row_diff_reports_only_changed_rows() {
        let mut before = CellGrid::new(4, 3);
        let mut after = before.clone();
        assert!(after.diff_rows(&before).is_empty());
        after.put_text(0, 1, "x", CellStyle::default(), 4);
        assert_eq!(after.diff_rows(&before), vec![1]);
        let resized = CellGrid::new(5, 3);
        assert_eq!(before.diff_rows(&resized).len(), 3);
        before.clear_rect(Rect::new(0, 0, 4, 3), CellStyle::default());
    }
}
