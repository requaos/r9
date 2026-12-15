//! Authentic Plan 9 `rio` desktop over `/dev/draw`, `/dev/mouse`, and `/dev/cons`.
//!
//! Windows are bare bordered frames running a persistent `/bin/rc -i` shell
//! (no titlebars, no window buttons, no top panel).  Button 3 opens the classic
//! `rio` menu (`New`, `Resize`, `Move`, `Delete`, `Hide`, plus hidden windows);
//! border edges move windows, border corners resize them, and exiting a
//! window's `rc` shell (`exit` or Ctrl-D) closes its window.

use std::collections::{BTreeMap, VecDeque};
use std::fs::File;
use std::io::{self, Read, Write};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex, mpsc};

use guitools::canvas::Draw;
use guitools::pixel::{Image, Rgba};
use r9_draw::color::{Color, RGBA32};
use r9_draw::display::{Display, DrawTransport, FsDrawTransport};
use r9_draw::geom::{Point, Rectangle, ZP};
use r9_draw::input::{BUTTON_1, BUTTON_3, Keyboardctl, MouseEvent, Mousectl};

use crate::windev::{WinDevNotice, WinDevShared, serve_window_dev};
use crate::window::{BORDER_PX, MIN_WIN_H, MIN_WIN_W, WinId, WindowManager};

pub const PROMPT: &str = "term% ";
const SCROLL_W: i32 = 12;
const WIN_PAD: i32 = 6;
const CELL_W: i32 = 12;
const CELL_H: i32 = 18;
const TEXT_SCALE: i32 = 2;
const SMALL_CHAR_W: i32 = 6;
const BORDER_GRAB: i32 = BORDER_PX + 3;
const CORNER_GRAB: i32 = 18;
const MENU_W: i32 = 124;
const MENU_ITEM_H: i32 = 22;
const CURSOR_W: i32 = 12;
const CURSOR_H: i32 = 16;
const MAX_TRANSCRIPT_LINES: usize = 2048;
const MAX_INPUT_CHARS: usize = 16 * 1024;

// Classic Plan 9 rio palette (true RGBA matching devdraw's RGBA32 wire order).
const COL_DESKTOP: Rgba = Rgba::new(119, 119, 119);
const COL_FOCUS_BORDER: Rgba = Rgba::new(85, 170, 170);
const COL_IDLE_BORDER: Rgba = Rgba::new(158, 238, 238);
const COL_WIN_BG: Rgba = Rgba::WHITE;
const COL_WIN_FG: Rgba = Rgba::BLACK;
const COL_SCROLL_BG: Rgba = Rgba::new(204, 204, 204);
const COL_SCROLL_THUMB: Rgba = Rgba::new(119, 119, 119);
const COL_SCROLL_RULE: Rgba = Rgba::new(136, 136, 136);
const COL_MENU_BG: Rgba = Rgba::new(234, 255, 234);
const COL_MENU_BORDER: Rgba = Rgba::new(68, 136, 68);
const COL_MENU_HOVER: Rgba = Rgba::new(68, 136, 68);
const COL_MENU_TEXT: Rgba = Rgba::BLACK;
const COL_SWEEP: Rgba = Rgba::new(220, 48, 48);

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct LineEditor {
    text: String,
    cursor: usize,
}

impl LineEditor {
    pub fn text(&self) -> &str {
        &self.text
    }

    pub fn cursor(&self) -> usize {
        self.cursor
    }

    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    pub fn insert(&mut self, ch: char) {
        if self.text.chars().count() >= MAX_INPUT_CHARS || ch.is_control() {
            return;
        }
        let at = byte_offset(&self.text, self.cursor);
        self.text.insert(at, ch);
        self.cursor += 1;
    }

    pub fn backspace(&mut self) {
        if self.cursor == 0 {
            return;
        }
        let start = byte_offset(&self.text, self.cursor - 1);
        let end = byte_offset(&self.text, self.cursor);
        self.text.replace_range(start..end, "");
        self.cursor -= 1;
    }

    pub fn delete(&mut self) {
        if self.cursor >= self.text.chars().count() {
            return;
        }
        let start = byte_offset(&self.text, self.cursor);
        let end = byte_offset(&self.text, self.cursor + 1);
        self.text.replace_range(start..end, "");
    }

    pub fn left(&mut self) {
        self.cursor = self.cursor.saturating_sub(1);
    }

    pub fn right(&mut self) {
        self.cursor = (self.cursor + 1).min(self.text.chars().count());
    }

    pub fn home(&mut self) {
        self.cursor = 0;
    }

    pub fn end(&mut self) {
        self.cursor = self.text.chars().count();
    }

    pub fn kill_before_cursor(&mut self) {
        let end = byte_offset(&self.text, self.cursor);
        self.text.replace_range(..end, "");
        self.cursor = 0;
    }

    pub fn kill_word(&mut self) {
        let before: Vec<char> = self.text.chars().take(self.cursor).collect();
        let mut start = before.len();
        while start > 0 && before[start - 1].is_whitespace() {
            start -= 1;
        }
        while start > 0 && !before[start - 1].is_whitespace() {
            start -= 1;
        }
        let first = byte_offset(&self.text, start);
        let last = byte_offset(&self.text, self.cursor);
        self.text.replace_range(first..last, "");
        self.cursor = start;
    }

    pub fn take(&mut self) -> String {
        self.cursor = 0;
        std::mem::take(&mut self.text)
    }

    /// Apply one raw console rune. `Some(true)` submits, `Some(false)` signals
    /// EOF (Ctrl-D on an empty line), and `None` edits or ignores the rune.
    pub fn handle_rune(&mut self, rune: char) -> Option<bool> {
        match rune {
            '\n' | '\r' => return Some(true),
            '\u{04}' if self.is_empty() => return Some(false),
            '\u{01}' => self.home(),
            '\u{02}' => self.left(),
            '\u{04}' => self.delete(),
            '\u{05}' => self.end(),
            '\u{06}' => self.right(),
            '\u{08}' | '\u{7f}' => self.backspace(),
            '\u{15}' => self.kill_before_cursor(),
            '\u{17}' => self.kill_word(),
            ch if !ch.is_control() => self.insert(ch),
            _ => {}
        }
        None
    }
}

fn byte_offset(text: &str, char_index: usize) -> usize {
    text.char_indices().nth(char_index).map_or(text.len(), |(at, _)| at)
}

#[derive(Clone, Debug, Default)]
pub struct Transcript {
    lines: VecDeque<String>,
    partial: String,
}

impl Transcript {
    pub fn push(&mut self, text: &str) {
        for ch in text.chars() {
            match ch {
                '\n' => {
                    self.lines.push_back(std::mem::take(&mut self.partial));
                    while self.lines.len() > MAX_TRANSCRIPT_LINES {
                        self.lines.pop_front();
                    }
                }
                '\r' => self.partial.clear(),
                '\t' => {
                    let count = self.partial.chars().count();
                    for _ in 0..8 - count % 8 {
                        self.partial.push(' ');
                    }
                }
                '\u{08}' => {
                    self.partial.pop();
                }
                ch if !ch.is_control() => self.partial.push(ch),
                _ => {}
            }
        }
    }

    pub fn finish_line(&mut self) {
        if !self.partial.is_empty() {
            self.push("\n");
        }
    }

    pub fn wrapped_lines(&self, prompt: &str, editor: &LineEditor, cols: usize) -> Vec<String> {
        let mut out = Vec::new();
        for line in &self.lines {
            wrap_line(line, cols, &mut out);
        }
        if !self.partial.is_empty() {
            wrap_line(&self.partial, cols, &mut out);
        }
        let input = format!("{prompt}{}", editor.text());
        wrap_line(&input, cols, &mut out);
        out
    }

    /// Wrap lines for a live shell whose prompt lives in `self.partial`: the
    /// current `editor` text appends directly onto `self.partial` on one line.
    pub fn wrapped_live_lines(&self, editor: &LineEditor, cols: usize) -> (Vec<String>, usize, usize) {
        let mut out = Vec::new();
        for line in &self.lines {
            wrap_line(line, cols, &mut out);
        }
        let base_row = out.len();
        let active = format!("{}{}", self.partial, editor.text());
        let cursor_chars = self.partial.chars().count() + editor.cursor();
        let cols = cols.max(1);
        wrap_line(&active, cols, &mut out);
        let cursor_row = (base_row + cursor_chars / cols).min(out.len().saturating_sub(1));
        let cursor_col = cursor_chars % cols;
        (out, cursor_row, cursor_col)
    }
}

pub fn wrap_line(line: &str, cols: usize, out: &mut Vec<String>) {
    let cols = cols.max(1);
    let mut current = String::new();
    let mut used = 0;
    for ch in line.chars() {
        if used == cols {
            out.push(std::mem::take(&mut current));
            used = 0;
        }
        current.push(ch);
        used += 1;
    }
    out.push(current);
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ConsoleLayout {
    pub width: i32,
    pub height: i32,
    pub text_x: i32,
    pub text_y: i32,
    pub cols: usize,
    pub rows: usize,
}

impl ConsoleLayout {
    pub fn new(rect: Rectangle) -> Self {
        let width = rect.dx().max(1);
        let height = rect.dy().max(1);
        let usable_w = (width - 2 * WIN_PAD).max(1);
        let usable_h = (height - 2 * WIN_PAD).max(1);
        Self {
            width,
            height,
            text_x: rect.min.x + WIN_PAD,
            text_y: rect.min.y + WIN_PAD,
            cols: (usable_w / CELL_W).max(1) as usize,
            rows: (usable_h / CELL_H).max(1) as usize,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DesktopModel {
    pub transcript: Transcript,
    pub editor: LineEditor,
    pub mouse: MouseEvent,
    pub scrollback: usize,
}

impl Default for DesktopModel {
    fn default() -> Self {
        Self {
            transcript: Transcript::default(),
            editor: LineEditor::default(),
            mouse: MouseEvent::default(),
            scrollback: 0,
        }
    }
}

impl DesktopModel {
    pub fn submit(&mut self) -> String {
        let command = self.editor.take();
        self.transcript.push(&format!("{PROMPT}{command}\n"));
        self.scrollback = 0;
        command
    }

    pub fn output(&mut self, text: &str) {
        self.transcript.push(text);
        self.transcript.finish_line();
        self.scrollback = 0;
    }

    pub fn scroll(&mut self, delta: i32, cols: usize, rows: usize) {
        let count = self.transcript.wrapped_lines(PROMPT, &self.editor, cols).len();
        let maximum = count.saturating_sub(rows);
        self.scrollback = if delta < 0 {
            (self.scrollback + delta.unsigned_abs() as usize).min(maximum)
        } else {
            self.scrollback.saturating_sub(delta as usize)
        };
    }
}

/// Inner content rectangle of a frameless Plan 9 rio window (no titlebar).
pub fn window_inner_rect(outer: Rectangle) -> Rectangle {
    let x0 = outer.min.x + BORDER_PX;
    let y0 = outer.min.y + BORDER_PX;
    Rectangle::from_coords(x0, y0, (outer.max.x - BORDER_PX).max(x0), (outer.max.y - BORDER_PX).max(y0))
}

fn window_scrollbar_rect(outer: Rectangle) -> Rectangle {
    let inner = window_inner_rect(outer);
    Rectangle::from_coords(inner.min.x, inner.min.y, (inner.min.x + SCROLL_W).min(inner.max.x), inner.max.y)
}

fn window_text_rect(outer: Rectangle) -> Rectangle {
    let inner = window_inner_rect(outer);
    let x0 = (inner.min.x + SCROLL_W + 1).min(inner.max.x);
    Rectangle::from_coords(x0, inner.min.y, inner.max.x, inner.max.y)
}

/// Per-window terminal state owned by [`WindowedDesktop`].
#[derive(Clone, Debug, Default)]
pub struct TermWindow {
    pub transcript: Transcript,
    pub editor: LineEditor,
    pub scrollback: usize,
    /// True while a GUI client inside this window owns `/dev/mouse` or raw `/dev/cons`.
    pub gui_active: bool,
}

impl TermWindow {
    fn scroll(&mut self, delta: i32, cols: usize, rows: usize) {
        let (lines, _, _) = self.transcript.wrapped_live_lines(&self.editor, cols);
        let maximum = lines.len().saturating_sub(rows);
        self.scrollback = if delta < 0 {
            (self.scrollback + delta.unsigned_abs() as usize).min(maximum)
        } else {
            self.scrollback.saturating_sub(delta as usize)
        };
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction {
    New,
    Resize,
    Move,
    Delete,
    Hide,
    Unhide(WinId),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MenuItem {
    pub label: String,
    pub action: MenuAction,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ContextMenu {
    pub origin: Point,
    pub items: Vec<MenuItem>,
    pub hovered: Option<usize>,
    pub opened_with_b3: bool,
}

impl ContextMenu {
    fn rect(&self) -> Rectangle {
        let h = (self.items.len() as i32 * MENU_ITEM_H + 4).max(MENU_ITEM_H + 4);
        Rectangle::from_coords(self.origin.x, self.origin.y, self.origin.x + MENU_W, self.origin.y + h)
    }

    fn hit_index(&self, pt: Point) -> Option<usize> {
        let r = self.rect();
        if !r.contains(pt) {
            return None;
        }
        let row = (pt.y - (r.min.y + 2)) / MENU_ITEM_H;
        if row >= 0 && (row as usize) < self.items.len() { Some(row as usize) } else { None }
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ResizeCorner {
    NW,
    NE,
    SW,
    SE,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum BorderHit {
    Corner(ResizeCorner),
    Edge,
    Inside,
}

fn classify_window_hit(rect: Rectangle, pt: Point) -> BorderHit {
    let near_left = pt.x - rect.min.x < BORDER_GRAB;
    let near_right = rect.max.x - pt.x <= BORDER_GRAB;
    let near_top = pt.y - rect.min.y < BORDER_GRAB;
    let near_bottom = rect.max.y - pt.y <= BORDER_GRAB;
    if !(near_left || near_right || near_top || near_bottom) {
        return BorderHit::Inside;
    }
    let c_left = pt.x - rect.min.x < CORNER_GRAB;
    let c_right = rect.max.x - pt.x <= CORNER_GRAB;
    let c_top = pt.y - rect.min.y < CORNER_GRAB;
    let c_bottom = rect.max.y - pt.y <= CORNER_GRAB;
    if c_left && c_top {
        BorderHit::Corner(ResizeCorner::NW)
    } else if c_right && c_top {
        BorderHit::Corner(ResizeCorner::NE)
    } else if c_left && c_bottom {
        BorderHit::Corner(ResizeCorner::SW)
    } else if c_right && c_bottom {
        BorderHit::Corner(ResizeCorner::SE)
    } else {
        BorderHit::Edge
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum PickTarget {
    Resize,
    Move,
    Delete,
    Hide,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DragMode {
    None,
    Moving { id: WinId, offset: Point, button: i32 },
    Resizing { id: WinId, corner: ResizeCorner, anchor: Point, orig: Rectangle },
    SweepNew { start: Option<Point>, current: Point, button: i32 },
    SweepResize { id: WinId, start: Option<Point>, current: Point, button: i32 },
    Picking(PickTarget),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopAction {
    None,
    SpawnShell { win_id: WinId, rect: Rectangle },
    SendInput { win_id: WinId, data: String },
    CloseStdin { win_id: WinId },
    KillShell { win_id: WinId },
    ForwardCons { win_id: WinId, rune: char },
    ForwardMouse { win_id: WinId, event: MouseEvent },
}

/// Complete Plan 9 `rio` desktop state (pure, host-testable).
pub struct WindowedDesktop {
    pub wm: WindowManager,
    pub terms: BTreeMap<WinId, TermWindow>,
    pub mouse: MouseEvent,
    pub prev_buttons: i32,
    pub drag: DragMode,
    pub menu: Option<ContextMenu>,
}

impl WindowedDesktop {
    /// Create a desktop with one initial windowed `rc` frame and return its id.
    pub fn new(screen: Rectangle) -> (Self, WinId) {
        let screen = screen.canonical();
        let wm = WindowManager::new(screen);
        let mut desktop = Self {
            wm,
            terms: BTreeMap::new(),
            mouse: MouseEvent {
                xy: Point::new(screen.dx() / 2, screen.dy() / 2),
                ..MouseEvent::default()
            },
            prev_buttons: 0,
            drag: DragMode::None,
            menu: None,
        };
        let initial = desktop.initial_window_rect();
        let id = desktop.alloc_term_window(Some(initial));
        (desktop, id)
    }

    fn initial_window_rect(&self) -> Rectangle {
        let s = self.wm.screen();
        let w = ((s.dx() * 2) / 3).clamp(MIN_WIN_W.max(360).min(s.dx()), s.dx());
        let h = ((s.dy() * 3) / 5).clamp(MIN_WIN_H.max(240).min(s.dy()), s.dy());
        let x0 = s.min.x + ((s.dx() - w) / 4).max(24).min((s.dx() - w).max(0));
        let y0 = s.min.y + ((s.dy() - h) / 4).max(24).min((s.dy() - h).max(0));
        self.wm.clamp_outer(Rectangle::from_coords(x0, y0, x0 + w, y0 + h))
    }

    fn default_new_rect(&self) -> Rectangle {
        let s = self.wm.screen();
        let count = self.terms.len() as i32;
        let step = (count % 8) * 28;
        let w = ((s.dx() * 3) / 5).clamp(MIN_WIN_W.max(320).min(s.dx()), s.dx());
        let h = ((s.dy() * 3) / 5).clamp(MIN_WIN_H.max(220).min(s.dy()), s.dy());
        let x0 = s.min.x + 36 + step;
        let y0 = s.min.y + 36 + step;
        self.wm.clamp_outer(Rectangle::from_coords(x0, y0, x0 + w, y0 + h))
    }

    pub fn alloc_term_window(&mut self, rect: Option<Rectangle>) -> WinId {
        let chosen = rect.unwrap_or_else(|| self.default_new_rect());
        let spec = format!("-r {} {} {} {}", chosen.min.x, chosen.min.y, chosen.max.x, chosen.max.y);
        let id = self.wm.alloc_window("rc", &spec);
        if let Some(win) = self.wm.window_mut(id) {
            win.label = format!("rc {id}");
        }
        self.terms.insert(id, TermWindow::default());
        id
    }

    pub fn remove_window(&mut self, id: WinId) -> bool {
        let existed = self.wm.close_window(id);
        self.terms.remove(&id);
        if matches!(
            self.drag,
            DragMode::Moving { id: d, .. }
                | DragMode::Resizing { id: d, .. }
                | DragMode::SweepResize { id: d, .. }
                if d == id
        ) {
            self.drag = DragMode::None;
        }
        existed
    }

    pub fn resize_screen(&mut self, rect: Rectangle) {
        self.wm.resize_screen(rect);
        self.menu = None;
        self.drag = DragMode::None;
    }

    pub fn apply_shell_output(&mut self, win_id: WinId, text: &str) -> bool {
        let Some(term) = self.terms.get_mut(&win_id) else { return false };
        if text.is_empty() {
            return false;
        }
        term.transcript.push(text);
        term.scrollback = 0;
        true
    }

    pub fn handle_rune(&mut self, rune: char) -> (DesktopAction, bool) {
        if rune == '\x1b' && (self.menu.is_some() || self.drag != DragMode::None) {
            self.menu = None;
            self.drag = DragMode::None;
            return (DesktopAction::None, true);
        }
        if rune == '\u{0e}' {
            // Ctrl-N convenience shortcut to open a new cascaded rc window.
            self.menu = None;
            self.drag = DragMode::None;
            let id = self.alloc_term_window(None);
            let rect = self.wm.window(id).map(|w| w.rect).unwrap_or_else(|| self.wm.screen());
            return (DesktopAction::SpawnShell { win_id: id, rect }, true);
        }
        let Some(focused) = self.wm.focused() else {
            return (DesktopAction::None, false);
        };
        let Some(term) = self.terms.get_mut(&focused) else {
            return (DesktopAction::None, false);
        };
        if term.gui_active {
            return (DesktopAction::ForwardCons { win_id: focused, rune }, false);
        }
        match term.editor.handle_rune(rune) {
            Some(true) => {
                let mut line = term.editor.take();
                line.push('\n');
                term.transcript.push(&line);
                term.scrollback = 0;
                (DesktopAction::SendInput { win_id: focused, data: line }, true)
            }
            Some(false) => {
                // Ctrl-D on an empty line: send EOF to rc; rc exits and closes the window.
                (DesktopAction::CloseStdin { win_id: focused }, false)
            }
            None => (DesktopAction::None, true),
        }
    }

    /// Apply a mouse event. Returns `(action, scene_dirty)`.
    pub fn handle_mouse(&mut self, event: MouseEvent) -> (DesktopAction, bool) {
        let prev_b = self.prev_buttons;
        let curr_b = event.buttons;
        let b1_down = (curr_b & BUTTON_1) != 0 && (prev_b & BUTTON_1) == 0;
        let b1_held = (curr_b & BUTTON_1) != 0;
        let b1_up = (curr_b & BUTTON_1) == 0 && (prev_b & BUTTON_1) != 0;
        let b3_down = (curr_b & BUTTON_3) != 0 && (prev_b & BUTTON_3) == 0;
        let b3_held = (curr_b & BUTTON_3) != 0;
        let b3_up = (curr_b & BUTTON_3) == 0 && (prev_b & BUTTON_3) != 0;
        let pt = event.xy;
        self.mouse = event;
        self.prev_buttons = curr_b;

        let mut dirty = false;

        // Scroll wheel scrolls hovered (or focused) window.
        let scroll = event.scroll_direction();
        if scroll != 0 {
            let target = self.wm.hit_test(pt).or_else(|| self.wm.focused());
            if let Some(id) = target
                && let Some(rect) = self.wm.window(id).map(|w| w.rect)
                && let Some(term) = self.terms.get_mut(&id)
            {
                let layout = ConsoleLayout::new(window_text_rect(rect));
                term.scroll(-scroll, layout.cols, layout.rows);
                dirty = true;
            }
        }

        // Active Button-3 rio menu (supports both Plan 9 hold-B3-release and right-click then left-click).
        if let Some(mut menu) = self.menu.take() {
            let new_hover = menu.hit_index(pt);
            if new_hover != menu.hovered {
                menu.hovered = new_hover;
                dirty = true;
            }
            let commit_b3 = menu.opened_with_b3 && b3_up && new_hover.is_some();
            let commit_b1 = b1_down;
            if commit_b3 || commit_b1 {
                if let Some(idx) = new_hover {
                    let action = menu.items[idx].action.clone();
                    self.activate_menu_action(action, pt);
                }
                return (DesktopAction::None, true);
            }
            if b3_down {
                self.open_menu_at(pt);
                return (DesktopAction::None, true);
            }
            self.menu = Some(menu);
            return (DesktopAction::None, dirty);
        }

        // Ongoing drag / sweep / pick modes.
        match self.drag {
            DragMode::Moving { id, offset, button } => {
                let held = (curr_b & button) != 0;
                let released = (curr_b & button) == 0 && (prev_b & button) != 0;
                if held {
                    if let Some(rect) = self.wm.window(id).map(|w| w.rect) {
                        let nx = pt.x - offset.x;
                        let ny = pt.y - offset.y;
                        let moved = Rectangle::from_coords(nx, ny, nx + rect.dx(), ny + rect.dy());
                        if moved != rect {
                            self.wm.set_geometry(id, moved);
                            dirty = true;
                        }
                    }
                }
                if released || !held {
                    self.drag = DragMode::None;
                    dirty = true;
                }
                return (DesktopAction::None, dirty);
            }
            DragMode::Resizing { id, corner, anchor, orig } => {
                if b1_held {
                    let dx = pt.x - anchor.x;
                    let dy = pt.y - anchor.y;
                    let resized = match corner {
                        ResizeCorner::SE => Rectangle::from_coords(
                            orig.min.x,
                            orig.min.y,
                            (orig.max.x + dx).max(orig.min.x + MIN_WIN_W),
                            (orig.max.y + dy).max(orig.min.y + MIN_WIN_H),
                        ),
                        ResizeCorner::NE => Rectangle::from_coords(
                            orig.min.x,
                            (orig.min.y + dy).min(orig.max.y - MIN_WIN_H),
                            (orig.max.x + dx).max(orig.min.x + MIN_WIN_W),
                            orig.max.y,
                        ),
                        ResizeCorner::SW => Rectangle::from_coords(
                            (orig.min.x + dx).min(orig.max.x - MIN_WIN_W),
                            orig.min.y,
                            orig.max.x,
                            (orig.max.y + dy).max(orig.min.y + MIN_WIN_H),
                        ),
                        ResizeCorner::NW => Rectangle::from_coords(
                            (orig.min.x + dx).min(orig.max.x - MIN_WIN_W),
                            (orig.min.y + dy).min(orig.max.y - MIN_WIN_H),
                            orig.max.x,
                            orig.max.y,
                        ),
                    };
                    if self.wm.window(id).is_some_and(|w| w.rect != resized) {
                        self.wm.set_geometry(id, resized);
                        dirty = true;
                    }
                }
                if b1_up || !b1_held {
                    self.drag = DragMode::None;
                    dirty = true;
                }
                return (DesktopAction::None, dirty);
            }
            DragMode::SweepNew { start, button, .. } => {
                if start.is_none() {
                    let btn = if b3_down {
                        BUTTON_3
                    } else if b1_down {
                        BUTTON_1
                    } else {
                        0
                    };
                    if btn != 0 {
                        self.drag = DragMode::SweepNew { start: Some(pt), current: pt, button: btn };
                        return (DesktopAction::None, true);
                    }
                    return (DesktopAction::None, dirty);
                }
                if let Some(s) = start {
                    let held = (curr_b & button) != 0;
                    if held {
                        self.drag = DragMode::SweepNew { start: Some(s), current: pt, button };
                        return (DesktopAction::None, true);
                    }
                    let swept = Rectangle::from_coords(s.x, s.y, pt.x, pt.y).canonical();
                    let rect = if swept.dx() >= 40 && swept.dy() >= 40 {
                        Some(self.wm.clamp_outer(swept))
                    } else {
                        None
                    };
                    self.drag = DragMode::None;
                    let id = self.alloc_term_window(rect);
                    let placed = self.wm.window(id).map(|w| w.rect).unwrap_or_else(|| self.wm.screen());
                    return (DesktopAction::SpawnShell { win_id: id, rect: placed }, true);
                }
                return (DesktopAction::None, dirty);
            }
            DragMode::SweepResize { id, start, button, .. } => {
                if start.is_none() {
                    let btn = if b3_down {
                        BUTTON_3
                    } else if b1_down {
                        BUTTON_1
                    } else {
                        0
                    };
                    if btn != 0 {
                        self.drag =
                            DragMode::SweepResize { id, start: Some(pt), current: pt, button: btn };
                        return (DesktopAction::None, true);
                    }
                    return (DesktopAction::None, dirty);
                }
                if let Some(s) = start {
                    let held = (curr_b & button) != 0;
                    if held {
                        self.drag =
                            DragMode::SweepResize { id, start: Some(s), current: pt, button };
                        return (DesktopAction::None, true);
                    }
                    let swept = Rectangle::from_coords(s.x, s.y, pt.x, pt.y).canonical();
                    if swept.dx() >= 40 && swept.dy() >= 40 {
                        self.wm.set_geometry(id, swept);
                    }
                    self.drag = DragMode::None;
                    return (DesktopAction::None, true);
                }
                return (DesktopAction::None, dirty);
            }
            DragMode::Picking(target) => {
                let pick_btn = if b3_down {
                    BUTTON_3
                } else if b1_down {
                    BUTTON_1
                } else {
                    0
                };
                if pick_btn != 0 {
                    if let Some(id) = self.wm.hit_test(pt) {
                        match target {
                            PickTarget::Resize => {
                                self.wm.focus_and_raise(id);
                                self.drag = DragMode::SweepResize {
                                    id,
                                    start: None,
                                    current: pt,
                                    button: 0,
                                };
                                return (DesktopAction::None, true);
                            }
                            PickTarget::Move => {
                                self.wm.focus_and_raise(id);
                                if let Some(rect) = self.wm.window(id).map(|w| w.rect) {
                                    self.drag = DragMode::Moving {
                                        id,
                                        offset: Point::new(pt.x - rect.min.x, pt.y - rect.min.y),
                                        button: pick_btn,
                                    };
                                } else {
                                    self.drag = DragMode::None;
                                }
                                return (DesktopAction::None, true);
                            }
                            PickTarget::Hide => {
                                self.wm.hide_window(id);
                                self.drag = DragMode::None;
                                return (DesktopAction::None, true);
                            }
                            PickTarget::Delete => {
                                self.drag = DragMode::None;
                                self.remove_window(id);
                                return (DesktopAction::KillShell { win_id: id }, true);
                            }
                        }
                    } else {
                        self.drag = DragMode::None;
                        return (DesktopAction::None, true);
                    }
                }
                let _ = b3_held;
                return (DesktopAction::None, dirty);
            }
            DragMode::None => {}
        }

        // Right-click inside an active GUI window goes to that GUI app; on desktop/border/rc it opens the rio menu.
        if b3_down {
            if let Some(id) = self.wm.hit_test(pt)
                && self.terms.get(&id).is_some_and(|t| t.gui_active)
                && let Some(rect) = self.wm.window(id).map(|w| w.rect)
                && classify_window_hit(rect, pt) == BorderHit::Inside
            {
                let was_focused = self.wm.focused() == Some(id);
                self.wm.focus_and_raise(id);
                return (DesktopAction::ForwardMouse { win_id: id, event }, !was_focused || dirty);
            }
            self.open_menu_at(pt);
            return (DesktopAction::None, true);
        }

        // Left-click on a window: focus/raise, border edge moves, border corner resizes, scrollbar scrolls (or forward to GUI app).
        if b1_down {
            if let Some(id) = self.wm.hit_test(pt) {
                let was_focused = self.wm.focused() == Some(id);
                self.wm.focus_and_raise(id);
                let Some(rect) = self.wm.window(id).map(|w| w.rect) else {
                    return (DesktopAction::None, !was_focused || dirty);
                };
                match classify_window_hit(rect, pt) {
                    BorderHit::Corner(corner) => {
                        self.drag = DragMode::Resizing { id, corner, anchor: pt, orig: rect };
                        return (DesktopAction::None, true);
                    }
                    BorderHit::Edge => {
                        self.drag = DragMode::Moving {
                            id,
                            offset: Point::new(pt.x - rect.min.x, pt.y - rect.min.y),
                            button: BUTTON_1,
                        };
                        return (DesktopAction::None, true);
                    }
                    BorderHit::Inside => {
                        if self.terms.get(&id).is_some_and(|t| t.gui_active) {
                            return (
                                DesktopAction::ForwardMouse { win_id: id, event },
                                !was_focused || dirty,
                            );
                        }
                        let sb = window_scrollbar_rect(rect);
                        if sb.contains(pt)
                            && let Some(term) = self.terms.get_mut(&id)
                        {
                            let layout = ConsoleLayout::new(window_text_rect(rect));
                            let mid = sb.min.y + sb.dy() / 2;
                            let step = (layout.rows / 3).max(1) as i32;
                            term.scroll(if pt.y < mid { -step } else { step }, layout.cols, layout.rows);
                            return (DesktopAction::None, true);
                        }
                        return (DesktopAction::None, !was_focused || dirty);
                    }
                }
            }
        }

        // Plain motion / button release inside a focused GUI window forwards to its /dev/mouse.
        if let Some(focused) = self.wm.focused()
            && self.terms.get(&focused).is_some_and(|t| t.gui_active)
            && let Some(rect) = self.wm.window(focused).map(|w| w.rect)
            && window_inner_rect(rect).contains(pt)
        {
            return (DesktopAction::ForwardMouse { win_id: focused, event }, dirty);
        }

        (DesktopAction::None, dirty)
    }

    fn open_menu_at(&mut self, pt: Point) {
        let mut items = vec![
            MenuItem { label: "New".into(), action: MenuAction::New },
            MenuItem { label: "Resize".into(), action: MenuAction::Resize },
            MenuItem { label: "Move".into(), action: MenuAction::Move },
            MenuItem { label: "Delete".into(), action: MenuAction::Delete },
            MenuItem { label: "Hide".into(), action: MenuAction::Hide },
        ];
        for (&id, win) in self.wm.windows() {
            if win.hidden {
                items.push(MenuItem { label: win.label.clone(), action: MenuAction::Unhide(id) });
            }
        }
        let screen = self.wm.screen();
        let h = items.len() as i32 * MENU_ITEM_H + 4;
        let x = pt.x.clamp(screen.min.x, (screen.max.x - MENU_W).max(screen.min.x));
        let y = pt.y.clamp(screen.min.y, (screen.max.y - h).max(screen.min.y));
        self.menu = Some(ContextMenu {
            origin: Point::new(x, y),
            items,
            hovered: None,
            opened_with_b3: true,
        });
    }

    fn activate_menu_action(&mut self, action: MenuAction, pt: Point) {
        match action {
            MenuAction::New => {
                self.drag = DragMode::SweepNew { start: None, current: pt, button: 0 };
            }
            MenuAction::Resize => self.drag = DragMode::Picking(PickTarget::Resize),
            MenuAction::Move => self.drag = DragMode::Picking(PickTarget::Move),
            MenuAction::Delete => self.drag = DragMode::Picking(PickTarget::Delete),
            MenuAction::Hide => self.drag = DragMode::Picking(PickTarget::Hide),
            MenuAction::Unhide(id) => self.wm.unhide_window(id),
        }
    }

    pub fn sweep_outline(&self) -> Option<Rectangle> {
        match self.drag {
            DragMode::SweepNew { start: Some(s), current, .. }
            | DragMode::SweepResize { start: Some(s), current, .. } => {
                Some(Rectangle::from_coords(s.x, s.y, current.x, current.y).canonical())
            }
            _ => None,
        }
    }
}

struct LiveWindow {
    stdin: Option<ChildStdin>,
    child: Child,
    shared: Arc<WinDevShared>,
    draw_img: Option<r9_draw::Image>,
    published_rect: Rectangle,
    _srv_posting: Option<File>,
}

impl LiveWindow {
    fn shutdown(mut self, display: &Display<FsDrawTransport>) {
        self.shared.close();
        self.stdin = None;
        if let Some(img) = self.draw_img.take() {
            let _ = display.unpublish_named(&img, &self.shared.winname());
            drop(img);
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

enum InputEvent {
    Rune(char),
    Mouse(MouseEvent),
    ShellOutput { win_id: WinId, text: String },
    ShellExited { win_id: WinId },
    #[cfg(target_os = "r9")]
    WinNotice(WinDevNotice),
    Failed(String),
}

pub fn serve_native() -> io::Result<()> {
    let mut display = Display::<FsDrawTransport>::connect_root()?;
    let screen = display.screen_rect();
    let (mut desktop, initial_win) = WindowedDesktop::new(screen);
    let mut windows: BTreeMap<WinId, LiveWindow> = BTreeMap::new();
    let snarf = Arc::new(Mutex::new(Vec::new()));
    let mut base = raster_for(screen);
    let (cursor_img, cursor_mask) = alloc_cursor_images(&mut display)?;

    let (tx, rx) = mpsc::channel();
    let initial_rect = desktop.wm.window(initial_win).map(|w| w.rect).unwrap_or(screen);
    start_window_session(
        initial_win,
        initial_rect,
        &mut display,
        &mut desktop,
        &mut windows,
        &snarf,
        &tx,
    );

    present_full(&mut display, &mut base, &desktop, &windows, &cursor_img, &cursor_mask)?;
    let mut last_cursor = Some(desktop.mouse.xy);

    let keyboard_tx = tx.clone();
    std::thread::Builder::new().name("rio-keyboard".into()).spawn(move || {
        if let Err(error) = keyboard_loop(&keyboard_tx) {
            let _ = keyboard_tx.send(InputEvent::Failed(format!("console input: {error}")));
        }
    })?;
    let mouse_tx = tx.clone();
    std::thread::Builder::new().name("rio-mouse".into()).spawn(move || {
        if let Err(error) = mouse_loop(&mouse_tx) {
            let _ = mouse_tx.send(InputEvent::Failed(format!("mouse input: {error}")));
        }
    })?;

    while let Ok(first) = rx.recv() {
        let mut batch = vec![first];
        while let Ok(more) = rx.try_recv() {
            batch.push(more);
        }

        let mut scene_dirty = false;
        let mut screen_resized = false;
        let mut cursor_moved = false;

        for event in batch {
            match event {
                InputEvent::Rune(rune) => {
                    let (action, dirty) = desktop.handle_rune(rune);
                    scene_dirty |= dirty;
                    scene_dirty |=
                        apply_action(action, &mut display, &mut desktop, &mut windows, &snarf, &tx);
                }
                InputEvent::Mouse(mouse) => {
                    if mouse.resized {
                        let rect =
                            Rectangle::from_coords(0, 0, mouse.xy.x.max(1), mouse.xy.y.max(1));
                        display.resize_screen(rect);
                        desktop.resize_screen(rect);
                        base = raster_for(rect);
                        last_cursor = None;
                        screen_resized = true;
                        scene_dirty = true;
                    } else {
                        if Some(mouse.xy) != last_cursor {
                            cursor_moved = true;
                        }
                        let (action, dirty) = desktop.handle_mouse(mouse);
                        scene_dirty |= dirty;
                        scene_dirty |= apply_action(
                            action,
                            &mut display,
                            &mut desktop,
                            &mut windows,
                            &snarf,
                            &tx,
                        );
                    }
                }
                InputEvent::ShellOutput { win_id, text } => {
                    let updated = desktop.apply_shell_output(win_id, &text);
                    if updated && !desktop.terms.get(&win_id).is_some_and(|t| t.gui_active) {
                        scene_dirty = true;
                    }
                }
                InputEvent::ShellExited { win_id } => {
                    if let Some(mut live) = windows.remove(&win_id) {
                        live.shared.close();
                        drop(live.stdin.take());
                        if let Some(img) = live.draw_img.take() {
                            let _ = display.unpublish_named(&img, &live.shared.winname());
                        }
                        let _ = live.child.wait();
                    }
                    if desktop.remove_window(win_id) {
                        scene_dirty = true;
                    }
                }
                #[cfg(target_os = "r9")]
                InputEvent::WinNotice(notice) => match notice {
                    WinDevNotice::GuiChanged { win_id, active } => {
                        if let Some(term) = desktop.terms.get_mut(&win_id)
                            && term.gui_active != active
                        {
                            term.gui_active = active;
                            scene_dirty = true;
                        }
                    }
                    WinDevNotice::ConsWrite { win_id, text } => {
                        if desktop.apply_shell_output(win_id, &text)
                            && !desktop.terms.get(&win_id).is_some_and(|t| t.gui_active)
                        {
                            scene_dirty = true;
                        }
                    }
                    WinDevNotice::Label { win_id, label } => {
                        if let Some(win) = desktop.wm.window_mut(win_id) {
                            win.label = label;
                        }
                    }
                    WinDevNotice::Wctl { win_id, command } => {
                        if let Ok(verbs) = crate::wctl::parse_wctl(&command) {
                            for verb in verbs {
                                match verb {
                                    crate::wctl::WctlVerb::Delete => {
                                        if let Some(live) = windows.remove(&win_id) {
                                            live.shutdown(&display);
                                        }
                                        desktop.remove_window(win_id);
                                        scene_dirty = true;
                                    }
                                    crate::wctl::WctlVerb::Hide => {
                                        desktop.wm.hide_window(win_id);
                                        scene_dirty = true;
                                    }
                                    crate::wctl::WctlVerb::Unhide
                                    | crate::wctl::WctlVerb::Current
                                    | crate::wctl::WctlVerb::Top => {
                                        desktop.wm.focus_and_raise(win_id);
                                        scene_dirty = true;
                                    }
                                    crate::wctl::WctlVerb::Resize(r) => {
                                        desktop.wm.set_geometry(win_id, r);
                                        scene_dirty = true;
                                    }
                                    crate::wctl::WctlVerb::Move { minx, miny } => {
                                        if let Some(cur) = desktop.wm.window(win_id).map(|w| w.rect)
                                        {
                                            let nx = minx.unwrap_or(cur.min.x);
                                            let ny = miny.unwrap_or(cur.min.y);
                                            desktop.wm.set_geometry(
                                                win_id,
                                                Rectangle::from_coords(
                                                    nx,
                                                    ny,
                                                    nx + cur.dx(),
                                                    ny + cur.dy(),
                                                ),
                                            );
                                            scene_dirty = true;
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        }
                    }
                },
                InputEvent::Failed(error) => return Err(io::Error::other(error)),
            }
        }

        sync_live_windows(&mut display, &desktop, &mut windows);

        let screen = display.screen_rect();
        if scene_dirty || screen_resized {
            present_full(&mut display, &mut base, &desktop, &windows, &cursor_img, &cursor_mask)?;
            last_cursor = Some(desktop.mouse.xy);
        } else if cursor_moved {
            present_cursor_move(
                &mut display,
                &base,
                &desktop,
                &windows,
                &cursor_img,
                &cursor_mask,
                last_cursor,
                screen,
            )?;
            last_cursor = Some(desktop.mouse.xy);
        }
    }
    Err(io::Error::new(io::ErrorKind::UnexpectedEof, "both input streams closed"))
}

fn sync_live_windows(
    display: &mut Display<FsDrawTransport>,
    desktop: &WindowedDesktop,
    windows: &mut BTreeMap<WinId, LiveWindow>,
) {
    let focused = desktop.wm.focused();
    for (&id, live) in windows.iter_mut() {
        let Some(win) = desktop.wm.window(id) else { continue };
        let inner = window_inner_rect(win.rect);
        if inner != live.published_rect && !inner.is_empty() {
            if let Ok(new_img) = display.alloc_image(inner, RGBA32, false, Color::WHITE) {
                let winname = live.shared.winname();
                if display.publish_named(&new_img, &winname).is_ok() {
                    live.draw_img = Some(new_img);
                    live.published_rect = inner;
                }
            }
        }
        live.shared.set_window_state(inner, focused == Some(id), win.hidden);
    }
}

fn present_full(
    display: &mut Display<FsDrawTransport>,
    base: &mut Image,
    desktop: &WindowedDesktop,
    windows: &BTreeMap<WinId, LiveWindow>,
    cursor_img: &r9_draw::Image,
    cursor_mask: &r9_draw::Image,
) -> io::Result<()> {
    let screen = display.screen_rect();
    render_desktop(base, desktop);
    upload_rect(display, base, screen)?;
    // Composite active GUI window images in Z-order on top of the desktop/borders.
    for id in desktop.wm.visible_windows() {
        if !desktop.terms.get(&id).is_some_and(|t| t.gui_active) {
            continue;
        }
        let Some(win) = desktop.wm.window(id) else { continue };
        let Some(live) = windows.get(&id) else { continue };
        let Some(img) = live.draw_img.as_ref() else { continue };
        let inner = window_inner_rect(win.rect);
        if let Some(clip) = inner.intersect(img.rect())
            && !clip.is_empty()
        {
            display.draw_screen(clip, img, None, clip.min)?;
        }
    }
    let cur_r = cursor_rect(desktop.mouse.xy, screen);
    if !cur_r.is_empty() {
        display.draw_screen(cur_r, cursor_img, Some(cursor_mask), ZP)?;
    }
    display.flush()
}

#[allow(clippy::too_many_arguments)]
fn present_cursor_move(
    display: &mut Display<FsDrawTransport>,
    base: &Image,
    desktop: &WindowedDesktop,
    windows: &BTreeMap<WinId, LiveWindow>,
    cursor_img: &r9_draw::Image,
    cursor_mask: &r9_draw::Image,
    last_cursor: Option<Point>,
    screen: Rectangle,
) -> io::Result<()> {
    let mut touched = false;
    if let Some(old) = last_cursor {
        let old_r = cursor_rect(old, screen);
        if !old_r.is_empty() {
            upload_rect(display, base, old_r)?;
            // Re-composite any live GUI window slice uncovered by the old cursor.
            for id in desktop.wm.visible_windows() {
                if !desktop.terms.get(&id).is_some_and(|t| t.gui_active) {
                    continue;
                }
                let Some(win) = desktop.wm.window(id) else { continue };
                let Some(live) = windows.get(&id) else { continue };
                let Some(img) = live.draw_img.as_ref() else { continue };
                let inner = window_inner_rect(win.rect);
                if let Some(clip) = old_r.intersect(inner).and_then(|r| r.intersect(img.rect()))
                    && !clip.is_empty()
                {
                    display.draw_screen(clip, img, None, clip.min)?;
                }
            }
            touched = true;
        }
    }
    let new_r = cursor_rect(desktop.mouse.xy, screen);
    if !new_r.is_empty() {
        display.draw_screen(new_r, cursor_img, Some(cursor_mask), ZP)?;
        touched = true;
    }
    if touched {
        display.flush()?;
    }
    Ok(())
}

fn alloc_cursor_images(
    display: &mut Display<FsDrawTransport>,
) -> io::Result<(r9_draw::Image, r9_draw::Image)> {
    const ARROW: [&str; 16] = [
        "2...........",
        "22..........",
        "212.........",
        "2112........",
        "21112.......",
        "211112......",
        "2111112.....",
        "21111112....",
        "211111112...",
        "2111122222..",
        "211212......",
        "212.212.....",
        "22..212.....",
        "2....212....",
        ".....212....",
        "......2.....",
    ];
    let rect = Rectangle::from_coords(0, 0, CURSOR_W, CURSOR_H);
    let mut img = display.alloc_image(rect, RGBA32, false, Color::TRANSPARENT)?;
    let mut mask = display.alloc_image(rect, RGBA32, false, Color::TRANSPARENT)?;
    let mut img_wire = Vec::with_capacity((CURSOR_W * CURSOR_H * 4) as usize);
    let mut mask_wire = Vec::with_capacity((CURSOR_W * CURSOR_H * 4) as usize);
    for row in &ARROW {
        for ch in row.bytes() {
            match ch {
                b'1' => {
                    img_wire.extend_from_slice(&[255, 255, 255, 255]);
                    mask_wire.extend_from_slice(&[255, 255, 255, 255]);
                }
                b'2' => {
                    img_wire.extend_from_slice(&[0, 0, 0, 255]);
                    mask_wire.extend_from_slice(&[255, 255, 255, 255]);
                }
                _ => {
                    img_wire.extend_from_slice(&[0, 0, 0, 0]);
                    mask_wire.extend_from_slice(&[0, 0, 0, 0]);
                }
            }
        }
    }
    img.load_pixels(rect, &img_wire, 4)?;
    mask.load_pixels(rect, &mask_wire, 4)?;
    Ok((img, mask))
}

fn apply_action(
    action: DesktopAction,
    display: &mut Display<FsDrawTransport>,
    desktop: &mut WindowedDesktop,
    windows: &mut BTreeMap<WinId, LiveWindow>,
    snarf: &Arc<Mutex<Vec<u8>>>,
    tx: &mpsc::Sender<InputEvent>,
) -> bool {
    match action {
        DesktopAction::None => false,
        DesktopAction::SpawnShell { win_id, rect } => {
            start_window_session(win_id, rect, display, desktop, windows, snarf, tx);
            true
        }
        DesktopAction::SendInput { win_id, data } => {
            if let Some(live) = windows.get_mut(&win_id)
                && let Some(stdin) = live.stdin.as_mut()
            {
                if stdin.write_all(data.as_bytes()).is_err() || stdin.flush().is_err() {
                    live.stdin = None;
                }
            }
            false
        }
        DesktopAction::CloseStdin { win_id } => {
            if let Some(live) = windows.get_mut(&win_id) {
                live.stdin = None;
            }
            false
        }
        DesktopAction::KillShell { win_id } => {
            if let Some(live) = windows.remove(&win_id) {
                live.shutdown(display);
            }
            true
        }
        DesktopAction::ForwardCons { win_id, rune } => {
            if let Some(live) = windows.get(&win_id) {
                live.shared.push_cons_rune(rune);
            }
            false
        }
        DesktopAction::ForwardMouse { win_id, event } => {
            if let Some(live) = windows.get(&win_id) {
                live.shared.push_mouse(&event);
            }
            false
        }
    }
}

fn start_window_session(
    win_id: WinId,
    rect: Rectangle,
    display: &mut Display<FsDrawTransport>,
    desktop: &mut WindowedDesktop,
    windows: &mut BTreeMap<WinId, LiveWindow>,
    snarf: &Arc<Mutex<Vec<u8>>>,
    tx: &mpsc::Sender<InputEvent>,
) {
    let inner = window_inner_rect(rect);
    let winname = format!("win.{win_id}");
    let draw_img = display.alloc_image(inner, RGBA32, false, Color::WHITE).ok().and_then(|img| {
        if display.publish_named(&img, &winname).is_ok() { Some(img) } else { None }
    });
    let shared = Arc::new(WinDevShared::new(
        win_id,
        winname,
        inner,
        format!("rc {win_id}"),
        Arc::clone(snarf),
    ));

    let (srv_posting, srv_path) = spawn_win_dev_server(win_id, Arc::clone(&shared), tx.clone());

    let (mut reader, writer) = match io::pipe() {
        Ok(pair) => pair,
        Err(error) => {
            desktop.apply_shell_output(win_id, &format!("rio: pipe failed: {error}\n"));
            return;
        }
    };
    let writer_err = match writer.try_clone() {
        Ok(dup) => dup,
        Err(error) => {
            desktop.apply_shell_output(win_id, &format!("rio: pipe dup failed: {error}\n"));
            return;
        }
    };
    let mut cmd = match srv_path {
        Some(path) => {
            let exe = std::env::current_exe().unwrap_or_else(|_| "/arm64/bin/rio".into());
            let mut c = Command::new(exe);
            c.arg("--win-shell").arg(path);
            c
        }
        None => {
            let mut c = Command::new("/bin/rc");
            c.arg("-i");
            c
        }
    };
    cmd.env("winid", win_id.to_string())
        .env("window", format!("{} {} {} {}", inner.min.x, inner.min.y, inner.max.x, inner.max.y))
        .stdin(Stdio::piped())
        .stdout(Stdio::from(writer))
        .stderr(Stdio::from(writer_err));
    let mut child = match cmd.spawn() {
        Ok(child) => child,
        Err(error) => {
            desktop.apply_shell_output(win_id, &format!("rio: could not start shell: {error}\n"));
            return;
        }
    };
    let stdin = child.stdin.take();
    windows.insert(
        win_id,
        LiveWindow {
            stdin,
            child,
            shared,
            draw_img,
            published_rect: inner,
            _srv_posting: srv_posting,
        },
    );

    let out_tx = tx.clone();
    let _ = std::thread::Builder::new().name(format!("rio-rc-{win_id}")).spawn(move || {
        let mut buf = [0u8; 4096];
        loop {
            match reader.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                    if out_tx.send(InputEvent::ShellOutput { win_id, text }).is_err() {
                        return;
                    }
                }
                Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = out_tx.send(InputEvent::ShellExited { win_id });
    });
}

#[cfg(target_os = "r9")]
fn spawn_win_dev_server(
    win_id: WinId,
    shared: Arc<WinDevShared>,
    tx: mpsc::Sender<InputEvent>,
) -> (Option<File>, Option<String>) {
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::post_service;

    let Ok((server_end, client_end)) = io::pipe() else {
        return (None, None);
    };
    let srv_read = File::from(OwnedFd::from(server_end));
    let Ok(srv_write) = srv_read.try_clone() else {
        return (None, None);
    };
    let srv_name = format!("rio.{}.{win_id}", std::process::id());
    let Ok(posting) = post_service(&srv_name, client_end.as_fd()) else {
        return (None, None);
    };
    drop(client_end);
    let _ = std::thread::Builder::new().name(format!("rio-dev-{win_id}")).spawn(move || {
        let _ = serve_window_dev(srv_read, srv_write, shared, move |notice| {
            let _ = tx.send(InputEvent::WinNotice(notice));
        });
    });
    (Some(posting), Some(format!("/srv/{srv_name}")))
}

#[cfg(not(target_os = "r9"))]
fn spawn_win_dev_server(
    _win_id: WinId,
    _shared: Arc<WinDevShared>,
    _tx: mpsc::Sender<InputEvent>,
) -> (Option<File>, Option<String>) {
    let _ = serve_window_dev::<io::Empty, io::Sink, fn(WinDevNotice)>;
    (None, None)
}

fn keyboard_loop(tx: &mpsc::Sender<InputEvent>) -> io::Result<()> {
    let mut keyboard = Keyboardctl::open()?;
    loop {
        let rune = keyboard.read_rune()?;
        if tx.send(InputEvent::Rune(rune)).is_err() {
            return Ok(());
        }
    }
}

fn mouse_loop(tx: &mpsc::Sender<InputEvent>) -> io::Result<()> {
    let mut mouse = Mousectl::open()?;
    loop {
        let event = mouse.read()?;
        if tx.send(InputEvent::Mouse(event)).is_err() {
            return Ok(());
        }
    }
}

fn raster_for(rect: Rectangle) -> Image {
    Image::filled(rect.dx().max(1) as u32, rect.dy().max(1) as u32, COL_DESKTOP)
}

fn cursor_rect(pt: Point, screen: Rectangle) -> Rectangle {
    let x0 = pt.x.clamp(screen.min.x, screen.max.x);
    let y0 = pt.y.clamp(screen.min.y, screen.max.y);
    let x1 = (pt.x + CURSOR_W).clamp(screen.min.x, screen.max.x);
    let y1 = (pt.y + CURSOR_H).clamp(screen.min.y, screen.max.y);
    Rectangle::from_coords(x0, y0, x1, y1)
}

/// Upload `rect` in devdraw's RGBA32 `[r, g, b, a]` wire order.
fn upload_rect<T: DrawTransport + 'static>(
    display: &mut Display<T>,
    image: &Image,
    rect: Rectangle,
) -> io::Result<()> {
    let screen = display.screen_rect();
    let x0 = rect.min.x.clamp(screen.min.x, screen.max.x);
    let y0 = rect.min.y.clamp(screen.min.y, screen.max.y);
    let x1 = rect.max.x.clamp(screen.min.x, screen.max.x);
    let y1 = rect.max.y.clamp(screen.min.y, screen.max.y);
    if x0 >= x1 || y0 >= y1 {
        return Ok(());
    }
    let clipped = Rectangle::from_coords(x0, y0, x1, y1);
    let w = (x1 - x0) as usize;
    let h = (y1 - y0) as usize;
    let iw = image.width as usize;
    let mut wire = Vec::with_capacity(w * h * 4);
    for y in (y0 as usize)..(y1 as usize) {
        let row = &image.pixels[y * iw + x0 as usize..y * iw + x1 as usize];
        for px in row {
            wire.push(px.r);
            wire.push(px.g);
            wire.push(px.b);
            wire.push(px.a);
        }
    }
    display.screen.load_pixels(clipped, &wire, 4)
}

fn render_desktop(raster: &mut Image, desktop: &WindowedDesktop) {
    raster.clear(COL_DESKTOP);

    // Windows back-to-front: pure Plan 9 4px teal frame + left scrollbar + white interior.
    for id in desktop.wm.visible_windows() {
        let Some(win) = desktop.wm.window(id) else { continue };
        let r = win.rect;
        let border = if win.current { COL_FOCUS_BORDER } else { COL_IDLE_BORDER };
        raster.fill_rect(r.min.x, r.min.y, r.dx(), r.dy(), border);

        let inner = window_inner_rect(r);
        raster.fill_rect(inner.min.x, inner.min.y, inner.dx(), inner.dy(), COL_WIN_BG);

        if desktop.terms.get(&id).is_some_and(|t| t.gui_active) {
            continue;
        }

        let sb = window_scrollbar_rect(r);
        raster.fill_rect(sb.min.x, sb.min.y, sb.dx(), sb.dy(), COL_SCROLL_BG);
        if sb.max.x < inner.max.x {
            raster.fill_rect(sb.max.x, inner.min.y, 1, inner.dy(), COL_SCROLL_RULE);
        }

        let text_r = window_text_rect(r);
        if let Some(term) = desktop.terms.get(&id) {
            let layout = ConsoleLayout::new(text_r);
            let (lines, cursor_row, cursor_col) =
                term.transcript.wrapped_live_lines(&term.editor, layout.cols);
            let total = lines.len().max(1);
            let maximum_scroll = lines.len().saturating_sub(layout.rows);
            let scrollback = term.scrollback.min(maximum_scroll);
            let start = lines.len().saturating_sub(layout.rows + scrollback);

            // Plan 9 scrollbar thumb reflecting visible fraction and scroll offset.
            if sb.dy() > 4 {
                let thumb_h =
                    ((sb.dy() as usize * layout.rows.min(total)) / total).max(8) as i32;
                let thumb_y = sb.min.y
                    + ((sb.dy() - thumb_h) as usize * start / maximum_scroll.max(1)) as i32;
                raster.fill_rect(
                    sb.min.x + 2,
                    thumb_y.clamp(sb.min.y, (sb.max.y - thumb_h).max(sb.min.y)),
                    (sb.dx() - 4).max(1),
                    thumb_h.min(sb.dy()),
                    COL_SCROLL_THUMB,
                );
            }

            for (row, line) in lines.iter().skip(start).take(layout.rows).enumerate() {
                raster.text(
                    layout.text_x,
                    layout.text_y + row as i32 * CELL_H,
                    line,
                    TEXT_SCALE,
                    COL_WIN_FG,
                );
            }
            if win.current && scrollback == 0 && cursor_row >= start && cursor_row < start + layout.rows
            {
                let cx = layout.text_x + cursor_col as i32 * CELL_W;
                let cy = layout.text_y + (cursor_row - start) as i32 * CELL_H;
                if cx + 2 <= text_r.max.x && cy + CELL_H - 2 <= text_r.max.y {
                    raster.fill_rect(cx, cy, 2, CELL_H - 2, COL_WIN_FG);
                }
            }
        }
    }

    // Rubber-band sweep outline (Plan 9 red frame).
    if let Some(sweep) = desktop.sweep_outline() {
        raster.frame_rect(sweep.min.x, sweep.min.y, sweep.dx().max(1), sweep.dy().max(1), 2, COL_SWEEP);
    }

    // Classic Plan 9 pale-green Button-3 rio popup menu.
    if let Some(menu) = &desktop.menu {
        let mr = menu.rect();
        raster.fill_rect(mr.min.x, mr.min.y, mr.dx(), mr.dy(), COL_MENU_BG);
        raster.frame_rect(mr.min.x, mr.min.y, mr.dx(), mr.dy(), 2, COL_MENU_BORDER);
        for (idx, item) in menu.items.iter().enumerate() {
            let iy = mr.min.y + 2 + idx as i32 * MENU_ITEM_H;
            let hovered = menu.hovered == Some(idx);
            if hovered {
                raster.fill_rect(mr.min.x + 2, iy, mr.dx() - 4, MENU_ITEM_H, COL_MENU_HOVER);
            }
            let fg = if hovered { Rgba::WHITE } else { COL_MENU_TEXT };
            let max_chars = ((mr.dx() - 16) / SMALL_CHAR_W).max(1) as usize;
            let label: String = item.label.chars().take(max_chars).collect();
            raster.text(mr.min.x + 8, iy + 7, &label, 1, fg);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mouse_at(x: i32, y: i32, buttons: i32) -> MouseEvent {
        MouseEvent { xy: Point::new(x, y), buttons, msec: 1, resized: false }
    }

    #[test]
    fn line_editor_handles_unicode_cursor_and_kill_operations() {
        let mut editor = LineEditor::default();
        for ch in "aé→bc".chars() {
            editor.insert(ch);
        }
        editor.left();
        editor.left();
        editor.backspace();
        assert_eq!(editor.text(), "aébc");
        assert_eq!(editor.cursor(), 2);
        editor.insert(' ');
        editor.end();
        editor.kill_word();
        assert_eq!(editor.text(), "aé ");
        editor.insert('d');
        editor.home();
        editor.delete();
        assert_eq!(editor.text(), "é d");
        editor.right();
        editor.kill_before_cursor();
        assert_eq!(editor.text(), " d");
        assert_eq!(editor.take(), " d");
        assert!(editor.is_empty());
    }

    #[test]
    fn raw_runes_submit_edit_and_request_exit() {
        let mut editor = LineEditor::default();
        assert_eq!(editor.handle_rune('x'), None);
        assert_eq!(editor.handle_rune('\u{15}'), None);
        assert!(editor.is_empty());
        assert_eq!(editor.handle_rune('\u{04}'), Some(false));
        editor.insert('x');
        assert_eq!(editor.handle_rune('\n'), Some(true));
    }

    #[test]
    fn transcript_wraps_and_bounds_scrollback() {
        let mut transcript = Transcript::default();
        transcript.push("abcdef\nxy\tz");
        let editor = LineEditor::default();
        assert_eq!(
            transcript.wrapped_lines(PROMPT, &editor, 3),
            vec!["abc", "def", "xy ", "   ", "  z", "ter", "m% "]
        );
        transcript.finish_line();
        assert_eq!(transcript.wrapped_lines("", &editor, 20).last().unwrap(), "");
    }

    #[test]
    fn geometry_uses_real_screen_and_survives_tiny_resizes() {
        let wide = ConsoleLayout::new(Rectangle::from_coords(0, 0, 1280, 800));
        assert!(wide.cols >= 100 && wide.rows >= 40);
        let resized = ConsoleLayout::new(Rectangle::from_coords(0, 0, 640, 480));
        assert!(resized.cols < wide.cols);
        let tiny = ConsoleLayout::new(Rectangle::from_coords(0, 0, 1, 1));
        assert_eq!((tiny.cols, tiny.rows), (1, 1));
    }

    #[test]
    fn absolute_mouse_and_scroll_records_update_model() {
        let mut model = DesktopModel::default();
        for n in 0..100 {
            model.output(&format!("line {n}\n"));
        }
        model.scroll(-3, 20, 10);
        assert_eq!(model.scrollback, 3);
        model.scroll(1, 20, 10);
        assert_eq!(model.scrollback, 2);
        model.output("new output\n");
        assert_eq!(model.scrollback, 0);
    }

    #[test]
    fn starts_frameless_windowed_and_spawns_via_button3_menu_sweep() {
        let screen = Rectangle::from_coords(0, 0, 1024, 768);
        let (mut desktop, first) = WindowedDesktop::new(screen);
        assert_eq!(desktop.wm.windows().len(), 1);
        let rect = desktop.wm.window(first).unwrap().rect;
        assert!(rect.dx() < screen.dx() && rect.dy() < screen.dy());

        // Inner rect has only the 4px border inset (no titlebar).
        let inner = window_inner_rect(rect);
        assert_eq!(inner.min.y, rect.min.y + BORDER_PX);

        // Right-click desktop to open rio menu, release B3 over "New".
        let (_, dirty) = desktop.handle_mouse(mouse_at(800, 100, BUTTON_3));
        assert!(dirty && desktop.menu.is_some());
        let mr = desktop.menu.as_ref().unwrap().rect();
        desktop.handle_mouse(mouse_at(mr.min.x + 10, mr.min.y + 8, 0));
        assert!(matches!(desktop.drag, DragMode::SweepNew { start: None, .. }));

        // Sweep out a new window with Button 3 (classic Plan 9 rio).
        desktop.handle_mouse(mouse_at(500, 200, BUTTON_3));
        desktop.handle_mouse(mouse_at(820, 460, BUTTON_3));
        let (action, dirty) = desktop.handle_mouse(mouse_at(820, 460, 0));
        assert!(dirty);
        assert!(matches!(action, DesktopAction::SpawnShell { .. }));
        assert_eq!(desktop.wm.windows().len(), 2);
        let second = desktop.wm.focused().unwrap();
        assert_eq!(desktop.wm.window(second).unwrap().rect, Rectangle::from_coords(500, 200, 820, 460));
    }

    #[test]
    fn border_edge_moves_corner_resizes_and_shell_exit_closes_window() {
        let screen = Rectangle::from_coords(0, 0, 1024, 768);
        let (mut desktop, id) = WindowedDesktop::new(screen);
        let orig = desktop.wm.window(id).unwrap().rect;

        // Drag top border midpoint (+50, +30) to move.
        let mid_x = (orig.min.x + orig.max.x) / 2;
        desktop.handle_mouse(mouse_at(mid_x, orig.min.y + 2, BUTTON_1));
        desktop.handle_mouse(mouse_at(mid_x + 50, orig.min.y + 32, BUTTON_1));
        desktop.handle_mouse(mouse_at(mid_x + 50, orig.min.y + 32, 0));
        let moved = desktop.wm.window(id).unwrap().rect;
        assert_eq!((moved.min.x, moved.min.y), (orig.min.x + 50, orig.min.y + 30));

        // Drag bottom-right corner (+40, +25) to resize.
        desktop.handle_mouse(mouse_at(moved.max.x - 2, moved.max.y - 2, BUTTON_1));
        desktop.handle_mouse(mouse_at(moved.max.x + 38, moved.max.y + 23, BUTTON_1));
        desktop.handle_mouse(mouse_at(moved.max.x + 38, moved.max.y + 23, 0));
        let resized = desktop.wm.window(id).unwrap().rect;
        assert_eq!((resized.dx(), resized.dy()), (moved.dx() + 40, moved.dy() + 25));

        // Typing `exit\n` forwards `exit\n` to rc; shell exit removes the window.
        desktop.apply_shell_output(id, "term% ");
        for ch in "exit".chars() {
            desktop.handle_rune(ch);
        }
        let (action, _) = desktop.handle_rune('\n');
        assert_eq!(action, DesktopAction::SendInput { win_id: id, data: "exit\n".into() });
        assert!(desktop.remove_window(id));
        assert!(desktop.wm.windows().is_empty());

        // Pure pointer motion without drag/menu does not dirty the scene.
        assert_eq!(desktop.handle_mouse(mouse_at(10, 400, 0)), (DesktopAction::None, false));
    }
}
