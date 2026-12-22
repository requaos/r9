//! A CPU raster used by every game renderer before it is uploaded to
//! `/dev/draw` as one image.

/// Red, green, blue and alpha.
#[derive(Copy, Clone, Debug, Default)]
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
    pub const RED: Rgba = Rgba { r: 220, g: 40, b: 40, a: 255 };
    pub const GREEN: Rgba = Rgba { r: 40, g: 180, b: 60, a: 255 };
    pub const BLUE: Rgba = Rgba { r: 50, g: 90, b: 220, a: 255 };
    pub const YELLOW: Rgba = Rgba { r: 235, g: 200, b: 40, a: 255 };
    pub const ORANGE: Rgba = Rgba { r: 235, g: 130, b: 30, a: 255 };
    pub const GREY: Rgba = Rgba { r: 128, g: 128, b: 128, a: 255 };
    pub const DARK: Rgba = Rgba { r: 24, g: 24, b: 32, a: 255 };

    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn with_alpha(self, a: u8) -> Self {
        Self { a, ..self }
    }

    /// RGBA packed into one word.
    pub const fn rgb(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    /// Blend `src` over this colour, honouring both alphas.
    pub fn over(self, src: Rgba) -> Rgba {
        let sa = src.a as u32;
        if sa == 255 || self.a == 0 {
            return src;
        }
        if sa == 0 {
            return self;
        }
        let da = (self.a as u32).saturating_mul(255 - sa) / 255;
        let out_a = sa + da;
        if out_a == 0 {
            return Rgba::TRANSPARENT;
        }
        let mix = |s: u8, d: u8| -> u8 {
            ((s as u32 * sa + d as u32 * da) / out_a).min(255) as u8
        };
        Rgba { r: mix(src.r, self.r), g: mix(src.g, self.g), b: mix(src.b, self.b), a: out_a as u8 }
    }
}

impl PartialEq for Rgba {
    fn eq(&self, other: &Self) -> bool {
        self.r == other.r && self.g == other.g && self.b == other.b && self.a == other.a
    }
}

impl Eq for Rgba {}

/// A width-by-height RGBA raster.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Canvas {
    width: i32,
    height: i32,
    pixels: Vec<Rgba>,
}

impl Canvas {
    pub fn new(width: i32, height: i32) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        Self { width, height, pixels: vec![Rgba::BLACK; (width * height) as usize] }
    }

    #[inline]
    pub fn width(&self) -> i32 {
        self.width
    }

    #[inline]
    pub fn height(&self) -> i32 {
        self.height
    }

    #[inline]
    pub fn pixels(&self) -> &[Rgba] {
        &self.pixels
    }

    #[inline]
    pub fn pixel(&self, x: i32, y: i32) -> Option<Rgba> {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return None;
        }
        self.pixels.get((y * self.width + x) as usize).copied()
    }

    pub fn set(&mut self, x: i32, y: i32, color: Rgba) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        if let Some(slot) = self.pixels.get_mut((y * self.width + x) as usize) {
            *slot = color;
        }
    }

    pub fn blend(&mut self, x: i32, y: i32, color: Rgba) {
        if let Some(dst) = self.pixel(x, y) {
            self.set(x, y, dst.over(color));
        }
    }

    pub fn clear(&mut self, color: Rgba) {
        for pixel in &mut self.pixels {
            *pixel = color;
        }
    }

    /// Fill a half-open rectangle, clipped to the canvas.
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgba) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x.saturating_add(w)).min(self.width);
        let y1 = (y.saturating_add(h)).min(self.height);
        for row in y0..y1 {
            for col in x0..x1 {
                if let Some(slot) = self.pixels.get_mut((row * self.width + col) as usize) {
                    *slot = color;
                }
            }
        }
    }

    pub fn blend_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgba) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = (x.saturating_add(w)).min(self.width);
        let y1 = (y.saturating_add(h)).min(self.height);
        for row in y0..y1 {
            for col in x0..x1 {
                if let Some(slot) = self.pixels.get_mut((row * self.width + col) as usize) {
                    *slot = slot.over(color);
                }
            }
        }
    }

    pub fn frame_rect(&mut self, x: i32, y: i32, w: i32, h: i32, t: i32, color: Rgba) {
        let t = t.max(1);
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

    pub fn thick_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, t: i32, color: Rgba) {
        let r = (t / 2).max(0);
        if r == 0 {
            self.line(x0, y0, x1, y1, color);
            return;
        }
        let steps = (x1 - x0).abs().max((y1 - y0).abs()).max(1);
        for i in 0..=steps {
            let x = x0 + (x1 - x0) * i / steps;
            let y = y0 + (y1 - y0) * i / steps;
            self.disc(x, y, r, color);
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
                let d2 = x * x + y * y;
                if d2 <= outer2 && d2 >= inner2 {
                    self.set(cx + x, cy + y, color);
                }
            }
        }
    }

    pub fn blit(&mut self, src: &Canvas, dx: i32, dy: i32) {
        for y in 0..src.height {
            for x in 0..src.width {
                if let Some(pixel) = src.pixel(x, y) {
                    self.blend(dx + x, dy + y, pixel);
                }
            }
        }
    }

    /// Draw one character in the built-in 5x7 cell, scaled by `scale`.
    pub fn char(&mut self, x: i32, y: i32, ch: char, scale: i32, color: Rgba) {
        let rows = glyph(ch);
        let scale = scale.max(1);
        for (row, bits) in rows.iter().enumerate() {
            for col in 0..5 {
                if bits & (1 << (4 - col)) != 0 {
                    self.fill_rect(
                        x + col * scale,
                        y + row as i32 * scale,
                        scale,
                        scale,
                        color,
                    );
                }
            }
        }
    }

    pub fn text(&mut self, x: i32, y: i32, text: &str, scale: i32, color: Rgba) {
        let font = r9_font::UiFont::active();
        if font.has_ttf() {
            let px = font.px_for_scale(scale);
            let _ = font.draw_alpha(x, y, px, text, |px_x, px_y, alpha| {
                let a = ((color.a as u32 * alpha as u32 + 127) / 255) as u8;
                if a != 0 {
                    self.blend(px_x, px_y, color.with_alpha(a));
                }
            });
            return;
        }
        let step = 6 * scale.max(1);
        for (i, ch) in text.chars().enumerate() {
            self.char(x + i as i32 * step, y, ch, scale, color);
        }
    }

    pub fn text_width(text: &str, scale: i32) -> i32 {
        let font = r9_font::UiFont::active();
        if let Some(w) = font.measure_width(font.px_for_scale(scale), text) {
            return w;
        }
        text.chars().count() as i32 * 6 * scale.max(1)
    }

    /// The raster as B,G,R,A bytes, Plan 9 `a8r8g8b8` memory order.
    pub fn wire_bgra(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for pixel in &self.pixels {
            out.push(pixel.b);
            out.push(pixel.g);
            out.push(pixel.r);
            out.push(pixel.a);
        }
        out
    }

    /// The raster as straight R,G,B,A bytes, the raster `Image::load_rgba` packs.
    pub fn wire_rgba(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for pixel in &self.pixels {
            out.push(pixel.r);
            out.push(pixel.g);
            out.push(pixel.b);
            out.push(pixel.a);
        }
        out
    }
}

fn glyph(ch: char) -> [u8; 7] {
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
    use super::{Canvas, Rgba};

    #[test]
    fn geometry_is_clipped_and_half_open() {
        let mut c = Canvas::new(8, 8);
        c.fill_rect(2, 2, 3, 3, Rgba::RED);
        assert_eq!(c.pixel(2, 2), Some(Rgba::RED));
        assert_eq!(c.pixel(4, 4), Some(Rgba::RED));
        assert_eq!(c.pixel(5, 5), Some(Rgba::BLACK));
        assert_eq!(c.pixel(-1, 0), None);
        c.fill_rect(-5, -5, 10, 10, Rgba::GREEN);
        assert_eq!(c.pixel(0, 0), Some(Rgba::GREEN));
        c.line(0, 0, 7, 7, Rgba::BLUE);
        assert_eq!(c.pixel(3, 3), Some(Rgba::BLUE));
        c.disc(4, 4, 1, Rgba::WHITE);
        assert_eq!(c.pixel(4, 4), Some(Rgba::WHITE));
    }

    #[test]
    fn text_advances_six_pixels_per_cell_and_packs_bgra() {
        let mut c = Canvas::new(32, 16);
        c.text(0, 0, "HI", 1, Rgba::WHITE);
        assert_ne!(c.pixel(0, 0), Some(Rgba::BLACK));
        assert_eq!(Canvas::text_width("HI", 1), 12);
        let bytes = c.wire_bgra();
        assert_eq!(bytes.len(), 32 * 16 * 4);
        assert_eq!(&bytes[4..8], &[0, 0, 0, 255]);
    }

    #[test]
    fn alpha_blending_respects_opacity() {
        let opaque = Rgba::BLACK.over(Rgba { r: 255, g: 255, b: 255, a: 128 });
        assert!(opaque.r > 100 && opaque.r < 160);
        assert_eq!(Rgba::BLACK.over(Rgba::RED), Rgba::RED);
        assert_eq!(Rgba::BLACK.over(Rgba::TRANSPARENT), Rgba::BLACK);
        assert_eq!(Rgba::new(1, 2, 3).rgb(), 0x0001_0203);
    }
}
