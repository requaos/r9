//! Editing any of acme's texts by [`TextId`]: Harvey `text.c`'s insert,
//! delete and typing with their events, and the character classes and
//! expansions of `exec.c` and `look.c`.

use std::path::Path;

use crate::addr::RuneRange;
use crate::fs::AcmeFs;
use crate::layout::TextId;

/// Harvey's `EVENTSIZE`: longer texts are sent as a count of 0.
pub const EVENTSIZE: usize = 256;

/// Harvey `util.c:isalnum`.
pub fn is_alnum(c: char) -> bool {
    if c <= ' ' || ('\u{7F}'..'\u{A0}').contains(&c) {
        return false;
    }
    !"!\"#$%&'()*+,-./:;<=>?@[\\]^`{|}~".contains(c)
}

/// Harvey `look.c:isfilec`.
pub fn is_filec(c: char) -> bool {
    is_alnum(c) || ".-+/:".contains(c)
}

/// Harvey `exec.c:isexecc`.
pub fn is_execc(c: char) -> bool {
    is_filec(c) || "<|>".contains(c)
}

/// What `look.c:expand` found around a button-3 click.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Expand {
    pub q0: usize,
    pub q1: usize,
    /// A file name, when the text names one.
    pub name: Option<String>,
    /// The address after `name:`.
    pub addr: Option<String>,
}

impl Expand {
    /// The token handed to `Look` or the plumber.
    pub fn token(&self, runes: &[char]) -> String {
        match (&self.name, &self.addr) {
            (Some(name), Some(addr)) => format!("{name}:{addr}"),
            (Some(name), None) => name.clone(),
            _ => runes[self.q0..self.q1].iter().collect(),
        }
    }
}

/// Text limited to `EVENTSIZE` runes, else empty as Harvey sends it.
pub fn event_text(text: &str) -> &str {
    if text.chars().count() <= EVENTSIZE { text } else { "" }
}

fn in_sel(sel: RuneRange, q: usize) -> bool {
    sel.q1 > sel.q0 && sel.q0 <= q && q <= sel.q1
}

impl AcmeFs {
    /// A text's contents.
    pub fn text_of(&self, t: TextId) -> Option<String> {
        match t {
            TextId::RowTag => Some(self.layout.row_tag.clone()),
            TextId::ColTag(col) => self.layout.column(col).map(|c| c.tag.clone()),
            TextId::Tag(id) => self.docs.get(&id).map(|d| d.tag.clone()),
            TextId::Body(id) => self.docs.get(&id).map(|d| d.body.as_string()),
        }
    }

    /// A text's runes.
    pub fn runes_of(&self, t: TextId) -> Vec<char> {
        self.text_of(t).map(|s| s.chars().collect()).unwrap_or_default()
    }

    /// A text's selection.
    pub fn sel_of(&self, t: TextId) -> RuneRange {
        match t {
            TextId::RowTag => self.layout.row_sel,
            TextId::ColTag(col) => self.layout.column(col).map(|c| c.tag_sel).unwrap_or_default(),
            TextId::Tag(id) => self.docs.get(&id).map(|d| d.tag_sel).unwrap_or_default(),
            TextId::Body(id) => self.docs.get(&id).map(|d| d.sel).unwrap_or_default(),
        }
    }

    /// Set a text's selection, clamped to its length.
    pub fn set_sel(&mut self, t: TextId, range: RuneRange) {
        let len = self.text_of(t).map_or(0, |s| s.chars().count());
        let range = range.clamp(len);
        match t {
            TextId::RowTag => self.layout.row_sel = range,
            TextId::ColTag(col) => {
                if let Some(c) = self.layout.column_mut(col) {
                    c.tag_sel = range;
                }
            }
            TextId::Tag(id) => {
                if let Some(d) = self.docs.get_mut(&id) {
                    d.tag_sel = range;
                }
            }
            TextId::Body(id) => {
                if let Some(d) = self.docs.get_mut(&id) {
                    d.sel = range;
                }
            }
        }
    }

    fn store_text(&mut self, t: TextId, text: String) {
        match t {
            TextId::RowTag => self.layout.row_tag = text,
            TextId::ColTag(col) => {
                if let Some(c) = self.layout.column_mut(col) {
                    c.tag = text;
                }
            }
            TextId::Tag(id) => {
                if let Some(d) = self.docs.get_mut(&id) {
                    d.tag = text.clone();
                }
                self.layout.set_pane_tag(id, text);
            }
            TextId::Body(id) => {
                if let Some(d) = self.docs.get_mut(&id) {
                    d.body = crate::addr::TextBuf::from_text(&text);
                    d.dirty = true;
                }
                self.layout.set_pane_text(id, &text);
            }
        }
    }

    /// Replace `range` of a text with `with`, sending `textdelete` and
    /// `textinsert` events as `origin`; the inserted range.
    pub fn replace_text(
        &mut self,
        t: TextId,
        range: RuneRange,
        with: &str,
        origin: char,
    ) -> RuneRange {
        let mut runes = self.runes_of(t);
        let range = range.clamp(runes.len());
        let added: Vec<char> = with.chars().collect();
        let inserted = RuneRange::new(range.q0, range.q0 + added.len());
        if range.is_empty() && added.is_empty() {
            return inserted;
        }
        runes.splice(range.q0..range.q1, added);
        self.store_text(t, runes.into_iter().collect());
        if let Some(id) = t.window() {
            let (d, i) = if t.is_body() { ('D', 'I') } else { ('d', 'i') };
            if !range.is_empty() {
                self.emit_event(id, origin, d, range.q0, range.q1, 0, "");
            }
            if !with.is_empty() {
                self.emit_event(id, origin, i, inserted.q0, inserted.q1, 0, event_text(with));
            }
        }
        inserted
    }

    /// Type one rune into a text at its selection.
    pub fn type_rune(&mut self, t: TextId, rune: char) -> bool {
        let sel = self.sel_of(t);
        match rune {
            '\x08' => {
                let range = if sel.is_empty() {
                    RuneRange::new(sel.q0.saturating_sub(1), sel.q0)
                } else {
                    sel
                };
                if range.is_empty() {
                    return false;
                }
                self.replace_text(t, range, "", 'K');
                self.set_sel(t, RuneRange::caret(range.q0));
            }
            '\n' if !t.is_body() => return false,
            ch if ch == '\n' || ch == '\t' || !ch.is_control() => {
                let at = self.replace_text(t, sel, ch.encode_utf8(&mut [0; 4]), 'K');
                self.set_sel(t, RuneRange::caret(at.q1));
            }
            _ => return false,
        }
        if let TextId::Body(id) = t {
            let q = self.sel_of(t).q0;
            self.layout.show(id, q);
        }
        true
    }

    /// `exec.c`'s expansion of a button-2 click: the selection when the
    /// click is in it, else the run of `isexecc` runes, stopping at `:`.
    pub fn expand_exec(&self, t: TextId, q0: usize, q1: usize) -> Option<RuneRange> {
        if q0 != q1 {
            return Some(RuneRange::new(q0, q1));
        }
        let sel = self.sel_of(t);
        if in_sel(sel, q0) {
            return Some(sel);
        }
        let runes = self.runes_of(t);
        let (mut a, mut b) = (q0.min(runes.len()), q0.min(runes.len()));
        while b < runes.len() && is_execc(runes[b]) && runes[b] != ':' {
            b += 1;
        }
        while a > 0 && is_execc(runes[a - 1]) && runes[a - 1] != ':' {
            a -= 1;
        }
        (a < b).then(|| RuneRange::new(a, b))
    }

    /// `look.c:expand`: the selection under the click, a file name with
    /// an optional address, or the alphanumeric word.
    pub fn expand_look(&self, t: TextId, q0: usize, q1: usize) -> Option<Expand> {
        let runes = self.runes_of(t);
        let (mut q0, mut q1) = (q0.min(runes.len()), q1.min(runes.len()));
        let sel = self.sel_of(t);
        if q0 == q1 && in_sel(sel, q0) {
            q0 = sel.q0;
            q1 = sel.q1;
        }
        if let Some(found) = self.expand_file(t, &runes, q0, q1) {
            return Some(found);
        }
        if q0 == q1 {
            while q1 < runes.len() && is_alnum(runes[q1]) {
                q1 += 1;
            }
            while q0 > 0 && is_alnum(runes[q0 - 1]) {
                q0 -= 1;
            }
        }
        (q1 > q0).then_some(Expand { q0, q1, name: None, addr: None })
    }

    fn expand_file(&self, t: TextId, runes: &[char], q0: usize, q1: usize) -> Option<Expand> {
        let (mut a, mut b) = (q0, q1);
        if a == b {
            while b < runes.len() && is_filec(runes[b]) {
                b += 1;
            }
            while a > 0 && is_filec(runes[a - 1]) {
                a -= 1;
            }
        }
        let word: String = runes[a..b].iter().collect();
        let (name, addr) = match word.split_once(':') {
            Some((name, addr)) => (name.to_owned(), (!addr.is_empty()).then(|| addr.to_owned())),
            None => (word.clone(), None),
        };
        if name.is_empty() {
            return None;
        }
        let path = self.resolve_name(t, &name);
        let known = self.docs.values().any(|doc| doc.path == path) || Path::new(&path).exists();
        known.then_some(Expand { q0: a, q1: b, name: Some(path), addr })
    }

    /// A name relative to the text's window directory, else `/`.
    pub fn resolve_name(&self, t: TextId, name: &str) -> String {
        if name.starts_with('/') {
            return name.to_owned();
        }
        let base = t
            .window()
            .and_then(|id| self.docs.get(&id))
            .and_then(|doc| {
                Path::new(&doc.path).parent().and_then(|p| p.to_str()).map(String::from)
            })
            .filter(|dir| !dir.is_empty())
            .unwrap_or_else(|| String::from("/"));
        crate::plumb::resolve_path(&base, name)
    }

    /// Harvey's double-click: the line when at its edge, else the word.
    pub fn double_click(&self, t: TextId, q: usize) -> RuneRange {
        let runes = self.runes_of(t);
        let q = q.min(runes.len());
        if q == 0 || runes.get(q - 1) == Some(&'\n') {
            let end = runes[q..].iter().position(|&c| c == '\n').map_or(runes.len(), |n| q + n + 1);
            return RuneRange::new(q, end);
        }
        if q == runes.len() || runes[q] == '\n' {
            let start = runes[..q].iter().rposition(|&c| c == '\n').map_or(0, |n| n + 1);
            return RuneRange::new(start, q);
        }
        let (mut a, mut b) = (q, q);
        while b < runes.len() && is_alnum(runes[b]) {
            b += 1;
        }
        while a > 0 && is_alnum(runes[a - 1]) {
            a -= 1;
        }
        RuneRange::new(a, b)
    }
}
