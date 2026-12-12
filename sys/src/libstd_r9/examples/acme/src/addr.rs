//! Acme's text buffer and `sam`-style address engine.
//!
//! Offsets are rune (Unicode scalar) indices, matching `/mnt/acme/<id>/addr`
//! and the `q0`/`q1` fields of acme's event file.

use crate::regex::Regex;

/// A half-open rune range `[q0, q1)`.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct RuneRange {
    /// Inclusive start.
    pub q0: usize,
    /// Exclusive end.
    pub q1: usize,
}

impl RuneRange {
    /// A zero-width address at `q0`.
    pub const fn caret(q0: usize) -> Self {
        Self { q0, q1: q0 }
    }

    /// A range with its endpoints in order.
    pub fn new(a: usize, b: usize) -> Self {
        if a <= b { Self { q0: a, q1: b } } else { Self { q0: b, q1: a } }
    }

    /// Whether the range contains no runes.
    pub fn is_empty(&self) -> bool {
        self.q0 >= self.q1
    }

    /// Clamp both endpoints into `[0, len]`.
    pub fn clamp(&self, len: usize) -> Self {
        Self { q0: self.q0.min(len), q1: self.q1.min(len) }
    }
}

/// A Unicode text buffer with rune-indexed editing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TextBuf {
    text: String,
}

impl TextBuf {
    /// An empty buffer.
    pub fn new() -> Self {
        Self::default()
    }

    /// A buffer holding `text`.
    pub fn from_text(text: &str) -> Self {
        Self { text: text.to_owned() }
    }

    /// The whole text.
    pub fn as_str(&self) -> &str {
        &self.text
    }

    /// The text as an owned string.
    pub fn as_string(&self) -> String {
        self.text.clone()
    }

    /// The number of runes.
    pub fn len_chars(&self) -> usize {
        self.text.chars().count()
    }

    /// Whether the buffer is empty.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The number of lines, counting a trailing newline as ending a line
    /// (so `"a\n"` has two).
    pub fn len_lines(&self) -> usize {
        self.text.chars().filter(|&ch| ch == '\n').count() + 1
    }

    /// The rune offset where a zero-based line begins.
    pub fn line_to_char(&self, line: usize) -> usize {
        if line == 0 {
            return 0;
        }
        let mut remaining = line;
        for (index, ch) in self.text.chars().enumerate() {
            if ch == '\n' {
                remaining -= 1;
                if remaining == 0 {
                    return index + 1;
                }
            }
        }
        self.len_chars()
    }

    /// The zero-based line holding a rune offset.
    pub fn char_to_line(&self, at: usize) -> usize {
        self.text.chars().take(at).filter(|&ch| ch == '\n').count()
    }

    /// The runes in `range`, clamped.
    pub fn slice_chars(&self, range: RuneRange) -> String {
        let len = self.len_chars();
        let range = range.clamp(len);
        self.text.chars().skip(range.q0).take(range.q1.saturating_sub(range.q0)).collect()
    }

    /// Insert `text` before rune `at`.
    pub fn insert_chars(&mut self, at: usize, text: &str) {
        let at = at.min(self.len_chars());
        let byte = byte_of_char(&self.text, at);
        self.text.insert_str(byte, text);
    }

    /// Remove the runes in `range`.
    pub fn remove_chars(&mut self, range: RuneRange) {
        let len = self.len_chars();
        let range = range.clamp(len);
        if range.is_empty() {
            return;
        }
        let start = byte_of_char(&self.text, range.q0);
        let end = byte_of_char(&self.text, range.q1);
        self.text.replace_range(start..end, "");
    }

    /// Replace the runes in `range` with `text`.
    pub fn replace_chars(&mut self, range: RuneRange, text: &str) {
        self.remove_chars(range);
        self.insert_chars(range.q0, text);
    }

    /// The byte offset of a rune offset.
    pub fn byte_of_char(&self, at: usize) -> usize {
        byte_of_char(&self.text, at)
    }

    /// The rune offset of a byte offset.
    pub fn char_of_byte(&self, byte: usize) -> usize {
        self.text.get(..byte.min(self.text.len())).map(|prefix| prefix.chars().count()).unwrap_or(0)
    }
}

fn byte_of_char(text: &str, at: usize) -> usize {
    if at == 0 {
        return 0;
    }
    text.char_indices().nth(at).map(|(byte, _)| byte).unwrap_or(text.len())
}

/// Evaluate an acme address against `buf`, starting from `dot`.
///
/// Supported atoms: `.` (dot), `$` (end), `#n` (rune offset), `n` (1-based
/// line, `0` for the start), `/re/` and `?re?` (forward and reverse
/// searches), with `+`/`-` relative steps and the `,`/`;` range operators.
pub fn eval_address(buf: &TextBuf, dot: RuneRange, expr: &str) -> Result<RuneRange, String> {
    let total = buf.len_chars();
    let trimmed = expr.trim();
    if trimmed.is_empty() {
        return Ok(dot.clamp(total));
    }
    if let Some((index, separator)) = range_separator(trimmed) {
        let left = trimmed[..index].trim();
        let right = trimmed[index + 1..].trim();
        let lhs = if left.is_empty() { RuneRange::caret(0) } else { eval_chain(buf, dot, left)? };
        let rhs_base = if separator == ';' { lhs } else { dot };
        let rhs = if right.is_empty() {
            RuneRange::caret(total)
        } else {
            eval_chain(buf, rhs_base, right)?
        };
        if lhs.q0 > rhs.q1 {
            return Err(String::from("address range inverted"));
        }
        return Ok(RuneRange::new(lhs.q0.min(total), rhs.q1.min(total)));
    }
    eval_chain(buf, dot, trimmed)
}

fn range_separator(text: &str) -> Option<(usize, char)> {
    let mut delimiter: Option<char> = None;
    let mut escaped = false;
    let mut last = None;
    for (index, ch) in text.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if let Some(open) = delimiter {
            if ch == open {
                delimiter = None;
            }
            continue;
        }
        match ch {
            '/' | '?' => delimiter = Some(ch),
            ',' | ';' => last = Some((index, ch)),
            _ => {}
        }
    }
    last
}

fn eval_chain(buf: &TextBuf, dot: RuneRange, text: &str) -> Result<RuneRange, String> {
    let mut rest = text.trim();
    let mut current;
    if rest.starts_with('+') || rest.starts_with('-') {
        current = dot;
    } else {
        let (atom, after) = parse_atom(buf, dot, rest, 0)?;
        current = atom;
        rest = after.trim();
    }
    while !rest.is_empty() {
        let (direction, after) = if let Some(tail) = rest.strip_prefix('+') {
            (1i32, tail.trim_start())
        } else if let Some(tail) = rest.strip_prefix('-') {
            (-1i32, tail.trim_start())
        } else {
            return Err(String::from("bad address syntax"));
        };
        rest = after;
        if rest.is_empty() {
            current = step_lines(buf, current, direction);
            break;
        }
        let (next, after) = parse_atom(buf, current, rest, direction)?;
        current = next;
        rest = after.trim();
    }
    Ok(current.clamp(buf.len_chars()))
}

fn parse_atom<'a>(
    buf: &TextBuf,
    base: RuneRange,
    text: &'a str,
    direction: i32,
) -> Result<(RuneRange, &'a str), String> {
    let total = buf.len_chars();
    if let Some(rest) = text.strip_prefix('.') {
        return Ok((base, rest));
    }
    if let Some(rest) = text.strip_prefix('$') {
        return Ok((RuneRange::caret(total), rest));
    }
    if let Some(after_hash) = text.strip_prefix('#') {
        let (number, rest) = read_digits(after_hash)?;
        let position = if direction > 0 {
            base.q1.saturating_add(number)
        } else if direction < 0 {
            base.q0.saturating_sub(number)
        } else {
            number
        };
        if position > total {
            return Err(String::from("character offset past EOF"));
        }
        return Ok((RuneRange::caret(position), rest));
    }
    if text.starts_with('/') || text.starts_with('?') {
        let delimiter = text.chars().next().unwrap_or('/');
        let body = &text[delimiter.len_utf8()..];
        let (needle, rest) = split_pattern(body, delimiter);
        let forward = if direction < 0 {
            false
        } else if direction > 0 {
            true
        } else {
            delimiter == '/'
        };
        let found =
            search(buf, base, needle, forward).ok_or_else(|| String::from("pattern not found"))?;
        return Ok((found, rest));
    }
    if text.chars().next().is_some_and(|ch| ch.is_ascii_digit()) {
        let (number, rest) = read_digits(text)?;
        if direction != 0 {
            return Ok((step_lines(buf, base, direction * number as i32), rest));
        }
        return Ok((line_range_1based(buf, number)?, rest));
    }
    Err(String::from("unrecognized address atom"))
}

fn split_pattern(body: &str, delimiter: char) -> (&str, &str) {
    let mut escaped = false;
    for (index, ch) in body.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if ch == '\\' {
            escaped = true;
            continue;
        }
        if ch == delimiter {
            return (&body[..index], &body[index + delimiter.len_utf8()..]);
        }
    }
    (body, "")
}

fn read_digits(text: &str) -> Result<(usize, &str), String> {
    let end = text.find(|ch: char| !ch.is_ascii_digit()).unwrap_or(text.len());
    if end == 0 {
        return Err(String::from("expected integer"));
    }
    let value = text[..end].parse::<usize>().map_err(|_| String::from("integer overflow"))?;
    Ok((value, &text[end..]))
}

/// The runes of a 1-based line, newline included.
pub fn line_range_1based(buf: &TextBuf, line: usize) -> Result<RuneRange, String> {
    if line == 0 {
        return Ok(RuneRange::caret(0));
    }
    let lines = buf.len_lines();
    if line > lines {
        return Err(String::from("line number out of range"));
    }
    let start = buf.line_to_char(line - 1);
    let end = buf.line_to_char(line);
    Ok(RuneRange::new(start, end))
}

fn step_lines(buf: &TextBuf, base: RuneRange, delta: i32) -> RuneRange {
    let total = buf.len_chars();
    let current = buf.char_to_line(base.q0.min(total)) as i32;
    let target = current.saturating_add(delta).max(0) as usize;
    let lines = buf.len_lines();
    let line = (target + 1).min(lines);
    line_range_1based(buf, line).unwrap_or(RuneRange::caret(total))
}

fn search(buf: &TextBuf, from: RuneRange, needle: &str, forward: bool) -> Option<RuneRange> {
    if needle.is_empty() {
        return Some(from);
    }
    let regex = Regex::new(needle);
    let text = buf.as_str();
    if forward {
        if let Some(found) = regex.find_from(text, from.q1) {
            return Some(RuneRange::new(found.start, found.end));
        }
        regex.find(text).map(|found| RuneRange::new(found.start, found.end))
    } else {
        let matches = regex.find_all(text);
        matches
            .into_iter()
            .rfind(|found| found.start < from.q0)
            .map(|found| RuneRange::new(found.start, found.end))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rune_offsets_survive_multibyte_text() {
        let mut buf = TextBuf::from_text("héllo\nwörld\n");
        assert_eq!(buf.len_chars(), 12);
        assert_eq!(buf.len_lines(), 3);
        assert_eq!(buf.byte_of_char(1), 1);
        assert_eq!(buf.byte_of_char(2), 3);
        assert_eq!(buf.slice_chars(RuneRange::new(0, 5)), "héllo");
        buf.insert_chars(1, "é");
        assert_eq!(buf.as_str(), "hééllo\nwörld\n");
        buf.remove_chars(RuneRange::new(0, 2));
        assert_eq!(buf.as_str(), "éllo\nwörld\n");
    }

    #[test]
    fn address_atoms_and_ranges() {
        let buf = TextBuf::from_text("alpha\nbeta\ngamma\n");
        let dot = RuneRange::caret(0);
        assert_eq!(eval_address(&buf, dot, "$").unwrap(), RuneRange::caret(17));
        assert_eq!(eval_address(&buf, dot, "#3").unwrap(), RuneRange::caret(3));
        assert_eq!(eval_address(&buf, dot, "2").unwrap(), RuneRange::new(6, 11));
        assert_eq!(eval_address(&buf, dot, "0,$").unwrap(), RuneRange::new(0, 17));
        assert_eq!(eval_address(&buf, dot, "/beta/").unwrap(), RuneRange::new(6, 10));
        assert_eq!(eval_address(&buf, dot, "#6+#2").unwrap(), RuneRange::new(8, 8));
        assert_eq!(eval_address(&buf, dot, "2;+1").unwrap().q0, 6);
        assert_eq!(eval_address(&buf, dot, "2,+1").unwrap().q0, 6);
        assert!(eval_address(&buf, dot, "/missing/").is_err());
        assert!(eval_address(&buf, dot, "99").is_err());
    }

    #[test]
    fn reverse_search_finds_the_previous_match() {
        let buf = TextBuf::from_text("one two one two\n");
        let from = RuneRange::caret(14);
        let found = eval_address(&buf, from, "?one?").unwrap();
        assert_eq!(found, RuneRange::new(8, 11));
    }
}
