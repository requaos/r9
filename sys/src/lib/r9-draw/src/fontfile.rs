//! Bounded Plan 9 `.font` loader: rune ranges over subfont files, read once
//! through an injected [`FontAssetSource`], then served from a bounded glyph cache.

use std::collections::{BTreeMap, HashMap};
use std::fmt;
use std::io::{self, Read};
use std::sync::Arc;

use crate::font::Font;
use crate::subfont::{GlyphBitmap, GlyphMetrics, SubfontFile};

pub const DEFAULT_MAX_RANGES: usize = 256;
pub const DEFAULT_MAX_ASSET_BYTES: usize = 16 << 20;
pub const DEFAULT_MAX_CACHED_GLYPHS: usize = 4096;
pub const DEFAULT_MAX_MASK_BYTES: usize = 8 << 20;
pub const MAX_RUNE: u32 = 0x10_FFFF;
const MAX_LINE_HEIGHT: u32 = u16::MAX as u32;

/// Every way a face can fail to load; callers fall back to the builtin face.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum FontError {
    Io { path: String, kind: io::ErrorKind },
    AssetBudget { limit: usize },
    FontSyntax { line: usize, reason: &'static str },
    BadFontMetrics(&'static str),
    TooManyRanges { limit: usize },
    InvertedRange { line: usize },
    RuneOutOfRange { line: usize },
    RangeOverlap { line: usize },
    NoGlyphs,
    VariablePitch { expected: i32, found: i32 },
    Subfont { path: String, error: Box<FontError> },
    CorruptCompressed { y: i32, reason: &'static str },
    TruncatedHeader,
    UnsupportedChannel(String),
    BadHeaderField { field: &'static str },
    BadImageRect,
    StrideOverflow,
    TruncatedPixels,
    TruncatedSubfontHeader,
    BadSubfontHeader(&'static str),
    TooManyGlyphs { limit: usize },
    TruncatedFontchars,
    XOutOfBounds { index: usize },
    XNotMonotonic { index: usize },
    BadSentinel,
    TopAfterBottom { index: usize },
    BottomOutOfBounds { index: usize },
    BadBearing { index: usize },
    GlyphTooLarge { index: usize },
}

impl fmt::Display for FontError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, kind } => write!(f, "{path}: {kind}"),
            Self::AssetBudget { limit } => write!(f, "font assets exceed {limit} bytes"),
            Self::FontSyntax { line, reason } => write!(f, "font line {line}: {reason}"),
            Self::BadFontMetrics(what) => write!(f, "bad font {what}"),
            Self::TooManyRanges { limit } => write!(f, "more than {limit} font ranges"),
            Self::InvertedRange { line } => write!(f, "font line {line}: inverted range"),
            Self::RuneOutOfRange { line } => write!(f, "font line {line}: rune out of range"),
            Self::RangeOverlap { line } => write!(f, "font line {line}: overlapping range"),
            Self::NoGlyphs => f.write_str("font has no glyphs"),
            Self::VariablePitch { expected, found } => {
                write!(f, "variable-pitch face: advance {found}, expected {expected}")
            }
            Self::Subfont { path, error } => write!(f, "{path}: {error}"),
            Self::CorruptCompressed { y, reason } => {
                write!(f, "compressed block at y={y}: {reason}")
            }
            Self::TruncatedHeader => f.write_str("truncated image header"),
            Self::UnsupportedChannel(chan) => write!(f, "unsupported channel {chan:?}"),
            Self::BadHeaderField { field } => write!(f, "bad image header {field}"),
            Self::BadImageRect => f.write_str("bad image rectangle"),
            Self::StrideOverflow => f.write_str("image size overflows"),
            Self::TruncatedPixels => f.write_str("truncated image pixels"),
            Self::TruncatedSubfontHeader => f.write_str("truncated subfont header"),
            Self::BadSubfontHeader(what) => write!(f, "bad subfont {what}"),
            Self::TooManyGlyphs { limit } => write!(f, "more than {limit} subfont glyphs"),
            Self::TruncatedFontchars => f.write_str("truncated Fontchar table"),
            Self::XOutOfBounds { index } => write!(f, "glyph {index}: x outside image"),
            Self::XNotMonotonic { index } => write!(f, "glyph {index}: x decreases"),
            Self::BadSentinel => f.write_str("bad Fontchar sentinel"),
            Self::TopAfterBottom { index } => write!(f, "glyph {index}: top below bottom"),
            Self::BottomOutOfBounds { index } => write!(f, "glyph {index}: bottom outside image"),
            Self::BadBearing { index } => write!(f, "glyph {index}: bad left bearing"),
            Self::GlyphTooLarge { index } => write!(f, "glyph {index}: mask too large"),
        }
    }
}

impl std::error::Error for FontError {}

/// Supplies font asset bytes. Implementations must return at most `limit + 1`
/// bytes; anything longer than `limit` is treated as over budget.
pub trait FontAssetSource {
    fn read_bounded(&self, path: &str, limit: usize) -> io::Result<Vec<u8>>;
}

/// Reads font assets from the host or r9 filesystem.
#[derive(Copy, Clone, Debug, Default)]
pub struct StdFontSource;

impl FontAssetSource for StdFontSource {
    fn read_bounded(&self, path: &str, limit: usize) -> io::Result<Vec<u8>> {
        let mut bytes = Vec::new();
        std::fs::File::open(path)?
            .take((limit as u64).saturating_add(1))
            .read_to_end(&mut bytes)?;
        Ok(bytes)
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FontLoadOptions {
    pub max_ranges: usize,
    pub max_asset_bytes: usize,
    pub max_cached_glyphs: usize,
    pub max_mask_bytes: usize,
    pub require_fixed_pitch: bool,
}

impl Default for FontLoadOptions {
    fn default() -> Self {
        Self {
            max_ranges: DEFAULT_MAX_RANGES,
            max_asset_bytes: DEFAULT_MAX_ASSET_BYTES,
            max_cached_glyphs: DEFAULT_MAX_CACHED_GLYPHS,
            max_mask_bytes: DEFAULT_MAX_MASK_BYTES,
            require_fixed_pitch: true,
        }
    }
}

/// One `min max [offset] file` line, in file order.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FontRangeSpec {
    pub min: u32,
    pub max: u32,
    pub offset: u32,
    pub file: String,
    pub line: usize,
}

/// A parsed `.font` file.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct FontDescription {
    pub height: u32,
    pub ascent: u32,
    pub ranges: Vec<FontRangeSpec>,
}

/// Parse a C `strtol(.., 0)` unsigned number: `0x` hex, leading-zero octal, else decimal.
fn parse_number(token: &str) -> Option<u32> {
    let (digits, radix) =
        if let Some(hex) = token.strip_prefix("0x").or_else(|| token.strip_prefix("0X")) {
            (hex, 16)
        } else if token.len() > 1 && token.starts_with('0') {
            (&token[1..], 8)
        } else {
            (token, 10)
        };
    if digits.is_empty() || !digits.chars().all(|c| c.is_digit(radix)) {
        return None;
    }
    u32::from_str_radix(digits, radix).ok()
}

/// Parse `.font` text: `height ascent`, then inclusive rune ranges.
pub fn parse_font_file(text: &[u8], max_ranges: usize) -> Result<FontDescription, FontError> {
    let text = std::str::from_utf8(text)
        .map_err(|_| FontError::FontSyntax { line: 1, reason: "not UTF-8" })?;
    let mut lines = text
        .lines()
        .enumerate()
        .map(|(i, line)| (i + 1, line.split_whitespace().collect::<Vec<_>>()))
        .filter(|(_, tokens)| !tokens.is_empty());

    let (line, header) =
        lines.next().ok_or(FontError::FontSyntax { line: 1, reason: "missing header" })?;
    let [height, ascent] = header[..] else {
        return Err(FontError::FontSyntax { line, reason: "expected height and ascent" });
    };
    let height =
        parse_number(height).ok_or(FontError::FontSyntax { line, reason: "bad height" })?;
    let ascent =
        parse_number(ascent).ok_or(FontError::FontSyntax { line, reason: "bad ascent" })?;
    if height == 0 || height > MAX_LINE_HEIGHT {
        return Err(FontError::BadFontMetrics("height"));
    }
    if ascent == 0 || ascent > height {
        return Err(FontError::BadFontMetrics("ascent"));
    }

    let mut ranges = Vec::new();
    for (line, tokens) in lines {
        if ranges.len() == max_ranges {
            return Err(FontError::TooManyRanges { limit: max_ranges });
        }
        let (min, max, offset, file) = match tokens[..] {
            [min, max, file] => (min, max, "0", file),
            [min, max, offset, file] => (min, max, offset, file),
            _ => {
                return Err(FontError::FontSyntax {
                    line,
                    reason: "expected min max [offset] file",
                });
            }
        };
        let number =
            |token| parse_number(token).ok_or(FontError::FontSyntax { line, reason: "bad number" });
        let (min, max, offset) = (number(min)?, number(max)?, number(offset)?);
        if min > max {
            return Err(FontError::InvertedRange { line });
        }
        if max > MAX_RUNE || offset.checked_add(max - min).is_none() {
            return Err(FontError::RuneOutOfRange { line });
        }
        ranges.push(FontRangeSpec { min, max, offset, file: file.to_string(), line });
    }
    if ranges.is_empty() {
        return Err(FontError::FontSyntax { line, reason: "no ranges" });
    }

    let mut sorted: Vec<&FontRangeSpec> = ranges.iter().collect();
    sorted.sort_by_key(|r| (r.min, r.line));
    for pair in sorted.windows(2) {
        if pair[1].min <= pair[0].max {
            return Err(FontError::RangeOverlap { line: pair[0].line.max(pair[1].line) });
        }
    }
    Ok(FontDescription { height, ascent, ranges })
}

/// Resolve a subfont name against the `.font` file's directory.
pub fn resolve_subfont_path(font_path: &str, file: &str) -> String {
    if file.starts_with('/') {
        return file.to_string();
    }
    match font_path.rfind('/') {
        Some(slash) => format!("{}/{}", &font_path[..slash], file),
        None => file.to_string(),
    }
}

/// LRU of glyph masks bounded by glyph count and total coverage bytes.
#[derive(Clone, Debug)]
pub struct GlyphCache {
    max_glyphs: usize,
    max_mask_bytes: usize,
    entries: HashMap<char, (Arc<GlyphBitmap>, u64)>,
    order: BTreeMap<u64, char>,
    mask_bytes: usize,
    tick: u64,
}

impl GlyphCache {
    pub fn new(max_glyphs: usize, max_mask_bytes: usize) -> Self {
        Self {
            max_glyphs,
            max_mask_bytes,
            entries: HashMap::new(),
            order: BTreeMap::new(),
            mask_bytes: 0,
            tick: 0,
        }
    }

    fn touch(&mut self, key: char) -> Option<Arc<GlyphBitmap>> {
        self.tick += 1;
        let tick = self.tick;
        let (bitmap, stamp) = self.entries.get_mut(&key)?;
        self.order.remove(stamp);
        *stamp = tick;
        self.order.insert(tick, key);
        Some(bitmap.clone())
    }

    /// Fetch a cached mask, marking it most recently used.
    pub fn get(&mut self, key: char) -> Option<Arc<GlyphBitmap>> {
        self.touch(key)
    }

    /// Insert a mask, evicting least recently used entries; masks larger than the byte bound are not kept.
    pub fn insert(&mut self, key: char, bitmap: Arc<GlyphBitmap>) {
        self.remove(key);
        let bytes = bitmap.coverage.len();
        if self.max_glyphs == 0 || bytes > self.max_mask_bytes {
            return;
        }
        self.tick += 1;
        self.entries.insert(key, (bitmap, self.tick));
        self.order.insert(self.tick, key);
        self.mask_bytes += bytes;
        while self.entries.len() > self.max_glyphs || self.mask_bytes > self.max_mask_bytes {
            let Some((_, oldest)) = self.order.pop_first() else { break };
            if let Some((old, _)) = self.entries.remove(&oldest) {
                self.mask_bytes -= old.coverage.len();
            }
        }
    }

    fn remove(&mut self, key: char) {
        if let Some((old, stamp)) = self.entries.remove(&key) {
            self.order.remove(&stamp);
            self.mask_bytes -= old.coverage.len();
        }
    }

    pub fn contains(&self, key: char) -> bool {
        self.entries.contains_key(&key)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn mask_bytes(&self) -> usize {
        self.mask_bytes
    }

    pub fn clear(&mut self) {
        self.entries.clear();
        self.order.clear();
        self.mask_bytes = 0;
    }
}

/// A loaded range: runes `min..=max` map to `index = rune - min + offset` in `subfont`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct FontRange {
    pub min: u32,
    pub max: u32,
    pub offset: u32,
    pub subfont: usize,
}

/// A fully loaded face; lookups never touch the asset source again.
#[derive(Clone, Debug)]
pub struct FontFace {
    name: String,
    height: i32,
    ascent: i32,
    advance: i32,
    ranges: Vec<FontRange>,
    paths: Vec<String>,
    subfonts: Vec<SubfontFile>,
    asset_bytes: usize,
    cache: GlyphCache,
}

fn read_asset(
    source: &dyn FontAssetSource,
    path: &str,
    used: &mut usize,
    budget: usize,
) -> Result<Vec<u8>, FontError> {
    let remaining = budget.saturating_sub(*used);
    let bytes = source
        .read_bounded(path, remaining)
        .map_err(|err| FontError::Io { path: path.to_string(), kind: err.kind() })?;
    if bytes.len() > remaining {
        return Err(FontError::AssetBudget { limit: budget });
    }
    *used += bytes.len();
    Ok(bytes)
}

impl FontFace {
    /// Load a `.font` file and every subfont it names within `options` bounds.
    pub fn load(
        path: &str,
        source: &dyn FontAssetSource,
        options: FontLoadOptions,
    ) -> Result<Self, FontError> {
        let budget = options.max_asset_bytes;
        let mut used = 0;
        let text = read_asset(source, path, &mut used, budget)?;
        let desc = parse_font_file(&text, options.max_ranges)?;

        let mut paths: Vec<String> = Vec::new();
        let mut subfonts = Vec::new();
        let mut ranges = Vec::with_capacity(desc.ranges.len());
        for spec in &desc.ranges {
            let resolved = resolve_subfont_path(path, &spec.file);
            let subfont = match paths.iter().position(|p| *p == resolved) {
                Some(index) => index,
                None => {
                    let bytes = read_asset(source, &resolved, &mut used, budget)?;
                    let file = SubfontFile::parse(resolved.clone(), bytes, options.max_mask_bytes)
                        .map_err(|error| FontError::Subfont {
                            path: resolved.clone(),
                            error: Box::new(error),
                        })?;
                    paths.push(resolved);
                    subfonts.push(file);
                    subfonts.len() - 1
                }
            };
            ranges.push(FontRange { min: spec.min, max: spec.max, offset: spec.offset, subfont });
        }
        ranges.sort_by_key(|r| r.min);

        let mut advance: Option<i32> = None;
        for file in &subfonts {
            for index in 0..file.len() {
                let Some(metrics) = file.metrics(index) else { continue };
                match advance {
                    None => advance = Some(metrics.advance),
                    Some(expected)
                        if options.require_fixed_pitch && expected != metrics.advance =>
                    {
                        return Err(FontError::VariablePitch { expected, found: metrics.advance });
                    }
                    Some(current) => advance = Some(current.max(metrics.advance)),
                }
            }
        }
        let advance = advance.ok_or(FontError::NoGlyphs)?;

        Ok(Self {
            name: path.to_string(),
            height: desc.height as i32,
            ascent: desc.ascent as i32,
            advance,
            ranges,
            paths,
            subfonts,
            asset_bytes: used,
            cache: GlyphCache::new(options.max_cached_glyphs, options.max_mask_bytes),
        })
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn height(&self) -> i32 {
        self.height
    }

    pub fn ascent(&self) -> i32 {
        self.ascent
    }

    /// The cell advance: the common advance, or the widest when pitch is not enforced.
    pub fn advance(&self) -> i32 {
        self.advance
    }

    pub fn ranges(&self) -> &[FontRange] {
        &self.ranges
    }

    pub fn subfont_count(&self) -> usize {
        self.subfonts.len()
    }

    /// A loaded subfont and its resolved path.
    pub fn subfont(&self, index: usize) -> Option<(&str, &SubfontFile)> {
        Some((self.paths.get(index)?.as_str(), self.subfonts.get(index)?))
    }

    /// Bytes read from the asset source while loading.
    pub fn asset_bytes(&self) -> usize {
        self.asset_bytes
    }

    /// Fixed-cell metrics as an `r9_draw::font::Font`.
    pub fn font(&self) -> Font {
        Font::mono(self.name.clone(), self.advance, self.height, self.ascent)
    }

    fn locate(&self, ch: char) -> Option<(usize, usize)> {
        let rune = ch as u32;
        let at = self.ranges.partition_point(|r| r.min <= rune).checked_sub(1)?;
        let range = self.ranges[at];
        if rune > range.max {
            return None;
        }
        Some((range.subfont, (rune - range.min + range.offset) as usize))
    }

    /// Unscaled metrics; `None` when the rune is missing from the face.
    pub fn metrics(&self, ch: char) -> Option<GlyphMetrics> {
        let (subfont, index) = self.locate(ch)?;
        self.subfonts[subfont].metrics(index)
    }

    /// The coverage mask for a rune, served from the bounded cache.
    pub fn glyph(&mut self, ch: char) -> Option<Arc<GlyphBitmap>> {
        if let Some(hit) = self.cache.get(ch) {
            return Some(hit);
        }
        let (subfont, index) = self.locate(ch)?;
        let bitmap = Arc::new(self.subfonts[subfont].mask(index)?);
        self.cache.insert(ch, bitmap.clone());
        Some(bitmap)
    }

    pub fn cache(&self) -> &GlyphCache {
        &self.cache
    }

    pub fn clear_cache(&mut self) {
        self.cache.clear();
    }
}
