//! Plan 9 channel descriptors and 32-bit colors.
//!
//! Descriptors are draw.h `__DC(type, nbits)` bytes, most significant
//! channel first, named as libdraw `chantostr`/`strtochan` print them.  A
//! pixel is the channels packed into a `depth`-bit word, the first-named
//! channel in the high bits, stored little-endian: `RGBA32` ("r8g8b8a8")
//! is the byte sequence A,B,G,R, `ARGB32` is B,G,R,A and `ABGR32` is
//! R,G,B,A.  Depths below 8 put the leftmost pixel in the high bits of
//! each byte.

use crate::geom::Rectangle;

/// A packed Plan 9 channel descriptor.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Channel(pub u32);

/// draw.h channel types.
pub const CRED: u32 = 0;
pub const CGREEN: u32 = 1;
pub const CBLUE: u32 = 2;
pub const CGREY: u32 = 3;
pub const CALPHA: u32 = 4;
pub const CMAP: u32 = 5;
pub const CIGNORE: u32 = 6;
const NCHAN: u32 = 7;
const CHAN_NAMES: &[u8; 7] = b"rgbkamx";

const fn dc(t: u32, n: u32) -> u32 {
    ((t & 15) << 4) | (n & 15)
}

pub const GREY1: Channel = Channel(dc(CGREY, 1));
pub const GREY2: Channel = Channel(dc(CGREY, 2));
pub const GREY4: Channel = Channel(dc(CGREY, 4));
pub const GREY8: Channel = Channel(dc(CGREY, 8));
pub const CMAP8: Channel = Channel(dc(CMAP, 8));
pub const RGB15: Channel =
    Channel(dc(CIGNORE, 1) << 24 | dc(CRED, 5) << 16 | dc(CGREEN, 5) << 8 | dc(CBLUE, 5));
pub const RGB16: Channel = Channel(dc(CRED, 5) << 16 | dc(CGREEN, 6) << 8 | dc(CBLUE, 5));
pub const RGB24: Channel = Channel(dc(CRED, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CBLUE, 8));
pub const BGR24: Channel = Channel(dc(CBLUE, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CRED, 8));
pub const RGBA32: Channel =
    Channel(dc(CRED, 8) << 24 | dc(CGREEN, 8) << 16 | dc(CBLUE, 8) << 8 | dc(CALPHA, 8));
pub const ARGB32: Channel =
    Channel(dc(CALPHA, 8) << 24 | dc(CRED, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CBLUE, 8));
pub const XRGB32: Channel =
    Channel(dc(CIGNORE, 8) << 24 | dc(CRED, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CBLUE, 8));
pub const ABGR32: Channel =
    Channel(dc(CALPHA, 8) << 24 | dc(CBLUE, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CRED, 8));
pub const XBGR32: Channel =
    Channel(dc(CIGNORE, 8) << 24 | dc(CBLUE, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CRED, 8));

/// libdraw `bytesperline`: the bytes one row of `r` occupies at `depth`.
pub fn bytes_per_line(r: Rectangle, depth: u32) -> usize {
    let d = i64::from(depth);
    let (min, max) = (i64::from(r.min.x), i64::from(r.max.x));
    let l = if min >= 0 {
        (max * d + 7) / 8 - (min * d) / 8
    } else {
        (-min * d + 7) / 8 + (max * d + 7) / 8
    };
    l.max(0) as usize
}

/// RGB to Plan 9 grey (libmemdraw draw.c `RGB2K`).
pub const fn rgb2k(r: u8, g: u8, b: u8) -> u8 {
    ((156763 * r as u32 + 307758 * g as u32 + 59769 * b as u32) >> 19) as u8
}

impl Channel {
    /// `(type, nbits)` from the most significant channel down.
    fn components(self) -> impl DoubleEndedIterator<Item = (u32, u32)> {
        [24u32, 16, 8, 0].into_iter().filter_map(move |s| {
            let c = (self.0 >> s) & 0xFF;
            (c != 0).then_some(((c >> 4) & 15, c & 15))
        })
    }

    /// libdraw `chantodepth`; `None` for a malformed descriptor.
    pub fn depth(self) -> Option<u32> {
        let mut depth = 0;
        for (t, n) in self.components() {
            if t >= NCHAN || n == 0 || n > 8 {
                return None;
            }
            depth += n;
        }
        let ok = depth != 0 && !(depth > 8 && depth % 8 != 0) && !(depth < 8 && 8 % depth != 0);
        ok.then_some(depth)
    }

    /// Whole bytes per pixel, or 0 when pixels are narrower than a byte.
    pub fn bytes_per_pixel(self) -> usize {
        self.depth().map_or(0, |d| d as usize / 8)
    }

    /// libdraw `chantostr`, e.g. `"r8g8b8a8"`; empty for a malformed descriptor.
    pub fn ctl_name(self) -> String {
        if self.depth().is_none() {
            return String::new();
        }
        self.components()
            .flat_map(|(t, n)| [CHAN_NAMES[t as usize] as char, char::from(b'0' + n as u8)])
            .collect()
    }

    /// libdraw `strtochan` of the names `/dev/draw/new` and `ctl` print.
    pub fn from_ctl_name(name: &str) -> Option<Self> {
        let bytes = name.trim().as_bytes();
        if bytes.is_empty() || !bytes.len().is_multiple_of(2) || bytes.len() > 8 {
            return None;
        }
        let mut c = 0u32;
        for pair in bytes.chunks_exact(2) {
            let t = CHAN_NAMES.iter().position(|&n| n == pair[0])? as u32;
            if !pair[1].is_ascii_digit() {
                return None;
            }
            c = (c << 8) | dc(t, u32::from(pair[1] - b'0'));
        }
        let chan = Self(c);
        chan.depth().map(|_| chan)
    }

    fn has(self, t: u32) -> bool {
        self.components().any(|(ct, _)| ct == t)
    }

    /// Pack a color into this channel's pixel word (libmemdraw `rgbatoimg`).
    /// An `m` channel takes the grey index, as for a grey-ramp colormap.
    pub fn encode(self, c: Color) -> u32 {
        let mut v = 0u32;
        let mut d = 0u32;
        for (t, n) in self.components().rev() {
            let comp = match t {
                CRED => c.r(),
                CGREEN => c.g(),
                CBLUE => c.b(),
                CALPHA => c.a(),
                CGREY | CMAP => rgb2k(c.r(), c.g(), c.b()),
                _ => 0,
            };
            v |= (u32::from(comp) >> (8 - n)) << d;
            d += n;
        }
        v
    }

    /// Unpack a pixel word (libmemdraw `imgtorgba`); an `m` channel reads as grey.
    pub fn decode(self, mut val: u32) -> Color {
        let (mut r, mut g, mut b, mut a) = (0xAA, 0xAA, 0xAA, 0xFF);
        for (t, n) in self.components().rev() {
            let mut nb = n;
            let mut v = val & ((1u32 << nb) - 1);
            val >>= nb;
            while nb < 8 {
                v |= v << nb;
                nb *= 2;
            }
            let v = (v >> (nb - 8)) as u8;
            match t {
                CRED => r = v,
                CGREEN => g = v,
                CBLUE => b = v,
                CALPHA => a = v,
                CGREY | CMAP => (r, g, b) = (v, v, v),
                _ => {}
            }
        }
        Color::rgba(r, g, b, a)
    }

    /// Mask coverage of a decoded pixel: alpha if present, else grey (draw(2)).
    pub fn coverage(self, c: Color) -> u8 {
        if self.has(CALPHA) { c.a() } else { rgb2k(c.r(), c.g(), c.b()) }
    }

    /// Pack a straight R,G,B,A byte raster covering `r` into this channel's
    /// `y` payload of `bytes_per_line(r, depth)` bytes per row.
    pub fn pack_rgba(self, r: Rectangle, rgba: &[u8]) -> Option<Vec<u8>> {
        let depth = self.depth()?;
        let (w, h) = (usize::try_from(r.dx()).ok()?, usize::try_from(r.dy()).ok()?);
        if rgba.len() != w.checked_mul(h)?.checked_mul(4)? {
            return None;
        }
        let bpl = bytes_per_line(r, depth);
        let mut out = vec![0u8; bpl.checked_mul(h)?];
        let d = i64::from(depth);
        let first = (i64::from(r.min.x) * d).div_euclid(8) * 8;
        for (row, px) in out.chunks_exact_mut(bpl.max(1)).zip(rgba.chunks_exact(w.max(1) * 4)) {
            for (x, p) in px.chunks_exact(4).enumerate() {
                let v = self.encode(Color::rgba(p[0], p[1], p[2], p[3]));
                if d >= 8 {
                    let bpp = (d / 8) as usize;
                    row[x * bpp..x * bpp + bpp].copy_from_slice(&v.to_le_bytes()[..bpp]);
                } else {
                    let bit = (i64::from(r.min.x) + x as i64) * d - first;
                    row[(bit / 8) as usize] |= (v as u8) << (8 - d - bit % 8);
                }
            }
        }
        Some(out)
    }

    /// Unpack one `y` payload covering `r` into straight R,G,B,A bytes.
    pub fn unpack_rgba(self, r: Rectangle, data: &[u8]) -> Option<Vec<u8>> {
        let depth = self.depth()?;
        let (w, h) = (usize::try_from(r.dx()).ok()?, usize::try_from(r.dy()).ok()?);
        let bpl = bytes_per_line(r, depth);
        if data.len() != bpl.checked_mul(h)? {
            return None;
        }
        let d = i64::from(depth);
        let first = (i64::from(r.min.x) * d).div_euclid(8) * 8;
        let mut out = Vec::with_capacity(w * h * 4);
        for row in data.chunks_exact(bpl.max(1)).take(h) {
            for x in 0..w {
                let v = if d >= 8 {
                    let bpp = (d / 8) as usize;
                    let mut word = [0u8; 4];
                    word[..bpp].copy_from_slice(&row[x * bpp..x * bpp + bpp]);
                    u32::from_le_bytes(word)
                } else {
                    let bit = (i64::from(r.min.x) + x as i64) * d - first;
                    u32::from(row[(bit / 8) as usize] >> (8 - d - bit % 8)) & ((1 << d) - 1)
                };
                let c = self.decode(v);
                out.extend_from_slice(&[c.r(), c.g(), c.b(), c.a()]);
            }
        }
        Some(out)
    }
}

/// A color in Plan 9 `0xRRGGBBAA` order.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Color(pub u32);

impl Color {
    pub const WHITE: Color = Color(0xFFFF_FFFF);
    pub const BLACK: Color = Color(0x0000_00FF);
    pub const TRANSPARENT: Color = Color(0x0000_0000);
    pub const RED: Color = Color(0xFF00_00FF);
    pub const GREEN: Color = Color(0x00FF_00FF);
    pub const BLUE: Color = Color(0x0000_FFFF);

    pub const ACCENT_BLUE: Color = Color(0xC5D8_F7FF);
    pub const SIDEBAR_BG: Color = Color(0xF4F4_F4FF);
    pub const DIVIDER_GREY: Color = Color(0xCCCC_CCFF);
    pub const MUTED_TEXT: Color = Color(0x6666_66FF);

    #[inline(always)]
    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self(((r as u32) << 24) | ((g as u32) << 16) | ((b as u32) << 8) | a as u32)
    }

    #[inline(always)]
    pub const fn r(self) -> u8 {
        (self.0 >> 24) as u8
    }

    #[inline(always)]
    pub const fn g(self) -> u8 {
        (self.0 >> 16) as u8
    }

    #[inline(always)]
    pub const fn b(self) -> u8 {
        (self.0 >> 8) as u8
    }

    #[inline(always)]
    pub const fn a(self) -> u8 {
        self.0 as u8
    }

    #[inline(always)]
    pub const fn with_alpha(self, a: u8) -> Self {
        Self((self.0 & 0xFFFF_FF00) | a as u32)
    }

    /// Alpha-blend `self` over `dst` in premultiplied-free 8-bit arithmetic.
    #[inline]
    pub fn over(self, dst: Color) -> Color {
        let a = u32::from(self.a());
        let inv = 255 - a;
        let blend = |s: u8, d: u8| -> u8 { ((u32::from(s) * a + u32::from(d) * inv) / 255) as u8 };
        Color::rgba(
            blend(self.r(), dst.r()),
            blend(self.g(), dst.g()),
            blend(self.b(), dst.b()),
            0xFF,
        )
    }
}

impl From<Color> for u32 {
    fn from(value: Color) -> Self {
        value.0
    }
}

impl From<u32> for Color {
    fn from(value: u32) -> Self {
        Self(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channel_codes_and_names_match_draw_h_and_chan_c() {
        let table = [
            (GREY1, 0x31, "k1", 1),
            (GREY2, 0x32, "k2", 2),
            (GREY4, 0x34, "k4", 4),
            (GREY8, 0x38, "k8", 8),
            (CMAP8, 0x58, "m8", 8),
            (RGB15, 0x6105_1525, "x1r5g5b5", 16),
            (RGB16, 0x0005_1625, "r5g6b5", 16),
            (RGB24, 0x0008_1828, "r8g8b8", 24),
            (BGR24, 0x0028_1808, "b8g8r8", 24),
            (RGBA32, 0x0818_2848, "r8g8b8a8", 32),
            (ARGB32, 0x4808_1828, "a8r8g8b8", 32),
            (XRGB32, 0x6808_1828, "x8r8g8b8", 32),
            (ABGR32, 0x4828_1808, "a8b8g8r8", 32),
            (XBGR32, 0x6828_1808, "x8b8g8r8", 32),
        ];
        for (chan, value, name, depth) in table {
            assert_eq!(chan.0, value, "{name}");
            assert_eq!(chan.ctl_name(), name);
            assert_eq!(Channel::from_ctl_name(name), Some(chan));
            assert_eq!(chan.depth(), Some(depth));
        }
        for bad in ["", "0x4444", "4444", "rgba32", "k3", "q8", "r8g8b8a8x8"] {
            assert_eq!(Channel::from_ctl_name(bad), None, "{bad}");
        }
        assert_eq!(Channel(0x73).depth(), None);
        assert_eq!(Channel(0x73).ctl_name(), "");
    }

    #[test]
    fn pixels_use_plan9_memory_order() {
        let r = Rectangle::from_coords(0, 0, 1, 1);
        let red = [0xFF, 0, 0, 0xFF];
        for (chan, bytes) in [
            (RGBA32, &[0xFF, 0x00, 0x00, 0xFF][..]),
            (ARGB32, &[0x00, 0x00, 0xFF, 0xFF]),
            (ABGR32, &[0xFF, 0x00, 0x00, 0xFF]),
            (XRGB32, &[0x00, 0x00, 0xFF, 0x00]),
            (RGB24, &[0x00, 0x00, 0xFF]),
            (BGR24, &[0xFF, 0x00, 0x00]),
            (RGB16, &[0x00, 0xF8]),
        ] {
            assert_eq!(chan.pack_rgba(r, &red).as_deref(), Some(bytes), "{}", chan.ctl_name());
            assert_eq!(chan.decode(chan.encode(Color::RED)), Color::RED, "{}", chan.ctl_name());
        }
        // Blue sits at the other end of the word, so a swap shows here.
        assert_eq!(RGBA32.pack_rgba(r, &[0, 0, 0xFF, 0xFF]).unwrap(), [0xFF, 0xFF, 0x00, 0x00]);
        assert_eq!(RGBA32.unpack_rgba(r, &[0xFF, 0xFF, 0x00, 0x00]).unwrap(), [0, 0, 0xFF, 0xFF]);
    }

    #[test]
    fn sub_byte_rows_follow_bytesperline() {
        let r = Rectangle::from_coords(3, 0, 5, 1);
        assert_eq!(bytes_per_line(r, 2), 2);
        assert_eq!(bytes_per_line(Rectangle::from_coords(0, 0, 9, 1), 1), 2);
        assert_eq!(bytes_per_line(Rectangle::from_coords(-3, 0, 1, 1), 8), 4);
        let pixels = [0xFF, 0xFF, 0xFF, 0xFF, 0x55, 0x55, 0x55, 0xFF];
        let packed = GREY2.pack_rgba(r, &pixels).unwrap();
        assert_eq!(packed, [0b0000_0011, 0b0100_0000]);
        assert_eq!(GREY2.unpack_rgba(r, &packed).unwrap(), pixels);
    }

    #[test]
    fn mask_coverage_is_alpha_or_grey() {
        assert_eq!(RGBA32.coverage(Color::WHITE.with_alpha(0x80)), 0x80);
        assert_eq!(GREY8.coverage(Color::WHITE), 0xFF);
        assert_eq!(RGB24.coverage(Color::BLACK), 0);
    }

    #[test]
    fn colors_split_and_recombine() {
        let c = Color::rgba(0x12, 0x34, 0x56, 0x78);
        assert_eq!(c.0, 0x1234_5678);
        assert_eq!((c.r(), c.g(), c.b(), c.a()), (0x12, 0x34, 0x56, 0x78));
        assert_eq!(Color::WHITE.with_alpha(0x80).a(), 0x80);
    }

    #[test]
    fn opaque_source_over_copies_and_half_alpha_blends() {
        assert_eq!(Color::RED.over(Color::BLUE), Color::RED);
        let mid = Color::rgba(255, 0, 0, 128).over(Color::BLUE);
        assert!(mid.r() > 100 && mid.b() > 100);
    }
}
