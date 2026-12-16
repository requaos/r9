//! Exact Plan 9 `draw(3)` binary opcode encoders and the fixed-width
//! `/dev/draw/new` + `ctl` parser.
//!
//! The layouts for `'b'`, `'c'`, `'d'`, `'D'`, `'f'`, `'o'`, `'O'`, `'v'`
//! and `'y'` follow Plan 9 `draw(3)` byte for byte.

use std::fmt;

use crate::color::Channel;
use crate::geom::{Point, Rectangle};

/// Opcode bytes.
pub mod op {
    pub const ALLOC: u8 = b'b';
    pub const CLIP: u8 = b'c';
    pub const DRAW: u8 = b'd';
    pub const DRAW_EXTENDED: u8 = b'D';
    pub const ELLIPSE: u8 = b'e';
    pub const ELLIPSE_FILLED: u8 = b'E';
    pub const FREE: u8 = b'f';
    pub const LOAD: u8 = b'l';
    pub const NAMED_ATTACH: u8 = b'n';
    pub const NAMED_DEFINE: u8 = b'N';
    pub const ORIGIN: u8 = b'o';
    pub const PORTER_DUFF: u8 = b'O';
    pub const STRING: u8 = b's';
    pub const FLUSH: u8 = b'v';
    pub const LOAD_PIXELS: u8 = b'y';
    pub const LOAD_COMPRESSED: u8 = b'Y';
}

/// The Porter-Duff compositing operators, valued as in Plan 9 `draw.h`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum PorterDuff {
    Clear = 0,
    DoutS = 1,
    SoutD = 2,
    SxorD = 3,
    DinS = 4,
    D = 5,
    DatopS = 6,
    DoverS = 7,
    SinD = 8,
    SatopD = 9,
    S = 10,
    SoverD = 11,
}

impl PorterDuff {
    pub const fn from_byte(byte: u8) -> Self {
        match byte {
            0 => Self::Clear,
            1 => Self::DoutS,
            2 => Self::SoutD,
            3 => Self::SxorD,
            4 => Self::DinS,
            5 => Self::D,
            6 => Self::DatopS,
            7 => Self::DoverS,
            8 => Self::SinD,
            9 => Self::SatopD,
            10 => Self::S,
            _ => Self::SoverD,
        }
    }
}

/// A refused wire message.
#[derive(Clone, Debug, Eq, PartialEq)]
pub enum WireError {
    /// A fixed packet has the wrong length.
    InvalidLength { expected: usize, actual: usize },
    /// A control record is not exactly 12 fixed-width fields.
    InvalidCtlLength(usize),
    /// A control field is not a decimal integer.
    InvalidCtlField { field: usize, value: String },
    /// A channel name or descriptor is unknown.
    InvalidChannel(String),
    /// A rectangle is empty or has reversed axes.
    InvalidRectangle,
    /// An upload payload does not match `dx * dy * bpp`.
    InvalidPixelLength { expected: usize, actual: usize },
    /// A value cannot be represented in the fixed-width control format.
    ValueOutOfRange,
    /// A damage stream is not a whole number of 16-byte records.
    InvalidDamageLength(usize),
}

impl fmt::Display for WireError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidLength { expected, actual } => {
                write!(f, "packet length {actual}, expected {expected}")
            }
            Self::InvalidCtlLength(len) => write!(f, "control record length {len}, expected 144"),
            Self::InvalidCtlField { field, value } => {
                write!(f, "control field {field} is not a number: {value:?}")
            }
            Self::InvalidChannel(name) => write!(f, "unknown channel {name:?}"),
            Self::InvalidRectangle => write!(f, "invalid rectangle"),
            Self::InvalidPixelLength { expected, actual } => {
                write!(f, "pixel payload length {actual}, expected {expected}")
            }
            Self::ValueOutOfRange => write!(f, "value does not fit the control field"),
            Self::InvalidDamageLength(len) => {
                write!(f, "damage length {len} is not a multiple of {DAMAGE_RECORD_LEN}")
            }
        }
    }
}

impl std::error::Error for WireError {}

/// The 12 fixed-width fields returned by `/dev/draw/new` and `ctl`.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DrawCtl {
    pub client_id: u32,
    pub image_id: u32,
    pub channel: Channel,
    pub replicated: bool,
    pub rect: Rectangle,
    pub clipr: Rectangle,
}

/// One field is 11 right-justified ASCII characters plus a trailing space.
pub const CTL_FIELD_LEN: usize = 12;
/// Twelve fields make the 144-byte control record.
pub const CTL_LEN: usize = CTL_FIELD_LEN * 12;

/// Parse the 144-byte `/dev/draw/new` / `ctl` record.
pub fn parse_ctl(buf: &[u8]) -> Result<DrawCtl, WireError> {
    if buf.len() != CTL_LEN {
        return Err(WireError::InvalidCtlLength(buf.len()));
    }
    let fields: Vec<&str> = buf
        .chunks_exact(CTL_FIELD_LEN)
        .map(|chunk| std::str::from_utf8(chunk).unwrap_or("").trim())
        .collect();
    ctl_from_fields(&fields)
}

/// Compatibility spelling used by the graphical client specification.
pub fn parse_draw_ctl(buf: &[u8]) -> Result<DrawCtl, WireError> {
    parse_ctl(buf)
}

/// Parse either the fixed-width 144-byte record or a whitespace-separated
/// classic Plan 9 initialization line.
pub fn parse_new_ctl(buf: &[u8]) -> Result<DrawCtl, WireError> {
    if buf.len() == CTL_LEN {
        return parse_ctl(buf);
    }
    let text = std::str::from_utf8(buf).map_err(|_| WireError::InvalidCtlLength(buf.len()))?;
    let fields: Vec<&str> = text.split_whitespace().collect();
    ctl_from_fields(&fields)
}

fn ctl_from_fields(fields: &[&str]) -> Result<DrawCtl, WireError> {
    if fields.len() != 12 {
        return Err(WireError::InvalidCtlLength(fields.len() * CTL_FIELD_LEN));
    }
    let num = |index: usize| -> Result<i32, WireError> {
        fields[index]
            .parse::<i32>()
            .map_err(|_| WireError::InvalidCtlField { field: index, value: fields[index].into() })
    };
    let client_id = parse_u32_field(fields, 0)?;
    let image_id = parse_u32_field(fields, 1)?;
    let channel = Channel::from_ctl_name(fields[2])
        .ok_or_else(|| WireError::InvalidChannel(fields[2].into()))?;
    let replicated = parse_bool_field(fields, 3)?;
    Ok(DrawCtl {
        client_id,
        image_id,
        channel,
        replicated,
        rect: Rectangle::from_coords(num(4)?, num(5)?, num(6)?, num(7)?),
        clipr: Rectangle::from_coords(num(8)?, num(9)?, num(10)?, num(11)?),
    })
}

fn parse_u32_field(fields: &[&str], index: usize) -> Result<u32, WireError> {
    fields[index]
        .parse::<u32>()
        .map_err(|_| WireError::InvalidCtlField { field: index, value: fields[index].into() })
}

fn parse_bool_field(fields: &[&str], index: usize) -> Result<bool, WireError> {
    match fields[index] {
        "0" => Ok(false),
        "1" => Ok(true),
        other => Err(WireError::InvalidCtlField { field: index, value: other.into() }),
    }
}

/// Format the 144-byte control record.
pub fn encode_ctl(ctl: &DrawCtl) -> Result<[u8; CTL_LEN], WireError> {
    let mut out = [b' '; CTL_LEN];
    let fields = [
        ctl.client_id.to_string(),
        ctl.image_id.to_string(),
        ctl.channel.ctl_name().to_string(),
        u8::from(ctl.replicated).to_string(),
        ctl.rect.min.x.to_string(),
        ctl.rect.min.y.to_string(),
        ctl.rect.max.x.to_string(),
        ctl.rect.max.y.to_string(),
        ctl.clipr.min.x.to_string(),
        ctl.clipr.min.y.to_string(),
        ctl.clipr.max.x.to_string(),
        ctl.clipr.max.y.to_string(),
    ];
    for (index, field) in fields.iter().enumerate() {
        let start = index * CTL_FIELD_LEN;
        let width = CTL_FIELD_LEN - 1;
        if field.len() > width {
            return Err(WireError::ValueOutOfRange);
        }
        let pad = width - field.len();
        out[start + pad..start + width].copy_from_slice(field.as_bytes());
        out[start + width] = b' ';
    }
    Ok(out)
}

/// Encode `'b'` (51 bytes): `id[4] screenid[4] refresh[1] chan[4] repl[1] R[16] clipR[16] color[4]`.
pub fn encode_alloc(
    id: u32,
    screen_id: u32,
    channel: Channel,
    replicated: bool,
    rect: Rectangle,
    clipr: Rectangle,
    color: u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(51);
    out.push(op::ALLOC);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&screen_id.to_le_bytes());
    out.push(0); // refresh
    out.extend_from_slice(&channel.0.to_le_bytes());
    out.push(u8::from(replicated));
    push_rect(&mut out, rect);
    push_rect(&mut out, clipr);
    out.extend_from_slice(&color.to_le_bytes());
    debug_assert_eq!(out.len(), 51);
    out
}

/// Encode `'c'` (22 bytes): update replication and the clip rectangle.
pub fn encode_clip(id: u32, replicated: bool, clipr: Rectangle) -> Vec<u8> {
    let mut out = Vec::with_capacity(22);
    out.push(op::CLIP);
    out.extend_from_slice(&id.to_le_bytes());
    out.push(u8::from(replicated));
    push_rect(&mut out, clipr);
    debug_assert_eq!(out.len(), 22);
    out
}

/// Encode `'d'` (37 bytes): compact draw with one origin.
pub fn encode_draw(dst: u32, src: u32, mask: u32, r: Rectangle, p0: Point) -> Vec<u8> {
    let mut out = Vec::with_capacity(37);
    out.push(op::DRAW);
    push_draw_header(&mut out, dst, src, mask, r, p0);
    debug_assert_eq!(out.len(), 37);
    out
}

/// Encode `'D'` (45 bytes): extended draw with independent source and mask
/// origins.
#[allow(clippy::too_many_arguments)]
pub fn encode_draw_extended(
    dst: u32,
    src: u32,
    mask: u32,
    r: Rectangle,
    p0: Point,
    p1: Point,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(45);
    out.push(op::DRAW_EXTENDED);
    push_draw_header(&mut out, dst, src, mask, r, p0);
    out.extend_from_slice(&p1.x.to_le_bytes());
    out.extend_from_slice(&p1.y.to_le_bytes());
    debug_assert_eq!(out.len(), 45);
    out
}

fn push_draw_header(out: &mut Vec<u8>, dst: u32, src: u32, mask: u32, r: Rectangle, p0: Point) {
    out.extend_from_slice(&dst.to_le_bytes());
    out.extend_from_slice(&src.to_le_bytes());
    out.extend_from_slice(&mask.to_le_bytes());
    push_rect(out, r);
    push_point(out, p0);
}

/// Encode `'f'` (5 bytes).
pub fn encode_free(id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(5);
    out.push(op::FREE);
    out.extend_from_slice(&id.to_le_bytes());
    out
}

/// Encode `'o'` (21 bytes): move an image's logical origin.
pub fn encode_origin(id: u32, min: Point, screen_min: Point) -> Vec<u8> {
    let mut out = Vec::with_capacity(21);
    out.push(op::ORIGIN);
    out.extend_from_slice(&id.to_le_bytes());
    push_point(&mut out, min);
    push_point(&mut out, screen_min);
    debug_assert_eq!(out.len(), 21);
    out
}

/// Encode `'O'` (2 bytes).
pub fn encode_porter_duff(operator: PorterDuff) -> [u8; 2] {
    [op::PORTER_DUFF, operator as u8]
}

/// Encode `'v'` (1 byte).
pub const fn encode_flush() -> [u8; 1] {
    [op::FLUSH]
}

/// Encode `'y'` (21 + pixels): raw rectangle upload.
pub fn encode_load(id: u32, r: Rectangle, pixels: &[u8], bpp: usize) -> Result<Vec<u8>, WireError> {
    if r.is_empty() {
        return Err(WireError::InvalidRectangle);
    }
    let expected = (r.dx() as usize)
        .checked_mul(r.dy() as usize)
        .and_then(|px| px.checked_mul(bpp))
        .ok_or(WireError::InvalidRectangle)?;
    if pixels.len() != expected {
        return Err(WireError::InvalidPixelLength { expected, actual: pixels.len() });
    }
    let mut out = Vec::with_capacity(21 + pixels.len());
    out.push(op::LOAD_PIXELS);
    out.extend_from_slice(&id.to_le_bytes());
    push_rect(&mut out, r);
    out.extend_from_slice(pixels);
    Ok(out)
}

/// Encode `'Y'` (21 + compressed bytes); the caller supplies the Plan 9 RLE
/// payload.
pub fn encode_load_compressed(
    id: u32,
    r: Rectangle,
    compressed: &[u8],
) -> Result<Vec<u8>, WireError> {
    if r.is_empty() {
        return Err(WireError::InvalidRectangle);
    }
    let mut out = Vec::with_capacity(21 + compressed.len());
    out.push(op::LOAD_COMPRESSED);
    out.extend_from_slice(&id.to_le_bytes());
    push_rect(&mut out, r);
    out.extend_from_slice(compressed);
    Ok(out)
}

/// Encode `'e'` or `'E'` (45 bytes): ellipse outline or fill.
#[allow(clippy::too_many_arguments)]
pub fn encode_ellipse(
    filled: bool,
    dst: u32,
    src: u32,
    center: Point,
    a: i32,
    b: i32,
    thick: i32,
    sp: Point,
    alpha: u32,
    phi: u32,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(45);
    out.push(if filled { op::ELLIPSE_FILLED } else { op::ELLIPSE });
    out.extend_from_slice(&dst.to_le_bytes());
    out.extend_from_slice(&src.to_le_bytes());
    push_point(&mut out, center);
    out.extend_from_slice(&a.to_le_bytes());
    out.extend_from_slice(&b.to_le_bytes());
    out.extend_from_slice(&thick.to_le_bytes());
    push_point(&mut out, sp);
    out.extend_from_slice(&alpha.to_le_bytes());
    out.extend_from_slice(&phi.to_le_bytes());
    debug_assert_eq!(out.len(), 45);
    out
}

/// Encode `'l'` (37 bytes): load one subfont glyph cell.
#[allow(clippy::too_many_arguments)]
pub fn encode_load_glyph(
    cache: u32,
    src: u32,
    index: u16,
    r: Rectangle,
    sp: Point,
    left: i8,
    width: u8,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(37);
    out.push(op::LOAD);
    out.extend_from_slice(&cache.to_le_bytes());
    out.extend_from_slice(&src.to_le_bytes());
    out.extend_from_slice(&index.to_le_bytes());
    push_rect(&mut out, r);
    push_point(&mut out, sp);
    out.push(left as u8);
    out.push(width);
    debug_assert_eq!(out.len(), 37);
    out
}

/// Encode `'n'` (6 + name): attach a named image.
pub fn encode_named_attach(id: u32, name: &str) -> Result<Vec<u8>, WireError> {
    if name.len() > u8::MAX as usize {
        return Err(WireError::ValueOutOfRange);
    }
    let mut out = Vec::with_capacity(6 + name.len());
    out.push(op::NAMED_ATTACH);
    out.extend_from_slice(&id.to_le_bytes());
    out.push(name.len() as u8);
    out.extend_from_slice(name.as_bytes());
    Ok(out)
}

/// Encode `'N'` (7 + name): define a named image.
pub fn encode_named_define(id: u32, input: bool, name: &str) -> Result<Vec<u8>, WireError> {
    if name.len() > u8::MAX as usize {
        return Err(WireError::ValueOutOfRange);
    }
    let mut out = Vec::with_capacity(7 + name.len());
    out.push(op::NAMED_DEFINE);
    out.extend_from_slice(&id.to_le_bytes());
    out.push(u8::from(input));
    out.push(name.len() as u8);
    out.extend_from_slice(name.as_bytes());
    Ok(out)
}

/// Encode `'s'` (47 + 2n): draw a string of cached glyph indices.
#[allow(clippy::too_many_arguments)]
pub fn encode_string(
    dst: u32,
    src: u32,
    font: u32,
    p: Point,
    clipr: Rectangle,
    sp: Point,
    indices: &[u16],
) -> Result<Vec<u8>, WireError> {
    if indices.len() > u16::MAX as usize {
        return Err(WireError::ValueOutOfRange);
    }
    let mut out = Vec::with_capacity(47 + indices.len() * 2);
    out.push(op::STRING);
    out.extend_from_slice(&dst.to_le_bytes());
    out.extend_from_slice(&src.to_le_bytes());
    out.extend_from_slice(&font.to_le_bytes());
    push_point(&mut out, p);
    push_rect(&mut out, clipr);
    push_point(&mut out, sp);
    out.extend_from_slice(&(indices.len() as u16).to_le_bytes());
    for index in indices {
        out.extend_from_slice(&index.to_le_bytes());
    }
    Ok(out)
}

fn push_point(out: &mut Vec<u8>, p: Point) {
    out.extend_from_slice(&p.x.to_le_bytes());
    out.extend_from_slice(&p.y.to_le_bytes());
}

fn push_rect(out: &mut Vec<u8>, r: Rectangle) {
    push_point(out, r.min);
    push_point(out, r.max);
}

/// The ctl verb that makes a draw client a composite owner.
pub const COMPOSITE_ON: &str = "composite on\n";
/// One `<cid>/damage` record: little-endian i32 min.x, min.y, max.x, max.y.
pub const DAMAGE_RECORD_LEN: usize = 16;

/// Encode one damage record exactly as the kernel's `rect_bytes` does.
pub fn encode_damage_rect(r: Rectangle) -> [u8; DAMAGE_RECORD_LEN] {
    let mut out = [0u8; DAMAGE_RECORD_LEN];
    for (slot, v) in out.chunks_exact_mut(4).zip([r.min.x, r.min.y, r.max.x, r.max.y]) {
        slot.copy_from_slice(&v.to_le_bytes());
    }
    out
}

/// Decode whole damage records; a trailing partial record is refused.
pub fn decode_damage(buf: &[u8]) -> Result<Vec<Rectangle>, WireError> {
    if !buf.len().is_multiple_of(DAMAGE_RECORD_LEN) {
        return Err(WireError::InvalidDamageLength(buf.len()));
    }
    Ok(buf
        .chunks_exact(DAMAGE_RECORD_LEN)
        .map(|rec| {
            let v = |i: usize| i32::from_le_bytes([rec[i], rec[i + 1], rec[i + 2], rec[i + 3]]);
            Rectangle::from_coords(v(0), v(4), v(8), v(12))
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::color::{GREY8, RGBA32};

    // Golden bytes laid out as Harvey libdraw/alloc.c writes them.
    fn harvey_alloc(
        id: u32,
        screen_id: u32,
        chan: u32,
        repl: bool,
        r: [i32; 4],
        clipr: [i32; 4],
        val: u32,
    ) -> Vec<u8> {
        let mut a = vec![0u8; 51];
        a[0] = b'b';
        a[1..5].copy_from_slice(&id.to_le_bytes());
        a[5..9].copy_from_slice(&screen_id.to_le_bytes());
        a[9] = 0;
        a[10..14].copy_from_slice(&chan.to_le_bytes());
        a[14] = u8::from(repl);
        for (i, v) in r.iter().chain(clipr.iter()).enumerate() {
            a[15 + 4 * i..19 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        a[47..51].copy_from_slice(&val.to_le_bytes());
        a
    }

    #[test]
    fn alloc_matches_the_plan9_layout() {
        let p = encode_alloc(
            10,
            3,
            RGBA32,
            true,
            Rectangle::from_coords(1, 2, 30, 40),
            Rectangle::from_coords(-100, -200, 300, 400),
            0xFF00_00FF,
        );
        assert_eq!(
            p,
            harvey_alloc(10, 3, 0x4444, true, [1, 2, 30, 40], [-100, -200, 300, 400], 0xFF00_00FF)
        );
        assert_eq!(u32::from_le_bytes(p[10..14].try_into().unwrap()), 0x4444);
        assert_eq!(p[14], 1);
        assert_eq!(i32::from_le_bytes(p[15..19].try_into().unwrap()), 1);
        assert_eq!(i32::from_le_bytes(p[31..35].try_into().unwrap()), -100);
        assert_eq!(i32::from_le_bytes(p[43..47].try_into().unwrap()), 400);
        assert_eq!(u32::from_le_bytes(p[47..51].try_into().unwrap()), 0xFF00_00FF);

        assert_eq!(
            encode_alloc(
                7,
                0,
                GREY8,
                false,
                Rectangle::from_coords(0, 0, 4, 4),
                Rectangle::from_coords(0, 0, 4, 4),
                0x1122_3344,
            ),
            harvey_alloc(7, 0, GREY8.0, false, [0, 0, 4, 4], [0, 0, 4, 4], 0x1122_3344)
        );
    }

    #[test]
    fn clip_draw_free_origin_and_ops_have_exact_lengths() {
        let c = encode_clip(7, false, Rectangle::from_coords(1, 2, 3, 4));
        assert_eq!(c.len(), 22);
        assert_eq!((c[0], c[5]), (b'c', 0));
        assert_eq!(i32::from_le_bytes(c[14..18].try_into().unwrap()), 3);

        let d = encode_draw(0, 10, 11, Rectangle::from_coords(20, 30, 24, 34), Point::new(0, 0));
        assert_eq!(d.len(), 37);
        assert_eq!(d[0], b'd');
        assert_eq!(u32::from_le_bytes(d[1..5].try_into().unwrap()), 0);
        assert_eq!(u32::from_le_bytes(d[5..9].try_into().unwrap()), 10);
        assert_eq!(u32::from_le_bytes(d[9..13].try_into().unwrap()), 11);
        assert_eq!(i32::from_le_bytes(d[13..17].try_into().unwrap()), 20);
        assert_eq!(i32::from_le_bytes(d[33..37].try_into().unwrap()), 0);

        let de = encode_draw_extended(
            1,
            2,
            3,
            Rectangle::from_coords(0, 0, 1, 1),
            Point::new(4, 5),
            Point::new(6, 7),
        );
        assert_eq!(de.len(), 45);
        assert_eq!(i32::from_le_bytes(de[37..41].try_into().unwrap()), 6);

        assert_eq!(encode_free(42), vec![b'f', 42, 0, 0, 0]);
        assert_eq!(encode_porter_duff(PorterDuff::SoverD), [b'O', 11]);
        assert_eq!(encode_flush(), [b'v']);

        let o = encode_origin(9, Point::new(10, 20), Point::new(30, 40));
        assert_eq!(o.len(), 21);
        assert_eq!(o[0], b'o');
        assert_eq!(i32::from_le_bytes(o[5..9].try_into().unwrap()), 10);
        assert_eq!(i32::from_le_bytes(o[17..21].try_into().unwrap()), 40);
    }

    #[test]
    fn porter_duff_values_match_draw_h() {
        use PorterDuff::*;
        let expected = [
            (Clear, 0),
            (DoutS, 1),
            (SoutD, 2),
            (SxorD, 3),
            (DinS, 4),
            (D, 5),
            (DatopS, 6),
            (DoverS, 7),
            (SinD, 8),
            (SatopD, 9),
            (S, 10),
            (SoverD, 11),
        ];
        for (op, value) in expected {
            assert_eq!(op as u8, value, "{op:?}");
            assert_eq!(PorterDuff::from_byte(value), op);
            assert_eq!(encode_porter_duff(op), [b'O', value]);
        }
        assert_eq!(PorterDuff::from_byte(12), SoverD);
    }

    #[test]
    fn load_and_compressed_load_prefixes() {
        let y = encode_load(3, Rectangle::from_coords(0, 0, 2, 1), &[1, 2, 3, 4, 5, 6, 7, 8], 4)
            .unwrap();
        assert_eq!(y.len(), 29);
        assert_eq!(y[0], b'y');
        assert_eq!(&y[21..], &[1, 2, 3, 4, 5, 6, 7, 8]);
        assert_eq!(
            encode_load(3, Rectangle::from_coords(0, 0, 2, 1), &[0; 7], 4),
            Err(WireError::InvalidPixelLength { expected: 8, actual: 7 })
        );
        let big =
            encode_load_compressed(4, Rectangle::from_coords(0, 0, 2, 2), &[0xAA, 0xBB]).unwrap();
        assert_eq!(big.len(), 23);
        assert_eq!(big[0], b'Y');
    }

    #[test]
    fn ellipse_glyph_named_and_string_layouts() {
        let e = encode_ellipse(false, 0, 10, Point::new(5, 6), 7, 8, 2, Point::new(0, 0), 0xFF, 0);
        assert_eq!(e.len(), 45);
        assert_eq!(e[0], b'e');
        assert_eq!(e[1 + 4 + 4 + 8 + 4 + 4], 2);

        let l = encode_load_glyph(
            10,
            11,
            0x1234,
            Rectangle::from_coords(0, 0, 8, 16),
            Point::new(1, 2),
            -3,
            8,
        );
        assert_eq!(l.len(), 37);
        assert_eq!(&l[9..11], &0x1234u16.to_le_bytes());
        assert_eq!(l[35], (-3i8) as u8);

        assert_eq!(encode_named_attach(1, "screen").unwrap(), b"n\x01\0\0\0\x06screen");
        assert_eq!(encode_named_define(1, true, "win").unwrap(), b"N\x01\0\0\0\x01\x03win");

        let s = encode_string(
            0,
            10,
            12,
            Point::new(1, 2),
            Rectangle::from_coords(0, 0, 9, 9),
            Point::new(0, 0),
            &[5, 6],
        )
        .unwrap();
        assert_eq!(s.len(), 51);
        assert_eq!(u16::from_le_bytes(s[45..47].try_into().unwrap()), 2);
        assert_eq!(&s[47..], &[5, 0, 6, 0]);
    }

    #[test]
    fn ctl_round_trip_is_144_bytes() {
        let ctl = DrawCtl {
            client_id: 3,
            image_id: 0,
            channel: RGBA32,
            replicated: false,
            rect: Rectangle::from_coords(0, 0, 320, 200),
            clipr: Rectangle::from_coords(0, 0, 320, 200),
        };
        let bytes = encode_ctl(&ctl).unwrap();
        assert_eq!(bytes.len(), 144);
        assert_eq!(parse_ctl(&bytes).unwrap(), ctl);
        assert_eq!(parse_new_ctl(&bytes).unwrap(), ctl);

        let classic = b"3 0 r8g8b8a8 0 0 0 320 200 0 0 320 200\n";
        assert_eq!(parse_new_ctl(classic).unwrap(), ctl);

        let mut bad = bytes;
        bad[0] = b'x';
        assert!(parse_ctl(&bad).is_err());
        let grey = DrawCtl { channel: GREY8, ..ctl };
        assert_eq!(parse_ctl(&encode_ctl(&grey).unwrap()).unwrap().channel, GREY8);
    }
}
