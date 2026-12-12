//! A VT100/ANSI terminal emulator for `vt`: CSI/SGR parsing, a cell
//! grid, scrolling and an `r9-draw` renderer.

use crate::canvas::Draw;
use crate::pixel::{Image, Rgba};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct Cell {
    pub ch: char,
    pub fg: u8,
    pub bg: u8,
    pub bold: bool,
    pub underline: bool,
    pub reverse: bool,
}

impl Default for Cell {
    fn default() -> Self {
        Self { ch: ' ', fg: 7, bg: 0, bold: false, underline: false, reverse: false }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
enum State {
    Ground,
    Escape,
    Csi,
    Charset,
}

#[derive(Clone, Debug)]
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
    state: State,
    params: Vec<u16>,
    current: Option<u16>,
    private: bool,
    pen: Cell,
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
            state: State::Ground,
            params: Vec::new(),
            current: None,
            private: false,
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
        for byte in bytes {
            self.feed_byte(*byte);
        }
    }

    pub fn feed_str(&mut self, text: &str) {
        for ch in text.chars() {
            if ch.is_ascii() {
                self.feed_byte(ch as u8);
            } else {
                self.state = State::Ground;
                self.put_char(ch);
            }
        }
    }

    fn feed_byte(&mut self, byte: u8) {
        match self.state {
            State::Ground => self.ground(byte),
            State::Escape => self.escape(byte),
            State::Csi => self.csi(byte),
            State::Charset => {
                self.state = State::Ground;
            }
        }
    }

    fn ground(&mut self, byte: u8) {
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
            0x1B => {
                self.state = State::Escape;
                self.params.clear();
                self.current = None;
                self.private = false;
            }
            0x20..=0x7E => self.put_char(byte as char),
            0x00..=0x1F => {}
            _ => self.put_char('\u{FFFD}'),
        }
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

    fn escape(&mut self, byte: u8) {
        match byte {
            b'[' => {
                self.state = State::Csi;
                self.params.clear();
                self.current = None;
                self.private = false;
            }
            b'(' | b')' | b'*' | b'+' => self.state = State::Charset,
            b'7' => {
                self.saved_cursor = (self.cursor_x, self.cursor_y);
                self.state = State::Ground;
            }
            b'8' => {
                self.cursor_x = self.saved_cursor.0;
                self.cursor_y = self.saved_cursor.1;
                self.state = State::Ground;
            }
            b'D' => {
                self.line_feed();
                self.state = State::Ground;
            }
            b'E' => {
                self.cursor_x = 0;
                self.line_feed();
                self.state = State::Ground;
            }
            b'M' => {
                if self.cursor_y == self.scroll_top {
                    self.scroll_down(1);
                } else if self.cursor_y > 0 {
                    self.cursor_y -= 1;
                }
                self.state = State::Ground;
            }
            b'c' => {
                let cols = self.cols;
                let rows = self.rows;
                *self = Terminal::new(cols, rows);
            }
            _ => self.state = State::Ground,
        }
    }

    fn push_param(&mut self) {
        let value = self.current.take().unwrap_or(0);
        self.params.push(value);
    }

    fn csi(&mut self, byte: u8) {
        match byte {
            b'0'..=b'9' => {
                let digit = (byte - b'0') as u16;
                self.current = Some(self.current.unwrap_or(0).saturating_mul(10).saturating_add(digit));
            }
            b';' | b':' => self.push_param(),
            b'?' => self.private = true,
            b' ' | b'!' | b'"' | b'\'' | b'#' | b'$' | b'%' | b'&' => {}
            0x40..=0x7E => {
                self.push_param();
                self.state = State::Ground;
                self.dispatch(byte);
            }
            _ => self.state = State::Ground,
        }
    }

    fn param(&self, index: usize, default: usize) -> usize {
        self.params.get(index).copied().filter(|value| *value != 0).map_or(default, |value| value as usize)
    }

    fn dispatch(&mut self, final_byte: u8) {
        match final_byte {
            b'A' => self.cursor_y = self.cursor_y.saturating_sub(self.param(0, 1)),
            b'B' => self.cursor_y = (self.cursor_y + self.param(0, 1)).min(self.rows - 1),
            b'C' => self.cursor_x = (self.cursor_x + self.param(0, 1)).min(self.cols - 1),
            b'D' => self.cursor_x = self.cursor_x.saturating_sub(self.param(0, 1)),
            b'E' => {
                self.cursor_y = (self.cursor_y + self.param(0, 1)).min(self.rows - 1);
                self.cursor_x = 0;
            }
            b'F' => {
                self.cursor_y = self.cursor_y.saturating_sub(self.param(0, 1));
                self.cursor_x = 0;
            }
            b'G' | b'`' => self.cursor_x = (self.param(0, 1) - 1).min(self.cols - 1),
            b'd' => self.cursor_y = (self.param(0, 1) - 1).min(self.rows - 1),
            b'H' | b'f' => {
                self.cursor_y = (self.param(0, 1) - 1).min(self.rows - 1);
                self.cursor_x = (self.param(1, 1) - 1).min(self.cols - 1);
            }
            b'J' => self.erase_display(self.params.first().copied().unwrap_or(0)),
            b'K' => self.erase_line(self.params.first().copied().unwrap_or(0)),
            b'm' => self.sgr(),
            b'r' => {
                let top = self.param(0, 1) - 1;
                let bottom = self.param(1, self.rows).min(self.rows) - 1;
                if top < bottom {
                    self.scroll_top = top;
                    self.scroll_bottom = bottom;
                    self.cursor_x = 0;
                    self.cursor_y = top;
                }
            }
            b'L' => self.scroll_down(self.param(0, 1)),
            b'M' => self.scroll_up(self.param(0, 1)),
            b'P' => self.delete_chars(self.param(0, 1)),
            b'@' => self.insert_chars(self.param(0, 1)),
            b'X' => self.erase_chars(self.param(0, 1)),
            b's' => self.saved_cursor = (self.cursor_x, self.cursor_y),
            b'u' => {
                self.cursor_x = self.saved_cursor.0;
                self.cursor_y = self.saved_cursor.1;
            }
            b'h' | b'l' => {
                if self.private && self.params.first() == Some(&25) {
                    self.cursor_visible = final_byte == b'h';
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
            self.cells[base + x] = if source < self.cols {
                self.cells[base + source]
            } else {
                Cell::default()
            };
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

    fn sgr(&mut self) {
        if self.params.is_empty() {
            self.pen = Cell::default();
            return;
        }
        for index in 0..self.params.len() {
            match self.params[index] {
                0 => self.pen = Cell::default(),
                1 => self.pen.bold = true,
                4 => self.pen.underline = true,
                7 => self.pen.reverse = true,
                21 | 22 => self.pen.bold = false,
                24 => self.pen.underline = false,
                27 => self.pen.reverse = false,
                30..=37 => self.pen.fg = (self.params[index] - 30) as u8,
                39 => self.pen.fg = 7,
                40..=47 => self.pen.bg = (self.params[index] - 40) as u8,
                49 => self.pen.bg = 0,
                90..=97 => self.pen.fg = (self.params[index] - 90 + 8) as u8,
                100..=107 => self.pen.bg = (self.params[index] - 100 + 8) as u8,
                _ => {}
            }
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

pub fn palette(index: u8) -> Rgba {
    match index & 0x0F {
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
    }
}

pub fn render(terminal: &Terminal) -> Image {
    let cell_w = 8i32;
    let cell_h = 14i32;
    let mut image = Image::filled(
        (terminal.cols as i32 * cell_w) as u32,
        (terminal.rows as i32 * cell_h) as u32,
        Rgba::BLACK,
    );
    for y in 0..terminal.rows {
        for x in 0..terminal.cols {
            let cell = terminal.cell(x, y);
            let fg = if cell.reverse { cell.bg } else { cell.fg };
            let bg = if cell.reverse { cell.fg } else { cell.bg };
            let px = x as i32 * cell_w;
            let py = y as i32 * cell_h;
            image.fill_rect(px, py, cell_w, cell_h, palette(bg));
            if cell.ch != ' ' {
                image.char(px + 1, py + 3, cell.ch, 1, palette(fg));
                if cell.bold {
                    image.char(px + 2, py + 3, cell.ch, 1, palette(fg));
                }
            }
            if cell.underline {
                image.fill_rect(px, py + cell_h - 2, cell_w, 1, palette(fg));
            }
        }
    }
    if terminal.cursor_visible {
        let px = terminal.cursor_x as i32 * cell_w;
        let py = terminal.cursor_y as i32 * cell_h;
        image.frame_rect(px, py, cell_w, cell_h, 1, Rgba::new(220, 220, 220));
    }
    image
}

#[cfg(test)]
mod tests {
    use super::Terminal;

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
        assert_eq!(red.fg, 1);
        assert_eq!(red.bg, 4);
        assert!(red.bold && red.underline);
        let normal = terminal.cell(1, 0);
        assert_eq!(normal.fg, 7);
        assert!(!normal.bold);
        terminal.feed(b"\x1b[38;5;196m");
        assert_eq!(terminal.cell(2, 0).fg, 7);
        terminal.feed(b"\x1b[91mX");
        assert_eq!(terminal.cell(2, 0).fg, 9);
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
        assert_eq!(image.pixel(10, 20), super::palette(0));
    }

    #[test]
    fn resize_preserves_the_top_left() {
        let mut terminal = Terminal::new(3, 3);
        terminal.feed_str("abc");
        terminal.resize(5, 4);
        assert_eq!(terminal.cell(2, 0).ch, 'c');
        assert_eq!((terminal.cols, terminal.rows), (5, 4));
    }
}
