//! acme's row, columns and stacked windows laid out as Harvey's `rows.c`,
//! `cols.c` and `wind.c` do: a row tag, a tag per column, and per window a
//! tag over a body, every text with a scroll strip at its left; `r9-draw`
//! frames lay out the text.

use r9_draw::frame::{FrBoxKind, Frame};
use r9_draw::geom::{Point, Rectangle, ZR};

use crate::addr::RuneRange;

/// A window identifier.
pub type WinId = u32;
/// A column identifier.
pub type ColId = u32;

/// The builtin face's cell width.
pub const FONT_WIDTH: i32 = 12;
/// The builtin face's line height.
pub const LINE_HEIGHT: i32 = 16;
/// The height of a one-line tag with the builtin face.
pub const TAG_HEIGHT: i32 = LINE_HEIGHT;
/// Harvey's `Border`: the black line between rows, columns and windows.
pub const BORDER: i32 = 2;
/// The gap between columns.
pub const COL_GAP: i32 = BORDER;
/// Harvey's `Scrollwid`.
pub const SCROLL_WID: i32 = 12;
/// Harvey's `Scrollgap`.
pub const SCROLL_GAP: i32 = 4;
/// The narrowest column.
pub const MIN_COL_W: i32 = 64;
/// The shortest window with the builtin face: border, tag, rule and one line.
pub const MIN_PANE_H: i32 = BORDER + TAG_HEIGHT + 1 + LINE_HEIGHT;

/// The row tag's default text (Harvey `rowinit`).
pub const ROW_TAG: &str = "Newcol Kill Putall Dump Exit ";
/// A column tag's default text (Harvey `colinit`).
pub const COL_TAG: &str = "New Cut Paste Snarf Sort Zerox Delcol ";

/// One of acme's texts.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum TextId {
    RowTag,
    ColTag(ColId),
    Tag(WinId),
    Body(WinId),
}

impl TextId {
    /// The window a tag or body belongs to.
    pub fn window(self) -> Option<WinId> {
        match self {
            Self::Tag(id) | Self::Body(id) => Some(id),
            _ => None,
        }
    }

    pub fn is_body(self) -> bool {
        matches!(self, Self::Body(_))
    }
}

/// One window's geometry and body frame.
#[derive(Clone, Debug)]
pub struct PaneLayout {
    /// The window id.
    pub id: WinId,
    /// The tag line text.
    pub tag: String,
    /// The vertical share of the column.
    pub weight: f64,
    /// The text frame over [`PaneLayout::body_rect`].
    pub frame: Frame,
    /// The whole window, tag to body.
    pub rect: Rectangle,
    /// The tag, its scroll strip included.
    pub tag_rect: Rectangle,
    /// Where the tag's text goes.
    pub tag_text: Rectangle,
    /// The body, its scroll bar included.
    pub body_all: Rectangle,
    /// The scroll bar.
    pub scroll_rect: Rectangle,
    /// Where the body's text goes.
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
    /// The column tag text and its selection.
    pub tag: String,
    pub tag_sel: RuneRange,
    /// The column tag, its button included.
    pub tag_rect: Rectangle,
    /// Where the column tag's text goes.
    pub tag_text: Rectangle,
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
    cell_w: i32,
    line_h: i32,
    /// The row tag text and its selection.
    pub row_tag: String,
    pub row_sel: RuneRange,
    row_rect: Rectangle,
    row_text: Rectangle,
    /// The text typing goes to.
    pub typing: Option<TextId>,
}

fn text_rect(all: Rectangle) -> Rectangle {
    Rectangle::from_coords(
        (all.min.x + SCROLL_WID + SCROLL_GAP).min(all.max.x),
        all.min.y,
        all.max.x,
        all.max.y,
    )
}

impl AcmeLayout {
    /// An empty layout over `screen`.
    pub fn new(screen: Rectangle) -> Self {
        let mut layout = Self {
            screen: screen.canonical(),
            columns: Vec::new(),
            focused: None,
            next_col: 1,
            cell_w: FONT_WIDTH,
            line_h: LINE_HEIGHT,
            row_tag: ROW_TAG.into(),
            row_sel: RuneRange::caret(ROW_TAG.chars().count()),
            row_rect: ZR,
            row_text: ZR,
            typing: None,
        };
        layout.relayout();
        layout
    }

    /// The screen rectangle.
    pub fn screen(&self) -> Rectangle {
        self.screen
    }

    /// The font cell width and line height text is laid out with.
    pub fn metrics(&self) -> (i32, i32) {
        (self.cell_w, self.line_h)
    }

    /// Lay out again for a face with cells `cell_w` × `line_h`.
    pub fn set_metrics(&mut self, cell_w: i32, line_h: i32) {
        self.cell_w = cell_w.max(1);
        self.line_h = line_h.max(1);
        for pane in self.columns.iter_mut().flat_map(|c| c.panes.iter_mut()) {
            let text = pane.frame.text();
            pane.frame = Frame::new(ZR, self.line_h, self.cell_w);
            pane.frame.insert(&text, 0);
        }
        self.relayout();
    }

    /// The row tag, its scroll strip included.
    pub fn row_tag_rect(&self) -> Rectangle {
        self.row_rect
    }

    /// The columns, left to right.
    pub fn columns(&self) -> &[ColumnLayout] {
        &self.columns
    }

    /// One column, by id.
    pub fn column(&self, id: ColId) -> Option<&ColumnLayout> {
        self.columns.iter().find(|column| column.id == id)
    }

    pub fn column_mut(&mut self, id: ColId) -> Option<&mut ColumnLayout> {
        self.columns.iter_mut().find(|column| column.id == id)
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

    /// Add an empty column at the right and return its id.
    pub fn add_column(&mut self) -> ColId {
        let id = self.next_col;
        self.next_col += 1;
        self.columns.push(ColumnLayout {
            id,
            weight: 1.0,
            rect: ZR,
            tag: COL_TAG.into(),
            tag_sel: RuneRange::caret(COL_TAG.chars().count()),
            tag_rect: ZR,
            tag_text: ZR,
            panes: Vec::new(),
        });
        self.relayout();
        id
    }

    /// Remove a column and its panes.
    pub fn remove_column(&mut self, id: ColId) -> Vec<WinId> {
        let Some(index) = self.columns.iter().position(|column| column.id == id) else {
            return Vec::new();
        };
        let column = self.columns.remove(index);
        let gone: Vec<WinId> = column.panes.iter().map(|pane| pane.id).collect();
        if self.focused.is_some_and(|id| gone.contains(&id)) {
            self.focused = self.last_pane();
        }
        self.relayout();
        gone
    }

    fn last_pane(&self) -> Option<WinId> {
        self.columns.iter().flat_map(|column| column.panes.iter().map(|pane| pane.id)).next_back()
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
        let (line_h, cell_w) = (self.line_h, self.cell_w);
        let column = self.columns.iter_mut().find(|column| column.id == col)?;
        let mut frame = Frame::new(ZR, line_h, cell_w);
        frame.insert(text, 0);
        column.panes.push(PaneLayout {
            id,
            tag: tag.into(),
            weight: 1.0,
            frame,
            rect: ZR,
            tag_rect: ZR,
            tag_text: ZR,
            body_all: ZR,
            scroll_rect: ZR,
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
                    self.focused = self.last_pane();
                }
                if self.typing.and_then(TextId::window) == Some(id) {
                    self.typing = None;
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
        let last = pane.frame.line_count().saturating_sub(1);
        pane.scroll_line = pane.scroll_line.min(last);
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
            .flat_map(|column| column.panes.iter())
            .find(|pane| pane.rect.contains(point))
            .map(|pane| pane.id)
    }

    /// The text under a point, scroll strips included.
    pub fn text_at(&self, point: Point) -> Option<TextId> {
        if self.row_rect.contains(point) {
            return Some(TextId::RowTag);
        }
        for column in &self.columns {
            if column.tag_rect.contains(point) {
                return Some(TextId::ColTag(column.id));
            }
            for pane in &column.panes {
                if pane.tag_rect.contains(point) {
                    return Some(TextId::Tag(pane.id));
                }
                if pane.body_all.contains(point) {
                    return Some(TextId::Body(pane.id));
                }
            }
        }
        None
    }

    /// Where a text's characters go.
    pub fn text_rect(&self, text: TextId) -> Option<Rectangle> {
        match text {
            TextId::RowTag => Some(self.row_text),
            TextId::ColTag(col) => self.column(col).map(|column| column.tag_text),
            TextId::Tag(id) => self.pane(id).map(|pane| pane.tag_text),
            TextId::Body(id) => self.pane(id).map(|pane| pane.body_rect),
        }
    }

    /// A frame laid out over a text's rectangle: the body's own, or a tag's.
    pub fn frame(&self, text: TextId) -> Option<Frame> {
        let tag = |rect: Rectangle, s: &str| {
            let mut frame = Frame::new(rect, self.line_h, self.cell_w);
            frame.insert(s, 0);
            frame
        };
        match text {
            TextId::RowTag => Some(tag(self.row_text, &self.row_tag)),
            TextId::ColTag(col) => self.column(col).map(|c| tag(c.tag_text, &c.tag)),
            TextId::Tag(id) => self.pane(id).map(|p| tag(p.tag_text, &p.tag)),
            TextId::Body(id) => self.pane(id).map(|p| p.frame.clone()),
        }
    }

    /// The first visible line of a text.
    pub fn origin_line(&self, text: TextId) -> usize {
        match text {
            TextId::Body(id) => self.pane(id).map_or(0, |pane| pane.scroll_line),
            _ => 0,
        }
    }

    /// `frcharofpt`: the rune boundary nearest `point` in a text.
    pub fn char_of_pt(&self, text: TextId, point: Point) -> Option<usize> {
        let frame = self.frame(text)?;
        let rect = self.text_rect(text)?;
        let rows = self.rows_of(text);
        let row = ((point.y - rect.min.y).max(0) / self.line_h).min(rows.saturating_sub(1) as i32);
        let shift = (self.origin_line(text) as i32 + row) * self.line_h;
        let x = point.x.clamp(rect.min.x, rect.max.x);
        Some(frame.charofpt(Point::new(x, rect.min.y + shift)))
    }

    /// `frptofchar`: the top-left of rune `q` on screen, when it is visible.
    pub fn pt_of_char(&self, text: TextId, q: usize) -> Option<Point> {
        let frame = self.frame(text)?;
        let rect = self.text_rect(text)?;
        let mut p = frame.ptofchar(q);
        if q >= frame.nchars && frame.boxes.last().is_some_and(|b| b.kind == FrBoxKind::Newline) {
            p = Point::new(rect.min.x, rect.min.y + frame.line_count() as i32 * self.line_h);
        }
        let row = (p.y - rect.min.y) / self.line_h - self.origin_line(text) as i32;
        (row >= 0 && (row as usize) < self.rows_of(text))
            .then(|| Point::new(p.x, rect.min.y + row * self.line_h))
    }

    /// How many whole lines a text shows.
    pub fn rows_of(&self, text: TextId) -> usize {
        self.text_rect(text).map_or(0, |rect| (rect.dy().max(0) / self.line_h) as usize)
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

    fn columns_top(&self) -> i32 {
        (self.row_rect.max.y + BORDER).min(self.screen.max.y)
    }

    /// Lay out the row tag, then columns and panes from their weights.
    pub fn relayout(&mut self) {
        let screen = self.screen;
        self.row_rect = Rectangle::from_coords(
            screen.min.x,
            screen.min.y,
            screen.max.x,
            (screen.min.y + self.line_h).min(screen.max.y),
        );
        self.row_text = text_rect(self.row_rect);
        let count = self.columns.len();
        if count == 0 || screen.is_empty() {
            return;
        }
        let top = self.columns_top();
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
            let rect = Rectangle::from_coords(x, top, x + width, screen.max.y);
            let column = &mut self.columns[index];
            column.rect = rect;
            column.tag_rect = Rectangle::from_coords(
                rect.min.x,
                rect.min.y,
                rect.max.x,
                (rect.min.y + self.line_h).min(rect.max.y),
            );
            column.tag_text = text_rect(column.tag_rect);
            self.layout_panes(index);
            x += width + COL_GAP;
        }
    }

    fn min_pane_h(&self) -> i32 {
        BORDER + 2 * self.line_h + 1
    }

    // Below the column tag's border; each slot starts with its own border.
    fn pane_area(&self, column_index: usize) -> Rectangle {
        let column = &self.columns[column_index];
        let top = (column.tag_rect.max.y).min(column.rect.max.y);
        Rectangle::from_coords(column.rect.min.x, top, column.rect.max.x, column.rect.max.y)
    }

    fn layout_panes(&mut self, column_index: usize) {
        let area = self.pane_area(column_index);
        let (line_h, min_h) = (self.line_h, self.min_pane_h());
        let panes = &mut self.columns[column_index].panes;
        let count = panes.len();
        if count == 0 {
            return;
        }
        let total: f64 = panes.iter().map(|pane| pane.weight.max(0.01)).sum::<f64>().max(0.01);
        let mut y = area.min.y;
        for (index, pane) in panes.iter_mut().enumerate() {
            let remaining = count - index - 1;
            let height = if remaining == 0 {
                (area.max.y - y).max(0)
            } else {
                let share = pane.weight.max(0.01) / total;
                let raw = (area.dy() as f64 * share).round() as i32;
                let max_height = (area.max.y - y - remaining as i32 * min_h).max(min_h);
                raw.clamp(min_h, max_height)
            };
            let bottom = (y + height).min(area.max.y);
            let top = (y + BORDER).min(bottom);
            let tag =
                Rectangle::from_coords(area.min.x, top, area.max.x, (top + line_h).min(bottom));
            let rule = if tag.max.y + 1 + line_h <= bottom { 1 } else { 0 };
            let body = Rectangle::from_coords(area.min.x, tag.max.y + rule, area.max.x, bottom);
            pane.rect = Rectangle::from_coords(area.min.x, top, area.max.x, bottom);
            pane.tag_rect = tag;
            pane.tag_text = text_rect(tag);
            pane.body_all = body;
            pane.scroll_rect = Rectangle::from_coords(
                body.min.x,
                body.min.y,
                (body.min.x + SCROLL_WID).min(body.max.x),
                body.max.y,
            );
            pane.body_rect = text_rect(body);
            pane.frame.resize(pane.body_rect);
            y = bottom;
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
        if column_index >= self.columns.len() {
            return false;
        }
        let area = self.pane_area(column_index);
        let min_h = self.min_pane_h();
        let column = &mut self.columns[column_index];
        if pane_index + 1 >= column.panes.len() {
            return false;
        }
        let old_top: f64 = column.panes[..=pane_index].iter().map(|p| p.weight.max(0.01)).sum();
        let old_bottom: f64 =
            column.panes[pane_index + 1..].iter().map(|p| p.weight.max(0.01)).sum();
        if old_top <= 0.0 || old_bottom <= 0.0 {
            return false;
        }
        let target = (y - area.min.y).clamp(
            min_h * (pane_index as i32 + 1),
            area.dy() - min_h * (column.panes.len() - pane_index - 1) as i32,
        );
        let factor_top = target as f64 / old_top;
        let factor_bottom = (area.dy() - target) as f64 / old_bottom;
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
        self.rows_of(TextId::Body(id))
    }

    /// The first visible line of a pane.
    pub fn scroll_to(&mut self, id: WinId, line: usize) -> bool {
        let Some(pane) = self.pane_mut(id) else { return false };
        let lines = pane.frame.line_count();
        pane.scroll_line = line.min(lines.saturating_sub(1));
        true
    }

    /// Scroll so that rune `q` of a body is visible.
    pub fn show(&mut self, id: WinId, q: usize) {
        let rows = self.visible_lines(id).max(1);
        let Some(pane) = self.pane_mut(id) else { return };
        let line_h = pane.frame.line_height.max(1);
        let line = ((pane.frame.ptofchar(q).y - pane.body_rect.min.y) / line_h).max(0) as usize;
        if line < pane.scroll_line || line >= pane.scroll_line + rows {
            pane.scroll_line = line.saturating_sub(rows / 3);
        }
    }
}
