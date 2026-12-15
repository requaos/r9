//! Bounded decoder for uncompressed Plan 9 subfont files: an `image(6)`
//! grey mask followed by the `font(6)` subfont header and Fontchar table.

use crate::font::{Fontchar, Glyph, Subfont};
use crate::fontfile::FontError;
use crate::geom::Rectangle;

pub const IMAGE_HEADER_LEN: usize = 60;
pub const SUBFONT_HEADER_LEN: usize = 36;
pub const FONTCHAR_LEN: usize = 6;
/// Largest glyph count accepted in one subfont (Fontchar `x` is 16-bit).
pub const MAX_SUBFONT_GLYPHS: usize = 65_536;

const COMPRESSED_MAGIC: &[u8] = b"compressed\n";

/// Bits per pixel of a supported grey mask channel.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MaskDepth {
    K1,
    K2,
    K4,
    K8,
}

impl MaskDepth {
    /// Parse a Plan 9 channel descriptor; only `k1`, `k2`, `k4` and `k8` are masks.
    pub fn from_chan(chan: &str) -> Option<Self> {
        match chan {
            "k1" => Some(Self::K1),
            "k2" => Some(Self::K2),
            "k4" => Some(Self::K4),
            "k8" => Some(Self::K8),
            _ => None,
        }
    }

    pub const fn bits(self) -> u32 {
        match self {
            Self::K1 => 1,
            Self::K2 => 2,
            Self::K4 => 4,
            Self::K8 => 8,
        }
    }

    /// Expand a raw sample to 0..=255 coverage.
    const fn coverage(self, sample: u8) -> u8 {
        match self {
            Self::K1 => sample.wrapping_mul(255),
            Self::K2 => sample.wrapping_mul(85),
            Self::K4 => sample.wrapping_mul(17),
            Self::K8 => sample,
        }
    }
}

/// Unscaled glyph metrics; vertical values are relative to the baseline (y down).
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct GlyphMetrics {
    /// Pen position to the first mask column.
    pub left: i32,
    /// Pen advance to the next glyph.
    pub advance: i32,
    /// First mask row relative to the baseline (negative above it).
    pub top: i32,
    /// One past the last mask row relative to the baseline.
    pub bottom: i32,
    /// Mask columns.
    pub width: u32,
}

impl GlyphMetrics {
    /// Mask rows.
    pub fn height(&self) -> u32 {
        self.bottom.saturating_sub(self.top).max(0) as u32
    }

    /// The equivalent `font::Glyph`, with ink bounds relative to the baseline origin.
    pub fn glyph(&self) -> Glyph {
        Glyph {
            advance: self.advance,
            bounds: Rectangle::from_coords(
                self.left,
                self.top,
                self.left.saturating_add(self.width as i32),
                self.bottom,
            ),
            left: self.left,
        }
    }
}

/// A glyph's 8-bit coverage mask, row-major `width × height`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct GlyphBitmap {
    pub metrics: GlyphMetrics,
    pub coverage: Vec<u8>,
}

impl GlyphBitmap {
    /// Coverage at a mask coordinate; 0 outside the mask.
    pub fn coverage_at(&self, x: u32, y: u32) -> u8 {
        if x >= self.metrics.width || y >= self.metrics.height() {
            return 0;
        }
        let at = y as usize * self.metrics.width as usize + x as usize;
        self.coverage.get(at).copied().unwrap_or(0)
    }
}

/// A validated subfont that keeps its packed pixels; masks are expanded on demand.
#[derive(Clone, Debug)]
pub struct SubfontFile {
    subfont: Subfont,
    depth: MaskDepth,
    min_x: u32,
    stride: usize,
    data: Vec<u8>,
}

fn header_text(field: &[u8]) -> Option<&str> {
    std::str::from_utf8(field).ok().map(str::trim).filter(|text| !text.is_empty())
}

fn header_number(field: &[u8]) -> Option<i64> {
    let text = header_text(field)?;
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || digits.len() > 11 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    text.parse().ok()
}

fn header_i32(data: &[u8], index: usize, name: &'static str) -> Result<i32, FontError> {
    let field = &data[index * 12..index * 12 + 12];
    header_number(field)
        .and_then(|value| i32::try_from(value).ok())
        .ok_or(FontError::BadHeaderField { field: name })
}

/// Bytes per row of a Plan 9 image with `min_x >= 0`, in Plan 9 `int` range.
fn bytes_per_line(min_x: u32, max_x: u32, depth: u32) -> Option<u32> {
    let end = max_x.checked_mul(depth)?.checked_add(7)? / 8;
    let start = min_x.checked_mul(depth)? / 8;
    end.checked_sub(start).filter(|&stride| stride <= i32::MAX as u32)
}

impl SubfontFile {
    /// Decode and validate a subfont, rejecting any glyph whose mask exceeds `max_mask_bytes`.
    pub fn parse(
        name: impl Into<String>,
        data: Vec<u8>,
        max_mask_bytes: usize,
    ) -> Result<Self, FontError> {
        if data.starts_with(COMPRESSED_MAGIC) {
            return Err(FontError::Compressed);
        }
        if data.len() < IMAGE_HEADER_LEN {
            return Err(FontError::TruncatedHeader);
        }
        let chan = header_text(&data[..12]).unwrap_or("");
        let depth = MaskDepth::from_chan(chan)
            .ok_or_else(|| FontError::UnsupportedChannel(chan.to_string()))?;
        let min_x = header_i32(&data, 1, "min.x")?;
        let min_y = header_i32(&data, 2, "min.y")?;
        let max_x = header_i32(&data, 3, "max.x")?;
        let max_y = header_i32(&data, 4, "max.y")?;
        if min_x < 0 || max_x < min_x || max_y < min_y {
            return Err(FontError::BadImageRect);
        }
        let (min_x, max_x) = (min_x as u32, max_x as u32);
        let rows = max_y.abs_diff(min_y);
        let stride = bytes_per_line(min_x, max_x, depth.bits()).ok_or(FontError::StrideOverflow)?;
        let pixel_len = stride
            .checked_mul(rows)
            .filter(|&len| len <= i32::MAX as u32)
            .ok_or(FontError::StrideOverflow)? as usize;
        let pixel_end = IMAGE_HEADER_LEN.checked_add(pixel_len).ok_or(FontError::StrideOverflow)?;
        if data.len() < pixel_end {
            return Err(FontError::TruncatedPixels);
        }
        let header_end = pixel_end + SUBFONT_HEADER_LEN;
        if data.len() < header_end {
            return Err(FontError::TruncatedSubfontHeader);
        }
        let tail = &data[pixel_end..header_end];
        let n = header_number(&tail[..12]).ok_or(FontError::BadSubfontHeader("count"))?;
        if !(0..=MAX_SUBFONT_GLYPHS as i64).contains(&n) {
            return Err(FontError::TooManyGlyphs { limit: MAX_SUBFONT_GLYPHS });
        }
        let n = n as usize;
        let height = header_number(&tail[12..24])
            .filter(|&h| h > 0 && h <= i64::from(i32::MAX))
            .ok_or(FontError::BadSubfontHeader("height"))? as i32;
        let ascent = header_number(&tail[24..36])
            .filter(|&a| (0..=i64::from(height)).contains(&a))
            .ok_or(FontError::BadSubfontHeader("ascent"))? as i32;
        let table_len = (n + 1) * FONTCHAR_LEN;
        if data.len() - header_end < table_len {
            return Err(FontError::TruncatedFontchars);
        }
        let table = &data[header_end..header_end + table_len];
        let max_bottom = (height as u32).min(rows);

        let mut chars = Vec::with_capacity(n + 1);
        for (index, record) in table.chunks_exact(FONTCHAR_LEN).enumerate() {
            let x = u32::from(u16::from_le_bytes([record[0], record[1]]));
            let sentinel = index == n;
            if x < min_x || x > max_x {
                return Err(if sentinel {
                    FontError::BadSentinel
                } else {
                    FontError::XOutOfBounds { index }
                });
            }
            if let Some(prev) = chars.last().map(|c: &Fontchar| c.x as u32)
                && x < prev
            {
                return Err(if sentinel {
                    FontError::BadSentinel
                } else {
                    FontError::XNotMonotonic { index }
                });
            }
            chars.push(Fontchar {
                x: x as i32,
                top: record[2],
                bottom: record[3],
                left: record[4] as i8,
                width: record[5],
            });
        }

        let mut glyphs = Vec::with_capacity(n);
        for index in 0..n {
            let (fc, next) = (chars[index], chars[index + 1]);
            if fc.top > fc.bottom {
                return Err(FontError::TopAfterBottom { index });
            }
            if u32::from(fc.bottom) > max_bottom {
                return Err(FontError::BottomOutOfBounds { index });
            }
            let ink = (next.x - fc.x) as usize;
            let advance = i32::from(fc.width);
            let left = i32::from(fc.left);
            if fc.width != 0 && ink > 0 && (left + ink as i32 <= 0 || left > advance) {
                return Err(FontError::BadBearing { index });
            }
            if ink * usize::from(fc.bottom - fc.top) > max_mask_bytes {
                return Err(FontError::GlyphTooLarge { index });
            }
            glyphs.push(Glyph {
                advance,
                bounds: Rectangle::from_coords(
                    left,
                    i32::from(fc.top) - ascent,
                    left + ink as i32,
                    i32::from(fc.bottom) - ascent,
                ),
                left,
            });
        }

        let subfont = Subfont {
            name: name.into(),
            height,
            ascent,
            width: glyphs.iter().map(|g| g.advance).max().unwrap_or(0),
            chars,
            glyphs,
        };
        Ok(Self { subfont, depth, min_x, stride: stride as usize, data })
    }

    /// The decoded metrics table.
    pub fn subfont(&self) -> &Subfont {
        &self.subfont
    }

    pub fn depth(&self) -> MaskDepth {
        self.depth
    }

    /// Glyph count, excluding the sentinel.
    pub fn len(&self) -> usize {
        self.subfont.glyphs.len()
    }

    pub fn is_empty(&self) -> bool {
        self.subfont.glyphs.is_empty()
    }

    /// Metrics for a glyph index; `None` past the table or for a zero-width glyph.
    pub fn metrics(&self, index: usize) -> Option<GlyphMetrics> {
        let fc = self.subfont.chars.get(index)?;
        let next = self.subfont.chars.get(index + 1)?;
        if fc.width == 0 {
            return None;
        }
        let ascent = self.subfont.ascent;
        Some(GlyphMetrics {
            left: i32::from(fc.left),
            advance: i32::from(fc.width),
            top: i32::from(fc.top) - ascent,
            bottom: i32::from(fc.bottom) - ascent,
            width: (next.x - fc.x) as u32,
        })
    }

    /// Expand one glyph to an 8-bit coverage mask.
    pub fn mask(&self, index: usize) -> Option<GlyphBitmap> {
        let metrics = self.metrics(index)?;
        let fc = self.subfont.chars[index];
        let depth = self.depth.bits() as usize;
        let sample_mask = ((1u16 << depth) - 1) as u8;
        let row_base = (self.min_x as usize * depth / 8) * 8;
        let x0 = fc.x as usize;
        let width = metrics.width as usize;
        let mut coverage = Vec::with_capacity(width * metrics.height() as usize);
        for row in usize::from(fc.top)..usize::from(fc.bottom) {
            let line = IMAGE_HEADER_LEN + row * self.stride;
            for x in x0..x0 + width {
                let bit = x * depth - row_base;
                let byte = self.data[line + bit / 8];
                let sample = (byte >> (8 - depth - bit % 8)) & sample_mask;
                coverage.push(self.depth.coverage(sample));
            }
        }
        Some(GlyphBitmap { metrics, coverage })
    }
}
