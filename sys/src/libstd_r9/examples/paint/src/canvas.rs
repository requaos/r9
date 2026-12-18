//! Pure RGBA canvas, drawing tools, bounded undo/redo and palette hit-testing.

pub const DEFAULT_WIDTH: u32 = 640;
pub const DEFAULT_HEIGHT: u32 = 480;
pub const MAX_UNDO: usize = 32;
pub const MIN_BRUSH_RADIUS: i32 = 1;
pub const MAX_BRUSH_RADIUS: i32 = 32;
pub const MIN_ZOOM: i32 = 1;
pub const MAX_ZOOM: i32 = 16;
pub const PALETTE_HEIGHT: i32 = 24;

#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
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

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub const fn from_rgb(rgb: u32) -> Self {
        Self {
            r: (rgb >> 16) as u8,
            g: (rgb >> 8) as u8,
            b: rgb as u8,
            a: 255,
        }
    }

    pub const fn rgb(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }
}

/// Classic 16-colour palette shown in the strip along the bottom edge.
pub const PALETTE: [Rgba; 16] = [
    Rgba::from_rgb(0x000000),
    Rgba::from_rgb(0x800000),
    Rgba::from_rgb(0x008000),
    Rgba::from_rgb(0x808000),
    Rgba::from_rgb(0x000080),
    Rgba::from_rgb(0x800080),
    Rgba::from_rgb(0x008080),
    Rgba::from_rgb(0xC0C0C0),
    Rgba::from_rgb(0x808080),
    Rgba::from_rgb(0xFF0000),
    Rgba::from_rgb(0x00FF00),
    Rgba::from_rgb(0xFFFF00),
    Rgba::from_rgb(0x0000FF),
    Rgba::from_rgb(0xFF00FF),
    Rgba::from_rgb(0x00FFFF),
    Rgba::from_rgb(0xFFFFFF),
];

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Tool {
    Brush,
    Line,
    Rect,
    Circle,
    Fill,
    Eyedropper,
    Eraser,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Canvas {
    width: u32,
    height: u32,
    pixels: Vec<Rgba>,
    undo: Vec<Vec<Rgba>>,
    redo: Vec<Vec<Rgba>>,
}

pub fn clamp_zoom(zoom: i32) -> i32 {
    zoom.clamp(MIN_ZOOM, MAX_ZOOM)
}

pub fn clamp_radius(radius: i32) -> i32 {
    radius.clamp(MIN_BRUSH_RADIUS, MAX_BRUSH_RADIUS)
}

/// Half-open screen bounds `(x0, y0, x1, y1)` of palette swatch `index`.
pub fn palette_swatch_bounds(
    index: usize,
    screen_width: i32,
    screen_height: i32,
) -> (i32, i32, i32, i32) {
    let n = PALETTE.len() as i32;
    let x0 = (index as i32) * screen_width / n;
    let x1 = (index as i32 + 1) * screen_width / n;
    (x0, screen_height - PALETTE_HEIGHT, x1, screen_height)
}

pub fn palette_swatch_at(
    x: i32,
    y: i32,
    screen_width: i32,
    screen_height: i32,
) -> Option<usize> {
    if screen_width <= 0 || screen_height <= 0 {
        return None;
    }
    (0..PALETTE.len()).find(|&i| {
        let (x0, y0, x1, y1) = palette_swatch_bounds(i, screen_width, screen_height);
        x >= x0 && x < x1 && y >= y0 && y < y1
    })
}

impl Default for Canvas {
    fn default() -> Self {
        Self::new(DEFAULT_WIDTH, DEFAULT_HEIGHT)
    }
}

impl Canvas {
    pub fn new(width: u32, height: u32) -> Self {
        let width = width.max(1);
        let height = height.max(1);
        Self {
            width,
            height,
            pixels: vec![Rgba::WHITE; width as usize * height as usize],
            undo: Vec::new(),
            redo: Vec::new(),
        }
    }

    pub fn from_pixels(width: u32, height: u32, pixels: Vec<Rgba>) -> Result<Self, String> {
        if width == 0 || height == 0 {
            return Err("canvas dimensions must be non-zero".into());
        }
        let expected = (width as usize)
            .checked_mul(height as usize)
            .ok_or_else(|| "canvas dimensions overflow".to_string())?;
        if pixels.len() != expected {
            return Err(format!(
                "pixel buffer has {} entries, expected {expected}",
                pixels.len()
            ));
        }
        Ok(Self { width, height, pixels, undo: Vec::new(), redo: Vec::new() })
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn pixels(&self) -> &[Rgba] {
        &self.pixels
    }

    pub fn rgba_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 4);
        for p in &self.pixels {
            out.extend_from_slice(&[p.r, p.g, p.b, p.a]);
        }
        out
    }

    pub fn clone_pixels(&self) -> Vec<Rgba> {
        self.pixels.clone()
    }

    pub fn replace_pixels(&mut self, pixels: Vec<Rgba>) {
        assert_eq!(pixels.len(), self.pixels.len(), "replacement pixel count mismatch");
        self.pixels = pixels;
    }

    pub fn pixel(&self, x: i32, y: i32) -> Option<Rgba> {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return None;
        }
        Some(self.pixels[y as usize * self.width as usize + x as usize])
    }

    pub fn set_pixel(&mut self, x: i32, y: i32, color: Rgba) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        self.pixels[y as usize * self.width as usize + x as usize] = color;
    }

    pub fn fill_all(&mut self, color: Rgba) {
        self.pixels.fill(color);
    }

    pub fn checkpoint(&mut self) {
        if self.undo.len() >= MAX_UNDO {
            self.undo.remove(0);
        }
        self.undo.push(self.pixels.clone());
        self.redo.clear();
    }

    pub fn undo(&mut self) -> bool {
        let Some(prev) = self.undo.pop() else {
            return false;
        };
        if self.redo.len() >= MAX_UNDO {
            self.redo.remove(0);
        }
        let current = std::mem::replace(&mut self.pixels, prev);
        self.redo.push(current);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(next) = self.redo.pop() else {
            return false;
        };
        if self.undo.len() >= MAX_UNDO {
            self.undo.remove(0);
        }
        let current = std::mem::replace(&mut self.pixels, next);
        self.undo.push(current);
        true
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    pub fn clear(&mut self, color: Rgba) {
        self.checkpoint();
        self.fill_all(color);
    }

    pub fn brush_dab(&mut self, cx: i32, cy: i32, radius: i32, color: Rgba) {
        let r = clamp_radius(radius);
        let r2 = r * r;
        for dy in -r..=r {
            for dx in -r..=r {
                if dx * dx + dy * dy <= r2 {
                    self.set_pixel(cx + dx, cy + dy, color);
                }
            }
        }
    }

    pub fn brush_stroke(&mut self, from: (i32, i32), to: (i32, i32), radius: i32, color: Rgba) {
        let r = clamp_radius(radius);
        let (mut x0, mut y0) = from;
        let (x1, y1) = to;
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            self.brush_dab(x0, y0, r, color);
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

    pub fn stroke_line(&mut self, mut x0: i32, mut y0: i32, x1: i32, y1: i32, color: Rgba) {
        let dx = (x1 - x0).abs();
        let sx = if x0 < x1 { 1 } else { -1 };
        let dy = -(y1 - y0).abs();
        let sy = if y0 < y1 { 1 } else { -1 };
        let mut err = dx + dy;
        loop {
            self.set_pixel(x0, y0, color);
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

    pub fn stroke_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: Rgba) {
        let (xa, xb) = (x0.min(x1), x0.max(x1));
        let (ya, yb) = (y0.min(y1), y0.max(y1));
        for x in xa..=xb {
            self.set_pixel(x, ya, color);
            self.set_pixel(x, yb, color);
        }
        for y in ya..=yb {
            self.set_pixel(xa, y, color);
            self.set_pixel(xb, y, color);
        }
    }

    pub fn stroke_circle(&mut self, cx: i32, cy: i32, radius: i32, color: Rgba) {
        if radius < 0 {
            return;
        }
        let mut x = radius;
        let mut y = 0;
        let mut err = 1 - radius;
        while x >= y {
            for (dx, dy) in [
                (x, y),
                (y, x),
                (-y, x),
                (-x, y),
                (-x, -y),
                (-y, -x),
                (y, -x),
                (x, -y),
            ] {
                self.set_pixel(cx + dx, cy + dy, color);
            }
            y += 1;
            if err < 0 {
                err += 2 * y + 1;
            } else {
                x -= 1;
                err += 2 * (y - x) + 1;
            }
        }
    }

    pub fn flood_fill(&mut self, x: i32, y: i32, color: Rgba) -> usize {
        let Some(target) = self.pixel(x, y) else {
            return 0;
        };
        if target == color {
            return 0;
        }
        let w = self.width as i32;
        let h = self.height as i32;
        let mut stack = vec![(x, y)];
        let mut changed = 0usize;
        while let Some((sx, sy)) = stack.pop() {
            if self.pixel(sx, sy) != Some(target) {
                continue;
            }
            let mut left = sx;
            while left > 0 && self.pixel(left - 1, sy) == Some(target) {
                left -= 1;
            }
            let mut right = sx;
            while right + 1 < w && self.pixel(right + 1, sy) == Some(target) {
                right += 1;
            }
            for px in left..=right {
                self.set_pixel(px, sy, color);
                changed += 1;
            }
            for ny in [sy - 1, sy + 1] {
                if ny < 0 || ny >= h {
                    continue;
                }
                let mut px = left;
                while px <= right {
                    if self.pixel(px, ny) == Some(target) {
                        stack.push((px, ny));
                        while px <= right && self.pixel(px, ny) == Some(target) {
                            px += 1;
                        }
                    } else {
                        px += 1;
                    }
                }
            }
        }
        changed
    }

    pub fn eyedrop(&self, x: i32, y: i32) -> Option<Rgba> {
        self.pixel(x, y)
    }

    pub fn paint_brush_stroke(
        &mut self,
        from: (i32, i32),
        to: (i32, i32),
        radius: i32,
        color: Rgba,
    ) {
        self.checkpoint();
        self.brush_stroke(from, to, radius, color);
    }

    pub fn paint_line(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: Rgba) {
        self.checkpoint();
        self.stroke_line(x0, y0, x1, y1, color);
    }

    pub fn paint_rect(&mut self, x0: i32, y0: i32, x1: i32, y1: i32, color: Rgba) {
        self.checkpoint();
        self.stroke_rect(x0, y0, x1, y1, color);
    }

    pub fn paint_circle(&mut self, cx: i32, cy: i32, radius: i32, color: Rgba) {
        self.checkpoint();
        self.stroke_circle(cx, cy, radius, color);
    }

    pub fn paint_fill(&mut self, x: i32, y: i32, color: Rgba) -> usize {
        match self.pixel(x, y) {
            Some(target) if target != color => {
                self.checkpoint();
                self.flood_fill(x, y, color)
            }
            _ => 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: Rgba = Rgba::new(255, 0, 0);
    const GREEN: Rgba = Rgba::new(0, 255, 0);
    const BLUE: Rgba = Rgba::new(0, 0, 255);
    const BLACK: Rgba = Rgba::BLACK;

    #[test]
    fn brush_stroke_rasterizes_connected_dabs() {
        let mut canvas = Canvas::new(64, 64);
        canvas.fill_all(Rgba::WHITE);
        canvas.brush_stroke((5, 10), (30, 20), 2, RED);
        assert_eq!(canvas.pixel(5, 10), Some(RED));
        assert_eq!(canvas.pixel(30, 20), Some(RED));
        assert_eq!(canvas.pixel(5, 11), Some(RED));
        assert_eq!(canvas.pixel(5, 13), Some(Rgba::WHITE));
        assert_eq!(canvas.pixel(5, 12), Some(RED));
        for x in 5..=30 {
            let y = 10 + ((x - 5) * 10) / 25;
            let found = (-2..=2)
                .any(|dy| canvas.pixel(x, y + dy).is_some_and(|p| p != Rgba::WHITE));
            assert!(found, "brush stroke has a gap at x={x}");
        }
        assert_eq!(canvas.pixel(0, 0), Some(Rgba::WHITE));
    }

    #[test]
    fn brush_radius_is_clamped_to_supported_range() {
        let mut canvas = Canvas::new(128, 128);
        canvas.fill_all(Rgba::WHITE);
        canvas.brush_dab(64, 64, 0, RED);
        assert_eq!(canvas.pixel(64, 64), Some(RED));
        assert_eq!(canvas.pixel(64 + 2, 64), Some(Rgba::WHITE));

        canvas.fill_all(Rgba::WHITE);
        canvas.brush_dab(64, 64, 1000, BLUE);
        assert_eq!(canvas.pixel(64 + 32, 64), Some(BLUE));
        assert_eq!(canvas.pixel(64 + 34, 64), Some(Rgba::WHITE));
        assert_eq!(clamp_radius(0), 1);
        assert_eq!(clamp_radius(33), 32);
    }

    #[test]
    fn line_rect_and_circle_rasterize() {
        let mut canvas = Canvas::new(64, 64);
        canvas.fill_all(Rgba::WHITE);
        canvas.stroke_line(1, 1, 5, 1, RED);
        for x in 1..=5 {
            assert_eq!(canvas.pixel(x, 1), Some(RED));
        }
        assert_eq!(canvas.pixel(0, 1), Some(Rgba::WHITE));
        assert_eq!(canvas.pixel(6, 1), Some(Rgba::WHITE));

        canvas.stroke_rect(10, 10, 14, 13, BLUE);
        assert_eq!(canvas.pixel(10, 10), Some(BLUE));
        assert_eq!(canvas.pixel(14, 13), Some(BLUE));
        assert_eq!(canvas.pixel(12, 10), Some(BLUE));
        assert_eq!(canvas.pixel(10, 12), Some(BLUE));
        assert_eq!(canvas.pixel(12, 11), Some(Rgba::WHITE));
        // Reversed corners are normalised.
        canvas.stroke_rect(20, 20, 18, 19, GREEN);
        assert_eq!(canvas.pixel(18, 19), Some(GREEN));
        assert_eq!(canvas.pixel(20, 20), Some(GREEN));

        canvas.stroke_circle(32, 32, 5, GREEN);
        assert_eq!(canvas.pixel(32, 27), Some(GREEN));
        assert_eq!(canvas.pixel(32, 37), Some(GREEN));
        assert_eq!(canvas.pixel(27, 32), Some(GREEN));
        assert_eq!(canvas.pixel(37, 32), Some(GREEN));
        assert_eq!(canvas.pixel(32, 32), Some(Rgba::WHITE));

        // Out-of-bounds geometry is clipped without panicking.
        canvas.stroke_line(-20, -20, 100, 100, RED);
        canvas.stroke_rect(-5, -5, 100, 100, BLUE);
        canvas.stroke_circle(60, 60, 30, GREEN);
    }

    #[test]
    fn flood_fill_is_bounded_clamped_and_same_color_noop() {
        let mut canvas = Canvas::new(20, 20);
        canvas.fill_all(Rgba::WHITE);
        canvas.stroke_rect(2, 2, 17, 17, BLACK);
        let changed = canvas.flood_fill(5, 5, RED);
        assert_eq!(changed, 14 * 14);
        assert_eq!(canvas.pixel(5, 5), Some(RED));
        assert_eq!(canvas.pixel(3, 3), Some(RED));
        assert_eq!(canvas.pixel(16, 16), Some(RED));
        assert_eq!(canvas.pixel(2, 2), Some(BLACK));
        assert_eq!(canvas.pixel(1, 1), Some(Rgba::WHITE));

        // Same colour is a no-op and out-of-bounds is clamped away.
        assert_eq!(canvas.flood_fill(5, 5, RED), 0);
        assert_eq!(canvas.flood_fill(-1, 5, BLUE), 0);
        assert_eq!(canvas.flood_fill(20, 5, BLUE), 0);
        assert_eq!(canvas.pixel(5, 5), Some(RED));

        // Filling the outside cannot leak past the border.
        let outside = canvas.flood_fill(0, 0, BLUE);
        assert_eq!(outside, 400 - 16 * 16);
        assert_eq!(canvas.pixel(5, 5), Some(RED));
        assert_eq!(canvas.pixel(0, 0), Some(BLUE));
        assert_eq!(canvas.pixel(19, 19), Some(BLUE));

        // Edge-to-edge fill stays inside the canvas bounds.
        let mut edge = Canvas::new(8, 6);
        edge.fill_all(Rgba::WHITE);
        assert_eq!(edge.flood_fill(0, 5, GREEN), 48);
        assert!(edge.pixels().iter().all(|p| *p == GREEN));
    }

    #[test]
    fn undo_redo_roundtrip_and_bounded_history() {
        let mut canvas = Canvas::new(32, 32);
        canvas.fill_all(Rgba::WHITE);
        let initial = canvas.pixels().to_vec();
        canvas.paint_line(1, 1, 10, 1, RED);
        let after = canvas.pixels().to_vec();
        assert_ne!(initial, after);
        assert!(canvas.can_undo());
        assert!(!canvas.can_redo());

        assert!(canvas.undo());
        assert_eq!(canvas.pixels(), initial.as_slice());
        assert!(canvas.can_redo());
        assert!(!canvas.can_undo());

        assert!(canvas.redo());
        assert_eq!(canvas.pixels(), after.as_slice());
        assert!(!canvas.can_redo());

        // A fresh edit clears the redo stack.
        assert!(canvas.undo());
        canvas.paint_line(2, 2, 8, 2, BLUE);
        assert!(!canvas.can_redo());
        assert!(!canvas.redo());

        // Redo of a fill and clear are also snapshots.
        let mut bounded = Canvas::new(16, 16);
        bounded.fill_all(Rgba::WHITE);
        bounded.checkpoint();
        bounded.fill_all(RED);
        bounded.clear(BLUE);
        assert_eq!(bounded.pixel(0, 0), Some(BLUE));
        assert!(bounded.undo());
        assert_eq!(bounded.pixel(0, 0), Some(RED));
        assert!(bounded.undo());
        assert_eq!(bounded.pixel(0, 0), Some(Rgba::WHITE));

        let mut deep = Canvas::new(8, 8);
        deep.fill_all(Rgba::WHITE);
        for i in 0..(MAX_UNDO + 8) {
            deep.checkpoint();
            deep.stroke_line(0, (i % 8) as i32, 7, (i % 8) as i32, RED);
        }
        let mut undos = 0;
        while deep.undo() {
            undos += 1;
        }
        assert_eq!(undos, MAX_UNDO);
    }

    #[test]
    fn palette_hit_testing_and_eyedropper() {
        let (sw, sh) = (800, 600);
        assert_eq!(PALETTE.len(), 16);
        for i in 0..16 {
            let (x0, y0, x1, y1) = palette_swatch_bounds(i, sw, sh);
            assert_eq!(y0, sh - PALETTE_HEIGHT);
            assert_eq!(y1, sh);
            assert!(x1 > x0);
            let mx = (x0 + x1) / 2;
            let my = (y0 + y1) / 2;
            assert_eq!(palette_swatch_at(mx, my, sw, sh), Some(i));
        }
        assert_eq!(palette_swatch_at(0, sh - PALETTE_HEIGHT, sw, sh), Some(0));
        assert_eq!(palette_swatch_at(sw - 1, sh - 1, sw, sh), Some(15));
        assert_eq!(palette_swatch_at(10, sh - PALETTE_HEIGHT - 1, sw, sh), None);
        assert_eq!(palette_swatch_at(-1, sh - 1, sw, sh), None);
        assert_eq!(palette_swatch_at(sw, sh - 1, sw, sh), None);

        let mut canvas = Canvas::new(8, 8);
        canvas.fill_all(Rgba::WHITE);
        canvas.set_pixel(3, 4, RED);
        assert_eq!(canvas.eyedrop(3, 4), Some(RED));
        assert_eq!(canvas.eyedrop(-1, 0), None);
        assert_eq!(canvas.eyedrop(8, 0), None);
        assert_eq!(canvas.rgba_bytes().len(), 8 * 8 * 4);
        assert_eq!(clamp_zoom(0), 1);
        assert_eq!(clamp_zoom(99), 16);
    }
}
