//! Shared Nix-configured TrueType UI font loader and cached alpha rasterizer
//! for Plan r9 desktop applications (`stats`/`guitools`, `netmgr`, `bar`, etc.).
//!
//! Reads the active `services.desktop.shell.font` TTF + fallback chain from
//! `r9-desktop-config::load_active_resolved()` once per process and caches
//! rasterized glyphs by `(char, px_tenths)`. Returns `None` when no TTF files
//! are available (e.g., host unit tests) so callers keep clean bitmap fallback.
//!
//! `from_font_spec` / `from_resolved` build an owned, reloadable font for
//! shared `r9-gpui` consumers; `UiFont` also exposes the UI cell metrics
//! derived from the configured face, size, scale and line spacing.

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fs;
use std::sync::{Arc, Mutex, OnceLock};

use fontdue::{Font, FontSettings};
use r9_desktop_config::{FontSpec, FontWeight, ResolvedDesktop, load_active_resolved};

pub const DEFAULT_FONT_PATH: &str = "/lib/font/ttf/HackNerdFontMono-Regular.ttf";
pub const DEFAULT_FALLBACK_PATH: &str = "/lib/font/ttf/DejaVuSansMNerdFontMono-Regular.ttf";
/// Native UI pixel size at widget scale 2 (`shell.font.scale = 2`), so the
/// baseline configuration is exactly 1.0× UI metrics.
pub const DEFAULT_NATIVE_PX: f32 = 14.5;
pub const MIN_FONT_SCALE: f32 = 0.5;
pub const MAX_FONT_SCALE: f32 = 2.0;
pub const DEFAULT_LINE_SPACING: u32 = 2;
pub const DEFAULT_PADDING: u32 = 6;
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
    font_scale: f32,
    line_spacing: u32,
    padding: u32,
    weight: FontWeight,
    paths: Vec<String>,
    diagnostic: Option<String>,
}

impl UiFont {
    /// Process-wide UI font loaded once from the active Nix desktop configuration.
    pub fn active() -> &'static Self {
        static INSTANCE: OnceLock<UiFont> = OnceLock::new();
        INSTANCE.get_or_init(Self::load_active)
    }

    pub fn load_active() -> Self {
        let resolved = load_active_resolved();
        Self::from_resolved(&resolved)
    }

    /// Build an owned UI font from a resolved desktop configuration.
    pub fn from_resolved(resolved: &ResolvedDesktop) -> Self {
        Self::from_font_spec(&resolved.font)
    }

    /// Build an owned UI font from the shared `shell.font` spec.
    ///
    /// * `Ttf`: loads the primary path, then the configured fallback paths
    ///   (always ending with the DejaVu fallback), with the configured size
    ///   and antialias setting.
    /// * `Builtin`: preserves the installer default (Hack + DejaVu TTF with
    ///   antialias on) so gen-0000 never regresses to 5×7 bitmap text; size,
    ///   scale and line spacing still follow the spec.
    /// * `Plan9`: `r9-font` has no `.font` parser; falls back to the default
    ///   UI TTF and records a diagnostic (`UiFont::diagnostic`).
    pub fn from_font_spec(spec: &FontSpec) -> Self {
        match spec {
            FontSpec::Ttf {
                path,
                fallback_paths,
                scale,
                size,
                line_spacing,
                padding,
                weight,
                antialias,
            } => {
                let mut all = vec![path.clone()];
                all.extend(fallback_paths.iter().cloned());
                if !all.iter().any(|p| p == DEFAULT_FALLBACK_PATH) {
                    all.push(DEFAULT_FALLBACK_PATH.to_string());
                }
                let mut font = Self::from_parts(
                    all,
                    configured_px_for(*size),
                    *antialias,
                    font_scale_for(*scale),
                    *line_spacing,
                    *padding,
                    *weight,
                    None,
                );
                if !font.has_ttf() {
                    font.diagnostic =
                        Some(format!("ttf font {path:?} unavailable; using bitmap fallback"));
                }
                font
            }
            FontSpec::Builtin { scale, size, line_spacing, padding, weight, .. } => {
                Self::from_parts(
                    default_paths(),
                    configured_px_for(*size),
                    true,
                    font_scale_for(*scale),
                    *line_spacing,
                    *padding,
                    *weight,
                    None,
                )
            }
            FontSpec::Plan9 { path, scale, size, line_spacing, padding, weight, .. } => {
                let diagnostic =
                    Some(format!("plan9 font {path:?} is not a TTF; using default UI font"));
                Self::from_parts(
                    default_paths(),
                    configured_px_for(*size),
                    true,
                    font_scale_for(*scale),
                    *line_spacing,
                    *padding,
                    *weight,
                    diagnostic,
                )
            }
        }
    }

    pub fn from_paths(paths: &[String], configured_px: f32, antialias: bool) -> Self {
        Self::from_parts(
            paths.to_vec(),
            configured_px,
            antialias,
            1.0,
            DEFAULT_LINE_SPACING,
            DEFAULT_PADDING,
            FontWeight::Normal,
            None,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn from_parts(
        paths: Vec<String>,
        configured_px: f32,
        antialias: bool,
        font_scale: f32,
        line_spacing: u32,
        padding: u32,
        weight: FontWeight,
        diagnostic: Option<String>,
    ) -> Self {
        let mut primary = None;
        let mut fallbacks = Vec::new();
        for path in &paths {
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
            font_scale,
            line_spacing,
            padding,
            weight,
            paths,
            diagnostic,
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

    /// Effective UI scale multiplier; baseline `shell.font.scale = 2` is 1.0×.
    pub fn font_scale(&self) -> f32 {
        self.font_scale
    }

    pub fn line_spacing(&self) -> u32 {
        self.line_spacing
    }

    pub fn padding(&self) -> u32 {
        self.padding
    }

    pub fn weight(&self) -> FontWeight {
        self.weight
    }

    pub fn antialias(&self) -> bool {
        self.antialias
    }

    /// The candidate face paths in load order (primary first).
    pub fn paths(&self) -> &[String] {
        &self.paths
    }

    /// A non-fatal configuration diagnostic (e.g. a Plan 9 `.font` fallback).
    pub fn diagnostic(&self) -> Option<&str> {
        self.diagnostic.as_deref()
    }

    /// Map legacy 5×7 bitmap `scale` (`1` compact UI, `2` menu/header, `3+` large)
    /// to a crisp TTF pixel size that fits existing compact row heights cleanly.
    /// `configured_px` and `font_scale` scale the baseline (scale 2 = 14.5px
    /// at the default native size and 1.0× scale).
    pub fn px_for_scale(&self, scale: i32) -> f32 {
        let base = match scale.max(1) {
            1 => 10.5,
            2 => 14.5,
            s => 10.5 + (s - 1) as f32 * 5.0,
        };
        let factor = (self.configured_px / DEFAULT_NATIVE_PX) * self.font_scale;
        (base * factor).clamp(6.0, 96.0)
    }

    /// Advance width of one glyph cell at widget `scale`.  With a loaded TTF
    /// this is at least the measured advance; otherwise the legacy 5×7 grid
    /// formula is scaled by size and font scale.
    pub fn cell_width(&self, scale: i32) -> i32 {
        let s = scale.max(1);
        let legacy = match s {
            1 => 8,
            2 => 11,
            _ => 8 + (s - 1) * 3,
        };
        let factor = (self.configured_px / DEFAULT_NATIVE_PX) * self.font_scale;
        let mut w = ((legacy as f32) * factor).ceil().max(1.0) as i32;
        if self.has_ttf() {
            let px = self.px_for_scale(s);
            if let Some(advance) = self.measure_width(px, "M") {
                w = w.max(advance + 1);
            }
        }
        w.max(1)
    }

    /// Line height of one text row at widget `scale`.
    pub fn cell_height(&self, scale: i32) -> i32 {
        let s = scale.max(1);
        let legacy = match s {
            1 => 14,
            2 => 19,
            _ => 14 + (s - 1) * 5,
        };
        let factor = (self.configured_px / DEFAULT_NATIVE_PX) * self.font_scale;
        let mut h = ((legacy as f32) * factor).ceil().max(1.0) as i32;
        if let Some(primary) = &self.primary {
            let px = self.px_for_scale(s);
            let line = primary
                .horizontal_line_metrics(px)
                .map(|m| (m.ascent - m.descent + m.line_gap).ceil() as i32)
                .unwrap_or((px * 1.2).ceil() as i32);
            h = h.max(line + 3);
        }
        h.max(1)
    }

    /// Full row pitch including configured `line_spacing`.
    pub fn line_height(&self, scale: i32) -> i32 {
        self.cell_height(scale) + self.line_spacing as i32
    }

    /// Width of `text` in UI cells at `scale`.
    pub fn text_width(&self, text: &str, scale: i32) -> i32 {
        text.chars().count() as i32 * self.cell_width(scale)
    }

    /// Truncate `text` to `max_width`, appending `…` when it does not fit.
    pub fn truncate_to_width(&self, text: &str, max_width: i32, scale: i32) -> String {
        let cell = self.cell_width(scale);
        let max_chars = (max_width / cell).max(0) as usize;
        if text.chars().count() <= max_chars {
            return text.to_owned();
        }
        if max_chars <= 1 {
            return "…".chars().take(max_chars).collect();
        }
        let mut out: String = text.chars().take(max_chars - 1).collect();
        out.push('…');
        out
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

fn default_paths() -> Vec<String> {
    vec![DEFAULT_FONT_PATH.to_string(), DEFAULT_FALLBACK_PATH.to_string()]
}

/// `size = 0` selects the native UI height; nonzero sizes are pixel heights.
fn configured_px_for(size: u32) -> f32 {
    if size == 0 {
        DEFAULT_NATIVE_PX
    } else {
        (size as f32).clamp(6.0, 96.0)
    }
}

/// Baseline `shell.font.scale = 2` maps to 1.0× UI metrics; extremes clamp so
/// controls remain usable.
fn font_scale_for(scale: u32) -> f32 {
    (scale.max(1) as f32 / 2.0).clamp(MIN_FONT_SCALE, MAX_FONT_SCALE)
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9_desktop_config::{FontSpec, FontWeight, ResolvedDesktop};

    fn fixture_dir() -> String {
        concat!(env!("CARGO_MANIFEST_DIR"), "/../../libstd_r9/examples/rio/tests/fixtures")
            .to_string()
    }

    fn hack_spec(size: u32, scale: u32, antialias: bool) -> FontSpec {
        FontSpec::Ttf {
            path: format!("{}/tiny-primary.ttf", fixture_dir()),
            fallback_paths: vec![format!("{}/tiny-fallback.ttf", fixture_dir())],
            scale,
            size,
            line_spacing: 2,
            padding: 6,
            weight: FontWeight::Normal,
            antialias,
        }
    }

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

    #[test]
    fn builtin_preserves_hack_fallback_and_antialias_default() {
        let spec = FontSpec::Builtin {
            scale: 2,
            size: 0,
            line_spacing: 2,
            padding: 6,
            weight: FontWeight::Normal,
            antialias: false,
        };
        let font = UiFont::from_font_spec(&spec);
        assert_eq!(
            font.paths(),
            &[DEFAULT_FONT_PATH.to_string(), DEFAULT_FALLBACK_PATH.to_string()]
        );
        assert!(font.antialias(), "builtin keeps antialias on for gen-0000");
        assert_eq!(font.font_scale(), 1.0);
        assert_eq!(font.configured_px(), DEFAULT_NATIVE_PX);
        assert!(font.diagnostic().is_none());
        assert_eq!(font.line_spacing(), 2);
        assert_eq!(font.padding(), 6);
    }

    #[test]
    fn ttf_spec_selects_primary_fallbacks_size_and_antialias() {
        let spec = hack_spec(24, 2, false);
        let font = UiFont::from_font_spec(&spec);
        assert!(font.has_ttf());
        assert_eq!(font.paths()[0], format!("{}/tiny-primary.ttf", fixture_dir()));
        assert_eq!(font.paths()[1], format!("{}/tiny-fallback.ttf", fixture_dir()));
        assert!(font.paths().iter().any(|p| p == DEFAULT_FALLBACK_PATH));
        assert_eq!(font.configured_px(), 24.0);
        assert!(!font.antialias());
        assert_eq!(font.font_scale(), 1.0);
        assert!(font.diagnostic().is_none());
    }

    #[test]
    fn plan9_spec_falls_back_to_default_ttf_with_diagnostic() {
        let spec = FontSpec::Plan9 {
            path: "/lib/font/bit/lucm/unicode.9.font".into(),
            scale: 2,
            size: 0,
            line_spacing: 2,
            padding: 6,
            weight: FontWeight::Normal,
            antialias: false,
        };
        let font = UiFont::from_font_spec(&spec);
        assert_eq!(
            font.paths(),
            &[DEFAULT_FONT_PATH.to_string(), DEFAULT_FALLBACK_PATH.to_string()]
        );
        assert!(font.antialias());
        let diagnostic = font.diagnostic().expect("plan9 fallback diagnostic");
        assert!(diagnostic.contains("plan9"), "{diagnostic}");
        assert!(diagnostic.contains("unicode.9.font"), "{diagnostic}");
    }

    #[test]
    fn scale_maps_baseline_two_to_one_and_clamps_extremes() {
        let font = |scale| {
            UiFont::from_font_spec(&FontSpec::Builtin {
                scale,
                size: 0,
                line_spacing: 2,
                padding: 6,
                weight: FontWeight::Normal,
                antialias: false,
            })
        };
        assert_eq!(font(2).font_scale(), 1.0);
        assert_eq!(font(1).font_scale(), MIN_FONT_SCALE);
        assert_eq!(font(6).font_scale(), MAX_FONT_SCALE);
        assert!(font(6).cell_width(1) > font(2).cell_width(1));
        assert!(font(1).cell_width(1) < font(2).cell_width(1));
    }

    #[test]
    fn size_changes_cell_metrics_for_ttf() {
        let small = UiFont::from_font_spec(&hack_spec(12, 2, true));
        let large = UiFont::from_font_spec(&hack_spec(28, 2, true));
        assert!(small.has_ttf() && large.has_ttf());
        assert!(large.cell_width(1) > small.cell_width(1));
        assert!(large.cell_height(1) > small.cell_height(1));
    }

    #[test]
    fn default_bitmap_metrics_match_legacy_grid_and_line_spacing() {
        let spec = FontSpec::Builtin {
            scale: 2,
            size: 0,
            line_spacing: 2,
            padding: 6,
            weight: FontWeight::Normal,
            antialias: false,
        };
        let font = UiFont::from_font_spec(&spec);
        assert!(!font.has_ttf(), "host default paths are absent");
        assert_eq!(font.cell_width(1), 8);
        assert_eq!(font.cell_height(1), 14);
        assert_eq!(font.cell_width(2), 11);
        assert_eq!(font.cell_height(2), 19);
        assert_eq!(font.line_height(1), 16);
        assert_eq!(font.text_width("abc", 1), 24);
        assert_eq!(font.truncate_to_width("abcdef", 24, 1), "ab…");
    }

    #[test]
    fn from_resolved_uses_the_resolved_font_spec() {
        let mut resolved = ResolvedDesktop::default();
        resolved.font = hack_spec(18, 3, true);
        let font = UiFont::from_resolved(&resolved);
        assert!(font.has_ttf());
        assert_eq!(font.configured_px(), 18.0);
        assert_eq!(font.font_scale(), 1.5);
    }
}
