//! Native full-screen graphical console.
//!
//! The transcript, line editor and geometry are independent of devices so
//! host tests can exercise them without a draw server.

use std::collections::VecDeque;
use std::io;
use std::process::Command;
use std::sync::mpsc;

use guitools::canvas::{self, Draw};
use guitools::pixel::{Image, Rgba};
use r9_draw::display::{Display, DrawTransport, FsDrawTransport};
use r9_draw::geom::{Point, Rectangle};
use r9_draw::input::{Keyboardctl, MouseEvent, Mousectl};

pub const PROMPT: &str = "term% ";
const CELL_W: i32 = 12;
const CELL_H: i32 = 18;
const TEXT_SCALE: i32 = 2;
const MARGIN: i32 = 12;
const HEADER_H: i32 = 32;
const FOOTER_H: i32 = 24;
const MAX_TRANSCRIPT_LINES: usize = 2048;
const MAX_INPUT_CHARS: usize = 16 * 1024;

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
    /// to leave the console, and `None` only edits (or ignores) the rune.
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

#[derive(Clone, Debug)]
pub struct Transcript {
    lines: VecDeque<String>,
    partial: String,
}

impl Default for Transcript {
    fn default() -> Self {
        Self { lines: VecDeque::new(), partial: String::new() }
    }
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
        let usable_w = (width - 2 * MARGIN).max(1);
        let usable_h = (height - HEADER_H - FOOTER_H - 2 * MARGIN).max(1);
        Self {
            width,
            height,
            text_x: MARGIN,
            text_y: HEADER_H + MARGIN,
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
        model.transcript.push("r9 graphical desktop\n");
        model.transcript.push("Commands run through /bin/rc -c; Ctrl-D leaves rio.\n\n");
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

enum InputEvent {
    Rune(char),
    Mouse(MouseEvent),
    Failed(String),
}

pub fn serve_native() -> io::Result<()> {
    let mut display = Display::<FsDrawTransport>::connect()?;
    let mut model = DesktopModel::default();
    let mut raster = raster_for(display.screen_rect());
    paint(&mut display, &mut raster, &model)?;

    let (tx, rx) = mpsc::channel();
    let keyboard_tx = tx.clone();
    std::thread::Builder::new().name("rio-keyboard".into()).spawn(move || {
        let result = keyboard_loop(&keyboard_tx);
        if let Err(error) = result {
            let _ = keyboard_tx.send(InputEvent::Failed(format!("console input: {error}")));
        }
    })?;
    let mouse_tx = tx.clone();
    std::thread::Builder::new().name("rio-mouse".into()).spawn(move || {
        let result = mouse_loop(&mouse_tx);
        if let Err(error) = result {
            let _ = mouse_tx.send(InputEvent::Failed(format!("mouse input: {error}")));
        }
    })?;
    drop(tx);

    while let Ok(event) = rx.recv() {
        match event {
            InputEvent::Rune(rune) => match model.editor.handle_rune(rune) {
                Some(true) => {
                    let command = model.submit();
                    if !command.trim().is_empty() {
                        run_command(&mut model, &command);
                    }
                }
                Some(false) => return Ok(()),
                None => {}
            },
            InputEvent::Mouse(mouse) => {
                if mouse.resized {
                    let rect = Rectangle::from_coords(0, 0, mouse.xy.x.max(1), mouse.xy.y.max(1));
                    display.resize_screen(rect);
                    raster = raster_for(rect);
                    model.scrollback = 0;
                } else {
                    let direction = mouse.scroll_direction();
                    if direction != 0 {
                        let layout = ConsoleLayout::new(display.screen_rect());
                        model.scroll(-direction, layout.cols, layout.rows);
                    }
                }
                model.mouse = mouse;
            }
            InputEvent::Failed(error) => return Err(io::Error::other(error)),
        }
        paint(&mut display, &mut raster, &model)?;
    }
    Err(io::Error::new(io::ErrorKind::UnexpectedEof, "both input streams closed"))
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

fn run_command(model: &mut DesktopModel, command: &str) {
    // Command inherits the desktop's environment, including termrc's broad
    // $path (and therefore all 18 staged game aliases).
    match Command::new("/bin/rc").arg("-c").arg(command).output() {
        Ok(output) => {
            model.output(&String::from_utf8_lossy(&output.stdout));
            model.output(&String::from_utf8_lossy(&output.stderr));
            if !output.status.success() {
                model.output(&format!("[command status: {}]\n", output.status));
            }
        }
        Err(error) => model.output(&format!("rio: could not run /bin/rc: {error}\n")),
    }
}

fn raster_for(rect: Rectangle) -> Image {
    Image::filled(rect.dx().max(1) as u32, rect.dy().max(1) as u32, Rgba::new(14, 20, 30))
}

fn paint<T: DrawTransport + 'static>(
    display: &mut Display<T>,
    raster: &mut Image,
    model: &DesktopModel,
) -> io::Result<()> {
    let layout = ConsoleLayout::new(display.screen_rect());
    raster.clear(Rgba::new(14, 20, 30));
    raster.fill_rect(0, 0, layout.width, HEADER_H, Rgba::new(30, 48, 68));
    raster.text(MARGIN, 8, "R9 DESKTOP", TEXT_SCALE, Rgba::new(220, 235, 245));
    let status = format!(
        "{}x{}  mouse {},{} buttons {}",
        layout.width, layout.height, model.mouse.xy.x, model.mouse.xy.y, model.mouse.buttons
    );
    raster.text(MARGIN, layout.height - 20, &status, 1, Rgba::new(150, 175, 195));

    let lines = model.transcript.wrapped_lines(PROMPT, &model.editor, layout.cols);
    let maximum_scroll = lines.len().saturating_sub(layout.rows);
    let scrollback = model.scrollback.min(maximum_scroll);
    let start = lines.len().saturating_sub(layout.rows + scrollback);
    for (row, line) in lines.iter().skip(start).take(layout.rows).enumerate() {
        raster.text(
            layout.text_x,
            layout.text_y + row as i32 * CELL_H,
            line,
            TEXT_SCALE,
            Rgba::new(215, 225, 220),
        );
    }

    if scrollback == 0 && !lines.is_empty() {
        let input_chars = PROMPT.chars().count() + model.editor.cursor();
        let cursor_row = lines.len() - 1;
        let cursor_col = input_chars % layout.cols;
        if cursor_row >= start && cursor_row < start + layout.rows {
            let x = layout.text_x + cursor_col as i32 * CELL_W;
            let y = layout.text_y + (cursor_row - start) as i32 * CELL_H + CELL_H - 3;
            raster.fill_rect(x, y, CELL_W, 2, Rgba::new(90, 220, 180));
        }
    }

    let pointer = Point::new(
        (model.mouse.xy.x - display.screen_rect().min.x).clamp(0, layout.width - 1),
        (model.mouse.xy.y - display.screen_rect().min.y).clamp(0, layout.height - 1),
    );
    let pointer_color = Rgba::new(255, 210, 90);
    raster.fill_rect(pointer.x - 5, pointer.y, 11, 1, pointer_color);
    raster.fill_rect(pointer.x, pointer.y - 5, 1, 11, pointer_color);
    canvas::paint(display, raster)
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(wide.cols, 104);
        assert_eq!(wide.rows, 40);
        let resized = ConsoleLayout::new(Rectangle::from_coords(0, 0, 640, 480));
        assert!(resized.cols < wide.cols);
        assert!(resized.rows < wide.rows);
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
}
