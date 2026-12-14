//! The pure-Rust `libframe(2)` layout engine: boxes, line breaking,
//! selection, and point/character mapping.

use std::io;

use crate::color::Color;
use crate::geom::{Point, Rectangle};
use crate::image::Image;

/// Window background.
pub const BACK: usize = 0;
/// Selected-text background.
pub const HIGH: usize = 1;
/// Border stroke.
pub const BORD: usize = 2;
/// Primary text.
pub const TEXT: usize = 3;
/// Highlighted text.
pub const HTEXT: usize = 4;
/// The number of frame colors.
pub const NCOL: usize = 5;

/// The five `libframe` palette slots.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FrameColors {
    pub cols: [Color; NCOL],
}

impl Default for FrameColors {
    fn default() -> Self {
        Self {
            cols: [
                Color::WHITE,
                Color::ACCENT_BLUE,
                Color::DIVIDER_GREY,
                Color::BLACK,
                Color::BLACK,
            ],
        }
    }
}

/// What a [`FrBox`] holds.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FrBoxKind {
    /// A run of glyphs.
    Text(String),
    /// A tab stop.
    Tab { width: i32 },
    /// A hard line break.
    Newline,
}

/// One layout box: text, a tab stop, or a newline.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrBox {
    pub kind: FrBoxKind,
    pub width: i32,
    pub chars: usize,
}

impl FrBox {
    /// A text box measured with a fixed cell width.
    pub fn new_text(text: &str, font_width: i32) -> Self {
        let chars = text.chars().count();
        Self {
            kind: FrBoxKind::Text(text.to_string()),
            width: chars as i32 * font_width.max(1),
            chars,
        }
    }

    /// A tab box with an explicit width.
    pub fn new_tab(width: i32) -> Self {
        Self { kind: FrBoxKind::Tab { width }, width, chars: 1 }
    }

    /// A newline box.
    pub fn new_newline() -> Self {
        Self { kind: FrBoxKind::Newline, width: 0, chars: 1 }
    }

    /// The box's text, with tabs and newlines expanded to control bytes.
    pub fn text(&self) -> String {
        match &self.kind {
            FrBoxKind::Text(text) => text.clone(),
            FrBoxKind::Tab { .. } => "\t".to_string(),
            FrBoxKind::Newline => "\n".to_string(),
        }
    }
}

/// One laid-out span on a line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LineSpan {
    /// First character index.
    pub start: usize,
    /// One past the last character index.
    pub end: usize,
    /// Left edge relative to the frame's `min.x`.
    pub x: i32,
    /// Span width in pixels.
    pub width: i32,
    /// Index into [`Frame::boxes`].
    pub box_index: usize,
}

/// One laid-out line.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FrameLine {
    /// Top edge in frame coordinates.
    pub y: i32,
    /// Line height.
    pub height: i32,
    /// First character index (including a leading newline on empty lines).
    pub start: usize,
    /// One past the last character index, including a trailing newline.
    pub end: usize,
    /// One past the last character drawn on the line.
    pub content_end: usize,
    /// The full-width line rectangle.
    pub rect: Rectangle,
    /// The line's text, excluding a trailing newline.
    pub text: String,
    /// The placed spans.
    pub spans: Vec<LineSpan>,
}

impl FrameLine {
    /// The pixel width occupied by the line's spans.
    pub fn content_width(&self) -> i32 {
        self.spans.last().map_or(0, |span| span.x + span.width)
    }
}

/// A mutable text frame.
#[derive(Clone, Debug)]
pub struct Frame {
    pub rect: Rectangle,
    pub colors: FrameColors,
    pub boxes: Vec<FrBox>,
    pub nchars: usize,
    pub p0: usize,
    pub p1: usize,
    pub line_height: i32,
    pub font_width: i32,
}

impl Frame {
    /// A new empty frame.
    pub fn new(rect: Rectangle, line_height: i32, font_width: i32) -> Self {
        Self {
            rect,
            colors: FrameColors::default(),
            boxes: Vec::with_capacity(128),
            nchars: 0,
            p0: 0,
            p1: 0,
            line_height: line_height.max(1),
            font_width: font_width.max(1),
        }
    }

    /// Replace the viewport; layout is recomputed on demand.
    pub fn resize(&mut self, rect: Rectangle) {
        self.rect = rect;
    }

    /// The complete text, with tabs and newlines.
    pub fn text(&self) -> String {
        let mut text = String::with_capacity(self.nchars);
        for bx in &self.boxes {
            match &bx.kind {
                FrBoxKind::Text(value) => text.push_str(value),
                FrBoxKind::Tab { .. } => text.push('\t'),
                FrBoxKind::Newline => text.push('\n'),
            }
        }
        text
    }

    /// Insert `text` at character offset `at`.
    pub fn insert(&mut self, text: &str, at: usize) {
        let count = text.chars().count();
        if count == 0 {
            return;
        }
        let at = at.min(self.nchars);
        let new_boxes = split_into_boxes(text, self.font_width);
        let (index, offset) = self.locate(at);
        if index == self.boxes.len() {
            self.boxes.extend(new_boxes);
        } else if offset == 0 {
            self.boxes.splice(index..index, new_boxes);
        } else if offset >= self.boxes[index].chars {
            self.boxes.splice(index + 1..index + 1, new_boxes);
        } else {
            let (left, right) = split_box(&self.boxes[index], offset, self.font_width);
            let mut replacement = Vec::with_capacity(new_boxes.len() + 2);
            replacement.push(left);
            replacement.extend(new_boxes);
            replacement.push(right);
            self.boxes.splice(index..=index, replacement);
        }
        self.nchars += count;
        if at <= self.p0 {
            self.p0 += count;
            self.p1 += count;
        } else if at < self.p1 {
            self.p1 += count;
        }
        self.normalize_selection();
    }

    /// Delete the characters in `[p0, p1)`.
    pub fn delete(&mut self, p0: usize, p1: usize) {
        let start = p0.min(p1).min(self.nchars);
        let end = p0.max(p1).min(self.nchars);
        if start >= end {
            return;
        }
        let deleted = end - start;
        let mut text = self.text();
        let start_byte = byte_offset(&text, start);
        let end_byte = byte_offset(&text, end);
        text.replace_range(start_byte..end_byte, "");
        self.boxes = split_into_boxes(&text, self.font_width);
        self.nchars = self.boxes.iter().map(|bx| bx.chars).sum();
        self.p0 = adjust_after_delete(self.p0, start, end, deleted);
        self.p1 = adjust_after_delete(self.p1, start, end, deleted);
        self.normalize_selection();
    }

    /// Remove everything.
    pub fn clear(&mut self) {
        self.boxes.clear();
        self.nchars = 0;
        self.p0 = 0;
        self.p1 = 0;
    }

    /// Set the active selection; the endpoints are ordered and clamped.
    pub fn select(&mut self, p0: usize, p1: usize) {
        let a = p0.min(self.nchars);
        let b = p1.min(self.nchars);
        self.p0 = a.min(b);
        self.p1 = a.max(b);
    }

    /// The current selection.
    #[inline]
    pub fn selection(&self) -> (usize, usize) {
        (self.p0, self.p1)
    }

    /// The selected text.
    pub fn selected_text(&self) -> String {
        let text = self.text();
        text.chars().skip(self.p0).take(self.p1 - self.p0).collect()
    }

    /// Lay the boxes out, wrapping at box boundaries and splitting overlong
    /// words.
    pub fn lines(&self) -> Vec<FrameLine> {
        let fw = self.font_width.max(1);
        let max_width = self.rect.dx().max(fw);
        let line_height = self.line_height.max(1);
        let mut state = LayoutState {
            lines: Vec::new(),
            spans: Vec::new(),
            text: String::new(),
            start: 0,
            x: 0,
            y: self.rect.min.y,
            rect_min: self.rect.min,
            max_width,
            line_height,
        };
        let mut chars = 0usize;

        for (box_index, bx) in self.boxes.iter().enumerate() {
            match &bx.kind {
                FrBoxKind::Text(value) => {
                    let runes: Vec<char> = value.chars().collect();
                    let total = runes.len();
                    if total == 0 {
                        continue;
                    }
                    if state.x > 0 && state.x + bx.width > max_width {
                        state.finish(chars);
                    }
                    let mut done = 0usize;
                    while done < total {
                        let available = (max_width - state.x).max(fw);
                        let capacity = (available / fw).max(1) as usize;
                        let take = (total - done).min(capacity);
                        state.push_span(
                            LineSpan {
                                start: chars + done,
                                end: chars + done + take,
                                x: state.x,
                                width: take as i32 * fw,
                                box_index,
                            },
                            &runes[done..done + take],
                        );
                        done += take;
                        if done < total {
                            state.finish(chars + done);
                        }
                    }
                    chars += total;
                }
                FrBoxKind::Tab { .. } => {
                    let tab_stop = (fw * 8).max(1);
                    let mut tab_width = tab_stop - state.x % tab_stop;
                    if tab_width <= 0 {
                        tab_width = tab_stop;
                    }
                    if state.x > 0 && state.x + tab_width > max_width {
                        state.finish(chars);
                        tab_width = tab_stop;
                    }
                    tab_width = tab_width.min((max_width - state.x).max(fw));
                    state.push_span(
                        LineSpan {
                            start: chars,
                            end: chars + 1,
                            x: state.x,
                            width: tab_width,
                            box_index,
                        },
                        &['\t'],
                    );
                    chars += 1;
                }
                FrBoxKind::Newline => {
                    chars += 1;
                    state.finish(chars);
                }
            }
        }

        if state.start < chars || state.lines.is_empty() || !state.spans.is_empty() {
            state.finish(chars);
        }
        state.lines
    }

    /// The text of each laid-out line.
    pub fn line_texts(&self) -> Vec<String> {
        self.lines().into_iter().map(|line| line.text).collect()
    }

    /// Number of laid-out lines.
    pub fn line_count(&self) -> usize {
        self.lines().len()
    }

    /// Character index to its upper-left pixel position.
    pub fn ptofchar(&self, index: usize) -> Point {
        let lines = self.lines();
        if lines.is_empty() {
            return self.rect.min;
        }
        let index = index.min(self.nchars);
        let Some(last) = lines.last() else {
            return self.rect.min;
        };
        let line = lines
            .iter()
            .find(|line| index < line.end)
            .unwrap_or(last);
        let fw = self.font_width.max(1);
        if index < line.content_end {
            for span in &line.spans {
                if index < span.end {
                    let x = span.x + (index - span.start) as i32 * fw;
                    return Point::new(self.rect.min.x + x, line.y);
                }
            }
        }
        Point::new(self.rect.min.x + line.content_width(), line.y)
    }

    /// Pixel position to the nearest character boundary.
    pub fn charofpt(&self, p: Point) -> usize {
        let lines = self.lines();
        if lines.is_empty() || self.nchars == 0 {
            return 0;
        }
        let line_height = self.line_height.max(1);
        let relative_y = p.y.saturating_sub(self.rect.min.y);
        if relative_y < 0 {
            return lines[0].start;
        }
        let index = (relative_y / line_height) as usize;
        if index >= lines.len() {
            return self.nchars;
        }
        let line = &lines[index];
        let x = p.x - self.rect.min.x;
        if x <= 0 {
            return line.start;
        }
        let fw = self.font_width.max(1);
        let mut previous_end = line.start;
        for span in &line.spans {
            if x < span.x {
                return previous_end;
            }
            if x < span.x + span.width {
                let offset = ((x - span.x) / fw).max(0) as usize;
                return (span.start + offset).min(span.end);
            }
            previous_end = span.end;
        }
        line.content_end
    }

    /// Compatibility spelling for [`Frame::ptofchar`].
    pub fn pt_of_char(&self, index: usize) -> Point {
        self.ptofchar(index)
    }

    /// Compatibility spelling for [`Frame::charofpt`].
    pub fn char_of_pt(&self, p: Point) -> usize {
        self.charofpt(p)
    }

    /// Paint backgrounds and selection highlights onto `dst`.
    pub fn draw(&self, dst: &mut Image) -> io::Result<()> {
        for line in self.lines() {
            for span in &line.spans {
                let x0 = self.rect.min.x + span.x;
                let x1 = x0 + span.width;
                let line_rect = Rectangle::from_coords(x0, line.y, x1, line.y + line.height);
                if let Some(clip) = line_rect.intersect(self.rect) {
                    dst.fill_rect(clip, self.colors.cols[BACK])?;
                }
                let selected_start = self.p0.max(span.start);
                let selected_end = self.p1.min(span.end);
                if selected_start < selected_end {
                    let fw = self.font_width.max(1);
                    let sx0 = if selected_start == span.start {
                        x0
                    } else {
                        x0 + (selected_start - span.start) as i32 * fw
                    };
                    let sx1 = if selected_end == span.end {
                        x1
                    } else {
                        x0 + (selected_end - span.start) as i32 * fw
                    };
                    let highlight = Rectangle::from_coords(sx0, line.y, sx1, line.y + line.height);
                    if let Some(clip) = highlight.intersect(self.rect) {
                        dst.fill_rect(clip, self.colors.cols[HIGH])?;
                    }
                }
            }
        }
        Ok(())
    }

    fn locate(&self, at: usize) -> (usize, usize) {
        let mut remaining = at;
        for (index, bx) in self.boxes.iter().enumerate() {
            if remaining < bx.chars {
                return (index, remaining);
            }
            if remaining == bx.chars {
                return (index + 1, 0);
            }
            remaining -= bx.chars;
        }
        (self.boxes.len(), 0)
    }

    fn normalize_selection(&mut self) {
        self.p0 = self.p0.min(self.nchars);
        self.p1 = self.p1.min(self.nchars);
        if self.p0 > self.p1 {
            std::mem::swap(&mut self.p0, &mut self.p1);
        }
    }
}

struct LayoutState {
    lines: Vec<FrameLine>,
    spans: Vec<LineSpan>,
    text: String,
    start: usize,
    x: i32,
    y: i32,
    rect_min: Point,
    max_width: i32,
    line_height: i32,
}

impl LayoutState {
    fn push_span(&mut self, span: LineSpan, runes: &[char]) {
        self.x = span.x + span.width;
        for rune in runes {
            self.text.push(*rune);
        }
        self.spans.push(span);
    }

    fn finish(&mut self, end: usize) {
        let content_end = self.spans.last().map_or(self.start, |span| span.end);
        self.lines.push(FrameLine {
            y: self.y,
            height: self.line_height,
            start: self.start,
            end,
            content_end,
            rect: Rectangle::from_coords(
                self.rect_min.x,
                self.y,
                self.rect_min.x + self.max_width,
                self.y + self.line_height,
            ),
            text: std::mem::take(&mut self.text),
            spans: std::mem::take(&mut self.spans),
        });
        self.y += self.line_height;
        self.start = end;
        self.x = 0;
    }
}

fn split_into_boxes(text: &str, font_width: i32) -> Vec<FrBox> {
    let fw = font_width.max(1);
    let mut boxes = Vec::new();
    let mut run = String::new();
    let mut in_spaces = false;
    for ch in text.chars() {
        match ch {
            '\n' => {
                flush_run(&mut boxes, &mut run, fw);
                boxes.push(FrBox::new_newline());
                in_spaces = false;
            }
            '\t' => {
                flush_run(&mut boxes, &mut run, fw);
                boxes.push(FrBox::new_tab(fw * 8));
                in_spaces = false;
            }
            ' ' => {
                run.push(ch);
                in_spaces = true;
            }
            _ => {
                if in_spaces {
                    flush_run(&mut boxes, &mut run, fw);
                    in_spaces = false;
                }
                run.push(ch);
            }
        }
    }
    flush_run(&mut boxes, &mut run, fw);
    boxes
}

fn flush_run(boxes: &mut Vec<FrBox>, run: &mut String, fw: i32) {
    if !run.is_empty() {
        boxes.push(FrBox::new_text(run, fw));
        run.clear();
    }
}

fn split_box(bx: &FrBox, offset: usize, font_width: i32) -> (FrBox, FrBox) {
    match &bx.kind {
        FrBoxKind::Text(text) => {
            let mut left = String::new();
            let mut right = String::new();
            for (index, ch) in text.chars().enumerate() {
                if index < offset {
                    left.push(ch);
                } else {
                    right.push(ch);
                }
            }
            (FrBox::new_text(&left, font_width), FrBox::new_text(&right, font_width))
        }
        _ => (bx.clone(), FrBox::new_text("", font_width)),
    }
}

fn byte_offset(text: &str, char_index: usize) -> usize {
    text.char_indices().nth(char_index).map_or(text.len(), |(byte, _)| byte)
}

fn adjust_after_delete(position: usize, start: usize, end: usize, deleted: usize) -> usize {
    if position >= end {
        position - deleted
    } else if position > start {
        start
    } else {
        position
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(width: i32) -> Frame {
        Frame::new(Rectangle::from_coords(0, 0, width, 400), 16, 8)
    }

    #[test]
    fn wraps_at_word_boundaries() {
        let mut f = frame(64);
        f.insert("one two three", 0);
        assert_eq!(f.nchars, 13);
        assert_eq!(f.line_texts(), vec!["one two ", "three"]);
        assert_eq!(f.line_count(), 2);
        assert_eq!(f.ptofchar(8), Point::new(0, 16));
        assert_eq!(f.charofpt(Point::new(0, 16)), 8);
    }

    #[test]
    fn splits_a_word_wider_than_the_frame() {
        let mut f = frame(24);
        f.insert("abcdefgh", 0);
        assert_eq!(f.line_texts(), vec!["abc", "def", "gh"]);
        assert_eq!(f.ptofchar(5), Point::new(16, 16));
    }

    #[test]
    fn tab_stops_and_newlines_layout() {
        let mut f = frame(200);
        f.insert("a\tb\nc", 0);
        let lines = f.lines();
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].text, "a\tb");
        assert_eq!(lines[1].text, "c");
        assert_eq!(lines[0].spans[1].width, 56);
    }

    #[test]
    fn selection_is_ordered_and_reports_text() {
        let mut f = frame(200);
        f.insert("hello world", 0);
        f.select(6, 11);
        assert_eq!(f.selection(), (6, 11));
        assert_eq!(f.selected_text(), "world");
        f.select(11, 6);
        assert_eq!(f.selection(), (6, 11));
    }

    #[test]
    fn insert_and_delete_respect_box_boundaries() {
        let mut f = frame(200);
        f.insert("one two three", 0);
        f.insert("X", 4);
        assert_eq!(f.text(), "one Xtwo three");
        assert_eq!(f.selected_text(), "");
        f.delete(4, 5);
        assert_eq!(f.text(), "one two three");
        f.delete(0, 4);
        assert_eq!(f.text(), "two three");
        f.delete(3, 9);
        assert_eq!(f.text(), "two");
        assert_eq!(f.nchars, 3);
    }

    #[test]
    fn point_and_char_round_trip_across_lines() {
        let mut f = frame(40);
        f.insert("one two three", 0);
        for index in [0, 3, 4, 7, 8, 12, 13] {
            let p = f.ptofchar(index);
            let got = f.charofpt(p);
            assert_eq!(got, index, "index {index} at {p:?}");
        }
        assert_eq!(f.charofpt(Point::new(999, 999)), f.nchars);
        assert_eq!(f.charofpt(Point::new(-1, -1)), 0);
    }

    #[test]
    fn empty_and_cleared_frames_have_one_line() {
        let mut f = frame(40);
        assert_eq!(f.line_texts(), vec![""]);
        f.insert("a\n", 0);
        assert_eq!(f.line_texts(), vec!["a"]);
        f.clear();
        assert_eq!(f.line_texts(), vec![""]);
        assert_eq!(f.ptofchar(0), Point::new(0, 0));
        assert_eq!(f.charofpt(Point::new(1, 1)), 0);
    }
}
