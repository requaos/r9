//! The single shell console geometry (design §6 "Font"): cell grid inside the
//! text bounds, wrapping of transcript and input, caret, point → text hit
//! mapping, paging, scroll clamping and the scroll thumb.  Pure; recompute it
//! whenever the text bounds or the [`CellMetrics`] change.

use std::ops::Range;

use r9_draw::geom::{Point, Rectangle};

use crate::shellfont::CellMetrics;

const CARET_W: i32 = 2;
const MIN_THUMB: usize = 8;

/// A byte offset within logical line `line` (history lines first, then the active line).
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct TextPos {
    pub line: usize,
    pub offset: usize,
}

/// A wrapped-row cell position; `col` may equal `cols` at the end of a full row.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Caret {
    pub row: usize,
    pub col: usize,
}

/// One visual row: `text` is `line[start..start + text.len()]`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VisualRow {
    pub line: usize,
    pub start: usize,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct WrappedText {
    pub rows: Vec<VisualRow>,
    pub caret: Caret,
}

impl WrappedText {
    pub fn len(&self) -> usize {
        self.rows.len()
    }

    pub fn is_empty(&self) -> bool {
        self.rows.is_empty()
    }

    /// The cell holding `pos`; a boundary between rows belongs to the later row.
    pub fn locate(&self, pos: TextPos) -> Caret {
        let Some(row) = self
            .rows
            .iter()
            .rposition(|r| r.line == pos.line && r.start <= pos.offset)
            .or_else(|| self.rows.iter().position(|r| r.line >= pos.line))
            .or(self.rows.len().checked_sub(1))
        else {
            return Caret::default();
        };
        let r = &self.rows[row];
        let rel = if r.line == pos.line { pos.offset.saturating_sub(r.start) } else { 0 };
        let col = r.text.char_indices().take_while(|&(at, _)| at < rel).count();
        Caret { row, col }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct ConsoleLayout {
    pub bounds: Rectangle,
    /// Top-left of the first cell (bounds inset by padding).
    pub origin: Point,
    pub cell_width: i32,
    pub glyph_height: i32,
    pub pitch: i32,
    pub cols: usize,
    pub rows: usize,
}

impl ConsoleLayout {
    pub fn new(bounds: Rectangle, cell: CellMetrics) -> Self {
        let cell_width = cell.width.max(1);
        let pitch = cell.pitch().max(1);
        let pad = cell.padding.max(0);
        let usable_w = bounds.dx().max(0).saturating_sub(2 * pad).max(0);
        let usable_h = bounds.dy().max(0).saturating_sub(2 * pad).max(0);
        Self {
            bounds,
            origin: Point::new(bounds.min.x.saturating_add(pad), bounds.min.y.saturating_add(pad)),
            cell_width,
            glyph_height: cell.height.max(1),
            pitch,
            cols: (usable_w / cell_width).max(1) as usize,
            rows: (usable_h / pitch).max(1) as usize,
        }
    }

    /// Rows moved by a page scroll: `max(1, rows − 1)`.
    pub fn page(&self) -> usize {
        self.rows.saturating_sub(1).max(1)
    }

    /// Wrap history lines and the active line (prompt/partial plus editor text);
    /// `caret_chars` is the caret's char index within `active`.
    pub fn wrap<'a, I>(&self, history: I, active: &str, caret_chars: usize) -> WrappedText
    where
        I: IntoIterator<Item = &'a str>,
    {
        let mut rows = Vec::new();
        let mut line = 0;
        for text in history {
            self.wrap_line(line, text, &mut rows);
            line += 1;
        }
        self.wrap_line(line, active, &mut rows);
        let offset = active.char_indices().nth(caret_chars).map_or(active.len(), |(at, _)| at);
        let mut wrapped = WrappedText { rows, caret: Caret::default() };
        wrapped.caret = wrapped.locate(TextPos { line, offset });
        wrapped
    }

    fn wrap_line(&self, line: usize, text: &str, out: &mut Vec<VisualRow>) {
        let mut start = 0;
        let mut count = 0;
        for (at, _) in text.char_indices() {
            if count == self.cols {
                out.push(VisualRow { line, start, text: text[start..at].to_string() });
                start = at;
                count = 0;
            }
            count += 1;
        }
        out.push(VisualRow { line, start, text: text[start..].to_string() });
    }

    pub fn max_scroll(&self, total: usize) -> usize {
        total.saturating_sub(self.rows)
    }

    /// Rows scrolled back from the live bottom, clamped after any reflow.
    pub fn clamp_scroll(&self, total: usize, scrollback: usize) -> usize {
        scrollback.min(self.max_scroll(total))
    }

    /// Scroll by `older` rows (positive toward older text, negative toward live).
    pub fn scroll_by(&self, total: usize, scrollback: usize, older: i64) -> usize {
        let current = self.clamp_scroll(total, scrollback);
        let step = usize::try_from(older.unsigned_abs()).unwrap_or(usize::MAX);
        let next = if older >= 0 { current.saturating_add(step) } else { current.saturating_sub(step) };
        self.clamp_scroll(total, next)
    }

    pub fn top_row(&self, total: usize, scrollback: usize) -> usize {
        total.saturating_sub(self.rows + self.clamp_scroll(total, scrollback))
    }

    /// Wrapped rows on screen, top to bottom.
    pub fn visible(&self, total: usize, scrollback: usize) -> Range<usize> {
        let top = self.top_row(total, scrollback);
        top..total.min(top + self.rows)
    }

    /// Top-left of the `n`th visible row.
    pub fn row_origin(&self, n: usize) -> Point {
        let dy = (n as i64 * i64::from(self.pitch)).min(i64::from(i32::MAX)) as i32;
        Point::new(self.origin.x, self.origin.y.saturating_add(dy))
    }

    /// The text position nearest `pt`, clamped to the visible rows and row ends.
    pub fn hit(&self, text: &WrappedText, scrollback: usize, pt: Point) -> TextPos {
        let vis = self.visible(text.len(), scrollback);
        if vis.is_empty() {
            return TextPos::default();
        }
        let dy = i64::from(pt.y) - i64::from(self.origin.y);
        let n = dy.div_euclid(i64::from(self.pitch)).clamp(0, (vis.len() - 1) as i64) as usize;
        let row = &text.rows[vis.start + n];
        let dx = i64::from(pt.x) - i64::from(self.origin.x) + i64::from(self.cell_width / 2);
        let col = dx.div_euclid(i64::from(self.cell_width)).max(0) as usize;
        let rel = row.text.char_indices().nth(col).map_or(row.text.len(), |(at, _)| at);
        TextPos { line: row.line, offset: row.start + rel }
    }

    /// The caret bar, when its row is visible and it fits inside the bounds.
    pub fn caret_rect(&self, text: &WrappedText, scrollback: usize) -> Option<Rectangle> {
        let vis = self.visible(text.len(), scrollback);
        if !vis.contains(&text.caret.row) {
            return None;
        }
        let at = self.row_origin(text.caret.row - vis.start);
        let x = at.x.checked_add(i32::try_from(text.caret.col).ok()?.checked_mul(self.cell_width)?)?;
        let r = Rectangle::from_coords(x, at.y, x.checked_add(CARET_W)?, at.y.checked_add(self.glyph_height)?);
        (r.max.x <= self.bounds.max.x && r.max.y <= self.bounds.max.y).then_some(r)
    }

    /// Thumb inside scrollbar `sb`: length ∝ visible share (min 8 px), position ∝ top row.
    pub fn thumb(&self, sb: Rectangle, total: usize, scrollback: usize) -> Option<Rectangle> {
        if sb.dy() <= 4 {
            return None;
        }
        let span = sb.dy() as usize;
        let total = total.max(1);
        let thumb_h = (span * self.rows.min(total) / total).max(MIN_THUMB).min(span);
        let max = self.max_scroll(total);
        let top = self.top_row(total, scrollback);
        let y = sb.min.y + ((span - thumb_h) * top / max.max(1)) as i32;
        let x0 = sb.min.x + 2;
        Some(Rectangle::from_coords(x0, y, x0 + (sb.dx() - 4).max(1), y + thumb_h as i32))
    }
}
