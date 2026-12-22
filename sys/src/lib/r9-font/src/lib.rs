//! Shared Nix-configured TrueType UI font loader and cached alpha rasterizer
//! for Plan r9 desktop applications (`stats`/`guitools`, `netmgr`, `bar`, etc.).
//!
//! Reads the active `services.desktop.shell.font` TTF + fallback chain from
//! `r9-desktop-config::load_active_resolved()` once per process and caches
//! rasterized glyphs by `(char, px_tenths)`. Returns `None` when no TTF files
//! are available (e.g., host unit tests) so callers keep clean bitmap fallback.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex, OnceLock};

use fontdue::{Font, FontSettings};
use r9_desktop_config::{FontSpec, load_active_resolved};

pub const DEFAULT_FONT_PATH: &str = "/lib/font/ttf/HackNerdFontMono-Regular.ttf";
pub const DEFAULT_FALLBACK_PATH: &str = "/lib/font/ttf/DejaVuSansMNerdFontMono-Regular.ttf";
const MAX_CACHED_GLYPHS: usize = 4096;

#[derive(Clone)]
struct CachedGlyph {
    width: usize,
    height: usize,
    xmin: i32,
    ymin: i32,
    advance: f32,
    bitmap: Vec<u8>,
}

struct LazyFace {
    path: String,
    loaded: Option<Font>,
}

pub struct UiFont {
    primary: Option<Font>,
    fallbacks: Mutex<Vec<LazyFace>>,
    configured_px: f32,
    antialias: bool,
    cache: Mutex<HashMap<(char, u16), Arc<CachedGlyph>>>,
}

impl UiFont {
    /// Process-wide UI font loaded once from the active Nix desktop configuration.
    pub fn active() -> &'static Self {
        static INSTANCE: OnceLock<UiFont> = OnceLock::new();
        INSTANCE.get_or_init(Self::load_active)
    }

    pub fn load_active() -> Self {
        let resolved = load_active_resolved();
        let (paths, configured_px, antialias) = match resolved.font {
            FontSpec::Ttf { path, mut fallback_paths, size, antialias, .. } => {
                let mut all = vec![path];
                all.append(&mut fallback_paths);
                if !all.iter().any(|p| p == DEFAULT_FALLBACK_PATH) {
                    all.push(DEFAULT_FALLBACK_PATH.to_string());
                }
                (all, size.clamp(10, 32) as f32, antialias)
            }
            _ => (
                vec![DEFAULT_FONT_PATH.to_string(), DEFAULT_FALLBACK_PATH.to_string()],
                16.0,
                true,
            ),
        };
        Self::from_paths(&paths, configured_px, antialias)
    }

    pub fn from_paths(paths: &[String], configured_px: f32, antialias: bool) -> Self {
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
            configured_px,
            antialias,
            cache: Mutex::new(HashMap::new()),
        }
    }

    pub fn has_ttf(&self) -> bool {
        self.primary.is_some()
    }

    fn rasterize(&self, ch: char, px: f32) -> Option<(fontdue::Metrics, Vec<u8>)> {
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

    pub fn configured_px(&self) -> f32 {
        self.configured_px
    }

    /// Map legacy 5×7 bitmap `scale` (`1` compact UI, `2` menu/header, `3+` large)
    /// to a crisp TTF pixel size that fits existing compact row heights cleanly.
    pub fn px_for_scale(&self, scale: i32) -> f32 {
        match scale.max(1) {
            1 => 10.5,
            2 => 14.5,
            s => 10.5 + (s - 1) as f32 * 5.0,
        }
    }

    fn glyph(&self, ch: char, px: f32) -> Option<Arc<CachedGlyph>> {
        if self.primary.is_none() {
            return None;
        }
        let px = px.clamp(6.0, 96.0);
        let key = (ch, (px * 10.0).round() as u16);
        {
            let guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(hit) = guard.get(&key) {
                return Some(Arc::clone(hit));
            }
        }
        let (metrics, mut bitmap) = self.rasterize(ch, px)?;
        if !self.antialias {
            for a in &mut bitmap {
                *a = if *a >= 128 { 255 } else { 0 };
            }
        }
        let entry = Arc::new(CachedGlyph {
            width: metrics.width,
            height: metrics.height,
            xmin: metrics.xmin,
            ymin: metrics.ymin,
            advance: metrics.advance_width,
            bitmap,
        });
        let mut guard = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if guard.len() >= MAX_CACHED_GLYPHS {
            guard.clear();
        }
        guard.insert(key, Arc::clone(&entry));
        Some(entry)
    }

    /// Measure `text` pixel width at `px`, or `None` when no TTF is loaded.
    pub fn measure_width(&self, px: f32, text: &str) -> Option<i32> {
        if self.primary.is_none() {
            return None;
        }
        let mut w = 0.0f32;
        for ch in text.chars() {
            if let Some(g) = self.glyph(ch, px) {
                w += g.advance;
            }
        }
        Some(w.ceil() as i32)
    }

    /// Rasterize `text` at `(x, top_y)` with pixel size `px`, invoking
    /// `plot(px_x, px_y, alpha)` for every non-zero pixel. Returns `Some(end_x)`
    /// if TTF rendered, or `None` if no TTF is loaded (caller falls back to bitmap).
    pub fn draw_alpha(
        &self,
        x: i32,
        top_y: i32,
        px: f32,
        text: &str,
        mut plot: impl FnMut(i32, i32, u8),
    ) -> Option<i32> {
        let primary = self.primary.as_ref()?;
        let ascent = primary
            .horizontal_line_metrics(px)
            .map(|m| m.ascent.ceil() as i32)
            .unwrap_or((px * 0.8) as i32);
        // Shift baseline slightly up so compact 10.5px UI text centers inside
        // legacy 7px-tall bitmap baselines (`y + 2` in stats/netmgr/bar).
        let baseline = top_y + ascent - 1;
        let mut pen_x = x as f32;
        for ch in text.chars() {
            let Some(g) = self.glyph(ch, px) else { continue };
            let gx = pen_x.round() as i32 + g.xmin;
            let gy = baseline - g.height as i32 - g.ymin;
            for row in 0..g.height {
                let py = gy + row as i32;
                let src = row * g.width;
                for col in 0..g.width {
                    let a = g.bitmap[src + col];
                    if a != 0 {
                        plot(gx + col as i32, py, a);
                    }
                }
            }
            pen_x += g.advance;
        }
        Some(pen_x.round() as i32)
    }

    /// Convenience alpha-blend into a packed row-major `[R, G, B, A]` buffer.
    pub fn draw_rgba(
        &self,
        pixels: &mut [u8],
        width: usize,
        height: usize,
        x: i32,
        top_y: i32,
        px: f32,
        text: &str,
        color: [u8; 4],
    ) -> Option<i32> {
        let w = width as i32;
        let h = height as i32;
        self.draw_alpha(x, top_y, px, text, |px_x, px_y, alpha| {
            if px_x < 0 || px_y < 0 || px_x >= w || px_y >= h {
                return;
            }
            let off = (px_y as usize * width + px_x as usize) * 4;
            if alpha == 255 {
                pixels[off..off + 4].copy_from_slice(&color);
            } else {
                let a = alpha as u32;
                let inv = 255 - a;
                pixels[off] = ((color[0] as u32 * a + pixels[off] as u32 * inv + 127) / 255) as u8;
                pixels[off + 1] =
                    ((color[1] as u32 * a + pixels[off + 1] as u32 * inv + 127) / 255) as u8;
                pixels[off + 2] =
                    ((color[2] as u32 * a + pixels[off + 2] as u32 * inv + 127) / 255) as u8;
                pixels[off + 3] = 255;
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn absent_ttf_returns_none_for_graceful_bitmap_fallback() {
        let font = UiFont::from_paths(&["/no/such/font.ttf".to_string()], 16.0, true);
        assert!(!font.has_ttf());
        assert_eq!(font.measure_width(12.0, "hello"), None);
        assert_eq!(font.draw_alpha(0, 0, 12.0, "hello", |_, _, _| {}), None);
    }

    #[test]
    fn scale_mapping_stays_compact_for_ui_rows() {
        let font = UiFont::from_paths(&[], 16.0, true);
        assert!(font.px_for_scale(1) >= 10.0 && font.px_for_scale(1) <= 12.0);
        assert!(font.px_for_scale(2) >= 14.0 && font.px_for_scale(2) <= 16.0);
    }

    #[test]
    fn fallback_face_loads_only_for_missing_primary_glyph() {
        let fixtures = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../libstd_r9/examples/rio/tests/fixtures"
        );
        let primary = format!("{fixtures}/tiny-primary.ttf");
        let fallback = format!("{fixtures}/tiny-fallback.ttf");
        let font = UiFont::from_paths(&[primary, fallback], 16.0, true);
        assert!(font.has_ttf());
        assert!(font.fallbacks.lock().unwrap().iter().all(|f| f.loaded.is_none()));
        assert!(font.measure_width(12.0, "AB").is_some());
        assert!(font.fallbacks.lock().unwrap().iter().all(|f| f.loaded.is_none()));
        assert!(font.measure_width(12.0, "\u{E0B0}").is_some());
        assert!(font.fallbacks.lock().unwrap().iter().any(|f| f.loaded.is_some()));
    }
}
