//! Plan 9 `image(6)` files: the 60-byte header followed by raw rows, or
//! `compressed\n` and a stream of LZ77 blocks (libdraw `creadimage`).

use std::fmt;

use crate::geom::Rectangle;

pub const IMAGE_HEADER_LEN: usize = 60;
pub const COMPRESSED_MAGIC: &[u8] = b"compressed\n";
const BLOCK_HEADER_LEN: usize = 24;
const NMEM: usize = 1024;
const NMATCH: usize = 3;
const NCBLOCK: usize = 6000;
/// A two-byte match code expands to at most `NMATCH + 31` bytes.
const MAX_EXPANSION: usize = (NMATCH + 31) / 2;
const CHANNAMES: &[u8] = b"rgbkamx";

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ImageFileError {
    TruncatedHeader,
    BadChannel(String),
    BadField(&'static str),
    BadRect,
    TooLarge,
    TruncatedPixels,
    BadBlock { y: i32, reason: &'static str },
}

impl fmt::Display for ImageFileError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::TruncatedHeader => f.write_str("truncated image header"),
            Self::BadChannel(chan) => write!(f, "bad channel string {chan:?}"),
            Self::BadField(name) => write!(f, "bad image header {name}"),
            Self::BadRect => f.write_str("bad image rectangle"),
            Self::TooLarge => f.write_str("image too large"),
            Self::TruncatedPixels => f.write_str("truncated image pixels"),
            Self::BadBlock { y, reason } => write!(f, "compressed block at y={y}: {reason}"),
        }
    }
}

impl std::error::Error for ImageFileError {}

/// A validated header; no pixel memory has been allocated yet.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageHeader {
    pub compressed: bool,
    pub chan: String,
    /// `(letter, bits)` from the most significant channel down.
    pub channels: Vec<(u8, u32)>,
    pub depth: u32,
    pub rect: Rectangle,
    pub bytes_per_line: usize,
    /// Uncompressed row bytes: `bytes_per_line * dy`.
    pub pixel_len: usize,
    data_start: usize,
}

/// A decoded image: header, uncompressed rows and the input bytes it spans.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ImageFile {
    pub header: ImageHeader,
    pub pixels: Vec<u8>,
    pub len: usize,
}

/// libdraw `strtochan`: channel letters and bit counts, and the total depth.
pub fn parse_chan(chan: &str) -> Option<(Vec<(u8, u32)>, u32)> {
    let bytes = chan.as_bytes();
    if bytes.is_empty() || !bytes.len().is_multiple_of(2) {
        return None;
    }
    let mut channels = Vec::with_capacity(bytes.len() / 2);
    let mut depth = 0;
    for pair in bytes.chunks_exact(2) {
        if !CHANNAMES.contains(&pair[0]) || !(b'1'..=b'8').contains(&pair[1]) {
            return None;
        }
        let bits = u32::from(pair[1] - b'0');
        depth += bits;
        channels.push((pair[0], bits));
    }
    let valid = (depth > 8 && depth % 8 == 0) || (depth <= 8 && 8 % depth == 0);
    (valid && depth <= 32).then_some((channels, depth))
}

/// libdraw `bytesperline`, including rectangles left of x = 0.
pub fn bytes_per_line(r: Rectangle, depth: u32) -> Option<usize> {
    let d = i64::from(depth);
    let (min_x, max_x) = (i64::from(r.min.x), i64::from(r.max.x));
    let bytes = if min_x >= 0 {
        (max_x * d + 7) / 8 - (min_x * d) / 8
    } else {
        (-min_x * d + 7) / 8 + (max_x * d + 7) / 8
    };
    usize::try_from(bytes).ok()
}

fn number(field: &[u8], name: &'static str) -> Result<i32, ImageFileError> {
    let text = std::str::from_utf8(field).map_err(|_| ImageFileError::BadField(name))?.trim();
    let digits = text.strip_prefix('-').unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(ImageFileError::BadField(name));
    }
    text.parse().map_err(|_| ImageFileError::BadField(name))
}

/// Parse the (optionally `compressed\n`-prefixed) header.
pub fn read_header(data: &[u8]) -> Result<ImageHeader, ImageFileError> {
    let compressed = data.starts_with(COMPRESSED_MAGIC);
    let start = if compressed { COMPRESSED_MAGIC.len() } else { 0 };
    let hdr = data.get(start..start + IMAGE_HEADER_LEN).ok_or(ImageFileError::TruncatedHeader)?;
    let chan = std::str::from_utf8(&hdr[..12]).unwrap_or("").trim().to_string();
    let (channels, depth) =
        parse_chan(&chan).ok_or_else(|| ImageFileError::BadChannel(chan.clone()))?;
    let field = |i: usize, name| number(&hdr[i * 12..i * 12 + 12], name);
    let rect = Rectangle::from_coords(
        field(1, "min.x")?,
        field(2, "min.y")?,
        field(3, "max.x")?,
        field(4, "max.y")?,
    );
    if rect.min.x > rect.max.x || rect.min.y > rect.max.y {
        return Err(ImageFileError::BadRect);
    }
    let bytes_per_line = bytes_per_line(rect, depth).ok_or(ImageFileError::TooLarge)?;
    let rows = usize::try_from(i64::from(rect.max.y) - i64::from(rect.min.y))
        .map_err(|_| ImageFileError::BadRect)?;
    let pixel_len = bytes_per_line
        .checked_mul(rows)
        .filter(|&len| len <= i32::MAX as usize)
        .ok_or(ImageFileError::TooLarge)?;
    Ok(ImageHeader {
        compressed,
        chan,
        channels,
        depth,
        rect,
        bytes_per_line,
        pixel_len,
        data_start: start + IMAGE_HEADER_LEN,
    })
}

impl ImageHeader {
    /// Decode the rows that follow the header, refusing more than
    /// `max_pixel_bytes` (or more than the input could expand to) up front.
    pub fn read_pixels(
        &self,
        data: &[u8],
        max_pixel_bytes: usize,
    ) -> Result<(Vec<u8>, usize), ImageFileError> {
        if self.pixel_len > max_pixel_bytes {
            return Err(ImageFileError::TooLarge);
        }
        let body = data.get(self.data_start..).ok_or(ImageFileError::TruncatedHeader)?;
        if !self.compressed {
            let rows = body.get(..self.pixel_len).ok_or(ImageFileError::TruncatedPixels)?;
            return Ok((rows.to_vec(), self.data_start + self.pixel_len));
        }
        if self.pixel_len > body.len().saturating_mul(MAX_EXPANSION) {
            return Err(ImageFileError::TruncatedPixels);
        }
        let mut pixels = vec![0u8; self.pixel_len];
        let ncblock = self.bytes_per_line.saturating_mul(2).max(NCBLOCK);
        let mut at = 0;
        let mut miny = self.rect.min.y;
        while miny != self.rect.max.y {
            let bad = |reason| ImageFileError::BadBlock { y: miny, reason };
            let block_hdr = body.get(at..at + BLOCK_HEADER_LEN).ok_or(bad("short header"))?;
            let maxy = number(&block_hdr[..12], "maxy").map_err(|_| bad("bad maxy"))?;
            let nb = number(&block_hdr[12..], "count").map_err(|_| bad("bad count"))?;
            if maxy <= miny || maxy > self.rect.max.y {
                return Err(bad("bad maxy"));
            }
            let nb = usize::try_from(nb).ok().filter(|&n| n > 0 && n <= ncblock);
            let nb = nb.ok_or(bad("bad count"))?;
            at += BLOCK_HEADER_LEN;
            let block = body.get(at..at + nb).ok_or(bad("short block"))?;
            let row = |y: i32| (i64::from(y) - i64::from(self.rect.min.y)) as usize;
            let out = &mut pixels[row(miny) * self.bytes_per_line..row(maxy) * self.bytes_per_line];
            decompress_block(block, out, self.bytes_per_line).map_err(bad)?;
            at += nb;
            miny = maxy;
        }
        Ok((pixels, self.data_start + at))
    }
}

/// Header plus rows in one call.
pub fn read_image(data: &[u8], max_pixel_bytes: usize) -> Result<ImageFile, ImageFileError> {
    let header = read_header(data)?;
    let (pixels, len) = header.read_pixels(data, max_pixel_bytes)?;
    Ok(ImageFile { header, pixels, len })
}

/// One block (libmemdraw `cloadmemimage`) with a fresh 1024-byte window; no
/// run may cross a row end or reach before the block's first byte.
fn decompress_block(src: &[u8], out: &mut [u8], bpl: usize) -> Result<(), &'static str> {
    let mut mem = [0u8; NMEM];
    let mut u = 0;
    let mut o = 0;
    while o < out.len() {
        let row_end = (o / bpl + 1) * bpl;
        let code = *src.get(u).ok_or("short block")?;
        u += 1;
        if code >= 128 {
            let count = usize::from(code - 128) + 1;
            let literal = src.get(u..u + count).ok_or("short block")?;
            if o + count > row_end {
                return Err("phase error");
            }
            for &byte in literal {
                out[o] = byte;
                mem[o % NMEM] = byte;
                o += 1;
            }
            u += count;
        } else {
            let low = *src.get(u).ok_or("short block")?;
            u += 1;
            let offs = usize::from(low) + (usize::from(code & 3) << 8) + 1;
            let count = usize::from(code >> 2) + NMATCH;
            if offs > o {
                return Err("match before block start");
            }
            if o + count > row_end {
                return Err("phase error");
            }
            for _ in 0..count {
                let byte = mem[(o - offs) % NMEM];
                out[o] = byte;
                mem[o % NMEM] = byte;
                o += 1;
            }
        }
    }
    Ok(())
}
