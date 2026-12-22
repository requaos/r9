//! Drawing primitives over [`Image`] and the `/dev/draw` upload used by
//! every viewer.

use std::io;

use r9_draw::display::{Display, DrawTransport};

use crate::pixel::{Image, Rgba};

pub trait Draw {
    fn line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: Rgba);
    fn thick_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, thickness: i32, color: Rgba);
    fn disc(&mut self, cx: i32, cy: i32, radius: i32, color: Rgba);
    fn circle(&mut self, cx: i32, cy: i32, radius: i32, thickness: i32, color: Rgba);
    fn frame_rect(&mut self, x: i32, y: i32, w: i32, h: i32, thickness: i32, color: Rgba);
    fn text(&mut self, x: i32, y: i32, text: &str, scale: i32, color: Rgba);
    fn char(&mut self, x: i32, y: i32, ch: char, scale: i32, color: Rgba);
}

impl Draw for Image {
    fn line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: Rgba) {
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            if x0 >= 0 && y0 >= 0 {
                self.set(x0 as u32, y0 as u32, color);
            }
            if x0 == x1 && y0 == y1 {
                break;
            }
            let e2 = 2 * err;
            if e2 >= dy {
                err += dy;
                x0 += sx;
            }
            if e2 <= dx {
                err += dx;
                y0 += sy;
            }
        }
    }

    fn thick_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, thickness: i32, color: Rgba) {
        let radius = thickness / 2;
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        for step in 0..=steps {
            let x = x0 + (x1 - x0) * step / steps;
            let y = y0 + (y1 - y0) * step / steps;
            if radius <= 0 {
                self.disc(x, y, 0, color);
            } else {
                self.disc(x, y, radius, color);
            }
        }
    }

    fn disc(&mut self, cx: i32, cy: i32, radius: i32, color: Rgba) {
        if radius <= 0 {
            if cx >= 0 && cy >= 0 {
                self.set(cx as u32, cy as u32, color);
            }
            return;
        }
        let r2 = radius * radius;
        for y in -radius..=radius {
            for x in -radius..=radius {
                if x * x + y * y <= r2 && cx + x >= 0 && cy + y >= 0 {
                    self.set((cx + x) as u32, (cy + y) as u32, color);
                }
            }
        }
    }

    fn circle(&mut self, cx: i32, cy: i32, radius: i32, thickness: i32, color: Rgba) {
        if radius <= 0 {
            return;
        }
        let inner = (radius - thickness.max(1)).max(0);
        let outer2 = radius * radius;
        let inner2 = inner * inner;
        for y in -radius..=radius {
            for x in -radius..=radius {
                let distance = x * x + y * y;
                if distance <= outer2 && distance >= inner2 && cx + x >= 0 && cy + y >= 0 {
                    self.set((cx + x) as u32, (cy + y) as u32, color);
                }
            }
        }
    }

    fn frame_rect(&mut self, x: i32, y: i32, w: i32, h: i32, thickness: i32, color: Rgba) {
        let t = thickness.max(1);
        self.fill_rect(x, y, w, t, color);
        self.fill_rect(x, y + h - t, w, t, color);
        self.fill_rect(x, y + t, t, h - 2 * t, color);
        self.fill_rect(x + w - t, y + t, t, h - 2 * t, color);
    }

    fn text(&mut self, x: i32, y: i32, text: &str, scale: i32, color: Rgba) {
        let font = r9_font::UiFont::active();
        if font.has_ttf() {
            let px = font.px_for_scale(scale);
            let w = self.width as i32;
            let h = self.height as i32;
            let _ = font.draw_alpha(x, y, px, text, |px_x, px_y, alpha| {
                if px_x < 0 || px_y < 0 || px_x >= w || px_y >= h {
                    return;
                }
                if alpha == 255 {
                    self.set(px_x as u32, px_y as u32, color);
                } else {
                    let bg = self.pixel(px_x as u32, px_y as u32);
                    let a = alpha as u32;
                    let inv = 255 - a;
                    self.set(
                        px_x as u32,
                        px_y as u32,
                        Rgba::new(
                            ((color.r as u32 * a + bg.r as u32 * inv + 127) / 255) as u8,
                            ((color.g as u32 * a + bg.g as u32 * inv + 127) / 255) as u8,
                            ((color.b as u32 * a + bg.b as u32 * inv + 127) / 255) as u8,
                        ),
                    );
                }
            });
            return;
        }
        let step = 6 * scale.max(1);
        for (index, ch) in text.chars().enumerate() {
            self.char(x + index as i32 * step, y, ch, scale, color);
        }
    }

    fn char(&mut self, x: i32, y: i32, ch: char, scale: i32, color: Rgba) {
        let rows = glyph(ch);
        let scale = scale.max(1);
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if bits & (1 << (4 - col)) != 0 {
                    self.fill_rect(x + col * scale, y + row as i32 * scale, scale, scale, color);
                }
            }
        }
    }
}

pub fn text_width(text: &str, scale: i32) -> i32 {
    let font = r9_font::UiFont::active();
    if let Some(w) = font.measure_width(font.px_for_scale(scale), text) {
        return w;
    }
    text.chars().count() as i32 * 6 * scale.max(1)
}

/// Upload an image to the display's screen and flush.
pub fn paint<T: DrawTransport + 'static>(
    display: &mut Display<T>,
    image: &Image,
) -> io::Result<()> {
    let rect = display.screen_rect();
    if rect.dx() != image.width as i32 || rect.dy() != image.height as i32 {
        return Err(io::Error::new(io::ErrorKind::InvalidInput, "image and screen sizes differ"));
    }
    display.screen.load_rgba(rect, &image.wire_rgba())?;
    display.flush()
}

/// Builtin 5×7 rows (bit 4 = leftmost column); all zero when the rune has no glyph.
pub fn glyph_rows(ch: char) -> [u8; 7] {
    glyph(ch)
}

fn glyph(ch: char) -> [u8; 7] {
    match ch {
        'a' => return [0x00, 0x00, 0x0E, 0x01, 0x0F, 0x11, 0x0F],
        'b' => return [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x1E],
        'c' => return [0x00, 0x00, 0x0E, 0x11, 0x10, 0x11, 0x0E],
        'd' => return [0x01, 0x01, 0x0F, 0x11, 0x11, 0x11, 0x0F],
        'e' => return [0x00, 0x00, 0x0E, 0x11, 0x1F, 0x10, 0x0E],
        'f' => return [0x06, 0x08, 0x1E, 0x08, 0x08, 0x08, 0x08],
        'g' => return [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'h' => return [0x10, 0x10, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'i' => return [0x04, 0x00, 0x0C, 0x04, 0x04, 0x04, 0x0E],
        'j' => return [0x02, 0x00, 0x06, 0x02, 0x02, 0x12, 0x0C],
        'k' => return [0x10, 0x10, 0x12, 0x14, 0x18, 0x14, 0x12],
        'l' => return [0x0C, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'm' => return [0x00, 0x00, 0x1A, 0x15, 0x15, 0x15, 0x15],
        'n' => return [0x00, 0x00, 0x1E, 0x11, 0x11, 0x11, 0x11],
        'o' => return [0x00, 0x00, 0x0E, 0x11, 0x11, 0x11, 0x0E],
        'p' => return [0x00, 0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10],
        'q' => return [0x00, 0x0F, 0x11, 0x11, 0x0F, 0x01, 0x01],
        'r' => return [0x00, 0x00, 0x16, 0x19, 0x10, 0x10, 0x10],
        's' => return [0x00, 0x00, 0x0F, 0x10, 0x0E, 0x01, 0x1E],
        't' => return [0x08, 0x08, 0x1E, 0x08, 0x08, 0x08, 0x06],
        'u' => return [0x00, 0x00, 0x11, 0x11, 0x11, 0x13, 0x0D],
        'v' => return [0x00, 0x00, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'w' => return [0x00, 0x00, 0x11, 0x11, 0x15, 0x15, 0x0A],
        'x' => return [0x00, 0x00, 0x11, 0x0A, 0x04, 0x0A, 0x11],
        'y' => return [0x00, 0x11, 0x11, 0x11, 0x0F, 0x01, 0x0E],
        'z' => return [0x00, 0x00, 0x1F, 0x02, 0x04, 0x08, 0x1F],
        _ => {}
    }
    let ch = ch.to_ascii_uppercase();
    match ch {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '.' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x0C, 0x0C],
        ',' => [0x00, 0x00, 0x00, 0x00, 0x0C, 0x04, 0x08],
        ':' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x0C, 0x00],
        ';' => [0x00, 0x0C, 0x0C, 0x00, 0x0C, 0x04, 0x08],
        '-' => [0x00, 0x00, 0x00, 0x1F, 0x00, 0x00, 0x00],
        '_' => [0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x1F],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '\\' => [0x10, 0x08, 0x08, 0x04, 0x02, 0x02, 0x01],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '+' => [0x00, 0x04, 0x04, 0x1F, 0x04, 0x04, 0x00],
        '=' => [0x00, 0x00, 0x1F, 0x00, 0x1F, 0x00, 0x00],
        '*' => [0x00, 0x0A, 0x04, 0x1F, 0x04, 0x0A, 0x00],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x00, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x00, 0x04],
        '\'' => [0x04, 0x04, 0x08, 0x00, 0x00, 0x00, 0x00],
        '"' => [0x0A, 0x0A, 0x00, 0x00, 0x00, 0x00, 0x00],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '$' => [0x04, 0x0F, 0x14, 0x0E, 0x05, 0x1E, 0x04],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '&' => [0x0C, 0x12, 0x14, 0x08, 0x15, 0x12, 0x0D],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        '@' => [0x0E, 0x11, 0x01, 0x0D, 0x15, 0x15, 0x0E],
        '^' => [0x04, 0x0A, 0x11, 0x00, 0x00, 0x00, 0x00],
        '`' => [0x08, 0x04, 0x00, 0x00, 0x00, 0x00, 0x00],
        '~' => [0x00, 0x00, 0x08, 0x15, 0x02, 0x00, 0x00],
        _ => [0; 7],
    }
}

#[cfg(test)]
mod tests {
    use super::{Draw, paint, text_width};
    use crate::pixel::{Image, Rgba};
    use r9_draw::color::RGBA32;
    use r9_draw::display::Display;
    use r9_draw::geom::Rectangle;
    use std::cell::RefCell;
    use std::io;
    use std::rc::Rc;

    #[derive(Clone, Default)]
    struct Recording(Rc<RefCell<Vec<u8>>>);

    impl r9_draw::display::DrawTransport for Recording {
        fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
            self.0.borrow_mut().extend_from_slice(bytes);
            Ok(())
        }
    }

    #[test]
    fn primitives_and_text_draw_inside_the_raster() {
        let mut image = Image::new(64, 64);
        image.line(0, 0, 63, 63, Rgba::RED);
        assert_eq!(image.pixel(32, 32), Rgba::RED);
        image.disc(10, 10, 3, Rgba::GREEN);
        assert_eq!(image.pixel(10, 10), Rgba::GREEN);
        image.circle(10, 10, 6, 1, Rgba::BLUE);
        image.frame_rect(40, 40, 10, 10, 1, Rgba::WHITE);
        image.text(2, 30, "A1", 1, Rgba::WHITE);
        assert_eq_text(image);
        assert_eq!(text_width("A1", 1), 12);
    }

    fn assert_eq_text(image: Image) {
        assert!(image.pixels.contains(&Rgba::WHITE));
    }

    #[test]
    fn glyph_rows_match_the_bitmap_text_path() {
        assert_eq!(super::glyph_rows('A'), [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11]);
        assert_eq!(super::glyph_rows('\u{2603}'), [0; 7]);
        for ch in ['k', 'Q', '7', '@'] {
            let mut image = Image::new(5, 7);
            image.char(0, 0, ch, 1, Rgba::WHITE);
            let rows = super::glyph_rows(ch);
            for y in 0..7 {
                for x in 0..5 {
                    let ink = rows[y as usize] & (1 << (4 - x)) != 0;
                    assert_eq!(image.pixel(x, y) == Rgba::WHITE, ink, "{ch} at {x},{y}");
                }
            }
        }
    }

    #[test]
    fn lowercase_console_text_is_not_folded_to_uppercase() {
        let mut lower = Image::new(8, 8);
        let mut upper = Image::new(8, 8);
        lower.text(0, 0, "a", 1, Rgba::WHITE);
        upper.text(0, 0, "A", 1, Rgba::WHITE);
        assert_ne!(lower, upper);
    }

    #[test]
    fn paint_loads_the_screen_and_flushes_without_an_offscreen_image() {
        let recording = Recording::default();
        let mut display =
            Display::new(recording.clone(), Rectangle::from_coords(0, 0, 16, 16), RGBA32);
        let image = Image::filled(16, 16, Rgba::RED);
        paint(&mut display, &image).unwrap();
        let bytes = recording.0.borrow();
        assert_eq!(bytes.first(), Some(&b'y'));
        assert_eq!(bytes.last(), Some(&b'v'));
    }
}
