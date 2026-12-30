//! Fixed-cell shell font (design §6 "Font"): the builtin 5×7 face in a 6×8
//! design box or a Plan 9 `.font` face, scaled into one cell per rune and
//! cached as coverage masks.  The primary face is read once in
//! [`ShellFont::from_spec`]; fallback TTF faces load only when a rune is
//! missing from every face already loaded.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::fs::File;
use std::io::Read;
use std::sync::Arc;

use fontdue::{Font as TtfFont, FontSettings};
use guitools::canvas::glyph_rows;
use guitools::pixel::Rgba;
use r9_desktop_config::{FontSpec, FontWeight};
use r9_draw::fontfile::{FontAssetSource, FontFace, FontLoadOptions};

use crate::effects::Canvas;

pub const DEFAULT_FONT_PATH: &str = "/lib/font/ttf/HackNerdFontMono-Regular.ttf";
pub const DEFAULT_FALLBACK_PATH: &str = "/lib/font/ttf/DejaVuSansMNerdFontMono-Regular.ttf";

const BUILTIN_W: i32 = 6;
const BUILTIN_H: i32 = 8;
const BUILTIN_ASCENT: i32 = 7;
const MAX_CELL: i32 = 512;
const MAX_TTF_BYTES: usize = 16 << 20;
const TTF_REF_PX: f32 = 8.0;
const REPLACEMENT: [u8; 7] = [0x1F, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1F];

/// Pixel metrics of one shell cell; `height` is the glyph box, `pitch()` the row step.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct CellMetrics {
    pub width: i32,
    pub height: i32,
    pub ascent: i32,
    pub line_spacing: i32,
    pub padding: i32,
}

impl CellMetrics {
    pub const fn pitch(&self) -> i32 {
        self.height + self.line_spacing
    }
}

/// Why a configured Plan 9 face was replaced by the builtin face.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FontDiagnostic {
    pub path: String,
    pub reason: String,
}

impl fmt::Display for FontDiagnostic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "shell font {}: {}; using builtin font", self.path, self.reason)
    }
}

/// A cell-sized 8-bit coverage mask, row-major `width × height`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GlyphMask {
    pub width: u32,
    pub height: u32,
    pub coverage: Vec<u8>,
}

impl GlyphMask {
    pub fn coverage_at(&self, x: u32, y: u32) -> u8 {
        if x >= self.width || y >= self.height {
            return 0;
        }
        self.coverage[(y * self.width + x) as usize]
    }
}

/// Unscaled source box: `w × h` coverage with the baseline at `ascent`.
struct Native {
    w: i32,
    h: i32,
    cov: Vec<u8>,
}

#[derive(Default)]
struct MaskCache {
    entries: HashMap<char, (Arc<GlyphMask>, u64)>,
    order: BTreeMap<u64, char>,
    bytes: usize,
    tick: u64,
}

impl MaskCache {
    fn get(&mut self, ch: char) -> Option<Arc<GlyphMask>> {
        self.tick += 1;
        let (mask, last) = self.entries.get_mut(&ch)?;
        self.order.remove(last);
        *last = self.tick;
        self.order.insert(self.tick, ch);
        Some(mask.clone())
    }

    fn insert(&mut self, ch: char, mask: Arc<GlyphMask>) {
        let size = mask.coverage.len();
        while !self.entries.is_empty()
            && (self.entries.len() >= ShellFont::MAX_CACHED_GLYPHS
                || self.bytes + size > ShellFont::MAX_CACHE_BYTES)
        {
            let Some((_, old)) = self.order.pop_first() else { break };
            if let Some((m, _)) = self.entries.remove(&old) {
                self.bytes -= m.coverage.len();
            }
        }
        if size > ShellFont::MAX_CACHE_BYTES {
            return;
        }
        self.tick += 1;
        self.bytes += size;
        self.order.insert(self.tick, ch);
        self.entries.insert(ch, (mask, self.tick));
    }
}

struct TtfFace {
    font: TtfFont,
    path: String,
}

impl TtfFace {
    fn load(path: &str) -> Result<Self, String> {
        let mut bytes = Vec::new();
        File::open(path)
            .map_err(|e| format!("{e}"))?
            .take(MAX_TTF_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("{e}"))?;
        if bytes.len() > MAX_TTF_BYTES {
            return Err(format!("font exceeds {MAX_TTF_BYTES} bytes"));
        }
        let font = TtfFont::from_bytes(
            bytes,
            FontSettings { load_substitutions: false, ..FontSettings::default() },
        )
        .map_err(|e| e.to_string())?;
        Ok(Self { font, path: path.to_string() })
    }

    fn has_glyph(&self, ch: char) -> bool {
        self.font.lookup_glyph_index(ch) != 0
    }

    fn native_metrics(&self) -> (i32, i32, i32) {
        let (ascent, height) = match self.font.horizontal_line_metrics(TTF_REF_PX) {
            Some(m) => {
                let ascent = m.ascent.max(1.0);
                let height = (m.ascent - m.descent + m.line_gap.max(0.0)).max(ascent);
                (ascent, height)
            }
            None => (TTF_REF_PX * 0.8, TTF_REF_PX),
        };
        let advance = self.font.metrics('M', TTF_REF_PX).advance_width;
        let advance = if advance > 0.0 {
            advance
        } else {
            let zero = self.font.metrics('0', TTF_REF_PX).advance_width;
            if zero > 0.0 { zero } else { TTF_REF_PX * 0.6 }
        };
        let nw = advance.round().clamp(1.0, MAX_CELL as f32) as i32;
        let nh = height.round().clamp(1.0, MAX_CELL as f32) as i32;
        let na = ascent.round().clamp(1.0, nh as f32) as i32;
        (nw, nh, na)
    }
}

struct LazyFace {
    path: String,
    attempted: bool,
    loaded: Option<TtfFace>,
}

impl LazyFace {
    fn new(path: &str) -> Self {
        Self { path: path.to_string(), attempted: false, loaded: None }
    }

    fn font(&mut self) -> Option<&TtfFace> {
        if !self.attempted {
            self.attempted = true;
            self.loaded = TtfFace::load(&self.path).ok();
        }
        self.loaded.as_ref()
    }
}

pub struct ShellFont {
    face: Option<FontFace>,
    ttf_faces: Vec<TtfFace>,
    lazy_faces: Vec<LazyFace>,
    native_w: i32,
    native_h: i32,
    native_ascent: i32,
    metrics: CellMetrics,
    antialias: bool,
    bold: bool,
    cache: MaskCache,
}

impl fmt::Debug for ShellFont {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ShellFont")
            .field("face", &self.face.as_ref().map(FontFace::name))
            .field(
                "ttf_faces",
                &self.ttf_faces.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            )
            .field(
                "lazy_faces",
                &self.lazy_faces.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
            )
            .field("metrics", &self.metrics)
            .field("antialias", &self.antialias)
            .field("bold", &self.bold)
            .finish()
    }
}

fn clamp_px(v: u32) -> i32 {
    v.min(MAX_CELL as u32) as i32
}

impl ShellFont {
    pub const MAX_CACHED_GLYPHS: usize = 4096;
    pub const MAX_CACHE_BYTES: usize = 8 << 20;

    fn load_ttf_chain(paths: &[String]) -> Result<(TtfFace, Vec<LazyFace>), String> {
        let mut first_err = None;
        for (idx, path) in paths.iter().enumerate() {
            match TtfFace::load(path) {
                Ok(primary) => {
                    let lazy = paths[idx + 1..].iter().map(|p| LazyFace::new(p)).collect();
                    return Ok((primary, lazy));
                }
                Err(e) => {
                    if first_err.is_none() {
                        first_err = Some(e);
                    }
                }
            }
        }
        Err(first_err.unwrap_or_else(|| "no font paths".into()))
    }

    fn default_ttf_paths() -> Vec<String> {
        vec![DEFAULT_FONT_PATH.to_string(), DEFAULT_FALLBACK_PATH.to_string()]
    }

    /// Build the shell font; an unusable Plan 9 face yields the builtin face at
    /// the requested settings plus one diagnostic.
    ///
    /// `FontSpec::Builtin` uses the same default TTF chain as the rest of the
    /// desktop (Hack Nerd Font Mono primary, lazily-loaded DejaVu Sans Mono
    /// Nerd Font fallback) and only drops to the 5×7 builtin face when neither
    /// font file can be loaded.
    pub fn from_spec(spec: &FontSpec, source: &dyn FontAssetSource) -> (Self, Option<FontDiagnostic>) {
        match spec {
            FontSpec::Builtin { scale, size, line_spacing, padding, weight, antialias } => {
                let paths = Self::default_ttf_paths();
                let font = match Self::load_ttf_chain(&paths) {
                    Ok((primary, lazy_faces)) => {
                        let native = primary.native_metrics();
                        Self::build(
                            None,
                            vec![primary],
                            lazy_faces,
                            Some(native),
                            *scale,
                            *size,
                            *line_spacing,
                            *padding,
                            *weight,
                            true,
                        )
                    }
                    Err(_) => Self::build(
                        None,
                        Vec::new(),
                        Vec::new(),
                        None,
                        *scale,
                        *size,
                        *line_spacing,
                        *padding,
                        *weight,
                        *antialias,
                    ),
                };
                (font, None)
            }
            FontSpec::Ttf { path, fallback_paths, scale, size, line_spacing, padding, weight, antialias } => {
                let fail = |reason: String| FontDiagnostic { path: path.clone(), reason };
                let mut paths = Vec::with_capacity(fallback_paths.len() + 2);
                paths.push(path.clone());
                paths.extend(fallback_paths.iter().cloned());
                if !paths.iter().any(|p| p == DEFAULT_FALLBACK_PATH) {
                    paths.push(DEFAULT_FALLBACK_PATH.to_string());
                }
                let (faces, lazy_faces, native, diag) = match Self::load_ttf_chain(&paths) {
                    Ok((primary, lazy_faces)) => {
                        let native = primary.native_metrics();
                        (vec![primary], lazy_faces, native, None)
                    }
                    Err(reason) => {
                        (Vec::new(), Vec::new(), (BUILTIN_W, BUILTIN_H, BUILTIN_ASCENT), Some(fail(reason)))
                    }
                };
                let font = Self::build(
                    None,
                    faces,
                    lazy_faces,
                    Some(native),
                    *scale,
                    *size,
                    *line_spacing,
                    *padding,
                    *weight,
                    *antialias,
                );
                (font, diag)
            }
            FontSpec::Plan9 { path, scale, size, line_spacing, padding, weight, antialias } => {
                let fail = |reason: String| FontDiagnostic { path: path.clone(), reason };
                let face = FontFace::load(path, source, FontLoadOptions::default())
                    .map_err(|e| fail(e.to_string()))
                    .and_then(|face| {
                        if face.advance() <= 0 || face.height() <= 0 || face.ascent() <= 0 {
                            Err(fail("face has no usable cell".into()))
                        } else {
                            Ok(face)
                        }
                    });
                let (face, diag) = match face {
                    Ok(face) => (Some(face), None),
                    Err(diag) => (None, Some(diag)),
                };
                let font = Self::build(face, Vec::new(), Vec::new(), None, *scale, *size, *line_spacing, *padding, *weight, *antialias);
                (font, diag)
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn build(
        face: Option<FontFace>,
        ttf_faces: Vec<TtfFace>,
        lazy_faces: Vec<LazyFace>,
        native: Option<(i32, i32, i32)>,
        scale: u32,
        size: u32,
        line_spacing: u32,
        padding: u32,
        weight: FontWeight,
        antialias: bool,
    ) -> Self {
        let (nw, nh, na) = match (&face, native) {
            (Some(f), _) => (f.advance().min(MAX_CELL), f.height().min(MAX_CELL), f.ascent().min(MAX_CELL)),
            (None, Some((w, h, a))) => (w.min(MAX_CELL), h.min(MAX_CELL), a.min(MAX_CELL)),
            (None, None) => (BUILTIN_W, BUILTIN_H, BUILTIN_ASCENT),
        };
        let (width, height) = if size > 0 {
            let h = clamp_px(size);
            let w = (2 * i64::from(nw) * i64::from(h) + i64::from(nh)) / (2 * i64::from(nh));
            (w as i32, h)
        } else {
            let s = scale.clamp(1, 16) as i32;
            (nw * s, nh * s)
        };
        let (width, height) = (width.clamp(1, MAX_CELL), height.clamp(1, MAX_CELL));
        let ascent = ((2 * i64::from(na) * i64::from(height) + i64::from(nh)) / (2 * i64::from(nh))) as i32;
        Self {
            face,
            ttf_faces,
            lazy_faces,
            native_w: nw,
            native_h: nh,
            native_ascent: na,
            metrics: CellMetrics {
                width,
                height,
                ascent,
                line_spacing: clamp_px(line_spacing),
                padding: clamp_px(padding),
            },
            antialias,
            bold: weight == FontWeight::Bold,
            cache: MaskCache::default(),
        }
    }

    pub fn metrics(&self) -> CellMetrics {
        self.metrics
    }

    pub fn is_builtin(&self) -> bool {
        self.face.is_none() && self.ttf_faces.is_empty()
    }

    pub fn cached_glyphs(&self) -> usize {
        self.cache.entries.len()
    }

    pub fn cache_bytes(&self) -> usize {
        self.cache.bytes
    }

    /// The scaled cell mask for a rune; missing runes get a builtin replacement.
    pub fn mask(&mut self, ch: char) -> Arc<GlyphMask> {
        if let Some(hit) = self.cache.get(ch) {
            return hit;
        }
        let mut mask = match self.ttf_mask(ch) {
            Some(mask) => mask,
            None => {
                let native = self.face_native(ch).unwrap_or_else(|| builtin_native(ch));
                resample(&native, self.metrics.width, self.metrics.height, self.antialias)
            }
        };
        if self.bold {
            embolden(&mut mask);
        }
        let mask = Arc::new(mask);
        self.cache.insert(ch, mask.clone());
        mask
    }

    fn ttf_mask(&mut self, ch: char) -> Option<GlyphMask> {
        let (w, h, ascent) = (self.metrics.width, self.metrics.height, self.metrics.ascent);
        if !self.ttf_faces.iter().any(|face| face.has_glyph(ch)) {
            let face = self.lazy_faces.iter_mut().find_map(|lazy| {
                let face = lazy.font()?;
                face.has_glyph(ch).then_some(face)
            })?;
            return Some(Self::rasterize_ttf(face, ch, w, h, ascent, self.antialias));
        }
        let face = self.ttf_faces.iter().find(|face| face.has_glyph(ch))?;
        Some(Self::rasterize_ttf(face, ch, w, h, ascent, self.antialias))
    }

    fn rasterize_ttf(
        face: &TtfFace,
        ch: char,
        w: i32,
        h: i32,
        ascent: i32,
        antialias: bool,
    ) -> GlyphMask {
        let (m, bitmap) = face.font.rasterize(ch, h.max(1) as f32);
        let mut cov = vec![0u8; (w * h) as usize];
        let top = ascent - m.ymin - m.height as i32;
        for row in 0..m.height {
            let dy = top + row as i32;
            if !(0..h).contains(&dy) {
                continue;
            }
            let base = row * m.width;
            for col in 0..m.width {
                let dx = m.xmin + col as i32;
                if !(0..w).contains(&dx) {
                    continue;
                }
                let Some(&value) = bitmap.get(base + col) else { continue };
                let value = if antialias { value } else if value >= 128 { 255 } else { 0 };
                if value != 0 {
                    cov[(dy * w + dx) as usize] = value;
                }
            }
        }
        GlyphMask { width: w as u32, height: h as u32, coverage: cov }
    }

    fn face_native(&mut self, ch: char) -> Option<Native> {
        let (w, h, ascent) = (self.native_w, self.native_h, self.native_ascent);
        let glyph = self.face.as_mut()?.glyph(ch)?;
        let m = glyph.metrics;
        let mut cov = vec![0u8; (w * h) as usize];
        for my in 0..m.height() {
            let by = ascent + m.top + my as i32;
            if !(0..h).contains(&by) {
                continue;
            }
            for mx in 0..m.width {
                let bx = m.left + mx as i32;
                if (0..w).contains(&bx) {
                    cov[(by * w + bx) as usize] = glyph.coverage_at(mx, my);
                }
            }
        }
        Some(Native { w, h, cov })
    }

    /// Paint one rune with its cell's top-left at `(x, y)`, blending by coverage.
    pub fn draw_glyph(&mut self, cv: &mut Canvas<'_>, x: i32, y: i32, ch: char, fg: Rgba) {
        if fg.a == 0 {
            return;
        }
        let mask = self.mask(ch);
        let clip = cv.clip();
        let (w, h) = (mask.width as i32, mask.height as i32);
        let x0 = clip.min.x.saturating_sub(x).max(0);
        let y0 = clip.min.y.saturating_sub(y).max(0);
        let x1 = clip.max.x.saturating_sub(x).min(w);
        let y1 = clip.max.y.saturating_sub(y).min(h);
        for my in y0..y1 {
            for mx in x0..x1 {
                let c = mask.coverage[(my * w + mx) as usize];
                if c == 0 {
                    continue;
                }
                let a = ((u32::from(fg.a) * u32::from(c) + 127) / 255) as u8;
                cv.put(x + mx, y + my, Rgba { a, ..fg });
            }
        }
    }

    /// Paint a string one cell per rune; returns the pen x after the last cell.
    pub fn draw_text(&mut self, cv: &mut Canvas<'_>, x: i32, y: i32, text: &str, fg: Rgba) -> i32 {
        let mut pen = x;
        for ch in text.chars() {
            self.draw_glyph(cv, pen, y, ch, fg);
            pen = pen.saturating_add(self.metrics.width);
        }
        pen
    }
}

fn builtin_native(ch: char) -> Native {
    let mut rows = glyph_rows(ch);
    if rows == [0; 7] && !ch.is_whitespace() {
        rows = REPLACEMENT;
    }
    let mut cov = vec![0u8; (BUILTIN_W * BUILTIN_H) as usize];
    for (y, bits) in rows.iter().enumerate() {
        for x in 0..5 {
            if bits & (1 << (4 - x)) != 0 {
                cov[y * BUILTIN_W as usize + x] = 255;
            }
        }
    }
    Native { w: BUILTIN_W, h: BUILTIN_H, cov }
}

/// Nearest-neighbour at pixel centres, or exact area coverage when `aa`.
fn resample(src: &Native, dw: i32, dh: i32, aa: bool) -> GlyphMask {
    let (sw, sh) = (i64::from(src.w), i64::from(src.h));
    let (dw64, dh64) = (i64::from(dw), i64::from(dh));
    let at = |x: i64, y: i64| i64::from(src.cov[(y * sw + x) as usize]);
    let mut coverage = Vec::with_capacity((dw * dh) as usize);
    for dy in 0..dh64 {
        for dx in 0..dw64 {
            let v = if aa {
                // Destination pixel spans [dx·sw, dx·sw+sw) where a source pixel spans [sx·dw, sx·dw+dw).
                let (lx, ly) = (dx * sw, dy * sh);
                let mut sum = 0i64;
                for sy in ly / dh64..((ly + sh + dh64 - 1) / dh64).min(sh) {
                    let oy = (ly + sh).min((sy + 1) * dh64) - ly.max(sy * dh64);
                    for sx in lx / dw64..((lx + sw + dw64 - 1) / dw64).min(sw) {
                        let ox = (lx + sw).min((sx + 1) * dw64) - lx.max(sx * dw64);
                        sum += at(sx, sy) * ox * oy;
                    }
                }
                let area = sw * sh;
                (sum + area / 2) / area
            } else {
                at(((2 * dx + 1) * sw) / (2 * dw64), ((2 * dy + 1) * sh) / (2 * dh64))
            };
            coverage.push(v as u8);
        }
    }
    GlyphMask { width: dw as u32, height: dh as u32, coverage }
}

/// One-pixel rightward dilation, clipped to the cell.
fn embolden(mask: &mut GlyphMask) {
    let w = mask.width as usize;
    for row in mask.coverage.chunks_mut(w) {
        for x in (1..w).rev() {
            row[x] = row[x].max(row[x - 1]);
        }
    }
}
