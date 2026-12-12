//! Plan 9 channel descriptors and 32-bit colors.
//!
//! The wire mappings mirror `r9term_draw::devdraw_srv::PixelFormat::from_wire_chan`
//! byte for byte, including the classic Plan 9 packed `CHAN4` spellings.

/// A packed Plan 9 channel descriptor.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub struct Channel(pub u32);

/// Red, green, blue and alpha, eight bits each.
pub const RGBA32: Channel = Channel(0x0000_4444);
/// Red, green and blue, eight bits each.
pub const RGB24: Channel = Channel(0x0000_0444);
/// Red, green and blue in a 32-bit word with an unused byte.
pub const XRGB32: Channel = Channel(0x0000_0444);
/// Eight bits of luminance.
pub const GREY8: Channel = Channel(0x0000_0008);
/// Eight-bit color-mapped pixels.
pub const CMAP8: Channel = Channel(0x0000_0008);

/// The storage format used by the draw server.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum PixelFormat {
    /// Four bytes per pixel with alpha.
    Rgba8,
    /// Four bytes per pixel, alpha forced opaque.
    Rgbx8,
    /// One byte per pixel.
    Grey8,
}

impl PixelFormat {
    /// Map a wire channel descriptor to storage and input order.
    pub const fn from_wire_chan(chan: u32) -> (Self, InputByteOrder) {
        match chan {
            0x0000_4444 => (Self::Rgba8, InputByteOrder::BgraLe),
            0x0000_0444 => (Self::Rgbx8, InputByteOrder::Rgb3Byte),
            0x0000_0008 => (Self::Grey8, InputByteOrder::Grey1Byte),
            0x1828_3848 => (Self::Rgba8, InputByteOrder::AbgrLe),
            0x4818_2838 => (Self::Rgba8, InputByteOrder::BgraLe),
            0x0818_2838 => (Self::Rgbx8, InputByteOrder::BgrxLe),
            0x0008_1828 => (Self::Rgbx8, InputByteOrder::Bgr3Byte),
            0x0000_0038 | 0x0000_0048 => (Self::Grey8, InputByteOrder::Grey1Byte),
            _ => (Self::Rgba8, InputByteOrder::RgbaDirect),
        }
    }

    #[inline]
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8 | Self::Rgbx8 => 4,
            Self::Grey8 => 1,
        }
    }

    #[inline]
    pub const fn ctl_name(self) -> &'static str {
        match self {
            Self::Rgba8 => "r8g8b8a8",
            Self::Rgbx8 => "x8r8g8b8",
            Self::Grey8 => "k8",
        }
    }
}

/// The byte order accepted by `'y'` uploads.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum InputByteOrder {
    RgbaDirect,
    BgraLe,
    BgrxLe,
    AbgrLe,
    Rgb3Byte,
    Bgr3Byte,
    Grey1Byte,
}

impl InputByteOrder {
    #[inline]
    pub const fn wire_bpp(self) -> usize {
        match self {
            Self::RgbaDirect | Self::BgraLe | Self::BgrxLe | Self::AbgrLe => 4,
            Self::Rgb3Byte | Self::Bgr3Byte => 3,
            Self::Grey1Byte => 1,
        }
    }
}

impl Channel {
    #[inline]
    pub const fn pixel_format(self) -> PixelFormat {
        PixelFormat::from_wire_chan(self.0).0
    }

    #[inline]
    pub const fn input_order(self) -> InputByteOrder {
        PixelFormat::from_wire_chan(self.0).1
    }

    #[inline]
    pub const fn bytes_per_pixel(self) -> usize {
        self.pixel_format().bytes_per_pixel()
    }

    #[inline]
    pub const fn ctl_name(self) -> &'static str {
        self.pixel_format().ctl_name()
    }

    /// Parse the names printed by `/dev/draw/new` and `/dev/draw/ctl`.
    pub fn from_ctl_name(name: &str) -> Option<Self> {
        match name.trim() {
            "r8g8b8a8" | "rgba32" => Some(RGBA32),
            "x8r8g8b8" | "rgb24" | "xrgb32" => Some(RGB24),
            "k8" | "grey8" | "cmap8" => Some(GREY8),
            other => {
                let hex =
                    other.strip_prefix("0x").or_else(|| other.strip_prefix("0X")).unwrap_or(other);
                let bits = u32::from_str_radix(hex, 16).ok()?;
                Some(Self(bits))
            }
        }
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

    /// The four bytes `RGBA32` accepts on the wire: `[B, G, R, A]`.
    #[inline]
    pub const fn to_bgra_bytes(self) -> [u8; 4] {
        [self.b(), self.g(), self.r(), self.a()]
    }

    #[inline]
    pub const fn from_bgra_bytes(bytes: [u8; 4]) -> Self {
        Self::rgba(bytes[2], bytes[1], bytes[0], bytes[3])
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
    fn channels_round_trip_the_server_names() {
        for (chan, name) in
            [(RGBA32, "r8g8b8a8"), (RGB24, "x8r8g8b8"), (GREY8, "k8"), (CMAP8, "k8")]
        {
            assert_eq!(chan.ctl_name(), name);
            assert_eq!(Channel::from_ctl_name(name), Some(chan));
        }
        assert_eq!(Channel::from_ctl_name("0x4444"), Some(RGBA32));
        assert_eq!(Channel::from_ctl_name("nonsense"), None);
    }

    #[test]
    fn wire_channels_match_devdraw_server() {
        assert_eq!(RGBA32.input_order(), InputByteOrder::BgraLe);
        assert_eq!(RGB24.pixel_format(), PixelFormat::Rgbx8);
        assert_eq!(GREY8.bytes_per_pixel(), 1);
        assert_eq!(Channel(0x1828_3848).pixel_format(), PixelFormat::Rgba8);
        assert_eq!(Channel(0x0000_0038).pixel_format(), PixelFormat::Grey8);
        assert_eq!(Channel(0xDEAD_BEEF).input_order(), InputByteOrder::RgbaDirect);
    }

    #[test]
    fn colors_split_and_recombine() {
        let c = Color::rgba(0x12, 0x34, 0x56, 0x78);
        assert_eq!(c.0, 0x1234_5678);
        assert_eq!((c.r(), c.g(), c.b(), c.a()), (0x12, 0x34, 0x56, 0x78));
        assert_eq!(c.to_bgra_bytes(), [0x56, 0x34, 0x12, 0x78]);
        assert_eq!(Color::from_bgra_bytes(c.to_bgra_bytes()), c);
        assert_eq!(Color::WHITE.with_alpha(0x80).a(), 0x80);
    }

    #[test]
    fn opaque_source_over_copies_and_half_alpha_blends() {
        assert_eq!(Color::RED.over(Color::BLUE), Color::RED);
        let mid = Color::rgba(255, 0, 0, 128).over(Color::BLUE);
        assert!(mid.r() > 100 && mid.b() > 100);
    }
}
