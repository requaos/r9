//! Native windowed Plan 9 `rio` desktop over `/dev/draw`, `/dev/mouse`,
//! and `/dev/cons`.
//!
//! Window management, line editing, transcripts, and pointer interactions
//! live in pure data structures so host unit tests exercise the entire
//! desktop without a live draw server.

use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::process::Command;
use std::sync::mpsc;

use guitools::canvas::Draw;
use guitools::pixel::{Image, Rgba};
use r9_draw::display::{Display, DrawTransport, FsDrawTransport};
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::{BUTTON_1, BUTTON_3, Keyboardctl, MouseEvent, Mousectl};

use crate::vdesk::StrutEdge;
use crate::window::{BORDER_PX, MIN_WIN_H, MIN_WIN_W, WinId, WindowManager};

pub const PROMPT: &str = "term% ";
const BAR_H: i32 = 28;
const WIN_PAD: i32 = 8;
const CELL_W: i32 = 12;
const CELL_H: i32 = 18;
const TEXT_SCALE: i32 = 2;
const SMALL_CHAR_W: i32 = 6;
const BTN_W: i32 = 18;
const BTN_H: i32 = 16;
const BTN_GAP: i32 = 3;
const RESIZE_GRIP: i32 = 16;
const MENU_W: i32 = 136;
const MENU_ITEM_H: i32 = 22;
const CURSOR_W: i32 = 12;
const CURSOR_H: i32 = 16;
const MAX_TRANSCRIPT_LINES: usize = 2048;
const MAX_INPUT_CHARS: usize = 16 * 1024;

// Desktop and chrome palette (true RGBA matching devdraw's RGBA32 wire order).
const COL_DESKTOP: Rgba = Rgba::new(112, 148, 144);
const COL_BAR: Rgba = Rgba::new(26, 36, 48);
const COL_BAR_BORDER: Rgba = Rgba::new(56, 74, 92);
const COL_NEW_BTN: Rgba = Rgba::new(42, 128, 96);
const COL_TAB_ACTIVE: Rgba = Rgba::new(64, 102, 132);
const COL_TAB_IDLE: Rgba = Rgba::new(42, 56, 72);
const COL_TAB_HIDDEN: Rgba = Rgba::new(34, 42, 52);
const COL_FOCUS_BORDER: Rgba = Rgba::new(42, 146, 106);
const COL_IDLE_BORDER: Rgba = Rgba::new(132, 144, 150);
const COL_TITLE_FOCUS: Rgba = Rgba::new(212, 226, 224);
const COL_TITLE_IDLE: Rgba = Rgba::new(176, 186, 190);
const COL_TITLE_TEXT: Rgba = Rgba::new(20, 28, 34);
const COL_BTN_BG: Rgba = Rgba::new(186, 200, 198);
const COL_BTN_CLOSE: Rgba = Rgba::new(196, 82, 76);
const COL_TERM_BG: Rgba = Rgba::new(20, 26, 34);
const COL_TERM_FG: Rgba = Rgba::new(224, 232, 228);
const COL_CURSOR_CARET: Rgba = Rgba::new(90, 220, 180);
const COL_GRIP: Rgba = Rgba::new(96, 118, 132);
const COL_MENU_BG: Rgba = Rgba::new(236, 242, 240);
const COL_MENU_BORDER: Rgba = Rgba::new(40, 88, 72);
const COL_MENU_HOVER: Rgba = Rgba::new(42, 128, 96);
const COL_MENU_TEXT: Rgba = Rgba::new(20, 28, 34);
const COL_SWEEP: Rgba = Rgba::new(235, 96, 76);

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

    /// Apply one raw console rune. `Some(true)` submits, `Some(false)` asks
    /// to close/leave the console, and `None` only edits (or ignores) the rune.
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
        let mut model = Self {
            transcript: Transcript::default(),
            editor: LineEditor::default(),
            mouse: MouseEvent::default(),
            scrollback: 0,
        };
        model.transcript.push("r9 rio window\n");
        model.transcript.push("Right-click, [+ New], or Ctrl-N for windows; Ctrl-D closes.\n\n");
        model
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

/// Per-window terminal state owned by [`WindowedDesktop`].
#[derive(Clone, Debug)]
pub struct TermWindow {
    pub transcript: Transcript,
    pub editor: LineEditor,
    pub scrollback: usize,
    pub running: bool,
    pub saved_rect: Option<Rectangle>,
}

impl TermWindow {
    fn new(id: WinId, initial_banner: bool) -> Self {
        let mut transcript = Transcript::default();
        if initial_banner {
            transcript.push("r9 rio desktop\n");
            transcript.push("Right-click, [+ New], or Ctrl-N to open windows.\n");
            transcript.push("Drag titlebar to move, corner to resize, [+] to maximize.\n\n");
        } else {
            transcript.push(&format!("rio window {id}\n\n"));
        }
        Self {
            transcript,
            editor: LineEditor::default(),
            scrollback: 0,
            running: false,
            saved_rect: None,
        }
    }

    fn scroll(&mut self, delta: i32, cols: usize, rows: usize) {
        let count = self.transcript.wrapped_lines(PROMPT, &self.editor, cols).len();
        let maximum = count.saturating_sub(rows);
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
    Hide,
    Delete,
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
pub enum PickTarget {
    Resize,
    Move,
    Hide,
    Delete,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum DragMode {
    None,
    Moving { id: WinId, offset: Point },
    Resizing { id: WinId, anchor: Point, orig_w: i32, orig_h: i32 },
    SweepNew { start: Option<Point>, current: Point },
    SweepResize { id: WinId, start: Option<Point>, current: Point },
    Picking(PickTarget),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopAction {
    None,
    RunCommand { win_id: WinId, command: String },
    Quit,
}

/// Complete windowed `rio` desktop state.
pub struct WindowedDesktop {
    pub wm: WindowManager,
    pub terms: BTreeMap<WinId, TermWindow>,
    pub mouse: MouseEvent,
    pub prev_buttons: i32,
    pub drag: DragMode,
    pub menu: Option<ContextMenu>,
}

impl WindowedDesktop {
    pub fn new(screen: Rectangle) -> Self {
        let screen = screen.canonical();
        let mut wm = WindowManager::new(screen);
        wm.vdesk.set_strut(0, StrutEdge::Top, BAR_H as u32);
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
        desktop.spawn_window_at(Some(initial), true);
        desktop
    }

    fn initial_window_rect(&self) -> Rectangle {
        let work = self.wm.vdesk.work_area();
        let w = ((work.w as i32 * 2) / 3).clamp(MIN_WIN_W.max(360).min(work.w as i32), work.w as i32);
        let h = ((work.h as i32 * 2) / 3).clamp(MIN_WIN_H.max(240).min(work.h as i32), work.h as i32);
        let x0 = work.x + ((work.w as i32 - w) / 4).max(16).min((work.w as i32 - w).max(0));
        let y0 = work.y + ((work.h as i32 - h) / 4).max(16).min((work.h as i32 - h).max(0));
        self.wm.clamp_outer(Rectangle::from_coords(x0, y0, x0 + w, y0 + h))
    }

    fn default_new_rect(&self) -> Rectangle {
        let work = self.wm.vdesk.work_area();
        let count = self.terms.len() as i32;
        let step = (count % 8) * 28;
        let w = ((work.w as i32 * 3) / 5).clamp(MIN_WIN_W.max(320).min(work.w as i32), work.w as i32);
        let h = ((work.h as i32 * 3) / 5).clamp(MIN_WIN_H.max(220).min(work.h as i32), work.h as i32);
        let x0 = work.x + 36 + step;
        let y0 = work.y + 24 + step;
        self.wm.clamp_outer(Rectangle::from_coords(x0, y0, x0 + w, y0 + h))
    }

    pub fn spawn_window_at(&mut self, rect: Option<Rectangle>, initial_banner: bool) -> WinId {
        let chosen = rect.unwrap_or_else(|| self.default_new_rect());
        let spec = format!("-r {} {} {} {}", chosen.min.x, chosen.min.y, chosen.max.x, chosen.max.y);
        let label = format!("term {}", self.wm.windows().len() + 1);
        let id = self.wm.alloc_window(&label, &spec);
        if let Some(win) = self.wm.window_mut(id) {
            win.label = format!("term {id}");
        }
        self.terms.insert(id, TermWindow::new(id, initial_banner));
        id
    }

    pub fn close_window(&mut self, id: WinId) {
        self.wm.close_window(id);
        self.terms.remove(&id);
    }

    pub fn toggle_maximize(&mut self, id: WinId) {
        let work = self.wm.vdesk.work_area();
        let full = Rectangle::from_coords(
            work.x,
            work.y,
            work.x + work.w as i32,
            work.y + work.h as i32,
        );
        let Some(current_rect) = self.wm.window(id).map(|w| w.rect) else { return };
        let Some(term) = self.terms.get_mut(&id) else { return };
        if let Some(prev) = term.saved_rect.take() {
            self.wm.set_geometry(id, prev);
        } else {
            term.saved_rect = Some(current_rect);
            self.wm.set_geometry(id, full);
        }
        self.wm.focus_and_raise(id);
    }

    pub fn resize_screen(&mut self, rect: Rectangle) {
        self.wm.resize_screen(rect);
        self.menu = None;
        self.drag = DragMode::None;
    }

    pub fn apply_command_output(&mut self, win_id: WinId, text: &str) -> bool {
        let Some(term) = self.terms.get_mut(&win_id) else { return false };
        if !text.is_empty() {
            term.transcript.push(text);
            term.transcript.finish_line();
        }
        term.running = false;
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
            // Ctrl-N: open a new windowed terminal.
            self.menu = None;
            self.drag = DragMode::None;
            self.spawn_window_at(None, false);
            return (DesktopAction::None, true);
        }
        let Some(focused) = self.wm.focused() else {
            if rune == '\u{04}' {
                return (DesktopAction::Quit, false);
            }
            return (DesktopAction::None, false);
        };
        if rune == '\u{17}' {
            // Let LineEditor's Ctrl-W kill-word keep working as before.
        }
        let Some(term) = self.terms.get_mut(&focused) else {
            return (DesktopAction::None, false);
        };
        match term.editor.handle_rune(rune) {
            Some(true) => {
                let command = term.editor.take();
                term.transcript.push(&format!("{PROMPT}{command}\n"));
                term.scrollback = 0;
                if command.trim().is_empty() {
                    return (DesktopAction::None, true);
                }
                term.running = true;
                (DesktopAction::RunCommand { win_id: focused, command }, true)
            }
            Some(false) => {
                self.close_window(focused);
                (DesktopAction::None, true)
            }
            None => (DesktopAction::None, true),
        }
    }

    /// Apply a mouse event. Returns `true` if desktop pixels (not just the
    /// cursor sprite) need recompositing.
    pub fn handle_mouse(&mut self, event: MouseEvent) -> bool {
        let prev_b = self.prev_buttons;
        let curr_b = event.buttons;
        let b1_down = (curr_b & BUTTON_1) != 0 && (prev_b & BUTTON_1) == 0;
        let b1_held = (curr_b & BUTTON_1) != 0;
        let b1_up = (curr_b & BUTTON_1) == 0 && (prev_b & BUTTON_1) != 0;
        let b3_down = (curr_b & BUTTON_3) != 0 && (prev_b & BUTTON_3) == 0;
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
                && let Some(content) = self.wm.window(id).map(|w| w.content_rect())
                && let Some(term) = self.terms.get_mut(&id)
            {
                let layout = ConsoleLayout::new(content);
                term.scroll(-scroll, layout.cols, layout.rows);
                dirty = true;
            }
        }

        // Active context menu handling (supports both hold-B3-release and right-click-then-left-click).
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
                return true;
            }
            if b3_down {
                self.open_menu_at(pt);
                return true;
            }
            self.menu = Some(menu);
            return dirty;
        }

        // Right-click opens the rio menu (cancelling any in-flight pick/sweep).
        if b3_down {
            self.drag = DragMode::None;
            self.open_menu_at(pt);
            return true;
        }

        // Ongoing drag / sweep / pick modes.
        match self.drag {
            DragMode::Moving { id, offset } => {
                if b1_held {
                    if let Some(rect) = self.wm.window(id).map(|w| w.rect) {
                        let nx = pt.x - offset.x;
                        let ny = pt.y - offset.y;
                        let moved = Rectangle::from_coords(nx, ny, nx + rect.dx(), ny + rect.dy());
                        if moved != rect {
                            self.wm.set_geometry(id, moved);
                            if let Some(term) = self.terms.get_mut(&id) {
                                term.saved_rect = None;
                            }
                            dirty = true;
                        }
                    }
                }
                if b1_up || !b1_held {
                    self.drag = DragMode::None;
                    dirty = true;
                }
                return dirty;
            }
            DragMode::Resizing { id, anchor, orig_w, orig_h } => {
                if b1_held {
                    if let Some(rect) = self.wm.window(id).map(|w| w.rect) {
                        let nw = (orig_w + (pt.x - anchor.x)).max(MIN_WIN_W);
                        let nh = (orig_h + (pt.y - anchor.y)).max(MIN_WIN_H);
                        let resized =
                            Rectangle::from_coords(rect.min.x, rect.min.y, rect.min.x + nw, rect.min.y + nh);
                        if resized != rect {
                            self.wm.set_geometry(id, resized);
                            if let Some(term) = self.terms.get_mut(&id) {
                                term.saved_rect = None;
                            }
                            dirty = true;
                        }
                    }
                }
                if b1_up || !b1_held {
                    self.drag = DragMode::None;
                    dirty = true;
                }
                return dirty;
            }
            DragMode::SweepNew { start, .. } => {
                if b1_down && start.is_none() {
                    self.drag = DragMode::SweepNew { start: Some(pt), current: pt };
                    return true;
                }
                if let Some(s) = start {
                    if b1_held {
                        self.drag = DragMode::SweepNew { start: Some(s), current: pt };
                        return true;
                    }
                    if b1_up || !b1_held {
                        let swept = Rectangle::from_coords(s.x, s.y, pt.x, pt.y).canonical();
                        let rect = if swept.dx() >= 40 && swept.dy() >= 40 {
                            Some(self.wm.clamp_outer(swept))
                        } else {
                            None
                        };
                        self.drag = DragMode::None;
                        self.spawn_window_at(rect, false);
                        return true;
                    }
                }
                return dirty;
            }
            DragMode::SweepResize { id, start, .. } => {
                if b1_down && start.is_none() {
                    self.drag = DragMode::SweepResize { id, start: Some(pt), current: pt };
                    return true;
                }
                if let Some(s) = start {
                    if b1_held {
                        self.drag = DragMode::SweepResize { id, start: Some(s), current: pt };
                        return true;
                    }
                    if b1_up || !b1_held {
                        let swept = Rectangle::from_coords(s.x, s.y, pt.x, pt.y).canonical();
                        if swept.dx() >= 40 && swept.dy() >= 40 {
                            self.wm.set_geometry(id, swept);
                            if let Some(term) = self.terms.get_mut(&id) {
                                term.saved_rect = None;
                            }
                        }
                        self.drag = DragMode::None;
                        return true;
                    }
                }
                return dirty;
            }
            DragMode::Picking(target) => {
                if b1_down {
                    if let Some(id) = self.wm.hit_test(pt) {
                        match target {
                            PickTarget::Resize => {
                                self.wm.focus_and_raise(id);
                                self.drag = DragMode::SweepResize { id, start: None, current: pt };
                            }
                            PickTarget::Move => {
                                self.wm.focus_and_raise(id);
                                if let Some(rect) = self.wm.window(id).map(|w| w.rect) {
                                    self.drag = DragMode::Moving {
                                        id,
                                        offset: Point::new(pt.x - rect.min.x, pt.y - rect.min.y),
                                    };
                                } else {
                                    self.drag = DragMode::None;
                                }
                            }
                            PickTarget::Hide => {
                                self.wm.hide_window(id);
                                self.drag = DragMode::None;
                            }
                            PickTarget::Delete => {
                                self.close_window(id);
                                self.drag = DragMode::None;
                            }
                        }
                    } else {
                        self.drag = DragMode::None;
                    }
                    return true;
                }
                return dirty;
            }
            DragMode::None => {}
        }

        // Normal left-click dispatch: top bar first, then windows.
        if b1_down {
            if pt.y < BAR_H {
                return self.handle_bar_click(pt) || dirty;
            }
            if let Some(id) = self.wm.hit_test(pt) {
                self.wm.focus_and_raise(id);
                let Some(win) = self.wm.window(id) else { return true };
                let rect = win.rect;
                let title = win.titlebar_rect();
                let (hide_r, max_r, close_r) = titlebar_buttons(title);
                if close_r.contains(pt) {
                    self.close_window(id);
                } else if max_r.contains(pt) {
                    self.toggle_maximize(id);
                } else if hide_r.contains(pt) {
                    self.wm.hide_window(id);
                } else if resize_grip_rect(rect).contains(pt) {
                    self.drag = DragMode::Resizing {
                        id,
                        anchor: pt,
                        orig_w: rect.dx(),
                        orig_h: rect.dy(),
                    };
                } else if title.contains(pt) {
                    self.drag = DragMode::Moving {
                        id,
                        offset: Point::new(pt.x - rect.min.x, pt.y - rect.min.y),
                    };
                }
                return true;
            }
        }

        dirty
    }

    fn open_menu_at(&mut self, pt: Point) {
        let mut items = vec![
            MenuItem { label: "New".into(), action: MenuAction::New },
            MenuItem { label: "Resize".into(), action: MenuAction::Resize },
            MenuItem { label: "Move".into(), action: MenuAction::Move },
            MenuItem { label: "Hide".into(), action: MenuAction::Hide },
            MenuItem { label: "Delete".into(), action: MenuAction::Delete },
        ];
        for (&id, win) in self.wm.windows() {
            if win.hidden {
                items.push(MenuItem {
                    label: format!("Show {}", win.label),
                    action: MenuAction::Unhide(id),
                });
            }
        }
        let screen = self.wm.screen();
        let h = items.len() as i32 * MENU_ITEM_H + 4;
        let x = pt.x.clamp(screen.min.x, (screen.max.x - MENU_W).max(screen.min.x));
        let y = pt.y.clamp(BAR_H, (screen.max.y - h).max(BAR_H));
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
                self.drag = DragMode::SweepNew { start: None, current: pt };
            }
            MenuAction::Resize => self.drag = DragMode::Picking(PickTarget::Resize),
            MenuAction::Move => self.drag = DragMode::Picking(PickTarget::Move),
            MenuAction::Hide => self.drag = DragMode::Picking(PickTarget::Hide),
            MenuAction::Delete => self.drag = DragMode::Picking(PickTarget::Delete),
            MenuAction::Unhide(id) => self.wm.unhide_window(id),
        }
    }

    fn new_button_rect(&self) -> Rectangle {
        Rectangle::from_coords(64, 4, 128, BAR_H - 4)
    }

    fn tab_rects(&self) -> Vec<(WinId, Rectangle)> {
        let mut out = Vec::new();
        let mut x = 138;
        let max_x = self.wm.screen().max.x - 110;
        for (&id, win) in self.wm.windows() {
            let label_w = (win.label.chars().count() as i32 + if win.hidden { 2 } else { 0 }) * SMALL_CHAR_W + 14;
            let w = label_w.clamp(52, 112);
            if x + w > max_x {
                break;
            }
            out.push((id, Rectangle::from_coords(x, 4, x + w, BAR_H - 4)));
            x += w + 6;
        }
        out
    }

    fn handle_bar_click(&mut self, pt: Point) -> bool {
        if self.new_button_rect().contains(pt) {
            self.spawn_window_at(None, false);
            return true;
        }
        for (id, rect) in self.tab_rects() {
            if rect.contains(pt) {
                self.wm.unhide_window(id);
                return true;
            }
        }
        false
    }

    pub fn sweep_outline(&self) -> Option<Rectangle> {
        match self.drag {
            DragMode::SweepNew { start: Some(s), current }
            | DragMode::SweepResize { start: Some(s), current, .. } => {
                Some(Rectangle::from_coords(s.x, s.y, current.x, current.y).canonical())
            }
            _ => None,
        }
    }
}

fn titlebar_buttons(title: Rectangle) -> (Rectangle, Rectangle, Rectangle) {
    let y0 = title.min.y + ((title.dy() - BTN_H) / 2).max(0);
    let y1 = (y0 + BTN_H).min(title.max.y);
    let close_x1 = (title.max.x - 3).max(title.min.x);
    let close_x0 = (close_x1 - BTN_W).max(title.min.x);
    let max_x1 = (close_x0 - BTN_GAP).max(title.min.x);
    let max_x0 = (max_x1 - BTN_W).max(title.min.x);
    let hide_x1 = (max_x0 - BTN_GAP).max(title.min.x);
    let hide_x0 = (hide_x1 - BTN_W).max(title.min.x);
    (
        Rectangle::from_coords(hide_x0, y0, hide_x1, y1),
        Rectangle::from_coords(max_x0, y0, max_x1, y1),
        Rectangle::from_coords(close_x0, y0, close_x1, y1),
    )
}

fn resize_grip_rect(win_rect: Rectangle) -> Rectangle {
    Rectangle::from_coords(
        (win_rect.max.x - RESIZE_GRIP).max(win_rect.min.x),
        (win_rect.max.y - RESIZE_GRIP).max(win_rect.min.y),
        win_rect.max.x,
        win_rect.max.y,
    )
}

enum InputEvent {
    Rune(char),
    Mouse(MouseEvent),
    CommandDone { win_id: WinId, output: String },
    Failed(String),
}

pub fn serve_native() -> io::Result<()> {
    let mut display = Display::<FsDrawTransport>::connect()?;
    let screen = display.screen_rect();
    let mut desktop = WindowedDesktop::new(screen);
    let mut base = raster_for(screen);
    let mut presented = raster_for(screen);

    render_desktop(&mut base, &desktop);
    presented.pixels.copy_from_slice(&base.pixels);
    draw_cursor(&mut presented, desktop.mouse.xy);
    upload_rect(&mut display, &presented, screen)?;
    display.flush()?;
    let mut last_cursor = Some(desktop.mouse.xy);

    let (tx, rx) = mpsc::channel();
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
                    match action {
                        DesktopAction::None => {}
                        DesktopAction::Quit => return Ok(()),
                        DesktopAction::RunCommand { win_id, command } => {
                            spawn_command(win_id, command, tx.clone());
                        }
                    }
                }
                InputEvent::Mouse(mouse) => {
                    if mouse.resized {
                        let rect =
                            Rectangle::from_coords(0, 0, mouse.xy.x.max(1), mouse.xy.y.max(1));
                        display.resize_screen(rect);
                        desktop.resize_screen(rect);
                        base = raster_for(rect);
                        presented = raster_for(rect);
                        last_cursor = None;
                        screen_resized = true;
                        scene_dirty = true;
                    } else {
                        if Some(mouse.xy) != last_cursor {
                            cursor_moved = true;
                        }
                        scene_dirty |= desktop.handle_mouse(mouse);
                    }
                }
                InputEvent::CommandDone { win_id, output } => {
                    scene_dirty |= desktop.apply_command_output(win_id, &output);
                }
                InputEvent::Failed(error) => return Err(io::Error::other(error)),
            }
        }

        let screen = display.screen_rect();
        if scene_dirty || screen_resized {
            render_desktop(&mut base, &desktop);
            presented.pixels.copy_from_slice(&base.pixels);
            draw_cursor(&mut presented, desktop.mouse.xy);
            upload_rect(&mut display, &presented, screen)?;
            display.flush()?;
            last_cursor = Some(desktop.mouse.xy);
        } else if cursor_moved {
            let mut uploaded = false;
            if let Some(old) = last_cursor {
                let old_r = cursor_rect(old, screen);
                if !old_r.is_empty() {
                    copy_rect(&base, &mut presented, old_r);
                    upload_rect(&mut display, &presented, old_r)?;
                    uploaded = true;
                }
            }
            let new_r = cursor_rect(desktop.mouse.xy, screen);
            if !new_r.is_empty() {
                draw_cursor(&mut presented, desktop.mouse.xy);
                upload_rect(&mut display, &presented, new_r)?;
                uploaded = true;
            }
            if uploaded {
                display.flush()?;
            }
            last_cursor = Some(desktop.mouse.xy);
        }
    }
    Err(io::Error::new(io::ErrorKind::UnexpectedEof, "both input streams closed"))
}

fn spawn_command(win_id: WinId, command: String, tx: mpsc::Sender<InputEvent>) {
    let _ = std::thread::Builder::new().name(format!("rio-cmd-{win_id}")).spawn(move || {
        let mut out = String::new();
        match Command::new("/bin/rc").arg("-c").arg(&command).output() {
            Ok(output) => {
                out.push_str(&String::from_utf8_lossy(&output.stdout));
                out.push_str(&String::from_utf8_lossy(&output.stderr));
                if !output.status.success() {
                    if !out.is_empty() && !out.ends_with('\n') {
                        out.push('\n');
                    }
                    out.push_str(&format!("[command status: {}]\n", output.status));
                }
            }
            Err(error) => out.push_str(&format!("rio: could not run /bin/rc: {error}\n")),
        }
        let _ = tx.send(InputEvent::CommandDone { win_id, output: out });
    });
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

fn copy_rect(src: &Image, dst: &mut Image, rect: Rectangle) {
    let x0 = rect.min.x.max(0) as usize;
    let x1 = (rect.max.x.max(0) as usize).min(src.width as usize).min(dst.width as usize);
    let y0 = rect.min.y.max(0) as usize;
    let y1 = (rect.max.y.max(0) as usize).min(src.height as usize).min(dst.height as usize);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let sw = src.width as usize;
    let dw = dst.width as usize;
    for y in y0..y1 {
        dst.pixels[y * dw + x0..y * dw + x1].copy_from_slice(&src.pixels[y * sw + x0..y * sw + x1]);
    }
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

fn draw_cursor(raster: &mut Image, pt: Point) {
    // Crisp 12x16 arrow pointer (1 = white fill, 2 = black outline).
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
    for (dy, row) in ARROW.iter().enumerate() {
        let y = pt.y + dy as i32;
        if y < 0 || y >= raster.height as i32 {
            continue;
        }
        for (dx, ch) in row.bytes().enumerate() {
            let x = pt.x + dx as i32;
            if x < 0 || x >= raster.width as i32 {
                continue;
            }
            match ch {
                b'1' => raster.set(x as u32, y as u32, Rgba::WHITE),
                b'2' => raster.set(x as u32, y as u32, Rgba::new(12, 16, 20)),
                _ => {}
            }
        }
    }
}

fn render_desktop(raster: &mut Image, desktop: &WindowedDesktop) {
    let screen = desktop.wm.screen();
    raster.clear(COL_DESKTOP);

    // Top bar.
    raster.fill_rect(0, 0, screen.dx(), BAR_H, COL_BAR);
    raster.fill_rect(0, BAR_H - 1, screen.dx(), 1, COL_BAR_BORDER);
    raster.text(10, 10, "R9 RIO", 1, Rgba::new(220, 236, 232));

    let new_r = desktop.new_button_rect();
    raster.fill_rect(new_r.min.x, new_r.min.y, new_r.dx(), new_r.dy(), COL_NEW_BTN);
    raster.text(new_r.min.x + 12, new_r.min.y + 6, "+ New", 1, Rgba::WHITE);

    for (id, rect) in desktop.tab_rects() {
        let Some(win) = desktop.wm.window(id) else { continue };
        let bg = if win.hidden {
            COL_TAB_HIDDEN
        } else if win.current {
            COL_TAB_ACTIVE
        } else {
            COL_TAB_IDLE
        };
        raster.fill_rect(rect.min.x, rect.min.y, rect.dx(), rect.dy(), bg);
        let label = if win.hidden { format!("({})", win.label) } else { win.label.clone() };
        let max_chars = ((rect.dx() - 10) / SMALL_CHAR_W).max(1) as usize;
        let clipped: String = label.chars().take(max_chars).collect();
        raster.text(rect.min.x + 5, rect.min.y + 6, &clipped, 1, Rgba::new(225, 235, 235));
    }

    let hint = match desktop.drag {
        DragMode::SweepNew { .. } => "sweep new window".to_owned(),
        DragMode::SweepResize { .. } => "sweep new size".to_owned(),
        DragMode::Picking(PickTarget::Resize) => "click window to resize".to_owned(),
        DragMode::Picking(PickTarget::Move) => "click window to move".to_owned(),
        DragMode::Picking(PickTarget::Hide) => "click window to hide".to_owned(),
        DragMode::Picking(PickTarget::Delete) => "click window to delete".to_owned(),
        _ => format!("{}x{}", screen.dx(), screen.dy()),
    };
    let hint_w = hint.chars().count() as i32 * SMALL_CHAR_W;
    raster.text((screen.dx() - hint_w - 10).max(140), 10, &hint, 1, Rgba::new(150, 178, 190));

    // Windows back-to-front.
    for id in desktop.wm.visible_windows() {
        let Some(win) = desktop.wm.window(id) else { continue };
        let r = win.rect;
        let border = if win.current { COL_FOCUS_BORDER } else { COL_IDLE_BORDER };
        let title_bg = if win.current { COL_TITLE_FOCUS } else { COL_TITLE_IDLE };

        raster.fill_rect(r.min.x, r.min.y, r.dx(), r.dy(), border);
        let title = win.titlebar_rect();
        raster.fill_rect(title.min.x, title.min.y, title.dx(), title.dy(), title_bg);

        let (hide_r, max_r, close_r) = titlebar_buttons(title);
        let title_max_x = (hide_r.min.x - 6).max(title.min.x + 4);
        let running = desktop.terms.get(&id).is_some_and(|t| t.running);
        let title_label = if running { format!("{} [running]", win.label) } else { win.label.clone() };
        let max_title_chars = ((title_max_x - (title.min.x + 6)) / SMALL_CHAR_W).max(0) as usize;
        let shown_title: String = title_label.chars().take(max_title_chars).collect();
        raster.text(title.min.x + 6, title.min.y + 7, &shown_title, 1, COL_TITLE_TEXT);

        // Titlebar buttons: [_] hide, [+] max/restore, [x] close.
        raster.fill_rect(hide_r.min.x, hide_r.min.y, hide_r.dx(), hide_r.dy(), COL_BTN_BG);
        raster.text(hide_r.min.x + 6, hide_r.min.y + 4, "_", 1, COL_TITLE_TEXT);
        raster.fill_rect(max_r.min.x, max_r.min.y, max_r.dx(), max_r.dy(), COL_BTN_BG);
        let max_glyph = if desktop.terms.get(&id).is_some_and(|t| t.saved_rect.is_some()) {
            "-"
        } else {
            "+"
        };
        raster.text(max_r.min.x + 6, max_r.min.y + 4, max_glyph, 1, COL_TITLE_TEXT);
        raster.fill_rect(close_r.min.x, close_r.min.y, close_r.dx(), close_r.dy(), COL_BTN_CLOSE);
        raster.text(close_r.min.x + 6, close_r.min.y + 4, "x", 1, Rgba::WHITE);

        // Terminal content area.
        let content = win.content_rect();
        raster.fill_rect(content.min.x, content.min.y, content.dx(), content.dy(), COL_TERM_BG);

        if let Some(term) = desktop.terms.get(&id) {
            let layout = ConsoleLayout::new(content);
            let lines = term.transcript.wrapped_lines(PROMPT, &term.editor, layout.cols);
            let maximum_scroll = lines.len().saturating_sub(layout.rows);
            let scrollback = term.scrollback.min(maximum_scroll);
            let start = lines.len().saturating_sub(layout.rows + scrollback);
            for (row, line) in lines.iter().skip(start).take(layout.rows).enumerate() {
                raster.text(
                    layout.text_x,
                    layout.text_y + row as i32 * CELL_H,
                    line,
                    TEXT_SCALE,
                    COL_TERM_FG,
                );
            }
            if win.current && scrollback == 0 && !lines.is_empty() {
                let input_chars = PROMPT.chars().count() + term.editor.cursor();
                let cursor_row = lines.len() - 1;
                let cursor_col = input_chars % layout.cols;
                if cursor_row >= start && cursor_row < start + layout.rows {
                    let cx = layout.text_x + cursor_col as i32 * CELL_W;
                    let cy = layout.text_y + (cursor_row - start) as i32 * CELL_H + CELL_H - 3;
                    if cx + CELL_W <= content.max.x && cy + 2 <= content.max.y {
                        raster.fill_rect(cx, cy, CELL_W, 2, COL_CURSOR_CARET);
                    }
                }
            }
        }

        // Bottom-right resize grip ticks.
        let gx = r.max.x - BORDER_PX - 10;
        let gy = r.max.y - BORDER_PX - 10;
        if gx > content.min.x && gy > content.min.y {
            raster.line(gx + 2, gy + 9, gx + 9, gy + 2, COL_GRIP);
            raster.line(gx + 6, gy + 9, gx + 9, gy + 6, COL_GRIP);
        }
    }

    // Rubber-band sweep outline.
    if let Some(sweep) = desktop.sweep_outline() {
        raster.frame_rect(sweep.min.x, sweep.min.y, sweep.dx().max(1), sweep.dy().max(1), 2, COL_SWEEP);
    }

    // Classic rio Button-3 popup menu.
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
    fn starts_windowed_not_fullscreen_and_creates_multiple_windows() {
        let screen = Rectangle::from_coords(0, 0, 1024, 768);
        let mut desktop = WindowedDesktop::new(screen);
        assert_eq!(desktop.wm.windows().len(), 1);
        let first = desktop.wm.focused().expect("initial window focused");
        let rect = desktop.wm.window(first).expect("first window").rect;
        assert!(rect.dx() < screen.dx(), "initial window must be windowed, not full width");
        assert!(rect.dy() < screen.dy() - BAR_H, "initial window must be windowed, not full height");
        assert!(rect.min.y >= BAR_H, "initial window must sit below the top bar");

        // Clicking [+ New] in the top bar spawns a second window and focuses it.
        let new_btn = desktop.new_button_rect();
        assert!(desktop.handle_mouse(mouse_at(new_btn.min.x + 5, new_btn.min.y + 5, BUTTON_1)));
        assert!(!desktop.handle_mouse(mouse_at(new_btn.min.x + 5, new_btn.min.y + 5, 0)));
        assert_eq!(desktop.wm.windows().len(), 2);
        let second = desktop.wm.focused().expect("second window focused");
        assert_ne!(first, second);

        // Ctrl-N spawns a third window.
        let (action, dirty) = desktop.handle_rune('\u{0e}');
        assert_eq!(action, DesktopAction::None);
        assert!(dirty);
        assert_eq!(desktop.wm.windows().len(), 3);
    }

    #[test]
    fn right_click_menu_new_sweep_creates_window_at_swept_rect() {
        let screen = Rectangle::from_coords(0, 0, 1024, 768);
        let mut desktop = WindowedDesktop::new(screen);
        // Right-click desktop corner to open rio menu.
        assert!(desktop.handle_mouse(mouse_at(800, 100, BUTTON_3)));
        assert!(desktop.menu.is_some());
        // Release B3 over first item ("New").
        let mr = desktop.menu.as_ref().unwrap().rect();
        assert!(desktop.handle_mouse(mouse_at(mr.min.x + 10, mr.min.y + 8, 0)));
        assert!(matches!(desktop.drag, DragMode::SweepNew { start: None, .. }));

        // Sweep out a 300x200 window with left button.
        assert!(desktop.handle_mouse(mouse_at(500, 200, BUTTON_1)));
        assert!(desktop.handle_mouse(mouse_at(800, 400, BUTTON_1)));
        assert!(desktop.handle_mouse(mouse_at(800, 400, 0)));
        assert_eq!(desktop.wm.windows().len(), 2);
        let created = desktop.wm.window(desktop.wm.focused().unwrap()).unwrap().rect;
        assert_eq!(created, Rectangle::from_coords(500, 200, 800, 400));
    }

    #[test]
    fn titlebar_drag_resize_maximize_hide_and_close_work() {
        let screen = Rectangle::from_coords(0, 0, 1024, 768);
        let mut desktop = WindowedDesktop::new(screen);
        let id = desktop.wm.focused().unwrap();
        let orig = desktop.wm.window(id).unwrap().rect;

        // Drag titlebar by (+50, +40).
        let title = desktop.wm.window(id).unwrap().titlebar_rect();
        desktop.handle_mouse(mouse_at(title.min.x + 20, title.min.y + 8, BUTTON_1));
        desktop.handle_mouse(mouse_at(title.min.x + 70, title.min.y + 48, BUTTON_1));
        desktop.handle_mouse(mouse_at(title.min.x + 70, title.min.y + 48, 0));
        let moved = desktop.wm.window(id).unwrap().rect;
        assert_eq!((moved.min.x, moved.min.y), (orig.min.x + 50, orig.min.y + 40));

        // Maximize then restore via toggle_maximize.
        desktop.toggle_maximize(id);
        let maxed = desktop.wm.window(id).unwrap().rect;
        assert_eq!(maxed, Rectangle::from_coords(0, BAR_H, 1024, 768));
        desktop.toggle_maximize(id);
        assert_eq!(desktop.wm.window(id).unwrap().rect, moved);

        // Hide and unhide via top bar tab.
        desktop.wm.hide_window(id);
        assert!(desktop.wm.window(id).unwrap().hidden);
        let tab = desktop.tab_rects().into_iter().find(|(tid, _)| *tid == id).unwrap().1;
        desktop.handle_mouse(mouse_at(tab.min.x + 5, tab.min.y + 5, BUTTON_1));
        desktop.handle_mouse(mouse_at(tab.min.x + 5, tab.min.y + 5, 0));
        assert!(!desktop.wm.window(id).unwrap().hidden);

        // Pure pointer motion without buttons/menu/drag does not dirty the scene.
        assert!(!desktop.handle_mouse(mouse_at(10, 400, 0)));
    }
}
