//! Plain `rc` console mouse editing (design §5 "Delivery"): B1 selects, B1+B2
//! cuts (history and prompt are copy-only), B1+B3 pastes the shared snarf,
//! B2 asks for the editing menu and B3 for the window menu.  Pure; the caller
//! maps points to [`TextPos`] with [`crate::console_layout::ConsoleLayout::hit`].

#![forbid(unsafe_code)]

use std::borrow::Cow;
use std::ops::Range;

use r9_draw::geom::Point;

use crate::console_layout::{TextPos, VisualRow};
use crate::pointer::LogicalSample;

const B1: u8 = 1;
const B2: u8 = 2;
const B3: u8 = 4;

/// The console text: read-only history lines, then one active line made of a
/// read-only `prompt` (the transcript partial) followed by the editable `input`.
pub trait ShellText {
    fn history_len(&self) -> usize;
    fn history_line(&self, n: usize) -> &str;
    fn prompt(&self) -> &str;
    fn input(&self) -> &str;
    /// Cursor as a char index into `input`.
    fn cursor(&self) -> usize;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ShellAction {
    /// Replace the shared snarf buffer.
    SetSnarf(String),
    /// Replace the editor text; `cursor` is a char index.
    EditLine {
        text: String,
        cursor: usize,
    },
    OpenEditMenu(Point),
    OpenWindowMenu(Point),
    /// Submit this line as if typed and followed by newline.
    Submit(String),
    /// Harvey's `wplumb`: the selection, or the word at `click` chars into `data`.
    Plumb { data: String, click: Option<usize> },
    /// Raw-mode (`consctl rawon`) B1+B3 paste: inject as a bracketed paste.
    PasteRaw(String),
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EditItem {
    Cut,
    Paste,
    Snarf,
    Plumb,
    Send,
}

impl EditItem {
    pub fn label(self) -> &'static str {
        match self {
            EditItem::Cut => "cut",
            EditItem::Paste => "paste",
            EditItem::Snarf => "snarf",
            EditItem::Plumb => "plumb",
            EditItem::Send => "send",
        }
    }
}

/// The B2 editing menu, top to bottom, in Harvey's `menu2str` order.
pub const EDIT_MENU: [EditItem; 5] =
    [EditItem::Cut, EditItem::Paste, EditItem::Snarf, EditItem::Plumb, EditItem::Send];

/// A selection between two text positions in either order.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct Selection {
    pub anchor: TextPos,
    pub head: TextPos,
}

impl Selection {
    fn at(pos: TextPos) -> Self {
        Selection { anchor: pos, head: pos }
    }

    pub fn ordered(&self) -> (TextPos, TextPos) {
        (self.anchor.min(self.head), self.anchor.max(self.head))
    }

    pub fn is_empty(&self) -> bool {
        self.anchor == self.head
    }

    /// Byte range of `row.text` to paint with the selection roles.
    pub fn row_span(&self, row: &VisualRow) -> Option<Range<usize>> {
        let (s, e) = self.ordered();
        if row.line < s.line || row.line > e.line {
            return None;
        }
        let lo = if row.line == s.line { s.offset } else { 0 };
        let hi = if row.line == e.line { e.offset } else { usize::MAX };
        let end = row.start + row.text.len();
        let (a, b) = (lo.max(row.start), hi.min(end));
        (a < b).then(|| a - row.start..b - row.start)
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
enum Gesture {
    #[default]
    Idle,
    Select,
    Chorded,
    Menu,
}

#[derive(Clone, Debug, Default)]
pub struct ShellEditor {
    sel: Option<Selection>,
    held: u8,
    gesture: Gesture,
}

impl ShellEditor {
    /// Consume one logical sample whose point maps to `pos`; `snarf` is the shared buffer.
    pub fn pointer<T: ShellText + ?Sized>(
        &mut self,
        text: &T,
        s: &LogicalSample,
        pos: TextPos,
        snarf: &str,
    ) -> Vec<ShellAction> {
        self.pointer_mode(text, s, pos, snarf, false)
    }

    /// As [`Self::pointer`], with `raw_paste` routing B1+B3 paste to [`ShellAction::PasteRaw`].
    pub fn pointer_mode<T: ShellText + ?Sized>(
        &mut self,
        text: &T,
        s: &LogicalSample,
        pos: TextPos,
        snarf: &str,
        raw_paste: bool,
    ) -> Vec<ShellAction> {
        if s.wheel.is_some() {
            return Vec::new();
        }
        let pos = clamp(text, pos);
        let buttons = s.buttons & (B1 | B2 | B3);
        let pressed = buttons & !self.held;
        self.held = buttons;
        let mut out = Vec::new();
        match self.gesture {
            Gesture::Idle if pressed & B1 != 0 => {
                self.sel = Some(Selection::at(pos));
                self.gesture = Gesture::Select;
            }
            Gesture::Idle if pressed & B2 != 0 => {
                self.gesture = Gesture::Menu;
                out.push(ShellAction::OpenEditMenu(Point::new(s.x, s.y)));
            }
            Gesture::Idle if pressed & B3 != 0 => {
                self.gesture = Gesture::Menu;
                out.push(ShellAction::OpenWindowMenu(Point::new(s.x, s.y)));
            }
            Gesture::Select if buttons & !B1 == 0 => {
                if let Some(sel) = &mut self.sel {
                    sel.head = pos;
                }
            }
            _ => {}
        }
        if matches!(self.gesture, Gesture::Select | Gesture::Chorded) && buttons & B1 != 0 {
            if pressed & B2 != 0 {
                self.gesture = Gesture::Chorded;
                out.extend(self.cut(text));
            }
            if pressed & B3 != 0 {
                self.gesture = Gesture::Chorded;
                out.extend(self.paste(text, snarf, raw_paste));
            }
        }
        if buttons == 0 {
            self.gesture = Gesture::Idle;
        }
        out
    }

    /// Run a chosen editing-menu item.
    pub fn menu<T: ShellText + ?Sized>(
        &mut self,
        text: &T,
        item: EditItem,
        snarf: &str,
    ) -> Vec<ShellAction> {
        self.menu_mode(text, item, snarf, false)
    }

    /// As [`Self::menu`], with `raw_paste` routing Paste to [`ShellAction::PasteRaw`].
    pub fn menu_mode<T: ShellText + ?Sized>(
        &mut self,
        text: &T,
        item: EditItem,
        snarf: &str,
        raw_paste: bool,
    ) -> Vec<ShellAction> {
        match item {
            EditItem::Cut => self.cut(text),
            EditItem::Paste => self.paste(text, snarf, raw_paste),
            EditItem::Snarf => self
                .selected_text(text)
                .filter(|s| !s.is_empty())
                .map(ShellAction::SetSnarf)
                .into_iter()
                .collect(),
            EditItem::Plumb => vec![self.plumb(text)],
            EditItem::Send => self.send(text, snarf),
        }
    }

    /// Forget any gesture in progress (capture lost, focus moved).
    pub fn reset(&mut self) {
        self.held = 0;
        self.gesture = Gesture::Idle;
    }

    /// The selection clamped to the current text.
    pub fn selection<T: ShellText + ?Sized>(&self, text: &T) -> Option<Selection> {
        self.sel.map(|s| Selection { anchor: clamp(text, s.anchor), head: clamp(text, s.head) })
    }

    pub fn set_selection(&mut self, sel: Option<Selection>) {
        self.sel = sel;
    }

    pub fn selected_text<T: ShellText + ?Sized>(&self, text: &T) -> Option<String> {
        let (s, e) = self.selection(text)?.ordered();
        Some(extract(text, s, e))
    }

    /// Shift the selection after `n` history lines were trimmed from the front.
    pub fn lines_dropped(&mut self, n: usize) {
        let shift = |p: TextPos| match p.line.checked_sub(n) {
            Some(line) => TextPos { line, offset: p.offset },
            None => TextPos::default(),
        };
        if let Some(sel) = &mut self.sel {
            *sel = Selection { anchor: shift(sel.anchor), head: shift(sel.head) };
        }
    }

    fn cut<T: ShellText + ?Sized>(&mut self, text: &T) -> Vec<ShellAction> {
        let Some(sel) = self.selection(text).filter(|s| !s.is_empty()) else {
            return Vec::new();
        };
        let (s, e) = sel.ordered();
        let mut out = vec![ShellAction::SetSnarf(extract(text, s, e))];
        if let Some(r) = editable(text, s, e).filter(|r| !r.is_empty()) {
            let mut input = text.input().to_string();
            input.replace_range(r.clone(), "");
            let cursor = input[..r.start].chars().count();
            out.push(ShellAction::EditLine { text: input, cursor });
            self.sel = Some(Selection::at(active_pos(text, r.start)));
        }
        out
    }

    fn paste<T: ShellText + ?Sized>(
        &mut self,
        text: &T,
        snarf: &str,
        raw_paste: bool,
    ) -> Vec<ShellAction> {
        if snarf.is_empty() {
            return Vec::new();
        }
        if raw_paste {
            self.sel = None;
            return vec![ShellAction::PasteRaw(snarf.to_string())];
        }
        let r = self
            .selection(text)
            .and_then(|sel| {
                let (s, e) = sel.ordered();
                editable(text, s, e)
            })
            .unwrap_or_else(|| {
                let at = byte_offset(text.input(), text.cursor());
                at..at
            });
        let mut input = text.input().to_string();
        input.replace_range(r.clone(), snarf);
        let end = r.start + snarf.len();
        let cursor = input[..end].chars().count();
        self.sel =
            Some(Selection { anchor: active_pos(text, r.start), head: active_pos(text, end) });
        vec![ShellAction::EditLine { text: input, cursor }]
    }

    fn plumb<T: ShellText + ?Sized>(&self, text: &T) -> ShellAction {
        let sel = self.selection(text);
        if let Some((s, e)) = sel.filter(|s| !s.is_empty()).map(|s| s.ordered()) {
            return ShellAction::Plumb { data: extract(text, s, e), click: None };
        }
        let at = sel.map_or_else(|| active_pos(text, byte_offset(text.input(), text.cursor())), |s| s.anchor);
        let l = line(text, at.line);
        let (p0, p1) = word_at(&l, at.offset);
        ShellAction::Plumb { data: l[p0..p1].to_string(), click: Some(l[p0..at.offset].chars().count()) }
    }

    fn send<T: ShellText + ?Sized>(&mut self, text: &T, snarf: &str) -> Vec<ShellAction> {
        let mut out = Vec::new();
        let chosen = match self.selected_text(text).filter(|s| !s.is_empty()) {
            Some(sel) => {
                out.push(ShellAction::SetSnarf(sel.clone()));
                sel
            }
            None => snarf.to_string(),
        };
        let mut line = format!("{}{}", text.input(), chosen);
        if line.ends_with('\n') {
            line.pop();
        }
        self.sel = None;
        out.push(ShellAction::Submit(line));
        out
    }
}

fn line<T: ShellText + ?Sized>(text: &T, n: usize) -> Cow<'_, str> {
    if n < text.history_len() {
        Cow::Borrowed(text.history_line(n))
    } else {
        Cow::Owned(format!("{}{}", text.prompt(), text.input()))
    }
}

fn clamp<T: ShellText + ?Sized>(text: &T, pos: TextPos) -> TextPos {
    let n = pos.line.min(text.history_len());
    let l = line(text, n);
    let mut offset = pos.offset.min(l.len());
    while !l.is_char_boundary(offset) {
        offset -= 1;
    }
    TextPos { line: n, offset }
}

fn extract<T: ShellText + ?Sized>(text: &T, s: TextPos, e: TextPos) -> String {
    let mut out = String::new();
    for n in s.line..=e.line {
        let l = line(text, n);
        let lo = if n == s.line { s.offset } else { 0 };
        let hi = if n == e.line { e.offset } else { l.len() };
        if n > s.line {
            out.push('\n');
        }
        out.push_str(&l[lo..hi]);
    }
    out
}

/// The editable part of `s..e` as a byte range of `input`; a collapsed selection inside input counts.
fn editable<T: ShellText + ?Sized>(text: &T, s: TextPos, e: TextPos) -> Option<Range<usize>> {
    let (h, p) = (text.history_len(), text.prompt().len());
    if e.line < h || e.offset < p {
        return None;
    }
    let a = if s.line < h { 0 } else { s.offset.saturating_sub(p) };
    let b = e.offset - p;
    (a < b || s == e).then_some(a..b)
}

fn active_pos<T: ShellText + ?Sized>(text: &T, input_offset: usize) -> TextPos {
    TextPos { line: text.history_len(), offset: text.prompt().len() + input_offset }
}

/// The run around byte `at` bounded by blank, tab and newline, as `wplumb` widens an empty selection.
pub fn word_at(l: &str, at: usize) -> (usize, usize) {
    let blank = |c: char| matches!(c, ' ' | '\t' | '\n');
    let p0 = l[..at].rfind(blank).map_or(0, |i| i + 1);
    let p1 = l[at..].find(blank).map_or(l.len(), |i| at + i);
    (p0, p1)
}

fn byte_offset(s: &str, chars: usize) -> usize {
    s.char_indices().nth(chars).map_or(s.len(), |(at, _)| at)
}
