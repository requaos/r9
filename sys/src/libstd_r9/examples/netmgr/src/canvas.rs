//! A tiny RGBA pixel canvas and raster primitives, following the guitools
//! canvas conventions (packed row-major RGBA, 5x7 builtin glyphs, clipped
//! line/rect/disc primitives).  The live window uploads the finished
//! canvas through `r9-draw`.

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct Rgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl Rgba {
    pub const TRANSPARENT: Rgba = Rgba { r: 0, g: 0, b: 0, a: 0 };
    pub const BLACK: Rgba = Rgba { r: 0, g: 0, b: 0, a: 255 };
    pub const WHITE: Rgba = Rgba { r: 255, g: 255, b: 255, a: 255 };

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    #[allow(clippy::self_named_constructors)]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Canvas {
    pub width: i32,
    pub height: i32,
    pub pixels: Vec<Rgba>,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Self {
        let w = width.max(0);
        let h = height.max(0);
        Self { width: w, height: h, pixels: vec![Rgba::TRANSPARENT; (w * h) as usize] }
    }

    pub fn filled(width: i32, height: i32, color: Rgba) -> Self {
        let mut canvas = Self::new(width, height);
        canvas.clear(color);
        canvas
    }

    pub fn clear(&mut self, color: Rgba) {
        self.pixels.fill(color);
    }

    pub fn in_bounds(&self, x: i32, y: i32) -> bool {
        x >= 0 && y >= 0 && x < self.width && y < self.height
    }

    pub fn pixel(&self, x: i32, y: i32) -> Rgba {
        if self.in_bounds(x, y) {
            self.pixels[(y * self.width + x) as usize]
        } else {
            Rgba::TRANSPARENT
        }
    }

    pub fn set(&mut self, x: i32, y: i32, color: Rgba) {
        if self.in_bounds(x, y) {
            self.pixels[(y * self.width + x) as usize] = color;
        }
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgba) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = x.saturating_add(w).min(self.width).max(0);
        let y1 = y.saturating_add(h).min(self.height).max(0);
        for py in y0..y1 {
            for px in x0..x1 {
                self.pixels[(py * self.width + px) as usize] = color;
            }
        }
    }

    pub fn frame_rect(&mut self, x: i32, y: i32, w: i32, h: i32, thickness: i32, color: Rgba) {
        if w <= 0 || h <= 0 {
            return;
        }
        let t = thickness.max(1);
        self.fill_rect(x, y, w, t, color);
        self.fill_rect(x, y + h - t, w, t, color);
        self.fill_rect(x, y + t, t, h - 2 * t, color);
        self.fill_rect(x + w - t, y + t, t, h - 2 * t, color);
    }

    pub fn line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: Rgba) {
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            self.set(x0, y0, color);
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

    pub fn thick_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, thickness: i32, color: Rgba) {
        let radius = thickness / 2;
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        for step in 0..=steps {
            let x = x0 + (x1 - x0) * step / steps;
            let y = y0 + (y1 - y0) * step / steps;
            self.disc(x, y, radius, color);
        }
    }

    pub fn disc(&mut self, cx: i32, cy: i32, radius: i32, color: Rgba) {
        if radius <= 0 {
            self.set(cx, cy, color);
            return;
        }
        let r2 = radius * radius;
        for y in -radius..=radius {
            for x in -radius..=radius {
                if x * x + y * y <= r2 {
                    self.set(cx + x, cy + y, color);
                }
            }
        }
    }

    pub fn circle(&mut self, cx: i32, cy: i32, radius: i32, thickness: i32, color: Rgba) {
        if radius <= 0 {
            return;
        }
        let inner = (radius - thickness.max(1)).max(0);
        let outer2 = radius * radius;
        let inner2 = inner * inner;
        for y in -radius..=radius {
            for x in -radius..=radius {
                let distance = x * x + y * y;
                if distance <= outer2 && distance >= inner2 {
                    self.set(cx + x, cy + y, color);
                }
            }
        }
    }

    pub fn text(&mut self, x: i32, y: i32, text: &str, scale: i32, color: Rgba) {
        let font = r9_font::UiFont::active();
        if font.has_ttf() {
            let px = font.px_for_scale(scale);
            let _ = font.draw_alpha(x, y, px, text, |px_x, px_y, alpha| {
                if !self.in_bounds(px_x, px_y) {
                    return;
                }
                if alpha == 255 {
                    self.set(px_x, px_y, color);
                } else {
                    let bg = self.pixel(px_x, px_y);
                    let a = alpha as u32;
                    let inv = 255 - a;
                    self.set(
                        px_x,
                        px_y,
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
        let scale = scale.max(1);
        for (index, ch) in text.chars().enumerate() {
            self.char(x + index as i32 * 6 * scale, y, ch, scale, color);
        }
    }

    pub fn char(&mut self, x: i32, y: i32, ch: char, scale: i32, color: Rgba) {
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

    /// Copy `src` onto this canvas at `(x, y)`, skipping transparent pixels.
    pub fn blit(&mut self, src: &Canvas, x: i32, y: i32, scale: i32) {
        let scale = scale.max(1);
        for sy in 0..src.height {
            for sx in 0..src.width {
                let pixel = src.pixel(sx, sy);
                if pixel.a == 0 {
                    continue;
                }
                let dx = x + sx * scale;
                let dy = y + sy * scale;
                if scale == 1 {
                    self.set(dx, dy, pixel);
                } else {
                    self.fill_rect(dx, dy, scale, scale, pixel);
                }
            }
        }
    }

    pub fn to_rgba_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for p in &self.pixels {
            out.extend_from_slice(&[p.r, p.g, p.b, p.a]);
        }
        out
    }

    /// Number of pixels whose RGBA differs between two same-sized canvases.
    pub fn diff_pixels(&self, other: &Canvas) -> usize {
        if self.width != other.width || self.height != other.height {
            return self.pixels.len().max(other.pixels.len());
        }
        self.pixels.iter().zip(other.pixels.iter()).filter(|(a, b)| a != b).count()
    }

    pub fn has_color(&self, color: Rgba) -> bool {
        self.pixels.contains(&color)
    }

    pub fn count_color(&self, color: Rgba) -> usize {
        self.pixels.iter().filter(|p| **p == color).count()
    }
}

pub fn text_width(text: &str, scale: i32) -> i32 {
    let font = r9_font::UiFont::active();
    if let Some(w) = font.measure_width(font.px_for_scale(scale), text) {
        return w;
    }
    text.chars().count() as i32 * 6 * scale.max(1)
}

pub fn fit_text(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    let count = text.chars().count();
    if count <= max_chars {
        return text.to_string();
    }
    if max_chars <= 2 {
        return text.chars().take(max_chars).collect();
    }
    let mut out: String = text.chars().take(max_chars - 2).collect();
    out.push_str("..");
    out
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
    use super::*;

    #[test]
    fn canvas_primitives_clip_and_draw() {
        let mut canvas = Canvas::new(32, 32);
        canvas.fill_rect(2, 2, 10, 10, Rgba::WHITE);
        assert_eq!(canvas.pixel(5, 5), Rgba::WHITE);
        assert_eq!(canvas.pixel(20, 20), Rgba::TRANSPARENT);
        canvas.line(0, 0, 20, 20, Rgba::new(255, 0, 0));
        assert_eq!(canvas.pixel(20, 20), Rgba::new(255, 0, 0));
        canvas.text(0, 24, "Hi", 1, Rgba::new(0, 255, 0));
        assert!(canvas.has_color(Rgba::new(0, 255, 0)));
        let rgba = canvas.to_rgba_bytes();
        assert_eq!(rgba.len(), 32 * 32 * 4);
    }
}
