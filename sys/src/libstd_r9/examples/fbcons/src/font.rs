//! TrueType console font loader for `fbcons` using `fontdue`, honoring
//! `r9-desktop-config`'s `shell.font` (defaulting to Hack Nerd Font Mono +
//! DejaVu Sans Mono Nerd Font fallback) with graceful bitmap fallback.

use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex};

use fontdue::{Font, FontSettings, Metrics};
use guitools::canvas::Draw;
use guitools::pixel::{Image, Rgba};
use r9_desktop_config::{FontSpec, load_active_resolved};

pub const DEFAULT_FONT_PATH: &str = "/lib/font/ttf/HackNerdFontMono-Regular.ttf";
pub const DEFAULT_FALLBACK_PATH: &str = "/lib/font/ttf/DejaVuSansMNerdFontMono-Regular.ttf";
const MAX_CACHED_GLYPHS: usize = 4096;

struct LazyFace {
    path: String,
    loaded: Option<Font>,
}

struct CachedGlyph {
    metrics: Metrics,
    bitmap: Vec<u8>,
}

pub struct ConsoleFont {
    primary: Option<Font>,
    fallbacks: Mutex<Vec<LazyFace>>,
    cache: Mutex<HashMap<(char, u16), Arc<CachedGlyph>>>,
    base_px: f32,
}

impl ConsoleFont {
    pub fn load_default() -> Self {
        let resolved = load_active_resolved();
        let (paths, base_px) = match resolved.font {
            FontSpec::Ttf { path, mut fallback_paths, size, .. } => {
                let mut all = vec![path];
                all.append(&mut fallback_paths);
                if !all.iter().any(|p| p == DEFAULT_FALLBACK_PATH) {
                    all.push(DEFAULT_FALLBACK_PATH.to_string());
                }
                (all, (size.clamp(12, 32)) as f32)
            }
            _ => (
                vec![DEFAULT_FONT_PATH.to_string(), DEFAULT_FALLBACK_PATH.to_string()],
                18.0,
            ),
        };
        Self::from_paths(&paths, base_px)
    }

    pub fn from_paths(paths: &[String], base_px: f32) -> Self {
        let mut primary = None;
        let mut fallbacks = Vec::new();
        for path in paths {
            if primary.is_none() {
                if let Ok(bytes) = fs::read(path)
                    && let Ok(font) = Font::from_bytes(bytes, FontSettings::default())
                {
                    primary = Some(font);
                }
            } else {
                fallbacks.push(LazyFace { path: path.clone(), loaded: None });
            }
        }
        Self {
            primary,
            fallbacks: Mutex::new(fallbacks),
            cache: Mutex::new(HashMap::new()),
            base_px,
        }
    }

    pub fn has_ttf(&self) -> bool {
        self.primary.is_some()
    }

    pub fn base_px(&self) -> f32 {
        self.base_px
    }

    pub fn cached_glyphs(&self) -> usize {
        self.cache.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    fn rasterize(&self, ch: char, px: f32) -> Option<(Metrics, Vec<u8>)> {
        let primary = self.primary.as_ref()?;
        if primary.lookup_glyph_index(ch) != 0 {
            return Some(primary.rasterize(ch, px));
        }
        let mut fallbacks = self.fallbacks.lock().unwrap_or_else(|e| e.into_inner());
        for entry in fallbacks.iter_mut() {
            if entry.loaded.is_none()
                && let Ok(bytes) = fs::read(&entry.path)
                && let Ok(font) = Font::from_bytes(bytes, FontSettings::default())
            {
                entry.loaded = Some(font);
            }
            if let Some(font) = &entry.loaded
                && font.lookup_glyph_index(ch) != 0
            {
                return Some(font.rasterize(ch, px));
            }
        }
        Some(primary.rasterize(ch, px))
    }

    fn glyph(&self, ch: char, px: f32) -> Option<Arc<CachedGlyph>> {
        if self.primary.is_none() {
            return None;
        }
        let key = (ch, (px * 10.0).round().clamp(0.0, f32::from(u16::MAX)) as u16);
        if let Some(hit) = self.cache.lock().unwrap_or_else(|e| e.into_inner()).get(&key) {
            return Some(Arc::clone(hit));
        }
        let (metrics, bitmap) = self.rasterize(ch, px)?;
        let glyph = Arc::new(CachedGlyph { metrics, bitmap });
        let mut cache = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if cache.len() >= MAX_CACHED_GLYPHS {
            cache.clear();
        }
        cache.insert(key, Arc::clone(&glyph));
        Some(glyph)
    }

    /// Draw `text` at `(x, top_y)` with pixel size `px` (or scaled bitmap fallback),
    /// returning the ending X coordinate after the last character.
    pub fn draw_text(
        &self,
        raster: &mut Image,
        x: i32,
        top_y: i32,
        px: f32,
        bitmap_scale: i32,
        text: &str,
        color: Rgba,
    ) -> i32 {
        let Some(primary) = self.primary.as_ref() else {
            raster.text(x, top_y, text, bitmap_scale, color);
            return x + text.chars().count() as i32 * 6 * bitmap_scale.max(1);
        };
        let ascent = primary
            .horizontal_line_metrics(px)
            .map(|m| m.ascent.ceil() as i32)
            .unwrap_or((px * 0.8) as i32);
        let baseline = top_y + ascent;
        let mut pen_x = x as f32;
        for ch in text.chars() {
            let Some(glyph) = self.glyph(ch, px) else { continue };
            let gx = pen_x.round() as i32 + glyph.metrics.xmin;
            let gy = baseline - glyph.metrics.height as i32 - glyph.metrics.ymin;
            blend_glyph(
                raster,
                gx,
                gy,
                glyph.metrics.width,
                glyph.metrics.height,
                &glyph.bitmap,
                color,
            );
            pen_x += glyph.metrics.advance_width;
        }
        pen_x.round() as i32
    }

    /// Width of one monospace cell at `px` for cursor underline sizing.
    pub fn cell_width(&self, px: f32, bitmap_scale: i32) -> i32 {
        if let Some(glyph) = self.glyph('M', px) {
            glyph.metrics.advance_width.round().max(6.0) as i32
        } else {
            6 * bitmap_scale.max(1)
        }
    }
}

fn blend_glyph(
    raster: &mut Image,
    gx: i32,
    gy: i32,
    w: usize,
    h: usize,
    alpha_map: &[u8],
    color: Rgba,
) {
    let rw = raster.width as i32;
    let rh = raster.height as i32;
    for row in 0..h {
        let py = gy + row as i32;
        if py < 0 || py >= rh {
            continue;
        }
        let src_row = row * w;
        let dst_row = (py as usize) * (raster.width as usize);
        for col in 0..w {
            let a = alpha_map[src_row + col] as u32;
            if a == 0 {
                continue;
            }
            let px = gx + col as i32;
            if px < 0 || px >= rw {
                continue;
            }
            let idx = dst_row + px as usize;
            let bg = raster.pixels[idx];
            if a == 255 {
                raster.pixels[idx] = color;
            } else {
                let inv = 255 - a;
                raster.pixels[idx] = Rgba::new(
                    ((color.r as u32 * a + bg.r as u32 * inv + 127) / 255) as u8,
                    ((color.g as u32 * a + bg.g as u32 * inv + 127) / 255) as u8,
                    ((color.b as u32 * a + bg.b as u32 * inv + 127) / 255) as u8,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fallback_face_loads_only_for_missing_primary_glyph() {
        let fixtures = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../rio/tests/fixtures"
        );
        let primary = format!("{fixtures}/tiny-primary.ttf");
        let fallback = format!("{fixtures}/tiny-fallback.ttf");
        let font = ConsoleFont::from_paths(&[primary, fallback], 16.0);
        assert!(font.has_ttf());
        assert!(font.fallbacks.lock().unwrap().iter().all(|f| f.loaded.is_none()));
        assert!(font.rasterize('A', 16.0).is_some());
        assert!(font.fallbacks.lock().unwrap().iter().all(|f| f.loaded.is_none()));
        assert!(font.rasterize('\u{E0B0}', 16.0).is_some());
        assert!(font.fallbacks.lock().unwrap().iter().any(|f| f.loaded.is_some()));
    }

    #[test]
    fn glyphs_are_cached_by_rune_and_pixel_size() {
        let fixtures = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../rio/tests/fixtures"
        );
        let primary = format!("{fixtures}/tiny-primary.ttf");
        let font = ConsoleFont::from_paths(&[primary], 18.0);
        let mut raster = Image::filled(160, 32, Rgba::new(14, 20, 30));
        font.draw_text(&mut raster, 0, 0, 18.0, 2, "user: ", Rgba::WHITE);
        let cached = font.cached_glyphs();
        assert_eq!(cached, "user: ".chars().collect::<std::collections::BTreeSet<_>>().len());
        let first_pixels = raster.pixels.clone();
        font.draw_text(&mut raster, 0, 0, 18.0, 2, "user: ", Rgba::WHITE);
        assert_eq!(font.cached_glyphs(), cached, "second draw reuses cached glyphs");

        let mut same = Image::filled(160, 32, Rgba::new(14, 20, 30));
        font.draw_text(&mut same, 0, 0, 18.0, 2, "user: ", Rgba::WHITE);
        assert_eq!(same.pixels, first_pixels);

        let mut sized = Image::filled(160, 32, Rgba::new(14, 20, 30));
        font.draw_text(&mut sized, 0, 0, 24.0, 2, "user: ", Rgba::WHITE);
        assert!(font.cached_glyphs() > cached, "a different pixel size is cached separately");
    }
}
