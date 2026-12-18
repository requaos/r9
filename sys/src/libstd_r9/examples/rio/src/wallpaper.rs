//! Desktop wallpaper: bounded decode, integer-ratio scaling onto an opaque
//! fallback, and a cache that keeps one decoded source and one screen raster.

use std::collections::HashSet;
use std::fs::File;
use std::io::{self, Read};

use guitools::Image;
use guitools::codec::{self, DecodeBounds, DecodeError, Format};
use r9_desktop_config::{Fit, Rgba, WallpaperSpec};

pub const BOUNDS: DecodeBounds = DecodeBounds::WALLPAPER;
pub const MAX_INPUT_BYTES: usize = BOUNDS.max_input;

/// Where wallpaper bytes come from; tests substitute an in-memory source.
pub trait AssetSource {
    /// Read all of `path`, failing rather than returning more than `limit` bytes.
    fn read_bounded(&self, path: &str, limit: usize) -> io::Result<Vec<u8>>;
}

#[derive(Copy, Clone, Debug, Default)]
pub struct FsAssets;

impl AssetSource for FsAssets {
    fn read_bounded(&self, path: &str, limit: usize) -> io::Result<Vec<u8>> {
        let file = File::open(path)?;
        let too_big = || io::Error::other(format!("larger than {limit} bytes"));
        let hint = file.metadata().map(|m| m.len()).unwrap_or(0);
        if hint > limit as u64 {
            return Err(too_big());
        }
        let mut data = Vec::with_capacity(hint as usize);
        file.take(limit as u64 + 1).read_to_end(&mut data)?;
        if data.len() > limit {
            return Err(too_big());
        }
        Ok(data)
    }
}

/// Format by magic bytes; TGA has none, so only a `.tga` name selects it.
pub fn sniff(data: &[u8], path: &str) -> Option<Format> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some(Format::Png)
    } else if data.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some(Format::Jpeg)
    } else if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        Some(Format::Gif)
    } else if data.starts_with(b"BM") {
        Some(Format::Bmp)
    } else if data.len() >= 3
        && data[0] == b'P'
        && (b'1'..=b'6').contains(&data[1])
        && data[2].is_ascii_whitespace()
    {
        Some(Format::Ppm)
    } else if path.rsplit_once('.').is_some_and(|(_, ext)| ext.eq_ignore_ascii_case("tga")) {
        Some(Format::Tga)
    } else {
        None
    }
}

/// Fill `out` with an opaque `width`×`height` RGBA8 raster of `source` fitted by
/// `fit` and composited once over `fallback`.
pub fn render(
    source: &Image,
    fit: Fit,
    fallback: Rgba,
    width: u32,
    height: u32,
    out: &mut Vec<u8>,
) {
    let fallback = Rgba::rgb(fallback.r, fallback.g, fallback.b);
    out.clear();
    let (sw, sh) = (u64::from(source.width), u64::from(source.height));
    let (w, h) = (u64::from(width), u64::from(height));
    if w == 0 || h == 0 || sw == 0 || sh == 0 {
        return;
    }
    let fit = fit.resolved();
    // Placed content size; cover and contain keep one axis exact.
    let (cw, ch) = match fit {
        Fit::Stretch => (w, h),
        Fit::Center | Fit::Tile => (sw, sh),
        Fit::Cover if w * sh >= h * sw => (w, (sh * w).div_ceil(sw)),
        Fit::Cover => ((sw * h).div_ceil(sh), h),
        _ if w * sh <= h * sw => (w, (sh * w / sw).max(1)),
        _ => ((sw * h / sh).max(1), h),
    };
    // Truncation toward zero leaves the odd spare pixel right/bottom.
    let ox = (w as i64 - cw as i64) / 2;
    let oy = (h as i64 - ch as i64) / 2;
    let map = |d: u64, off: i64, c: u64, s: u64| -> Option<u64> {
        if fit == Fit::Tile {
            return Some(d % s);
        }
        let p = u64::try_from(d as i64 - off).ok().filter(|&p| p < c)?;
        Some(((2 * p + 1) * s / (2 * c)).min(s - 1))
    };
    let columns: Vec<Option<u64>> = (0..w).map(|x| map(x, ox, cw, sw)).collect();
    out.reserve((w * h * 4) as usize);
    for y in 0..h {
        let Some(v) = map(y, oy, ch, sh) else {
            out.extend(
                std::iter::repeat_n([fallback.r, fallback.g, fallback.b, 255], w as usize)
                    .flatten(),
            );
            continue;
        };
        let row = &source.pixels[(v * sw) as usize..((v + 1) * sw) as usize];
        for column in &columns {
            let c = match column {
                Some(u) => {
                    let p = row[*u as usize];
                    Rgba { r: p.r, g: p.g, b: p.b, a: p.a }.over_opaque(fallback)
                }
                None => fallback,
            };
            out.extend_from_slice(&[c.r, c.g, c.b, 255]);
        }
    }
}

/// `render` as a straight-alpha raster image.
pub fn fitted(source: &Image, fit: Fit, fallback: Rgba, width: u32, height: u32) -> Image {
    let mut bytes = Vec::new();
    render(source, fit, fallback, width, height, &mut bytes);
    let pixels = bytes.chunks_exact(4).map(|p| guitools::Rgba::rgba(p[0], p[1], p[2], p[3])).collect();
    Image { width, height, pixels }
}

/// One wallpaper read and decoded, normally off the event loop.
#[derive(Clone, Debug)]
pub struct DecodedSource {
    pub path: String,
    pub image: Result<Image, String>,
    /// The asset was read (it may still have failed to decode).
    pub read: bool,
    pub decoded: bool,
}

/// Bounded read, sniff and decode of `path`.
pub fn load_source(assets: &dyn AssetSource, path: &str) -> DecodedSource {
    let mut out =
        DecodedSource { path: path.to_string(), image: Err(String::new()), read: true, decoded: false };
    out.image = (|| {
        let data = assets
            .read_bounded(path, MAX_INPUT_BYTES)
            .map_err(|err| format!("unavailable: {err}"))?;
        if data.len() > MAX_INPUT_BYTES {
            return Err(DecodeError::OverBudget.to_string());
        }
        let format = sniff(&data, path).ok_or_else(|| DecodeError::Unsupported.to_string())?;
        out.decoded = true;
        codec::decode_bounded(&data, format, BOUNDS).map_err(|err| err.to_string())
    })();
    out
}

/// A screen-sized fit computed together with its source.
#[derive(Clone, Debug)]
pub struct Fitted {
    pub width: u32,
    pub height: u32,
    pub fit: Fit,
    pub fallback: Rgba,
    pub image: Image,
}

/// A decoded source plus, when the screen size is known, its fitted raster.
#[derive(Clone, Debug)]
pub struct PreparedWallpaper {
    pub source: DecodedSource,
    pub fitted: Option<Fitted>,
}

/// Read, decode and fit `spec` for `screen`; all the asset work a reload needs.
pub fn prepare(
    assets: &dyn AssetSource,
    spec: &WallpaperSpec,
    fallback: Rgba,
    screen: Option<(u32, u32)>,
) -> PreparedWallpaper {
    let source = load_source(assets, &spec.path);
    let fallback = Rgba::rgb(fallback.r, fallback.g, fallback.b);
    let fit = spec.fit.resolved();
    let fitted = match (&source.image, screen) {
        (Ok(image), Some((width, height))) => Some(Fitted {
            width,
            height,
            fit,
            fallback,
            image: fitted(image, fit, fallback, width, height),
        }),
        _ => None,
    };
    PreparedWallpaper { source, fitted }
}

/// What the desktop should paint beneath everything else.
#[derive(Debug, PartialEq, Eq)]
pub enum Backdrop<'a> {
    /// No usable image: clear with this opaque colour.
    Solid(Rgba),
    /// Cached opaque RGBA8 rows, `width*height*4` bytes.
    Pixels(&'a [u8]),
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Eq)]
pub struct WallpaperStats {
    pub reads: u64,
    pub decodes: u64,
    pub rescales: u64,
    pub solid_fills: u64,
    pub failures: u64,
}

struct Source {
    path: String,
    revision: u64,
    id: u64,
    image: Option<Image>,
}

#[derive(Clone, PartialEq, Eq)]
struct RasterKey {
    source: Option<u64>,
    width: u32,
    height: u32,
    fit: Fit,
    fallback: Rgba,
}

pub struct WallpaperCache<S> {
    assets: S,
    revision: u64,
    next_id: u64,
    source: Option<Source>,
    raster_key: Option<RasterKey>,
    raster: Vec<u8>,
    diagnosed: HashSet<String>,
    diagnostics: Vec<String>,
    stats: WallpaperStats,
}

impl<S: AssetSource> WallpaperCache<S> {
    pub fn new(assets: S) -> Self {
        Self {
            assets,
            revision: 0,
            next_id: 0,
            source: None,
            raster_key: None,
            raster: Vec::new(),
            diagnosed: HashSet::new(),
            diagnostics: Vec::new(),
            stats: WallpaperStats::default(),
        }
    }

    /// Forget decoded data so the next frame rereads and retries assets.
    pub fn invalidate(&mut self) {
        self.revision += 1;
        self.source = None;
        self.raster_key = None;
        self.raster = Vec::new();
        self.diagnosed.clear();
    }

    pub fn stats(&self) -> WallpaperStats {
        self.stats
    }

    /// One message per failed (path, revision), oldest first.
    pub fn take_diagnostics(&mut self) -> Vec<String> {
        std::mem::take(&mut self.diagnostics)
    }

    /// The backdrop for a `width`×`height` screen, decoding and rescaling
    /// only when the path, revision, size, fit or fallback changed.
    pub fn backdrop(
        &mut self,
        spec: Option<&WallpaperSpec>,
        fallback: Rgba,
        width: u32,
        height: u32,
    ) -> Backdrop<'_> {
        let fallback = Rgba::rgb(fallback.r, fallback.g, fallback.b);
        let Some(spec) = spec else { return Backdrop::Solid(fallback) };
        let Some(id) = self.load(&spec.path) else { return Backdrop::Solid(fallback) };
        let key = RasterKey { source: Some(id), width, height, fit: spec.fit.resolved(), fallback };
        if self.raster_key.as_ref() != Some(&key) {
            let image = self.source.as_ref().and_then(|s| s.image.as_ref()).expect("loaded source");
            render(image, key.fit, fallback, width, height, &mut self.raster);
            self.raster.shrink_to_fit();
            self.raster_key = Some(key);
            self.stats.rescales += 1;
        }
        Backdrop::Pixels(&self.raster)
    }

    /// The backdrop as opaque RGBA8 rows, filling a solid raster when needed.
    pub fn raster(
        &mut self,
        spec: Option<&WallpaperSpec>,
        fallback: Rgba,
        width: u32,
        height: u32,
    ) -> &[u8] {
        let color = match self.backdrop(spec, fallback, width, height) {
            Backdrop::Pixels(_) => return &self.raster,
            Backdrop::Solid(color) => color,
        };
        let key = RasterKey { source: None, width, height, fit: Fit::Stretch, fallback: color };
        if self.raster_key.as_ref() != Some(&key) {
            let len = (width as usize).saturating_mul(height as usize).saturating_mul(4);
            self.raster.clear();
            self.raster
                .extend(std::iter::repeat_n([color.r, color.g, color.b, 255], len / 4).flatten());
            self.raster.shrink_to_fit();
            self.raster_key = Some(key);
            self.stats.solid_fills += 1;
        }
        &self.raster
    }

    /// The decoded source id for `path` at this revision, or `None` on failure.
    fn load(&mut self, path: &str) -> Option<u64> {
        if self.cached_source(path).is_none() {
            let decoded = load_source(&self.assets, path);
            self.install(decoded);
        }
        self.source.as_ref().filter(|s| s.image.is_some()).map(|s| s.id)
    }

    /// Adopt a source decoded elsewhere as this revision's; returns its id when usable.
    pub fn install(&mut self, decoded: DecodedSource) -> Option<u64> {
        let DecodedSource { path, image, read, decoded } = decoded;
        self.stats.reads += u64::from(read);
        self.stats.decodes += u64::from(decoded);
        let image = match image {
            Ok(image) => Some(image),
            Err(why) => {
                self.stats.failures += 1;
                if self.diagnosed.insert(path.clone()) {
                    self.diagnostics.push(format!("rio: wallpaper {path}: {why}; using solid colour"));
                }
                None
            }
        };
        self.next_id += 1;
        self.source = Some(Source { path, revision: self.revision, id: self.next_id, image });
        self.source.as_ref().filter(|s| s.image.is_some()).map(|s| s.id)
    }

    /// The installed source for `path` at this revision, without any I/O.
    pub fn cached_source(&self, path: &str) -> Option<(u64, Option<&Image>)> {
        self.source
            .as_ref()
            .filter(|s| s.path == path && s.revision == self.revision)
            .map(|s| (s.id, s.image.as_ref()))
    }
}
