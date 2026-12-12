//! Pixel operations behind `crop`, `resample`, `colors`, `tweak`,
//! `getmap` and `mug`.

use crate::pixel::{Image, Rgba};

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Filter {
    Nearest,
    Bilinear,
    Lanczos,
}

/// Crop with the rectangle clipped to the image.
pub fn crop(image: &Image, x: i32, y: i32, w: i32, h: i32) -> Image {
    let x0 = x.max(0).min(image.width as i32);
    let y0 = y.max(0).min(image.height as i32);
    let x1 = x.saturating_add(w).max(x0).min(image.width as i32);
    let y1 = y.saturating_add(h).max(y0).min(image.height as i32);
    image.crop(x0 as u32, y0 as u32, (x1 - x0).max(1) as u32, (y1 - y0).max(1) as u32)
}

pub fn resample(image: &Image, width: u32, height: u32, filter: Filter) -> Image {
    let width = width.max(1);
    let height = height.max(1);
    let mut out = Image::new(width, height);
    let sx = image.width as f32 / width as f32;
    let sy = image.height as f32 / height as f32;
    for y in 0..height {
        for x in 0..width {
            let source_x = (x as f32 + 0.5) * sx - 0.5;
            let source_y = (y as f32 + 0.5) * sy - 0.5;
            let pixel = match filter {
                Filter::Nearest => image.pixel(
                    source_x.round().clamp(0.0, image.width as f32 - 1.0) as u32,
                    source_y.round().clamp(0.0, image.height as f32 - 1.0) as u32,
                ),
                Filter::Bilinear => sample_bilinear(image, source_x, source_y),
                Filter::Lanczos => sample_lanczos(image, source_x, source_y),
            };
            out.set(x, y, pixel);
        }
    }
    out
}

fn sample_bilinear(image: &Image, x: f32, y: f32) -> Rgba {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let fx = x - x0 as f32;
    let fy = y - y0 as f32;
    let p = |dx: i32, dy: i32| {
        let px = (x0 + dx).clamp(0, image.width as i32 - 1) as u32;
        let py = (y0 + dy).clamp(0, image.height as i32 - 1) as u32;
        image.pixel(px, py)
    };
    let top = p(0, 0).lerp(p(1, 0), fx);
    let bottom = p(0, 1).lerp(p(1, 1), fx);
    top.lerp(bottom, fy)
}

fn lanczos(x: f32) -> f32 {
    if x.abs() < 1e-6 {
        return 1.0;
    }
    if x.abs() >= 3.0 {
        return 0.0;
    }
    let pix = std::f32::consts::PI * x;
    3.0 * pix.sin() * (pix / 3.0).sin() / (pix * pix)
}

fn sample_lanczos(image: &Image, x: f32, y: f32) -> Rgba {
    let x0 = x.floor() as i32;
    let y0 = y.floor() as i32;
    let mut r = 0.0f32;
    let mut g = 0.0f32;
    let mut b = 0.0f32;
    let mut a = 0.0f32;
    let mut total = 0.0f32;
    for dy in -2..=3 {
        for dx in -2..=3 {
            let weight = lanczos(x - (x0 + dx) as f32) * lanczos(y - (y0 + dy) as f32);
            if weight == 0.0 {
                continue;
            }
            let px = (x0 + dx).clamp(0, image.width as i32 - 1) as u32;
            let py = (y0 + dy).clamp(0, image.height as i32 - 1) as u32;
            let pixel = image.pixel(px, py);
            r += pixel.r as f32 * weight;
            g += pixel.g as f32 * weight;
            b += pixel.b as f32 * weight;
            a += pixel.a as f32 * weight;
            total += weight;
        }
    }
    if total.abs() < 1e-6 {
        return image.pixel(x.clamp(0.0, image.width as f32 - 1.0) as u32, y.clamp(0.0, image.height as f32 - 1.0) as u32);
    }
    Rgba::rgba(
        (r / total).round().clamp(0.0, 255.0) as u8,
        (g / total).round().clamp(0.0, 255.0) as u8,
        (b / total).round().clamp(0.0, 255.0) as u8,
        (a / total).round().clamp(0.0, 255.0) as u8,
    )
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Adjustment {
    pub brightness: f32,
    pub contrast: f32,
    pub saturation: f32,
    pub gamma: f32,
}

impl Default for Adjustment {
    fn default() -> Self {
        Self { brightness: 0.0, contrast: 1.0, saturation: 1.0, gamma: 1.0 }
    }
}

pub fn tweak(image: &Image, adjustment: Adjustment) -> Image {
    let mut out = image.clone();
    for pixel in &mut out.pixels {
        let mut r = pixel.r as f32 / 255.0;
        let mut g = pixel.g as f32 / 255.0;
        let mut b = pixel.b as f32 / 255.0;
        let luma = 0.299 * r + 0.587 * g + 0.114 * b;
        r = luma + (r - luma) * adjustment.saturation;
        g = luma + (g - luma) * adjustment.saturation;
        b = luma + (b - luma) * adjustment.saturation;
        let apply = |value: f32| -> u8 {
            let value = (value - 0.5) * adjustment.contrast + 0.5 + adjustment.brightness;
            let value = value.clamp(0.0, 1.0).powf(1.0 / adjustment.gamma.max(0.01));
            (value * 255.0).round().clamp(0.0, 255.0) as u8
        };
        *pixel = Rgba::rgba(apply(r), apply(g), apply(b), pixel.a);
    }
    out
}

/// The palette Plan 9's `colors` displays.
pub fn named_colors() -> &'static [(&'static str, u32)] {
    &[
        ("black", 0x000000),
        ("blue", 0x0000FF),
        ("green", 0x00FF00),
        ("cyan", 0x00FFFF),
        ("red", 0xFF0000),
        ("magenta", 0xFF00FF),
        ("yellow", 0xFFFF00),
        ("white", 0xFFFFFF),
        ("grey", 0x808080),
        ("darkgrey", 0x404040),
        ("lightblue", 0xADD8E6),
        ("orange", 0xFFA500),
        ("brown", 0xA52A2A),
        ("pink", 0xFFC0CB),
        ("purple", 0x800080),
    ]
}

/// A swatch grid for `colors`.
pub fn color_chart(width: i32, height: i32) -> Image {
    let colors = named_colors();
    let mut image = Image::filled(width as u32, height as u32, Rgba::BLACK);
    let cols = 5i32;
    let rows = (colors.len() as i32 + cols - 1) / cols;
    let cell_w = (width / cols).max(1);
    let cell_h = (height / rows.max(1)).max(1);
    for (index, (name, value)) in colors.iter().enumerate() {
        let x = (index as i32 % cols) * cell_w;
        let y = (index as i32 / cols) * cell_h;
        let color = Rgba::new(
            ((value >> 16) & 0xFF) as u8,
            ((value >> 8) & 0xFF) as u8,
            (*value & 0xFF) as u8,
        );
        image.fill_rect(x + 2, y + 2, cell_w - 4, cell_h - 4, color);
        use crate::canvas::Draw;
        image.text(x + 4, y + cell_h - 12, name, 1, if color.luminance() > 128 { Rgba::BLACK } else { Rgba::WHITE });
    }
    image
}

pub fn getmap(image: &Image) -> Vec<Rgba> {
    crate::codec::palette(image)
}

/// A contact sheet of thumbnails with captions, as `mug` produces.
pub fn contact_sheet(entries: &[(String, Image)], cell_width: u32, cell_height: u32, cols: u32) -> Image {
    use crate::canvas::Draw;
    let cols = cols.max(1);
    let rows = (entries.len() as u32).div_ceil(cols).max(1);
    let mut sheet = Image::filled(cell_width * cols, cell_height * rows, Rgba::new(30, 30, 36));
    for (index, (name, image)) in entries.iter().enumerate() {
        let col = index as u32 % cols;
        let row = index as u32 / cols;
        let x = (col * cell_width) as i32;
        let y = (row * cell_height) as i32;
        let scale = ((cell_width as f32 - 8.0) / image.width as f32)
            .min((cell_height as f32 - 24.0) / image.height as f32)
            .max(0.01);
        let thumb_w = (image.width as f32 * scale) as u32;
        let thumb_h = (image.height as f32 * scale) as u32;
        let thumb = resample(image, thumb_w.max(1), thumb_h.max(1), Filter::Bilinear);
        sheet.blit(&thumb, x + ((cell_width - thumb_w) / 2) as i32, y + 4);
        sheet.text(x + 4, y + cell_height as i32 - 12, name, 1, Rgba::WHITE);
    }
    sheet
}

#[cfg(test)]
mod tests {
    use super::{
        Adjustment, Filter, color_chart, contact_sheet, crop, getmap, resample, tweak,
    };
    use crate::pixel::{Image, Rgba};

    fn gradient() -> Image {
        let mut image = Image::new(16, 12);
        for y in 0..12 {
            for x in 0..16 {
                image.set(x, y, Rgba::new((x * 16) as u8, (y * 20) as u8, 64));
            }
        }
        image
    }

    #[test]
    fn crop_clips_to_the_image() {
        let image = gradient();
        let piece = crop(&image, 4, 3, 8, 6);
        assert_eq!((piece.width, piece.height), (8, 6));
        assert_eq!(piece.pixel(0, 0), image.pixel(4, 3));
        let clipped = crop(&image, -4, -4, 8, 8);
        assert_eq!((clipped.width, clipped.height), (4, 4));
        assert_eq!(clipped.pixel(0, 0), image.pixel(0, 0));
    }

    #[test]
    fn resample_keeps_geometry_and_interpolates() {
        let image = gradient();
        for filter in [Filter::Nearest, Filter::Bilinear, Filter::Lanczos] {
            let scaled = resample(&image, 32, 24, filter);
            assert_eq!((scaled.width, scaled.height), (32, 24));
            assert_eq!(scaled.pixel(0, 0).b, 64);
        }
        let small = resample(&image, 8, 6, Filter::Bilinear);
        assert_eq!((small.width, small.height), (8, 6));
        assert!(small.pixel(4, 3).r > 40);
    }

    #[test]
    fn tweak_changes_brightness_contrast_and_gamma() {
        let image = Image::filled(2, 2, Rgba::new(100, 100, 100));
        let bright = tweak(&image, Adjustment { brightness: 0.2, ..Adjustment::default() });
        assert!(bright.pixel(0, 0).r > 140);
        let darker = tweak(&image, Adjustment { gamma: 2.0, ..Adjustment::default() });
        assert!(darker.pixel(0, 0).r > 100);
        let colour = Image::filled(1, 1, Rgba::new(200, 40, 40));
        let grey = tweak(&colour, Adjustment { saturation: 0.0, ..Adjustment::default() });
        assert!(grey.pixel(0, 0).r == grey.pixel(0, 0).g);
    }

    #[test]
    fn charts_and_sheets_are_rendered() {
        assert_eq!(color_chart(200, 120).width, 200);
        let sheet = contact_sheet(
            &[("one".into(), gradient()), ("two".into(), gradient())],
            100,
            80,
            2,
        );
        assert_eq_sheet(sheet);
        assert!(!getmap(&gradient()).is_empty());
    }

    fn assert_eq_sheet(sheet: Image) {
        assert_eq!((sheet.width, sheet.height), (200, 80));
    }
}
