#![forbid(unsafe_code)]

//! A UTF-8 gap buffer with sam-style multi-level undo and redo.
//!
//! Edits occur at the cursor through the gap, so inserting or deleting does
//! not move the bytes on the other side.  Every edit is recorded as its
//! inverse; `begin_command`/`end_command` group several edits (a substitution,
//! a move) into the one unit that `u` undoes.

use std::fmt;

/// A byte range that is always on UTF-8 character boundaries.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub start: usize,
    pub end: usize,
}

impl Span {
    pub fn new(start: usize, end: usize) -> Result<Self, BufferError> {
        if start > end {
            return Err(BufferError::InvalidSpan { start, end });
        }
        Ok(Self { start, end })
    }

    pub fn empty(at: usize) -> Self {
        Self { start: at, end: at }
    }

    pub fn len(self) -> usize {
        self.end - self.start
    }

    pub fn is_empty(self) -> bool {
        self.start == self.end
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BufferError {
    NotCharBoundary(usize),
    InvalidSpan { start: usize, end: usize },
    OutOfRange(usize),
}

impl fmt::Display for BufferError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotCharBoundary(offset) => {
                write!(f, "byte offset {offset} is not a UTF-8 character boundary")
            }
            Self::InvalidSpan { start, end } => {
                write!(f, "invalid span {start}..{end} (start must not exceed end)")
            }
            Self::OutOfRange(offset) => write!(f, "byte offset {offset} is past the buffer end"),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Edit {
    Insert { at: usize, text: String },
    Delete { at: usize, text: String },
}

#[derive(Clone, Debug)]
struct Command {
    edits: Vec<Edit>,
    cursor_before: usize,
    cursor_after: usize,
}

/// The text buffer.
#[derive(Clone, Debug)]
pub struct Buffer {
    storage: Vec<u8>,
    gap_start: usize,
    gap_end: usize,
    cursor: usize,
    dot: Span,
    undo: Vec<Command>,
    redo: Vec<Command>,
    pending: Vec<Edit>,
    pending_cursor_before: usize,
    depth: usize,
    recording: bool,
}

impl Default for Buffer {
    fn default() -> Self {
        Self::new("")
    }
}

impl Buffer {
    pub fn new(text: &str) -> Self {
        let storage = text.as_bytes().to_vec();
        let end = storage.len();
        Self {
            storage,
            gap_start: end,
            gap_end: end,
            cursor: 0,
            dot: Span::empty(0),
            undo: Vec::new(),
            redo: Vec::new(),
            pending: Vec::new(),
            pending_cursor_before: 0,
            depth: 0,
            recording: true,
        }
    }

    pub fn text(&self) -> String {
        String::from_utf8(self.logical_bytes(0, self.len()))
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned())
    }

    pub fn slice(&self, span: Span) -> Result<String, BufferError> {
        self.validate_span(span)?;
        let bytes = self.logical_bytes(span.start, span.end);
        String::from_utf8(bytes).map_err(|_| BufferError::NotCharBoundary(span.start))
    }

    pub fn len(&self) -> usize {
        self.storage.len() - (self.gap_end - self.gap_start)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn set_cursor(&mut self, offset: usize) -> Result<(), BufferError> {
        self.validate_offset(offset)?;
        self.cursor = offset;
        Ok(())
    }

    pub fn dot(&self) -> Span {
        self.dot
    }

    pub fn set_dot(&mut self, span: Span) -> Result<(), BufferError> {
        self.validate_span(span)?;
        self.dot = span;
        self.cursor = span.end;
        Ok(())
    }

    pub fn is_char_boundary(&self, offset: usize) -> bool {
        if offset > self.len() {
            return false;
        }
        if offset == 0 || offset == self.len() {
            return true;
        }
        (self.byte_at(offset) & 0xC0) != 0x80
    }

    /// Inserts `text` at the cursor and returns the inserted span.
    pub fn insert(&mut self, text: &str) -> Result<Span, BufferError> {
        let at = self.cursor;
        if self.depth == 0 {
            self.begin_command();
            self.insert_at(at, text)?;
            self.end_command();
        } else {
            self.insert_at(at, text)?;
        }
        Ok(Span { start: at, end: at + text.len() })
    }

    pub fn insert_at(&mut self, offset: usize, text: &str) -> Result<(), BufferError> {
        self.validate_offset(offset)?;
        if text.is_empty() {
            return Ok(());
        }
        self.ensure_gap(text.len());
        self.move_gap(offset);
        self.storage[self.gap_start..self.gap_start + text.len()].copy_from_slice(text.as_bytes());
        self.gap_start += text.len();
        if self.cursor >= offset {
            self.cursor += text.len();
        }
        self.record(Edit::Insert { at: offset, text: text.to_owned() });
        Ok(())
    }

    pub fn delete(&mut self, span: Span) -> Result<(), BufferError> {
        if self.depth == 0 {
            self.begin_command();
            self.delete_at(span)?;
            self.end_command();
        } else {
            self.delete_at(span)?;
        }
        Ok(())
    }

    pub fn delete_at(&mut self, span: Span) -> Result<(), BufferError> {
        self.validate_span(span)?;
        if span.is_empty() {
            return Ok(());
        }
        let text = String::from_utf8(self.logical_bytes(span.start, span.end))
            .unwrap_or_else(|e| String::from_utf8_lossy(e.as_bytes()).into_owned());
        self.move_gap(span.start);
        self.gap_end += span.len();
        self.cursor = if self.cursor <= span.start {
            self.cursor
        } else if self.cursor < span.end {
            span.start
        } else {
            self.cursor - span.len()
        };
        if self.dot.start >= span.end {
            self.dot = Span {
                start: self.dot.start - span.len(),
                end: self.dot.end - span.len(),
            };
        } else if self.dot.end > span.start {
            self.dot = Span::empty(span.start.min(self.len()));
        }
        self.record(Edit::Delete { at: span.start, text });
        Ok(())
    }

    pub fn replace(&mut self, span: Span, text: &str) -> Result<Span, BufferError> {
        if self.depth == 0 {
            self.begin_command();
            self.delete_at(span)?;
            self.insert_at(span.start, text)?;
            self.end_command();
        } else {
            self.delete_at(span)?;
            self.insert_at(span.start, text)?;
        }
        Ok(Span { start: span.start, end: span.start + text.len() })
    }

    pub fn char_before(&self, offset: usize) -> Option<char> {
        if offset == 0 || offset > self.len() {
            return None;
        }
        let mut start = offset - 1;
        while start > 0 && (self.byte_at(start) & 0xC0) == 0x80 {
            start -= 1;
        }
        let bytes = self.logical_bytes(start, offset);
        std::str::from_utf8(&bytes).ok()?.chars().next()
    }

    pub fn char_at(&self, offset: usize) -> Option<char> {
        if offset >= self.len() {
            return None;
        }
        let limit = (offset + 4).min(self.len());
        let bytes = self.logical_bytes(offset, limit);
        std::str::from_utf8(&bytes).ok()?.chars().next()
    }

    pub fn line_bounds(&self, offset: usize) -> (usize, usize) {
        let offset = offset.min(self.len());
        let mut start = offset;
        while start > 0 && self.byte_at(start - 1) != b'\n' {
            start -= 1;
        }
        let mut end = offset;
        while end < self.len() && self.byte_at(end) != b'\n' {
            end += 1;
        }
        (start, end)
    }

    pub fn full_line_bounds(&self, offset: usize) -> (usize, usize) {
        let (start, _) = self.line_bounds(offset);
        let mut end = start;
        while end < self.len() && self.byte_at(end) != b'\n' {
            end += 1;
        }
        if end < self.len() {
            end += 1;
        }
        (start, end)
    }

    pub fn line_of(&self, offset: usize) -> usize {
        let offset = offset.min(self.len());
        1 + (0..offset).filter(|index| self.byte_at(*index) == b'\n').count()
    }

    pub fn line_count(&self) -> usize {
        if self.is_empty() { 0 } else { self.line_of(self.len() - 1) }
    }

    pub fn line_number_bounds(&self, line: usize) -> Option<Span> {
        if line == 0 {
            return Some(Span::empty(0));
        }
        let mut current = 1;
        let mut start = 0;
        while current < line {
            let mut next = start;
            while next < self.len() && self.byte_at(next) != b'\n' {
                next += 1;
            }
            if next >= self.len() {
                return None;
            }
            start = next + 1;
            current += 1;
        }
        Some(Span { start, end: self.full_line_bounds(start).1 })
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn undo_depth(&self) -> usize {
        self.undo.len()
    }

    pub fn undo(&mut self) -> bool {
        let Some(command) = self.undo.pop() else {
            return false;
        };
        let saved = self.recording;
        self.recording = false;
        for edit in command.edits.iter().rev() {
            match edit {
                Edit::Insert { at, text } => {
                    let _ = self.raw_delete(*at, at + text.len());
                }
                Edit::Delete { at, text } => {
                    let _ = self.raw_insert(*at, text);
                }
            }
        }
        self.recording = saved;
        self.cursor = command.cursor_before;
        self.dot = Span::empty(self.cursor);
        self.redo.push(command);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(command) = self.redo.pop() else {
            return false;
        };
        let saved = self.recording;
        self.recording = false;
        for edit in &command.edits {
            match edit {
                Edit::Insert { at, text } => {
                    let _ = self.raw_insert(*at, text);
                }
                Edit::Delete { at, text } => {
                    let _ = self.raw_delete(*at, at + text.len());
                }
            }
        }
        self.recording = saved;
        self.cursor = command.cursor_after;
        self.dot = Span::empty(self.cursor);
        self.undo.push(command);
        true
    }

    pub fn begin_command(&mut self) {
        if self.depth == 0 {
            self.pending.clear();
            self.pending_cursor_before = self.cursor;
        }
        self.depth += 1;
    }

    pub fn end_command(&mut self) {
        if self.depth == 0 {
            return;
        }
        self.depth -= 1;
        if self.depth == 0 && !self.pending.is_empty() {
            let command = Command {
                edits: std::mem::take(&mut self.pending),
                cursor_before: self.pending_cursor_before,
                cursor_after: self.cursor,
            };
            self.undo.push(command);
            self.redo.clear();
        }
    }

    fn record(&mut self, edit: Edit) {
        if self.recording && self.depth > 0 {
            self.pending.push(edit);
        }
    }

    fn raw_insert(&mut self, offset: usize, text: &str) -> Result<(), BufferError> {
        self.validate_offset(offset)?;
        if text.is_empty() {
            return Ok(());
        }
        self.ensure_gap(text.len());
        self.move_gap(offset);
        self.storage[self.gap_start..self.gap_start + text.len()].copy_from_slice(text.as_bytes());
        self.gap_start += text.len();
        if self.cursor >= offset {
            self.cursor += text.len();
        }
        Ok(())
    }

    fn raw_delete(&mut self, start: usize, end: usize) -> Result<(), BufferError> {
        let span = Span::new(start, end)?;
        self.validate_span(span)?;
        if span.is_empty() {
            return Ok(());
        }
        self.move_gap(span.start);
        self.gap_end += span.len();
        if self.cursor >= span.end {
            self.cursor -= span.len();
        } else if self.cursor > span.start {
            self.cursor = span.start;
        }
        Ok(())
    }

    fn validate_offset(&self, offset: usize) -> Result<(), BufferError> {
        if offset > self.len() {
            return Err(BufferError::OutOfRange(offset));
        }
        if !self.is_char_boundary(offset) {
            return Err(BufferError::NotCharBoundary(offset));
        }
        Ok(())
    }

    fn validate_span(&self, span: Span) -> Result<(), BufferError> {
        Span::new(span.start, span.end)?;
        self.validate_offset(span.start)?;
        self.validate_offset(span.end)
    }

    fn byte_at(&self, offset: usize) -> u8 {
        if offset < self.gap_start {
            self.storage[offset]
        } else {
            self.storage[self.gap_end + (offset - self.gap_start)]
        }
    }

    fn logical_bytes(&self, start: usize, end: usize) -> Vec<u8> {
        let mut out = Vec::with_capacity(end.saturating_sub(start));
        for offset in start..end {
            out.push(self.byte_at(offset));
        }
        out
    }

    fn ensure_gap(&mut self, needed: usize) {
        let gap = self.gap_end - self.gap_start;
        if gap >= needed {
            return;
        }
        self.move_gap(self.len());
        let grow = (needed - gap).max(self.len().max(64));
        self.storage.resize(self.storage.len() + grow, 0);
        self.gap_end += grow;
    }

    fn move_gap(&mut self, position: usize) {
        if position < self.gap_start {
            let count = self.gap_start - position;
            let destination = self.gap_end - count;
            self.storage.copy_within(position..self.gap_start, destination);
            self.gap_start = position;
            self.gap_end = destination;
        } else if position > self.gap_start {
            let count = position - self.gap_start;
            self.storage.copy_within(self.gap_end..self.gap_end + count, self.gap_start);
            self.gap_start += count;
            self.gap_end += count;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gap_moves_preserve_text_across_arbitrary_edits() {
        let mut buffer = Buffer::new("hello world");
        buffer.set_cursor(5).unwrap();
        buffer.insert(" there").unwrap();
        assert_eq!(buffer.text(), "hello there world");
        buffer.set_cursor(0).unwrap();
        buffer.insert(">> ").unwrap();
        assert_eq!(buffer.text(), ">> hello there world");
        buffer.delete(Span { start: 0, end: 3 }).unwrap();
        assert_eq!(buffer.text(), "hello there world");
        assert_eq!(buffer.cursor(), 0);
    }

    #[test]
    fn line_arithmetic_finds_utf8_lines() {
        let buffer = Buffer::new("αβ\nγ\n\nδ");
        assert_eq!(buffer.line_count(), 4);
        assert_eq!(buffer.line_of(0), 1);
        assert_eq!(buffer.line_of(5), 2);
        assert_eq!(buffer.line_number_bounds(2), Some(Span { start: 5, end: 8 }));
        assert_eq!(buffer.slice(Span { start: 0, end: 4 }).unwrap(), "αβ");
    }
}
