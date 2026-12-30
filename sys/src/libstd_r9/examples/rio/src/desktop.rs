//! Authentic Plan 9 `rio` desktop over `/dev/draw`, `/dev/mouse`, and `/dev/cons`.
//!
//! Windows are bare bordered frames running a persistent `/bin/rc -i` shell
//! (no titlebars, no window buttons, no top panel).  Button 3 opens the classic
//! `rio` menu (`New`, `Resize`, `Move`, `Delete`, `Hide`, `Reload`, plus hidden
//! windows); border edges move windows, border corners resize them, and exiting
//! a window's `rc` shell (`exit` or Ctrl-D) closes its window.
//!
//! Style comes from one [`DesktopStyle`] snapshot built from a
//! [`ResolvedDesktop`]; geometry, colours, wallpaper, effects, the shell font,
//! pointer remapping, wheel routing and console editing live in their own modules.

#![allow(unexpected_cfgs)]

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::process::{ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use guitools::pixel::{Image, Rgba as Px};
use r9_desktop_config::{
    ColorRole, GeometryValue, LaunchMeta, Modifiers, ResolvedDesktop, Rgba, ScrollStep,
    StartupWindow,
};
use r9_draw::color::{Color, RGBA32};
use r9_draw::damage::{CompositeSupport, DamageReader};
use r9_draw::display::{Display, DrawTransport, FsDrawTransport};
use r9_draw::fontfile::{FontAssetSource, StdFontSource};
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::{
    BUTTON_1, BUTTON_2, BUTTON_3, Keyboardctl, MOUSEX_PATH, MouseEvent, Mousectl, PointerSample,
    PointerSource, ResetCause,
};
use r9_gpui::theme::{CLASSIC_BORDER_WIDTH, Theme, bevel_highlight, bevel_shadow};
use r9_gpui::{FrameScheduler, Hitbox, LayoutHitbox};

use crate::config::{
    CfgRoot, ConfigWatcher, PointerProbe, PointerReading, Prepared, ReloadRequest,
    ReloadStep, Selection, Snapshot, StdFs,
};
use crate::console_layout::{ConsoleLayout, VisualRow, WrappedText};
use crate::effects::{
    Backdrop, Bevel, BodyLayer, BodySource, Canvas, Compositor, Layer, px, scale_alpha,
    window_extent_rounded,
};
use crate::frame_phases::{
    MENU_HITBOX_ID, PhaseCounts, PhaseEntry, PhaseGate, PhaseReport, SWEEP_HITBOX_ID,
    resolve_hitboxes,
};
use crate::geometry::{
    MENU_BORDER, MENU_WIDTH, MenuLayout, WindowGeometry, WindowHit, rounded_cover_rects,
};
use crate::ornament::{
    OrnamentUpdate, OrnamentWindowSnapshot, RioOrnamentManager,
};
use crate::plumb::PlumbPort;
use crate::pointer::{CancelReason, LogicalSample, PhysicalSample, PointerMapper, Wheel};
use crate::scroll::{
    ConsoleView, ScrollPolicy, SharedScroll, WheelContext, WheelOutcome, WheelTarget,
    is_redundant_restore, pulse_records,
};
use crate::shell_edit::{EDIT_MENU, EditItem, ShellAction, ShellEditor, ShellText};
use crate::shellfont::{CellMetrics, FontDiagnostic, ShellFont};
use crate::wallpaper::{self, AssetSource, FsAssets, PreparedWallpaper, WallpaperCache};
use crate::windev::{WinCursor, WinDevNotice, WinDevRegistry, WinDevShared, serve_windows};
use crate::window::{MIN_WIN_H, MIN_WIN_W, WinId, WindowManager};

const SMALL_CHAR_W: i32 = 6;
const MENU_ITEM_H: i32 = 22;
const CURSOR_W: i32 = 12;
const CURSOR_H: i32 = 16;
const MAX_TRANSCRIPT_LINES: usize = 2048;
const MAX_INPUT_CHARS: usize = 16 * 1024;
const MAX_BATCH: usize = 64;
const B1: i32 = BUTTON_1;
const B2: i32 = BUTTON_2;
const B3: i32 = BUTTON_3;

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

    /// Replace the line; control runes are dropped and the text is clamped to the input limit.
    pub fn set(&mut self, text: &str, cursor: usize) {
        self.text = text.chars().filter(|c| !c.is_control()).take(MAX_INPUT_CHARS).collect();
        self.cursor = cursor.min(self.text.chars().count());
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

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum StyleColor {
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct TextStyle {
    pub fg: Option<StyleColor>,
    pub bg: Option<StyleColor>,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub reverse: bool,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct StyleSpan {
    pub start: usize,
    pub end: usize,
    pub style: TextStyle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StyledRow {
    pub text: String,
    pub spans: Vec<StyleSpan>,
}

impl Default for StyledRow {
    fn default() -> Self {
        Self::plain(String::new())
    }
}

impl StyledRow {
    pub fn plain(text: impl Into<String>) -> Self {
        let text = text.into();
        let end = text.len();
        Self { text, spans: vec![StyleSpan { start: 0, end, style: TextStyle::default() }] }
    }

    pub fn is_plain(&self) -> bool {
        self.spans.iter().all(|span| span.style == TextStyle::default())
    }

    fn cells(&self) -> Vec<(char, TextStyle)> {
        self.text
            .char_indices()
            .map(|(start, ch)| {
                let style = self
                    .spans
                    .iter()
                    .find(|span| start >= span.start && start < span.end)
                    .map_or(TextStyle::default(), |span| span.style);
                (ch, style)
            })
            .collect()
    }

    fn from_cells(cells: &[(char, TextStyle)]) -> Self {
        let mut text = String::new();
        let mut spans: Vec<StyleSpan> = Vec::new();
        for &(ch, style) in cells {
            let start = text.len();
            text.push(ch);
            let end = text.len();
            if let Some(last) = spans.last_mut()
                && last.style == style
                && last.end == start
            {
                last.end = end;
            } else {
                spans.push(StyleSpan { start, end, style });
            }
        }
        if spans.is_empty() {
            spans.push(StyleSpan { start: 0, end: 0, style: TextStyle::default() });
        }
        Self { text, spans }
    }

    fn char_count(&self) -> usize {
        self.text.chars().count()
    }

    fn push_char(&mut self, ch: char, style: TextStyle) {
        if self.text.is_empty() {
            self.text.push(ch);
            self.spans = vec![StyleSpan { start: 0, end: self.text.len(), style }];
            return;
        }
        let start = self.text.len();
        self.text.push(ch);
        let end = self.text.len();
        if let Some(last) = self.spans.last_mut()
            && last.end == start
            && last.style == style
        {
            last.end = end;
        } else {
            self.spans.push(StyleSpan { start, end, style });
        }
    }

    fn pop_char(&mut self) {
        let Some((start, _)) = self.text.char_indices().next_back() else { return };
        self.text.truncate(start);
        let len = self.text.len();
        self.spans.retain_mut(|span| {
            if span.start >= len {
                return false;
            }
            span.end = span.end.min(len);
            span.end > span.start
        });
        if self.spans.is_empty() {
            self.spans.push(StyleSpan { start: 0, end: 0, style: TextStyle::default() });
        }
    }

    fn clear(&mut self) {
        *self = Self::plain(String::new());
    }

    fn truncate_col(&mut self, col: usize) {
        let mut cells = self.cells();
        cells.truncate(col);
        *self = Self::from_cells(&cells);
    }

    fn blank_cols(&mut self, start: usize, end: usize) {
        if start >= end {
            return;
        }
        let mut cells = self.cells();
        let end = end.min(MAX_RAW_COL);
        if cells.len() < end {
            cells.resize(end, (' ', TextStyle::default()));
        }
        for cell in cells.iter_mut().take(end).skip(start) {
            *cell = (' ', TextStyle::default());
        }
        *self = Self::from_cells(&cells);
    }

    fn set_char_col(&mut self, col: usize, ch: char, style: TextStyle) {
        let col = col.min(MAX_RAW_COL);
        let mut cells = self.cells();
        if cells.len() < col {
            cells.resize(col, (' ', TextStyle::default()));
        }
        if col == cells.len() {
            cells.push((ch, style));
        } else {
            cells[col] = (ch, style);
        }
        *self = Self::from_cells(&cells);
    }
}

const MAX_RAW_COL: usize = 4096;

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
enum AnsiState {
    #[default]
    Ground,
    Escape,
    Csi,
    Osc,
}

#[derive(Clone, Debug)]
pub struct Transcript {
    lines: VecDeque<StyledRow>,
    partial: StyledRow,
    /// Lines ever completed; with `partial` it identifies the visible content.
    pushed: u64,
    style: TextStyle,
    ansi: AnsiState,
    csi: String,
    cursor_row: usize,
    cursor_col: usize,
    cursor_visible: bool,
    revision: u64,
}

impl Default for Transcript {
    fn default() -> Self {
        Self {
            lines: VecDeque::new(),
            partial: StyledRow::default(),
            pushed: 0,
            style: TextStyle::default(),
            ansi: AnsiState::Ground,
            csi: String::new(),
            cursor_row: 0,
            cursor_col: 0,
            cursor_visible: true,
            revision: 0,
        }
    }
}

impl Transcript {
    /// Append shell output; returns how many history lines were trimmed from the front.
    pub fn push(&mut self, text: &str) -> usize {
        self.push_mode(text, false)
    }

    /// Append raw-mode shell output (single-line CSI redraws enabled).
    pub fn push_raw(&mut self, text: &str) -> usize {
        self.push_mode(text, true)
    }

    pub(crate) fn push_mode(&mut self, text: &str, raw: bool) -> usize {
        let mut dropped = 0;
        for ch in text.chars() {
            match self.ansi {
                AnsiState::Ground => match ch {
                    '\x1b' => self.ansi = AnsiState::Escape,
                    '\n' => dropped += self.commit_line(),
                    '\r' => {
                        if raw {
                            self.cursor_col = 0;
                        } else {
                            self.partial.clear();
                        }
                    }
                    '\t' => {
                        if raw {
                            let count = self
                                .line_ref(self.cursor_row)
                                .map_or(0, StyledRow::char_count)
                                .max(self.cursor_col);
                            let target = (count / 8 + 1) * 8;
                            while self.cursor_col < target.min(MAX_RAW_COL) {
                                self.raw_put(' ');
                            }
                        } else {
                            let count = self.partial.char_count();
                            for _ in 0..8 - count % 8 {
                                self.partial.push_char(' ', self.style);
                            }
                        }
                    }
                    '\u{08}' => {
                        if raw {
                            self.cursor_col = self.cursor_col.saturating_sub(1);
                        } else {
                            self.partial.pop_char();
                        }
                    }
                    ch if !ch.is_control() => {
                        if raw {
                            self.raw_put(ch);
                        } else {
                            self.partial.push_char(ch, self.style);
                        }
                    }
                    _ => {}
                },
                AnsiState::Escape => match ch {
                    '[' => {
                        self.ansi = AnsiState::Csi;
                        self.csi.clear();
                    }
                    ']' => self.ansi = AnsiState::Osc,
                    _ => self.ansi = AnsiState::Ground,
                },
                AnsiState::Csi => {
                    self.csi.push(ch);
                    if ('@'..='~').contains(&ch) {
                        let seq = std::mem::take(&mut self.csi);
                        self.ansi = AnsiState::Ground;
                        self.handle_csi(&seq, raw);
                    } else if self.csi.len() > 256 {
                        self.csi.clear();
                        self.ansi = AnsiState::Ground;
                    }
                }
                AnsiState::Osc => match ch {
                    '\x07' => self.ansi = AnsiState::Ground,
                    '\x1b' => self.ansi = AnsiState::Escape,
                    _ => {}
                },
            }
        }
        if !text.is_empty() {
            self.revision = self.revision.wrapping_add(1);
        }
        dropped
    }

    fn commit_line(&mut self) -> usize {
        let line = std::mem::take(&mut self.partial);
        self.lines.push_back(line);
        self.pushed += 1;
        let mut dropped = 0;
        while self.lines.len() > MAX_TRANSCRIPT_LINES {
            self.lines.pop_front();
            dropped += 1;
        }
        self.cursor_row = 0;
        self.cursor_col = 0;
        dropped
    }

    fn line_ref(&self, row: usize) -> Option<&StyledRow> {
        if row == 0 {
            Some(&self.partial)
        } else {
            self.lines.get(self.lines.len().checked_sub(row)?)
        }
    }

    fn line_mut(&mut self, row: usize) -> Option<&mut StyledRow> {
        if row == 0 {
            Some(&mut self.partial)
        } else {
            let index = self.lines.len().checked_sub(row)?;
            self.lines.get_mut(index)
        }
    }

    fn raw_put(&mut self, ch: char) {
        let row = self.cursor_row.min(self.lines.len());
        let col = self.cursor_col.min(MAX_RAW_COL);
        self.cursor_row = row;
        self.cursor_col = col;
        let style = self.style;
        if let Some(line) = self.line_mut(row) {
            line.set_char_col(col, ch, style);
            self.cursor_col = (col + 1).min(MAX_RAW_COL);
        }
    }

    fn handle_csi(&mut self, seq: &str, raw: bool) {
        let Some(final_ch) = seq.chars().last() else { return };
        let params = &seq[..seq.len() - final_ch.len_utf8()];
        match final_ch {
            'm' => {
                if !params.starts_with('?') {
                    self.apply_sgr(params);
                }
            }
            'K' if raw => {
                let mode = csi_param(params, 0, 0);
                let row = self.cursor_row.min(self.lines.len());
                let col = self.cursor_col;
                if let Some(line) = self.line_mut(row) {
                    match mode {
                        0 => line.truncate_col(col),
                        1 => line.blank_cols(0, col + 1),
                        _ => line.clear(),
                    }
                }
            }
            'J' if raw => {
                let mode = csi_param(params, 0, 0);
                let row = self.cursor_row.min(self.lines.len());
                let col = self.cursor_col;
                match mode {
                    0 => {
                        if let Some(line) = self.line_mut(row) {
                            line.truncate_col(col);
                        }
                        if row > 0 {
                            self.partial.clear();
                            for newer in 1..row {
                                if let Some(line) = self.line_mut(newer) {
                                    line.clear();
                                }
                            }
                        }
                    }
                    1 => {
                        if let Some(line) = self.line_mut(row) {
                            line.blank_cols(0, col + 1);
                        }
                        for older in row + 1..=self.lines.len() {
                            if let Some(line) = self.line_mut(older) {
                                line.clear();
                            }
                        }
                    }
                    _ => {
                        for line in self.lines.iter_mut() {
                            line.clear();
                        }
                        self.partial.clear();
                        self.cursor_row = 0;
                        self.cursor_col = 0;
                    }
                }
            }
            'C' if raw => {
                self.cursor_col = self
                    .cursor_col
                    .saturating_add(csi_param(params, 0, 1))
                    .min(MAX_RAW_COL);
            }
            'D' if raw => {
                self.cursor_col = self.cursor_col.saturating_sub(csi_param(params, 0, 1));
            }
            'G' if raw => {
                self.cursor_col =
                    csi_param(params, 0, 1).saturating_sub(1).min(MAX_RAW_COL);
            }
            'A' if raw => {
                self.cursor_row =
                    self.cursor_row.saturating_add(csi_param(params, 0, 1)).min(self.lines.len());
            }
            'B' if raw => {
                self.cursor_row = self.cursor_row.saturating_sub(csi_param(params, 0, 1));
            }
            'h' | 'l' if params.starts_with('?') => {
                if csi_param(params, 0, 0) == 25 {
                    self.cursor_visible = final_ch == 'h';
                }
            }
            _ => {}
        }
    }

    fn apply_sgr(&mut self, params: &str) {
        if params.is_empty() {
            self.style = TextStyle::default();
            return;
        }
        let groups: Vec<Vec<u16>> = params
            .split(';')
            .map(|group| {
                group
                    .split(':')
                    .map(|part| part.parse::<u16>().unwrap_or(0))
                    .collect()
            })
            .collect();
        let mut i = 0;
        while i < groups.len() {
            let group = &groups[i];
            if group.len() > 1 {
                self.apply_sgr_colon(group);
                i += 1;
                continue;
            }
            let value = group.first().copied().unwrap_or(0);
            match value {
                38 | 48 => {
                    let fg = value == 38;
                    let Some(next) = groups.get(i + 1) else { break };
                    if next.len() > 1 {
                        let mut combined = vec![value];
                        combined.extend_from_slice(next);
                        self.apply_sgr_colon(&combined);
                        i += 2;
                        continue;
                    }
                    match next.first().copied().unwrap_or(0) {
                        5 => {
                            if let Some(n) = groups
                                .get(i + 2)
                                .and_then(|g| g.first().copied())
                                .and_then(|n| u8::try_from(n).ok())
                            {
                                let color = Some(StyleColor::Indexed(n));
                                if fg {
                                    self.style.fg = color;
                                } else {
                                    self.style.bg = color;
                                }
                            }
                            i += 3;
                        }
                        2 => {
                            let channel = |offset: usize| {
                                groups
                                    .get(i + offset)
                                    .and_then(|g| g.first().copied())
                                    .and_then(|v| u8::try_from(v).ok())
                            };
                            if let (Some(r), Some(g), Some(b)) = (channel(2), channel(3), channel(4))
                            {
                                let color = Some(StyleColor::Rgb(r, g, b));
                                if fg {
                                    self.style.fg = color;
                                } else {
                                    self.style.bg = color;
                                }
                            }
                            i += 5;
                        }
                        _ => i += 2,
                    }
                }
                _ => {
                    self.apply_sgr_value(value);
                    i += 1;
                }
            }
        }
    }

    fn apply_sgr_colon(&mut self, sub: &[u16]) {
        let Some(&code) = sub.first() else { return };
        match code {
            38 | 48 => {
                let fg = code == 38;
                match sub.get(1).copied() {
                    Some(5) => {
                        let Some(n) =
                            sub.get(2).copied().and_then(|n| u8::try_from(n).ok())
                        else {
                            return;
                        };
                        let color = Some(StyleColor::Indexed(n));
                        if fg {
                            self.style.fg = color;
                        } else {
                            self.style.bg = color;
                        }
                    }
                    Some(2) => {
                        let rgb = if sub.len() >= 6 {
                            (
                                u8::try_from(sub[3]).ok(),
                                u8::try_from(sub[4]).ok(),
                                u8::try_from(sub[5]).ok(),
                            )
                        } else if sub.len() == 5 {
                            (
                                u8::try_from(sub[2]).ok(),
                                u8::try_from(sub[3]).ok(),
                                u8::try_from(sub[4]).ok(),
                            )
                        } else {
                            (None, None, None)
                        };
                        if let (Some(r), Some(g), Some(b)) = rgb {
                            let color = Some(StyleColor::Rgb(r, g, b));
                            if fg {
                                self.style.fg = color;
                            } else {
                                self.style.bg = color;
                            }
                        }
                    }
                    _ => {}
                }
            }
            other if sub.len() == 1 => self.apply_sgr_value(other),
            _ => {}
        }
    }

    fn apply_sgr_value(&mut self, value: u16) {
        match value {
            0 => self.style = TextStyle::default(),
            1 => self.style.bold = true,
            2 => self.style.dim = true,
            3 => self.style.italic = true,
            4 => self.style.underline = true,
            7 => self.style.reverse = true,
            21 | 22 => {
                self.style.bold = false;
                self.style.dim = false;
            }
            23 => self.style.italic = false,
            24 => self.style.underline = false,
            27 => self.style.reverse = false,
            30..=37 => self.style.fg = Some(StyleColor::Indexed((value - 30) as u8)),
            39 => self.style.fg = None,
            40..=47 => self.style.bg = Some(StyleColor::Indexed((value - 40) as u8)),
            49 => self.style.bg = None,
            90..=97 => self.style.fg = Some(StyleColor::Indexed((value - 90 + 8) as u8)),
            100..=107 => self.style.bg = Some(StyleColor::Indexed((value - 100 + 8) as u8)),
            _ => {}
        }
    }

    pub fn lines(&self) -> impl Iterator<Item = &str> {
        self.lines.iter().map(|row| row.text.as_str())
    }

    pub fn styled_lines(&self) -> impl Iterator<Item = &StyledRow> {
        self.lines.iter()
    }

    pub fn styled_line(&self, index: usize) -> Option<&StyledRow> {
        self.lines.get(index)
    }

    pub fn partial(&self) -> &str {
        &self.partial.text
    }

    pub fn styled_partial(&self) -> &StyledRow {
        &self.partial
    }

    pub fn cursor_row(&self) -> usize {
        self.cursor_row
    }

    pub fn cursor_col(&self) -> usize {
        self.cursor_col
    }

    pub fn cursor_visible(&self) -> bool {
        self.cursor_visible
    }

    pub fn revision(&self) -> u64 {
        self.revision
    }
}

fn csi_param(params: &str, index: usize, default: usize) -> usize {
    params
        .trim_start_matches('?')
        .split(';')
        .nth(index)
        .and_then(|part| part.parse::<u32>().ok())
        .filter(|value| *value != 0)
        .map_or(default, |value| value as usize)
}

/// Inner rectangle of a classic (4px border, no titlebar) window.
pub fn window_inner_rect(outer: Rectangle) -> Rectangle {
    WindowGeometry::new(outer, CLASSIC_BORDER_WIDTH, false).inner()
}

/// Per-window terminal state owned by [`WindowedDesktop`].
#[derive(Clone, Debug, Default)]
pub struct TermWindow {
    pub transcript: Transcript,
    pub editor: LineEditor,
    pub scrollback: usize,
    /// True while a GUI client inside this window owns `/dev/mouse`.
    pub gui_active: bool,
    /// True while `/dev/consctl` is raw (`rawon`); the transcript stays a console.
    pub cons_raw: bool,
    /// True while a client has this window's `/dev/mouse` open; only then does it get pointer input.
    pub mouse_open: bool,
    pub shell: ShellEditor,
    /// What `/dev/cursor` set: drawn while the pointer is over this window (Harvey's `wsetcursor`).
    pub cursor: Option<WinCursor>,
}

impl ShellText for TermWindow {
    fn history_len(&self) -> usize {
        self.transcript.lines.len()
    }

    fn history_line(&self, n: usize) -> &str {
        &self.transcript.lines[n].text
    }

    fn prompt(&self) -> &str {
        self.transcript.partial()
    }

    fn input(&self) -> &str {
        self.editor.text()
    }

    fn cursor(&self) -> usize {
        self.editor.cursor()
    }
}

impl TermWindow {
    fn output(&mut self, text: &str) {
        let dropped = self.transcript.push_mode(text, self.cons_raw);
        if dropped > 0 {
            self.shell.lines_dropped(dropped);
        }
        self.scrollback = 0;
    }

    /// Submit the editor line as if Enter was typed; returns the bytes for `rc`.
    fn submit(&mut self) -> String {
        let mut line = self.editor.take();
        line.push('\n');
        self.output(&line);
        line
    }

    /// Apply an edited line; every complete (newline-terminated) line is submitted in order.
    fn set_input(&mut self, text: &str, cursor: usize) -> String {
        let mut parts: Vec<&str> = text.split('\n').collect();
        let last = parts.pop().unwrap_or("");
        let mut sent = String::new();
        let mut consumed = 0;
        for part in parts {
            self.editor.set(part, usize::MAX);
            sent.push_str(&self.submit());
            consumed += part.chars().count() + 1;
        }
        self.editor.set(last, cursor.saturating_sub(consumed));
        sent
    }

    /// Harvey's `wcontents`: every line of the transcript, then the prompt and input.
    pub fn contents(&self) -> String {
        let mut text = String::new();
        for line in self.transcript.lines() {
            text.push_str(line);
            text.push('\n');
        }
        text.push_str(self.transcript.partial());
        text.push_str(self.editor.text());
        text
    }

    /// Wrapped transcript plus the active prompt/input line under `layout`.
    pub fn wrapped(&self, layout: &ConsoleLayout) -> WrappedText {
        let active = format!("{}{}", self.transcript.partial(), self.editor.text());
        let caret = self.transcript.partial().chars().count() + self.editor.cursor();
        layout.wrap(self.transcript.lines(), &active, caret)
    }
}

/// Everything the desktop draws and routes with, swapped as one unit between frames.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopStyle {
    pub resolved: ResolvedDesktop,
    pub theme: Theme,
    pub cell: CellMetrics,
    pub scroll: ScrollPolicy,
}

impl DesktopStyle {
    pub fn new(resolved: ResolvedDesktop, cell: CellMetrics) -> Self {
        Self {
            theme: Theme::from_resolved(&resolved),
            scroll: ScrollPolicy::new(&resolved.input),
            resolved,
            cell,
        }
    }

    /// The built-in classic desktop.
    pub fn classic() -> Self {
        prepare_style(&ResolvedDesktop::default(), &StdFontSource).style
    }

    /// Native windows have no titlebar.
    pub fn geometry(&self, outer: Rectangle) -> WindowGeometry {
        WindowGeometry::new(outer, self.theme.border_width, false)
            .with_radius(self.theme.window_corner_radius)
    }

    pub fn console(&self, outer: Rectangle) -> ConsoleLayout {
        ConsoleLayout::new(self.geometry(outer).text(), self.cell)
    }

    pub fn opacity(&self, focused: bool) -> u8 {
        if focused { self.resolved.opacity_focused } else { self.resolved.opacity_unfocused }
    }

    pub fn scroll_step(&self) -> ScrollStep {
        self.resolved.input.lines_per_step
    }
}

/// A style plus the shell font it was measured with; built off the event loop.
#[derive(Debug)]
pub struct PreparedStyle {
    pub style: DesktopStyle,
    pub font: ShellFont,
    pub diagnostic: Option<FontDiagnostic>,
    /// The decoded (and, for a known screen, fitted) wallpaper; `None` when none was prepared.
    pub wallpaper: Option<PreparedWallpaper>,
}

/// Style and font only; the wallpaper is left to [`prepare_style_with`].
pub fn prepare_style(resolved: &ResolvedDesktop, fonts: &dyn FontAssetSource) -> PreparedStyle {
    let (font, diagnostic) = ShellFont::from_spec(&resolved.font, fonts);
    PreparedStyle {
        style: DesktopStyle::new(resolved.clone(), font.metrics()),
        font,
        diagnostic,
        wallpaper: None,
    }
}

/// Everything a configuration needs, including the wallpaper read, decode and fit for `screen`.
pub fn prepare_style_with(
    resolved: &ResolvedDesktop,
    fonts: &dyn FontAssetSource,
    assets: &dyn AssetSource,
    screen: Option<(u32, u32)>,
) -> PreparedStyle {
    let mut prepared = prepare_style(resolved, fonts);
    let fallback = prepared.style.theme.rgba(ColorRole::Desktop);
    prepared.wallpaper =
        resolved.wallpaper.as_ref().map(|spec| wallpaper::prepare(assets, spec, fallback, screen));
    prepared
}

/// Startup-only launch metadata, applied once and never on reload.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LaunchPlan {
    pub workspaces: u32,
    pub autolaunch: Vec<String>,
    pub startup_windows: Vec<StartupWindow>,
}

pub fn launch_plan(meta: Option<&LaunchMeta>) -> LaunchPlan {
    meta.map_or_else(LaunchPlan::default, |m| LaunchPlan {
        workspaces: m.workspaces,
        autolaunch: m.autolaunch.clone(),
        startup_windows: m.startup_windows.clone(),
    })
}

fn signed_offset(rest: &str) -> i64 {
    if rest.is_empty() {
        return 0;
    }
    if let Some(digits) = rest.strip_prefix('+') {
        digits.parse::<i64>().unwrap_or(0)
    } else if let Some(digits) = rest.strip_prefix('-') {
        -digits.parse::<i64>().unwrap_or(0)
    } else {
        0
    }
}

fn text_percent(text: &str) -> Option<i64> {
    text.strip_suffix('%')?.parse::<i64>().ok()
}

fn split_anchor(text: &str, anchors: &[&str]) -> Option<(usize, i64)> {
    for (index, anchor) in anchors.iter().enumerate() {
        if let Some(rest) = text.strip_prefix(*anchor) {
            if rest.is_empty()
                || rest.starts_with('+')
                || rest.starts_with('-')
            {
                return Some((index, signed_offset(rest)));
            }
        }
    }
    None
}

fn resolve_startup_size(value: &GeometryValue, dimension: i64) -> i64 {
    let raw = match value {
        GeometryValue::Px(n) => *n,
        GeometryValue::Text(text) => {
            if let Some(rest) = text.strip_prefix("full") {
                dimension + signed_offset(rest)
            } else if let Some(percent) = text_percent(text) {
                dimension * percent / 100
            } else {
                dimension
            }
        }
    };
    raw.clamp(1, dimension.max(1))
}

fn resolve_startup_x(value: &GeometryValue, screen: Rectangle, width: i64) -> i64 {
    let min_x = i64::from(screen.min.x);
    let max_x = i64::from(screen.max.x);
    let screen_width = i64::from(screen.dx());
    match value {
        GeometryValue::Px(n) => min_x + n,
        GeometryValue::Text(text) => {
            if let Some(percent) = text_percent(text) {
                min_x + screen_width * percent / 100
            } else if let Some((anchor, offset)) =
                split_anchor(text, &["left", "center", "right"])
            {
                match anchor {
                    0 => min_x + offset,
                    1 => min_x + (screen_width - width) / 2 + offset,
                    _ => max_x - width + offset,
                }
            } else {
                min_x
            }
        }
    }
}

fn resolve_startup_y(value: &GeometryValue, screen: Rectangle, height: i64) -> i64 {
    let min_y = i64::from(screen.min.y);
    let max_y = i64::from(screen.max.y);
    let screen_height = i64::from(screen.dy());
    match value {
        GeometryValue::Px(n) => min_y + n,
        GeometryValue::Text(text) => {
            if let Some(percent) = text_percent(text) {
                min_y + screen_height * percent / 100
            } else if let Some((anchor, offset)) =
                split_anchor(text, &["top", "middle", "bottom"])
            {
                match anchor {
                    0 => min_y + offset,
                    1 => min_y + (screen_height - height) / 2 + offset,
                    _ => max_y - height + offset,
                }
            } else {
                min_y
            }
        }
    }
}

/// Resolve a validated startup window against the screen rectangle (Contract C).
pub fn resolve_startup_rect(screen: Rectangle, window: &StartupWindow) -> Rectangle {
    let screen = screen.canonical();
    let width = i64::from(screen.dx());
    let height = i64::from(screen.dy());
    let w = resolve_startup_size(&window.width, width);
    let h = resolve_startup_size(&window.height, height);
    let min_x = i64::from(screen.min.x);
    let max_x = i64::from(screen.max.x);
    let min_y = i64::from(screen.min.y);
    let max_y = i64::from(screen.max.y);
    let x = resolve_startup_x(&window.x, screen, w).clamp(min_x, (max_x - w).max(min_x));
    let y = resolve_startup_y(&window.y, screen, h).clamp(min_y, (max_y - h).max(min_y));
    Rectangle::from_coords(x as i32, y as i32, (x + w) as i32, (y + h) as i32)
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction {
    New,
    Resize,
    Move,
    Delete,
    Hide,
    Reload,
    Unhide(WinId),
    Edit(EditItem),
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
    /// The button whose release over an item commits it.
    pub button: i32,
    /// The console an editing menu acts on.
    pub target: Option<WinId>,
    pub item_gap: u32,
    pub item_inset: u32,
    pub corner_radius: u32,
    pub item_corner_radius: u32,
}

impl ContextMenu {
    pub fn layout(&self) -> MenuLayout {
        MenuLayout::new(
            self.origin,
            self.items.len(),
            self.item_gap,
            self.item_inset,
            self.corner_radius,
            self.item_corner_radius,
        )
    }

    pub fn rect(&self) -> Rectangle {
        self.layout().outer()
    }

    fn hit_index(&self, pt: Point) -> Option<usize> {
        self.layout().hit(pt)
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
    /// `then` follows `event` into the same queue (a wheel pulse's restore record).
    ForwardMouse { win_id: WinId, event: MouseEvent, then: Option<MouseEvent> },
    /// The menu `Reload` item: reread the selected configuration and retry assets.
    Reload,
    /// The B2 `plumb` item: send `data` with the window's `wdir`.
    Plumb { win_id: WinId, data: String, click: Option<usize> },
}

fn forward(win_id: WinId, event: MouseEvent) -> DesktopAction {
    DesktopAction::ForwardMouse { win_id, event, then: None }
}

/// Complete Plan 9 `rio` desktop state (pure, host-testable).
pub struct WindowedDesktop {
    pub wm: WindowManager,
    pub terms: BTreeMap<WinId, TermWindow>,
    pub mouse: MouseEvent,
    pub prev_buttons: i32,
    pub drag: DragMode,
    pub menu: Option<ContextMenu>,
    pub style: DesktopStyle,
    /// Retained exterior ornament generators and cached quads, configured from
    /// `style.resolved.ornaments`.
    pub ornaments: RioOrnamentManager,
    /// Timestamp of the most recent ornament reconciliation/tick.
    last_ornament_now: u64,
    /// The mouse client owning the current logical gesture, first down to final up.
    pub capture: Option<WinId>,
    /// The plain console owning the current editing gesture.
    pub shell_capture: Option<WinId>,
    pub snarf: Arc<Mutex<Vec<u8>>>,
    /// The `linesPerStep` every window's `scroll` file serves.
    pub scroll_file: SharedScroll,
    last_pulse: Option<LogicalSample>,
    capture_lost: bool,
    /// A sink that closed its mouse mid-gesture and is still owed a final zero.
    lost_sink: Option<WinId>,
    /// The implicit initial window created for the legacy launch path.
    implicit_initial: Option<WinId>,
}

impl WindowedDesktop {
    /// Create a classic desktop with one initial windowed `rc` frame and return its id.
    pub fn new(screen: Rectangle) -> (Self, WinId) {
        Self::with_style(screen, DesktopStyle::classic())
    }

    pub fn with_style(screen: Rectangle, style: DesktopStyle) -> (Self, WinId) {
        let (desktop, initial) =
            Self::for_launch(screen, style, &LaunchPlan::default());
        (desktop, initial.expect("the legacy launch plan creates an initial window"))
    }

    /// Build a desktop for `plan`: the legacy path creates its initial window,
    /// while a plan with explicit startup windows starts empty.
    pub fn for_launch(
        screen: Rectangle,
        style: DesktopStyle,
        plan: &LaunchPlan,
    ) -> (Self, Option<WinId>) {
        let screen = screen.canonical();
        let mut wm = WindowManager::native(screen);
        wm.apply_style(&style.resolved);
        let ornaments = RioOrnamentManager::with_config(style.resolved.ornaments.clone());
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
            scroll_file: SharedScroll::new(style.scroll_step()),
            style,
            ornaments,
            last_ornament_now: 0,
            capture: None,
            shell_capture: None,
            snarf: Arc::new(Mutex::new(Vec::new())),
            last_pulse: None,
            capture_lost: false,
            lost_sink: None,
            implicit_initial: None,
        };
        if plan.startup_windows.is_empty() {
            let initial = desktop.initial_window_rect();
            let id = desktop.alloc_term_window(Some(initial));
            desktop.implicit_initial = Some(id);
            (desktop, Some(id))
        } else {
            (desktop, None)
        }
    }

    /// Swap the style between frames; shells, focus, Z-order, IDs and snarf are untouched.
    pub fn set_style(&mut self, style: DesktopStyle) {
        let now = self.last_ornament_now;
        self.set_style_at(style, now);
    }

    /// Swap the style at activation time `now`, timestamping ornament changes.
    pub fn set_style_at(&mut self, style: DesktopStyle, now: u64) {
        self.wm.apply_style(&style.resolved);
        self.scroll_file.set(style.scroll_step());
        self.ornaments.configure(&style.resolved.ornaments, now);
        self.last_ornament_now = now;
        self.style = style;
        self.clamp_scrollback();
    }

    /// Reconcile the ornament manager with current visible windows, then tick it at `now`.
    pub fn sync_ornaments(&mut self, now: u64) -> OrnamentUpdate {
        let reconciled = self.reconcile_ornaments(now);
        let ticked = self.tick_ornaments(now);
        self.last_ornament_now = now;
        reconciled.merge(ticked)
    }

    /// Reconcile retained ornament state with the visible window list at `now`.
    pub fn reconcile_ornaments(&mut self, now: u64) -> OrnamentUpdate {
        let screen = self.wm.screen();
        let interacting = match self.drag {
            DragMode::Moving { id, .. }
            | DragMode::Resizing { id, .. }
            | DragMode::SweepResize { id, .. } => Some(id),
            DragMode::None | DragMode::SweepNew { .. } | DragMode::Picking(_) => None,
        };
        let ids = self.wm.visible_windows();
        let mut snaps = Vec::with_capacity(ids.len());
        for (z, &id) in ids.iter().enumerate() {
            let Some(win) = self.wm.window(id) else { continue };
            snaps.push(OrnamentWindowSnapshot {
                id,
                outer: win.rect.canonical(),
                z_position: z.min(u32::MAX as usize) as u32,
                label: &win.label,
                interacting: interacting == Some(id),
            });
        }
        let update = self.ornaments.reconcile(&snaps, screen, now);
        self.last_ornament_now = now;
        update
    }

    /// Tick retained ornament generators at `now`.
    pub fn tick_ornaments(&mut self, now: u64) -> OrnamentUpdate {
        let screen = self.wm.screen();
        let update = self.ornaments.tick(now, screen);
        self.last_ornament_now = now;
        update
    }

    /// Earliest ornament-owned dwell, growth, or sway deadline.
    pub fn next_ornament_deadline(&self) -> Option<u64> {
        self.ornaments.next_deadline()
    }

    /// Current ornament visual revision.
    pub fn ornament_visual_revision(&self) -> u64 {
        self.ornaments.visual_revision()
    }

    /// One window's geometry under its own border width (no titlebar natively).
    pub fn geometry(&self, id: WinId) -> Option<WindowGeometry> {
        let win = self.wm.window(id)?;
        Some(
            WindowGeometry::new(win.rect, win.border_width(), false)
                .with_radius(win.corner_radius()),
        )
    }

    /// Clamp every console's scrollback after a reflow.
    pub fn clamp_scrollback(&mut self) {
        let ids: Vec<WinId> = self.terms.keys().copied().collect();
        for id in ids {
            if let Some((layout, text)) = self.console_view(id)
                && let Some(term) = self.terms.get_mut(&id)
            {
                term.scrollback = layout.clamp_scroll(text.len(), term.scrollback);
            }
        }
    }

    /// The console layout and wrapped text of a window.
    pub fn console_view(&self, id: WinId) -> Option<(ConsoleLayout, WrappedText)> {
        let g = self.geometry(id)?;
        let term = self.terms.get(&id)?;
        let layout = ConsoleLayout::new(g.text(), self.style.cell);
        let text = term.wrapped(&layout);
        Some((layout, text))
    }

    /// A menu, sweep or border grab is in progress.
    pub fn modal_active(&self) -> bool {
        self.menu.is_some() || self.drag != DragMode::None
    }

    fn snarf_text(&self) -> String {
        String::from_utf8_lossy(&self.snarf.lock().unwrap_or_else(|e| e.into_inner())).into_owned()
    }

    fn set_snarf(&self, text: String) {
        *self.snarf.lock().unwrap_or_else(|e| e.into_inner()) = text.into_bytes();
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
        self.alloc_term_window_with_label(rect, None)
    }

    pub fn alloc_term_window_with_label(
        &mut self,
        rect: Option<Rectangle>,
        label: Option<&str>,
    ) -> WinId {
        let chosen = rect.unwrap_or_else(|| self.default_new_rect());
        let spec = format!("-r {} {} {} {}", chosen.min.x, chosen.min.y, chosen.max.x, chosen.max.y);
        let previous = self.wm.focused();
        let id = self.wm.alloc_window("rc", &spec);
        if let Some(win) = self.wm.window_mut(id) {
            win.label = label.map_or_else(|| format!("rc {id}"), str::to_owned);
        }
        self.terms.insert(id, TermWindow::default());
        self.focus_lost(previous);
        id
    }

    /// Create the workspaces and startup windows a launch plan asks for.
    pub fn apply_launch(&mut self, plan: &LaunchPlan) -> Vec<DesktopAction> {
        if !plan.startup_windows.is_empty() {
            if let Some(initial) = self.implicit_initial.take()
                && self.terms.len() == 1
                && self.wm.windows().len() == 1
            {
                self.remove_window(initial);
            }
            let max_workspace = plan
                .startup_windows
                .iter()
                .map(|window| window.workspace.max(0) as u32)
                .max()
                .unwrap_or(0)
                .min(64);
            let desk_count = plan.workspaces.max(max_workspace).min(64);
            for n in 2..=desk_count {
                let _ = self.wm.execute_vdesk_script(&format!("new local desk{n}"));
            }
            let mut actions = Vec::new();
            for window in &plan.startup_windows {
                let rect = resolve_startup_rect(self.wm.screen(), window);
                let win_id =
                    self.alloc_term_window_with_label(Some(rect), window.label.as_deref());
                if window.workspace > 0 {
                    let _ = self.wm.move_to_vdesk(win_id, window.workspace as u32);
                }
                let placed =
                    self.wm.window(win_id).map_or_else(|| self.wm.screen(), |w| w.rect);
                actions.push(DesktopAction::SpawnShell { win_id, rect: placed });
                if window.command != "rc" {
                    actions.push(DesktopAction::SendInput {
                        win_id,
                        data: format!("{}\n", window.command),
                    });
                }
            }
            return actions;
        }
        self.implicit_initial = None;
        for n in 2..=plan.workspaces.min(64) {
            let _ = self.wm.execute_vdesk_script(&format!("new local desk{n}"));
        }
        let mut actions = Vec::new();
        for app in &plan.autolaunch {
            let win_id = self.alloc_term_window(None);
            let rect = self.wm.window(win_id).map_or_else(|| self.wm.screen(), |w| w.rect);
            actions.push(DesktopAction::SpawnShell { win_id, rect });
            actions.push(DesktopAction::SendInput { win_id, data: format!("{app}\n") });
        }
        actions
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
        if self.capture == Some(id) || self.shell_capture == Some(id) {
            self.capture = None;
            self.shell_capture = None;
            self.capture_lost = true;
        }
        if self.menu.as_ref().is_some_and(|m| m.target == Some(id)) {
            self.menu = None;
        }
        existed
    }

    /// True once after the captured window went away; the pointer machine must cancel.
    pub fn take_capture_lost(&mut self) -> bool {
        std::mem::take(&mut self.capture_lost)
    }

    /// Route the cancel's final zero to a sink that closed its mouse mid-gesture.
    fn recapture_lost_sink(&mut self) {
        if let Some(id) = self.lost_sink.take()
            && self.terms.contains_key(&id)
        {
            self.capture = Some(id);
        }
    }

    /// Record a window's `/dev/mouse` open state; closing the captured sink loses capture.
    pub fn set_mouse_open(&mut self, id: WinId, open: bool) {
        if let Some(term) = self.terms.get_mut(&id) {
            term.mouse_open = open;
            if open {
                term.gui_active = true;
            } else if term.cons_raw {
                term.gui_active = false;
            }
        }
        if !open && self.capture == Some(id) {
            self.capture = None;
            self.capture_lost = true;
            self.lost_sink = Some(id);
        }
    }

    /// Forget every gesture: capture, editing, menus and grabs.
    pub fn cancel_pointer(&mut self) {
        self.lost_sink = None;
        self.capture = None;
        self.shell_capture = None;
        self.last_pulse = None;
        self.menu = None;
        self.drag = DragMode::None;
        for term in self.terms.values_mut() {
            term.shell.reset();
        }
    }

    pub fn resize_screen(&mut self, rect: Rectangle) {
        self.wm.resize_screen(rect);
        self.cancel_pointer();
        self.clamp_scrollback();
    }

    pub fn apply_shell_output(&mut self, win_id: WinId, text: &str) -> bool {
        let Some(term) = self.terms.get_mut(&win_id) else { return false };
        if text.is_empty() {
            return false;
        }
        term.output(text);
        true
    }

    fn focus(&mut self, id: WinId) {
        let previous = self.wm.focused();
        self.wm.focus_and_raise(id);
        if previous != Some(id) {
            self.focus_lost(previous);
        }
    }

    fn focus_lost(&mut self, previous: Option<WinId>) {
        if let Some(term) = previous.and_then(|p| self.terms.get_mut(&p)) {
            term.shell.reset();
        }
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
        if term.gui_active || term.cons_raw {
            return (DesktopAction::ForwardCons { win_id: focused, rune }, false);
        }
        match term.editor.handle_rune(rune) {
            Some(true) => {
                let data = term.submit();
                (DesktopAction::SendInput { win_id: focused, data }, true)
            }
            // Ctrl-D on an empty line: send EOF to rc; rc exits and closes the window.
            Some(false) => (DesktopAction::CloseStdin { win_id: focused }, false),
            None => (DesktopAction::None, true),
        }
    }

    /// Apply one raw mouse record as a logical sample; returns the last action it produced.
    pub fn handle_mouse(&mut self, event: MouseEvent) -> (DesktopAction, bool) {
        let wheel = match event.scroll_direction() {
            1 => Some(Wheel::Up),
            -1 => Some(Wheel::Down),
            _ => None,
        };
        let sample = LogicalSample {
            x: event.xy.x,
            y: event.xy.y,
            buttons: (event.buttons & 7) as u8,
            wheel,
        };
        let (actions, dirty) = self.handle_logical(&sample, event.msec);
        (actions.into_iter().last().unwrap_or(DesktopAction::None), dirty)
    }

    /// Apply one logical sample: button edges first, then any wheel pulse.
    pub fn handle_logical(&mut self, s: &LogicalSample, msec: u32) -> (Vec<DesktopAction>, bool) {
        let pt = Point::new(s.x, s.y);
        let curr = i32::from(s.buttons & 7);
        let prev = self.prev_buttons & 7;
        self.mouse = MouseEvent { xy: pt, buttons: s.wire_buttons(), msec, resized: false };
        self.prev_buttons = curr;
        if let Some(pulse) = self.last_pulse.take()
            && is_redundant_restore(&pulse, s)
        {
            return (Vec::new(), false);
        }
        let mut actions = Vec::new();
        let mut dirty = false;
        if s.wheel.is_none() || curr != prev {
            let (action, d) = self.pointer_edges(pt, prev, curr, msec);
            actions.extend(action);
            dirty |= d;
        }
        if let Some(wheel) = s.wheel {
            let (action, d) = self.route_wheel(pt, wheel, s.buttons & 7, msec);
            if matches!(action, Some(DesktopAction::ForwardMouse { .. })) {
                self.last_pulse = Some(*s);
            }
            actions.extend(action);
            dirty |= d;
        }
        (actions, dirty)
    }

    fn wheel_target(&self, id: WinId) -> Option<WheelTarget> {
        let term = self.terms.get(&id)?;
        if term.mouse_open {
            return Some(WheelTarget::Gui);
        }
        if term.gui_active {
            return None;
        }
        let (layout, text) = self.console_view(id)?;
        Some(WheelTarget::Console(ConsoleView {
            visible_rows: layout.rows,
            scrollback: layout.clamp_scroll(text.len(), term.scrollback),
            max_scrollback: layout.max_scroll(text.len()),
        }))
    }

    /// One wheel detent goes to exactly one target, chosen by [`ScrollPolicy`].
    fn route_wheel(&mut self, pt: Point, wheel: Wheel, held: u8, msec: u32) -> (Option<DesktopAction>, bool) {
        let ctx = WheelContext {
            modal: self.modal_active(),
            captured: self.capture.or(self.shell_capture),
            hovered: self.wm.hit_test(pt),
            focused: self.wm.focused(),
        };
        match self.style.scroll.route(&ctx, wheel, held, |id| self.wheel_target(id)) {
            WheelOutcome::ConsoleScroll { win, delta_rows } => {
                let Some((layout, text)) = self.console_view(win) else { return (None, false) };
                let Some(term) = self.terms.get_mut(&win) else { return (None, false) };
                term.scrollback = layout.scroll_by(text.len(), term.scrollback, -i64::from(delta_rows));
                (None, true)
            }
            WheelOutcome::ForwardPulse { win, wheel, held } => {
                let [event, restore] = pulse_records(wheel, held, pt, msec);
                (Some(DesktopAction::ForwardMouse { win_id: win, event, then: Some(restore) }), false)
            }
            WheelOutcome::Consumed => (None, false),
        }
    }

    fn pointer_edges(&mut self, pt: Point, prev: i32, curr: i32, msec: u32) -> (Option<DesktopAction>, bool) {
        let down = curr & !prev;
        let b1_down = down & B1 != 0;
        let b3_down = down & B3 != 0;
        let b1_held = curr & B1 != 0;
        let event = MouseEvent { xy: pt, buttons: curr, msec, resized: false };

        if let Some(id) = self.capture {
            if curr == 0 {
                self.capture = None;
            }
            return (Some(forward(id, event)), false);
        }
        if let Some(id) = self.shell_capture {
            if curr == 0 {
                self.shell_capture = None;
            }
            return self.feed_shell(id, pt, curr);
        }

        let mut dirty = false;
        // Accept both hold-and-release and right-click followed by left-click.
        if let Some(mut menu) = self.menu.take() {
            let new_hover = menu.hit_index(pt);
            if new_hover != menu.hovered {
                menu.hovered = new_hover;
                dirty = true;
            }
            let released = curr & menu.button == 0 && prev & menu.button != 0;
            if (released && new_hover.is_some()) || b1_down {
                let action = new_hover
                    .and_then(|idx| self.activate_menu_action(menu.items[idx].action.clone(), pt, menu.target));
                return (action, true);
            }
            if b3_down {
                self.open_menu_at(pt);
                return (None, true);
            }
            self.menu = Some(menu);
            return (None, dirty);
        }

        match self.drag {
            DragMode::Moving { id, offset, button } => {
                let held = (curr & button) != 0;
                if held && let Some(rect) = self.wm.window(id).map(|w| w.rect) {
                    let nx = pt.x - offset.x;
                    let ny = pt.y - offset.y;
                    let moved = Rectangle::from_coords(nx, ny, nx + rect.dx(), ny + rect.dy());
                    if moved != rect {
                        self.wm.set_geometry(id, moved);
                        dirty = true;
                    }
                }
                if !held {
                    self.drag = DragMode::None;
                    dirty = true;
                }
                return (None, dirty);
            }
            DragMode::Resizing { id, corner, anchor, orig } => {
                if b1_held {
                    let resized = self.style.geometry(orig).resize(corner, pt.x - anchor.x, pt.y - anchor.y);
                    if self.wm.window(id).is_some_and(|w| w.rect != resized) {
                        self.wm.set_geometry(id, resized);
                        dirty = true;
                    }
                } else {
                    self.drag = DragMode::None;
                    dirty = true;
                }
                return (None, dirty);
            }
            DragMode::SweepNew { start, button, .. } => {
                let Some(s) = start else {
                    let btn = sweep_button(b1_down, b3_down);
                    if btn != 0 {
                        self.drag = DragMode::SweepNew { start: Some(pt), current: pt, button: btn };
                        return (None, true);
                    }
                    return (None, dirty);
                };
                if curr & button != 0 {
                    self.drag = DragMode::SweepNew { start: Some(s), current: pt, button };
                    return (None, true);
                }
                let swept = Rectangle::from_coords(s.x, s.y, pt.x, pt.y).canonical();
                let rect = (swept.dx() >= 40 && swept.dy() >= 40).then(|| self.wm.clamp_outer(swept));
                self.drag = DragMode::None;
                let id = self.alloc_term_window(rect);
                let placed = self.wm.window(id).map(|w| w.rect).unwrap_or_else(|| self.wm.screen());
                return (Some(DesktopAction::SpawnShell { win_id: id, rect: placed }), true);
            }
            DragMode::SweepResize { id, start, button, .. } => {
                let Some(s) = start else {
                    let btn = sweep_button(b1_down, b3_down);
                    if btn != 0 {
                        self.drag = DragMode::SweepResize { id, start: Some(pt), current: pt, button: btn };
                        return (None, true);
                    }
                    return (None, dirty);
                };
                if curr & button != 0 {
                    self.drag = DragMode::SweepResize { id, start: Some(s), current: pt, button };
                    return (None, true);
                }
                let swept = Rectangle::from_coords(s.x, s.y, pt.x, pt.y).canonical();
                if swept.dx() >= 40 && swept.dy() >= 40 {
                    self.wm.set_geometry(id, swept);
                }
                self.drag = DragMode::None;
                return (None, true);
            }
            DragMode::Picking(target) => {
                let pick_btn = sweep_button(b1_down, b3_down);
                if pick_btn == 0 {
                    return (None, dirty);
                }
                self.drag = DragMode::None;
                let Some(id) = self.wm.hit_test(pt) else { return (None, true) };
                match target {
                    PickTarget::Resize => {
                        self.focus(id);
                        self.drag = DragMode::SweepResize { id, start: None, current: pt, button: 0 };
                    }
                    PickTarget::Move => {
                        self.focus(id);
                        if let Some(rect) = self.wm.window(id).map(|w| w.rect) {
                            self.drag = DragMode::Moving {
                                id,
                                offset: Point::new(pt.x - rect.min.x, pt.y - rect.min.y),
                                button: pick_btn,
                            };
                        }
                    }
                    PickTarget::Hide => self.wm.hide_window(id),
                    PickTarget::Delete => {
                        self.remove_window(id);
                        return (Some(DesktopAction::KillShell { win_id: id }), true);
                    }
                }
                return (None, true);
            }
            DragMode::None => {}
        }

        if down != 0
            && let Some(id) = self.wm.hit_test(pt)
            && let Some(g) = self.geometry(id)
            && g.hit(pt) != WindowHit::Outside
        {
            let rect = g.outer();
            let hit = g.hit(pt);
            let was_focused = self.wm.focused() == Some(id);
            let (mouse_open, gui) =
                self.terms.get(&id).map_or((false, false), |t| (t.mouse_open, t.gui_active));
            // An open mouse interior gets every logical button before rio's global menu.
            if hit.is_interior() && mouse_open {
                if down & (B1 | B3) != 0 {
                    self.focus(id);
                }
                if curr != 0 {
                    self.capture = Some(id);
                }
                return (Some(forward(id, event)), !was_focused && self.wm.focused() == Some(id));
            }
            if b1_down {
                match hit {
                    WindowHit::Corner(corner) => {
                        self.focus(id);
                        self.drag = DragMode::Resizing { id, corner, anchor: pt, orig: rect };
                        return (None, true);
                    }
                    WindowHit::Edge => {
                        self.focus(id);
                        self.drag = DragMode::Moving {
                            id,
                            offset: Point::new(pt.x - rect.min.x, pt.y - rect.min.y),
                            button: B1,
                        };
                        return (None, true);
                    }
                    _ => {}
                }
            }
            if hit == WindowHit::Scrollbar && !gui {
                if b1_down {
                    self.focus(id);
                    let sb = g.scroll();
                    if let Some((layout, text)) = self.console_view(id)
                        && let Some(term) = self.terms.get_mut(&id)
                    {
                        let step = (layout.rows / 3).max(1) as i64;
                        let older = if pt.y < sb.min.y + sb.dy() / 2 { step } else { -step };
                        term.scrollback = layout.scroll_by(text.len(), term.scrollback, older);
                    }
                    return (None, true);
                }
            } else if hit.is_interior() && !gui {
                if b1_down {
                    self.focus(id);
                }
                if curr != 0 {
                    self.shell_capture = Some(id);
                }
                let (action, d) = self.feed_shell(id, pt, curr);
                return (action, d || !was_focused);
            }
            if b1_down && !b3_down {
                self.focus(id);
                return (None, !was_focused);
            }
        }

        if b3_down {
            self.open_menu_at(pt);
            return (None, true);
        }

        // Plain motion inside the focused mouse client's interior.
        if curr == 0
            && let Some(focused) = self.wm.focused()
            && self.terms.get(&focused).is_some_and(|t| t.mouse_open)
            && self.geometry(focused).is_some_and(|g| g.content().contains(pt))
        {
            return (Some(forward(focused, event)), dirty);
        }
        (None, dirty)
    }

    /// Feed a plain console's editor; it sees every button before the global menus.
    fn feed_shell(&mut self, id: WinId, pt: Point, curr: i32) -> (Option<DesktopAction>, bool) {
        let Some((layout, text)) = self.console_view(id) else { return (None, false) };
        let snarf = self.snarf_text();
        let Some(term) = self.terms.get_mut(&id) else { return (None, false) };
        let pos = layout.hit(&text, layout.clamp_scroll(text.len(), term.scrollback), pt);
        let sample = LogicalSample { x: pt.x, y: pt.y, buttons: curr as u8, wheel: None };
        let raw_paste = term.cons_raw;
        let mut editor = std::mem::take(&mut term.shell);
        let before = editor.selection(&*term);
        let actions = editor.pointer_mode(&*term, &sample, pos, &snarf, raw_paste);
        let changed = editor.selection(&*term) != before;
        term.shell = editor;
        let (action, dirty) = self.apply_shell_actions(id, actions);
        (action, dirty || changed)
    }

    fn apply_shell_actions(&mut self, id: WinId, actions: Vec<ShellAction>) -> (Option<DesktopAction>, bool) {
        let mut sent = String::new();
        let mut dirty = false;
        let mut plumb = None;
        for action in actions {
            match action {
                ShellAction::SetSnarf(text) => self.set_snarf(text),
                ShellAction::EditLine { text, cursor } => {
                    if let Some(term) = self.terms.get_mut(&id) {
                        sent.push_str(&term.set_input(&text, cursor));
                        dirty = true;
                    }
                }
                ShellAction::Submit(line) => {
                    if let Some(term) = self.terms.get_mut(&id) {
                        sent.push_str(&term.set_input(&format!("{line}\n"), 0));
                        dirty = true;
                    }
                }
                ShellAction::OpenEditMenu(at) => {
                    self.end_shell_gesture(id);
                    self.open_edit_menu(at, id);
                    dirty = true;
                }
                ShellAction::OpenWindowMenu(at) => {
                    self.end_shell_gesture(id);
                    self.open_menu_at(at);
                    dirty = true;
                }
                ShellAction::Plumb { data, click } => plumb = Some(DesktopAction::Plumb { win_id: id, data, click }),
                ShellAction::PasteRaw(text) => {
                    if self.terms.get(&id).is_some_and(|term| term.cons_raw) {
                        sent.push_str("\x1b[200~");
                        sent.push_str(&text);
                        sent.push_str("\x1b[201~");
                        dirty = true;
                    }
                }
            }
        }
        let action =
            if sent.is_empty() { plumb } else { Some(DesktopAction::SendInput { win_id: id, data: sent }) };
        (action, dirty)
    }

    fn end_shell_gesture(&mut self, id: WinId) {
        self.shell_capture = None;
        if let Some(term) = self.terms.get_mut(&id) {
            term.shell.reset();
        }
    }

    fn place_menu(&mut self, pt: Point, items: Vec<MenuItem>, button: i32, target: Option<WinId>) {
        let screen = self.wm.screen();
        let theme = &self.style.theme;
        let layout = MenuLayout::new(
            pt,
            items.len(),
            theme.menu_item_gap,
            theme.menu_item_inset,
            theme.menu_corner_radius,
            theme.menu_item_corner_radius,
        );
        let h = layout.height();
        let x = pt.x.clamp(screen.min.x, (screen.max.x - MENU_WIDTH).max(screen.min.x));
        let y = pt.y.clamp(screen.min.y, (screen.max.y - h).max(screen.min.y));
        self.menu = Some(ContextMenu {
            origin: Point::new(x, y),
            items,
            hovered: None,
            button,
            target,
            item_gap: theme.menu_item_gap,
            item_inset: theme.menu_item_inset,
            corner_radius: theme.menu_corner_radius,
            item_corner_radius: theme.menu_item_corner_radius,
        });
    }

    fn open_menu_at(&mut self, pt: Point) {
        let mut items = vec![
            MenuItem { label: "New".into(), action: MenuAction::New },
            MenuItem { label: "Resize".into(), action: MenuAction::Resize },
            MenuItem { label: "Move".into(), action: MenuAction::Move },
            MenuItem { label: "Delete".into(), action: MenuAction::Delete },
            MenuItem { label: "Hide".into(), action: MenuAction::Hide },
            MenuItem { label: "Reload".into(), action: MenuAction::Reload },
        ];
        for (&id, win) in self.wm.windows() {
            if win.hidden {
                items.push(MenuItem { label: win.label.clone(), action: MenuAction::Unhide(id) });
            }
        }
        self.place_menu(pt, items, B3, None);
    }

    fn open_edit_menu(&mut self, pt: Point, id: WinId) {
        let items = EDIT_MENU
            .iter()
            .map(|&item| MenuItem { label: item.label().into(), action: MenuAction::Edit(item) })
            .collect();
        self.place_menu(pt, items, B2, Some(id));
    }

    fn activate_menu_action(&mut self, action: MenuAction, pt: Point, target: Option<WinId>) -> Option<DesktopAction> {
        match action {
            MenuAction::New => self.drag = DragMode::SweepNew { start: None, current: pt, button: 0 },
            MenuAction::Resize => self.drag = DragMode::Picking(PickTarget::Resize),
            MenuAction::Move => self.drag = DragMode::Picking(PickTarget::Move),
            MenuAction::Delete => self.drag = DragMode::Picking(PickTarget::Delete),
            MenuAction::Hide => self.drag = DragMode::Picking(PickTarget::Hide),
            MenuAction::Reload => return Some(DesktopAction::Reload),
            MenuAction::Unhide(id) => self.wm.unhide_window(id),
            MenuAction::Edit(item) => {
                let id = target?;
                let snarf = self.snarf_text();
                let term = self.terms.get_mut(&id)?;
                let raw_paste = term.cons_raw;
                let mut editor = std::mem::take(&mut term.shell);
                let actions = editor.menu_mode(&*term, item, &snarf, raw_paste);
                term.shell = editor;
                return self.apply_shell_actions(id, actions).0;
            }
        }
        None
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

    /// Sweep frame as drawn: never narrower than one pixel.
    fn sweep_frame(&self) -> Option<Rectangle> {
        self.sweep_outline().map(|s| {
            Rectangle::from_coords(s.min.x, s.min.y, s.min.x + s.dx().max(1), s.min.y + s.dy().max(1))
        })
    }
}

fn sweep_button(b1_down: bool, b3_down: bool) -> i32 {
    if b3_down {
        B3
    } else if b1_down {
        B1
    } else {
        0
    }
}

/// Visible slices of each GUI window's published image, bottom to top.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FramePlan {
    pub gui: Vec<(WinId, Rectangle)>,
}

fn subtract(r: Rectangle, cut: Rectangle) -> Vec<Rectangle> {
    let Some(c) = r.intersect(cut) else { return vec![r] };
    [
        Rectangle::from_coords(r.min.x, r.min.y, r.max.x, c.min.y),
        Rectangle::from_coords(r.min.x, c.max.y, r.max.x, r.max.y),
        Rectangle::from_coords(r.min.x, c.min.y, c.min.x, c.max.y),
        Rectangle::from_coords(c.max.x, c.min.y, r.max.x, c.max.y),
    ]
    .into_iter()
    .filter(|p| !p.is_empty())
    .collect()
}

/// The strips a `t`-pixel frame paints, matching [`Canvas::frame`].
fn frame_strips(r: Rectangle, t: i32) -> Vec<Rectangle> {
    if t.saturating_mul(2) >= r.dx() || t.saturating_mul(2) >= r.dy() {
        return vec![r];
    }
    subtract(r, r.inset(t))
}

/// Each GUI window's publication rect minus every window (with its shadow), sweep and menu above it.
pub fn gui_pieces(desk: &WindowedDesktop) -> Vec<(WinId, Rectangle)> {
    let shadow = desk.style.resolved.shadow.as_ref();
    let mut covers: Vec<Rectangle> = Vec::new();
    if let Some(menu) = &desk.menu {
        if shadow.is_some() {
            covers.push(window_extent_rounded(
                menu.rect(),
                shadow,
                desk.style.theme.menu_corner_radius,
            ));
        } else {
            covers.extend(rounded_cover_rects(menu.rect(), menu.layout().outer_radius()));
        }
    }
    if let Some(sweep) = desk.sweep_frame() {
        covers.extend(frame_strips(sweep, 2));
    }
    let mut out = Vec::new();
    for id in desk.wm.visible_windows().into_iter().rev() {
        let Some(win) = desk.wm.window(id) else { continue };
        if desk.terms.get(&id).is_some_and(|t| t.gui_active)
            && let Some(publish) = desk.geometry(id).and_then(|g| g.publish())
        {
            let mut pieces = vec![publish];
            for &cover in &covers {
                pieces = pieces.into_iter().flat_map(|p| subtract(p, cover)).collect();
            }
            out.extend(pieces.into_iter().rev().map(|p| (id, p)));
        }
        if shadow.is_some() {
            covers.push(window_extent_rounded(
                win.rect,
                shadow,
                desk.style.theme.window_corner_radius,
            ));
        } else {
            let radius = desk.geometry(id).map_or(0, |g| g.outer_radius());
            covers.extend(rounded_cover_rects(win.rect, radius));
        }
    }
    out.reverse();
    out
}

const ARROW: [&str; CURSOR_H as usize] = [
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

/// The classic arrow in the theme's pointer roles, straight alpha.
pub fn pointer_image(theme: &Theme) -> Image {
    let pixels = ARROW
        .iter()
        .flat_map(|row| row.bytes())
        .map(|ch| match ch {
            b'1' => px(theme.rgba(ColorRole::PointerFill)),
            b'2' => px(theme.rgba(ColorRole::PointerOutline)),
            _ => Px::TRANSPARENT,
        })
        .collect();
    Image { width: CURSOR_W as u32, height: CURSOR_H as u32, pixels }
}

/// A `/dev/cursor` cursor as an image: `set` black, `clr` white, the rest clear.
pub fn cursor_image(cursor: &WinCursor) -> Image {
    let black = Px { r: 0, g: 0, b: 0, a: 255 };
    let white = Px { r: 255, g: 255, b: 255, a: 255 };
    let pixels = (0..16)
        .flat_map(|y| (0..16).map(move |x| (x, y)))
        .map(|(x, y)| match cursor.pixel(x, y) {
            Some(true) => black,
            Some(false) => white,
            None => Px::TRANSPARENT,
        })
        .collect();
    Image { width: 16, height: 16, pixels }
}

/// The cursor of the window under the pointer and where its image goes, if it set one.
pub fn window_cursor(desk: &WindowedDesktop, at: Point) -> Option<(Point, Image)> {
    let id = desk.wm.hit_test(at)?;
    let cursor = desk.terms.get(&id)?.cursor?;
    let origin = Point::new(at.x + cursor.offset.0, at.y + cursor.offset.1);
    Some((origin, cursor_image(&cursor)))
}

type Painter<'a> = Box<dyn FnMut(&mut Canvas<'_>) + 'a>;

fn style_color_px(color: StyleColor) -> Px {
    match color {
        StyleColor::Indexed(index) => {
            let p = guitools::vt::palette(index);
            Px { r: p.r, g: p.g, b: p.b, a: 255 }
        }
        StyleColor::Rgb(r, g, b) => Px::new(r, g, b),
    }
}

fn draw_italic_glyph(font: &mut ShellFont, cv: &mut Canvas<'_>, x: i32, y: i32, ch: char, fg: Px) {
    if fg.a == 0 {
        return;
    }
    let mask = font.mask(ch);
    let (w, h) = (mask.width as i32, mask.height as i32);
    for my in 0..h {
        let shift = ((h - 1 - my) / 4).max(0);
        for mx in 0..w {
            let c = mask.coverage[(my * w + mx) as usize];
            if c == 0 {
                continue;
            }
            let a = ((u32::from(fg.a) * u32::from(c) + 127) / 255) as u8;
            cv.put(x + mx + shift, y + my, Px { r: fg.r, g: fg.g, b: fg.b, a });
        }
    }
}

fn draw_text_styled(
    font: &mut ShellFont,
    cv: &mut Canvas<'_>,
    at: Point,
    text: &str,
    fg: Px,
    bold: bool,
    italic: bool,
) {
    if fg.a == 0 {
        return;
    }
    let width = font.metrics().width;
    let mut pen = at.x;
    for ch in text.chars() {
        if italic {
            draw_italic_glyph(font, cv, pen, at.y, ch, fg);
            if bold {
                draw_italic_glyph(font, cv, pen + 1, at.y, ch, fg);
            }
        } else {
            font.draw_glyph(cv, pen, at.y, ch, fg);
            if bold {
                font.draw_glyph(cv, pen + 1, at.y, ch, fg);
            }
        }
        pen = pen.saturating_add(width);
    }
}

fn row_style_runs(term: &TermWindow, row: &VisualRow) -> Vec<(usize, usize, TextStyle)> {
    let history_len = term.transcript.lines.len();
    let row_start = row.start;
    let row_end = row.start + row.text.len();
    let mut runs = Vec::new();
    if row.line < history_len {
        if let Some(styled) = term.transcript.styled_line(row.line) {
            for span in &styled.spans {
                let s = span.start.max(row_start);
                let e = span.end.min(row_end);
                if s < e {
                    runs.push((s - row_start, e - row_start, span.style));
                }
            }
        }
    } else {
        let partial = term.transcript.styled_partial();
        let partial_len = partial.text.len();
        for span in &partial.spans {
            let s = span.start.max(row_start);
            let e = span.end.min(row_end).min(partial_len);
            if s < e {
                runs.push((s - row_start, e - row_start, span.style));
            }
        }
        let tail = row_start.max(partial_len);
        if tail < row_end {
            runs.push((tail - row_start, row_end - row_start, TextStyle::default()));
        }
    }
    runs.sort_by_key(|run| run.0);
    let mut out = Vec::new();
    let mut cursor = 0usize;
    for (start, end, style) in runs {
        if start > cursor {
            out.push((cursor, start, TextStyle::default()));
        }
        if end > start {
            out.push((start, end, style));
        }
        cursor = cursor.max(end);
    }
    if cursor < row.text.len() {
        out.push((cursor, row.text.len(), TextStyle::default()));
    }
    out
}

/// Terminal background, scroll chrome, selection, text and caret as one body.
fn body_painter<'a>(
    style: &'a DesktopStyle,
    g: WindowGeometry,
    focused: bool,
    term: Option<&'a TermWindow>,
    font: &'a RefCell<ShellFont>,
    hole: Option<Rectangle>,
) -> Painter<'a> {
    let theme = &style.theme;
    Box::new(move |cv| {
        let bg = px(theme.window_background(focused));
        match hole {
            // A live GUI image fills the hole; paint only the rest of the body.
            Some(hole) => subtract(g.inner(), hole).into_iter().for_each(|r| cv.fill(r, bg)),
            None => cv.fill(g.inner(), bg),
        }
        let Some(term) = term.filter(|t| !t.gui_active) else { return };
        let sb = g.scroll();
        cv.fill_rounded(
            sb,
            theme.scrollbar_track_corner_radius as i32,
            px(theme.rgba(ColorRole::ScrollBg)),
        );
        if let Some(rule) = g.scroll_rule() {
            cv.fill(rule, px(theme.rgba(ColorRole::ScrollRule)));
        }
        let layout = ConsoleLayout::new(g.text(), style.cell);
        let text = term.wrapped(&layout);
        let back = layout.clamp_scroll(text.len(), term.scrollback);
        if let Some(thumb) = layout.thumb(sb, text.len(), back) {
            cv.fill_rounded(
                thumb,
                theme.scrollbar_thumb_corner_radius as i32,
                px(theme.rgba(ColorRole::ScrollThumb)),
            );
        }
        let selection = term.shell.selection(term).filter(|s| !s.is_empty());
        let base_fg = px(theme.rgba(ColorRole::WindowFg));
        let base_bg = px(theme.window_background(focused));
        let (sel_fg, sel_bg) = (
            px(theme.rgba(ColorRole::SelectionFg)),
            px(theme.rgba(ColorRole::SelectionBg)),
        );
        let history_len = term.transcript.lines.len();
        let mut font = font.borrow_mut();
        for (n, i) in layout.visible(text.len(), back).enumerate() {
            let row = &text.rows[i];
            let at = layout.row_origin(n);
            let selected = selection.and_then(|s| s.row_span(row));
            let plain = if row.line < history_len {
                term.transcript.styled_line(row.line).is_none_or(StyledRow::is_plain)
            } else {
                term.transcript.styled_partial().is_plain()
            };
            if selected.is_none() && plain {
                font.draw_text(cv, at.x, at.y, &row.text, base_fg);
                continue;
            }
            let underline_y = at.y + (layout.glyph_height - 2).max(0);
            for (start, end, style) in row_style_runs(term, row) {
                let mut cuts = vec![start, end];
                if let Some(sel) = &selected {
                    if sel.start > start && sel.start < end {
                        cuts.push(sel.start);
                    }
                    if sel.end > start && sel.end < end {
                        cuts.push(sel.end);
                    }
                }
                cuts.sort_unstable();
                cuts.dedup();
                for pair in cuts.windows(2) {
                    let (a, b) = (pair[0], pair[1]);
                    if a >= b {
                        continue;
                    }
                    let is_selected =
                        selected.as_ref().is_some_and(|sel| a >= sel.start && b <= sel.end);
                    let piece = &row.text[a..b];
                    let cells_before = row.text[..a].chars().count() as i32;
                    let x0 = at.x + cells_before * layout.cell_width;
                    let x1 = x0 + piece.chars().count() as i32 * layout.cell_width;
                    let (fg, bg) = if is_selected {
                        (sel_fg, sel_bg)
                    } else {
                        let fg = style.fg.map_or(base_fg, style_color_px);
                        let bg = style.bg.map_or(base_bg, style_color_px);
                        if style.reverse { (bg, fg) } else { (fg, bg) }
                    };
                    let fg = if style.dim && !is_selected { bg.lerp(fg, 0.5) } else { fg };
                    let paint_bg = is_selected || style.bg.is_some() || style.reverse;
                    if paint_bg {
                        cv.fill(
                            Rectangle::from_coords(x0, at.y, x1, at.y + layout.pitch),
                            bg,
                        );
                    }
                    draw_text_styled(
                        &mut font,
                        cv,
                        Point::new(x0, at.y),
                        piece,
                        fg,
                        style.bold,
                        style.italic,
                    );
                    if style.underline {
                        cv.fill(
                            Rectangle::from_coords(
                                x0,
                                underline_y,
                                x1,
                                underline_y.saturating_add(1),
                            ),
                            fg,
                        );
                    }
                }
            }
        }
        if focused
            && term.transcript.cursor_visible()
            && back == 0
            && let Some(caret) = layout.caret_rect(&text, back)
        {
            cv.fill(caret, px(theme.rgba(ColorRole::Cursor)));
        }
    })
}

fn menu_painter<'a>(theme: &'a Theme, menu: &'a ContextMenu) -> Painter<'a> {
    Box::new(move |cv| {
        let layout = menu.layout();
        let mr = layout.outer();
        let outer_radius = layout.outer_radius();
        let inner = mr.inset(MENU_BORDER);
        let inner_radius = (outer_radius - MENU_BORDER).max(0);
        cv.set_clip_shape(mr, outer_radius);
        cv.fill_rounded(mr, outer_radius, px(theme.rgba(ColorRole::MenuBorder)));
        cv.fill_rounded(inner, inner_radius, px(theme.rgba(ColorRole::MenuBg)));
        for (idx, item) in menu.items.iter().enumerate() {
            let ir = layout.item_rect(idx);
            let radius = layout.item_radius(idx);
            let hovered = menu.hovered == Some(idx);
            let face = if hovered {
                theme.rgba(ColorRole::MenuHover)
            } else {
                theme.rgba(ColorRole::MenuItemBg)
            };
            if theme.menu_item_bevel {
                cv.fill_beveled_rounded(
                    ir,
                    radius,
                    theme.menu_item_bevel_thickness as i32,
                    px(face),
                    px(bevel_highlight(face)),
                    px(bevel_shadow(face)),
                );
            } else if hovered || face != theme.rgba(ColorRole::MenuBg) {
                cv.fill_rounded(ir, radius, px(face));
            }
            let fg = if hovered {
                theme.rgba(ColorRole::MenuHoverText)
            } else {
                theme.rgba(ColorRole::MenuText)
            };
            let (at, max_chars) = layout.text(idx, SMALL_CHAR_W);
            let label: String = item.label.chars().take(max_chars).collect();
            cv.text(at.x, at.y, &label, 1, px(fg));
        }
    })
}

/// Identifies one fitted wallpaper raster.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WallKey {
    source: u64,
    width: u32,
    height: u32,
    fit: r9_desktop_config::Fit,
    fallback: Rgba,
}

/// The opaque backdrop from installed sources only: never reads or decodes, at most refits.
fn wallpaper_backdrop<'a, S: AssetSource>(
    cache: &WallpaperCache<S>,
    slot: &'a mut Option<(WallKey, Image)>,
    rescales: &mut u64,
    style: &DesktopStyle,
    w: u32,
    h: u32,
) -> Backdrop<'a> {
    let d = style.theme.rgba(ColorRole::Desktop);
    let fallback = Rgba::rgb(d.r, d.g, d.b);
    let Some(spec) = style.resolved.wallpaper.as_ref() else { return Backdrop::Solid(px(fallback)) };
    let Some((source, Some(image))) = cache.cached_source(&spec.path) else {
        return Backdrop::Solid(px(fallback));
    };
    let key = WallKey { source, width: w, height: h, fit: spec.fit.resolved(), fallback };
    if slot.as_ref().is_none_or(|(k, _)| *k != key) {
        *slot = Some((key, wallpaper::fitted(image, key.fit, fallback, w, h)));
        *rescales += 1;
    }
    match slot {
        Some((_, img)) => Backdrop::Raster(img),
        None => Backdrop::Solid(px(fallback)),
    }
}

/// Work counters for the performance gate; sample before and after a run of frames.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PerfCounters {
    pub frames: u64,
    pub wallpaper_decodes: u64,
    /// Fits done on the event loop (prepared fits are not counted).
    pub wallpaper_rescales: u64,
    pub shadow_builds: u64,
    pub scratch_allocs: u64,
    pub blends: u64,
    pub full_uploads: u64,
    pub partial_uploads: u64,
    pub upload_pixels: u64,
    pub gui_draws: u64,
    pub cursor_moves: u64,
    pub damage_polls: u64,
    pub v3d_frames: u64,
    pub v3d_software_frames: u64,
    pub v3d_temporary_software_frames: u64,
    pub v3d_persistent_software_frames: u64,
    pub v3d_unavailable_software_frames: u64,
    pub v3d_resets: u64,
    pub v3d_waits: u64,
    pub v3d_retries: u64,
    pub v3d_recoveries: u64,
    pub atlas_resets: u64,
    pub atlas_mono_resets: u64,
    pub atlas_poly_resets: u64,
    pub atlas_exhaustions: u64,
    pub atlas_evictions: u64,
    pub atlas_uploads: u64,
    pub atlas_bytes: u64,
    pub scene_rebuilds: u64,
    pub pointer_only_frames: u64,
    pub v3d_bo_allocs: u64,
    pub v3d_bo_frees: u64,
    pub v3d_first_frame: bool,
}

impl PerfCounters {
    /// Field-wise `self - earlier`.
    pub fn since(&self, earlier: &PerfCounters) -> PerfCounters {
        PerfCounters {
            frames: self.frames - earlier.frames,
            wallpaper_decodes: self.wallpaper_decodes - earlier.wallpaper_decodes,
            wallpaper_rescales: self.wallpaper_rescales - earlier.wallpaper_rescales,
            shadow_builds: self.shadow_builds - earlier.shadow_builds,
            scratch_allocs: self.scratch_allocs - earlier.scratch_allocs,
            blends: self.blends - earlier.blends,
            full_uploads: self.full_uploads - earlier.full_uploads,
            partial_uploads: self.partial_uploads - earlier.partial_uploads,
            upload_pixels: self.upload_pixels - earlier.upload_pixels,
            gui_draws: self.gui_draws - earlier.gui_draws,
            cursor_moves: self.cursor_moves - earlier.cursor_moves,
            damage_polls: self.damage_polls - earlier.damage_polls,
            v3d_frames: self.v3d_frames - earlier.v3d_frames,
            v3d_software_frames: self.v3d_software_frames - earlier.v3d_software_frames,
            v3d_temporary_software_frames: self.v3d_temporary_software_frames
                - earlier.v3d_temporary_software_frames,
            v3d_persistent_software_frames: self.v3d_persistent_software_frames
                - earlier.v3d_persistent_software_frames,
            v3d_unavailable_software_frames: self.v3d_unavailable_software_frames
                - earlier.v3d_unavailable_software_frames,
            v3d_resets: self.v3d_resets - earlier.v3d_resets,
            v3d_waits: self.v3d_waits - earlier.v3d_waits,
            v3d_retries: self.v3d_retries - earlier.v3d_retries,
            v3d_recoveries: self.v3d_recoveries - earlier.v3d_recoveries,
            atlas_resets: self.atlas_resets - earlier.atlas_resets,
            atlas_mono_resets: self.atlas_mono_resets - earlier.atlas_mono_resets,
            atlas_poly_resets: self.atlas_poly_resets - earlier.atlas_poly_resets,
            atlas_exhaustions: self.atlas_exhaustions - earlier.atlas_exhaustions,
            atlas_evictions: self.atlas_evictions - earlier.atlas_evictions,
            atlas_uploads: self.atlas_uploads - earlier.atlas_uploads,
            atlas_bytes: self.atlas_bytes - earlier.atlas_bytes,
            scene_rebuilds: self.scene_rebuilds - earlier.scene_rebuilds,
            pointer_only_frames: self.pointer_only_frames - earlier.pointer_only_frames,
            v3d_bo_allocs: self.v3d_bo_allocs - earlier.v3d_bo_allocs,
            v3d_bo_frees: self.v3d_bo_frees - earlier.v3d_bo_frees,
            v3d_first_frame: self.v3d_first_frame && !earlier.v3d_first_frame,
        }
    }
}

/// Software scene renderer: backdrop, windows, sweep and menu through one display list.
pub struct SceneRenderer<S = FsAssets> {
    pub compositor: Compositor,
    /// Decoded sources are installed from prepared configurations; rendering never reads.
    pub wallpaper: WallpaperCache<S>,
    font: RefCell<ShellFont>,
    wall: Option<(WallKey, Image)>,
    wall_rescales: u64,
    /// Bumped whenever the backdrop may change without a style change.
    backdrop_serial: u64,
    pointer: Image,
    pointer_roles: (Rgba, Rgba),
}

impl<S: AssetSource> SceneRenderer<S> {
    pub fn new(assets: S, font: ShellFont, theme: &Theme) -> Self {
        Self {
            compositor: Compositor::new(),
            wallpaper: WallpaperCache::new(assets),
            font: RefCell::new(font),
            wall: None,
            wall_rescales: 0,
            backdrop_serial: 0,
            pointer: pointer_image(theme),
            pointer_roles: (
                theme.rgba(ColorRole::PointerFill),
                theme.rgba(ColorRole::PointerOutline),
            ),
        }
    }

    pub fn set_font(&mut self, font: ShellFont) {
        self.font = RefCell::new(font);
    }

    pub(crate) fn font_mut(&self) -> std::cell::RefMut<'_, ShellFont> {
        self.font.borrow_mut()
    }

    /// Forget decoded assets (explicit reload); the prepared replacement is installed next.
    pub fn invalidate_assets(&mut self) {
        self.wallpaper.invalidate();
        self.wall = None;
        self.backdrop_serial += 1;
    }

    /// Adopt a wallpaper decoded and fitted off the event loop.
    pub fn install_wallpaper(&mut self, prepared: PreparedWallpaper) {
        let PreparedWallpaper { source, fitted } = prepared;
        let id = self.wallpaper.install(source);
        self.wall = id.zip(fitted).map(|(source, f)| {
            let key = WallKey { source, width: f.width, height: f.height, fit: f.fit, fallback: f.fallback };
            (key, f.image)
        });
        self.backdrop_serial += 1;
    }

    pub fn backdrop_serial(&self) -> u64 {
        self.backdrop_serial
    }

    /// Renderer-side counters; the presenter adds upload and frame counts.
    pub fn perf(&self) -> PerfCounters {
        let k = &self.compositor.counters;
        PerfCounters {
            wallpaper_decodes: self.wallpaper.stats().decodes,
            wallpaper_rescales: self.wall_rescales,
            shadow_builds: k.shadow_builds,
            scratch_allocs: k.scratch_allocs,
            blends: k.blends,
            ..PerfCounters::default()
        }
    }

    pub fn take_diagnostics(&mut self) -> Vec<String> {
        self.wallpaper.take_diagnostics()
    }

    /// The pointer image in the current theme's roles.
    pub fn pointer(&mut self, theme: &Theme) -> &Image {
        let roles = (
            theme.rgba(ColorRole::PointerFill),
            theme.rgba(ColorRole::PointerOutline),
        );
        if roles != self.pointer_roles {
            self.pointer = pointer_image(theme);
            self.pointer_roles = roles;
        }
        &self.pointer
    }

    /// Paint the whole scene except the pointer into a screen-sized `frame`.
    pub fn render(&mut self, frame: &mut Image, desk: &WindowedDesktop) -> FramePlan {
        let screen = desk.wm.screen();
        let (w, h) = (screen.dx().max(1) as u32, screen.dy().max(1) as u32);
        if frame.width != w || frame.height != h {
            *frame = Image::new(w, h);
        }
        let visible = desk.wm.visible_windows();
        let all = Rectangle::from_coords(0, 0, w as i32, h as i32);
        self.paint_range(frame, desk, all, Slice { windows: &visible, backdrop: true, overlays: true, holes: &[] });
        FramePlan { gui: gui_pieces(desk) }
    }

    /// Paint one Z-ordered slice of the scene into `frame`, clipped to `clip`.
    fn paint_range(&mut self, frame: &mut Image, desk: &WindowedDesktop, clip: Rectangle, slice: Slice<'_>) {
        let style = &desk.style;
        let theme = &style.theme;
        let (w, h) = (frame.width, frame.height);
        let Self { compositor, wallpaper, font, wall, wall_rescales, .. } = self;
        let mut bodies: Vec<(WinId, WindowGeometry, bool, Painter<'_>)> = slice
            .windows
            .iter()
            .filter_map(|&id| {
                let win = desk.wm.window(id)?;
                let g = desk.geometry(id)?;
                let hole = slice.holes.iter().find(|(h, _)| *h == id).map(|(_, r)| *r);
                Some((id, g, win.current, body_painter(style, g, win.current, desk.terms.get(&id), font, hole)))
            })
            .collect();
        if slice.backdrop {
            let backdrop = wallpaper_backdrop(wallpaper, wall, wall_rescales, style, w, h);
            compositor.paint_layer(frame, clip, Layer::Backdrop(backdrop));
        }
        for (id, g, focused, paint) in &mut bodies {
            if let Some(spec) = style.resolved.shadow.clone() {
                compositor.paint_layer(
                    frame,
                    clip,
                    Layer::Shadow {
                        window: g.outer(),
                        spec,
                        corner_radius: style.theme.window_corner_radius,
                    },
                );
            }
            compositor.paint_ornament_quads(frame, clip, desk.ornaments.quads_for_window(*id));
            let base = theme.border(*focused);
            let color = px(base);
            let bevel = style.theme.window_bevel.then(|| Bevel {
                highlight: px(bevel_highlight(base)),
                shadow: px(bevel_shadow(base)),
                thickness: 1,
            });
            compositor.paint_layer(
                frame,
                clip,
                Layer::Border {
                    outer: g.outer(),
                    inner: g.inner(),
                    color,
                    outer_radius: g.outer_radius(),
                    inner_radius: g.inner_radius(),
                    bevel,
                },
            );
            let body = BodyLayer {
                rect: g.inner(),
                opacity: style.opacity(*focused),
                corner_radius: g.inner_radius(),
                source: BodySource::Paint(paint.as_mut()),
            };
            compositor.paint_layer(frame, clip, Layer::Body(body));
        }
        if !slice.overlays {
            return;
        }
        if let Some(rect) = desk.sweep_frame() {
            compositor.paint_layer(
                frame,
                clip,
                Layer::Frame { rect, thickness: 2, color: px(theme.rgba(ColorRole::Sweep)) },
            );
        }
        if let Some(menu) = &desk.menu {
            let mr = menu.rect();
            if let Some(spec) = style.resolved.shadow.as_ref() {
                compositor.paint_layer(
                    frame,
                    clip,
                    Layer::Shadow {
                        window: mr,
                        spec: spec.clone(),
                        corner_radius: style.theme.menu_corner_radius,
                    },
                );
            }
            let mut paint = menu_painter(theme, menu);
            compositor.paint_layer(frame, clip, Layer::Overlay { rect: mr, paint: paint.as_mut() });
        }
    }
}

/// Consecutive windows (bottom first) plus what surrounds them in one paint pass.
#[derive(Clone, Copy)]
struct Slice<'a> {
    windows: &'a [WinId],
    backdrop: bool,
    /// Sweep and menu, which sit above every window.
    overlays: bool,
    /// Live GUI publications the body leaves unpainted.
    holes: &'a [(WinId, Rectangle)],
}

/// One presentation step, in the order a [`Surface`] receives it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SurfaceOp {
    /// Replace (or with `blend`, source-over) a retained-frame rect with software pixels.
    Upload { rect: Rectangle, blend: bool },
    /// Source-over a window's named GUI image at `opacity` percent.
    Gui { win: WinId, rect: Rectangle, opacity: u8 },
    /// Copy a retained-frame rect to the screen.
    Show(Rectangle),
    /// Draw the pointer on the screen only.
    Pointer(Point),
}

/// Where frames are assembled: a retained frame plus the visible screen.
pub trait Surface {
    /// The window's named GUI image exists and can be composited.
    fn has_gui(&self, win: WinId) -> bool;
    /// Scheduling hint for the next base upload: the regions that changed
    /// since the last frame. An empty slice means the base is unchanged.
    fn upload_hint(&mut self, _dirty: &[Rectangle]) {}
    fn upload(&mut self, src: &Image, rect: Rectangle, blend: bool) -> io::Result<()>;
    fn gui(&mut self, win: WinId, rect: Rectangle, opacity: u8) -> io::Result<()>;
    /// Draw a GUI image clipped to `shape` (a rounded inner window shape).
    fn gui_clipped(
        &mut self,
        win: WinId,
        rect: Rectangle,
        opacity: u8,
        shape: Rectangle,
        radius: i32,
    ) -> io::Result<()> {
        let _ = (shape, radius);
        self.gui(win, rect, opacity)
    }
    fn show(&mut self, rect: Rectangle) -> io::Result<()>;
    fn pointer(&mut self, at: Point, image: &Image) -> io::Result<()>;
    fn flush(&mut self) -> io::Result<()>;
}

fn bounds(img: &Image) -> Rectangle {
    Rectangle::from_coords(0, 0, img.width as i32, img.height as i32)
}

fn area(r: Rectangle) -> u64 {
    u64::from(r.dx().max(0) as u32) * u64::from(r.dy().max(0) as u32)
}

/// Software reference surface with in-memory GUI images; it logs every operation.
pub struct SoftSurface {
    pub screen: Image,
    pub retained: Image,
    gui: BTreeMap<WinId, (Rectangle, Image)>,
    pub log: Vec<SurfaceOp>,
}

impl SoftSurface {
    pub fn new(screen: Rectangle) -> Self {
        let (w, h) = screen_size(screen);
        Self { screen: Image::new(w, h), retained: Image::new(w, h), gui: BTreeMap::new(), log: Vec::new() }
    }

    /// Stand in for a client's published image covering `rect`.
    pub fn set_gui(&mut self, win: WinId, rect: Rectangle, image: Image) {
        self.gui.insert(win, (rect, image));
    }

    pub fn gui_image(&self, win: WinId) -> Option<&Image> {
        self.gui.get(&win).map(|(_, img)| img)
    }
}

fn over_rect(dst: &mut Image, rect: Rectangle, src: impl Fn(i32, i32) -> Option<Px>) {
    let Some(r) = rect.intersect(bounds(dst)) else { return };
    let w = dst.width as usize;
    for y in r.min.y..r.max.y {
        for x in r.min.x..r.max.x {
            if let Some(c) = src(x, y) {
                let p = &mut dst.pixels[y as usize * w + x as usize];
                *p = p.over(c);
            }
        }
    }
}

impl Surface for SoftSurface {
    fn has_gui(&self, win: WinId) -> bool {
        self.gui.contains_key(&win)
    }

    fn upload(&mut self, src: &Image, rect: Rectangle, blend: bool) -> io::Result<()> {
        self.log.push(SurfaceOp::Upload { rect, blend });
        let sw = src.width as usize;
        let pick = |x: i32, y: i32| src.pixels[y as usize * sw + x as usize];
        if blend {
            over_rect(&mut self.retained, rect.intersect(bounds(src)).unwrap_or(rect), |x, y| Some(pick(x, y)));
        } else if let Some(r) = rect.intersect(bounds(src)).and_then(|r| r.intersect(bounds(&self.retained))) {
            let w = self.retained.width as usize;
            for y in r.min.y..r.max.y {
                for x in r.min.x..r.max.x {
                    self.retained.pixels[y as usize * w + x as usize] = pick(x, y);
                }
            }
        }
        Ok(())
    }

    fn gui(&mut self, win: WinId, rect: Rectangle, opacity: u8) -> io::Result<()> {
        self.gui_clipped(win, rect, opacity, Rectangle::default(), 0)
    }

    fn gui_clipped(
        &mut self,
        win: WinId,
        rect: Rectangle,
        opacity: u8,
        shape: Rectangle,
        radius: i32,
    ) -> io::Result<()> {
        self.log.push(SurfaceOp::Gui { win, rect, opacity });
        let Some((at, img)) = self.gui.get(&win) else { return Ok(()) };
        let Some(r) = rect.intersect(*at) else { return Ok(()) };
        let iw = img.width as usize;
        over_rect(&mut self.retained, r, |x, y| {
            if radius > 0 && !crate::geometry::rounded_contains_pixel(shape, radius, x, y) {
                return None;
            }
            let (u, v) = ((x - at.min.x) as usize, (y - at.min.y) as usize);
            let mut c = *img.pixels.get(v * iw + u)?;
            c.a = scale_alpha(c.a, opacity);
            Some(c)
        });
        Ok(())
    }

    fn show(&mut self, rect: Rectangle) -> io::Result<()> {
        self.log.push(SurfaceOp::Show(rect));
        if let Some(r) = rect.intersect(bounds(&self.retained)) {
            let w = self.retained.width as usize;
            for y in r.min.y as usize..r.max.y as usize {
                let row = y * w + r.min.x as usize..y * w + r.max.x as usize;
                self.screen.pixels[row.clone()].copy_from_slice(&self.retained.pixels[row]);
            }
        }
        Ok(())
    }

    fn pointer(&mut self, at: Point, image: &Image) -> io::Result<()> {
        self.log.push(SurfaceOp::Pointer(at));
        let rect = Rectangle::from_coords(at.x, at.y, at.x + image.width as i32, at.y + image.height as i32);
        let iw = image.width as usize;
        over_rect(&mut self.screen, rect, |x, y| Some(image.pixels[(y - at.y) as usize * iw + (x - at.x) as usize]));
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// How named GUI images reach the screen.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GuiMode {
    /// B2: the kernel only mirrors client writes, so rio composites with opacity.
    Composite,
    /// Old kernels scan client images out themselves; rio draws them opaque.
    Legacy,
}

/// GUI damage-poll interval only: how often rio reads `/dev/draw/<cid>/damage`
/// while a GUI client is active. This is not a render timer or a vsync claim;
/// frame requests come from state changes and presentation timing is governed
/// by backend GPU fences, vblank flips and display-release fences.
pub const FRAME_MS: u64 = 16;

/// The `/dev/draw/<cid>/damage` stream, read at most once per GUI damage-poll
/// interval. Returned damage is a scheduling hint only.
pub struct DamagePoller {
    reader: DamageReader,
    next: u64,
    polls: u64,
}

pub enum Composite {
    Enabled(DamagePoller),
    Unsupported,
}

/// Opt into compositor-managed presentation; call after connecting and before any publish.
pub fn start_composite<T: DrawTransport + 'static>(display: &Display<T>) -> (Composite, Option<String>) {
    let why = match display.enable_composite() {
        Ok(CompositeSupport::Enabled(reader)) => {
            return (Composite::Enabled(DamagePoller { reader, next: 0, polls: 0 }), None);
        }
        Ok(CompositeSupport::Unsupported(why)) => why,
        Err(err) => err.to_string(),
    };
    let note = format!("rio: degraded GUI effects ({why}): named windows keep legacy presentation");
    (Composite::Unsupported, Some(note))
}

impl Composite {
    pub fn mode(&self) -> GuiMode {
        match self {
            Composite::Enabled(_) => GuiMode::Composite,
            Composite::Unsupported => GuiMode::Legacy,
        }
    }

    /// When the loop must wake for the next GUI damage poll; only while a GUI
    /// client exists. This poll cadence is not a render timer or vsync.
    pub fn deadline(&self, gui_active: bool) -> Option<u64> {
        match self {
            Composite::Enabled(p) if gui_active => Some(p.next),
            _ => None,
        }
    }

    /// Damage in screen coordinates, read at most once per [`FRAME_MS`] GUI
    /// damage-poll interval and only with GUI clients. The result only decides
    /// whether to request a frame; it never selects partial painting/scanout.
    pub fn poll(&mut self, now: u64, gui_active: bool) -> Vec<Rectangle> {
        let Composite::Enabled(p) = self else { return Vec::new() };
        if !gui_active || now < p.next {
            return Vec::new();
        }
        p.next = now.saturating_add(FRAME_MS);
        p.polls += 1;
        p.reader.poll().unwrap_or_default()
    }

    pub fn polls(&self) -> u64 {
        match self {
            Composite::Enabled(p) => p.polls,
            Composite::Unsupported => 0,
        }
    }
}

/// What a visible window looked like when last presented.
#[derive(Clone, Debug, PartialEq, Eq)]
struct WinSnap {
    id: WinId,
    rect: Rectangle,
    focused: bool,
    live_gui: bool,
    content: u64,
    selection: Option<crate::shell_edit::Selection>,
}

/// Everything that decides the pixels of a frame, except the pointer.
#[derive(Clone, Debug, PartialEq, Eq)]
struct SceneSnapshot {
    screen: Rectangle,
    style: DesktopStyle,
    backdrop: u64,
    windows: Vec<WinSnap>,
    menu: Option<ContextMenu>,
    sweep: Option<Rectangle>,
    ornament_revision: u64,
}

fn content_stamp(term: &TermWindow) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (
        term.transcript.pushed,
        term.transcript.revision(),
        term.transcript.partial(),
        term.editor.text(),
        term.editor.cursor(),
    )
        .hash(&mut h);
    (term.scrollback, term.gui_active, term.cons_raw).hash(&mut h);
    h.finish()
}

impl SceneSnapshot {
    fn of(desk: &WindowedDesktop, backdrop: u64, live: &dyn Fn(WinId) -> bool) -> Self {
        let focused = desk.wm.focused();
        let windows = desk
            .wm
            .visible_windows()
            .into_iter()
            .filter_map(|id| {
                let rect = desk.wm.window(id)?.rect;
                let term = desk.terms.get(&id);
                Some(WinSnap {
                    id,
                    rect,
                    focused: focused == Some(id),
                    live_gui: term.is_some_and(|t| t.gui_active) && live(id),
                    content: term.map_or(0, content_stamp),
                    selection: term.and_then(|t| t.shell.selection(t)),
                })
            })
            .collect();
        SceneSnapshot {
            screen: desk.wm.screen(),
            style: desk.style.clone(),
            backdrop,
            windows,
            menu: desk.menu.clone(),
            sweep: desk.sweep_frame(),
            ornament_revision: desk.ornaments.visual_revision(),
        }
    }

    /// Damage from `self` to `new`; `None` means everything.
    fn damage(&self, new: &SceneSnapshot) -> Option<Vec<Rectangle>> {
        if self.screen != new.screen
            || self.style != new.style
            || self.backdrop != new.backdrop
            || self.ornament_revision != new.ornament_revision
        {
            return None;
        }
        let shadow = new.style.resolved.shadow.as_ref();
        let win_radius = new.style.theme.window_corner_radius;
        let menu_radius = new.style.theme.menu_corner_radius;
        let ext = |r: Rectangle| window_extent_rounded(r, shadow, win_radius);
        let mut out = Vec::new();
        for o in &self.windows {
            match new.windows.iter().find(|n| n.id == o.id) {
                None => out.push(ext(o.rect)),
                Some(n) if (o.rect, o.focused, o.live_gui) != (n.rect, n.focused, n.live_gui) => {
                    out.extend(crate::effects::damage(new.screen, Some((o.rect, shadow)), Some((n.rect, shadow))));
                }
                Some(n) if (o.content, o.selection) != (n.content, n.selection) => out.push(n.rect),
                Some(_) => {}
            }
        }
        out.extend(new.windows.iter().filter(|n| !self.windows.iter().any(|o| o.id == n.id)).map(|n| ext(n.rect)));
        // A restack changes pixels only where the swapped pair overlaps.
        let order = |s: &SceneSnapshot, id: WinId| s.windows.iter().position(|w| w.id == id);
        for (i, a) in new.windows.iter().enumerate() {
            for b in &new.windows[i + 1..] {
                if let (Some(oa), Some(ob)) = (order(self, a.id), order(self, b.id))
                    && oa > ob
                    && let Some(r) = ext(a.rect).intersect(ext(b.rect))
                {
                    out.push(r);
                }
            }
        }
        if self.menu != new.menu {
            out.extend(
                self.menu
                    .iter()
                    .chain(&new.menu)
                    .map(|menu| window_extent_rounded(menu.rect(), shadow, menu_radius)),
            );
        }
        if self.sweep != new.sweep {
            out.extend(self.sweep.iter().chain(&new.sweep).copied());
        }
        Some(out)
    }
}

/// Clip to the screen, merge overlaps and cap the count by falling back to the union.
fn merge_damage(rects: Vec<Rectangle>, screen: Rectangle) -> Vec<Rectangle> {
    let mut out: Vec<Rectangle> = Vec::new();
    for r in rects.into_iter().filter_map(|r| r.intersect(screen)) {
        let mut r = r;
        while let Some(i) = out.iter().position(|o| o.intersect(r).is_some()) {
            r = r.union(out.swap_remove(i));
        }
        out.push(r);
    }
    if out.len() > 8 {
        let all = out.iter().copied().reduce(|a, b| a.union(b));
        out = all.into_iter().collect();
    }
    out
}

/// Layout geometry for one window in a CPU software frame.
#[allow(dead_code)]
struct SoftwareWindowLayout {
    id: WinId,
    outer: Rectangle,
    inner: Rectangle,
    inner_radius: i32,
    focused: bool,
    live_gui: bool,
    publish: Option<Rectangle>,
    opacity: u8,
}

/// One GUI publication hole in the complete software frame plan.
struct SoftwareGuiHole {
    id: WinId,
    /// Index in the window stack immediately after this window's layer.
    after: usize,
    publish: Rectangle,
    shape: Rectangle,
    radius: i32,
    opacity: u8,
}

/// Layout phase output for [`FullScenePresenter`]: complete screen/window
/// geometry, stacking, GUI publication holes, cursor placement, and hitboxes.
/// Scheduling snapshot/damage decisions happen before a frame is admitted; an
/// idle desktop produces no layout, plan, phase, or surface operation.
#[allow(dead_code)]
struct SoftwareLayout {
    screen: Rectangle,
    snapshot: SceneSnapshot,
    scene_due: bool,
    /// Regions of the base that changed since the last frame (scheduling hint).
    dirty: Vec<Rectangle>,
    windows: Vec<SoftwareWindowLayout>,
    window_ids: Vec<WinId>,
    holes: Vec<SoftwareGuiHole>,
    menu: Option<Rectangle>,
    sweep: Option<Rectangle>,
    pointer_origin: Point,
    pointer: Image,
    hitboxes: Vec<LayoutHitbox>,
}

/// One paint step in the complete software frame plan, in Z order.
enum SoftwareFrameStep {
    Gui { win: WinId, rect: Rectangle, opacity: u8, shape: Rectangle, radius: i32 },
    Overlay(usize),
}

/// Prepaint phase output: complete reconstructed base/overlay images, ordered
/// GUI/overlay presentation steps, resolved hitboxes, and pointer placement.
#[allow(dead_code)]
struct SoftwareFramePlan {
    screen: Rectangle,
    scene_due: bool,
    dirty: Vec<Rectangle>,
    hitboxes: Vec<Hitbox>,
    steps: Vec<SoftwareFrameStep>,
    overlays: Vec<Image>,
    pointer_origin: Point,
    pointer: Image,
}

/// Production full-scene presenter.
///
/// Snapshot changes and explicit invalidations only decide whether a frame is
/// due. Every scheduled frame runs the explicit Layout -> Prepaint -> Paint
/// phases: Layout computes complete geometry/stacking/clips/hitboxes; Prepaint
/// reconstructs the complete base and overlay images plus ordered GUI/pointer
/// plan; Paint emits one full-screen base upload, the complete GUI publish
/// draws and overlay blends, one full-screen show/flip, the pointer, and the
/// flush. Idle frames run no phases and emit no surface operations.
pub struct FullScenePresenter {
    mode: GuiMode,
    base: Image,
    layer: Image,
    /// Scheduling hints only; never used to clip painting or uploads.
    damage: Vec<Rectangle>,
    full: bool,
    snapshot: Option<SceneSnapshot>,
    /// Where the pointer was drawn, and what.
    cursor: Option<(Point, Image)>,
    counters: PerfCounters,
    phases: PhaseGate,
}

impl FullScenePresenter {
    pub fn new(mode: GuiMode) -> Self {
        Self {
            mode,
            base: Image::new(1, 1),
            layer: Image::new(1, 1),
            damage: Vec::new(),
            full: true,
            snapshot: None,
            cursor: None,
            counters: PerfCounters::default(),
            phases: PhaseGate::new(),
        }
    }

    pub fn mode(&self) -> GuiMode {
        self.mode
    }

    /// Schedule a frame next time; the rect is a scheduling hint, never a paint clip.
    pub fn invalidate(&mut self, rect: Rectangle) {
        self.damage.push(rect);
    }

    /// Force a complete repaint next frame (resize, fallback or scene change).
    pub fn invalidate_all(&mut self) {
        self.full = true;
    }

    /// Renderer and presenter counters together.
    pub fn perf<S: AssetSource>(&self, renderer: &SceneRenderer<S>) -> PerfCounters {
        let c = &self.counters;
        PerfCounters {
            frames: c.frames,
            full_uploads: c.full_uploads,
            partial_uploads: c.partial_uploads,
            upload_pixels: c.upload_pixels,
            gui_draws: c.gui_draws,
            cursor_moves: c.cursor_moves,
            ..renderer.perf()
        }
    }

    /// Bring the screen up to date with `desk` and the pointer at `at`.
    pub fn present<S: AssetSource>(
        &mut self,
        surface: &mut dyn Surface,
        renderer: &mut SceneRenderer<S>,
        desk: &WindowedDesktop,
        at: Point,
    ) -> io::Result<()> {
        let t0 = Instant::now();
        let Some(layout) = self.layout(surface, renderer, desk, at) else { return Ok(()) };
        let t1 = Instant::now();
        let ticket = self.phases.begin();
        self.phases.layout(ticket).expect("layout phase follows scheduling");
        let plan = self.prepaint(renderer, desk, &layout);
        let t2 = Instant::now();
        self.phases.prepaint(ticket).expect("prepaint follows layout");
        self.phases.paint(ticket).expect("paint follows prepaint");
        let result = self.paint(surface, layout, plan);
        let t3 = Instant::now();
        let total = t3.duration_since(t0).as_millis();
        if total > 50 {
            eprintln!(
                "rio: frame phases layout={}ms prepaint={}ms paint={}ms total={}ms",
                t1.duration_since(t0).as_millis(),
                t2.duration_since(t1).as_millis(),
                t3.duration_since(t2).as_millis(),
                total
            );
        }
        result
    }

    /// `/dev/screen`: the composed frame (rio's scene, without the pointer) as an
    /// uncompressed image(6) file in `x8r8g8b8`, Harvey's `Qscreen` layout.
    pub fn screen_image(&self) -> Vec<u8> {
        screen_image_bytes(&self.base)
    }

    /// Layout phase: decide whether a frame is due (scheduling snapshot/damage)
    /// and, for a scheduled frame, build complete geometry/stacking/clips,
    /// GUI publication holes, cursor placement, and interactive hitboxes.
    fn layout<S: AssetSource>(
        &mut self,
        surface: &dyn Surface,
        renderer: &mut SceneRenderer<S>,
        desk: &WindowedDesktop,
        at: Point,
    ) -> Option<SoftwareLayout> {
        let screen = desk.wm.screen();
        let (w, h) = screen_size(screen);
        if self.base.width != w || self.base.height != h {
            self.base = Image::new(w, h);
            self.layer = Image::filled(w, h, Px::TRANSPARENT);
            self.full = true;
        }
        let snap = SceneSnapshot::of(desk, renderer.backdrop_serial(), &|id| surface.has_gui(id));
        let full_frame = self.full;
        let changed = match &self.snapshot {
            Some(old) if !full_frame => old.damage(&snap),
            _ => None,
        };
        let explicit_rects = core::mem::take(&mut self.damage);
        let explicit = !explicit_rects.is_empty();
        let scene_due =
            full_frame || explicit || changed.as_ref().is_none_or(|rects| !rects.is_empty());
        self.full = false;
        let mut dirty: Vec<Rectangle> = Vec::new();
        if scene_due {
            if full_frame {
                dirty.push(screen);
            } else {
                if explicit {
                    dirty.extend(explicit_rects);
                }
                if let Some(rects) = changed {
                    dirty.extend(rects);
                }
                if dirty.is_empty() {
                    dirty.push(screen);
                }
            }
        }
        let dirty: Vec<Rectangle> =
            dirty.into_iter().filter_map(|r| r.intersect(screen)).filter(|r| !r.is_empty()).collect();
        let (origin, pointer) = match window_cursor(desk, at) {
            Some(found) => found,
            None => (at, renderer.pointer(&desk.style.theme).clone()),
        };
        let moved = self
            .cursor
            .as_ref()
            .is_none_or(|(old, image)| *old != origin || image.pixels != pointer.pixels);
        if !scene_due && !moved {
            self.snapshot = Some(snap);
            return None;
        }
        let windows: Vec<SoftwareWindowLayout> = snap
            .windows
            .iter()
            .filter_map(|w| {
                let geom = desk.geometry(w.id)?;
                let opacity = match self.mode {
                    GuiMode::Composite => desk.style.opacity(w.focused),
                    GuiMode::Legacy => 100,
                };
                Some(SoftwareWindowLayout {
                    id: w.id,
                    outer: geom.outer(),
                    inner: geom.inner(),
                    inner_radius: geom.inner_radius(),
                    focused: w.focused,
                    live_gui: w.live_gui,
                    publish: geom.publish(),
                    opacity,
                })
            })
            .collect();
        let window_ids: Vec<WinId> = windows.iter().map(|w| w.id).collect();
        let cut = |id: WinId| {
            window_ids.iter().position(|&w| w == id).map_or(window_ids.len(), |i| i + 1)
        };
        let holes: Vec<SoftwareGuiHole> = windows
            .iter()
            .filter(|w| w.live_gui)
            .filter_map(|w| {
                let publish = w.publish?;
                Some(SoftwareGuiHole {
                    id: w.id,
                    after: cut(w.id),
                    publish,
                    shape: w.inner,
                    radius: w.inner_radius,
                    opacity: w.opacity,
                })
            })
            .collect();
        let menu = snap.menu.as_ref().map(ContextMenu::rect);
        let sweep = snap.sweep;
        let mut hitboxes: Vec<LayoutHitbox> = windows
            .iter()
            .map(|w| LayoutHitbox::new(w.id, w.outer).with_clip(screen))
            .collect();
        if let Some(menu) = menu {
            hitboxes.push(LayoutHitbox::new(MENU_HITBOX_ID, menu).with_clip(screen));
        }
        if let Some(sweep) = sweep {
            hitboxes.push(LayoutHitbox::new(SWEEP_HITBOX_ID, sweep).with_clip(screen));
        }
        Some(SoftwareLayout {
            screen,
            snapshot: snap,
            scene_due,
            dirty,
            windows,
            window_ids,
            holes,
            menu,
            sweep,
            pointer_origin: origin,
            pointer,
            hitboxes,
        })
    }

    /// Prepaint phase: reconstruct the complete base/overlay images, ordered
    /// GUI/overlay presentation steps, resolved hitboxes, pointer, and clips.
    fn prepaint<S: AssetSource>(
        &mut self,
        renderer: &mut SceneRenderer<S>,
        desk: &WindowedDesktop,
        layout: &SoftwareLayout,
    ) -> SoftwareFramePlan {
        let screen = layout.screen;
        let ids = &layout.window_ids;
        let hole_pairs: Vec<(WinId, Rectangle)> =
            layout.holes.iter().map(|hole| (hole.id, hole.publish)).collect();
        let first = layout.holes.first().map_or(ids.len(), |hole| hole.after);
        let slice = Slice {
            windows: &ids[..first],
            backdrop: true,
            overlays: layout.holes.is_empty(),
            holes: &hole_pairs,
        };
        renderer.paint_range(&mut self.base, desk, screen, slice);
        let mut steps = Vec::new();
        let mut overlays = Vec::new();
        for (k, hole) in layout.holes.iter().enumerate() {
            if hole.opacity > 0 {
                steps.push(SoftwareFrameStep::Gui {
                    win: hole.id,
                    rect: hole.publish,
                    opacity: hole.opacity,
                    shape: hole.shape,
                    radius: hole.radius,
                });
            }
            let end = layout.holes.get(k + 1).map_or(ids.len(), |next| next.after);
            let slice = Slice {
                windows: &ids[hole.after..end],
                backdrop: false,
                overlays: k + 1 == layout.holes.len(),
                holes: &hole_pairs,
            };
            if slice.windows.is_empty() && !slice.overlays {
                continue;
            }
            clear_rect(&mut self.layer, screen);
            renderer.paint_range(&mut self.layer, desk, screen, slice);
            if self.layer.pixels.iter().any(|pixel| pixel.a != 0) {
                let index = overlays.len();
                overlays.push(self.layer.clone());
                steps.push(SoftwareFrameStep::Overlay(index));
            }
        }
        let hitboxes = resolve_hitboxes(&layout.hitboxes, screen, 0);
        SoftwareFramePlan {
            screen,
            scene_due: layout.scene_due,
            dirty: layout.dirty.clone(),
            hitboxes,
            steps,
            overlays,
            pointer_origin: layout.pointer_origin,
            pointer: layout.pointer.clone(),
        }
    }

    /// Paint phase: execute the complete frame plan with one full-screen base
    /// upload, complete GUI publish draws, complete overlay blends, one
    /// full-screen show/flip, the pointer, and the flush.
    fn paint(
        &mut self,
        surface: &mut dyn Surface,
        layout: SoftwareLayout,
        plan: SoftwareFramePlan,
    ) -> io::Result<()> {
        let screen = plan.screen;
        if plan.scene_due {
            self.counters.frames += 1;
        } else {
            self.counters.cursor_moves += 1;
        }
        self.counters.full_uploads += 1;
        self.counters.upload_pixels += area(screen);
        let p0 = Instant::now();
        surface.upload_hint(&plan.dirty);
        surface.upload(&self.base, screen, false)?;
        for step in &plan.steps {
            match step {
                SoftwareFrameStep::Gui { win, rect, opacity, shape, radius } => {
                    self.counters.gui_draws += 1;
                    surface.gui_clipped(*win, *rect, *opacity, *shape, *radius)?;
                }
                SoftwareFrameStep::Overlay(index) => {
                    self.counters.full_uploads += 1;
                    self.counters.upload_pixels += area(screen);
                    surface.upload(&plan.overlays[*index], screen, true)?;
                }
            }
        }
        let p1 = Instant::now();
        surface.show(screen)?;
        let p2 = Instant::now();
        surface.pointer(plan.pointer_origin, &plan.pointer)?;
        let p3 = Instant::now();
        self.cursor = Some((plan.pointer_origin, plan.pointer));
        self.snapshot = Some(layout.snapshot);
        let result = surface.flush();
        let p4 = Instant::now();
        let total = p4.duration_since(p0).as_millis();
        if total > 50 {
            eprintln!(
                "rio: paint phases upload={}ms show={}ms pointer={}ms flush={}ms total={}ms",
                p1.duration_since(p0).as_millis(),
                p2.duration_since(p1).as_millis(),
                p3.duration_since(p2).as_millis(),
                p4.duration_since(p3).as_millis(),
                total
            );
        }
        result
    }

    /// Observable phase counters for tests and diagnostics.
    pub fn phase_counts(&self) -> PhaseCounts {
        self.phases.counts()
    }

    /// Bounded observed phase sequence log.
    pub fn phase_log(&self) -> &[PhaseEntry] {
        self.phases.log()
    }

    /// Layout output fields used by phase tests.
    #[cfg(test)]
    fn layout_summary(&self, layout: &SoftwareLayout) -> (Rectangle, usize, usize, usize, Option<Rectangle>, Option<Rectangle>) {
        (
            layout.screen,
            layout.windows.len(),
            layout.holes.len(),
            layout.hitboxes.len(),
            layout.menu,
            layout.sweep,
        )
    }
}

impl PhaseReport for FullScenePresenter {
    fn phase_counts(&self) -> PhaseCounts {
        self.phases.counts()
    }

    fn phase_log(&self) -> Vec<PhaseEntry> {
        self.phases.log().to_vec()
    }
}

/// Legacy damage-driven reference presenter; not used by production.
///
/// Kept only as explicitly labeled reference code for comparison tests: it
/// paints software slices and named GUI images in Z order onto a retained
/// frame, shows each damaged rect and then draws the pointer. It is not part
/// of the production Layout -> Prepaint -> Paint gate; production uses
/// [`FullScenePresenter`].
pub struct LegacyPresenter {
    mode: GuiMode,
    base: Image,
    layer: Image,
    damage: Vec<Rectangle>,
    full: bool,
    snapshot: Option<SceneSnapshot>,
    /// Where the pointer was drawn, and what.
    cursor: Option<(Point, Image)>,
    counters: PerfCounters,
}

impl LegacyPresenter {
    pub fn new(mode: GuiMode) -> Self {
        Self {
            mode,
            base: Image::new(1, 1),
            layer: Image::new(1, 1),
            damage: Vec::new(),
            full: true,
            snapshot: None,
            cursor: None,
            counters: PerfCounters::default(),
        }
    }

    pub fn mode(&self) -> GuiMode {
        self.mode
    }

    /// Repaint `rect` next frame (B2 damage or any change the scene snapshot cannot see).
    pub fn invalidate(&mut self, rect: Rectangle) {
        self.damage.push(rect);
    }

    pub fn invalidate_all(&mut self) {
        self.full = true;
    }

    /// Renderer and presenter counters together.
    pub fn perf<S: AssetSource>(&self, renderer: &SceneRenderer<S>) -> PerfCounters {
        let c = &self.counters;
        PerfCounters {
            frames: c.frames,
            full_uploads: c.full_uploads,
            partial_uploads: c.partial_uploads,
            upload_pixels: c.upload_pixels,
            gui_draws: c.gui_draws,
            cursor_moves: c.cursor_moves,
            ..renderer.perf()
        }
    }

    /// Bring the screen up to date with `desk` and the pointer at `at`.
    pub fn present<S: AssetSource>(
        &mut self,
        surface: &mut dyn Surface,
        renderer: &mut SceneRenderer<S>,
        desk: &WindowedDesktop,
        at: Point,
    ) -> io::Result<()> {
        let screen = desk.wm.screen();
        let snap = SceneSnapshot::of(desk, renderer.backdrop_serial(), &|id| surface.has_gui(id));
        let (w, h) = screen_size(screen);
        if self.base.width != w || self.base.height != h {
            self.base = Image::new(w, h);
            self.layer = Image::filled(w, h, Px::TRANSPARENT);
            self.full = true;
        }
        let changed = match &self.snapshot {
            Some(old) if !self.full => old.damage(&snap),
            _ => None,
        };
        let rects = match changed {
            Some(mut found) => {
                found.append(&mut self.damage);
                merge_damage(found, screen)
            }
            None => vec![screen],
        };
        self.damage.clear();
        self.full = false;
        let (origin, pointer) = match window_cursor(desk, at) {
            Some(found) => found,
            None => (at, renderer.pointer(&desk.style.theme).clone()),
        };
        let moved = self
            .cursor
            .as_ref()
            .is_none_or(|(old, image)| *old != origin || image.pixels != pointer.pixels);
        if rects.is_empty() && !moved {
            self.snapshot = Some(snap);
            return Ok(());
        }
        if !rects.is_empty() {
            self.counters.frames += 1;
        }
        for &r in &rects {
            self.paint(surface, renderer, desk, &snap, r)?;
            surface.show(r)?;
        }
        if moved {
            if let Some((old, image)) = &self.cursor {
                let old = cursor_rect(*old, image, screen);
                if !old.is_empty() && !rects.iter().any(|r| r.intersect(old) == Some(old)) {
                    surface.show(old)?;
                }
            }
            if rects.is_empty() {
                self.counters.cursor_moves += 1;
            }
        }
        surface.pointer(origin, &pointer)?;
        self.cursor = Some((origin, pointer));
        self.snapshot = Some(snap);
        surface.flush()
    }

    /// `/dev/screen`: the composed frame (rio's scene, without the pointer) as an
    /// uncompressed image(6) file in `x8r8g8b8`, Harvey's `Qscreen` layout.
    pub fn screen_image(&self) -> Vec<u8> {
        screen_image_bytes(&self.base)
    }

    fn upload(&mut self, surface: &mut dyn Surface, which: bool, rect: Rectangle, blend: bool) -> io::Result<()> {
        let full = rect == bounds(&self.base);
        if full {
            self.counters.full_uploads += 1;
        } else {
            self.counters.partial_uploads += 1;
        }
        self.counters.upload_pixels += area(rect);
        surface.upload(if which { &self.layer } else { &self.base }, rect, blend)
    }

    /// Render `r`: the slice below the first live GUI window, then each GUI image
    /// followed by the transparent slice up to the next one, overlays on top.
    fn paint<S: AssetSource>(
        &mut self,
        surface: &mut dyn Surface,
        renderer: &mut SceneRenderer<S>,
        desk: &WindowedDesktop,
        snap: &SceneSnapshot,
        r: Rectangle,
    ) -> io::Result<()> {
        let ids: Vec<WinId> = snap.windows.iter().map(|w| w.id).collect();
        let holes: Vec<(WinId, Rectangle)> = snap
            .windows
            .iter()
            .filter(|w| w.live_gui)
            .filter_map(|w| Some((w.id, desk.geometry(w.id)?.publish()?)))
            .collect();
        let cut = |id: WinId| ids.iter().position(|&w| w == id).map_or(ids.len(), |i| i + 1);
        let first = holes.first().map_or(ids.len(), |&(id, _)| cut(id));
        let slice = Slice { windows: &ids[..first], backdrop: true, overlays: holes.is_empty(), holes: &holes };
        renderer.paint_range(&mut self.base, desk, r, slice);
        self.upload(surface, false, r, false)?;
        for (k, &(id, publish)) in holes.iter().enumerate() {
            let focused = snap.windows.iter().any(|w| w.id == id && w.focused);
            let opacity = match self.mode {
                GuiMode::Composite => desk.style.opacity(focused),
                GuiMode::Legacy => 100,
            };
            if let Some(g) = publish.intersect(r).filter(|_| opacity > 0) {
                self.counters.gui_draws += 1;
                let (shape, radius) = desk
                    .geometry(id)
                    .map_or((g, 0), |geom| (geom.inner(), geom.inner_radius()));
                surface.gui_clipped(id, g, opacity, shape, radius)?;
            }
            let end = holes.get(k + 1).map_or(ids.len(), |&(next, _)| cut(next));
            let slice =
                Slice { windows: &ids[cut(id)..end], backdrop: false, overlays: k + 1 == holes.len(), holes: &holes };
            clear_rect(&mut self.layer, r);
            renderer.paint_range(&mut self.layer, desk, r, slice);
            if let Some(used) = opaque_bounds(&self.layer, r) {
                self.upload(surface, true, used, true)?;
            }
        }
        Ok(())
    }
}

fn screen_image_bytes(base: &Image) -> Vec<u8> {
    let (w, h) = (base.width, base.height);
    let mut out = format!("{:>11} {:>11} {:>11} {:>11} {:>11} ", "x8r8g8b8", 0, 0, w, h).into_bytes();
    out.reserve(base.pixels.len() * 4);
    for p in &base.pixels {
        out.extend_from_slice(&[p.b, p.g, p.r, 0xff]);
    }
    out
}

fn clear_rect(img: &mut Image, r: Rectangle) {
    let Some(r) = r.intersect(bounds(img)) else { return };
    let w = img.width as usize;
    for y in r.min.y as usize..r.max.y as usize {
        img.pixels[y * w + r.min.x as usize..y * w + r.max.x as usize].fill(Px::TRANSPARENT);
    }
}

/// The bounding box of non-transparent pixels of `img` within `r`.
fn opaque_bounds(img: &Image, r: Rectangle) -> Option<Rectangle> {
    let r = r.intersect(bounds(img))?;
    let w = img.width as usize;
    let mut found: Option<Rectangle> = None;
    for y in r.min.y..r.max.y {
        let row = &img.pixels[y as usize * w + r.min.x as usize..y as usize * w + r.max.x as usize];
        let (Some(a), Some(b)) = (row.iter().position(|p| p.a != 0), row.iter().rposition(|p| p.a != 0)) else {
            continue;
        };
        let line = Rectangle::from_coords(r.min.x + a as i32, y, r.min.x + b as i32 + 1, y + 1);
        found = Some(found.map_or(line, |f| f.union(line)));
    }
    found
}

/// What one batch of pointer input did to the desktop.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Feedback {
    pub actions: Vec<DesktopAction>,
    pub dirty: bool,
    /// A screen resize record; the caller reattaches the display.
    pub resized: Option<Rectangle>,
    /// Modifier-triggered bindings exist but the source has no modifiers (once).
    pub modifier_warning: bool,
}

/// Physical samples → [`PointerMapper`] → logical samples → [`WindowedDesktop`].
pub struct PointerInput {
    mapper: PointerMapper,
}

impl PointerInput {
    pub fn new(spec: &r9_desktop_config::InputSpec) -> Self {
        Self { mapper: PointerMapper::new(spec) }
    }

    /// Rebuild the mapper for a new input spec, keeping the once-per-process warning state.
    pub fn rebuild(&mut self, spec: &r9_desktop_config::InputSpec) {
        self.mapper = self.mapper.rebuild(spec);
    }

    pub fn next_deadline(&self) -> Option<u64> {
        self.mapper.next_deadline()
    }

    pub fn is_neutral(&self) -> bool {
        self.mapper.is_neutral()
    }

    /// Feed one source sample stamped with its monotonic arrival time `now` (ms).
    pub fn feed(&mut self, desk: &mut WindowedDesktop, sample: &PointerSample, now: u64) -> Feedback {
        let mut fb = Feedback::default();
        let ev = sample.event;
        if ev.resized {
            self.cancel_into(desk, CancelReason::Reset, ev.msec, &mut fb);
            fb.resized = Some(Rectangle::from_coords(0, 0, ev.xy.x.max(1), ev.xy.y.max(1)));
            return fb;
        }
        if let Some(cause) = sample.reset {
            let reason = match cause {
                ResetCause::Device => CancelReason::Reset,
                ResetCause::SequenceGap => CancelReason::SequenceGap,
                ResetCause::SourceLost => CancelReason::Disconnect,
            };
            self.cancel_into(desk, reason, ev.msec, &mut fb);
            return fb;
        }
        let out = self.mapper.feed(PhysicalSample {
            x: ev.xy.x,
            y: ev.xy.y,
            buttons: ev.buttons.max(0) as u32,
            modifiers: sample.modifiers.map(Modifiers),
            at: now,
        });
        self.deliver(desk, out, ev.msec, &mut fb);
        fb.modifier_warning = self.mapper.take_modifier_warning();
        fb
    }

    /// Commit a pending chord whose deadline passed, even with no new input.
    pub fn tick(&mut self, desk: &mut WindowedDesktop, now: u64) -> Feedback {
        let mut fb = Feedback::default();
        let out = self.mapper.tick(now);
        self.deliver(desk, out, desk.mouse.msec, &mut fb);
        fb
    }

    pub fn cancel(&mut self, desk: &mut WindowedDesktop, reason: CancelReason) -> Feedback {
        let mut fb = Feedback::default();
        self.cancel_into(desk, reason, desk.mouse.msec, &mut fb);
        fb
    }

    fn cancel_into(&mut self, desk: &mut WindowedDesktop, reason: CancelReason, msec: u32, fb: &mut Feedback) {
        desk.recapture_lost_sink();
        let out = self.mapper.cancel(reason);
        self.deliver(desk, out, msec, fb);
        desk.cancel_pointer();
        fb.dirty = true;
    }

    fn deliver(&mut self, desk: &mut WindowedDesktop, samples: Vec<LogicalSample>, msec: u32, fb: &mut Feedback) {
        for s in samples {
            let (actions, dirty) = desk.handle_logical(&s, msec);
            fb.actions.extend(actions);
            fb.dirty |= dirty;
        }
        if desk.take_capture_lost() {
            self.cancel_into(desk, CancelReason::CaptureDestroyed, msec, fb);
        }
    }
}

/// Swap in an activated configuration; returns diagnostics to log once.
pub fn apply_activation<S: AssetSource>(
    desk: &mut WindowedDesktop,
    renderer: &mut SceneRenderer<S>,
    input: &mut PointerInput,
    prepared: PreparedStyle,
    retry_assets: bool,
) -> Vec<String> {
    let now = desk.last_ornament_now;
    apply_activation_at(desk, renderer, input, prepared, retry_assets, now)
}

/// Swap in an activated configuration at `now`; returns diagnostics to log once.
pub fn apply_activation_at<S: AssetSource>(
    desk: &mut WindowedDesktop,
    renderer: &mut SceneRenderer<S>,
    input: &mut PointerInput,
    prepared: PreparedStyle,
    retry_assets: bool,
    now: u64,
) -> Vec<String> {
    if retry_assets {
        renderer.invalidate_assets();
    }
    if let Some(wallpaper) = prepared.wallpaper {
        renderer.install_wallpaper(wallpaper);
    }
    let diagnostics = prepared.diagnostic.iter().map(|d| format!("rio: {d}")).collect();
    input.rebuild(&prepared.style.resolved.input);
    renderer.set_font(prepared.font);
    desk.set_style_at(prepared.style, now);
    diagnostics
}

/// Harvey wind.c's `w->notefd`: the window shell's `<proc>/<pid>/notepg`, opened
/// when the shell starts so the note group stays reachable after the shell exits.
/// A kernel without notepg leaves it unopened and hangup does nothing.
pub struct NoteGroup(Option<File>);

impl NoteGroup {
    pub fn open(proc_root: &std::path::Path, pid: u32) -> Self {
        let path = proc_root.join(pid.to_string()).join("notepg");
        Self(OpenOptions::new().write(true).open(path).ok())
    }

    /// Post `hangup` to the group once, as wind.c's `Deleted` arm does.
    pub fn hangup(&mut self) {
        if let Some(mut fd) = self.0.take() {
            let _ = Write::write_all(&mut fd, b"hangup");
        }
    }
}

struct LiveWindow {
    stdin: Option<ChildStdin>,
    pid: u32,
    notepg: NoteGroup,
    exited: Arc<AtomicBool>,
    output: OutputPipe,
    shared: Arc<WinDevShared>,
    draw_img: Option<r9_draw::Image>,
    published_rect: Rectangle,
    /// The [`text_stamp`] `/dev/text` was last filled at.
    text_stamp: u64,
}

/// What `/dev/text` changes with: the lines ever pushed, the prompt, the input.
fn text_stamp(term: &TermWindow) -> u64 {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let mut h = DefaultHasher::new();
    (term.transcript.pushed, term.transcript.revision(), term.transcript.partial(), term.editor.text())
        .hash(&mut h);
    h.finish()
}

fn apply_shell_env(cmd: &mut Command, true_color: bool) {
    if true_color {
        cmd.env("TERM", "r9-rio");
        cmd.env("COLORTERM", "truecolor");
    }
}

impl LiveWindow {
    /// Harvey's `wclosewin`: the window is deleted for clients that outlive it and
    /// rio's descriptors for it close now; `kill` also ends a shell still running.
    fn teardown(mut self, display: &Display<FsDrawTransport>, devs: &WinDevRegistry, kill: bool) {
        self.notepg.hangup();
        devs.delete(self.shared.win_id());
        self.stdin = None;
        self.output.hangup();
        if let Some(img) = self.draw_img.take() {
            let _ = display.unpublish_named(&img, &self.shared.winname());
        }
        if kill && !self.exited.load(Ordering::Acquire) {
            let _ = OpenOptions::new()
                .write(true)
                .open(format!("/proc/{}/note", self.pid))
                .and_then(|mut note| Write::write_all(&mut note, b"kill"));
        }
    }
}

/// rio's end of a window shell's output pipe, plus a writer of its own so a close
/// can wake the reader while the shell's background children hold the other end.
pub struct OutputPipe {
    hungup: Arc<AtomicBool>,
    waker: Option<io::PipeWriter>,
}

impl OutputPipe {
    /// Read `reader` on a thread of its own, handing text to `text` until it returns false.
    pub fn spawn(
        name: String,
        mut reader: io::PipeReader,
        waker: io::PipeWriter,
        mut text: impl FnMut(String) -> bool + Send + 'static,
    ) -> io::Result<(Self, JoinHandle<()>)> {
        let hungup = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&hungup);
        let handle = std::thread::Builder::new().name(name).spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        if flag.load(Ordering::Acquire)
                            || !text(String::from_utf8_lossy(&buf[..n]).into_owned())
                        {
                            break;
                        }
                    }
                    Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(_) => break,
                }
            }
        })?;
        Ok((Self { hungup, waker: Some(waker) }, handle))
    }

    /// Stop the reader and close both of rio's ends; the shell's writers then get errors.
    pub fn hangup(&mut self) {
        if let Some(mut waker) = self.waker.take() {
            self.hungup.store(true, Ordering::Release);
            let _ = waker.write_all(b"\n");
        }
    }
}

impl Drop for OutputPipe {
    fn drop(&mut self) {
        self.hangup();
    }
}

enum InputEvent {
    Rune(char),
    Pointer { sample: PointerSample, at: u64 },
    ShellOutput { win_id: WinId, text: String },
    ShellExited { win_id: WinId },
    Config(Box<Prepared<PreparedStyle>>),
    ConfigPointer(PointerReading),
    #[cfg(target_os = "r9")]
    WinNotice(WinDevNotice),
    /// A `/dev/screen` open wants the composed frame.
    Screen(mpsc::Sender<Vec<u8>>),
    Failed(String),
}

const MAX_DRAIN: usize = 1024;
type PointerKey = (i32, Option<u8>);

fn push_input_event(
    event: InputEvent,
    batch: &mut Vec<InputEvent>,
    motion_tail: &mut Option<usize>,
    last_pointer: &mut Option<PointerKey>,
) {
    match event {
        InputEvent::Pointer { sample, at } => {
            let key = (sample.event.buttons, sample.modifiers);
            let pure = sample.reset.is_none()
                && !sample.event.resized
                && sample.event.buttons & 0x18 == 0;
            let same = *last_pointer == Some(key);
            if pure
                && same
                && *motion_tail == Some(batch.len().saturating_sub(1))
                && let Some(InputEvent::Pointer { sample: tail, at: tail_at }) = batch.last_mut()
            {
                *tail = sample;
                *tail_at = at;
                *last_pointer = Some(key);
                return;
            }
            let mergeable = pure && same;
            *last_pointer = Some(key);
            batch.push(InputEvent::Pointer { sample, at });
            *motion_tail = mergeable.then_some(batch.len() - 1);
        }
        other => {
            batch.push(other);
            *motion_tail = None;
        }
    }
}

fn drain_input_events(
    rx: &mpsc::Receiver<InputEvent>,
    first: Option<InputEvent>,
    last_pointer: &mut Option<PointerKey>,
) -> Vec<InputEvent> {
    let mut batch = Vec::new();
    let mut motion_tail = None;
    if let Some(event) = first {
        push_input_event(event, &mut batch, &mut motion_tail, last_pointer);
    }
    for _ in 0..MAX_DRAIN {
        if batch.len() >= MAX_BATCH {
            break;
        }
        match rx.try_recv() {
            Ok(event) => push_input_event(event, &mut batch, &mut motion_tail, last_pointer),
            Err(_) => break,
        }
    }
    batch
}

fn elapsed_ms(clock: Instant) -> u64 {
    u64::try_from(clock.elapsed().as_millis()).unwrap_or(u64::MAX)
}

fn log_all(lines: impl IntoIterator<Item = String>) {
    for line in lines {
        eprintln!("{line}");
    }
}

fn prepare_snapshot(snapshot: &Snapshot, screen: Option<(u32, u32)>) -> PreparedStyle {
    prepare_style_with(&snapshot.resolved, &StdFontSource, &FsAssets, screen)
}

fn screen_size(r: Rectangle) -> (u32, u32) {
    (r.dx().max(1) as u32, r.dy().max(1) as u32)
}

/// Load, decode and fit a configuration and its assets off the event loop.
fn spawn_prepare(request: ReloadRequest, tx: &mpsc::Sender<InputEvent>, screen: Rectangle) {
    let tx = tx.clone();
    let screen = Some(screen_size(screen));
    let _ = std::thread::Builder::new().name("rio-config".into()).spawn(move || {
        let prepared = request.prepare(&StdFs, |s| prepare_snapshot(s, screen));
        let _ = tx.send(InputEvent::Config(Box::new(prepared)));
    });
}

/// Reads `current` for the event loop, one probe at a time.
fn spawn_probe_worker(tx: &mpsc::Sender<InputEvent>) -> io::Result<mpsc::Sender<PointerProbe>> {
    let (probe_tx, probe_rx) = mpsc::channel::<PointerProbe>();
    let tx = tx.clone();
    std::thread::Builder::new().name("rio-config-probe".into()).spawn(move || {
        for probe in probe_rx {
            if tx.send(InputEvent::ConfigPointer(probe.read(&StdFs))).is_err() {
                return;
            }
        }
    })?;
    Ok(probe_tx)
}

/// State-change signals gathered by one event-loop wakeup. A pure idle timeout
/// with no change leaves every field false so presentation is skipped.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct LoopChanges {
    /// A channel event woke the loop or was drained into the input batch.
    event: bool,
    /// The session view changed or invalidated a full repaint.
    seat: bool,
    /// Desktop state, actions, config activation or composite damage changed.
    dirty: bool,
    /// A V3D/Mali recovery retry deadline is due.
    retry_due: bool,
}

impl LoopChanges {
    fn frame_requested(self) -> bool {
        self.event || self.seat || self.dirty || self.retry_due
    }
}

/// The device side of the native desktop.
struct Native {
    managed: bool,
    display: Display<FsDrawTransport>,
    windows: BTreeMap<WinId, LiveWindow>,
    devs: WinDevRegistry,
    dev_srv: Option<(File, String)>,
    tx: mpsc::Sender<InputEvent>,
    probe_tx: mpsc::Sender<PointerProbe>,
    watcher: ConfigWatcher<PreparedStyle>,
    plumb: PlumbPort,
    v3d: v3d_present::V3dRecovery,
    mali: v3d_present::MaliRecovery,
    /// Bounded state-change frame scheduling; presentation timing stays with
    /// the backend fences/vblank/display-release contracts.
    scheduler: FrameScheduler,
}

mod session_view;
mod v3d_present;
pub use v3d_present::{
    MaliDiagnostics, MaliState, V3dDesktopDiagnostics, V3dDiagnostics, V3dState,
};
pub use v3d_present::ornament_scene_quads;

pub fn serve_session(selection: Selection, detached: bool) -> io::Result<()> {
    serve(selection, Some(session_view::Seat::open(detached)?))
}

pub fn serve_native(selection: Selection) -> io::Result<()> {
    serve(selection, None)
}

fn serve(selection: Selection, mut seat: Option<session_view::Seat>) -> io::Result<()> {
    let clock = Instant::now();
    let display = Display::<FsDrawTransport>::connect_root()?;
    let screen = display.screen_rect();
    // #i/mousex has one opener: take it before any client starts (acme once won it).
    // A headless session lease sets R9_RIO_NO_INPUT so rio owns no console input.
    let physical = !seat.as_ref().is_some_and(|s| s.virtual_only);
    // R9_RIO_NO_INPUT suppresses console/pointer ownership only; a physical
    // display still gets the hardware presenter (needed for serial-only bring-up).
    let input_enabled = physical && std::env::var_os("R9_RIO_NO_INPUT").is_none();
    let mousex = input_enabled.then(|| File::open(MOUSEX_PATH));
    // Startup may decode before the loop exists.
    let (mut watcher, prepared) = ConfigWatcher::start(
        &StdFs,
        CfgRoot::default(),
        selection,
        elapsed_ms(clock),
        |s: &Snapshot| prepare_snapshot(s, Some(screen_size(screen))),
    );
    crate::timing::mark("rio-config-prepared");
    log_all(watcher.take_diagnostics());
    let launch = launch_plan(watcher.active().launch.as_ref());

    let PreparedStyle { style, font, diagnostic, wallpaper } = prepared;
    log_all(diagnostic.map(|d| format!("rio: {d}")));
    let (mut desktop, initial_win) = WindowedDesktop::for_launch(screen, style, &launch);
    let mut renderer = SceneRenderer::new(FsAssets, font, &desktop.style.theme);
    if let Some(wallpaper) = wallpaper {
        renderer.install_wallpaper(wallpaper);
    }
    let mut input = PointerInput::new(&desktop.style.resolved.input);
    let (tx, rx) = mpsc::channel();
    let probe_tx = spawn_probe_worker(&tx)?;
    let mut display = display;
    // Opt into B2 before the first named image is published.
    let (mut composite, note) = start_composite(&display);
    log_all(note);
    let mut device = DeviceSurface::new(&mut display, screen)?;
    device.offscreen = !physical;
    let devs = WinDevRegistry::new();
    let dev_srv = spawn_window_server(devs.clone(), tx.clone());
    let plumb = PlumbPort::default();
    let v3d_config = v3d_present::V3dRecoveryConfig::from_env();
    let v3d = if physical && std::env::var_os("R9_RIO_NO_V3D").is_none() {
        let (sw, sh) = screen_size(screen);
        v3d_present::V3dRecovery::open_system(sw, sh, v3d_config, elapsed_ms(clock))
    } else {
        let reason = if !physical {
            "software-only session or console input disabled"
        } else {
            "disabled by R9_RIO_NO_V3D"
        };
        v3d_present::V3dRecovery::unavailable(reason)
    };
    let mali = if physical
        && std::env::var_os("R9_RIO_NO_MALI").is_none()
        && v3d.state() != &V3dState::Hardware
    {
        let (sw, sh) = screen_size(screen);
        v3d_present::MaliRecovery::open_system(
            sw,
            sh,
            v3d_present::MaliRecoveryConfig::from_env(),
            elapsed_ms(clock),
        )
    } else {
        let reason = if !physical {
            "software-only session or console input disabled"
        } else if v3d.state() == &V3dState::Hardware {
            "v3d hardware presenter active"
        } else {
            "disabled by R9_RIO_NO_MALI"
        };
        v3d_present::MaliRecovery::unavailable(reason)
    };
    let mut native = Native {
        managed: seat.is_some(),
        display,
        windows: BTreeMap::new(),
        devs,
        dev_srv,
        tx: tx.clone(),
        probe_tx,
        watcher,
        plumb,
        v3d,
        mali,
        scheduler: FrameScheduler::new(),
    };
    let mut presenter = FullScenePresenter::new(composite.mode());
    let stats = std::env::var_os("R9_RIO_STATS").is_some_and(|v| v == "1");
    let mut last_perf = PerfCounters::default();
    let mut last_v3d_state_line: Option<String> = None;
    let mut last_mali_state_line: Option<String> = None;
    let mut next_hw_stats_at = 0u64;
    let mut last_pointer: Option<PointerKey> = None;
    let mut last_slow_log_ms = 0u64;

    if let Some(initial_win) = initial_win {
        let initial_rect = desktop.wm.window(initial_win).map(|w| w.rect).unwrap_or(screen);
        native.start_window_session(initial_win, initial_rect, &mut desktop);
    }
    let launch_actions = desktop.apply_launch(&launch);
    native.run(&mut desktop, launch_actions);
    let _ = native.sync_live_windows(&mut desktop);
    crate::timing::mark("rio-startup-children-spawned");
    let mut pointer_at = desktop.mouse.xy;
    let startup_now = elapsed_ms(clock);
    let ornaments = desktop.sync_ornaments(startup_now);
    if ornaments.visual_changed
        && let Some(rect) = ornaments.scheduling_bounds
    {
        presenter.invalidate(rect);
        native.v3d.invalidate(rect);
        native.mali.invalidate(rect);
    }
    native.request_frame();
    native.present(&mut device, &mut presenter, &mut renderer, &desktop, pointer_at, startup_now)?;

    if let Some(mousex) = mousex {
        let keyboard_tx = tx.clone();
        std::thread::Builder::new().name("rio-keyboard".into()).spawn(move || {
            if let Err(error) = keyboard_loop(&keyboard_tx) {
                eprintln!("rio: keyboard thread failed: {error}");
                let _ = keyboard_tx.send(InputEvent::Failed(format!("console input: {error}")));
            }
        })?;
        let mouse_tx = tx.clone();
        std::thread::Builder::new().name("rio-mouse".into()).spawn(move || {
            if let Err(error) = mouse_loop(mousex, &mouse_tx, clock) {
                eprintln!("rio: mouse thread failed: {error}");
                let _ = mouse_tx.send(InputEvent::Failed(format!("mouse input: {error}")));
            }
        })?;
    }
    drop(tx);
    if seat.is_some() {
        eprintln!("rio: session compositor ready");
    }

    // FRAME_MS only throttles GUI damage polling; state changes explicitly
    // request frames through Native's FrameScheduler and the backends govern
    // presentation timing. Idle wakeups request nothing and paint nothing.
    loop {
        let gui_active = desktop.terms.values().any(|t| t.gui_active);
        let deadline = [
            input.next_deadline(),
            native.watcher.next_deadline(),
            composite.deadline(gui_active),
            native.v3d.next_deadline(),
            native.mali.next_deadline(),
            desktop.next_ornament_deadline(),
            seat.as_ref().map(|_| elapsed_ms(clock) + 40),
        ]
        .into_iter()
        .flatten()
        .min();
        let first = match deadline {
            Some(at) => {
                let wait = Duration::from_millis(at.saturating_sub(elapsed_ms(clock)));
                match rx.recv_timeout(wait) {
                    Ok(event) => Some(event),
                    Err(mpsc::RecvTimeoutError::Timeout) => None,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            None => match rx.recv() {
                Ok(event) => Some(event),
                Err(_) => break,
            },
        };
        let woke_with_event = first.is_some();
        let mut batch = drain_input_events(&rx, first, &mut last_pointer);
        let mut changes = LoopChanges {
            event: woke_with_event || !batch.is_empty(),
            ..Default::default()
        };

        if let Some(seat) = seat.as_mut() {
            changes.seat |= seat.sync(
                &mut native.display,
                &mut device,
                &mut presenter,
                &mut desktop,
                &mut batch,
                elapsed_ms(clock),
            )?;
            changes.event |= !batch.is_empty();
        }
        for event in batch {
            if let Some(seat)=seat.as_mut() && seat.forward(&event)? {continue;}
            match event {
                InputEvent::Rune(rune) => {
                    let (action, dirty) = desktop.handle_rune(rune);
                    let ran = native.run(&mut desktop, vec![action]);
                    changes.dirty |= dirty || ran;
                }
                InputEvent::Pointer { sample, at } => {
                    // The drawn pointer follows the device even while a chord is pending.
                    let previous_pointer = pointer_at;
                    if !sample.event.resized {
                        pointer_at = sample.event.xy;
                    }
                    changes.dirty |= pointer_at != previous_pointer;
                    let fb = input.feed(&mut desktop, &sample, at);
                    if fb.modifier_warning {
                        eprintln!("rio: modifier mouse bindings ignored: pointer source reports no modifiers");
                    }
                    if let Some(rect) = fb.resized {
                        native.display.resize_screen(rect);
                        desktop.resize_screen(rect);
                        device.resize(&mut native.display, rect)?;
                        presenter.invalidate_all();
                        let (sw, sh) = screen_size(rect);
                        native.v3d.resize(sw, sh, elapsed_ms(clock));
                        native.mali.resize(sw, sh, elapsed_ms(clock));
                        changes.dirty = true;
                    }
                    let fb_dirty = fb.dirty;
                    let had_actions = !fb.actions.is_empty();
                    let ran = native.run(&mut desktop, fb.actions);
                    changes.dirty |= fb_dirty || had_actions || ran;
                }
                InputEvent::ShellOutput { win_id, text } => {
                    changes.dirty |= desktop.apply_shell_output(win_id, &text);
                }
                InputEvent::ShellExited { win_id } => {
                    if let Some(live) = native.windows.remove(&win_id) {
                        live.teardown(&native.display, &native.devs, false);
                    }
                    let _ = desktop.remove_window(win_id);
                    changes.dirty = true;
                }
                InputEvent::Config(prepared) => {
                    native.watcher.offer(*prepared);
                }
                InputEvent::ConfigPointer(reading) => {
                    if let Some(request) = native.watcher.observe(reading) {
                        spawn_prepare(request, &native.tx, native.display.screen_rect());
                        changes.dirty = true;
                    }
                }
                #[cfg(target_os = "r9")]
                InputEvent::WinNotice(notice) => {
                    let mut reload_requested = false;
                    let dirty = (|| -> bool {
                        use crate::wctl::{WctlVerb, parse_wctl};
                        match notice {
                            WinDevNotice::GuiChanged { win_id, active } => {
                                let (raw, mouse) = native.windows.get(&win_id).map_or((false, false), |live| {
                                    (live.shared.is_cons_raw(), live.shared.is_mouse_open())
                                });
                                let Some(term) = desktop.terms.get_mut(&win_id) else { return false };
                                let gui = mouse || (active && !raw);
                                let changed = term.gui_active != gui || term.cons_raw != raw;
                                term.gui_active = gui;
                                term.cons_raw = raw;
                                changed
                            }
                            WinDevNotice::MouseChanged { win_id, open } => {
                                desktop.set_mouse_open(win_id, open);
                                false
                            }
                            WinDevNotice::ConsWrite { win_id, text } => {
                                desktop.apply_shell_output(win_id, &text)
                                    && !desktop.terms.get(&win_id).is_some_and(|t| t.gui_active)
                            }
                            WinDevNotice::Label { win_id, label } => {
                                if let Some(win) = desktop.wm.window_mut(win_id) {
                                    let changed = win.label != label;
                                    win.label = label;
                                    changed
                                } else {
                                    false
                                }
                            }
                            WinDevNotice::Cursor { win_id, cursor } => {
                                if let Some(term) = desktop.terms.get_mut(&win_id) {
                                    term.cursor = cursor;
                                }
                                false
                            }
                            WinDevNotice::Wctl { win_id, command } => {
                                let Ok(verbs) = parse_wctl(&command) else { return false };
                                let mut dirty = false;
                                for verb in verbs {
                                    match verb {
                                        WctlVerb::Delete => {
                                            if let Some(live) = native.windows.remove(&win_id) {
                                                live.teardown(&native.display, &native.devs, true);
                                            }
                                            desktop.remove_window(win_id);
                                            dirty = true;
                                        }
                                        WctlVerb::Hide => {
                                            desktop.wm.hide_window(win_id);
                                            dirty = true;
                                        }
                                        WctlVerb::Unhide | WctlVerb::Current | WctlVerb::Top => {
                                            desktop.focus(win_id);
                                            dirty = true;
                                        }
                                        WctlVerb::Resize(r) => {
                                            desktop.wm.set_geometry(win_id, r);
                                            dirty = true;
                                        }
                                        WctlVerb::Move { minx, miny } => {
                                            if let Some(cur) = desktop.wm.window(win_id).map(|w| w.rect) {
                                                let nx = minx.unwrap_or(cur.min.x);
                                                let ny = miny.unwrap_or(cur.min.y);
                                                desktop.wm.set_geometry(
                                                    win_id,
                                                    Rectangle::from_coords(nx, ny, nx + cur.dx(), ny + cur.dy()),
                                                );
                                                dirty = true;
                                            }
                                        }
                                        WctlVerb::Sticky(sticky) => {
                                            desktop.wm.set_sticky(win_id, sticky);
                                            dirty = true;
                                        }
                                        WctlVerb::Vdesk(slot) => {
                                            if desktop.wm.move_to_vdesk(win_id, slot).is_ok() {
                                                dirty = true;
                                            }
                                        }
                                        WctlVerb::Reload => {
                                            reload_requested = true;
                                        }
                                        _ => {}
                                    }
                                }
                                dirty
                            }
                            WinDevNotice::Vdesk { command } => {
                                desktop.wm.execute_vdesk_script(&command).is_ok()
                            }
                        }
                    })();
                    if reload_requested {
                        eprintln!("rio: config reload requested via wctl");
                        changes.dirty = true;
                        match native.watcher.reload() {
                            ReloadStep::Load(request) => {
                                spawn_prepare(request, &native.tx, native.display.screen_rect())
                            }
                            ReloadStep::Probe(probe) => {
                                let _ = native.probe_tx.send(probe);
                            }
                        }
                    }
                    if dirty {
                        presenter.invalidate_all();
                        native.v3d.invalidate_all();
                        native.mali.invalidate_all();
                        changes.dirty = true;
                    }
                }
                InputEvent::Screen(reply) => {
                    let _ = reply.send(presenter.screen_image());
                }
                InputEvent::Failed(error) => return Err(io::Error::other(error)),
            }
        }

        let now = elapsed_ms(clock);
        let fb = input.tick(&mut desktop, now);
        let fb_dirty = fb.dirty;
        let had_actions = !fb.actions.is_empty();
        let ran = native.run(&mut desktop, fb.actions);
        changes.dirty |= fb_dirty || had_actions || ran;
        if desktop.take_capture_lost() {
            changes.dirty = true;
            let fb = input.cancel(&mut desktop, CancelReason::CaptureDestroyed);
            let _ = native.run(&mut desktop, fb.actions);
        }
        if let Some(probe) = native.watcher.poll_probe(now) {
            let _ = native.probe_tx.send(probe);
        }
        if let Some(activation) =
            native.watcher.try_activate(input.is_neutral(), desktop.modal_active())
        {
            if activation.retry_assets || activation.style_changed {
                eprintln!(
                    "rio: config activated (retry_assets={} style_changed={})",
                    activation.retry_assets, activation.style_changed
                );
            }
            let notes = apply_activation_at(
                &mut desktop,
                &mut renderer,
                &mut input,
                activation.assets,
                activation.retry_assets,
                now,
            );
            log_all(notes);
            for live in native.windows.values() {
                live.shared.set_scroll_source(desktop.scroll_file.clone());
            }
            changes.dirty = true;
        }
        log_all(native.watcher.take_diagnostics());

        let damage = composite.poll(now, desktop.terms.values().any(|t| t.gui_active));
        if !damage.is_empty() {
            for rect in damage {
                presenter.invalidate(rect);
                native.v3d.invalidate(rect);
                native.mali.invalidate(rect);
            }
            changes.dirty = true;
        }
        changes.dirty |= native.sync_live_windows(&mut desktop);
        let ornaments = desktop.sync_ornaments(now);
        if ornaments.visual_changed {
            if let Some(rect) = ornaments.scheduling_bounds {
                presenter.invalidate(rect);
                native.v3d.invalidate(rect);
                native.mali.invalidate(rect);
            }
            changes.dirty = true;
        }
        changes.retry_due = native.v3d.next_deadline().is_some_and(|at| now >= at)
            || native.mali.next_deadline().is_some_and(|at| now >= at);
        if changes.frame_requested() {
            native.request_frame();
        }
        let frame_start_ms = elapsed_ms(clock);
        let frame_begun =
            native.present(&mut device, &mut presenter, &mut renderer, &desktop, pointer_at, now)?;
        if frame_begun && let Some(seat) = seat.as_mut() {
            seat.paint(&mut native.display, &mut device, pointer_at)?;
        }
        if frame_begun {
            let frame_end_ms = elapsed_ms(clock);
            let frame_ms = frame_end_ms.saturating_sub(frame_start_ms);
            if frame_ms > 50 && frame_end_ms.saturating_sub(last_slow_log_ms) > 1000 {
                last_slow_log_ms = frame_end_ms;
                eprintln!("rio: slow frame {frame_ms} ms at {frame_end_ms} ms");
            }
        }
        log_all(renderer.take_diagnostics());
        if stats {
            let mut perf = PerfCounters { damage_polls: composite.polls(), ..presenter.perf(&renderer) };
            let v3d = native.v3d.perf();
            perf.v3d_frames = v3d.hardware_frames;
            perf.v3d_software_frames = v3d.software_frames;
            perf.v3d_temporary_software_frames = v3d.temporary_software_frames;
            perf.v3d_persistent_software_frames = v3d.persistent_software_frames;
            perf.v3d_unavailable_software_frames = v3d.unavailable_software_frames;
            perf.v3d_resets = v3d.resets;
            perf.v3d_waits = v3d.waits;
            perf.v3d_retries = v3d.retries;
            perf.v3d_recoveries = v3d.recoveries;
            perf.atlas_resets = v3d.atlas_resets;
            perf.atlas_mono_resets = v3d.atlas_mono_resets;
            perf.atlas_poly_resets = v3d.atlas_poly_resets;
            perf.atlas_exhaustions = v3d.atlas_exhaustions;
            perf.atlas_evictions = v3d.atlas_evictions;
            perf.atlas_uploads = v3d.atlas_uploads;
            perf.atlas_bytes = v3d.atlas_bytes;
            perf.scene_rebuilds = v3d.scene_rebuilds;
            perf.pointer_only_frames = v3d.pointer_only_frames;
            perf.v3d_bo_allocs = v3d.bo_allocs;
            perf.v3d_bo_frees = v3d.bo_frees;
            perf.v3d_first_frame = v3d.first_frame;
            if perf != last_perf {
                eprintln!("rio: stats {:?}", perf.since(&last_perf));
            }
            last_perf = perf;
            let v3d_line = native.v3d.state_log_line();
            let state_changed = last_v3d_state_line.as_deref() != Some(v3d_line.as_str());
            if state_changed {
                eprintln!("rio: v3d {v3d_line}");
                last_v3d_state_line = Some(v3d_line);
            }
            let mali_line = native.mali.state_log_line();
            if last_mali_state_line.as_deref() != Some(mali_line.as_str()) {
                eprintln!("rio: mali {mali_line}");
                last_mali_state_line = Some(mali_line);
            }
            if state_changed || now >= next_hw_stats_at {
                if let Some(hw) = native.v3d.device_stats() {
                    eprintln!(
                        "rio: v3d stats state={} reason={:?} retry_attempts={} attempted={} completed={} failed={} busy_ns={} bin_ns={} render_ns={} resets={} overflows={} faults={} timeouts={} recoveries={} recover_failed={}",
                        native.v3d.state_label(),
                        native.v3d.reason(),
                        native.v3d.attempts(),
                        hw.attempted,
                        hw.completed,
                        hw.failed,
                        hw.busy_ns,
                        hw.bin_ns,
                        hw.render_ns,
                        hw.resets,
                        hw.overflows,
                        hw.faults,
                        hw.timeouts,
                        hw.recoveries,
                        hw.recover_failed
                    );
                }
                next_hw_stats_at = now.saturating_add(5_000);
            }
        }
    }
    Err(io::Error::new(io::ErrorKind::UnexpectedEof, "both input streams closed"))
}

impl Native {
    /// Request a complete frame for a state change. Repeated requests coalesce
    /// into the scheduler's single pending slot (bounded depth one).
    fn request_frame(&mut self) {
        self.scheduler.request();
    }

    /// Gate presentation on the frame scheduler. Returns true when a requested
    /// frame was begun (so callers can paint session views), false on an idle
    /// skip. The ticket completes as presented only when a complete frame was
    /// actually rendered/presented, and as dropped on error or no-op.
    ///
    /// Production drives only each backend's phased present entry point:
    /// V3D/Mali through `V3dRecovery`/`MaliRecovery` -> `V3dDesktop::present`
    /// (Layout -> Prepaint -> Paint), and CPU fallback through
    /// `FullScenePresenter::present` (the same three phases). No caller renders
    /// a scene directly here; `LegacyPresenter` remains reference-only.
    fn present<S: AssetSource>(
        &mut self,
        device: &mut DeviceSurface,
        presenter: &mut FullScenePresenter,
        renderer: &mut SceneRenderer<S>,
        desktop: &WindowedDesktop,
        at: Point,
        now_ms: u64,
    ) -> io::Result<bool> {
        if self.scheduler.begin_frame().is_none() {
            return Ok(false);
        }
        let result = self.present_scheduled(device, presenter, renderer, desktop, at, now_ms);
        let presented = matches!(result, Ok(true));
        self.scheduler.complete(presented);
        result.map(|_| true)
    }

    fn present_scheduled<S: AssetSource>(
        &mut self,
        device: &mut DeviceSurface,
        presenter: &mut FullScenePresenter,
        renderer: &mut SceneRenderer<S>,
        desktop: &WindowedDesktop,
        at: Point,
        now_ms: u64,
    ) -> io::Result<bool> {
        let gui = v3d_present::DrawGuiPixels {
            imgs: self.windows.iter().filter_map(|(&id, l)| Some((id, l.draw_img.as_ref()?))).collect(),
        };
        let v3d_frames_before = self.v3d.hardware_frames();
        let outcome = self
            .v3d
            .present(renderer, desktop, &gui, at, now_ms)
            .map_err(io::Error::other)?;
        let invalidate_software = self.v3d.take_software_invalidate();
        if outcome == v3d_present::V3dPresentOutcome::Hardware {
            if invalidate_software {
                presenter.invalidate_all();
            }
            return Ok(self.v3d.hardware_frames() != v3d_frames_before);
        }
        if invalidate_software {
            presenter.invalidate_all();
        }
        let mali_frames_before = self.mali.hardware_frames();
        let outcome = self
            .mali
            .present(renderer, desktop, &gui, at, now_ms)
            .map_err(io::Error::other)?;
        let invalidate_software = self.mali.take_software_invalidate();
        if outcome == v3d_present::V3dPresentOutcome::Hardware {
            if invalidate_software {
                presenter.invalidate_all();
            }
            return Ok(self.mali.hardware_frames() != mali_frames_before);
        }
        if invalidate_software {
            presenter.invalidate_all();
        }
        let gui = self.windows.iter().filter_map(|(&id, l)| Some((id, l.draw_img.as_ref()?))).collect();
        let mut target = DrawTarget::new(device, &mut self.display, gui);
        let frames_before = presenter.counters.frames;
        let cursor_before = presenter.counters.cursor_moves;
        let result = presenter.present(&mut target, renderer, desktop, at);
        let presented = result.is_ok()
            && (presenter.counters.frames != frames_before
                || presenter.counters.cursor_moves != cursor_before);
        if presented {
            self.v3d.note_software_frame(now_ms);
            self.mali.note_software_frame(now_ms);
        }
        result.map(|_| presented)
    }

    fn sync_live_windows(&mut self, desktop: &mut WindowedDesktop) -> bool {
        let mut changed = false;
        let focused = desktop.wm.focused();
        for (&id, live) in self.windows.iter_mut() {
            let Some(win) = desktop.wm.window(id) else { continue };
            let Some(publish) = WindowGeometry::new(win.rect, win.border_width(), false).publish() else { continue };
            if publish != live.published_rect
                && let Ok(new_img) = self.display.alloc_image(publish, RGBA32, false, Color::WHITE)
                && self.display.publish_named(&new_img, &live.shared.winname()).is_ok()
            {
                live.draw_img = Some(new_img);
                live.published_rect = publish;
                changed = true;
            }
            live.shared.set_screen_rect(win.rect);
            live.shared.set_window_state(publish, focused == Some(id), win.hidden);
        }
        for (id, live) in self.windows.iter_mut() {
            let raw = live.shared.is_cons_raw();
            let Some(term) = desktop.terms.get_mut(id) else { continue };
            term.cons_raw = raw;
            let stamp = text_stamp(term);
            if stamp != live.text_stamp {
                live.shared.set_text(term.contents());
                live.text_stamp = stamp;
                changed = true;
            }
        }
        let table = desktop.wm.vdesk.format_vdesk_table();
        let screen = desktop.wm.screen();
        let mut map = format!("screen {} {}\n", screen.dx().max(1), screen.dy().max(1));
        for (&id, win) in desktop.wm.windows() {
            if win.sticky || win.hidden {
                continue;
            }
            let r = win.rect;
            let focused = u8::from(win.current);
            map.push_str(&format!(
                "win {id} {} {} {} {} {} {focused}\n",
                win.vdesk_id, r.min.x, r.min.y, r.max.x, r.max.y
            ));
        }
        self.devs.set_vdesk_snapshots(table, map);
        changed
    }

    /// Apply desktop actions; true when the scene changed.
    fn run(&mut self, desktop: &mut WindowedDesktop, actions: Vec<DesktopAction>) -> bool {
        let mut dirty = false;
        for action in actions {
            dirty |= self.apply_action(action, desktop);
        }
        dirty
    }

    fn apply_action(&mut self, action: DesktopAction, desktop: &mut WindowedDesktop) -> bool {
        match action {
            DesktopAction::None => false,
            DesktopAction::SpawnShell { win_id, rect } => {
                self.start_window_session(win_id, rect, desktop);
                true
            }
            DesktopAction::SendInput { win_id, data } => {
                let raw = desktop.terms.get(&win_id).is_some_and(|t| t.cons_raw);
                if let Some(live) = self.windows.get_mut(&win_id) {
                    if raw {
                        for ch in data.chars() {
                            live.shared.push_cons_rune(ch);
                        }
                    }
                    if let Some(stdin) = live.stdin.as_mut()
                        && (stdin.write_all(data.as_bytes()).is_err() || stdin.flush().is_err())
                    {
                        live.stdin = None;
                    }
                }
                false
            }
            DesktopAction::CloseStdin { win_id } => {
                if let Some(live) = self.windows.get_mut(&win_id) {
                    live.stdin = None;
                }
                false
            }
            DesktopAction::KillShell { win_id } => {
                if let Some(live) = self.windows.remove(&win_id) {
                    live.teardown(&self.display, &self.devs, true);
                }
                true
            }
            DesktopAction::ForwardCons { win_id, rune } => {
                if let Some(live) = self.windows.get(&win_id) {
                    live.shared.push_cons_rune(rune);
                }
                false
            }
            DesktopAction::ForwardMouse { win_id, event, then } => {
                if let Some(live) = self.windows.get(&win_id) {
                    live.shared.push_mouse(&event);
                    if let Some(next) = then {
                        live.shared.push_mouse(&next);
                    }
                }
                false
            }
            DesktopAction::Plumb { win_id, data, click } => {
                if let Some(live) = self.windows.get(&win_id)
                    && let Some(m) = crate::plumb::message(&live.shared.dir(), &data, click)
                {
                    let _ = self.plumb.send(&m);
                }
                false
            }
            DesktopAction::Reload => {
                match self.watcher.reload() {
                    ReloadStep::Load(request) => {
                        spawn_prepare(request, &self.tx, self.display.screen_rect())
                    }
                    ReloadStep::Probe(probe) => {
                        let _ = self.probe_tx.send(probe);
                    }
                }
                false
            }
        }
    }

    fn start_window_session(
        &mut self,
        win_id: WinId,
        rect: Rectangle,
        desktop: &mut WindowedDesktop,
    ) {
        let geometry = desktop.geometry(win_id).unwrap_or_else(|| desktop.style.geometry(rect));
        let inner = geometry.publish().unwrap_or_else(|| geometry.content());
        let winname = if self.managed {format!("win.{}.{win_id}",std::process::id())} else {format!("win.{win_id}")};
        let display = &mut self.display;
        let draw_img = display.alloc_image(inner, RGBA32, false, Color::WHITE).ok().and_then(|img| {
            if display.publish_named(&img, &winname).is_ok() { Some(img) } else { None }
        });
        let label = desktop
            .wm
            .window(win_id)
            .map(|window| window.label.clone())
            .unwrap_or_else(|| format!("rc {win_id}"));
        let shared = Arc::new(WinDevShared::new(
            win_id,
            winname,
            inner,
            label,
            Arc::clone(&desktop.snarf),
        ));
        shared.set_scroll_source(desktop.scroll_file.clone());
        if let Ok(dir) = std::env::current_dir() {
            shared.set_dir(dir.display().to_string());
        }

        let (reader, waker) = match io::pipe() {
            Ok(pair) => pair,
            Err(error) => {
                desktop.apply_shell_output(win_id, &format!("rio: pipe failed: {error}\n"));
                return;
            }
        };
        let (writer, writer_err) = match (waker.try_clone(), waker.try_clone()) {
            (Ok(out), Ok(err)) => (out, err),
            (Err(error), _) | (_, Err(error)) => {
                desktop.apply_shell_output(win_id, &format!("rio: pipe dup failed: {error}\n"));
                return;
            }
        };
        let mut cmd = match self.dev_srv.as_ref().map(|(_, path)| path) {
            Some(path) => {
                let fallback = if cfg!(target_arch = "aarch64") {
                    "/arm64/bin/rio"
                } else {
                    "/amd64/bin/rio"
                };
                let exe = std::env::current_exe().unwrap_or_else(|_| fallback.into());
                let mut c = Command::new(exe);
                c.arg("--win-shell").arg(path).env("wsys", path);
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
        apply_shell_env(&mut cmd, desktop.style.resolved.true_color);
        let out_tx = self.tx.clone();
        let output = OutputPipe::spawn(format!("rio-rc-{win_id}"), reader, waker, move |text| {
            out_tx.send(InputEvent::ShellOutput { win_id, text }).is_ok()
        });
        let output = match output {
            Ok((output, _)) => output,
            Err(error) => {
                desktop.apply_shell_output(win_id, &format!("rio: no output reader: {error}\n"));
                return;
            }
        };
        self.devs.insert(Arc::clone(&shared));
        let spawned = cmd.spawn();
        drop(cmd);
        let mut child = match spawned {
            Ok(child) => child,
            Err(error) => {
                self.devs.delete(win_id);
                desktop.apply_shell_output(win_id, &format!("rio: could not start shell: {error}\n"));
                return;
            }
        };
        let stdin = child.stdin.take();
        let exited = Arc::new(AtomicBool::new(false));
        let live = LiveWindow {
            stdin,
            pid: child.id(),
            notepg: NoteGroup::open(std::path::Path::new("/proc"), child.id()),
            exited: Arc::clone(&exited),
            output,
            shared,
            draw_img,
            published_rect: inner,
            text_stamp: 0,
        };
        let exit_tx = self.tx.clone();
        let waiter = std::thread::Builder::new().name(format!("rio-wait-{win_id}")).spawn(move || {
            let _ = child.wait();
            exited.store(true, Ordering::Release);
            let _ = exit_tx.send(InputEvent::ShellExited { win_id });
        });
        if let Err(error) = waiter {
            desktop.apply_shell_output(win_id, &format!("rio: cannot watch shell: {error}\n"));
            live.teardown(&self.display, &self.devs, true);
            return;
        }
        self.windows.insert(win_id, live);
    }
}

/// Server-side images backing the [`Surface`] on `/dev/draw`.
pub struct DeviceSurface {
    offscreen: bool,
    dirty: bool,
    screen_rect: Rectangle,
    retained: r9_draw::Image,
    layer: r9_draw::Image,
    cursor: Option<(Image, r9_draw::Image, r9_draw::Image)>,
    masks: BTreeMap<u8, r9_draw::Image>,
    /// Reused upload staging buffer.
    wire: Vec<u8>,
    /// Last base image uploaded in full, for incremental uploads.
    base_cache: Vec<Px>,
    base_size: (u32, u32),
    base_cache_valid: bool,
    /// Regions of the screen that need redrawing this frame.
    frame_dirty: Option<Rectangle>,
    /// Where the pointer was last drawn on screen (to erase on a move).
    cursor_rect: Option<Rectangle>,
}

impl DeviceSurface {
    pub fn new<T: DrawTransport>(display: &mut Display<T>, screen: Rectangle) -> io::Result<Self> {
        Ok(Self {
            offscreen:false,
            dirty:false,
            screen_rect: screen,
            retained: display.alloc_image(screen, RGBA32, false, Color::BLACK)?,
            layer: display.alloc_image(screen, RGBA32, false, Color::TRANSPARENT)?,
            cursor: None,
            masks: BTreeMap::new(),
            wire: Vec::new(),
            base_cache: Vec::new(),
            base_size: (0, 0),
            base_cache_valid: false,
            frame_dirty: None,
            cursor_rect: None,
        })
    }

    pub fn resize<T: DrawTransport>(&mut self, display: &mut Display<T>, screen: Rectangle) -> io::Result<()> {
        self.screen_rect = screen;
        self.retained = display.alloc_image(screen, RGBA32, false, Color::BLACK)?;
        self.layer = display.alloc_image(screen, RGBA32, false, Color::TRANSPARENT)?;
        self.base_cache.clear();
        self.base_size = (0, 0);
        self.base_cache_valid = false;
        self.frame_dirty = None;
        self.cursor_rect = None;
        Ok(())
    }

    fn add_dirty(&mut self, r: Rectangle) {
        let Some(r) = r.intersect(self.screen_rect) else { return };
        if r.is_empty() {
            return;
        }
        self.frame_dirty = Some(match self.frame_dirty {
            Some(d) => Rectangle::from_coords(
                d.min.x.min(r.min.x),
                d.min.y.min(r.min.y),
                d.max.x.max(r.max.x),
                d.max.y.max(r.max.y),
            ),
            None => r,
        });
    }
}

/// The device [`Surface`] for one frame.
pub struct DrawTarget<'a, T: DrawTransport + 'static> {
    dev: &'a mut DeviceSurface,
    display: &'a mut Display<T>,
    gui: BTreeMap<WinId, &'a r9_draw::Image>,
    upload_hint: Option<Vec<Rectangle>>,
}

impl<'a, T: DrawTransport + 'static> DrawTarget<'a, T> {
    /// `gui` maps each window with a live named image to that image.
    pub fn new(dev: &'a mut DeviceSurface, display: &'a mut Display<T>, gui: BTreeMap<WinId, &'a r9_draw::Image>) -> Self {
        Self { dev, display, gui, upload_hint: None }
    }
}

/// libmemdraw `MUL` (draw.c:21): `a·b/255` rounded.
const fn mul(a: u8, b: u8) -> u8 {
    let t = a as u32 * b as u32 + 128;
    ((t + (t >> 8)) >> 8) as u8
}

/// The one straight → premultiplied conversion between rio's rasters and
/// devdraw memory, which is premultiplied as in Plan 9 (libdraw `setalpha`).
pub const fn premultiply(p: Px) -> [u8; 4] {
    if p.a == 0xFF {
        return [p.r, p.g, p.b, p.a];
    }
    [mul(p.r, p.a), mul(p.g, p.a), mul(p.b, p.a), p.a]
}

/// `rect` of `image` as premultiplied R,G,B,A bytes for `load_rgba`, clipped to the image.
fn premultiplied_wire(image: &Image, rect: Rectangle) -> Option<(Rectangle, Vec<u8>)> {
    let r = rect.intersect(bounds(image))?;
    let iw = image.width as usize;
    let mut wire = Vec::with_capacity(area(r) as usize * 4);
    for y in r.min.y as usize..r.max.y as usize {
        for &p in &image.pixels[y * iw + r.min.x as usize..y * iw + r.max.x as usize] {
            wire.extend_from_slice(&premultiply(p));
        }
    }
    Some((r, wire))
}

/// `rect` of `image` as premultiplied RGBA32 channel bytes (A,B,G,R) in `out`.
fn premultiplied_rgba32_into(image: &Image, rect: Rectangle, out: &mut Vec<u8>) -> Option<Rectangle> {
    let r = rect.intersect(bounds(image))?;
    let iw = image.width as usize;
    let bytes = area(r) as usize * 4;
    out.clear();
    out.resize(bytes, 0);
    let mut dst = out.chunks_exact_mut(4);
    for y in r.min.y as usize..r.max.y as usize {
        for &p in &image.pixels[y * iw + r.min.x as usize..y * iw + r.max.x as usize] {
            let [rr, gg, bb, aa] = premultiply(p);
            let word = ((rr as u32) << 24) | ((gg as u32) << 16) | ((bb as u32) << 8) | aa as u32;
            if let Some(slot) = dst.next() {
                slot.copy_from_slice(&word.to_le_bytes());
            }
        }
    }
    Some(r)
}

fn draw_gui_spans(
    retained: &mut r9_draw::Image,
    r: Rectangle,
    img: &r9_draw::Image,
    mask: Option<&r9_draw::Image>,
    shape: Rectangle,
    radius: i32,
) -> io::Result<()> {
    if radius <= 0 {
        return retained.draw(r, img, mask, r.min);
    }
    for y in r.min.y..r.max.y {
        let Some((sx0, sx1)) = crate::geometry::rounded_row_span(shape, radius, y) else {
            continue;
        };
        let x0 = r.min.x.max(sx0);
        let x1 = r.max.x.min(sx1);
        if x0 < x1 {
            let span = Rectangle::from_coords(x0, y, x1, y + 1);
            retained.draw(span, img, mask, span.min)?;
        }
    }
    Ok(())
}

impl<T: DrawTransport + 'static> Surface for DrawTarget<'_, T> {
    fn has_gui(&self, win: WinId) -> bool {
        self.gui.contains_key(&win)
    }

    fn upload_hint(&mut self, dirty: &[Rectangle]) {
        self.upload_hint = Some(dirty.to_vec());
    }

    fn upload(&mut self, src: &Image, rect: Rectangle, blend: bool) -> io::Result<()> {
        let hint = self.upload_hint.take();
        let DeviceSurface {
            retained,
            layer,
            wire,
            base_cache,
            base_size,
            base_cache_valid,
            ..
        } = &mut *self.dev;
        if retained.channel() == RGBA32 {
            let Some(r) = rect.intersect(bounds(src)) else { return Ok(()) };
            let full = r == Rectangle::from_coords(0, 0, src.width as i32, src.height as i32);
            if !blend
                && full
                && *base_cache_valid
                && *base_size == (src.width, src.height)
                && let Some(hint) = hint
            {
                let iw = src.width as usize;
                let t0 = Instant::now();
                let mut rects = 0usize;
                let mut changed: Option<Rectangle> = None;
                for rect in hint {
                    let Some(d) = rect.intersect(r) else { continue };
                    if d.is_empty() {
                        continue;
                    }
                    let Some(dr) = premultiplied_rgba32_into(src, d, wire) else { continue };
                    retained.load_pixels_channel(dr, wire)?;
                    for y in dr.min.y as usize..dr.max.y as usize {
                        let at = y * iw + dr.min.x as usize..y * iw + dr.max.x as usize;
                        base_cache[at.clone()].copy_from_slice(&src.pixels[at]);
                    }
                    changed = Some(match changed {
                        Some(c) => Rectangle::from_coords(
                            c.min.x.min(dr.min.x),
                            c.min.y.min(dr.min.y),
                            c.max.x.max(dr.max.x),
                            c.max.y.max(dr.max.y),
                        ),
                        None => dr,
                    });
                    rects += 1;
                }
                let total = t0.elapsed().as_millis();
                if total > 50 {
                    eprintln!("rio: upload hint rects={rects} total={total}ms");
                }
                if let Some(c) = changed {
                    self.dev.add_dirty(c);
                }
                return Ok(());
            }
            let t0 = Instant::now();
            let Some(r) = premultiplied_rgba32_into(src, rect, wire) else {
                return Ok(());
            };
            let t1 = Instant::now();
            let result = if blend {
                *base_cache_valid = false;
                layer.load_pixels_channel(r, wire)?;
                retained.draw(r, layer, None, r.min)
            } else {
                retained.load_pixels_channel(r, wire)
            };
            let t2 = Instant::now();
            if result.is_ok() && !blend && full {
                base_cache.clear();
                base_cache.extend_from_slice(&src.pixels);
                *base_size = (src.width, src.height);
                *base_cache_valid = true;
            } else if !blend {
                *base_cache_valid = false;
            }
            if t2.duration_since(t0).as_millis() > 50 {
                eprintln!(
                    "rio: upload split pack={}ms send={}ms",
                    t1.duration_since(t0).as_millis(),
                    t2.duration_since(t1).as_millis()
                );
            }
            if result.is_ok() {
                self.dev.add_dirty(r);
            }
            result
        } else {
            *base_cache_valid = false;
            let Some((r, wire)) = premultiplied_wire(src, rect) else { return Ok(()) };
            let result = if blend {
                layer.load_rgba(r, &wire)?;
                retained.draw(r, layer, None, r.min)
            } else {
                retained.load_rgba(r, &wire)
            };
            if result.is_ok() {
                self.dev.add_dirty(r);
            }
            result
        }
    }

    fn gui(&mut self, win: WinId, rect: Rectangle, opacity: u8) -> io::Result<()> {
        self.gui_clipped(win, rect, opacity, Rectangle::default(), 0)
    }

    fn gui_clipped(
        &mut self,
        win: WinId,
        rect: Rectangle,
        opacity: u8,
        shape: Rectangle,
        radius: i32,
    ) -> io::Result<()> {
        let Some(&img) = self.gui.get(&win) else { return Ok(()) };
        let Some(r) = rect.intersect(img.rect()) else { return Ok(()) };
        let result = {
            let DeviceSurface { retained, masks, .. } = &mut *self.dev;
            if opacity >= 100 {
                draw_gui_spans(retained, r, img, None, shape, radius)
            } else {
                let mask = match masks.entry(opacity) {
                    std::collections::btree_map::Entry::Occupied(e) => e.into_mut(),
                    std::collections::btree_map::Entry::Vacant(e) => {
                        let a = u32::from(scale_alpha(255, opacity));
                        let unit = Rectangle::from_coords(0, 0, 1, 1);
                        e.insert(self.display.alloc_image(
                            unit,
                            RGBA32,
                            true,
                            Color(a * 0x0101_0101),
                        )?)
                    }
                };
                draw_gui_spans(retained, r, img, Some(mask), shape, radius)
            }
        };
        self.dev.base_cache_valid = false;
        if result.is_ok() {
            self.dev.add_dirty(r);
        }
        result
    }

    fn show(&mut self, rect: Rectangle) -> io::Result<()> {
        if self.dev.offscreen {
            self.dev.dirty = true;
            return Ok(());
        }
        if let Some(old) = self.dev.cursor_rect {
            self.dev.add_dirty(old);
        }
        let dirty = self.dev.frame_dirty.take().and_then(|d| d.intersect(rect));
        let Some(d) = dirty else { return Ok(()) };
        if d.is_empty() {
            return Ok(());
        }
        let DeviceSurface { retained, .. } = &mut *self.dev;
        self.display.draw_screen(d, retained, None, d.min)
    }

    fn pointer(&mut self, at: Point, image: &Image) -> io::Result<()> {
        if self.dev.offscreen {
            return Ok(());
        }
        if self.dev.cursor.as_ref().is_none_or(|(cached, ..)| cached.pixels != image.pixels) {
            let (img, mask) = alloc_cursor_images(self.display, image)?;
            self.dev.cursor = Some((image.clone(), img, mask));
        }
        let Some((_, img, mask)) = &self.dev.cursor else { return Ok(()) };
        let r = cursor_rect(at, image, self.display.screen_rect());
        if r.is_empty() {
            self.dev.cursor_rect = None;
            return Ok(());
        }
        self.dev.cursor_rect = Some(r);
        self.display.draw_screen(r, img, Some(mask), Point::new(r.min.x - at.x, r.min.y - at.y))
    }

    fn flush(&mut self) -> io::Result<()> {
        self.display.flush()
    }
}
fn alloc_cursor_images<T: DrawTransport>(
    display: &mut Display<T>,
    pointer: &Image,
) -> io::Result<(r9_draw::Image, r9_draw::Image)> {
    let rect = Rectangle::from_coords(0, 0, pointer.width as i32, pointer.height as i32);
    let mut img = display.alloc_image(rect, RGBA32, false, Color::TRANSPARENT)?;
    let mut mask = display.alloc_image(rect, RGBA32, false, Color::TRANSPARENT)?;
    let img_wire: Vec<u8> = pointer.pixels.iter().flat_map(|&p| premultiply(p)).collect();
    let mask_wire: Vec<u8> =
        pointer.pixels.iter().flat_map(|p| if p.a == 0 { [0; 4] } else { [255; 4] }).collect();
    img.load_rgba(rect, &img_wire)?;
    mask.load_rgba(rect, &mask_wire)?;
    Ok((img, mask))
}

/// One descriptor read by one thread and written by others (no `try_clone`).
#[derive(Clone)]
pub struct SharedFile(pub Arc<File>);

impl Read for SharedFile {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        (&*self.0).read(buf)
    }
}

impl Write for SharedFile {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        (&*self.0).write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        (&*self.0).flush()
    }
}

/// Harvey's `filsysinit` user: `/dev/user`, or a stand-in when it cannot be read.
pub fn srv_user(read: impl FnOnce() -> io::Result<Vec<u8>>) -> String {
    let user = read().map(|bytes| String::from_utf8_lossy(&bytes).trim().to_string()).unwrap_or_default();
    if user.is_empty() || user.contains('/') { "none".into() } else { user }
}

/// Harvey's `srvpipe`: `rio.<user>.<pid>` under `/srv`, which `$wsys` names.
pub fn srv_name(user: &str, pid: u32) -> String {
    format!("rio.{user}.{pid}")
}

/// `/dev/screen`'s reader asks the main loop, which owns the frame, for a copy.
fn screen_source(tx: mpsc::Sender<InputEvent>) -> crate::windev::ScreenSource {
    let tx = Mutex::new(tx);
    Arc::new(move || {
        let (reply, answer) = mpsc::channel();
        tx.lock().unwrap_or_else(|e| e.into_inner()).send(InputEvent::Screen(reply)).ok()?;
        answer.recv_timeout(Duration::from_secs(5)).ok()
    })
}

/// Harvey's single window-system service: one pipe and one `/srv` posting serve
/// every window, each attached by its id, so a window costs no descriptor here.
#[cfg(target_os = "r9")]
fn spawn_window_server(devs: WinDevRegistry, tx: mpsc::Sender<InputEvent>) -> Option<(File, String)> {
    use std::os::fd::{AsFd, OwnedFd};
    use std::os::r9::post_service;

    let (server_end, client_end) = io::pipe().ok()?;
    let srv = SharedFile(Arc::new(File::from(OwnedFd::from(server_end))));
    let user = srv_user(|| std::fs::read("/dev/user"));
    let srv_name = srv_name(&user, std::process::id());
    let posting = post_service(&srv_name, client_end.as_fd()).ok()?;
    devs.set_screen_source(screen_source(tx.clone()));
    drop(client_end);
    std::thread::Builder::new()
        .name("rio-dev".into())
        .spawn(move || {
            let _ = serve_windows(srv.clone(), srv, devs, move |notice| {
                let _ = tx.send(InputEvent::WinNotice(notice));
            });
        })
        .ok()?;
    Some((posting, format!("/srv/{srv_name}")))
}

#[cfg(not(target_os = "r9"))]
fn spawn_window_server(_devs: WinDevRegistry, _tx: mpsc::Sender<InputEvent>) -> Option<(File, String)> {
    let _ = serve_windows::<io::Empty, io::Sink, fn(WinDevNotice)>;
    let _ = screen_source;
    None
}

fn keyboard_loop(tx: &mpsc::Sender<InputEvent>) -> io::Result<()> {
    let mut keyboard = Keyboardctl::open()?;
    eprintln!("rio: keyboard thread ready");
    loop {
        let rune = keyboard.read_rune()?;
        eprintln!("rio: keyboard rune {rune:?}");
        if tx.send(InputEvent::Rune(rune)).is_err() {
            return Ok(());
        }
    }
}

/// Stamp each sample with its monotonic arrival time; the legacy `msec` is never used for timing.
fn mouse_loop(
    mousex: io::Result<File>,
    tx: &mpsc::Sender<InputEvent>,
    clock: Instant,
) -> io::Result<()> {
    let mut source = PointerSource::from_open(mousex, Mousectl::open)?;
    loop {
        let sample = source.read()?;
        if tx.send(InputEvent::Pointer { sample, at: elapsed_ms(clock) }).is_err() {
            return Ok(());
        }
    }
}

fn cursor_rect(pt: Point, image: &Image, screen: Rectangle) -> Rectangle {
    let x0 = pt.x.clamp(screen.min.x, screen.max.x);
    let y0 = pt.y.clamp(screen.min.y, screen.max.y);
    let x1 = (pt.x + image.width as i32).clamp(screen.min.x, screen.max.x);
    let y1 = (pt.y + image.height as i32).clamp(screen.min.y, screen.max.y);
    Rectangle::from_coords(x0, y0, x1, y1)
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
    fn transcript_expands_tabs_and_reports_trimmed_lines() {
        let mut transcript = Transcript::default();
        assert_eq!(transcript.push("abcdef\nxy\tz"), 0);
        assert_eq!(transcript.lines().collect::<Vec<_>>(), ["abcdef"]);
        assert_eq!(transcript.partial(), "xy      z");
        let many = "x\n".repeat(MAX_TRANSCRIPT_LINES + 3);
        assert_eq!(transcript.push(&many), 4);
    }

    #[test]
    fn pasted_lines_submit_in_order_and_clamp_long_input() {
        let mut term = TermWindow::default();
        term.transcript.push("term% ");
        assert_eq!(term.set_input("ls\nps\nda", 8), "ls\nps\n");
        assert_eq!((term.editor.text(), term.editor.cursor()), ("da", 2));
        let long = "y".repeat(MAX_INPUT_CHARS + 10);
        term.set_input(&format!("{long}\nok"), 0);
        assert_eq!(term.editor.text(), "ok");
        assert!(term.transcript.lines().any(|l| l.len() == MAX_INPUT_CHARS));
    }

    #[test]
    fn starts_frameless_windowed_and_spawns_via_button3_menu_sweep() {
        let screen = Rectangle::from_coords(0, 0, 1024, 768);
        let (mut desktop, first) = WindowedDesktop::new(screen);
        assert_eq!(desktop.wm.windows().len(), 1);
        let rect = desktop.wm.window(first).unwrap().rect;
        assert!(rect.dx() < screen.dx() && rect.dy() < screen.dy());
        assert_eq!(window_inner_rect(rect).min.y, rect.min.y + 4);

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

        // The shell's exit, not the typed command, closes the window.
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

    #[test]
    fn gui_pieces_are_clipped_by_windows_and_menus_above() {
        let screen = Rectangle::from_coords(0, 0, 400, 300);
        let (mut desk, gui) = WindowedDesktop::new(screen);
        desk.terms.get_mut(&gui).unwrap().gui_active = true;
        let publish = desk.geometry(gui).and_then(|g| g.publish()).unwrap();
        assert_eq!(gui_pieces(&desk), vec![(gui, publish)]);
        let top = desk.alloc_term_window(Some(Rectangle::from_coords(200, 150, 400, 300)));
        let covered: i64 = gui_pieces(&desk).iter().map(|(_, r)| i64::from(r.dx()) * i64::from(r.dy())).sum();
        let top_rect = desk.wm.window(top).unwrap().rect;
        let overlap = publish.intersect(top_rect).unwrap();
        assert_eq!(
            covered,
            i64::from(publish.dx()) * i64::from(publish.dy()) - i64::from(overlap.dx()) * i64::from(overlap.dy())
        );
        assert!(gui_pieces(&desk).iter().all(|(_, r)| r.intersect(top_rect).is_none()));
        desk.handle_mouse(mouse_at(60, 60, BUTTON_3));
        let menu = desk.menu.as_ref().unwrap().rect();
        assert!(gui_pieces(&desk).iter().all(|(_, r)| r.intersect(menu).is_none()));
    }

    #[test]
    fn transcript_parses_sgr_into_styled_spans() {
        let mut transcript = Transcript::default();
        transcript.push("plain\x1b[38;2;1;2;3;48;5;196;1;2;3;4;7mHi\x1b[22;23;24;27;39;49m!\n");
        let row = transcript.styled_line(0).expect("completed row");
        assert_eq!(row.text, "plainHi!");
        assert_eq!(row.spans.len(), 3);
        assert_eq!(row.spans[0].style, TextStyle::default());
        assert_eq!(&row.text[row.spans[0].start..row.spans[0].end], "plain");
        let styled = row.spans[1];
        assert_eq!(&row.text[styled.start..styled.end], "Hi");
        assert_eq!(styled.style.fg, Some(StyleColor::Rgb(1, 2, 3)));
        assert_eq!(styled.style.bg, Some(StyleColor::Indexed(196)));
        assert!(
            styled.style.bold
                && styled.style.dim
                && styled.style.italic
                && styled.style.underline
                && styled.style.reverse
        );
        let reset = row.spans[2];
        assert_eq!(&row.text[reset.start..reset.end], "!");
        assert_eq!(reset.style, TextStyle::default());

        let mut plain = Transcript::default();
        plain.push("hello\n");
        let row = plain.styled_line(0).unwrap();
        assert_eq!(row.spans.len(), 1);
        assert!(row.is_plain());

        let mut colon = Transcript::default();
        colon.push("\x1b[38:2::10:20:30;48:5:21;3mX\x1b[23;39;49mY");
        let row = colon.styled_partial();
        assert_eq!(row.text, "XY");
        assert_eq!(row.spans[0].style.fg, Some(StyleColor::Rgb(10, 20, 30)));
        assert_eq!(row.spans[0].style.bg, Some(StyleColor::Indexed(21)));
        assert!(row.spans[0].style.italic);
        assert_eq!(row.spans[1].style, TextStyle::default());

        let mut split = Transcript::default();
        split.push("\x1b[38;2;1;");
        split.push("2;3mR\x1b[48:5:196mB");
        let row = split.styled_partial();
        assert_eq!(row.text, "RB");
        assert_eq!(row.spans[0].style.fg, Some(StyleColor::Rgb(1, 2, 3)));
        assert_eq!(row.spans[0].style.bg, None);
        assert_eq!(row.spans[1].style.bg, Some(StyleColor::Indexed(196)));
    }

    #[test]
    fn drain_input_events_coalesces_pure_motion_and_preserves_transitions() {
        let (tx, rx) = mpsc::channel();
        let sample = |x: i32, buttons: i32, mods: Option<u8>| PointerSample {
            event: MouseEvent { xy: Point::new(x, 10), buttons, msec: x as u32, resized: false },
            modifiers: mods,
            reset: None,
            seq: None,
        };
        tx.send(InputEvent::Pointer { sample: sample(1, 1, Some(0)), at: 1 }).unwrap();
        tx.send(InputEvent::Pointer { sample: sample(2, 1, Some(0)), at: 2 }).unwrap();
        tx.send(InputEvent::Pointer { sample: sample(3, 1, Some(0)), at: 3 }).unwrap();
        tx.send(InputEvent::Pointer { sample: sample(4, 3, Some(0)), at: 4 }).unwrap();
        tx.send(InputEvent::Pointer { sample: sample(5, 3, Some(0)), at: 5 }).unwrap();
        tx.send(InputEvent::Pointer { sample: sample(6, 3, Some(4)), at: 6 }).unwrap();
        tx.send(InputEvent::Pointer { sample: sample(7, 3 | 8, Some(4)), at: 7 }).unwrap();
        tx.send(InputEvent::Pointer { sample: sample(8, 3, Some(4)), at: 8 }).unwrap();
        tx.send(InputEvent::Rune('a')).unwrap();
        tx.send(InputEvent::Pointer { sample: sample(9, 3, Some(4)), at: 9 }).unwrap();
        tx.send(InputEvent::Pointer { sample: sample(10, 3, Some(4)), at: 10 }).unwrap();
        drop(tx);
        let mut last_pointer = None;
        let batch = drain_input_events(&rx, None, &mut last_pointer);
        let pointer_events: Vec<(i32, i32, Option<u8>, u64)> = batch
            .iter()
            .filter_map(|event| match event {
                InputEvent::Pointer { sample, at } => {
                    Some((sample.event.xy.x, sample.event.buttons, sample.modifiers, *at))
                }
                _ => None,
            })
            .collect();
        assert_eq!(
            pointer_events,
            vec![
                (1, 1, Some(0), 1),
                (3, 1, Some(0), 3),
                (4, 3, Some(0), 4),
                (5, 3, Some(0), 5),
                (6, 3, Some(4), 6),
                (7, 3 | 8, Some(4), 7),
                (8, 3, Some(4), 8),
                (10, 3, Some(4), 10),
            ]
        );
        assert!(matches!(batch[7], InputEvent::Rune('a')));
        assert_eq!(last_pointer, Some((3, Some(4))));
    }

    #[test]
    fn styled_row_renders_truecolor_pixels() {
        let screen = Rectangle::from_coords(0, 0, 600, 400);
        let prepared = prepare_style(&ResolvedDesktop::default(), &StdFontSource);
        let (mut desk, id) = WindowedDesktop::with_style(screen, prepared.style);
        desk.apply_shell_output(id, "\x1b[?25l\x1b[38;2;255;16;32;48;2;1;2;3mX");
        let (layout, _) = desk.console_view(id).expect("console view");
        let mut renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
        let mut frame = Image::new(1, 1);
        renderer.render(&mut frame, &desk);
        let origin = layout.origin;
        assert_eq!(
            frame.pixel((origin.x + layout.cell_width - 1) as u32, origin.y as u32),
            Px::new(1, 2, 3)
        );
        let mut saw_fg = false;
        for y in origin.y..origin.y + layout.glyph_height {
            for x in origin.x..origin.x + layout.cell_width {
                if frame.pixel(x as u32, y as u32) == Px::new(255, 16, 32) {
                    saw_fg = true;
                }
            }
        }
        assert!(saw_fg, "expected truecolor foreground glyph pixel");
    }

    #[test]
    fn raw_mode_csi_line_redraws() {
        let mut term = TermWindow { cons_raw: true, ..TermWindow::default() };
        term.output("\x1b[?25lterm% abc");
        assert_eq!(term.transcript.partial(), "term% abc");
        assert!(!term.transcript.cursor_visible());
        term.output("\r\x1b[Kterm% % ");
        assert_eq!(term.transcript.partial(), "term% % ");

        let mut transcript = Transcript::default();
        transcript.push_raw("abc");
        assert_eq!(transcript.cursor_col(), 3);
        transcript.push_raw("\x1b[2D");
        assert_eq!(transcript.cursor_col(), 1);
        transcript.push_raw("\x1b[1C");
        assert_eq!(transcript.cursor_col(), 2);
        transcript.push_raw("X");
        assert_eq!(transcript.partial(), "abX");
        transcript.push_raw("\r");
        assert_eq!(transcript.cursor_col(), 0);
        transcript.push_raw("Z");
        assert_eq!(transcript.partial(), "ZbX");
        transcript.push_raw("\x1b[K");
        assert_eq!(transcript.partial(), "Z");
        transcript.push_raw("12\x1b[2G");
        assert_eq!(transcript.cursor_col(), 1);
        transcript.push_raw("Q");
        assert_eq!(transcript.partial(), "ZQ2");
        transcript.push_raw("\x1b[1K");
        assert!(transcript.partial().chars().all(|ch| ch == ' '));
        transcript.push_raw("\x1b[2K");
        assert_eq!(transcript.partial(), "");

        let mut lines = Transcript::default();
        lines.push_raw("line1\nline2\nprompt");
        assert_eq!(lines.styled_line(0).unwrap().text, "line1");
        assert_eq!(lines.styled_line(1).unwrap().text, "line2");
        assert_eq!(lines.partial(), "prompt");
        assert_eq!(lines.cursor_row(), 0);
        lines.push_raw("\x1b[2A");
        assert_eq!(lines.cursor_row(), 2);
        lines.push_raw("\x1b[1B");
        assert_eq!(lines.cursor_row(), 1);
        lines.push_raw("\x1b[3G");
        lines.push_raw("X");
        assert_eq!(lines.styled_line(1).unwrap().text, "liXe2");
        assert_eq!(lines.styled_line(0).unwrap().text, "line1");
        assert_eq!(lines.partial(), "prompt");
        lines.push_raw("\x1b[J");
        assert_eq!(lines.styled_line(1).unwrap().text, "liX");
        assert_eq!(lines.partial(), "");
        assert_eq!(lines.styled_line(0).unwrap().text, "line1");
        lines.push_raw("\x1b[9B");
        assert_eq!(lines.cursor_row(), 0);
        assert!(lines.cursor_visible());
        lines.push_raw("\x1b[?25l");
        assert!(!lines.cursor_visible());
        lines.push_raw("\x1b[?25h");
        assert!(lines.cursor_visible());
    }

    #[test]
    fn raw_mode_paste_is_bracketed_and_b1_selection_still_works() {
        let screen = Rectangle::from_coords(0, 0, 800, 600);
        let (mut desk, id) = WindowedDesktop::new(screen);
        desk.apply_shell_output(id, "term% ");
        desk.terms.get_mut(&id).unwrap().cons_raw = true;
        *desk.snarf.lock().unwrap() = b"hello\nworld".to_vec();
        let (layout, _) = desk.console_view(id).expect("console");
        let origin = layout.origin;
        let start = Point::new(origin.x + 2, origin.y + 2);
        let end = Point::new(origin.x + 4 * layout.cell_width + 2, origin.y + 2);
        desk.handle_logical(&LogicalSample { x: start.x, y: start.y, buttons: 1, wheel: None }, 1);
        desk.handle_logical(&LogicalSample { x: end.x, y: end.y, buttons: 1, wheel: None }, 2);
        desk.handle_logical(&LogicalSample { x: end.x, y: end.y, buttons: 0, wheel: None }, 3);
        let term = desk.terms.get(&id).unwrap();
        assert_eq!(term.shell.selected_text(term).as_deref(), Some("term"));
        desk.terms.get_mut(&id).unwrap().shell.set_selection(None);

        let _ = desk.handle_logical(&LogicalSample { x: end.x, y: end.y, buttons: 1, wheel: None }, 4);
        let (actions, dirty) =
            desk.handle_logical(&LogicalSample { x: end.x, y: end.y, buttons: 1 | 4, wheel: None }, 5);
        assert!(dirty);
        assert_eq!(
            actions,
            vec![DesktopAction::SendInput {
                win_id: id,
                data: "\x1b[200~hello\nworld\x1b[201~".into()
            }]
        );
        assert_eq!(desk.terms[&id].editor.text(), "");
    }

    #[test]
    fn shell_env_sets_truecolor_only_when_enabled() {
        let mut color = Command::new("rc");
        apply_shell_env(&mut color, true);
        let envs: Vec<(String, Option<String>)> = color
            .get_envs()
            .map(|(key, value)| {
                (
                    key.to_string_lossy().into_owned(),
                    value.map(|v| v.to_string_lossy().into_owned()),
                )
            })
            .collect();
        assert!(envs.contains(&("TERM".into(), Some("r9-rio".into()))));
        assert!(envs.contains(&("COLORTERM".into(), Some("truecolor".into()))));

        let mut plain = Command::new("rc");
        apply_shell_env(&mut plain, false);
        assert_eq!(plain.get_envs().count(), 0);
    }

    fn startup_window(
        command: &str,
        x: GeometryValue,
        y: GeometryValue,
        width: GeometryValue,
        height: GeometryValue,
        label: Option<&str>,
        workspace: i64,
    ) -> StartupWindow {
        StartupWindow {
            command: command.into(),
            x,
            y,
            width,
            height,
            label: label.map(str::to_owned),
            workspace,
        }
    }

    fn gtext(text: &str) -> GeometryValue {
        GeometryValue::Text(text.into())
    }

    fn gpx(n: i64) -> GeometryValue {
        GeometryValue::Px(n)
    }

    fn resolve(
        screen: Rectangle,
        x: GeometryValue,
        y: GeometryValue,
        width: GeometryValue,
        height: GeometryValue,
    ) -> Rectangle {
        resolve_startup_rect(
            screen,
            &startup_window("rc", x, y, width, height, None, 0),
        )
    }

    #[test]
    fn startup_resolution_matches_contract_on_common_screens() {
        let s = Rectangle::from_coords(0, 0, 1024, 768);
        let cases = [
            (
                gtext("left+10"),
                gtext("top+20"),
                gtext("50%"),
                gtext("50%"),
                Rectangle::from_coords(10, 20, 522, 404),
            ),
            (
                gtext("center"),
                gtext("middle"),
                gpx(512),
                gpx(384),
                Rectangle::from_coords(256, 192, 768, 576),
            ),
            (
                gtext("right"),
                gtext("bottom"),
                gpx(512),
                gpx(384),
                Rectangle::from_coords(512, 384, 1024, 768),
            ),
            (
                gtext("center+10"),
                gtext("bottom-10"),
                gpx(512),
                gpx(384),
                Rectangle::from_coords(266, 374, 778, 758),
            ),
            (
                gtext("left"),
                gtext("top"),
                gtext("full+100"),
                gtext("full-100"),
                Rectangle::from_coords(0, 0, 1024, 668),
            ),
            (
                gtext("100%"),
                gtext("100%"),
                gtext("50%"),
                gtext("50%"),
                Rectangle::from_coords(512, 384, 1024, 768),
            ),
            (
                gtext("left-500"),
                gtext("top-500"),
                gpx(100),
                gpx(100),
                Rectangle::from_coords(0, 0, 100, 100),
            ),
            (
                gtext("right+500"),
                gtext("bottom+500"),
                gpx(100),
                gpx(100),
                Rectangle::from_coords(924, 668, 1024, 768),
            ),
            (
                gtext("left"),
                gtext("top"),
                gpx(2000),
                gpx(2000),
                Rectangle::from_coords(0, 0, 1024, 768),
            ),
            (
                gtext("right"),
                gtext("bottom"),
                gpx(0),
                gpx(-5),
                Rectangle::from_coords(1023, 767, 1024, 768),
            ),
            (
                gtext("50%"),
                gtext("25%"),
                gtext("1%"),
                gtext("1%"),
                Rectangle::from_coords(512, 192, 522, 199),
            ),
        ];
        for (i, (x, y, w, h, expected)) in cases.into_iter().enumerate() {
            assert_eq!(resolve(s, x, y, w, h), expected, "1024x768 case {i}");
        }

        let s = Rectangle::from_coords(0, 0, 1920, 1080);
        assert_eq!(
            resolve(s, gtext("center+1"), gtext("middle-2"), gtext("50%"), gtext("50%")),
            Rectangle::from_coords(481, 268, 1441, 808)
        );
        assert_eq!(
            resolve(s, gtext("right-3"), gtext("bottom-4"), gtext("50%"), gtext("50%")),
            Rectangle::from_coords(957, 536, 1917, 1076)
        );
        assert_eq!(
            resolve(s, gtext("left"), gtext("top"), gtext("full-100"), gtext("full+100")),
            Rectangle::from_coords(0, 0, 1820, 1080)
        );
        assert_eq!(
            resolve(s, gtext("25%"), gtext("75%"), gtext("33%"), gtext("1%")),
            Rectangle::from_coords(480, 810, 1113, 820)
        );
        assert_eq!(
            resolve(s, gtext("right+16384"), gtext("bottom+16384"), gtext("50%"), gtext("50%")),
            Rectangle::from_coords(960, 540, 1920, 1080)
        );

        let s = Rectangle::from_coords(0, 0, 3840, 2160);
        assert_eq!(
            resolve(s, gtext("center"), gtext("middle"), gtext("50%"), gtext("50%")),
            Rectangle::from_coords(960, 540, 2880, 1620)
        );
        assert_eq!(
            resolve(s, gtext("right"), gtext("bottom"), gtext("50%"), gtext("50%")),
            Rectangle::from_coords(1920, 1080, 3840, 2160)
        );
        assert_eq!(
            resolve(s, gtext("25%"), gtext("75%"), gtext("33%"), gtext("1%")),
            Rectangle::from_coords(960, 1620, 2227, 1641)
        );
        assert_eq!(
            resolve(s, gtext("center+100"), gtext("middle-100"), gtext("full+16384"), gtext("full-100")),
            Rectangle::from_coords(0, 0, 3840, 2060)
        );
        assert_eq!(
            resolve(s, gtext("left"), gtext("top"), gtext("full-100"), gtext("full-100")),
            Rectangle::from_coords(0, 0, 3740, 2060)
        );
        assert_eq!(
            resolve(s, gtext("left"), gtext("top"), gtext("full-16384"), gtext("50%")),
            Rectangle::from_coords(0, 0, 1, 1080)
        );
    }

    #[test]
    fn startup_resolution_clamps_to_nonzero_screen_and_edges() {
        let s = Rectangle::from_coords(100, 50, 1124, 818);
        assert_eq!(
            resolve(s, gtext("left+10"), gtext("top+20"), gtext("50%"), gtext("50%")),
            Rectangle::from_coords(110, 70, 622, 454)
        );
        assert_eq!(
            resolve(s, gtext("center"), gtext("middle"), gpx(512), gpx(384)),
            Rectangle::from_coords(356, 242, 868, 626)
        );
        assert_eq!(
            resolve(s, gtext("right"), gtext("bottom"), gpx(512), gpx(384)),
            Rectangle::from_coords(612, 434, 1124, 818)
        );
        assert_eq!(
            resolve(s, gtext("50%"), gtext("50%"), gpx(512), gpx(384)),
            Rectangle::from_coords(612, 434, 1124, 818)
        );
        assert_eq!(
            resolve(s, gpx(-500), gpx(5000), gpx(512), gpx(384)),
            Rectangle::from_coords(100, 434, 612, 818)
        );
        assert_eq!(
            resolve(s, gtext("left-16384"), gtext("bottom+16384"), gpx(0), gpx(1)),
            Rectangle::from_coords(100, 817, 101, 818)
        );
        assert_eq!(
            resolve(s, gtext("right+16384"), gtext("middle+16384"), gpx(512), gpx(384)),
            Rectangle::from_coords(612, 434, 1124, 818)
        );
    }

    #[test]
    fn startup_launch_spawns_in_order_ignores_autolaunch_and_uses_workspaces() {
        let screen = Rectangle::from_coords(0, 0, 1024, 768);
        let plan = LaunchPlan {
            workspaces: 4,
            autolaunch: vec!["ignored".into()],
            startup_windows: vec![
                startup_window(
                    "rc",
                    gtext("left+0"),
                    gtext("top+0"),
                    gpx(512),
                    gpx(384),
                    Some("term"),
                    0,
                ),
                startup_window(
                    "acme -a b",
                    gtext("center"),
                    gtext("middle"),
                    gtext("50%"),
                    gtext("full-100"),
                    None,
                    2,
                ),
                startup_window(
                    "rc",
                    gtext("right"),
                    gtext("bottom"),
                    gtext("full"),
                    gpx(200),
                    Some("extra"),
                    6,
                ),
            ],
        };
        let (mut desk, initial) = WindowedDesktop::for_launch(screen, DesktopStyle::classic(), &plan);
        assert!(initial.is_none());
        assert!(desk.wm.windows().is_empty());
        assert!(!desk.wm.vdesk.has_slot(2));
        let actions = desk.apply_launch(&plan);
        assert_eq!(desk.wm.windows().len(), 3);
        assert_eq!(actions.len(), 4);
        let ids: Vec<WinId> = desk.wm.windows().keys().copied().collect();
        assert_eq!(ids.len(), 3);
        match &actions[0] {
            DesktopAction::SpawnShell { win_id, rect } => {
                assert_eq!(*win_id, ids[0]);
                assert_eq!(*rect, Rectangle::from_coords(0, 0, 512, 384));
            }
            other => panic!("{other:?}"),
        }
        match &actions[1] {
            DesktopAction::SpawnShell { win_id, rect } => {
                assert_eq!(*win_id, ids[1]);
                assert_eq!(*rect, Rectangle::from_coords(256, 50, 768, 718));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(
            actions[2],
            DesktopAction::SendInput { win_id: ids[1], data: "acme -a b\n".into() }
        );
        match &actions[3] {
            DesktopAction::SpawnShell { win_id, rect } => {
                assert_eq!(*win_id, ids[2]);
                assert_eq!(*rect, Rectangle::from_coords(0, 568, 1024, 768));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(desk.wm.window(ids[0]).unwrap().label, "term");
        assert_eq!(desk.wm.window(ids[1]).unwrap().label, format!("rc {}", ids[1]));
        assert_eq!(desk.wm.window(ids[2]).unwrap().label, "extra");
        assert_eq!(desk.wm.window(ids[0]).unwrap().vdesk_id, 1);
        assert_eq!(desk.wm.window(ids[1]).unwrap().vdesk_id, 2);
        assert_eq!(desk.wm.window(ids[2]).unwrap().vdesk_id, 6);
        assert!(desk.wm.vdesk.has_slot(4));
        assert!(desk.wm.vdesk.has_slot(6));
        assert!(!desk.wm.vdesk.has_slot(7));
        assert!(actions.iter().all(|action| match action {
            DesktopAction::SendInput { data, .. } => data != "ignored\n",
            _ => true,
        }));
    }

    #[test]
    fn startup_plan_from_with_style_removes_only_the_pristine_initial_window() {
        let screen = Rectangle::from_coords(0, 0, 1024, 768);
        let plan = LaunchPlan {
            workspaces: 1,
            autolaunch: vec!["acme".into()],
            startup_windows: vec![startup_window(
                "rc",
                gtext("left"),
                gtext("top"),
                gtext("50%"),
                gtext("50%"),
                Some("only"),
                0,
            )],
        };
        let (mut desk, initial) = WindowedDesktop::with_style(screen, DesktopStyle::classic());
        assert_eq!(desk.wm.windows().len(), 1);
        assert!(desk.wm.window(initial).is_some());
        let actions = desk.apply_launch(&plan);
        assert_eq!(desk.wm.windows().len(), 1);
        assert_eq!(actions.len(), 1);
        let window = desk.wm.windows().values().next().unwrap();
        assert_eq!(window.label, "only");
        assert_eq!(window.rect, Rectangle::from_coords(0, 0, 512, 384));
        assert!(matches!(actions[0], DesktopAction::SpawnShell { .. }));
    }

    #[test]
    fn legacy_launch_path_stays_unchanged() {
        let screen = Rectangle::from_coords(0, 0, 1024, 768);
        let plan = LaunchPlan {
            workspaces: 3,
            autolaunch: vec!["acme".into(), "stats".into()],
            startup_windows: vec![],
        };
        let (mut desk, first) = WindowedDesktop::with_style(screen, DesktopStyle::classic());
        assert_eq!(desk.wm.windows().len(), 1);
        let initial_rect = desk.wm.window(first).unwrap().rect;
        assert_eq!(desk.wm.window(first).unwrap().label, format!("rc {first}"));
        let actions = desk.apply_launch(&plan);
        assert_eq!(desk.wm.windows().len(), 3);
        assert_eq!(actions.len(), 4);
        let ids: Vec<WinId> = desk.wm.windows().keys().copied().collect();
        assert!(ids.contains(&first));
        assert_eq!(desk.wm.window(first).unwrap().rect, initial_rect);
        let spawned: Vec<WinId> = actions
            .iter()
            .filter_map(|action| match action {
                DesktopAction::SpawnShell { win_id, .. } => Some(*win_id),
                _ => None,
            })
            .collect();
        assert_eq!(spawned.len(), 2);
        assert!(spawned.iter().all(|id| *id != first));
        assert_eq!(
            actions[1],
            DesktopAction::SendInput { win_id: spawned[0], data: "acme\n".into() }
        );
        assert_eq!(
            actions[3],
            DesktopAction::SendInput { win_id: spawned[1], data: "stats\n".into() }
        );
        assert!(desk.wm.vdesk.has_slot(3));
        assert!(!desk.wm.vdesk.has_slot(4));
    }

    #[test]
    fn p5_software_layout_and_prepaint_expose_geometry_holes_and_hitboxes() {
        let screen = Rectangle::from_coords(0, 0, 640, 480);
        let prepared = prepare_style(&ResolvedDesktop::default(), &StdFontSource);
        let (mut desk, shell) = WindowedDesktop::with_style(screen, prepared.style);
        desk.wm.set_geometry(shell, Rectangle::from_coords(40, 40, 360, 300));
        let gui = desk.alloc_term_window(Some(Rectangle::from_coords(120, 110, 440, 360)));
        desk.terms.get_mut(&gui).unwrap().gui_active = true;
        desk.apply_shell_output(shell, "term% phases\n");
        desk.handle_mouse(mouse_at(600, 430, BUTTON_3));
        assert!(desk.menu.is_some());
        let menu = desk.menu.as_ref().unwrap().rect();
        let mut renderer = SceneRenderer::new(FsAssets, prepared.font, &desk.style.theme);
        let mut surface = SoftSurface::new(screen);
        let publish = desk.geometry(gui).and_then(|g| g.publish()).unwrap();
        surface.set_gui(gui, publish, Image::filled(publish.dx() as u32, publish.dy() as u32, Px::WHITE));
        let mut presenter = FullScenePresenter::new(GuiMode::Composite);

        let layout = presenter
            .layout(&surface, &mut renderer, &desk, Point::new(10, 10))
            .expect("scheduled layout");
        let summary = presenter.layout_summary(&layout);
        assert_eq!(summary.0, screen);
        assert_eq!(summary.1, layout.windows.len());
        assert_eq!(summary.2, 1, "one live GUI hole");
        assert!(summary.3 >= 3, "shell, gui, menu hitboxes");
        assert_eq!(summary.4, Some(menu), "menu geometry retained in Layout");
        assert_eq!(summary.5, None);
        let shell_layout = layout.windows.iter().find(|w| w.id == shell).unwrap();
        assert_eq!(shell_layout.outer, desk.wm.window(shell).unwrap().rect);
        assert_eq!(shell_layout.focused, desk.wm.focused() == Some(shell));
        let hole = &layout.holes[0];
        assert_eq!((hole.id, hole.publish), (gui, publish));
        assert_eq!(hole.shape, desk.geometry(gui).unwrap().inner());
        assert_eq!(hole.radius, desk.geometry(gui).unwrap().inner_radius());

        let plan = presenter.prepaint(&mut renderer, &desk, &layout);
        assert_eq!(plan.screen, screen);
        assert!(plan.scene_due);
        assert_eq!(plan.pointer_origin, Point::new(10, 10));
        assert!(plan.hitboxes.iter().any(|h| h.id == shell));
        assert!(plan.hitboxes.iter().any(|h| h.id == gui));
        assert!(plan.hitboxes.iter().any(|h| h.id == MENU_HITBOX_ID));
        assert!(plan.hitboxes.iter().all(|h| screen.contains_rect(h.effective_clip)));
        assert!(plan.steps.iter().any(|step| matches!(step, SoftwareFrameStep::Gui { win, .. } if *win == gui)));

        presenter.paint(&mut surface, layout, plan).expect("complete plan paint");
        assert!(matches!(surface.log.first(), Some(SurfaceOp::Upload { rect, blend: false }) if *rect == screen));
        assert!(matches!(surface.log.last(), Some(SurfaceOp::Pointer(at)) if *at == Point::new(10, 10)));
    }

    #[test]
    fn loop_changes_request_frames_only_for_real_state_changes() {
        assert!(!LoopChanges::default().frame_requested(), "pure idle timeout requests nothing");
        assert!(LoopChanges { event: true, ..Default::default() }.frame_requested());
        assert!(LoopChanges { seat: true, ..Default::default() }.frame_requested());
        assert!(LoopChanges { dirty: true, ..Default::default() }.frame_requested());
        assert!(LoopChanges { retry_due: true, ..Default::default() }.frame_requested());
    }
}
