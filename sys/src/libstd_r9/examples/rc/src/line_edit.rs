//! Raw-mode line editor over a mockable [`TermIo`].
//!
//! The editor is a pure state machine plus byte encoding/decoding: UTF-8
//! cursor movement, arrows/Home/End/Delete, Ctrl-A/E/K/U/W, live
//! lexer-driven highlighting, ghost-text autosuggestions (history then
//! completion, accepted by Right-Arrow/Ctrl-E and word-by-word with
//! Alt-Right), Tab completion with an inline cycling menu, Ctrl-R reverse
//! search, bracketed paste and ANSI-width cursor positioning.
//!
//! [`should_use_raw`] decides whether the raw editor may replace the
//! cooked loop: in `auto` it requires a tty, a capable `TERM`/`COLORTERM`
//! and a successful `/dev/consctl` `rawon` probe.

use std::io;

use crate::complete::{CompleteEnv, CompletionMenu, complete};
use crate::config::{ColorRole, LineEditorMode, RcConfig};
use crate::highlight::{
    HighlightContext, highlight_line, menu_selected_sgr, render_line, sgr_for_role,
};
use crate::history::{History, PrefixNav};
use crate::prompt::visible_width_last_line;
use crate::sys::{Fd, STDERR, Sys};

/// The terminal seam the editor drives: one raw byte at a time, bytes
/// out, and the column count for the completion grid.
pub trait TermIo {
    /// Read one byte (`None` at EOF).
    fn read_byte(&mut self) -> io::Result<Option<u8>>;
    /// Write all of `bytes`.
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()>;
    /// Terminal columns.
    fn cols(&self) -> usize;
}

/// A raw-mode guard's marker trait: dropping the concrete guard writes
/// `rawoff` (`main.rs`'s `RawModeGuard` on r9).
pub trait RawGuard {}

/// The factory a shell installs into `State::raw_mode_factory` to enter
/// raw mode (and acquire the guard).
pub type RawModeFactory = fn() -> Option<Box<dyn RawGuard>>;

/// What one line edit produced.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum EditOutcome {
    /// A submitted line, without its trailing newline.
    Line(Vec<u8>),
    /// Ctrl-C or an interrupted read.
    Interrupted,
    /// EOF (Ctrl-D on an empty buffer or read EOF on empty).
    Eof,
}

/// Whether a terminal is known to render the editor's ANSI/24-bit output.
pub fn terminal_is_capable(term: Option<&[u8]>, colorterm: Option<&[u8]>) -> bool {
    let truecolor = colorterm.is_some_and(|value| value == b"truecolor");
    let term_ok =
        term.is_some_and(|value| value == b"r9-rio" || value == b"xterm-256color");
    truecolor || term_ok
}

/// Whether `config` requests raw mode on this terminal, before probing
/// `/dev/consctl`.
pub fn raw_requested(
    config: &RcConfig,
    is_tty: bool,
    term: Option<&[u8]>,
    colorterm: Option<&[u8]>,
) -> bool {
    if !config.enable || !is_tty {
        return false;
    }
    match config.line_editor {
        LineEditorMode::Cooked => false,
        LineEditorMode::Raw => true,
        LineEditorMode::Auto => terminal_is_capable(term, colorterm),
    }
}

/// The cooked-fallback gate: `cooked` or an incapable/untty terminal
/// never probes `/dev/consctl`; capable `auto` probes `rawon` once and
/// only uses raw when it succeeds.
pub fn should_use_raw<F: FnOnce() -> bool>(
    config: &RcConfig,
    is_tty: bool,
    term: Option<&[u8]>,
    colorterm: Option<&[u8]>,
    probe_rawon: F,
) -> bool {
    if !raw_requested(config, is_tty, term, colorterm) {
        return false;
    }
    probe_rawon()
}

/// One decoded key or bracket-paste event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Key {
    /// A Unicode scalar.
    Char(char),
    /// Enter / `\r` / `\n`.
    Enter,
    /// Backspace (DEL or BS).
    Backspace,
    /// Delete (`ESC [ 3 ~`).
    Delete,
    /// Left arrow.
    Left,
    /// Right arrow.
    Right,
    /// Up arrow.
    Up,
    /// Down arrow.
    Down,
    /// Home.
    Home,
    /// End.
    End,
    /// Tab.
    Tab,
    /// Shift-Tab.
    BackTab,
    /// Escape.
    Esc,
    /// Ctrl-A.
    CtrlA,
    /// Ctrl-E.
    CtrlE,
    /// Ctrl-K.
    CtrlK,
    /// Ctrl-U.
    CtrlU,
    /// Ctrl-W.
    CtrlW,
    /// Ctrl-R.
    CtrlR,
    /// Ctrl-C.
    CtrlC,
    /// Ctrl-D.
    CtrlD,
    /// Alt-Right.
    AltRight,
    /// Bracketed paste payload.
    Paste(Vec<u8>),
    /// An unbound sequence.
    Unknown,
}

/// Byte-to-key decoder, with one-byte pushback for `ESC` followed by a
/// normal key.
#[derive(Default)]
pub struct KeyDecoder {
    pending: Vec<u8>,
}

impl KeyDecoder {
    /// A fresh decoder.
    pub fn new() -> Self {
        Self::default()
    }

    fn read_byte(&mut self, io: &mut dyn TermIo) -> io::Result<Option<u8>> {
        if let Some(byte) = self.pending.pop() {
            return Ok(Some(byte));
        }
        io.read_byte()
    }

    /// Decode the next key, or `None` at EOF.
    pub fn next_key(&mut self, io: &mut dyn TermIo) -> io::Result<Option<Key>> {
        let Some(first) = self.read_byte(io)? else {
            return Ok(None);
        };
        match first {
            0x1b => self.escape(io),
            0x7f | 0x08 => Ok(Some(Key::Backspace)),
            b'\r' | b'\n' => Ok(Some(Key::Enter)),
            b'\t' => Ok(Some(Key::Tab)),
            0x01 => Ok(Some(Key::CtrlA)),
            0x03 => Ok(Some(Key::CtrlC)),
            0x04 => Ok(Some(Key::CtrlD)),
            0x05 => Ok(Some(Key::CtrlE)),
            0x0b => Ok(Some(Key::CtrlK)),
            0x12 => Ok(Some(Key::CtrlR)),
            0x15 => Ok(Some(Key::CtrlU)),
            0x17 => Ok(Some(Key::CtrlW)),
            0x00..=0x1f => Ok(Some(Key::Unknown)),
            0x20..=0x7e => Ok(Some(Key::Char(first as char))),
            _ => self.utf8(io, first),
        }
    }

    fn escape(&mut self, io: &mut dyn TermIo) -> io::Result<Option<Key>> {
        let Some(second) = self.read_byte(io)? else {
            return Ok(Some(Key::Esc));
        };
        match second {
            b'[' => {
                let mut params = Vec::new();
                loop {
                    let Some(byte) = self.read_byte(io)? else {
                        return Ok(Some(if params.is_empty() { Key::Esc } else { Key::Unknown }));
                    };
                    if (0x40..=0x7e).contains(&byte) {
                        let key = self.csi(&params, byte, io)?;
                        return Ok(Some(key));
                    }
                    params.push(byte);
                    if params.len() > 32 {
                        return Ok(Some(Key::Unknown));
                    }
                }
            }
            b'O' => {
                let Some(third) = self.read_byte(io)? else {
                    return Ok(Some(Key::Unknown));
                };
                Ok(Some(match third {
                    b'A' => Key::Up,
                    b'B' => Key::Down,
                    b'C' => Key::Right,
                    b'D' => Key::Left,
                    b'H' => Key::Home,
                    b'F' => Key::End,
                    _ => Key::Unknown,
                }))
            }
            other => {
                self.pending.push(other);
                Ok(Some(Key::Esc))
            }
        }
    }

    fn csi(&mut self, params: &[u8], final_byte: u8, io: &mut dyn TermIo) -> io::Result<Key> {
        let text = String::from_utf8_lossy(params);
        match (text.as_ref(), final_byte) {
            ("", b'A') => Ok(Key::Up),
            ("", b'B') => Ok(Key::Down),
            ("", b'C') => Ok(Key::Right),
            ("", b'D') => Ok(Key::Left),
            ("", b'H') => Ok(Key::Home),
            ("", b'F') => Ok(Key::End),
            ("", b'Z') => Ok(Key::BackTab),
            ("1", b'~') | ("7", b'~') => Ok(Key::Home),
            ("4", b'~') | ("8", b'~') => Ok(Key::End),
            ("3", b'~') => Ok(Key::Delete),
            ("1;3", b'C') => Ok(Key::AltRight),
            ("200", b'~') => Ok(Key::Paste(self.read_paste(io)?)),
            _ => Ok(Key::Unknown),
        }
    }

    fn read_paste(&mut self, io: &mut dyn TermIo) -> io::Result<Vec<u8>> {
        const END: &[u8] = b"\x1b[201~";
        let mut data = Vec::new();
        loop {
            let Some(byte) = self.read_byte(io)? else {
                return Ok(data);
            };
            data.push(byte);
            if data.ends_with(END) {
                data.truncate(data.len() - END.len());
                return Ok(data);
            }
        }
    }

    fn utf8(&mut self, io: &mut dyn TermIo, first: u8) -> io::Result<Option<Key>> {
        let len = match first {
            0xc0..=0xdf => 2,
            0xe0..=0xef => 3,
            0xf0..=0xf7 => 4,
            _ => return Ok(Some(Key::Unknown)),
        };
        let mut bytes = vec![first];
        while bytes.len() < len {
            let Some(byte) = self.read_byte(io)? else {
                return Ok(Some(Key::Unknown));
            };
            bytes.push(byte);
        }
        match std::str::from_utf8(&bytes)
            .ok()
            .and_then(|text| text.chars().next())
        {
            Some(ch) => Ok(Some(Key::Char(ch))),
            None => Ok(Some(Key::Unknown)),
        }
    }
}

struct PendingMenu;

struct MenuState {
    start: usize,
    end: usize,
    menu: CompletionMenu,
    original_buffer: String,
    original_cursor: usize,
}

struct SearchState {
    query: String,
    original_buffer: String,
    original_cursor: usize,
    matches: Vec<Vec<u8>>,
    index: usize,
    current: Option<String>,
}

/// The pure line-editor state machine.
pub struct LineEditor<'a> {
    config: &'a RcConfig,
    ctx: &'a HighlightContext,
    env: &'a dyn CompleteEnv,
    history: Option<&'a History>,
    buffer: String,
    cursor: usize,
    pending_menu: Option<PendingMenu>,
    menu: Option<MenuState>,
    nav: Option<PrefixNav>,
    search: Option<SearchState>,
}

impl<'a> LineEditor<'a> {
    /// A fresh editor with an empty buffer.
    pub fn new(
        config: &'a RcConfig,
        ctx: &'a HighlightContext,
        env: &'a dyn CompleteEnv,
        history: Option<&'a History>,
    ) -> Self {
        Self {
            config,
            ctx,
            env,
            history,
            buffer: String::new(),
            cursor: 0,
            pending_menu: None,
            menu: None,
            nav: None,
            search: None,
        }
    }

    /// The current edit buffer.
    pub fn buffer(&self) -> &str {
        &self.buffer
    }

    /// The cursor's byte offset.
    pub fn cursor(&self) -> usize {
        self.cursor
    }

    /// Run one line edit over `io`, rendering `prompt` and highlights.
    pub fn edit(&mut self, io: &mut dyn TermIo, prompt: &[u8]) -> io::Result<EditOutcome> {
        let mut decoder = KeyDecoder::new();
        self.render_into(io, prompt)?;
        loop {
            let key = match decoder.next_key(io) {
                Ok(Some(key)) => key,
                Ok(None) => {
                    if self.buffer.is_empty() {
                        return Ok(EditOutcome::Eof);
                    }
                    return Ok(EditOutcome::Line(self.buffer.as_bytes().to_vec()));
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                    return Ok(EditOutcome::Interrupted);
                }
                Err(error) => return Err(error),
            };
            if let Some(outcome) = self.handle_key(key) {
                return Ok(outcome);
            }
            self.render_into(io, prompt)?;
        }
    }

    fn render_into(&self, io: &mut dyn TermIo, prompt: &[u8]) -> io::Result<()> {
        let bytes = self.render(prompt, io.cols());
        io.write_all(&bytes)
    }

    /// Render the current line, ghost text, menu and cursor position.
    pub fn render(&self, prompt: &[u8], cols: usize) -> Vec<u8> {
        let cols = cols.max(1);
        if let Some(search) = &self.search {
            let mut display = String::from("(reverse-i-search)`");
            display.push_str(&search.query);
            display.push_str("': ");
            if let Some(current) = &search.current {
                display.push_str(current);
            }
            let mut out = Vec::new();
            out.extend_from_slice(b"\r\x1b[K");
            out.extend_from_slice(display.as_bytes());
            out.extend_from_slice(b"\x1b[J");
            let col = (visible_width_last_line(display.as_bytes()) + 1).min(cols).max(1);
            out.extend_from_slice(format!("\r\x1b[{col}G").as_bytes());
            return out;
        }
        let mut out = Vec::new();
        out.extend_from_slice(b"\r\x1b[K");
        out.extend_from_slice(prompt);
        let rendered_buffer = if self.config.syntax_highlight_enable {
            let spans = highlight_line(&self.buffer, self.ctx, self.config);
            render_line(&self.buffer, &spans, self.config)
        } else {
            self.buffer.clone()
        };
        out.extend_from_slice(rendered_buffer.as_bytes());
        if let Some(ghost) = self.ghost_suffix() {
            out.extend_from_slice(sgr_for_role(ColorRole::Suggestion, self.config).as_bytes());
            out.extend_from_slice(ghost.as_bytes());
            out.extend_from_slice(b"\x1b[0m");
        }
        out.extend_from_slice(b"\x1b[J");
        let mut menu_rows_drawn = 0usize;
        if let Some(menu) = &self.menu {
            let rows = menu_rows(&menu.menu.candidates, cols);
            let selected = menu.menu.selected;
            for row in &rows {
                out.extend_from_slice(b"\r\n\x1b[K");
                for (index, candidate_index) in row.iter().enumerate() {
                    if index > 0 {
                        out.extend_from_slice(b"  ");
                    }
                    let text = String::from_utf8_lossy(&menu.menu.candidates[*candidate_index]);
                    if *candidate_index == selected {
                        out.extend_from_slice(menu_selected_sgr(self.config).as_bytes());
                        out.extend_from_slice(text.as_bytes());
                        out.extend_from_slice(b"\x1b[0m");
                    } else {
                        out.extend_from_slice(text.as_bytes());
                    }
                }
            }
            menu_rows_drawn = rows.len();
        }
        let col = cursor_col(prompt, &self.buffer, self.cursor, cols);
        if menu_rows_drawn > 0 {
            out.extend_from_slice(format!("\x1b[{menu_rows_drawn}A").as_bytes());
        }
        out.extend_from_slice(b"\r");
        out.extend_from_slice(format!("\x1b[{col}G").as_bytes());
        out
    }

    fn handle_key(&mut self, key: Key) -> Option<EditOutcome> {
        if self.search.is_some() {
            return self.handle_search_key(key);
        }
        if self.menu.is_some() {
            match key {
                Key::Tab | Key::Down | Key::Right => {
                    if let Some(menu) = self.menu.as_mut() {
                        menu.menu.next();
                    }
                    self.apply_menu_preview();
                    return None;
                }
                Key::BackTab | Key::Up | Key::Left => {
                    if let Some(menu) = self.menu.as_mut() {
                        menu.menu.prev();
                    }
                    self.apply_menu_preview();
                    return None;
                }
                Key::Enter => {
                    self.close_menu_keep();
                    return None;
                }
                Key::Esc => {
                    self.close_menu_cancel();
                    return None;
                }
                other => {
                    self.close_menu_keep();
                    return self.handle_normal_key(other);
                }
            }
        }
        self.handle_normal_key(key)
    }

    fn handle_search_key(&mut self, key: Key) -> Option<EditOutcome> {
        match key {
            Key::Char(ch) => {
                if let Some(search) = self.search.as_mut() {
                    search.query.push(ch);
                }
                self.refresh_search();
            }
            Key::Backspace => {
                if let Some(search) = self.search.as_mut() {
                    search.query.pop();
                }
                self.refresh_search();
            }
            Key::CtrlR => self.start_or_cycle_search(),
            Key::Enter => self.accept_search(),
            Key::Esc => self.cancel_search(),
            Key::CtrlC => {
                self.cancel_search();
                return Some(EditOutcome::Interrupted);
            }
            _ => {}
        }
        None
    }

    fn handle_normal_key(&mut self, key: Key) -> Option<EditOutcome> {
        if !matches!(key, Key::Tab) {
            self.pending_menu = None;
        }
        match key {
            Key::Char(ch) => {
                self.nav = None;
                self.insert_char(ch);
                None
            }
            Key::Enter => Some(EditOutcome::Line(self.buffer.as_bytes().to_vec())),
            Key::Backspace => {
                self.nav = None;
                self.delete_back();
                None
            }
            Key::Delete => {
                self.nav = None;
                self.delete_forward();
                None
            }
            Key::Left => {
                self.nav = None;
                if let Some(previous) = self.prev_boundary() {
                    self.cursor = previous;
                }
                None
            }
            Key::Right => {
                if self.cursor == self.buffer.len() && self.ghost_suffix().is_some() {
                    self.accept_ghost_all();
                } else {
                    self.nav = None;
                    if let Some(next) = self.next_boundary() {
                        self.cursor = next;
                    }
                }
                None
            }
            Key::Up => {
                self.history_up();
                None
            }
            Key::Down => {
                self.history_down();
                None
            }
            Key::Home | Key::CtrlA => {
                self.nav = None;
                self.cursor = 0;
                None
            }
            Key::End => {
                self.nav = None;
                self.cursor = self.buffer.len();
                None
            }
            Key::CtrlE => {
                self.nav = None;
                if self.ghost_suffix().is_some() {
                    self.accept_ghost_all();
                } else {
                    self.cursor = self.buffer.len();
                }
                None
            }
            Key::CtrlK => {
                self.nav = None;
                self.buffer.truncate(self.cursor);
                None
            }
            Key::CtrlU => {
                self.nav = None;
                let rest = self.buffer[self.cursor..].to_string();
                self.buffer = rest;
                self.cursor = 0;
                None
            }
            Key::CtrlW => {
                self.nav = None;
                self.delete_word_before();
                None
            }
            Key::CtrlR => {
                self.start_or_cycle_search();
                None
            }
            Key::CtrlC => Some(EditOutcome::Interrupted),
            Key::CtrlD => {
                if self.buffer.is_empty() {
                    Some(EditOutcome::Eof)
                } else {
                    self.nav = None;
                    self.delete_forward();
                    None
                }
            }
            Key::Tab => {
                self.handle_tab();
                None
            }
            Key::BackTab => None,
            Key::Esc => {
                self.nav = None;
                None
            }
            Key::AltRight => {
                if self.ghost_suffix().is_some() {
                    self.accept_ghost_word();
                }
                None
            }
            Key::Paste(bytes) => {
                self.nav = None;
                let text = String::from_utf8_lossy(&bytes).replace("\r\n", "\n").replace('\r', "\n");
                self.insert_str(&text);
                None
            }
            Key::Unknown => None,
        }
    }

    fn insert_char(&mut self, ch: char) {
        self.buffer.insert(self.cursor, ch);
        self.cursor += ch.len_utf8();
    }

    fn insert_str(&mut self, text: &str) {
        self.buffer.insert_str(self.cursor, text);
        self.cursor += text.len();
    }

    fn prev_boundary(&self) -> Option<usize> {
        self.buffer[..self.cursor].char_indices().next_back().map(|(index, _)| index)
    }

    fn next_boundary(&self) -> Option<usize> {
        self.buffer[self.cursor..]
            .chars()
            .next()
            .map(|ch| self.cursor + ch.len_utf8())
    }

    fn delete_back(&mut self) {
        if let Some(previous) = self.prev_boundary() {
            self.buffer.replace_range(previous..self.cursor, "");
            self.cursor = previous;
        }
    }

    fn delete_forward(&mut self) {
        if let Some(next) = self.next_boundary() {
            self.buffer.replace_range(self.cursor..next, "");
        }
    }

    fn delete_word_before(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let prefix = &self.buffer[..self.cursor];
        let mut start = self.cursor;
        let mut seen_word = false;
        for (index, ch) in prefix.char_indices().rev() {
            if ch.is_whitespace() {
                if seen_word {
                    break;
                }
            } else {
                seen_word = true;
            }
            start = index;
        }
        self.buffer.replace_range(start..self.cursor, "");
        self.cursor = start;
    }

    fn replace_range(buffer: &str, start: usize, end: usize, replacement: &str) -> String {
        let end = end.min(buffer.len());
        let start = start.min(end);
        let mut out = String::with_capacity(buffer.len() - (end - start) + replacement.len());
        out.push_str(&buffer[..start]);
        out.push_str(replacement);
        out.push_str(&buffer[end..]);
        out
    }

    fn handle_tab(&mut self) {
        if !self.config.completions_enable {
            return;
        }
        if let Some(menu) = self.menu.as_mut() {
            menu.menu.next();
            self.apply_menu_preview();
            return;
        }
        if self.pending_menu.is_some() && self.config.completions_menu {
            if let Some(completion) = complete(&self.buffer, self.cursor, self.env, self.config) {
                let original_buffer = self.buffer.clone();
                let original_cursor = self.cursor;
                let menu = CompletionMenu::new(completion.candidates.clone());
                self.menu = Some(MenuState {
                    start: completion.start,
                    end: self.cursor,
                    menu,
                    original_buffer,
                    original_cursor,
                });
                self.pending_menu = None;
                self.nav = None;
                self.apply_menu_preview();
            }
            return;
        }
        let Some(completion) = complete(&self.buffer, self.cursor, self.env, self.config) else {
            self.pending_menu = None;
            return;
        };
        self.nav = None;
        if completion.candidates.len() == 1 {
            let candidate = String::from_utf8_lossy(&completion.candidates[0]).into_owned();
            self.buffer = Self::replace_range(&self.buffer, completion.start, self.cursor, &candidate);
            self.cursor = completion.start + candidate.len();
            self.pending_menu = None;
            return;
        }
        let current = self.buffer.get(completion.start..self.cursor).unwrap_or("").as_bytes();
        let common = completion.common_prefix.as_slice();
        let extend = common.len() >= current.len() && common.starts_with(current) && common != current;
        if extend {
            let text = String::from_utf8_lossy(common).into_owned();
            self.buffer = Self::replace_range(&self.buffer, completion.start, self.cursor, &text);
            self.cursor = completion.start + text.len();
        }
        if self.config.completions_menu {
            self.pending_menu = Some(PendingMenu);
        }
    }

    fn apply_menu_preview(&mut self) {
        let Some(menu) = self.menu.as_ref() else {
            return;
        };
        let Some(candidate) = menu.menu.selected_candidate() else {
            return;
        };
        let candidate = String::from_utf8_lossy(candidate).into_owned();
        let start = menu.start;
        let end = menu.end;
        let original = menu.original_buffer.clone();
        self.buffer = Self::replace_range(&original, start, end, &candidate);
        self.cursor = start + candidate.len();
    }

    fn close_menu_keep(&mut self) {
        self.menu = None;
        self.pending_menu = None;
        self.nav = None;
    }

    fn close_menu_cancel(&mut self) {
        if let Some(menu) = self.menu.take() {
            self.buffer = menu.original_buffer;
            self.cursor = menu.original_cursor;
        }
        self.pending_menu = None;
        self.nav = None;
    }

    fn history_up(&mut self) {
        let Some(history) = self.history else {
            return;
        };
        if !self.config.history_enable {
            return;
        }
        if self.nav.is_none() {
            let nav = PrefixNav::new(history, self.buffer.as_bytes(), self.buffer.as_bytes());
            if nav.matches().is_empty() {
                return;
            }
            self.nav = Some(nav);
        }
        let next = self.nav.as_mut().and_then(PrefixNav::up);
        if let Some(bytes) = next {
            self.buffer = String::from_utf8_lossy(&bytes).into_owned();
            self.cursor = self.buffer.len();
            self.pending_menu = None;
        }
    }

    fn history_down(&mut self) {
        if !self.config.history_enable {
            return;
        }
        let next = self.nav.as_mut().and_then(PrefixNav::down);
        if let Some(bytes) = next {
            self.buffer = String::from_utf8_lossy(&bytes).into_owned();
            self.cursor = self.buffer.len();
            self.pending_menu = None;
        }
    }

    fn start_or_cycle_search(&mut self) {
        if let Some(search) = self.search.as_mut() {
            if !search.matches.is_empty() {
                search.index = (search.index + 1) % search.matches.len();
                search.current =
                    Some(String::from_utf8_lossy(&search.matches[search.index]).into_owned());
            }
            return;
        }
        let mut search = SearchState {
            query: String::new(),
            original_buffer: self.buffer.clone(),
            original_cursor: self.cursor,
            matches: Vec::new(),
            index: 0,
            current: None,
        };
        if let Some(history) = self.history {
            search.matches = history.substring_matches(b"");
            search.current = search.matches.first().map(|entry| String::from_utf8_lossy(entry).into_owned());
        }
        self.menu = None;
        self.pending_menu = None;
        self.nav = None;
        self.search = Some(search);
    }

    fn refresh_search(&mut self) {
        let history = self.history;
        if let Some(search) = self.search.as_mut() {
            if let Some(history) = history {
                search.matches = history.substring_matches(search.query.as_bytes());
            } else {
                search.matches.clear();
            }
            search.index = 0;
            search.current = search.matches.first().map(|entry| String::from_utf8_lossy(entry).into_owned());
        }
    }

    fn accept_search(&mut self) {
        if let Some(search) = self.search.take()
            && let Some(current) = search.current
        {
            self.buffer = current;
            self.cursor = self.buffer.len();
        }
        self.pending_menu = None;
        self.nav = None;
    }

    fn cancel_search(&mut self) {
        if let Some(search) = self.search.take() {
            self.buffer = search.original_buffer;
            self.cursor = search.original_cursor;
        }
        self.pending_menu = None;
        self.nav = None;
    }

    fn ghost_suffix(&self) -> Option<String> {
        if !self.config.autosuggest_enable
            || self.cursor != self.buffer.len()
            || self.buffer.is_empty()
            || self.menu.is_some()
            || self.search.is_some()
            || self.pending_menu.is_some()
        {
            return None;
        }
        for source in &self.config.autosuggest_sources {
            match source {
                crate::config::SuggestSource::History => {
                    if self.config.history_enable
                        && let Some(history) = self.history
                        && let Some(suffix) = history.suggestion_suffix(self.buffer.as_bytes())
                    {
                        let suffix = String::from_utf8_lossy(&suffix).into_owned();
                        if !suffix.is_empty() {
                            return Some(suffix);
                        }
                    }
                }
                crate::config::SuggestSource::Completion => {
                    if self.config.completions_enable
                        && let Some(completion) =
                            complete(&self.buffer, self.cursor, self.env, self.config)
                    {
                        let prefix = self.buffer.as_bytes();
                        let common = completion.common_prefix;
                        if common.len() > prefix.len() && common.starts_with(prefix) {
                            let suffix = String::from_utf8_lossy(&common[prefix.len()..]).into_owned();
                            if !suffix.is_empty() {
                                return Some(suffix);
                            }
                        }
                        if completion.candidates.len() == 1 {
                            let candidate = &completion.candidates[0];
                            if candidate.len() > prefix.len() && candidate.starts_with(prefix) {
                                let suffix = String::from_utf8_lossy(&candidate[prefix.len()..]).into_owned();
                                if !suffix.is_empty() {
                                    return Some(suffix);
                                }
                            }
                        }
                    }
                }
            }
        }
        None
    }

    fn accept_ghost_all(&mut self) {
        if let Some(suffix) = self.ghost_suffix() {
            self.buffer.push_str(&suffix);
            self.cursor = self.buffer.len();
            self.pending_menu = None;
            self.nav = None;
        }
    }

    fn accept_ghost_word(&mut self) {
        if let Some(suffix) = self.ghost_suffix() {
            let len = ghost_word_len(&suffix);
            if len > 0 {
                let text = suffix[..len].to_string();
                self.insert_str(&text);
                self.pending_menu = None;
                self.nav = None;
            }
        }
    }
}

/// Convenience wrapper around [`LineEditor::edit`].
pub fn edit_line(
    io: &mut dyn TermIo,
    prompt: &[u8],
    config: &RcConfig,
    ctx: &HighlightContext,
    env: &dyn CompleteEnv,
    history: Option<&History>,
) -> io::Result<EditOutcome> {
    LineEditor::new(config, ctx, env, history).edit(io, prompt)
}

fn ghost_word_len(text: &str) -> usize {
    let mut len = 0usize;
    let mut seen_word = false;
    for (index, ch) in text.char_indices() {
        len = index + ch.len_utf8();
        if ch.is_whitespace() {
            if seen_word {
                return len;
            }
        } else {
            seen_word = true;
        }
    }
    len
}

fn menu_rows(candidates: &[Vec<u8>], cols: usize) -> Vec<Vec<usize>> {
    let cols = cols.max(1);
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut width = 0usize;
    for (index, candidate) in candidates.iter().enumerate() {
        let candidate_width = visible_width_last_line(candidate);
        let gap = if row.is_empty() { 0 } else { 2 };
        if !row.is_empty() && width + gap + candidate_width > cols {
            rows.push(std::mem::take(&mut row));
            width = 0;
        }
        if !row.is_empty() {
            width += 2;
        }
        width += candidate_width;
        row.push(index);
    }
    if !row.is_empty() {
        rows.push(row);
    }
    rows
}

fn cursor_col(prompt: &[u8], buffer: &str, cursor: usize, cols: usize) -> usize {
    let mut bytes = Vec::with_capacity(prompt.len() + cursor);
    bytes.extend_from_slice(prompt);
    let cursor = cursor.min(buffer.len());
    bytes.extend_from_slice(&buffer.as_bytes()[..cursor]);
    (visible_width_last_line(&bytes) + 1).min(cols.max(1)).max(1)
}

/// A [`TermIo`] over the shell's [`Sys`] descriptor `fd`, writing to
/// stderr (`mapfd` is not applied; raw mode is only for the console).
pub struct SysTermIo<'a, S: Sys> {
    sys: &'a mut S,
    fd: Fd,
    cols: usize,
}

impl<'a, S: Sys> SysTermIo<'a, S> {
    /// Wrap `sys` for reading `fd` and writing output to [`STDERR`].
    pub fn new(sys: &'a mut S, fd: Fd, cols: usize) -> Self {
        Self { sys, fd, cols }
    }
}

impl<S: Sys> TermIo for SysTermIo<'_, S> {
    fn read_byte(&mut self) -> io::Result<Option<u8>> {
        let mut byte = [0u8; 1];
        loop {
            match self.sys.read(self.fd, &mut byte) {
                Ok(0) => return Ok(None),
                Ok(_) => return Ok(Some(byte[0])),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => return Err(error),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => continue,
                Err(error) => return Err(error),
            }
        }
    }

    fn write_all(&mut self, mut bytes: &[u8]) -> io::Result<()> {
        while !bytes.is_empty() {
            match self.sys.write(STDERR, bytes) {
                Ok(0) => return Ok(()),
                Ok(count) => bytes = &bytes[count..],
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    fn cols(&self) -> usize {
        self.cols
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)]
    use std::cell::RefCell;
    use std::collections::{BTreeMap, VecDeque};
    use std::rc::Rc;

    use super::*;
    use crate::complete::CompleteEnv;
    use crate::config::RcConfig;
    use crate::highlight::HighlightEnv;
    use crate::history::History;

    struct MockIo {
        input: VecDeque<u8>,
        output: Vec<u8>,
        cols: usize,
    }

    impl MockIo {
        fn new(input: &[u8], cols: usize) -> Self {
            Self { input: input.iter().copied().collect(), output: Vec::new(), cols }
        }
    }

    impl TermIo for MockIo {
        fn read_byte(&mut self) -> io::Result<Option<u8>> {
            Ok(self.input.pop_front())
        }
        fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.output.extend_from_slice(bytes);
            Ok(())
        }
        fn cols(&self) -> usize {
            self.cols
        }
    }

    struct EmptyHighlightEnv;

    impl HighlightEnv for EmptyHighlightEnv {
        fn is_function(&self, _name: &[u8]) -> bool {
            false
        }
        fn env_names(&self) -> Vec<Vec<u8>> {
            Vec::new()
        }
        fn path_dirs(&self) -> Vec<Vec<u8>> {
            Vec::new()
        }
        fn list_dir(&self, _dir: &[u8]) -> Vec<Vec<u8>> {
            Vec::new()
        }
        fn stat_mode(&self, _path: &[u8]) -> Option<u32> {
            None
        }
    }

    #[derive(Default)]
    struct MockCompleteEnv {
        vars: Vec<Vec<u8>>,
        functions: Vec<Vec<u8>>,
        path_dirs: Vec<Vec<u8>>,
        dirs: BTreeMap<Vec<u8>, Vec<Vec<u8>>>,
        modes: BTreeMap<Vec<u8>, u32>,
    }

    impl MockCompleteEnv {
        fn with_commands(commands: &[&str]) -> Self {
            let mut env = Self::default();
            env.path_dirs = vec![b"/bin".to_vec()];
            env.dirs.insert(
                b"/bin".to_vec(),
                commands.iter().map(|command| command.as_bytes().to_vec()).collect(),
            );
            for command in commands {
                let mut path = b"/bin/".to_vec();
                path.extend_from_slice(command.as_bytes());
                env.modes.insert(path, 0o755);
            }
            env
        }
    }

    impl CompleteEnv for MockCompleteEnv {
        fn env_vars(&self) -> Vec<Vec<u8>> {
            self.vars.clone()
        }
        fn functions(&self) -> Vec<Vec<u8>> {
            self.functions.clone()
        }
        fn path_dirs(&self) -> Vec<Vec<u8>> {
            self.path_dirs.clone()
        }
        fn list_dir(&self, dir: &[u8]) -> Vec<Vec<u8>> {
            self.dirs.get(dir).cloned().unwrap_or_default()
        }
        fn stat_mode(&self, path: &[u8]) -> Option<u32> {
            self.modes.get(path).copied()
        }
    }

    fn drive(
        input: &[u8],
        prompt: &[u8],
        config: &RcConfig,
        env: &dyn CompleteEnv,
        history: Option<&History>,
    ) -> (EditOutcome, Vec<u8>) {
        drive_cols(input, prompt, config, env, history, 80)
    }

    fn drive_cols(
        input: &[u8],
        prompt: &[u8],
        config: &RcConfig,
        env: &dyn CompleteEnv,
        history: Option<&History>,
        cols: usize,
    ) -> (EditOutcome, Vec<u8>) {
        let ctx = HighlightContext::new(EmptyHighlightEnv);
        let mut io = MockIo::new(input, cols);
        let mut editor = LineEditor::new(config, &ctx, env, history);
        let outcome = editor.edit(&mut io, prompt).expect("edit");
        (outcome, io.output)
    }

    fn encode_keys(keys: &[Key]) -> Vec<u8> {
        let mut out = Vec::new();
        for key in keys {
            match key {
                Key::Char(ch) => {
                    let mut buf = [0u8; 4];
                    out.extend_from_slice(ch.encode_utf8(&mut buf).as_bytes());
                }
                Key::Enter => out.push(b'\r'),
                Key::Backspace => out.push(0x7f),
                Key::Delete => out.extend_from_slice(b"\x1b[3~"),
                Key::Left => out.extend_from_slice(b"\x1b[D"),
                Key::Right => out.extend_from_slice(b"\x1b[C"),
                Key::Up => out.extend_from_slice(b"\x1b[A"),
                Key::Down => out.extend_from_slice(b"\x1b[B"),
                Key::Home => out.extend_from_slice(b"\x1b[H"),
                Key::End => out.extend_from_slice(b"\x1b[F"),
                Key::Tab => out.push(b'\t'),
                Key::BackTab => out.extend_from_slice(b"\x1b[Z"),
                Key::Esc => out.push(0x1b),
                Key::CtrlA => out.push(0x01),
                Key::CtrlE => out.push(0x05),
                Key::CtrlK => out.push(0x0b),
                Key::CtrlU => out.push(0x15),
                Key::CtrlW => out.push(0x17),
                Key::CtrlR => out.push(0x12),
                Key::CtrlC => out.push(0x03),
                Key::CtrlD => out.push(0x04),
                Key::AltRight => out.extend_from_slice(b"\x1b[1;3C"),
                Key::Paste(data) => {
                    out.extend_from_slice(b"\x1b[200~");
                    out.extend_from_slice(data);
                    out.extend_from_slice(b"\x1b[201~");
                }
                Key::Unknown => {}
            }
        }
        out
    }

    fn line(outcome: EditOutcome) -> String {
        match outcome {
            EditOutcome::Line(bytes) => String::from_utf8(bytes).expect("utf8"),
            other => panic!("expected line, got {other:?}"),
        }
    }

    fn contains(haystack: &[u8], needle: &[u8]) -> bool {
        !needle.is_empty() && haystack.windows(needle.len()).any(|window| window == needle)
    }

    #[test]
    fn typing_and_enter_returns_the_line() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let (outcome, output) = drive(b"echo hi\r", b"> ", &config, &env, None);
        assert_eq!(line(outcome), "echo hi");
        assert!(output.starts_with(b"\r\x1b[K> "));
    }

    #[test]
    fn utf8_is_edited_by_scalar() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let input = encode_keys(&[
            Key::Char('é'),
            Key::Char('日'),
            Key::Left,
            Key::Backspace,
            Key::Left,
            Key::Char('x'),
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "x日");
    }

    #[test]
    fn arrows_and_home_end_move_by_scalar() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let input = encode_keys(&[
            Key::Char('a'),
            Key::Char('c'),
            Key::Left,
            Key::Char('b'),
            Key::Home,
            Key::Char('>'),
            Key::End,
            Key::Left,
            Key::Char('d'),
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), ">abdc");
    }

    #[test]
    fn delete_and_backspace_remove_scalars() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let input = encode_keys(&[
            Key::Char('a'),
            Key::Char('日'),
            Key::Char('b'),
            Key::Home,
            Key::Delete,
            Key::End,
            Key::Backspace,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "日");
    }

    #[test]
    fn ctrl_a_e_k_u_editing() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let input = encode_keys(&[
            Key::Char('a'),
            Key::Char('b'),
            Key::Char('c'),
            Key::CtrlA,
            Key::CtrlE,
            Key::Char('d'),
            Key::CtrlU,
            Key::Char('x'),
            Key::Char('y'),
            Key::Char('z'),
            Key::Left,
            Key::CtrlK,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "xy");
    }

    #[test]
    fn ctrl_w_deletes_the_previous_word() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let input = encode_keys(&[
            Key::Char('e'),
            Key::Char('c'),
            Key::Char('h'),
            Key::Char('o'),
            Key::Char(' '),
            Key::Char('f'),
            Key::Char('o'),
            Key::Char('o'),
            Key::CtrlW,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "echo ");
    }

    #[test]
    fn ctrl_c_interrupts_and_ctrl_d_eofs_on_empty() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let (outcome, _) = drive(&[0x03], b"> ", &config, &env, None);
        assert_eq!(outcome, EditOutcome::Interrupted);
        let (outcome, _) = drive(&[0x04], b"> ", &config, &env, None);
        assert_eq!(outcome, EditOutcome::Eof);
        let input = encode_keys(&[
            Key::Char('a'),
            Key::Char('b'),
            Key::Left,
            Key::CtrlD,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "a", "Ctrl-D on a non-empty line deletes forward");
    }

    #[test]
    fn eof_with_partial_buffer_submits_it() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let (outcome, _) = drive(b"echo", b"> ", &config, &env, None);
        assert_eq!(line(outcome), "echo");
    }

    #[test]
    fn live_redraw_emits_truecolor_highlight_sgr() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::with_commands(&["ls"]);
        let (outcome, output) = drive(b"ls 'hi'\r", b"> ", &config, &env, None);
        assert_eq!(line(outcome), "ls 'hi'");
        assert!(contains(&output, b"\x1b[38;2;"), "truecolor SGR");
        assert!(contains(&output, b"\x1b[38;2;158"), "string color");
        assert!(contains(&output, b"\x1b[0m"), "resets");
    }

    #[test]
    fn ansi16_fallback_has_no_24bit_sgr() {
        let mut config = RcConfig::default();
        config.true_color = false;
        let env = MockCompleteEnv::with_commands(&["ls"]);
        let (_, output) = drive(b"ls\r", b"> ", &config, &env, None);
        assert!(contains(&output, b"\x1b["));
        assert!(!contains(&output, b"\x1b[38;2;"));
    }

    #[test]
    fn disabled_highlighting_renders_plain_text() {
        let mut config = RcConfig::default();
        config.syntax_highlight_enable = false;
        let env = MockCompleteEnv::with_commands(&["ls"]);
        let (_, output) = drive(b"ls\r", b"> ", &config, &env, None);
        assert!(!contains(&output, b"\x1b[38;2;"));
        assert!(contains(&output, b"ls"));
    }

    #[test]
    fn cursor_position_uses_ansi_aware_prompt_width() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let prompt = b"\x1b[31m> \x1b[0m";
        let (_, output) = drive(b"ab\r", prompt, &config, &env, None);
        assert!(output.windows(4).any(|window| window == b"\x1b[4G"), "after 'a': 2+1+1");
        assert!(output.windows(4).any(|window| window == b"\x1b[5G"), "after 'ab': 2+2+1");
    }

    #[test]
    fn cursor_position_counts_wide_cjk_cells() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let input = encode_keys(&[Key::Char('日'), Key::Enter]);
        let (_, output) = drive(&input, b"> ", &config, &env, None);
        assert!(output.windows(4).any(|window| window == b"\x1b[5G"), "2 + 2 + 1");
    }

    #[test]
    fn ghost_text_from_history_renders_and_right_arrow_accepts() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let mut history = History::default();
        history.add(b"echo hello");
        let input = encode_keys(&[Key::Char('e'), Key::Char('c'), Key::Right, Key::Enter]);
        let (outcome, output) = drive(&input, b"> ", &config, &env, Some(&history));
        assert_eq!(line(outcome), "echo hello");
        assert!(contains(&output, b"ho hello"));
        assert!(contains(&output, b"\x1b[2;38;2;86"), "dim suggestion SGR");
    }

    #[test]
    fn ctrl_e_accepts_ghost_text() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let mut history = History::default();
        history.add(b"printenv");
        let input = encode_keys(&[Key::Char('p'), Key::CtrlE, Key::Enter]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, Some(&history));
        assert_eq!(line(outcome), "printenv");
    }

    #[test]
    fn alt_right_accepts_one_ghost_word_at_a_time() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let mut history = History::default();
        history.add(b"echo hello world");
        let input = encode_keys(&[
            Key::Char('e'),
            Key::Char('c'),
            Key::AltRight,
            Key::AltRight,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, Some(&history));
        assert_eq!(line(outcome), "echo hello ");
    }

    #[test]
    fn completion_fallback_provides_ghost_text() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::with_commands(&["echo"]);
        let (outcome, output) = drive(b"ec\x05\r", b"> ", &config, &env, None);
        assert_eq!(line(outcome), "echo");
        assert!(contains(&output, b"ho"));
    }

    #[test]
    fn autosuggest_respects_sources_and_enable() {
        let mut history = History::default();
        history.add(b"echo hello");
        let env = MockCompleteEnv::with_commands(&["printf"]);
        let mut config = RcConfig::default();
        config.autosuggest_sources = vec![crate::config::SuggestSource::Completion];
        let (_, output) = drive(b"e\x05\r", b"> ", &config, &env, Some(&history));
        assert!(!contains(&output, b"hello"), "history source disabled");
        let mut off = RcConfig::default();
        off.autosuggest_enable = false;
        let (_, output) = drive(b"e\x05\r", b"> ", &off, &env, Some(&history));
        assert!(!contains(&output, b"hello"));
    }

    #[test]
    fn tab_completes_single_command_candidate() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::with_commands(&["git", "ls"]);
        let input = encode_keys(&[Key::Char('g'), Key::Char('i'), Key::Tab, Key::Enter]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "git");
    }

    #[test]
    fn tab_inserts_common_prefix_then_menu_cycles_and_accepts() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::with_commands(&["git", "grep"]);
        let input = encode_keys(&[
            Key::Char('g'),
            Key::Tab,
            Key::Tab,
            Key::Tab,
            Key::Enter,
            Key::Enter,
        ]);
        let (outcome, output) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "grep");
        assert!(contains(&output, b"git"));
        assert!(contains(&output, b"grep"));
        assert!(contains(&output, b"\x1b[38;2;"), "menu selected style");
    }

    #[test]
    fn menu_shift_tab_and_arrows_cycle() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::with_commands(&["alpha", "beta", "gamma"]);
        let input = encode_keys(&[
            Key::Char('a'),
            Key::Char('l'),
            Key::Tab,
            Key::Tab,
            Key::BackTab,
            Key::Down,
            Key::Enter,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "alpha");
        let input = encode_keys(&[
            Key::Char('a'),
            Key::Char('l'),
            Key::Tab,
            Key::Tab,
            Key::Down,
            Key::Enter,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "alpha");
    }

    #[test]
    fn menu_esc_cancels_and_restores_buffer() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::with_commands(&["alpha", "alpine"]);
        let input = encode_keys(&[
            Key::Char('a'),
            Key::Char('l'),
            Key::Tab,
            Key::Tab,
            Key::Esc,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "alp");
    }

    #[test]
    fn menu_disabled_does_not_open_on_repeated_tab() {
        let mut config = RcConfig::default();
        config.completions_menu = false;
        let env = MockCompleteEnv::with_commands(&["alpha", "alpine"]);
        let input = encode_keys(&[
            Key::Char('a'),
            Key::Char('l'),
            Key::Tab,
            Key::Tab,
            Key::Enter,
        ]);
        let (outcome, output) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "alp");
        assert!(!contains(&output, b"pine"));
    }

    #[test]
    fn tab_completes_variables_and_quoted_directories() {
        let config = RcConfig::default();
        let mut env = MockCompleteEnv::default();
        env.vars = vec![b"path".to_vec(), b"home".to_vec()];
        env.dirs.insert(b".".to_vec(), vec![b"bar dir".to_vec()]);
        env.modes.insert(b"bar dir".to_vec(), crate::sys::DMDIR | 0o755);
        let input = encode_keys(&[
            Key::Char('e'),
            Key::Char('c'),
            Key::Char('h'),
            Key::Char('o'),
            Key::Char(' '),
            Key::Char('$'),
            Key::Char('p'),
            Key::Tab,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "echo $path");
        let input = encode_keys(&[
            Key::Char('c'),
            Key::Char('a'),
            Key::Char('t'),
            Key::Char(' '),
            Key::Char('b'),
            Key::Char('a'),
            Key::Tab,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "cat 'bar dir/'");
    }

    #[test]
    fn ctrl_r_searches_and_accepts_on_enter() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let mut history = History::default();
        history.add(b"echo hi");
        history.add(b"git status");
        let input = encode_keys(&[
            Key::CtrlR,
            Key::Char('s'),
            Key::Char('t'),
            Key::Enter,
            Key::Enter,
        ]);
        let (outcome, output) = drive(&input, b"> ", &config, &env, Some(&history));
        assert_eq!(line(outcome), "git status");
        assert!(contains(&output, b"(reverse-i-search)`st'"));
        assert!(contains(&output, b"git status"));
    }

    #[test]
    fn ctrl_r_cycles_matches() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let mut history = History::default();
        history.add(b"echo one");
        history.add(b"echo two");
        let input = encode_keys(&[
            Key::CtrlR,
            Key::Char('e'),
            Key::Char('c'),
            Key::CtrlR,
            Key::Enter,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, Some(&history));
        assert_eq!(line(outcome), "echo one");
    }

    #[test]
    fn ctrl_r_esc_restores_draft() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let mut history = History::default();
        history.add(b"git status");
        let input = encode_keys(&[
            Key::Char('a'),
            Key::Char('b'),
            Key::Char('c'),
            Key::CtrlR,
            Key::Char('g'),
            Key::Esc,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, Some(&history));
        assert_eq!(line(outcome), "abc");
    }

    #[test]
    fn bracketed_paste_inserts_without_submitting() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let input = encode_keys(&[
            Key::Paste(b"echo a\necho b".to_vec()),
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "echo a\necho b");
        let input = encode_keys(&[Key::Paste(b"ls -l".to_vec()), Key::Enter]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, None);
        assert_eq!(line(outcome), "ls -l");
    }

    #[test]
    fn up_and_down_navigate_prefix_filtered_history() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::default();
        let mut history = History::default();
        history.add(b"git status");
        history.add(b"ls");
        history.add(b"git log");
        let input = encode_keys(&[
            Key::Char('g'), Key::Char('i'), Key::Char('t'), Key::Char(' '),
            Key::Up,
            Key::Up,
            Key::Down,
            Key::Down,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, Some(&history));
        assert_eq!(line(outcome), "git ");
        let input = encode_keys(&[
            Key::Char('g'), Key::Char('i'), Key::Char('t'), Key::Char(' '),
            Key::Up,
            Key::Up,
            Key::Enter,
        ]);
        let (outcome, _) = drive(&input, b"> ", &config, &env, Some(&history));
        assert_eq!(line(outcome), "git status");
    }

    #[test]
    fn interrupt_from_term_io_maps_to_interrupted() {
        struct InterruptIo;
        impl TermIo for InterruptIo {
            fn read_byte(&mut self) -> io::Result<Option<u8>> {
                Err(io::Error::new(io::ErrorKind::Interrupted, "note"))
            }
            fn write_all(&mut self, _bytes: &[u8]) -> io::Result<()> {
                Ok(())
            }
            fn cols(&self) -> usize {
                80
            }
        }
        let ctx = HighlightContext::new(EmptyHighlightEnv);
        let env = MockCompleteEnv::default();
        let config = RcConfig::default();
        let mut io = InterruptIo;
        let mut editor = LineEditor::new(&config, &ctx, &env, None);
        assert_eq!(editor.edit(&mut io, b"> ").expect("edit"), EditOutcome::Interrupted);
    }

    #[test]
    fn should_use_raw_gates_auto_on_tty_capability_and_probe() {
        let config = RcConfig::default();
        let calls = Rc::new(RefCell::new(0usize));
        let probe = || {
            *calls.borrow_mut() += 1;
            true
        };
        assert!(!should_use_raw(&config, false, Some(b"r9-rio"), Some(b"truecolor"), probe));
        assert_eq!(*calls.borrow(), 0, "not a tty never probes");
        assert!(!should_use_raw(&config, true, Some(b"dumb"), None, probe));
        assert_eq!(*calls.borrow(), 0, "incapable TERM never probes");
        assert!(!should_use_raw(&config, true, None, None, probe));
        assert_eq!(*calls.borrow(), 0, "missing TERM/COLORTERM stays cooked");
        assert!(should_use_raw(&config, true, Some(b"r9-rio"), None, probe));
        assert!(should_use_raw(&config, true, Some(b"xterm-256color"), None, probe));
        assert!(should_use_raw(&config, true, None, Some(b"truecolor"), probe));
        assert!(!should_use_raw(&config, true, Some(b"r9-rio"), None, || false));
    }

    #[test]
    fn should_use_raw_respects_mode_and_enable() {
        let mut config = RcConfig::default();
        config.line_editor = LineEditorMode::Cooked;
        let mut probed = false;
        assert!(!should_use_raw(
            &config,
            true,
            Some(b"r9-rio"),
            Some(b"truecolor"),
            || {
                probed = true;
                true
            }
        ));
        assert!(!probed, "cooked never probes consctl");
        config.line_editor = LineEditorMode::Raw;
        assert!(should_use_raw(&config, true, Some(b"dumb"), None, || true));
        assert!(!should_use_raw(&config, false, Some(b"dumb"), None, || true));
        config.enable = false;
        assert!(!should_use_raw(&config, true, Some(b"r9-rio"), Some(b"truecolor"), || true));
    }

    #[test]
    fn raw_requested_matches_capability_rules() {
        let config = RcConfig::default();
        assert!(raw_requested(&config, true, Some(b"r9-rio"), None));
        assert!(raw_requested(&config, true, None, Some(b"truecolor")));
        assert!(!raw_requested(&config, false, Some(b"r9-rio"), Some(b"truecolor")));
        assert!(terminal_is_capable(Some(b"xterm-256color"), None));
        assert!(!terminal_is_capable(Some(b"vt100"), Some(b"8bit")));
    }

    #[test]
    fn key_decoder_handles_escape_sequences_and_pushback() {
        let mut io = MockIo::new(b"\x1b[A\x1b[1;3C\x1b[Z\x1b[3~\x1b[H\x1b[F\x1b]x", 80);
        let mut decoder = KeyDecoder::new();
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::Up));
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::AltRight));
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::BackTab));
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::Delete));
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::Home));
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::End));
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::Esc));
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::Char(']')));
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::Char('x')));
        assert_eq!(decoder.next_key(&mut io).unwrap(), None);
    }

    #[test]
    fn key_decoder_reads_utf8_and_ss3_keys() {
        let mut io = MockIo::new("é\x1bOA\x1bOB\x1bOC\x1bOD".as_bytes(), 80);
        let mut decoder = KeyDecoder::new();
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::Char('é')));
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::Up));
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::Down));
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::Right));
        assert_eq!(decoder.next_key(&mut io).unwrap(), Some(Key::Left));
    }

    #[test]
    fn menu_grid_wraps_to_columns() {
        let candidates = vec![b"alpha".to_vec(), b"beta".to_vec(), b"gamma".to_vec()];
        let rows = menu_rows(&candidates, 12);
        assert_eq!(rows, vec![vec![0, 1], vec![2]]);
        assert_eq!(menu_rows(&[], 10), Vec::<Vec<usize>>::new());
    }

    #[test]
    fn ghost_word_breaks_at_whitespace() {
        assert_eq!(ghost_word_len("hello world"), 6);
        assert_eq!(ghost_word_len("hello"), 5);
        assert_eq!(ghost_word_len(" x y"), 3);
        assert_eq!(ghost_word_len(""), 0);
    }

    #[test]
    fn render_returns_to_edit_line_after_menu() {
        let config = RcConfig::default();
        let env = MockCompleteEnv::with_commands(&["alpha", "alpine"]);
        let ctx = HighlightContext::new(EmptyHighlightEnv);
        let mut io = MockIo::new(&encode_keys(&[Key::Char('a'), Key::Char('l'), Key::Tab, Key::Tab]), 80);
        let mut editor = LineEditor::new(&config, &ctx, &env, None);
        let _ = editor.edit(&mut io, b"> ").unwrap_or(EditOutcome::Eof);
        assert!(contains(&io.output, b"\x1b[1A"));
        assert!(contains(&io.output, b"\r\n"));
    }
}
