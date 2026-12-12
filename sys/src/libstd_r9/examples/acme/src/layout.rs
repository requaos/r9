//! acme's column and stacked-window layout: proportional splits, tag and
//! body rectangles, drag-resize and focus, with `r9-draw` frames laying out
//! body text.

use r9_draw::frame::Frame;
use r9_draw::geom::{Point, Rectangle, ZR};

/// A window identifier.
pub type WinId = u32;
/// A column identifier.
pub type ColId = u32;

/// The height of a window's tag line.
pub const TAG_HEIGHT: i32 = 20;
/// The gap between columns.
pub const COL_GAP: i32 = 2;
/// The cell width used by the text frame.
pub const FONT_WIDTH: i32 = 8;
/// The line height used by the text frame.
pub const LINE_HEIGHT: i32 = 16;
/// The narrowest column.
pub const MIN_COL_W: i32 = 64;
/// The shortest pane, tag included.
pub const MIN_PANE_H: i32 = TAG_HEIGHT + LINE_HEIGHT;

/// One window's geometry and text frame.
#[derive(Clone, Debug)]
pub struct PaneLayout {
    /// The window id.
    pub id: WinId,
    /// The tag line text.
    pub tag: String,
    /// The vertical share of the column.
    pub weight: f64,
    /// The text frame over the body rectangle.
    pub frame: Frame,
    /// The tag rectangle.
    pub tag_rect: Rectangle,
    /// The body rectangle.
    pub body_rect: Rectangle,
    /// First visible line, for scrolling.
    pub scroll_line: usize,
}

/// One column of stacked windows.
#[derive(Clone, Debug)]
pub struct ColumnLayout {
    /// The column id.
    pub id: ColId,
    /// The horizontal share of the screen.
    pub weight: f64,
    /// The column rectangle.
    pub rect: Rectangle,
    /// Top-to-bottom panes.
    pub panes: Vec<PaneLayout>,
}

/// The whole acme layout.
#[derive(Clone, Debug)]
pub struct AcmeLayout {
    screen: Rectangle,
    columns: Vec<ColumnLayout>,
    focused: Option<WinId>,
    next_col: ColId,
}

impl AcmeLayout {
    /// An empty layout over `screen`.
    pub fn new(screen: Rectangle) -> Self {
        Self { screen: screen.canonical(), columns: Vec::new(), focused: None, next_col: 1 }
    }

    /// The screen rectangle.
    pub fn screen(&self) -> Rectangle {
        self.screen
    }

    /// The columns, left to right.
    pub fn columns(&self) -> &[ColumnLayout] {
        &self.columns
    }

    /// The focused window.
    pub fn focused(&self) -> Option<WinId> {
        self.focused
    }

    /// The number of columns.
    pub fn column_count(&self) -> usize {
        self.columns.len()
    }

    /// The number of panes.
    pub fn pane_count(&self) -> usize {
        self.columns.iter().map(|column| column.panes.len()).sum()
    }

    /// Add an empty column and return its id.
    pub fn add_column(&mut self) -> ColId {
        let id = self.next_col;
        self.next_col += 1;
        self.columns.push(ColumnLayout { id, weight: 1.0, rect: ZR, panes: Vec::new() });
        self.relayout();
        id
    }

    /// The column that should receive a new window: the focused pane's, or
    /// the first, or a new one.
    pub fn default_column(&mut self) -> ColId {
        if let Some(id) = self.focused
            && let Some(column) = self.column_of(id)
        {
            return column.id;
        }
        if let Some(column) = self.columns.first() {
            return column.id;
        }
        self.add_column()
    }

    /// Add a pane to a column.
    pub fn add_pane(
        &mut self,
        col: ColId,
        id: WinId,
        tag: impl Into<String>,
        text: &str,
    ) -> Option<WinId> {
        let column = self.columns.iter_mut().find(|column| column.id == col)?;
        let mut frame = Frame::new(ZR, LINE_HEIGHT, FONT_WIDTH);
        frame.insert(text, 0);
        column.panes.push(PaneLayout {
            id,
            tag: tag.into(),
            weight: 1.0,
            frame,
            tag_rect: ZR,
            body_rect: ZR,
            scroll_line: 0,
        });
        self.focused = Some(id);
        self.relayout();
        Some(id)
    }

    /// Add a pane to the focused (or first) column.
    pub fn new_pane(&mut self, id: WinId, tag: impl Into<String>, text: &str) -> WinId {
        let col = self.default_column();
        let _ = self.add_pane(col, id, tag, text);
        id
    }

    /// Remove a pane, and its column when that was the last pane.
    pub fn remove_pane(&mut self, id: WinId) -> bool {
        for index in 0..self.columns.len() {
            let position = self.columns[index].panes.iter().position(|pane| pane.id == id);
            if let Some(position) = position {
                self.columns[index].panes.remove(position);
                if self.columns[index].panes.is_empty() {
                    self.columns.remove(index);
                }
                if self.focused == Some(id) {
                    self.focused = self
                        .columns
                        .iter()
                        .flat_map(|column| column.panes.iter().map(|pane| pane.id))
                        .next_back();
                }
                self.relayout();
                return true;
            }
        }
        false
    }

    /// The column holding a pane.
    pub fn column_of(&self, id: WinId) -> Option<&ColumnLayout> {
        self.columns.iter().find(|column| column.panes.iter().any(|pane| pane.id == id))
    }

    /// One pane.
    pub fn pane(&self, id: WinId) -> Option<&PaneLayout> {
        self.columns.iter().flat_map(|column| column.panes.iter()).find(|pane| pane.id == id)
    }

    /// One pane, mutably.
    pub fn pane_mut(&mut self, id: WinId) -> Option<&mut PaneLayout> {
        self.columns
            .iter_mut()
            .flat_map(|column| column.panes.iter_mut())
            .find(|pane| pane.id == id)
    }

    /// Make a pane current.
    pub fn focus(&mut self, id: WinId) -> bool {
        if self.pane(id).is_some() {
            self.focused = Some(id);
            true
        } else {
            false
        }
    }

    /// Replace a pane's body text and frame.
    pub fn set_pane_text(&mut self, id: WinId, text: &str) -> bool {
        let Some(pane) = self.pane_mut(id) else { return false };
        pane.frame.clear();
        pane.frame.insert(text, 0);
        true
    }

    /// Insert text at a rune offset in a pane.
    pub fn insert_pane_text(&mut self, id: WinId, at: usize, text: &str) -> bool {
        let Some(pane) = self.pane_mut(id) else { return false };
        pane.frame.insert(text, at);
        true
    }

    /// Delete a rune range from a pane.
    pub fn delete_pane_text(&mut self, id: WinId, start: usize, end: usize) -> bool {
        let Some(pane) = self.pane_mut(id) else { return false };
        pane.frame.delete(start, end);
        true
    }

    /// A pane's frame text.
    pub fn pane_text(&self, id: WinId) -> Option<String> {
        self.pane(id).map(|pane| pane.frame.text())
    }

    /// The tag text of a pane.
    pub fn set_pane_tag(&mut self, id: WinId, tag: impl Into<String>) -> bool {
        let Some(pane) = self.pane_mut(id) else { return false };
        pane.tag = tag.into();
        true
    }

    /// The pane under a point, tag or body.
    pub fn pane_at(&self, point: Point) -> Option<WinId> {
        self.columns
            .iter()
            .rev()
            .flat_map(|column| column.panes.iter().rev())
            .find(|pane| pane.tag_rect.contains(point) || pane.body_rect.contains(point))
            .map(|pane| pane.id)
    }

    /// The column under an x coordinate.
    pub fn column_at_x(&self, x: i32) -> Option<ColId> {
        self.columns
            .iter()
            .find(|column| x >= column.rect.min.x && x < column.rect.max.x)
            .map(|column| column.id)
    }

    /// Move the pane at a point into focus.
    pub fn focus_at(&mut self, point: Point) -> Option<WinId> {
        let id = self.pane_at(point)?;
        self.focus(id);
        Some(id)
    }

    /// Change the screen and lay out again.
    pub fn set_screen(&mut self, screen: Rectangle) {
        self.screen = screen.canonical();
        self.relayout();
    }

    /// Lay out columns and panes from their weights.
    pub fn relayout(&mut self) {
        let screen = self.screen;
        let count = self.columns.len();
        if count == 0 || screen.is_empty() {
            return;
        }
        let gaps = COL_GAP.saturating_mul(count.saturating_sub(1) as i32);
        let usable = (screen.dx() - gaps).max(count as i32);
        let total_weight: f64 =
            self.columns.iter().map(|column| column.weight.max(0.01)).sum::<f64>().max(0.01);
        let mut x = screen.min.x;
        for index in 0..count {
            let remaining_columns = count - index - 1;
            let width = if remaining_columns == 0 {
                (screen.max.x - x).max(1)
            } else {
                let share = self.columns[index].weight.max(0.01) / total_weight;
                let raw = (usable as f64 * share).round() as i32;
                let max_width =
                    (screen.max.x - x - remaining_columns as i32 * MIN_COL_W).max(MIN_COL_W);
                raw.clamp(MIN_COL_W, max_width)
            };
            let rect = Rectangle::from_coords(x, screen.min.y, x + width, screen.max.y);
            self.columns[index].rect = rect;
            self.layout_panes(index);
            x += width + COL_GAP;
        }
    }

    fn layout_panes(&mut self, column_index: usize) {
        let rect = self.columns[column_index].rect;
        let panes = &mut self.columns[column_index].panes;
        let count = panes.len();
        if count == 0 {
            return;
        }
        let total: f64 = panes.iter().map(|pane| pane.weight.max(0.01)).sum::<f64>().max(0.01);
        let mut y = rect.min.y;
        for (index, pane) in panes.iter_mut().enumerate() {
            let remaining = count - index - 1;
            let height = if remaining == 0 {
                (rect.max.y - y).max(TAG_HEIGHT + 1)
            } else {
                let share = pane.weight.max(0.01) / total;
                let raw = (rect.dy() as f64 * share).round() as i32;
                let max_height = (rect.max.y - y - remaining as i32 * MIN_PANE_H).max(MIN_PANE_H);
                raw.clamp(MIN_PANE_H, max_height)
            };
            let tag =
                Rectangle::from_coords(rect.min.x, y, rect.max.x, (y + TAG_HEIGHT).min(y + height));
            let body = Rectangle::from_coords(rect.min.x, tag.max.y, rect.max.x, y + height);
            pane.tag_rect = tag;
            pane.body_rect = body;
            pane.frame.resize(body);
            y += height;
        }
    }

    /// Drag the boundary between column `index` and the one after it to
    /// screen x `x`.
    pub fn drag_column_boundary(&mut self, index: usize, x: i32) -> bool {
        if index + 1 >= self.columns.len() {
            return false;
        }
        let screen = self.screen;
        let left_old: f64 = self.columns[..=index].iter().map(|c| c.weight.max(0.01)).sum();
        let right_old: f64 = self.columns[index + 1..].iter().map(|c| c.weight.max(0.01)).sum();
        if left_old <= 0.0 || right_old <= 0.0 {
            return false;
        }
        let gaps = COL_GAP * index as i32;
        let usable = (screen.dx() - COL_GAP * (self.columns.len() as i32 - 1)).max(1);
        let target = (x - screen.min.x - gaps).clamp(
            MIN_COL_W * (index as i32 + 1),
            usable - MIN_COL_W * (self.columns.len() - index - 1) as i32,
        );
        let factor_left = target as f64 / left_old;
        let factor_right = (usable - target) as f64 / right_old;
        for column in &mut self.columns[..=index] {
            column.weight = (column.weight.max(0.01) * factor_left).max(0.01);
        }
        for column in &mut self.columns[index + 1..] {
            column.weight = (column.weight.max(0.01) * factor_right).max(0.01);
        }
        self.relayout();
        true
    }

    /// Drag the boundary below pane `pane_index` in a column to screen y
    /// `y`.
    pub fn drag_pane_boundary(&mut self, column_index: usize, pane_index: usize, y: i32) -> bool {
        let Some(column) = self.columns.get_mut(column_index) else { return false };
        if pane_index + 1 >= column.panes.len() {
            return false;
        }
        let top = column.rect.min.y;
        let height = column.rect.dy();
        let old_top: f64 = column.panes[..=pane_index].iter().map(|p| p.weight.max(0.01)).sum();
        let old_bottom: f64 =
            column.panes[pane_index + 1..].iter().map(|p| p.weight.max(0.01)).sum();
        if old_top <= 0.0 || old_bottom <= 0.0 {
            return false;
        }
        let target = (y - top).clamp(
            MIN_PANE_H * (pane_index as i32 + 1),
            height - MIN_PANE_H * (column.panes.len() - pane_index - 1) as i32,
        );
        let factor_top = target as f64 / old_top;
        let factor_bottom = (height - target) as f64 / old_bottom;
        for pane in &mut column.panes[..=pane_index] {
            pane.weight = (pane.weight.max(0.01) * factor_top).max(0.01);
        }
        for pane in &mut column.panes[pane_index + 1..] {
            pane.weight = (pane.weight.max(0.01) * factor_bottom).max(0.01);
        }
        self.layout_panes(column_index);
        true
    }

    /// The visible line count of a pane's body.
    pub fn visible_lines(&self, id: WinId) -> usize {
        self.pane(id).map(|pane| (pane.body_rect.dy().max(1) / LINE_HEIGHT) as usize).unwrap_or(0)
    }

    /// The first visible line of a pane.
    pub fn scroll_to(&mut self, id: WinId, line: usize) -> bool {
        let Some(pane) = self.pane_mut(id) else { return false };
        let lines = pane.frame.line_count();
        pane.scroll_line = line.min(lines.saturating_sub(1));
        true
    }
}
