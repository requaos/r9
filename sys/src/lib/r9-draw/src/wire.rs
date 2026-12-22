//! Exact Plan 9 `draw(3)` binary opcode encoders and the fixed-width
//! `/dev/draw/new` + `ctl` parser.
//!
//! The layouts for `'b'`, `'c'`, `'d'`, `'D'`, `'f'`, `'o'`, `'O'`, `'v'`
//! and `'y'` follow Plan 9 `draw(3)` byte for byte: `'d'` is the 45-byte
//! two-point draw and `'D'` the 2-byte debug toggle.  The libdraw-only
//! messages (`L p P e E i l s x A F S t`) follow Harvey libdraw (line.c,
//! poly.c, ellipse.c, font.c, string.c, window.c) as devdraw.c parses them.

use std::fmt;

use crate::color::Channel;
use crate::geom::{Point, Rectangle};

/// Opcode bytes.
pub mod op {
    pub const ALLOC: u8 = b'b';
    pub const CLIP: u8 = b'c';
    pub const DRAW: u8 = b'd';
    pub const DEBUG: u8 = b'D';
    pub const ELLIPSE: u8 = b'e';
    pub const ELLIPSE_FILLED: u8 = b'E';
    pub const FREE: u8 = b'f';
    pub const LOAD: u8 = b'l';
    pub const NAMED_ATTACH: u8 = b'n';
    pub const NAMED_DEFINE: u8 = b'N';
    pub const ORIGIN: u8 = b'o';
    pub const PORTER_DUFF: u8 = b'O';
    pub const STRING: u8 = b's';
    pub const STRING_BG: u8 = b'x';
    pub const LINE: u8 = b'L';
    pub const POLY: u8 = b'p';
    pub const POLY_FILLED: u8 = b'P';
    pub const INIT_FONT: u8 = b'i';
    pub const LOAD_CHAR: u8 = b'l';
    pub const ALLOC_SCREEN: u8 = b'A';
    pub const FREE_SCREEN: u8 = b'F';
    pub const PUBLIC_SCREEN: u8 = b'S';
    pub const TOP_WINDOWS: u8 = b't';
    pub const FLUSH: u8 = b'v';
    pub const UNLOAD_PIXELS: u8 = b'r';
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
/// devdraw reads only the low 16 bits of `screenid` (`BGSHORT`, devdraw.c 1474), so ids
/// above `u16::MAX` alias; libdraw's screen ids count up from 1.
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

/// Encode `'d'` (45 bytes): `dstid[4] srcid[4] maskid[4] R[16] sp[8] mp[8]`.
/// libdraw `draw()` passes the same point for `sp` and `mp`.
pub fn encode_draw(dst: u32, src: u32, mask: u32, r: Rectangle, sp: Point, mp: Point) -> Vec<u8> {
    let mut out = Vec::with_capacity(45);
    out.push(op::DRAW);
    out.extend_from_slice(&dst.to_le_bytes());
    out.extend_from_slice(&src.to_le_bytes());
    out.extend_from_slice(&mask.to_le_bytes());
    push_rect(&mut out, r);
    push_point(&mut out, sp);
    push_point(&mut out, mp);
    debug_assert_eq!(out.len(), 45);
    out
}

/// Encode `'D'` (2 bytes): set the server's debug flag.
pub const fn encode_debug(on: bool) -> [u8; 2] {
    [op::DEBUG, on as u8]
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

/// Encode `'r'` (21 bytes): request raw pixels of rectangle `r` from image `id`.
pub fn encode_unload(id: u32, r: Rectangle) -> [u8; 21] {
    let mut out = Vec::with_capacity(21);
    out.push(op::UNLOAD_PIXELS);
    out.extend_from_slice(&id.to_le_bytes());
    push_rect(&mut out, r);
    out.try_into().expect("21-byte unload message")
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

/// draw.h line ends: `end0`/`end1` of [`encode_line`] and [`encode_poly`].
pub const END_SQUARE: i32 = 0;
pub const END_DISC: i32 = 1;
pub const END_ARROW: i32 = 2;

/// draw.h `ARROW(a, b, c)`: an arrowhead `a` long, `b` to the barbs, `c` wide.
pub const fn arrow(a: i32, b: i32, c: i32) -> i32 {
    END_ARROW | (a << 5) | (b << 14) | (c << 23)
}

/// draw.h window refresh methods, the `refresh` byte of a screen-backed `'b'`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
#[repr(u8)]
pub enum Refresh {
    Backup = 0,
    None = 1,
    Mesg = 2,
}

/// Encode a window `'b'` (51 bytes) on screen `screen_id` (libdraw `_allocwindow`).
/// As for [`encode_alloc`], only the low 16 bits of `screen_id` reach devdraw.
#[allow(clippy::too_many_arguments)]
pub fn encode_alloc_window(
    id: u32,
    screen_id: u32,
    refresh: Refresh,
    channel: Channel,
    rect: Rectangle,
    clipr: Rectangle,
    color: u32,
) -> Vec<u8> {
    let mut out = encode_alloc(id, screen_id, channel, false, rect, clipr, color);
    out[9] = refresh as u8;
    out
}

/// Encode `'L'` (45 bytes): `dstid p0 p1 end0 end1 radius srcid sp` (libdraw line.c).
#[allow(clippy::too_many_arguments)]
pub fn encode_line(
    dst: u32,
    p0: Point,
    p1: Point,
    end0: i32,
    end1: i32,
    radius: i32,
    src: u32,
    sp: Point,
) -> Vec<u8> {
    let mut out = Vec::with_capacity(45);
    out.push(op::LINE);
    out.extend_from_slice(&dst.to_le_bytes());
    push_point(&mut out, p0);
    push_point(&mut out, p1);
    for v in [end0, end1, radius] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&src.to_le_bytes());
    push_point(&mut out, sp);
    debug_assert_eq!(out.len(), 45);
    out
}

/// libdraw poly.c `addcoord`: a 7-bit signed delta, else a 3-byte value.
fn push_coord(out: &mut Vec<u8>, old: i32, new: i32) -> Result<(), WireError> {
    if !(-(1 << 22)..1 << 22).contains(&new) {
        return Err(WireError::ValueOutOfRange);
    }
    let dx = new.wrapping_sub(old);
    if (dx.wrapping_add(0x40) as u32) <= 0x7F {
        out.push((dx & 0x7F) as u8);
    } else {
        out.push(0x80 | (new & 0x7F) as u8);
        out.push((new >> 7) as u8);
        out.push((new >> 15) as u8);
    }
    Ok(())
}

/// Encode `'p'` (open polygon) or `'P'` (filled; `end0` is the winding
/// rule, `end1` and `radius` 0): `dstid n[2] end0 end1 radius srcid sp`
/// then the points as `drawcoord` deltas (libdraw poly.c `dopoly`).
#[allow(clippy::too_many_arguments)]
pub fn encode_poly(
    filled: bool,
    dst: u32,
    points: &[Point],
    end0: i32,
    end1: i32,
    radius: i32,
    src: u32,
    sp: Point,
) -> Result<Vec<u8>, WireError> {
    if points.is_empty() || points.len() - 1 > u16::MAX as usize {
        return Err(WireError::ValueOutOfRange);
    }
    let mut out = Vec::with_capacity(31 + points.len() * 6);
    out.push(if filled { op::POLY_FILLED } else { op::POLY });
    out.extend_from_slice(&dst.to_le_bytes());
    out.extend_from_slice(&((points.len() - 1) as u16).to_le_bytes());
    for v in [end0, end1, radius] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&src.to_le_bytes());
    push_point(&mut out, sp);
    let (mut ox, mut oy) = (0, 0);
    for p in points {
        push_coord(&mut out, ox, p.x)?;
        push_coord(&mut out, oy, p.y)?;
        (ox, oy) = (p.x, p.y);
    }
    Ok(out)
}

/// libdraw `fillpoly`: `wind` is ~0 (non-zero) or 1 (odd-even).
pub fn encode_fill_poly(
    dst: u32,
    points: &[Point],
    wind: i32,
    src: u32,
    sp: Point,
) -> Result<Vec<u8>, WireError> {
    encode_poly(true, dst, points, wind, 0, 0, src, sp)
}

/// Encode an arc as libdraw `arc`/`fillarc`: [`encode_ellipse`] with bit 31
/// of `alpha` set; angles are degrees counter-clockwise from +x.
#[allow(clippy::too_many_arguments)]
pub fn encode_arc(
    filled: bool,
    dst: u32,
    src: u32,
    center: Point,
    a: i32,
    b: i32,
    thick: i32,
    sp: Point,
    alpha: i32,
    phi: i32,
) -> Vec<u8> {
    let alpha = alpha as u32 | 1 << 31;
    encode_ellipse(filled, dst, src, center, a, b, thick, sp, alpha, phi as u32)
}

/// Encode `'i'` (10 bytes): make image `id` a font cache of `nchars` glyphs.
pub fn encode_init_font(id: u32, nchars: u32, ascent: u8) -> Vec<u8> {
    let mut out = Vec::with_capacity(10);
    out.push(op::INIT_FONT);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&nchars.to_le_bytes());
    out.push(ascent);
    out
}

/// Encode `'x'` (59 + 2n): [`encode_string`] over a background painted
/// from `bg` at `bgp` (libdraw string.c `_string` with `bg`).
#[allow(clippy::too_many_arguments)]
pub fn encode_string_bg(
    dst: u32,
    src: u32,
    font: u32,
    p: Point,
    clipr: Rectangle,
    sp: Point,
    indices: &[u16],
    bg: u32,
    bgp: Point,
) -> Result<Vec<u8>, WireError> {
    let s = encode_string(dst, src, font, p, clipr, sp, indices)?;
    let mut out = Vec::with_capacity(s.len() + 12);
    out.extend_from_slice(&s[..47]);
    out[0] = op::STRING_BG;
    out.extend_from_slice(&bg.to_le_bytes());
    push_point(&mut out, bgp);
    out.extend_from_slice(&s[47..]);
    Ok(out)
}

/// Encode `'A'` (14 bytes): allocate screen `id` on `image`, filled from `fill`.
pub fn encode_alloc_screen(id: u32, image: u32, fill: u32, public: bool) -> Vec<u8> {
    let mut out = Vec::with_capacity(14);
    out.push(op::ALLOC_SCREEN);
    for v in [id, image, fill] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.push(u8::from(public));
    out
}

/// Encode `'F'` (5 bytes): free screen `id`.
pub fn encode_free_screen(id: u32) -> Vec<u8> {
    let mut out = Vec::with_capacity(5);
    out.push(op::FREE_SCREEN);
    out.extend_from_slice(&id.to_le_bytes());
    out
}

/// Encode `'S'` (9 bytes): use public screen `id`, whose image has `channel`.
pub fn encode_public_screen(id: u32, channel: Channel) -> Vec<u8> {
    let mut out = Vec::with_capacity(9);
    out.push(op::PUBLIC_SCREEN);
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&channel.0.to_le_bytes());
    out
}

/// Encode `'t'` (4 + 4n): raise (`top`) or lower windows, first id first.
pub fn encode_top_windows(top: bool, ids: &[u32]) -> Result<Vec<u8>, WireError> {
    if ids.len() > u16::MAX as usize {
        return Err(WireError::ValueOutOfRange);
    }
    let mut out = Vec::with_capacity(4 + 4 * ids.len());
    out.push(op::TOP_WINDOWS);
    out.push(u8::from(top));
    out.extend_from_slice(&(ids.len() as u16).to_le_bytes());
    for id in ids {
        out.extend_from_slice(&id.to_le_bytes());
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
    use crate::geom::ZP;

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

    // Harvey devdraw.c 1579 (`'d'`, fmt "LLLRPP"): m = 1+4+4+4+4*4+2*4+2*4.
    fn harvey_draw(
        dst: u32,
        src: u32,
        mask: u32,
        r: [i32; 4],
        p: [i32; 2],
        q: [i32; 2],
    ) -> Vec<u8> {
        let mut a = vec![0u8; 45];
        a[0] = b'd';
        a[1..5].copy_from_slice(&dst.to_le_bytes());
        a[5..9].copy_from_slice(&src.to_le_bytes());
        a[9..13].copy_from_slice(&mask.to_le_bytes());
        for (i, v) in r.iter().chain(p.iter()).chain(q.iter()).enumerate() {
            a[13 + 4 * i..17 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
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
            harvey_alloc(
                10,
                3,
                0x0818_2848,
                true,
                [1, 2, 30, 40],
                [-100, -200, 300, 400],
                0xFF00_00FF
            )
        );
        assert_eq!(u32::from_le_bytes(p[10..14].try_into().unwrap()), 0x0818_2848);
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

        let d = encode_draw(
            0,
            10,
            11,
            Rectangle::from_coords(20, 30, 24, 34),
            Point::new(1, 2),
            Point::new(3, 4),
        );
        assert_eq!(d, harvey_draw(0, 10, 11, [20, 30, 24, 34], [1, 2], [3, 4]));
        assert_eq!(d.len(), 45);
        assert_eq!(encode_debug(true), [b'D', 1]);
        assert_eq!(encode_debug(false), [b'D', 0]);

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

    /// An opcode byte then little-endian words, as libdraw's `BPLONG`s lay them.
    fn harvey_words(op: u8, words: &[i32]) -> Vec<u8> {
        let mut a = vec![op];
        for w in words {
            a.extend_from_slice(&w.to_le_bytes());
        }
        a
    }

    #[test]
    fn line_matches_libdraw_lineop() {
        // line.c: a+1 dst, a+5 p0, a+13 p1, a+21 end0, a+25 end1, a+29 radius, a+33 src, a+37 sp.
        let l = encode_line(
            7,
            Point::new(1, -2),
            Point::new(300, 40),
            END_DISC,
            arrow(12, 14, 4),
            3,
            9,
            Point::new(-5, 6),
        );
        let want = harvey_words(b'L', &[7, 1, -2, 300, 40, 1, 33784194, 3, 9, -5, 6]);
        assert_eq!(l, want);
        assert_eq!(l.len(), 45);
        assert_eq!(arrow(12, 14, 4), 2 | (12 << 5) | (14 << 14) | (4 << 23));
    }

    #[test]
    fn poly_matches_libdraw_dopoly_and_addcoord() {
        let pts =
            [Point::new(5, 5), Point::new(50, 10), Point::new(-200, 10), Point::new(-200, 70)];
        let p = encode_poly(false, 3, &pts, END_SQUARE, END_ARROW, 2, 4, Point::new(1, 2)).unwrap();
        // dopoly: a+1 dst, BPSHORT a+5 np-1, a+7 end0, a+11 end1, a+15 radius, a+19 src, a+23 sp.
        let mut want = harvey_words(b'p', &[3]);
        want.extend_from_slice(&3u16.to_le_bytes());
        for w in [0i32, 2, 2, 4, 1, 2] {
            want.extend_from_slice(&w.to_le_bytes());
        }
        // addcoord: 7-bit deltas, else 0x80|x&0x7F, x>>7, x>>15.
        want.extend_from_slice(&[0x05, 0x05, 0x2D, 0x05, 0xB8, 0xFE, 0xFF, 0x00, 0x00, 0x3C]);
        assert_eq!(p, want);
        assert_eq!(p.len(), 31 + 10);

        let f = encode_fill_poly(3, &pts[..2], !0, 4, Point::new(1, 2)).unwrap();
        assert_eq!(f[0], b'P');
        assert_eq!(&f[7..19], &[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(u16::from_le_bytes([f[5], f[6]]), 1);
        assert_eq!(
            encode_poly(false, 1, &[Point::new(1 << 22, 0)], 0, 0, 0, 1, ZP),
            Err(WireError::ValueOutOfRange)
        );
        assert_eq!(encode_fill_poly(1, &[], 1, 1, ZP), Err(WireError::ValueOutOfRange));
        // Deltas of -64 and 63 take one byte; +64 takes the 3-byte form.
        let edge =
            encode_poly(false, 1, &[Point::new(-64, 63), Point::new(0, 127)], 0, 0, 0, 1, ZP)
                .unwrap();
        assert_eq!(&edge[31..], &[0x40, 0x3F, 0x80, 0, 0, 0x80 | 127, 0, 0]);
    }

    #[test]
    fn arc_sets_alpha_bit_31_like_libdraw_arc() {
        let e = encode_arc(true, 1, 2, Point::new(10, 20), 5, 6, 0, ZP, 30, 90);
        assert_eq!(e[0], b'E');
        assert_eq!(u32::from_le_bytes(e[37..41].try_into().unwrap()), 30 | 1 << 31);
        assert_eq!(i32::from_le_bytes(e[41..45].try_into().unwrap()), 90);
        let neg = encode_arc(false, 1, 2, ZP, 5, 6, 1, ZP, -30, -45);
        assert_eq!(u32::from_le_bytes(neg[37..41].try_into().unwrap()), (-30i32) as u32);
    }

    #[test]
    fn font_messages_match_libdraw_font_c_and_string_c() {
        // font.c: 'i' a+1 id, a+5 ncache, a[9] ascent.
        assert_eq!(encode_init_font(12, 256, 11), {
            let mut a = harvey_words(b'i', &[12, 256]);
            a.push(11);
            a
        });
        // font.c loadchar: a+1 cache, a+5 bits, BPSHORT a+9 index, a+11 R, a+27 P, a[35] left, a[36] width.
        let l = encode_load_glyph(
            12,
            13,
            65,
            Rectangle::from_coords(56, 0, 63, 13),
            Point::new(8, 2),
            -1,
            7,
        );
        let mut want = harvey_words(b'l', &[12, 13]);
        want.extend_from_slice(&65u16.to_le_bytes());
        for w in [56i32, 0, 63, 13, 8, 2] {
            want.extend_from_slice(&w.to_le_bytes());
        }
        want.extend_from_slice(&[0xFF, 7]);
        assert_eq!(l, want);
        // string.c _string: b+47 bg id, b+51 bgp, then the indices.
        let clip = Rectangle::from_coords(0, 0, 100, 50);
        let x = encode_string_bg(
            1,
            2,
            12,
            Point::new(3, 4),
            clip,
            Point::new(5, 6),
            &[7, 8],
            9,
            Point::new(10, 11),
        )
        .unwrap();
        let mut want = harvey_words(b'x', &[1, 2, 12, 3, 4, 0, 0, 100, 50, 5, 6]);
        want.extend_from_slice(&2u16.to_le_bytes());
        for w in [9i32, 10, 11] {
            want.extend_from_slice(&w.to_le_bytes());
        }
        want.extend_from_slice(&[7, 0, 8, 0]);
        assert_eq!(x, want);
        assert_eq!(x.len(), 59 + 4);
    }

    #[test]
    fn screen_and_window_messages_match_libdraw_window_c() {
        // window.c allocscreen: a+1 id, a+5 image, a+9 fill, a[13] public.
        assert_eq!(encode_alloc_screen(5, 6, 7, true), {
            let mut a = harvey_words(b'A', &[5, 6, 7]);
            a.push(1);
            a
        });
        assert_eq!(encode_free_screen(5), harvey_words(b'F', &[5]));
        assert_eq!(encode_public_screen(5, RGBA32), harvey_words(b'S', &[5, 0x0818_2848]));
        // window.c topbottom: b[1] top, BPSHORT b+2 n, b+4+4i ids.
        let t = encode_top_windows(true, &[3, 4]).unwrap();
        assert_eq!(t, [b't', 1, 2, 0, 3, 0, 0, 0, 4, 0, 0, 0]);
        assert_eq!(encode_top_windows(false, &[]).unwrap(), [b't', 0, 0, 0]);
        let w = encode_alloc_window(
            9,
            5,
            Refresh::Mesg,
            RGBA32,
            Rectangle::from_coords(10, 10, 50, 40),
            Rectangle::from_coords(10, 10, 50, 40),
            0xFFFF_FFFF,
        );
        assert_eq!(
            w,
            harvey_alloc(9, 5, 0x0818_2848, false, [10, 10, 50, 40], [10, 10, 50, 40], 0xFFFF_FFFF)
                .into_iter()
                .enumerate()
                .map(|(i, b)| if i == 9 { 2 } else { b })
                .collect::<Vec<u8>>()
        );
        assert_eq!((Refresh::Backup as u8, Refresh::None as u8, Refresh::Mesg as u8), (0, 1, 2));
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
