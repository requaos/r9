//! P0 full-frame reference harness.
//!
//! The reference renderer clears the whole target with `Scene.background`,
//! draws primitives back-to-front with source-over alpha, and intersects each
//! primitive's bounds with its `clip` and the target screen. It is intentionally
//! minimal: rounded corners are square, borders are integer-inset strips,
//! shadows use the backend's solid/feathered rect approximation, and a
//! polychrome sprite is a uniform white test tile scaled by `opacity`.
//!
//! Backend adapters in this module are device-packet oracles or host mocks;
//! none of them claim physical GPU execution.

use std::cell::{Cell, RefCell};
use std::io;

use r9_draw::{Color, Rectangle};
use r9_gpui::atlas::AtlasTile;
use r9_gpui::scene::{
    MonochromeSprite, PolychromeSprite, Quad, Scene, ScenePrimitive, Shadow, Underline,
};
use r9_gpui::software::SoftwareSurface;
use r9_gpui::AtlasKind;

pub mod draw_server;
pub mod mali;
pub mod v3d;
pub mod venus;

/// Initial framebuffer colour for the software test surface. It is opaque and
/// deliberately unlike any scene background so a missing clear is visible.
pub const SENTINEL: [u8; 4] = [0xEF, 0x01, 0xFE, 0xED];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Framebuffer {
    pub width: u32,
    pub height: u32,
    /// Canonical straight RGBA, row-major.
    pub pixels: Vec<u8>,
}

impl Framebuffer {
    pub fn new(width: u32, height: u32, fill: [u8; 4]) -> Self {
        let count = (width as usize) * (height as usize);
        let mut pixels = Vec::with_capacity(count * 4);
        for _ in 0..count {
            pixels.extend_from_slice(&fill);
        }
        Self { width, height, pixels }
    }

    pub fn from_color(width: u32, height: u32, color: Color) -> Self {
        Self::new(width, height, rgba(color))
    }

    pub fn screen_rect(&self) -> Rectangle {
        Rectangle::from_coords(0, 0, self.width as i32, self.height as i32)
    }

    pub fn pixel(&self, x: i32, y: i32) -> [u8; 4] {
        assert!(
            x >= 0 && y >= 0 && x < self.width as i32 && y < self.height as i32,
            "pixel ({x},{y}) outside {}x{}",
            self.width,
            self.height
        );
        let off = (y as usize * self.width as usize + x as usize) * 4;
        [
            self.pixels[off],
            self.pixels[off + 1],
            self.pixels[off + 2],
            self.pixels[off + 3],
        ]
    }

    fn set_pixel(&mut self, x: i32, y: i32, pixel: [u8; 4]) {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return;
        }
        let off = (y as usize * self.width as usize + x as usize) * 4;
        self.pixels[off..off + 4].copy_from_slice(&pixel);
    }

    pub fn assert_matches(&self, expected: &Self, label: &str) {
        assert_eq!(
            (self.width, self.height),
            (expected.width, expected.height),
            "{label}: framebuffer dimensions differ"
        );
        let mut mismatches = 0usize;
        let mut first = None;
        for y in 0..self.height as i32 {
            for x in 0..self.width as i32 {
                if self.pixel(x, y) != expected.pixel(x, y) {
                    mismatches += 1;
                    if first.is_none() {
                        first = Some((x, y, self.pixel(x, y), expected.pixel(x, y)));
                    }
                }
            }
        }
        if let Some((x, y, actual, expected)) = first {
            panic!(
                "{label}: {mismatches} pixel(s) differ from full-frame oracle; first at ({x},{y}) actual RGBA {actual:?} expected {expected:?}"
            );
        }
    }
}

pub fn assert_frames_eq(label: &str, actual: &Framebuffer, expected: &Framebuffer) {
    actual.assert_matches(expected, label);
}

pub fn rgba(color: Color) -> [u8; 4] {
    [color.r(), color.g(), color.b(), color.a()]
}

pub fn blend_rgba(dst: &mut [u8; 4], src: [u8; 4]) {
    let a = u32::from(src[3]);
    if a == 0 {
        return;
    }
    if a == 255 {
        *dst = [src[0], src[1], src[2], 255];
        return;
    }
    let inv = 255 - a;
    for channel in 0..3 {
        dst[channel] =
            ((u32::from(src[channel]) * a + u32::from(dst[channel]) * inv + 127) / 255) as u8;
    }
    dst[3] = 255;
}

pub fn coverage_alpha(color_alpha: u8, coverage: u8) -> u8 {
    ((u32::from(color_alpha) * u32::from(coverage) + 127) / 255) as u8
}

pub fn clip_rect(bounds: Rectangle, clip: Rectangle, screen: Rectangle) -> Option<Rectangle> {
    let rect = bounds.canonical().intersect(clip.canonical())?.intersect(screen)?;
    (!rect.is_empty()).then_some(rect)
}

fn inset_rect(rect: Rectangle, left: f32, top: f32, right: f32, bottom: f32) -> Rectangle {
    Rectangle::from_coords(
        rect.min.x + left.round() as i32,
        rect.min.y + top.round() as i32,
        rect.max.x - right.round() as i32,
        rect.max.y - bottom.round() as i32,
    )
}

fn fill_effective(fb: &mut Framebuffer, rect: Rectangle, src: [u8; 4]) {
    if src[3] == 0 {
        return;
    }
    let Some(rect) = rect.intersect(fb.screen_rect()) else { return };
    if rect.is_empty() {
        return;
    }
    for y in rect.min.y..rect.max.y {
        for x in rect.min.x..rect.max.x {
            let mut dst = fb.pixel(x, y);
            blend_rgba(&mut dst, src);
            fb.set_pixel(x, y, dst);
        }
    }
}

fn draw_mask(
    fb: &mut Framebuffer,
    effective: Rectangle,
    bounds: Rectangle,
    mask_w: usize,
    mask_h: usize,
    mask: &[u8],
    color: Color,
) {
    if mask_w == 0 || mask_h == 0 || mask.len() < mask_w * mask_h || color.a() == 0 {
        return;
    }
    for y in effective.min.y..effective.max.y {
        for x in effective.min.x..effective.max.x {
            let mx = (x - bounds.min.x).max(0) as usize;
            let my = (y - bounds.min.y).max(0) as usize;
            if mx >= mask_w || my >= mask_h {
                continue;
            }
            let coverage = mask[my * mask_w + mx];
            if coverage == 0 {
                continue;
            }
            let alpha = coverage_alpha(color.a(), coverage);
            if alpha == 0 {
                continue;
            }
            let mut dst = fb.pixel(x, y);
            blend_rgba(&mut dst, [color.r(), color.g(), color.b(), alpha]);
            fb.set_pixel(x, y, dst);
        }
    }
}

/// Render `scene` from scratch into a complete CPU framebuffer.
pub fn render_scene(scene: &Scene, width: u32, height: u32) -> Framebuffer {
    let mut fb = Framebuffer::from_color(width, height, scene.background);
    let screen = fb.screen_rect();
    for primitive in scene.primitives() {
        match primitive {
            ScenePrimitive::Quad(quad) => render_quad(&mut fb, screen, quad),
            ScenePrimitive::Shadow(shadow) => render_shadow(&mut fb, screen, shadow),
            ScenePrimitive::MonochromeSprite(sprite) => render_mono(&mut fb, screen, sprite),
            ScenePrimitive::PolychromeSprite(sprite) => render_poly(&mut fb, screen, sprite),
            ScenePrimitive::Underline(underline) => render_underline(&mut fb, screen, underline),
        }
    }
    fb
}

fn render_quad(fb: &mut Framebuffer, screen: Rectangle, quad: &Quad) {
    if quad.bounds.is_empty() {
        return;
    }
    let Some(effective) = clip_rect(quad.bounds, quad.clip, screen) else { return };
    let max_border = quad.border_widths.iter().copied().fold(0.0f32, f32::max);
    let has_border =
        max_border > 0.0 && quad.border.a() > 0 && quad.border_widths.iter().any(|w| *w > 0.0);
    if has_border {
        fill_effective(fb, effective, rgba(quad.border));
        if quad.background.a() > 0 {
            let [top, right, bottom, left] = quad.border_widths;
            let inner = inset_rect(quad.bounds, left, top, right, bottom);
            if !inner.is_empty()
                && let Some(inner_clip) = clip_rect(inner, quad.clip, screen)
            {
                fill_effective(fb, inner_clip, rgba(quad.background));
            }
        }
    } else if quad.background.a() > 0 {
        fill_effective(fb, effective, rgba(quad.background));
    }
}

fn render_shadow(fb: &mut Framebuffer, screen: Rectangle, shadow: &Shadow) {
    if shadow.bounds.is_empty() || shadow.color.a() == 0 {
        return;
    }
    if shadow.blur_radius <= 0.5 {
        if let Some(effective) = clip_rect(shadow.bounds, shadow.clip, screen) {
            fill_effective(fb, effective, rgba(shadow.color));
        }
        return;
    }
    let layers = if shadow.blur_radius >= 6.0 { 6 } else { 4 };
    let target_a = (shadow.color.a() as f32 / 255.0).clamp(0.01, 0.99);
    let mut weights = [0.0f32; 6];
    let mut weight_sum = 0.0f32;
    for (i, weight) in weights.iter_mut().take(layers).enumerate() {
        let t = (i as f32 + 0.5) / layers as f32;
        *weight = t * t;
        weight_sum += *weight;
    }
    let keep = 1.0 - target_a;
    for (i, &weight) in weights.iter().take(layers).enumerate() {
        let t = (i as f32 + 0.5) / layers as f32;
        let inset = shadow.blur_radius * (1.35 * t - 1.0);
        let rect = inset_rect(shadow.bounds, inset, inset, inset, inset);
        if rect.is_empty() {
            continue;
        }
        let frac = weight / weight_sum;
        let layer_a = (1.0 - keep.powf(frac)) * 255.0;
        let alpha = (layer_a.round() as u32).clamp(2, 255) as u8;
        if let Some(effective) = clip_rect(rect, shadow.clip, screen) {
            fill_effective(fb, effective, rgba(shadow.color.with_alpha(alpha)));
        }
    }
}

fn render_mono(fb: &mut Framebuffer, screen: Rectangle, sprite: &MonochromeSprite) {
    if sprite.bounds.is_empty() {
        return;
    }
    let Some(effective) = clip_rect(sprite.bounds, sprite.clip, screen) else { return };
    if sprite.mask.is_empty() {
        fill_effective(fb, effective, rgba(sprite.color));
    } else {
        draw_mask(
            fb,
            effective,
            sprite.bounds,
            sprite.tile.rect.width as usize,
            sprite.tile.rect.height as usize,
            &sprite.mask,
            sprite.color,
        );
    }
}

fn render_poly(fb: &mut Framebuffer, screen: Rectangle, sprite: &PolychromeSprite) {
    if sprite.bounds.is_empty() {
        return;
    }
    let Some(effective) = clip_rect(sprite.bounds, sprite.clip, screen) else { return };
    let alpha = (sprite.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
    if alpha > 0 {
        fill_effective(fb, effective, [255, 255, 255, alpha]);
    }
}

fn render_underline(fb: &mut Framebuffer, screen: Rectangle, underline: &Underline) {
    if underline.bounds.is_empty() || underline.color.a() == 0 {
        return;
    }
    let Some(effective) = clip_rect(underline.bounds, underline.clip, screen) else { return };
    fill_effective(fb, effective, rgba(underline.color));
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum OracleKind {
    Quad,
    Shadow,
    Mono,
    Poly,
    Underline,
}

/// One backend draw expected from a scene: the expanded draw call with its
/// effective (bounds ∩ clip ∩ screen) clip rectangle.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OracleDraw {
    pub kind: OracleKind,
    pub bounds: Rectangle,
    pub clip: Rectangle,
    pub color: Option<Color>,
}

/// Expand a scene into the ordered solid/textured draws expected from the GPU
/// presenters (Mali/V3D) for the supported minimal primitive model.
pub fn oracle_draws(scene: &Scene, width: u32, height: u32) -> Vec<OracleDraw> {
    let screen = Rectangle::from_coords(0, 0, width as i32, height as i32);
    let mut draws = Vec::new();
    for primitive in scene.primitives() {
        match primitive {
            ScenePrimitive::Quad(quad) => {
                if quad.bounds.is_empty() {
                    continue;
                }
                let Some(effective) = clip_rect(quad.bounds, quad.clip, screen) else { continue };
                let max_border = quad.border_widths.iter().copied().fold(0.0f32, f32::max);
                let has_border = max_border > 0.0
                    && quad.border.a() > 0
                    && quad.border_widths.iter().any(|w| *w > 0.0);
                if has_border {
                    draws.push(OracleDraw {
                        kind: OracleKind::Quad,
                        bounds: quad.bounds,
                        clip: effective,
                        color: Some(quad.border),
                    });
                    if quad.background.a() > 0 {
                        let [top, right, bottom, left] = quad.border_widths;
                        let inner = inset_rect(quad.bounds, left, top, right, bottom);
                        if !inner.is_empty()
                            && let Some(inner_clip) = clip_rect(inner, quad.clip, screen)
                        {
                            draws.push(OracleDraw {
                                kind: OracleKind::Quad,
                                bounds: inner,
                                clip: inner_clip,
                                color: Some(quad.background),
                            });
                        }
                    }
                } else if quad.background.a() > 0 {
                    draws.push(OracleDraw {
                        kind: OracleKind::Quad,
                        bounds: quad.bounds,
                        clip: effective,
                        color: Some(quad.background),
                    });
                }
            }
            ScenePrimitive::Shadow(shadow) => {
                if shadow.bounds.is_empty() || shadow.color.a() == 0 {
                    continue;
                }
                if shadow.blur_radius <= 0.5 {
                    if let Some(effective) = clip_rect(shadow.bounds, shadow.clip, screen) {
                        draws.push(OracleDraw {
                            kind: OracleKind::Shadow,
                            bounds: shadow.bounds,
                            clip: effective,
                            color: Some(shadow.color),
                        });
                    }
                    continue;
                }
                let layers = if shadow.blur_radius >= 6.0 { 6 } else { 4 };
                let target_a = (shadow.color.a() as f32 / 255.0).clamp(0.01, 0.99);
                let mut weights = [0.0f32; 6];
                let mut weight_sum = 0.0f32;
                for (i, weight) in weights.iter_mut().take(layers).enumerate() {
                    let t = (i as f32 + 0.5) / layers as f32;
                    *weight = t * t;
                    weight_sum += *weight;
                }
                let keep = 1.0 - target_a;
                for (i, &weight) in weights.iter().take(layers).enumerate() {
                    let t = (i as f32 + 0.5) / layers as f32;
                    let inset = shadow.blur_radius * (1.35 * t - 1.0);
                    let rect = inset_rect(shadow.bounds, inset, inset, inset, inset);
                    if rect.is_empty() {
                        continue;
                    }
                    let frac = weight / weight_sum;
                    let layer_a = (1.0 - keep.powf(frac)) * 255.0;
                    let alpha = (layer_a.round() as u32).clamp(2, 255) as u8;
                    if let Some(effective) = clip_rect(rect, shadow.clip, screen) {
                        draws.push(OracleDraw {
                            kind: OracleKind::Shadow,
                            bounds: rect,
                            clip: effective,
                            color: Some(shadow.color.with_alpha(alpha)),
                        });
                    }
                }
            }
            ScenePrimitive::MonochromeSprite(sprite) => {
                if sprite.bounds.is_empty()
                    || sprite.color.a() == 0
                    || sprite.tile.rect.width == 0
                    || sprite.tile.rect.height == 0
                {
                    continue;
                }
                if let Some(effective) = clip_rect(sprite.bounds, sprite.clip, screen) {
                    draws.push(OracleDraw {
                        kind: OracleKind::Mono,
                        bounds: sprite.bounds,
                        clip: effective,
                        color: Some(sprite.color),
                    });
                }
            }
            ScenePrimitive::PolychromeSprite(sprite) => {
                if sprite.bounds.is_empty()
                    || sprite.tile.rect.width == 0
                    || sprite.tile.rect.height == 0
                {
                    continue;
                }
                let alpha = (sprite.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
                if alpha == 0 {
                    continue;
                }
                if let Some(effective) = clip_rect(sprite.bounds, sprite.clip, screen) {
                    draws.push(OracleDraw {
                        kind: OracleKind::Poly,
                        bounds: sprite.bounds,
                        clip: effective,
                        color: Some(Color::WHITE.with_alpha(alpha)),
                    });
                }
            }
            ScenePrimitive::Underline(underline) => {
                if underline.bounds.is_empty() || underline.color.a() == 0 {
                    continue;
                }
                if let Some(effective) = clip_rect(underline.bounds, underline.clip, screen) {
                    draws.push(OracleDraw {
                        kind: OracleKind::Underline,
                        bounds: underline.bounds,
                        clip: effective,
                        color: Some(underline.color),
                    });
                }
            }
        }
    }
    draws
}

/// Assert an ordered backend draw stream matches expected kinds and clips.
pub fn assert_draw_order(
    label: &str,
    actual: &[(OracleKind, Rectangle)],
    expected: &[OracleDraw],
) {
    let expected_pair: Vec<(OracleKind, Rectangle)> =
        expected.iter().map(|draw| (draw.kind, draw.clip)).collect();
    assert_eq!(
        actual, expected_pair,
        "{label}: ordered draw stream differs from back-to-front scene oracle"
    );
}

/// Software test surface: applies issued fill/blend commands directly to a
/// canonical RGBA framebuffer. `fill_rect` has no primitive clip parameter and
/// clamps only to the surface screen, so presenter clipping defects are visible.
pub struct TestSurface {
    pixels: RefCell<Framebuffer>,
    flushes: Cell<usize>,
}

impl TestSurface {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            pixels: RefCell::new(Framebuffer::new(width, height, SENTINEL)),
            flushes: Cell::new(0),
        }
    }

    /// A surface pre-filled with an assumed background; used to isolate clip
    /// defects from the separately tested missing clear.
    pub fn with_fill(width: u32, height: u32, fill: Color) -> Self {
        Self {
            pixels: RefCell::new(Framebuffer::from_color(width, height, fill)),
            flushes: Cell::new(0),
        }
    }

    pub fn framebuffer(&self) -> Framebuffer {
        self.pixels.borrow().clone()
    }
}

impl SoftwareSurface for TestSurface {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> io::Result<()> {
        if rect.is_empty() || color.a() == 0 {
            return Ok(());
        }
        let mut fb = self.pixels.borrow_mut();
        let Some(rect) = rect.canonical().intersect(fb.screen_rect()) else { return Ok(()) };
        let src = rgba(color);
        for y in rect.min.y..rect.max.y {
            for x in rect.min.x..rect.max.x {
                let mut dst = fb.pixel(x, y);
                blend_rgba(&mut dst, src);
                fb.set_pixel(x, y, dst);
            }
        }
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        self.flushes.set(self.flushes.get() + 1);
        Ok(())
    }

    fn blend_mask(
        &self,
        bounds: Rectangle,
        clip: Rectangle,
        color: Color,
        mask: &[u8],
        mask_w: usize,
        mask_h: usize,
    ) -> Option<io::Result<()>> {
        if mask_w == 0 || mask_h == 0 || mask.len() < mask_w * mask_h {
            return None;
        }
        let Some(clip) = bounds.intersect(clip) else { return Some(Ok(())) };
        let mut fb = self.pixels.borrow_mut();
        let Some(clip) = clip.intersect(fb.screen_rect()) else { return Some(Ok(())) };
        let x_off = (clip.min.x - bounds.min.x).max(0) as usize;
        let y_off = (clip.min.y - bounds.min.y).max(0) as usize;
        let cols = (clip.dx().min(mask_w.saturating_sub(x_off) as i32)).max(0) as usize;
        let rows = (clip.dy().min(mask_h.saturating_sub(y_off) as i32)).max(0) as usize;
        for row in 0..rows {
            let mask_row = (row + y_off) * mask_w;
            for col in 0..cols {
                let coverage = mask[mask_row + col + x_off];
                if coverage == 0 {
                    continue;
                }
                let alpha = coverage_alpha(color.a(), coverage);
                if alpha == 0 {
                    continue;
                }
                let x = clip.min.x + col as i32;
                let y = clip.min.y + row as i32;
                let mut dst = fb.pixel(x, y);
                blend_rgba(&mut dst, [color.r(), color.g(), color.b(), alpha]);
                fb.set_pixel(x, y, dst);
            }
        }
        Some(Ok(()))
    }
}

pub fn tile(kind: AtlasKind, x: u32, y: u32, width: u32, height: u32) -> AtlasTile {
    AtlasTile {
        kind,
        rect: r9_gpui::AtlasRect::new(x, y, width, height),
        image: match kind {
            AtlasKind::Monochrome => 1,
            AtlasKind::Polychrome => 2,
        },
    }
}
