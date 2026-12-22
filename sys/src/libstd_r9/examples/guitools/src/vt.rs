//! A VT100/ANSI terminal emulator for `vt`: CSI/SGR parsing, a cell
//! grid, scrolling and an `r9-draw` renderer.

use crate::canvas::Draw;
use crate::pixel::{Image, Rgba};
use crate::theme::Theme;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub enum TermColor {
    #[default]
    Default,
    Indexed(u8),
    Rgb(u8, u8, u8),
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Cell {
    pub ch: char,
    pub fg: TermColor,
    pub bg: TermColor,
    pub bold: bool,
    pub dim: bool,
    pub italic: bool,
    pub underline: bool,
    pub reverse: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Self {
            ch: ' ',
            fg: TermColor::Default,
            bg: TermColor::Default,
            bold: false,
            dim: false,
            italic: false,
            underline: false,
            reverse: false,
        }
    }
}

pub struct Terminal {
    pub cols: usize,
    pub rows: usize,
    pub cells: Vec<Cell>,
    pub cursor_x: usize,
    pub cursor_y: usize,
    pub saved_cursor: (usize, usize),
    pub scroll_top: usize,
    pub scroll_bottom: usize,
    pub cursor_visible: bool,
    pub wrapped: bool,
    pub bell: u32,
    pub window_title: Option<String>,
    parser: vte::Parser,
    pen: Cell,
}

impl std::fmt::Debug for Terminal {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Terminal")
            .field("cols", &self.cols)
            .field("rows", &self.rows)
            .field("cursor", &(self.cursor_x, self.cursor_y))
            .field("window_title", &self.window_title)
            .finish_non_exhaustive()
    }
}

impl Clone for Terminal {
    /// A clone resumes in the ground state: an escape sequence that was
    /// half-fed stays with the original parser.
    fn clone(&self) -> Self {
        Self {
            cols: self.cols,
            rows: self.rows,
            cells: self.cells.clone(),
            cursor_x: self.cursor_x,
            cursor_y: self.cursor_y,
            saved_cursor: self.saved_cursor,
            scroll_top: self.scroll_top,
            scroll_bottom: self.scroll_bottom,
            cursor_visible: self.cursor_visible,
            wrapped: self.wrapped,
            bell: self.bell,
            window_title: self.window_title.clone(),
            parser: vte::Parser::new(),
            pen: self.pen,
        }
    }
}

impl Terminal {
    pub fn new(cols: usize, rows: usize) -> Self {
        let cols = cols.max(1);
        let rows = rows.max(1);
        Self {
            cols,
            rows,
            cells: vec![Cell::default(); cols * rows],
            cursor_x: 0,
            cursor_y: 0,
            saved_cursor: (0, 0),
            scroll_top: 0,
            scroll_bottom: rows - 1,
            cursor_visible: true,
            wrapped: false,
            bell: 0,
            window_title: None,
            parser: vte::Parser::new(),
            pen: Cell::default(),
        }
    }

    pub fn cell(&self, x: usize, y: usize) -> Cell {
        self.cells[y.min(self.rows - 1) * self.cols + x.min(self.cols - 1)]
    }

    fn set_cell(&mut self, x: usize, y: usize, ch: char) {
        if x < self.cols && y < self.rows {
            let mut cell = self.pen;
            cell.ch = ch;
            self.cells[y * self.cols + x] = cell;
        }
    }

    pub fn feed(&mut self, bytes: &[u8]) {
        let mut parser = std::mem::take(&mut self.parser);
        parser.advance(self, bytes);
        self.parser = parser;
    }

    pub fn feed_str(&mut self, text: &str) {
        self.feed(text.as_bytes());
    }

    fn put_char(&mut self, ch: char) {
        if self.wrapped {
            self.cursor_x = 0;
            self.line_feed();
            self.wrapped = false;
        }
        self.set_cell(self.cursor_x, self.cursor_y, ch);
        if self.cursor_x + 1 >= self.cols {
            self.wrapped = true;
        } else {
            self.cursor_x += 1;
        }
    }

    fn line_feed(&mut self) {
        self.wrapped = false;
        if self.cursor_y == self.scroll_bottom {
            self.scroll_up(1);
        } else if self.cursor_y + 1 < self.rows {
            self.cursor_y += 1;
        }
    }

    fn scroll_up(&mut self, count: usize) {
        let top = self.scroll_top;
        let bottom = self.scroll_bottom;
        if top >= bottom || bottom >= self.rows {
            return;
        }
        let height = bottom - top + 1;
        let count = count.min(height);
        for row in top..=bottom - count {
            for col in 0..self.cols {
                self.cells[row * self.cols + col] = self.cells[(row + count) * self.cols + col];
            }
        }
        for row in bottom + 1 - count..=bottom {
            for col in 0..self.cols {
                self.cells[row * self.cols + col] = Cell::default();
            }
        }
    }

    fn scroll_down(&mut self, count: usize) {
        let top = self.scroll_top;
        let bottom = self.scroll_bottom;
        if top >= bottom || bottom >= self.rows {
            return;
        }
        let height = bottom - top + 1;
        let count = count.min(height);
        for row in (top + count..=bottom).rev() {
            for col in 0..self.cols {
                self.cells[row * self.cols + col] = self.cells[(row - count) * self.cols + col];
            }
        }
        for row in top..top + count {
            for col in 0..self.cols {
                self.cells[row * self.cols + col] = Cell::default();
            }
        }
    }

    fn param(params: &[u16], index: usize, default: usize) -> usize {
        params
            .get(index)
            .copied()
            .filter(|value| *value != 0)
            .map_or(default, |value| value as usize)
    }

    fn dispatch(&mut self, action: char, params: &[u16], private: bool) {
        match action {
            'A' => self.cursor_y = self.cursor_y.saturating_sub(Self::param(params, 0, 1)),
            'B' => {
                self.cursor_y = (self.cursor_y + Self::param(params, 0, 1)).min(self.rows - 1);
            }
            'C' => {
                self.cursor_x = (self.cursor_x + Self::param(params, 0, 1)).min(self.cols - 1);
            }
            'D' => self.cursor_x = self.cursor_x.saturating_sub(Self::param(params, 0, 1)),
            'E' => {
                self.cursor_y = (self.cursor_y + Self::param(params, 0, 1)).min(self.rows - 1);
                self.cursor_x = 0;
            }
            'F' => {
                self.cursor_y = self.cursor_y.saturating_sub(Self::param(params, 0, 1));
                self.cursor_x = 0;
            }
            'G' | '`' => self.cursor_x = (Self::param(params, 0, 1) - 1).min(self.cols - 1),
            'd' => self.cursor_y = (Self::param(params, 0, 1) - 1).min(self.rows - 1),
            'H' | 'f' => {
                self.cursor_y = (Self::param(params, 0, 1) - 1).min(self.rows - 1);
                self.cursor_x = (Self::param(params, 1, 1) - 1).min(self.cols - 1);
            }
            'J' => self.erase_display(params.first().copied().unwrap_or(0)),
            'K' => self.erase_line(params.first().copied().unwrap_or(0)),
            'r' => {
                let top = Self::param(params, 0, 1) - 1;
                let bottom = Self::param(params, 1, self.rows).min(self.rows) - 1;
                if top < bottom {
                    self.scroll_top = top;
                    self.scroll_bottom = bottom;
                    self.cursor_x = 0;
                    self.cursor_y = top;
                }
            }
            'L' => self.scroll_down(Self::param(params, 0, 1)),
            'M' => self.scroll_up(Self::param(params, 0, 1)),
            'P' => self.delete_chars(Self::param(params, 0, 1)),
            '@' => self.insert_chars(Self::param(params, 0, 1)),
            'X' => self.erase_chars(Self::param(params, 0, 1)),
            's' => self.saved_cursor = (self.cursor_x, self.cursor_y),
            'u' => {
                self.cursor_x = self.saved_cursor.0;
                self.cursor_y = self.saved_cursor.1;
            }
            'h' | 'l' => {
                if private && params.first() == Some(&25) {
                    self.cursor_visible = action == 'h';
                }
            }
            _ => {}
        }
    }

    fn erase_display(&mut self, mode: u16) {
        match mode {
            0 => {
                for x in self.cursor_x..self.cols {
                    self.cells[self.cursor_y * self.cols + x] = Cell::default();
                }
                for y in self.cursor_y + 1..self.rows {
                    for x in 0..self.cols {
                        self.cells[y * self.cols + x] = Cell::default();
                    }
                }
            }
            1 => {
                for y in 0..self.cursor_y {
                    for x in 0..self.cols {
                        self.cells[y * self.cols + x] = Cell::default();
                    }
                }
                for x in 0..=self.cursor_x.min(self.cols - 1) {
                    self.cells[self.cursor_y * self.cols + x] = Cell::default();
                }
            }
            _ => self.cells.fill(Cell::default()),
        }
    }

    fn erase_line(&mut self, mode: u16) {
        let base = self.cursor_y * self.cols;
        match mode {
            0 => {
                for x in self.cursor_x..self.cols {
                    self.cells[base + x] = Cell::default();
                }
            }
            1 => {
                for x in 0..=self.cursor_x.min(self.cols - 1) {
                    self.cells[base + x] = Cell::default();
                }
            }
            _ => {
                for x in 0..self.cols {
                    self.cells[base + x] = Cell::default();
                }
            }
        }
    }

    fn delete_chars(&mut self, count: usize) {
        let base = self.cursor_y * self.cols;
        for x in self.cursor_x..self.cols {
            let source = x + count;
            self.cells[base + x] =
                if source < self.cols { self.cells[base + source] } else { Cell::default() };
        }
    }

    fn insert_chars(&mut self, count: usize) {
        let base = self.cursor_y * self.cols;
        for x in (self.cursor_x..self.cols).rev() {
            let source = x.checked_sub(count);
            self.cells[base + x] = match source {
                Some(source) if source >= self.cursor_x => self.cells[base + source],
                _ => Cell::default(),
            };
        }
    }

    fn erase_chars(&mut self, count: usize) {
        let base = self.cursor_y * self.cols;
        for x in self.cursor_x..(self.cursor_x + count).min(self.cols) {
            self.cells[base + x] = Cell::default();
        }
    }

    fn sgr(&mut self, params: &vte::Params) {
        let groups: Vec<&[u16]> = params.iter().collect();
        if groups.is_empty() || (groups.len() == 1 && groups[0].first().copied().unwrap_or(0) == 0) {
            self.pen = Cell::default();
            return;
        }
        let mut i = 0;
        while i < groups.len() {
            let group = groups[i];
            if group.len() > 1 {
                self.sgr_colon(group);
                i += 1;
                continue;
            }
            let value = group.first().copied().unwrap_or(0);
            match value {
                38 | 48 => {
                    let fg = value == 38;
                    let Some(mode_group) = groups.get(i + 1) else { break };
                    if mode_group.len() > 1 {
                        // e.g. 38;5:196 or 38;2:10:20:30
                        let mut combined = vec![value];
                        combined.extend_from_slice(mode_group);
                        self.sgr_colon(&combined);
                        i += 2;
                        continue;
                    }
                    match mode_group.first().copied().unwrap_or(0) {
                        5 => {
                            let Some(n) = groups.get(i + 2).and_then(|g| g.first().copied()) else {
                                break;
                            };
                            if let Ok(n) = u8::try_from(n) {
                                let color = TermColor::Indexed(n);
                                if fg { self.pen.fg = color } else { self.pen.bg = color }
                            }
                            i += 3;
                        }
                        2 => {
                            let rgb = (|| {
                                let r = *groups.get(i + 2)?.first()?;
                                let g = *groups.get(i + 3)?.first()?;
                                let b = *groups.get(i + 4)?.first()?;
                                Some((
                                    u8::try_from(r).ok()?,
                                    u8::try_from(g).ok()?,
                                    u8::try_from(b).ok()?,
                                ))
                            })();
                            if let Some((r, g, b)) = rgb {
                                let color = TermColor::Rgb(r, g, b);
                                if fg { self.pen.fg = color } else { self.pen.bg = color }
                            }
                            i += 5;
                        }
                        _ => i += 2,
                    }
                }
                _ => {
                    self.sgr_value(value);
                    i += 1;
                }
            }
        }
    }

    fn sgr_colon(&mut self, sub: &[u16]) {
        let Some(&code) = sub.first() else { return };
        match code {
            38 | 48 => {
                let fg = code == 38;
                match sub.get(1).copied() {
                    Some(5) => {
                        let Some(n) = sub.get(2).copied().and_then(|n| u8::try_from(n).ok())
                        else {
                            return;
                        };
                        let color = TermColor::Indexed(n);
                        if fg { self.pen.fg = color } else { self.pen.bg = color }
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
                            let color = TermColor::Rgb(r, g, b);
                            if fg { self.pen.fg = color } else { self.pen.bg = color }
                        }
                    }
                    _ => {}
                }
            }
            other if sub.len() == 1 => self.sgr_value(other),
            _ => {}
        }
    }

    fn sgr_value(&mut self, value: u16) {
        match value {
            0 => self.pen = Cell::default(),
            1 => self.pen.bold = true,
            2 => self.pen.dim = true,
            3 => self.pen.italic = true,
            4 => self.pen.underline = true,
            7 => self.pen.reverse = true,
            21 | 22 => {
                self.pen.bold = false;
                self.pen.dim = false;
            }
            23 => self.pen.italic = false,
            24 => self.pen.underline = false,
            27 => self.pen.reverse = false,
            30..=37 => self.pen.fg = TermColor::Indexed((value - 30) as u8),
            39 => self.pen.fg = TermColor::Default,
            40..=47 => self.pen.bg = TermColor::Indexed((value - 40) as u8),
            49 => self.pen.bg = TermColor::Default,
            90..=97 => self.pen.fg = TermColor::Indexed((value - 90 + 8) as u8),
            100..=107 => self.pen.bg = TermColor::Indexed((value - 100 + 8) as u8),
            _ => {}
        }
    }

    pub fn resize(&mut self, cols: usize, rows: usize) {
        let cols = cols.max(1);
        let rows = rows.max(1);
        let mut cells = vec![Cell::default(); cols * rows];
        for y in 0..rows.min(self.rows) {
            for x in 0..cols.min(self.cols) {
                cells[y * cols + x] = self.cells[y * self.cols + x];
            }
        }
        self.cells = cells;
        self.cols = cols;
        self.rows = rows;
        self.cursor_x = self.cursor_x.min(cols - 1);
        self.cursor_y = self.cursor_y.min(rows - 1);
        self.scroll_top = 0;
        self.scroll_bottom = rows - 1;
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for y in 0..self.rows {
            let mut line = String::new();
            for x in 0..self.cols {
                line.push(self.cell(x, y).ch);
            }
            out.push_str(line.trim_end());
            if y + 1 < self.rows {
                out.push('\n');
            }
        }
        out
    }
}

impl vte::Perform for Terminal {
    fn print(&mut self, c: char) {
        self.put_char(c);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            0x07 => self.bell += 1,
            0x08 => {
                if self.cursor_x > 0 {
                    self.cursor_x -= 1;
                }
                self.wrapped = false;
            }
            0x09 => {
                self.cursor_x = ((self.cursor_x / 8 + 1) * 8).min(self.cols - 1);
            }
            0x0A..=0x0C => self.line_feed(),
            0x0D => {
                self.cursor_x = 0;
                self.wrapped = false;
            }
            _ => {}
        }
    }

    fn csi_dispatch(
        &mut self,
        params: &vte::Params,
        intermediates: &[u8],
        _ignore: bool,
        action: char,
    ) {
        if action == 'm' {
            self.sgr(params);
            return;
        }
        let params: Vec<u16> = params.iter().flatten().copied().collect();
        self.dispatch(action, &params, intermediates == b"?");
    }

    fn esc_dispatch(&mut self, _intermediates: &[u8], _ignore: bool, byte: u8) {
        match byte {
            b'7' => self.saved_cursor = (self.cursor_x, self.cursor_y),
            b'8' => {
                self.cursor_x = self.saved_cursor.0;
                self.cursor_y = self.saved_cursor.1;
            }
            b'D' => self.line_feed(),
            b'E' => {
                self.cursor_x = 0;
                self.line_feed();
            }
            b'M' => {
                if self.cursor_y == self.scroll_top {
                    self.scroll_down(1);
                } else if self.cursor_y > 0 {
                    self.cursor_y -= 1;
                }
            }
            b'c' => {
                let cols = self.cols;
                let rows = self.rows;
                *self = Terminal::new(cols, rows);
            }
            _ => {}
        }
    }

    fn osc_dispatch(&mut self, params: &[&[u8]], _bell_terminated: bool) {
        if params.first().is_none_or(|command| *command != b"0" && *command != b"2") {
            return;
        }
        let title = params[1..]
            .iter()
            .map(|part| String::from_utf8_lossy(part))
            .collect::<Vec<_>>()
            .join(";");
        self.window_title = Some(title);
    }
}

pub fn palette(index: u8) -> Rgba {
    match index {
        0..=15 => match index {
            0 => Rgba::new(0, 0, 0),
            1 => Rgba::new(170, 0, 0),
            2 => Rgba::new(0, 170, 0),
            3 => Rgba::new(170, 85, 0),
            4 => Rgba::new(0, 0, 170),
            5 => Rgba::new(170, 0, 170),
            6 => Rgba::new(0, 170, 170),
            7 => Rgba::new(200, 200, 200),
            8 => Rgba::new(85, 85, 85),
            9 => Rgba::new(255, 85, 85),
            10 => Rgba::new(85, 255, 85),
            11 => Rgba::new(255, 255, 85),
            12 => Rgba::new(85, 85, 255),
            13 => Rgba::new(255, 85, 255),
            14 => Rgba::new(85, 255, 255),
            _ => Rgba::new(255, 255, 255),
        },
        16..=231 => {
            const LEVELS: [u8; 6] = [0, 95, 135, 175, 215, 255];
            let v = index - 16;
            let r = LEVELS[(v / 36) as usize];
            let g = LEVELS[((v % 36) / 6) as usize];
            let b = LEVELS[(v % 6) as usize];
            Rgba::new(r, g, b)
        }
        232..=255 => {
            let level = 8 + 10 * (index - 232);
            Rgba::new(level, level, level)
        }
    }
}

fn resolve_term_color(color: TermColor, default: u8) -> Rgba {
    match color {
        TermColor::Default => palette(default),
        TermColor::Indexed(index) => palette(index),
        TermColor::Rgb(r, g, b) => Rgba::new(r, g, b),
    }
}

pub fn render(terminal: &Terminal) -> Image {
    render_with_theme(terminal, &Theme::default())
}

pub fn render_with_theme(terminal: &Terminal, theme: &Theme) -> Image {
    let cell_w = 8i32;
    let cell_h = 14i32;
    let mut image = Image::filled(
        (terminal.cols as i32 * cell_w) as u32,
        (terminal.rows as i32 * cell_h) as u32,
        theme.bg,
    );
    for y in 0..terminal.rows {
        for x in 0..terminal.cols {
            let cell = terminal.cell(x, y);
            let mut fg = match cell.fg {
                TermColor::Default => theme.fg,
                other => resolve_term_color(other, 7),
            };
            let mut bg = match cell.bg {
                TermColor::Default => theme.bg,
                other => resolve_term_color(other, 0),
            };
            if cell.reverse {
                std::mem::swap(&mut fg, &mut bg);
            }
            let px = x as i32 * cell_w;
            let py = y as i32 * cell_h;
            image.fill_rect(px, py, cell_w, cell_h, bg);
            if cell.ch != ' ' {
                image.char(px + 1, py + 3, cell.ch, 1, fg);
                if cell.bold {
                    image.char(px + 2, py + 3, cell.ch, 1, fg);
                }
            }
            if cell.underline {
                image.fill_rect(px, py + cell_h - 2, cell_w, 1, fg);
            }
        }
    }
    if terminal.cursor_visible {
        let px = terminal.cursor_x as i32 * cell_w;
        let py = terminal.cursor_y as i32 * cell_h;
        image.frame_rect(px, py, cell_w, cell_h, 1, theme.accent);
    }
    image
}

#[cfg(test)]
mod tests {
    use super::{Cell, TermColor, Terminal, palette};

    #[test]
    fn plain_text_wraps_and_scrolls() {
        let mut terminal = Terminal::new(5, 2);
        terminal.feed_str("abcdefg");
        assert_eq!(terminal.cell(0, 0).ch, 'a');
        assert_eq!(terminal.cell(4, 0).ch, 'e');
        assert_eq!(terminal.cell(0, 1).ch, 'f');
        terminal.feed_str("hijkl");
        assert_eq!(terminal.cursor_y, 1);
        terminal.feed(b"\n");
        assert_eq!(terminal.cell(0, 0).ch, 'k');
        assert_eq!(terminal.cell(1, 0).ch, 'l');
    }

    #[test]
    fn cursor_movement_and_erase() {
        let mut terminal = Terminal::new(10, 5);
        terminal.feed(b"\x1b[2;3Hx");
        assert_eq!(terminal.cell(2, 1).ch, 'x');
        terminal.feed(b"\x1b[1;1H");
        assert_eq!((terminal.cursor_x, terminal.cursor_y), (0, 0));
        terminal.feed(b"\x1b[K");
        terminal.feed(b"\x1b[2J");
        assert!(terminal.cells.iter().all(|cell| cell.ch == ' '));
        terminal.feed(b"\x1b[4;4H");
        terminal.feed(b"\x1b[A\x1b[B\x1b[C\x1b[D");
        assert_eq!((terminal.cursor_x, terminal.cursor_y), (3, 3));
    }

    #[test]
    fn sgr_sets_colours_and_attributes() {
        let mut terminal = Terminal::new(10, 2);
        terminal.feed(b"\x1b[1;4;31;44mR\x1b[0mN");
        let red = terminal.cell(0, 0);
        assert_eq!(red.ch, 'R');
        assert_eq!(red.fg, TermColor::Indexed(1));
        assert_eq!(red.bg, TermColor::Indexed(4));
        assert!(red.bold && red.underline);
        let normal = terminal.cell(1, 0);
        assert_eq!(normal.fg, TermColor::Default);
        assert_eq!(normal.bg, TermColor::Default);
        assert!(!normal.bold);
        terminal.feed(b"\x1b[38;5;196mX");
        assert_eq!(terminal.cell(2, 0).fg, TermColor::Indexed(196));
        terminal.feed(b"\x1b[91mX");
        assert_eq!(terminal.cell(3, 0).fg, TermColor::Indexed(9));
    }

    #[test]
    fn sgr_truecolor_and_256_palette() {
        let mut terminal = Terminal::new(10, 2);
        terminal.feed(b"\x1b[38;2;12;34;56;48;5;21mX");
        let cell = terminal.cell(0, 0);
        assert_eq!(cell.fg, TermColor::Rgb(12, 34, 56));
        assert_eq!(cell.bg, TermColor::Indexed(21));
        terminal.feed(b"\x1b[48;2;200;100;50m");
        terminal.feed(b"Y");
        assert_eq!(terminal.cell(1, 0).bg, TermColor::Rgb(200, 100, 50));
        assert_eq!(palette(196), super::Rgba::new(255, 0, 0));
        assert_eq!(palette(21), super::Rgba::new(0, 0, 255));
        assert_eq!(palette(232), super::Rgba::new(8, 8, 8));
        assert_eq!(palette(255), super::Rgba::new(238, 238, 238));
    }

    #[test]
    fn sgr_colon_subparameters_parse_256_and_truecolor() {
        let mut terminal = Terminal::new(10, 2);
        terminal.feed(b"\x1b[38:5:196mX");
        assert_eq!(terminal.cell(0, 0).fg, TermColor::Indexed(196));
        terminal.feed(b"\x1b[38:2::10:20:30mY");
        assert_eq!(terminal.cell(1, 0).fg, TermColor::Rgb(10, 20, 30));
        terminal.feed(b"\x1b[48:2:40:50:60mZ");
        assert_eq!(terminal.cell(2, 0).bg, TermColor::Rgb(40, 50, 60));
        terminal.feed(b"\x1b[48:5:7mW");
        assert_eq!(terminal.cell(3, 0).bg, TermColor::Indexed(7));
    }

    #[test]
    fn sgr_dim_italic_and_resets() {
        let mut terminal = Terminal::new(12, 2);
        terminal.feed(b"\x1b[1;2;3;4;7mX");
        let cell = terminal.cell(0, 0);
        assert!(cell.bold && cell.dim && cell.italic && cell.underline && cell.reverse);
        terminal.feed(b"\x1b[22;23;24;27mY");
        let cell = terminal.cell(1, 0);
        assert!(!cell.bold && !cell.dim && !cell.italic && !cell.underline && !cell.reverse);
        terminal.feed(b"\x1b[38;2;1;2;3;48;5;9mA");
        terminal.feed(b"\x1b[39;49mB");
        let cell = terminal.cell(3, 0);
        assert_eq!(cell.fg, TermColor::Default);
        assert_eq!(cell.bg, TermColor::Default);
        terminal.feed(b"\x1b[0mC");
        assert_eq!(terminal.cell(4, 0), Cell { ch: 'C', ..Cell::default() });
    }

    #[test]
    fn sgr_bright_and_standard_colours() {
        let mut terminal = Terminal::new(12, 2);
        terminal.feed(b"\x1b[31;42mA\x1b[97;107mB");
        assert_eq!(terminal.cell(0, 0).fg, TermColor::Indexed(1));
        assert_eq!(terminal.cell(0, 0).bg, TermColor::Indexed(2));
        assert_eq!(terminal.cell(1, 0).fg, TermColor::Indexed(15));
        assert_eq!(terminal.cell(1, 0).bg, TermColor::Indexed(15));
    }

    #[test]
    fn render_paints_truecolor_pixels() {
        let mut terminal = Terminal::new(2, 1);
        terminal.feed(b"\x1b[?25l\x1b[38;2;1;2;3;48;2;4;5;6mX");
        let image = super::render(&terminal);
        assert_eq!(image.pixel(0, 0), super::Rgba::new(4, 5, 6));
        let mut saw_fg = false;
        for y in 0..14 {
            for x in 0..8 {
                if image.pixel(x, y) == super::Rgba::new(1, 2, 3) {
                    saw_fg = true;
                }
            }
        }
        assert!(saw_fg, "expected truecolor foreground glyph pixels");
        terminal.feed(b"\x1b[7mY");
        let image = super::render(&terminal);
        assert_eq!(image.pixel(8, 0), super::Rgba::new(1, 2, 3));
    }

    #[test]
    fn render_paints_indexed_256_background() {
        let mut terminal = Terminal::new(1, 1);
        terminal.feed(b"\x1b[?25l\x1b[48;5;196m ");
        let image = super::render(&terminal);
        assert_eq!(image.pixel(0, 0), super::Rgba::new(255, 0, 0));
    }

    #[test]
    fn scroll_regions_keep_the_margins() {
        let mut terminal = Terminal::new(4, 4);
        terminal.feed(b"\x1b[2;3r");
        terminal.feed(b"\x1b[2;1Ha\x1b[3;1Hb");
        terminal.feed(b"\x1b[3;1H\n");
        assert_eq!(terminal.cell(0, 1).ch, 'b');
        assert_eq!(terminal.cell(0, 2).ch, ' ');
        assert_eq!(terminal.scroll_top, 1);
        assert_eq!(terminal.scroll_bottom, 2);
    }

    #[test]
    fn private_mode_hides_and_shows_the_cursor() {
        let mut terminal = Terminal::new(4, 2);
        assert!(terminal.cursor_visible);
        terminal.feed(b"\x1b[?25l");
        assert!(!terminal.cursor_visible);
        terminal.feed(b"\x1b[?25h");
        assert!(terminal.cursor_visible);
    }

    #[test]
    fn split_csi_sequences_resume_across_feeds() {
        let mut terminal = Terminal::new(8, 2);
        terminal.feed(b"\x1b[3");
        terminal.feed(b";4");
        terminal.feed(b"HZ");
        assert_eq!(terminal.cell(3, 1).ch, 'Z');
        terminal.feed_str("ok");
        assert!(terminal.text().contains('Z'));
    }

    #[test]
    fn render_paints_cells_and_the_cursor() {
        let mut terminal = Terminal::new(4, 2);
        terminal.feed(b"\x1b[41mX");
        let image = super::render(&terminal);
        assert_eq!((image.width, image.height), (32, 28));
        assert_eq!(image.pixel(0, 0), super::palette(1));
        assert_eq!(image.pixel(10, 20), crate::theme::Theme::default().bg);

        let dark = crate::theme::Theme::preset(r9_desktop_config::Preset::Dark);
        let dark_image = super::render_with_theme(&terminal, &dark);
        assert_eq!(dark_image.pixel(0, 0), super::palette(1));
        assert_eq!(dark_image.pixel(10, 20), dark.bg);
        assert_ne!(image.pixel(10, 20), dark_image.pixel(10, 20));
    }

    #[test]
    fn resize_preserves_the_top_left() {
        let mut terminal = Terminal::new(3, 3);
        terminal.feed_str("abc");
        terminal.resize(5, 4);
        assert_eq!(terminal.cell(2, 0).ch, 'c');
        assert_eq!((terminal.cols, terminal.rows), (5, 4));
    }

    #[test]
    fn osc_captures_the_window_title() {
        let mut terminal = Terminal::new(20, 2);
        terminal.feed(b"\x1b]0;r9 title\x07");
        assert_eq!(terminal.window_title.as_deref(), Some("r9 title"));
        terminal.feed(b"\x1b]2;second;title\x1b\\");
        assert_eq!(terminal.window_title.as_deref(), Some("second;title"));
        terminal.feed(b"\x1b]1;ignored\x07");
        assert_eq!(terminal.window_title.as_deref(), Some("second;title"));
    }

    #[test]
    fn utf8_multibyte_text_prints_through_the_parser() {
        let mut terminal = Terminal::new(12, 2);
        terminal.feed("héllo".as_bytes());
        assert_eq!(terminal.cell(1, 0).ch, 'é');
        assert_eq!(terminal.cell(4, 0).ch, 'o');
        terminal.feed(" ☃".as_bytes());
        assert_eq!(terminal.cell(6, 0).ch, '☃');
        terminal.feed(b"\x1b[1;1H");
        let snowman = "☃".as_bytes();
        terminal.feed(&snowman[..1]);
        terminal.feed(&snowman[1..]);
        assert_eq!(terminal.cell(0, 0).ch, '☃');
    }

    #[test]
    fn clone_preserves_the_grid_and_resumes_parsing() {
        let mut terminal = Terminal::new(6, 2);
        terminal.feed_str("ab");
        let mut copy = terminal.clone();
        copy.feed_str("cd");
        assert_eq!(copy.cell(3, 0).ch, 'd');
        assert_eq!(terminal.cell(2, 0).ch, ' ');
    }

    #[test]
    fn csi_subparameters_and_private_modes_work() {
        let mut terminal = Terminal::new(10, 2);
        terminal.feed(b"\x1b[38:5:196mX");
        assert_eq!(terminal.cell(0, 0).fg, TermColor::Indexed(196));
        terminal.feed(b"\x1b[1;31mY");
        assert_eq!(terminal.cell(1, 0).fg, TermColor::Indexed(1));
        assert!(terminal.cell(1, 0).bold);
        terminal.feed(b"\x1b[?25l");
        assert!(!terminal.cursor_visible);
    }
}
