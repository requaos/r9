//! The self-contained `--demo` DevDraw surface.

use r9term_draw::devdraw_srv::{DevDrawServer, FramePresenter, Rect};

use crate::host::DesktopHost;

const CREAM: [u8; 4] = [0xff, 0xff, 0xea, 0xff];
const TEAL: [u8; 4] = [0x00, 0x80, 0x80, 0xff];
const NAVY: [u8; 4] = [0x00, 0x00, 0x60, 0xff];
const INK: [u8; 4] = [0x20, 0x20, 0x20, 0xff];
const GRID: [u8; 4] = [0xe4, 0xe4, 0xcc, 0xff];
const WHITE: [u8; 4] = [0xff, 0xff, 0xff, 0xff];

const BARS: [[u8; 4]; 8] = [
    [0xff, 0x00, 0x00, 0xff],
    [0x00, 0xff, 0x00, 0xff],
    [0xff, 0xff, 0x00, 0xff],
    [0x00, 0x00, 0xff, 0xff],
    [0xff, 0x00, 0xff, 0xff],
    [0x00, 0xff, 0xff, 0xff],
    [0x20, 0x20, 0x20, 0xff],
    [0xff, 0xff, 0xff, 0xff],
];

/// The local demo's draw state.
pub struct Demo {
    width: u32,
    height: u32,
    server: DevDrawServer,
    screen_id: u32,
    typed: String,
    pointer: (i32, i32),
    buttons: i32,
    wheel: i32,
    clicks: u32,
}

impl Demo {
    /// Build a demo surface and allocate its screen image.
    pub fn new(width: u32, height: u32) -> Self {
        let width = width.max(64);
        let height = height.max(64);
        let mut demo = Self {
            width,
            height,
            server: DevDrawServer::new(),
            screen_id: 1,
            typed: String::new(),
            pointer: (width as i32 / 2, height as i32 / 2),
            buttons: 0,
            wheel: 0,
            clicks: 0,
        };
        demo.allocate();
        demo
    }

    /// The logical screen size.
    pub fn size(&self) -> (u32, u32) {
        (self.width, self.height)
    }

    /// Rebuild the screen image after a window resize.
    pub fn resize(&mut self, width: u32, height: u32) {
        self.width = width.max(64);
        self.height = height.max(64);
        self.pointer.0 = self.pointer.0.min(self.width as i32 - 1);
        self.pointer.1 = self.pointer.1.min(self.height as i32 - 1);
        self.allocate();
    }

    /// Append one echoed key rune.
    pub fn key(&mut self, rune: char) {
        match rune {
            '\u{7f}' => {
                self.typed.pop();
            }
            '\n' => {
                self.typed.push('|');
            }
            value if value.is_control() => {
                self.typed.push('^');
                self.typed.push(char::from(value as u8 + b'@'));
            }
            value => self.typed.push(value),
        }
        if self.typed.chars().count() > 96 {
            let tail: String = self.typed.chars().skip(1).collect();
            self.typed = tail;
        }
    }

    /// Record pointer state for the overlay.
    pub fn pointer(&mut self, x: i32, y: i32, buttons: i32) {
        self.pointer = (x.clamp(0, self.width as i32 - 1), y.clamp(0, self.height as i32 - 1));
        if buttons & 1 != 0 && self.buttons & 1 == 0 {
            self.clicks = self.clicks.saturating_add(1);
        }
        self.buttons = buttons;
    }

    /// Record wheel ticks for the overlay.
    pub fn wheel(&mut self, ticks: i32) {
        self.wheel = self.wheel.saturating_add(ticks);
    }

    /// The echoed key text.
    pub fn typed(&self) -> &str {
        &self.typed
    }

    /// Render, upload the full raster, and publish a redraw.
    pub fn refresh(&mut self, host: &DesktopHost) {
        let pixels = self.render();
        self.apply(&pixels);
        let mut presenter = HostPresenter(host);
        if let Err(error) = self.server.present_to(&mut presenter, self.screen_id) {
            eprintln!("r9term: demo present: {error:?}");
        }
    }

    /// The last server-side RGBA raster, for tests.
    pub fn pixels(&self) -> Option<&[u8]> {
        self.server.image(self.screen_id).map(|image| image.pixels.as_slice())
    }

    fn allocate(&mut self) {
        let mut packet = vec![0u8; 51];
        packet[0] = b'b';
        packet[1..5].copy_from_slice(&self.screen_id.to_le_bytes());
        // a8b8g8r8 stores R,G,B,A bytes, so the raster loads unchanged.
        packet[10..14].copy_from_slice(&r9term_draw::devdraw_srv::ABGR32.to_le_bytes());
        packet[23..27].copy_from_slice(&(self.width as i32).to_le_bytes());
        packet[27..31].copy_from_slice(&(self.height as i32).to_le_bytes());
        packet[39..43].copy_from_slice(&(self.width as i32).to_le_bytes());
        packet[43..47].copy_from_slice(&(self.height as i32).to_le_bytes());
        packet[47..51].copy_from_slice(&0u32.to_le_bytes());
        self.server.apply(&packet).expect("demo alloc");
    }

    fn apply(&mut self, pixels: &[u8]) {
        let mut packet = Vec::with_capacity(21 + pixels.len());
        packet.resize(21, 0);
        packet[0] = b'y';
        packet[1..5].copy_from_slice(&self.screen_id.to_le_bytes());
        packet[13..17].copy_from_slice(&(self.width as i32).to_le_bytes());
        packet[17..21].copy_from_slice(&(self.height as i32).to_le_bytes());
        packet.extend_from_slice(pixels);
        self.server.apply(&packet).expect("demo load");
    }

    fn render(&self) -> Vec<u8> {
        let mut canvas = Canvas::new(self.width, self.height);
        canvas.fill(CREAM);
        canvas.frame(2, 2, self.width as i32 - 2, self.height as i32 - 2, TEAL, 3);

        let header = 72.min(self.height as i32 / 4);
        canvas.rect(0, 0, self.width as i32, header, TEAL);
        canvas.text(16, 14, "R9TERM DESKTOP", WHITE, 4);
        canvas.text((self.width as i32 - 250).max(16), 28, "PLAN 9 DEMO", WHITE, 2);

        let bars_top = header + 16;
        if bars_top + 64 < self.height as i32 {
            let bar_width = (self.width as i32 - 32) / 8;
            for (index, color) in BARS.iter().enumerate() {
                let x = 16 + index as i32 * bar_width;
                let width = if index == 7 { self.width as i32 - 16 - x } else { bar_width };
                canvas.rect(x, bars_top, x + width, bars_top + 64, *color);
            }
        }

        let body_top = (bars_top + 80).max(header + 16);
        let body_bottom = (self.height as i32 - 110).max(body_top + 16);
        for x in (16..self.width as i32 - 16).step_by(32) {
            canvas.rect(x, body_top, x + 1, body_bottom, GRID);
        }
        for y in (body_top..body_bottom).step_by(32) {
            canvas.rect(16, y, self.width as i32 - 16, y + 1, GRID);
        }
        for offset in (-(self.height as i32)..self.width as i32).step_by(48) {
            canvas.line(
                offset.max(16),
                body_top,
                (offset + (body_bottom - body_top)).min(self.width as i32 - 16),
                body_bottom,
                GRID,
            );
        }

        let logo_scale = (body_bottom - body_top).clamp(24, 120) / 7;
        let logo_width = logo_scale * 5 * 3 + logo_scale * 2;
        let logo_x = (self.width as i32 - logo_width) / 2;
        let logo_y = (body_top + body_bottom) / 2 - logo_scale * 4;
        canvas.text(logo_x, logo_y, "R9", TEAL, logo_scale);
        canvas.text(logo_x, logo_y + logo_scale * 9, "DRAWTERM", INK, (logo_scale / 2).max(1));

        let panel_top = (self.height as i32 - 104).max(0);
        canvas.rect(0, panel_top, self.width as i32, self.height as i32, NAVY);
        canvas.rect(0, panel_top, self.width as i32, panel_top + 2, TEAL);
        let status = format!(
            "X {} Y {} BTN {} WHEEL {} CLICKS {}",
            self.pointer.0, self.pointer.1, self.buttons, self.wheel, self.clicks
        );
        canvas.text(12, panel_top + 10, &status, WHITE, 2);
        let echo = if self.typed.is_empty() {
            "TYPE HERE: PLAN 9 CONSOLE ECHO".to_string()
        } else {
            format!("CONS> {}", self.typed)
        };
        canvas.text(12, panel_top + 42, &echo, CREAM, 2);

        let (x, y) = self.pointer;
        canvas.line(x - 14, y, x + 14, y, INK);
        canvas.line(x, y - 14, x, y + 14, INK);
        canvas.line(x - 12, y, x + 12, y, WHITE);
        canvas.line(x, y - 12, x, y + 12, WHITE);
        canvas.rect(x - 1, y - 1, x + 2, y + 2, TEAL);

        canvas.pixels
    }
}

struct HostPresenter<'a>(&'a DesktopHost);

impl FramePresenter for HostPresenter<'_> {
    fn present_dirty_rects(
        &mut self,
        screen_rgba: &[u8],
        screen_width: u32,
        screen_height: u32,
        _dirty_rects: &[Rect],
    ) {
        self.0.publish_full_frame(screen_width, screen_height, screen_rgba);
    }
}

struct Canvas {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

impl Canvas {
    fn new(width: u32, height: u32) -> Self {
        Self {
            width: width as usize,
            height: height as usize,
            pixels: vec![0; width as usize * height as usize * 4],
        }
    }

    fn fill(&mut self, color: [u8; 4]) {
        for pixel in self.pixels.chunks_exact_mut(4) {
            pixel.copy_from_slice(&color);
        }
    }

    fn set(&mut self, x: i32, y: i32, color: [u8; 4]) {
        if x < 0 || y < 0 || x as usize >= self.width || y as usize >= self.height {
            return;
        }
        let index = (y as usize * self.width + x as usize) * 4;
        self.pixels[index..index + 4].copy_from_slice(&color);
    }

    fn rect(&mut self, min_x: i32, min_y: i32, max_x: i32, max_y: i32, color: [u8; 4]) {
        let min_x = min_x.max(0);
        let min_y = min_y.max(0);
        let max_x = max_x.min(self.width as i32);
        let max_y = max_y.min(self.height as i32);
        for y in min_y..max_y {
            for x in min_x..max_x {
                self.set(x, y, color);
            }
        }
    }

    fn frame(
        &mut self,
        min_x: i32,
        min_y: i32,
        max_x: i32,
        max_y: i32,
        color: [u8; 4],
        width: i32,
    ) {
        self.rect(min_x, min_y, max_x, min_y + width, color);
        self.rect(min_x, max_y - width, max_x, max_y, color);
        self.rect(min_x, min_y, min_x + width, max_y, color);
        self.rect(max_x - width, min_y, max_x, max_y, color);
    }

    fn line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: [u8; 4]) {
        let dx = (x1 - x0).abs();
        let dy = -(y1 - y0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut error = dx + dy;
        loop {
            self.set(x0, y0, color);
            if x0 == x1 && y0 == y1 {
                break;
            }
            let twice = 2 * error;
            if twice >= dy {
                error += dy;
                x0 += sx;
            }
            if twice <= dx {
                error += dx;
                y0 += sy;
            }
        }
    }

    fn text(&mut self, x: i32, y: i32, text: &str, color: [u8; 4], scale: i32) {
        let scale = scale.max(1);
        let mut cursor = x;
        for ch in text.chars() {
            if ch == ' ' {
                cursor += scale * 4;
                continue;
            }
            let glyph = glyph(ch);
            for (row, bits) in glyph.iter().enumerate() {
                for column in 0..5 {
                    if bits & (1 << (4 - column)) != 0 {
                        self.rect(
                            cursor + column * scale,
                            y + row as i32 * scale,
                            cursor + (column + 1) * scale,
                            y + (row as i32 + 1) * scale,
                            color,
                        );
                    }
                }
            }
            cursor += scale * 6;
        }
    }
}

fn glyph(ch: char) -> [u8; 7] {
    match ch.to_ascii_uppercase() {
        'A' => [0b01110, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'B' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10001, 0b10001, 0b11110],
        'C' => [0b01110, 0b10001, 0b10000, 0b10000, 0b10000, 0b10001, 0b01110],
        'D' => [0b11110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b11110],
        'E' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b11111],
        'F' => [0b11111, 0b10000, 0b10000, 0b11110, 0b10000, 0b10000, 0b10000],
        'G' => [0b01110, 0b10001, 0b10000, 0b10111, 0b10001, 0b10001, 0b01111],
        'H' => [0b10001, 0b10001, 0b10001, 0b11111, 0b10001, 0b10001, 0b10001],
        'I' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b11111],
        'J' => [0b00111, 0b00010, 0b00010, 0b00010, 0b00010, 0b10010, 0b01100],
        'K' => [0b10001, 0b10010, 0b10100, 0b11000, 0b10100, 0b10010, 0b10001],
        'L' => [0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b10000, 0b11111],
        'M' => [0b10001, 0b11011, 0b10101, 0b10101, 0b10001, 0b10001, 0b10001],
        'N' => [0b10001, 0b11001, 0b10101, 0b10011, 0b10001, 0b10001, 0b10001],
        'O' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'P' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10000, 0b10000, 0b10000],
        'Q' => [0b01110, 0b10001, 0b10001, 0b10001, 0b10010, 0b01100, 0b00010],
        'R' => [0b11110, 0b10001, 0b10001, 0b11110, 0b10100, 0b10010, 0b10001],
        'S' => [0b01111, 0b10000, 0b10000, 0b01110, 0b00001, 0b00001, 0b11110],
        'T' => [0b11111, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00100],
        'U' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01110],
        'V' => [0b10001, 0b10001, 0b10001, 0b10001, 0b10001, 0b01010, 0b00100],
        'W' => [0b10001, 0b10001, 0b10001, 0b10101, 0b10101, 0b10101, 0b01010],
        'X' => [0b10001, 0b10001, 0b01010, 0b00100, 0b01010, 0b10001, 0b10001],
        'Y' => [0b10001, 0b10001, 0b01010, 0b00100, 0b00100, 0b00100, 0b00100],
        'Z' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b10000, 0b11111],
        '0' => [0b01110, 0b10001, 0b10011, 0b10101, 0b11001, 0b10001, 0b01110],
        '1' => [0b00100, 0b01100, 0b00100, 0b00100, 0b00100, 0b00100, 0b01110],
        '2' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b01000, 0b11111],
        '3' => [0b11111, 0b00010, 0b00100, 0b00010, 0b00001, 0b10001, 0b01110],
        '4' => [0b00010, 0b00110, 0b01010, 0b10010, 0b11111, 0b00010, 0b00010],
        '5' => [0b11111, 0b10000, 0b11110, 0b00001, 0b00001, 0b10001, 0b01110],
        '6' => [0b00110, 0b01000, 0b10000, 0b11110, 0b10001, 0b10001, 0b01110],
        '7' => [0b11111, 0b00001, 0b00010, 0b00100, 0b01000, 0b01000, 0b01000],
        '8' => [0b01110, 0b10001, 0b10001, 0b01110, 0b10001, 0b10001, 0b01110],
        '9' => [0b01110, 0b10001, 0b10001, 0b01111, 0b00001, 0b00010, 0b01100],
        '>' => [0b10000, 0b01000, 0b00100, 0b00010, 0b00100, 0b01000, 0b10000],
        '.' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b01100, 0b01100],
        '-' => [0b00000, 0b00000, 0b00000, 0b11111, 0b00000, 0b00000, 0b00000],
        '_' => [0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b00000, 0b11111],
        ':' => [0b00000, 0b01100, 0b01100, 0b00000, 0b01100, 0b01100, 0b00000],
        '/' => [0b00001, 0b00010, 0b00010, 0b00100, 0b01000, 0b01000, 0b10000],
        '!' => [0b00100, 0b00100, 0b00100, 0b00100, 0b00100, 0b00000, 0b00100],
        '?' => [0b01110, 0b10001, 0b00001, 0b00010, 0b00100, 0b00000, 0b00100],
        '^' => [0b00100, 0b01010, 0b10001, 0b00000, 0b00000, 0b00000, 0b00000],
        _ => [0; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn demo_renders_a_test_pattern_into_devdraw() {
        let host = DesktopHost::headless(160, 120);
        let mut demo = Demo::new(160, 120);
        demo.refresh(&host);
        let frame = host.frames().take().expect("frame");
        assert_eq!((frame.width, frame.height), (160, 120));
        assert_eq!(frame.rgba.len(), 160 * 120 * 4);
        assert_eq!(&frame.rgba[..4], &TEAL[..]);
        assert_eq!(demo.pixels().unwrap(), &frame.rgba[..]);
        assert!(!frame.dirty.is_empty());
    }

    #[test]
    fn keyboard_echo_handles_del_control_and_newline() {
        let mut demo = Demo::new(80, 64);
        demo.key('a');
        demo.key('b');
        demo.key('\u{7f}');
        assert_eq!(demo.typed(), "a");
        demo.key('\u{3}');
        assert_eq!(demo.typed(), "a^C");
        demo.key('\n');
        assert_eq!(demo.typed(), "a^C|");
    }

    #[test]
    fn resize_reallocates_the_screen() {
        let mut demo = Demo::new(80, 64);
        demo.resize(200, 100);
        assert_eq!(demo.size(), (200, 100));
        assert_eq!(demo.pixels().unwrap().len(), 200 * 100 * 4);
    }
}
