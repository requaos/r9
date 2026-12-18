//! An RGBA raster and the colour arithmetic every codec and viewer shares.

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
    pub const GREY: Rgba = Rgba { r: 128, g: 128, b: 128, a: 255 };
    pub const DARK: Rgba = Rgba { r: 24, g: 24, b: 32, a: 255 };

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

    pub const fn rgb(self) -> u32 {
        ((self.r as u32) << 16) | ((self.g as u32) << 8) | self.b as u32
    }

    pub const fn luminance(self) -> u8 {
        ((self.r as u32 * 299 + self.g as u32 * 587 + self.b as u32 * 114) / 1000) as u8
    }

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
        let mix = |s: u8, d: u8| -> u8 { ((s as u32 * sa + d as u32 * da) / out_a).min(255) as u8 };
        Rgba { r: mix(src.r, self.r), g: mix(src.g, self.g), b: mix(src.b, self.b), a: out_a as u8 }
    }

    pub fn lerp(self, other: Rgba, t: f32) -> Rgba {
        let t = t.clamp(0.0, 1.0);
        let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * t).round() as u8;
        Rgba {
            r: mix(self.r, other.r),
            g: mix(self.g, other.g),
            b: mix(self.b, other.b),
            a: mix(self.a, other.a),
        }
    }
}

impl PartialEq for Rgba {
    fn eq(&self, other: &Self) -> bool {
        self.r == other.r && self.g == other.g && self.b == other.b && self.a == other.a
    }
}

impl Eq for Rgba {}

/// A width-by-height RGBA image.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<Rgba>,
}

impl Image {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width: width.max(1),
            height: height.max(1),
            pixels: vec![Rgba::BLACK; (width.max(1) * height.max(1)) as usize],
        }
    }

    pub fn filled(width: u32, height: u32, color: Rgba) -> Self {
        let mut image = Self::new(width, height);
        image.clear(color);
        image
    }

    #[inline]
    pub fn pixel(&self, x: u32, y: u32) -> Rgba {
        if x >= self.width || y >= self.height {
            return Rgba::TRANSPARENT;
        }
        self.pixels[(y * self.width + x) as usize]
    }

    #[inline]
    pub fn set(&mut self, x: u32, y: u32, color: Rgba) {
        if x < self.width && y < self.height {
            self.pixels[(y * self.width + x) as usize] = color;
        }
    }

    pub fn clear(&mut self, color: Rgba) {
        self.pixels.fill(color);
    }

    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgba) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0) as u32;
        let y0 = y.max(0) as u32;
        let x1 = (x.saturating_add(w)).min(self.width as i32).max(0) as u32;
        let y1 = (y.saturating_add(h)).min(self.height as i32).max(0) as u32;
        for row in y0..y1 {
            for col in x0..x1 {
                self.set(col, row, color);
            }
        }
    }

    pub fn blend_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: Rgba) {
        if w <= 0 || h <= 0 {
            return;
        }
        let x0 = x.max(0);
        let y0 = y.max(0);
        let x1 = x.saturating_add(w).min(self.width as i32);
        let y1 = y.saturating_add(h).min(self.height as i32);
        for row in y0..y1 {
            for col in x0..x1 {
                if col >= 0 && row >= 0 {
                    let dst = self.pixel(col as u32, row as u32);
                    self.set(col as u32, row as u32, dst.over(color));
                }
            }
        }
    }

    pub fn blit(&mut self, src: &Image, dx: i32, dy: i32) {
        for y in 0..src.height {
            for x in 0..src.width {
                let pixel = src.pixel(x, y);
                let tx = dx + x as i32;
                let ty = dy + y as i32;
                if tx >= 0 && ty >= 0 {
                    let dst = self.pixel(tx as u32, ty as u32);
                    self.set(tx as u32, ty as u32, dst.over(pixel));
                }
            }
        }
    }

    /// Copy a half-open rectangle.
    pub fn crop(&self, x: u32, y: u32, w: u32, h: u32) -> Image {
        let w = w.max(1);
        let h = h.max(1);
        let mut out = Image::new(w, h);
        for row in 0..h {
            for col in 0..w {
                out.set(col, row, self.pixel(x + col, y + row));
            }
        }
        out
    }

    pub fn flip_horizontal(&self) -> Image {
        let mut out = Image::new(self.width, self.height);
        for y in 0..self.height {
            for x in 0..self.width {
                out.set(self.width - 1 - x, y, self.pixel(x, y));
            }
        }
        out
    }

    pub fn flip_vertical(&self) -> Image {
        let mut out = Image::new(self.width, self.height);
        for y in 0..self.height {
            for x in 0..self.width {
                out.set(x, self.height - 1 - y, self.pixel(x, y));
            }
        }
        out
    }

    /// The image as B,G,R,A bytes, Plan 9 `a8r8g8b8` memory order.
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

    /// The image as straight R,G,B,A bytes, the raster `Image::load_rgba` packs.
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

    pub fn rgb_bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.pixels.len() * 3);
        for pixel in &self.pixels {
            out.extend_from_slice(&[pixel.r, pixel.g, pixel.b]);
        }
        out
    }

    pub fn grey_bytes(&self) -> Vec<u8> {
        self.pixels.iter().map(|pixel| pixel.luminance()).collect()
    }

    /// The image as the upstream `image` crate's RGBA buffer.
    pub fn to_rgba_image(&self) -> image::RgbaImage {
        let mut raw = Vec::with_capacity(self.pixels.len() * 4);
        for pixel in &self.pixels {
            raw.extend_from_slice(&[pixel.r, pixel.g, pixel.b, pixel.a]);
        }
        image::RgbaImage::from_raw(self.width, self.height, raw)
            .expect("pixel buffer matches the image dimensions")
    }

    /// Take an upstream RGBA buffer as this crate's raster.
    pub fn from_rgba_image(buffer: image::RgbaImage) -> Self {
        let (width, height) = buffer.dimensions();
        let mut pixels = Vec::with_capacity(buffer.len() / 4);
        for rgba in buffer.pixels() {
            let [r, g, b, a] = rgba.0;
            pixels.push(Rgba::rgba(r, g, b, a));
        }
        Self { width, height, pixels }
    }

    pub fn to_dynamic(&self) -> image::DynamicImage {
        image::DynamicImage::ImageRgba8(self.to_rgba_image())
    }
}

#[cfg(test)]
mod tests {
    use super::{Image, Rgba};

    #[test]
    fn blending_pixel_and_rectangle_clipping() {
        let mut image = Image::new(4, 4);
        image.fill_rect(-2, -2, 4, 4, Rgba::RED);
        assert_eq!(image.pixel(0, 0), Rgba::RED);
        assert_eq!(image.pixel(2, 2), Rgba::BLACK);
        assert_eq!(image.pixel(9, 9), Rgba::TRANSPARENT);
        assert_eq!(Rgba::BLACK.over(Rgba::rgba(255, 255, 255, 128)).r, 128);
        assert_eq!(Rgba::new(255, 0, 0).luminance(), 76);
        assert_eq!(Rgba::new(1, 2, 3).rgb(), 0x0001_0203);
    }

    #[test]
    fn crop_flip_and_wire_order() {
        let mut image = Image::new(3, 2);
        image.set(0, 0, Rgba::RED);
        image.set(2, 0, Rgba::BLUE);
        let crop = image.crop(1, 0, 2, 2);
        assert_eq!(crop.width, 2);
        assert_eq!(crop.pixel(1, 0), Rgba::BLUE);
        assert_eq!(image.flip_horizontal().pixel(2, 0), Rgba::RED);
        assert_eq!(image.flip_vertical().pixel(0, 1), Rgba::RED);
        let bytes = image.wire_bgra();
        assert_eq!(&bytes[..4], &[Rgba::RED.b, Rgba::RED.g, Rgba::RED.r, 255]);
        assert_eq!(image.rgb_bytes().len(), 18);
        assert_eq!(image.grey_bytes().len(), 6);
    }
}
