//! devdraw — the kernel-side `#i` (`/dev/draw`) core. The root serves
//! `new`, `mouse` and `<id>/{ctl,data,colormap,refresh}`. Rio serves
//! `/dev/winname` for named images. Opening `new` allocates a client with
//! its own `Framebuffer2D` and returns that client's exclusive `ctl`, as in
//! draw(3): the 144-byte info read, 4-byte image-id writes and r9's text
//! verbs.  `data` carries the Plan 9 binary opcode stream
//! (`b c d D e E f i l L n N o O p P r s v x y Y`) and reads back an `r` result; `refresh`
//! blocks for 20-byte `id rect` records; `colormap` is 256 text lines.
//!
//! Every image carries `gpu_res_id: Option<u32>`.  When a `'d'` that
//! reduces to a copy (opaque mask, non-replicated source, S or an opaque
//! SoverD) has a source with a host resource and a [`HostBlit`] hook is
//! installed, the core hands the copy to the hook — live, the readback
//! that takes the source's rows out of its blob, into the scanout as well
//! when the destination is the scanout's resource — and puts the rows it
//! returns into the destination image, as a load would: a window's image
//! then carries them for its owner's composite, and the scanout mirrors
//! the image.  Otherwise the draw runs through the pure-safe software
//! port of libmemdraw `memimagedraw` in this file.  `bind_gpu_resource`
//! is the `/dev/wsys/<id>/wctl` / `ctl` binding seam.
//!
//! Layouts follow draw(3): 51-byte `'b'`, 45-byte two-point `'d'` and the
//! 2-byte `'D'` debug toggle.
//! Channels are Plan 9 descriptors and `y`/`Y` pixels use Plan 9 memory
//! order (see [`PixelFormat`]); stored pixels are `0xRRGGBBAA` words.

#![forbid(unsafe_code)]
#![allow(clippy::duplicated_attributes)]

extern crate alloc;

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::Result;
use crate::dat::{Chan, OMASK, ORDWR, OREAD, OWRITE, Qid};
use crate::mcslock::{IrqSpinLock, Lock, LockNode};
use crate::qlock::QLock;
use crate::smp::LockRank;

/// The device-table index this core takes in namec's `#i` arm.
pub use crate::dat::DEV_DRAW;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

/// Harvey libmemdraw line, polygon, ellipse and arc geometry; the same
/// file as the r9term oracle's `memgeom.rs`, whose API the kernel only
/// partly uses.
#[allow(dead_code)]
mod memgeom;
mod store;
use store::{ImageHandle, ImageStore};

const QTDIR: u8 = 0x80;
const QTFILE: u8 = 0x00;

pub const NODE_ROOT: u8 = 0x00;
pub const NODE_NEW: u8 = 0x01;
pub const NODE_CLIENTDIR: u8 = 0x02;
pub const NODE_CTL: u8 = 0x03;
pub const NODE_DATA: u8 = 0x04;
pub const NODE_COLORMAP: u8 = 0x05;
pub const NODE_REFRESH: u8 = 0x06;
pub const NODE_MOUSE: u8 = 0x07;
pub const NODE_MOUSEX: u8 = 0x08;

/// The qid packing shared with the other synthetic devices.
pub const fn qid_path(client_id: u32, node_type: u8) -> u64 {
    (((client_id & 0x00FF_FFFF) as u64) << 8) | ((node_type as u64) & 0xFF)
}

pub const fn qid_client(path: u64) -> u32 {
    ((path >> 8) & 0x00FF_FFFF) as u32
}

pub const fn qid_node(path: u64) -> u8 {
    (path & 0xFF) as u8
}

/// `<id>/damage`: a composite owner's coalesced child damage, read-only.
pub const NODE_DAMAGE: u8 = 0x09;
const MAX_DAMAGE: usize = 32;

/// The `ctl` info read: 12 fields of 12 bytes (Harvey devdraw.c 1197).
pub const CTL_RECORD: usize = 12 * 12;
/// One `refresh` record: `id r.min r.max` as five LE words (devdraw.c 1247).
pub const REFRESH_RECORD: usize = 5 * 4;
/// One `colormap` line: `"%11d %11lud %11lud %11lud\n"` (devdraw.c 1214).
pub const COLORMAP_LINE: usize = 4 * 12;
/// Clients with a blocked `refresh` reader and records to give it; the
/// tick's display-event test reads this without the DRAW lock.
static REFRESH_WAKE: AtomicUsize = AtomicUsize::new(0);

/// draw.h's twelve compositing operators.
pub const OP_CLEAR: u8 = 0;
pub const OP_DOUTS: u8 = 1;
pub const OP_SOUTD: u8 = 2;
pub const OP_DXORS: u8 = 3;
pub const OP_DINS: u8 = 4;
pub const OP_D: u8 = 5;
pub const OP_DATOPS: u8 = 6;
pub const OP_DOVERS: u8 = 7;
pub const OP_SIND: u8 = 8;
pub const OP_SATOPD: u8 = 9;
pub const OP_S: u8 = 10;
pub const OP_SOVERD: u8 = 11;

/// The largest image this core will allocate (64 MiB of RGBA words).
pub const MAX_IMAGE_PIXELS: usize = 16 * 1024 * 1024;
pub const MAX_IMAGE_DIM: i32 = 16384;
pub const MAX_CLIENTS: usize = 64;

/// A point in image coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Point {
    pub x: i32,
    pub y: i32,
}

impl Point {
    pub const fn new(x: i32, y: i32) -> Self {
        Self { x, y }
    }
}

/// An axis-aligned rectangle.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect {
    pub min: Point,
    pub max: Point,
}

impl Rect {
    pub const fn new(min: Point, max: Point) -> Self {
        Self { min, max }
    }

    pub const fn from_coords(min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> Self {
        Self { min: Point::new(min_x, min_y), max: Point::new(max_x, max_y) }
    }

    pub const fn dx(&self) -> i32 {
        self.max.x.saturating_sub(self.min.x)
    }

    pub const fn dy(&self) -> i32 {
        self.max.y.saturating_sub(self.min.y)
    }

    fn width_usize(&self) -> usize {
        (i64::from(self.max.x) - i64::from(self.min.x)).max(0) as usize
    }

    fn height_usize(&self) -> usize {
        (i64::from(self.max.y) - i64::from(self.min.y)).max(0) as usize
    }

    pub const fn is_empty(&self) -> bool {
        self.min.x >= self.max.x || self.min.y >= self.max.y
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.min.x && x < self.max.x && y >= self.min.y && y < self.max.y
    }

    pub fn intersect(&self, other: Rect) -> Option<Rect> {
        let min_x = self.min.x.max(other.min.x);
        let min_y = self.min.y.max(other.min.y);
        let max_x = self.max.x.min(other.max.x);
        let max_y = self.max.y.min(other.max.y);
        (min_x < max_x && min_y < max_y).then(|| Rect::from_coords(min_x, min_y, max_x, max_y))
    }

    pub fn translated(&self, dx: i32, dy: i32) -> Rect {
        Rect::from_coords(
            self.min.x.saturating_add(dx),
            self.min.y.saturating_add(dy),
            self.max.x.saturating_add(dx),
            self.max.y.saturating_add(dy),
        )
    }
}

/// Plan 9 channel types (draw.h `CRed`..`CIgnore`).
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

/// Plan 9 channel descriptors, `__DC(type, nbits)` packed as in draw.h.
pub const CHAN_GREY1: u32 = dc(CGREY, 1);
pub const CHAN_GREY2: u32 = dc(CGREY, 2);
pub const CHAN_GREY4: u32 = dc(CGREY, 4);
pub const CHAN_GREY8: u32 = dc(CGREY, 8);
pub const CHAN_CMAP8: u32 = dc(CMAP, 8);
pub const CHAN_RGB15: u32 =
    dc(CIGNORE, 1) << 24 | dc(CRED, 5) << 16 | dc(CGREEN, 5) << 8 | dc(CBLUE, 5);
pub const CHAN_RGB16: u32 = dc(CRED, 5) << 16 | dc(CGREEN, 6) << 8 | dc(CBLUE, 5);
pub const CHAN_RGB24: u32 = dc(CRED, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CBLUE, 8);
pub const CHAN_BGR24: u32 = dc(CBLUE, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CRED, 8);
pub const CHAN_RGBA32: u32 =
    dc(CRED, 8) << 24 | dc(CGREEN, 8) << 16 | dc(CBLUE, 8) << 8 | dc(CALPHA, 8);
pub const CHAN_ARGB32: u32 =
    dc(CALPHA, 8) << 24 | dc(CRED, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CBLUE, 8);
pub const CHAN_XRGB32: u32 =
    dc(CIGNORE, 8) << 24 | dc(CRED, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CBLUE, 8);
pub const CHAN_ABGR32: u32 =
    dc(CALPHA, 8) << 24 | dc(CBLUE, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CRED, 8);
pub const CHAN_XBGR32: u32 =
    dc(CIGNORE, 8) << 24 | dc(CBLUE, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CRED, 8);

/// libdraw `chantodepth`: the bits per pixel, or `None` for a malformed descriptor.
pub fn chan_depth(chan: u32) -> Option<u32> {
    let mut depth = 0;
    let mut c = chan;
    while c != 0 {
        let (t, n) = ((c >> 4) & 15, c & 15);
        if t >= NCHAN || n == 0 || n > 8 {
            return None;
        }
        depth += n;
        c >>= 8;
    }
    let ok = depth != 0 && !(depth > 8 && depth % 8 != 0) && !(depth < 8 && 8 % depth != 0);
    ok.then_some(depth)
}

/// libdraw `chantostr`: `"r8g8b8a8"` for RGBA32, most significant channel first.
pub fn chan_to_str(chan: u32) -> Option<String> {
    chan_depth(chan)?;
    let mut out = String::new();
    for shift in [24u32, 16, 8, 0] {
        let c = (chan >> shift) & 0xFF;
        if c != 0 {
            out.push(CHAN_NAMES[((c >> 4) & 15) as usize] as char);
            out.push((b'0' + (c & 15) as u8) as char);
        }
    }
    Some(out)
}

/// libdraw `bytesperline`: the bytes one row of `r` occupies at `depth`.
pub fn bytes_per_line(r: Rect, depth: u32) -> usize {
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
const fn rgb2k(r: u32, g: u32, b: u32) -> u32 {
    (156763 * r + 307758 * g + 59769 * b) >> 19
}

/// A validated channel descriptor.  Pixels are packed most significant
/// channel first into a `depth`-bit word stored little-endian, so
/// `r8g8b8a8` is the byte sequence A,B,G,R; depths below 8 put the
/// leftmost pixel in the high bits of each byte.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PixelFormat {
    chan: u32,
    depth: u32,
}

impl PixelFormat {
    pub const RGBA32: PixelFormat = PixelFormat { chan: CHAN_RGBA32, depth: 32 };

    /// A `chantodepth`-valid descriptor that also names each channel type
    /// at most once and has all of r, g, b or none.  That refuses only
    /// degenerate forms, among them the retired r9 shorthands 0x4444
    /// ("a4a4"), 0x0444 ("r4a4") and 0x0008 ("r8").
    pub fn from_chan(chan: u32) -> Option<Self> {
        let depth = chan_depth(chan)?;
        let mut seen = 0u32;
        for shift in [24u32, 16, 8, 0] {
            let c = (chan >> shift) & 0xFF;
            if c != 0 {
                let bit = 1 << ((c >> 4) & 15);
                if seen & bit != 0 {
                    return None;
                }
                seen |= bit;
            }
        }
        let rgb = seen & 0b111;
        (rgb == 0 || rgb == 0b111).then_some(Self { chan, depth })
    }

    pub const fn chan(self) -> u32 {
        self.chan
    }

    pub const fn depth(self) -> u32 {
        self.depth
    }

    fn has(self, t: u32) -> bool {
        [24u32, 16, 8, 0].iter().any(|&s| {
            let c = (self.chan >> s) & 0xFF;
            c != 0 && (c >> 4) & 15 == t
        })
    }

    /// libmemdraw `imgtorgba`: a packed pixel to `0xRRGGBBAA`.
    fn decode(self, val: u32, cmap: &[u8]) -> u32 {
        let (mut r, mut g, mut b, mut a) = (0xAAu32, 0xAAu32, 0xAAu32, 0xFFu32);
        let mut val = val;
        let mut c = self.chan;
        while c != 0 {
            let mut nb = c & 15;
            let ov = val & ((1u32 << nb) - 1);
            let mut v = ov;
            val >>= nb;
            while nb < 8 {
                v |= v << nb;
                nb *= 2;
            }
            v >>= nb - 8;
            match (c >> 4) & 15 {
                CRED => r = v,
                CGREEN => g = v,
                CBLUE => b = v,
                CALPHA => a = v,
                CGREY => (r, g, b) = (v, v, v),
                CMAP => {
                    let at = 3 * ov as usize;
                    if let Some(rgb) = cmap.get(at..at + 3) {
                        (r, g, b) = (rgb[0].into(), rgb[1].into(), rgb[2].into());
                    }
                }
                _ => {}
            }
            c >>= 8;
        }
        (r << 24) | (g << 16) | (b << 8) | a
    }

    /// libmemdraw `rgbatoimg`: `0xRRGGBBAA` to a packed pixel.
    fn encode(self, rgba: u32, cmap: &[u8]) -> u32 {
        let (r, g, b, a) = (rgba >> 24, (rgba >> 16) & 0xFF, (rgba >> 8) & 0xFF, rgba & 0xFF);
        let mut v = 0u32;
        let mut d = 0u32;
        let mut c = self.chan;
        while c != 0 {
            let nb = c & 15;
            let comp = match (c >> 4) & 15 {
                CRED => r,
                CGREEN => g,
                CBLUE => b,
                CALPHA => a,
                CGREY => rgb2k(r, g, b),
                CMAP => nearest_cmap(cmap, r, g, b),
                _ => 0,
            };
            v |= (comp >> (8 - nb)) << d;
            d += nb;
            c >>= 8;
        }
        v
    }

    /// Round-trip a color through this format, as storage would.
    fn normalize(self, rgba: u32, cmap: &[u8]) -> u32 {
        self.decode(self.encode(rgba, cmap), cmap)
    }

    /// The bytes of a `y` payload covering `r`.
    fn data_len(self, r: Rect) -> Option<usize> {
        bytes_per_line(r, self.depth).checked_mul(r.height_usize())
    }

    /// The packed pixel at column `x` of one `y` payload row of `r`.
    fn read_wire(self, row: &[u8], r: Rect, x: i32) -> u32 {
        let d = i64::from(self.depth);
        if d >= 8 {
            let bpp = (d / 8) as usize;
            let at = (i64::from(x) - i64::from(r.min.x)) as usize * bpp;
            let mut word = [0u8; 4];
            word[..bpp].copy_from_slice(&row[at..at + bpp]);
            return u32::from_le_bytes(word);
        }
        let bit = i64::from(x) * d - (i64::from(r.min.x) * d).div_euclid(8) * 8;
        let byte = row[(bit / 8) as usize];
        let shift = 8 - d - bit % 8;
        (u32::from(byte) >> shift) & ((1u32 << d) - 1)
    }
}

fn nearest_cmap(cmap: &[u8], r: u32, g: u32, b: u32) -> u32 {
    let mut best = (u32::MAX, 0u32);
    for (i, rgb) in cmap.chunks_exact(3).take(256).enumerate() {
        let dist = |c: u8, v: u32| (i64::from(c) - i64::from(v)).unsigned_abs() as u32;
        let e = dist(rgb[0], r).pow(2) + dist(rgb[1], g).pow(2) + dist(rgb[2], b).pow(2);
        if e < best.0 {
            best = (e, i as u32);
        }
    }
    best.1
}

pub fn format_from_chan(chan: u32) -> Option<PixelFormat> {
    PixelFormat::from_chan(chan)
}

/// A pure-safe 32-bit RGBA software framebuffer.  Pixels are
/// `0xRRGGBBAA`, the Plan 9 color word.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Framebuffer2D {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
}

impl Framebuffer2D {
    pub fn new(width: u32, height: u32, color: u32) -> Self {
        let len = (width as usize).saturating_mul(height as usize);
        Self { width, height, pixels: alloc::vec![color; len] }
    }

    pub const fn width(&self) -> u32 {
        self.width
    }

    pub const fn height(&self) -> u32 {
        self.height
    }

    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    pub fn pixel(&self, x: i32, y: i32) -> Option<u32> {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return None;
        }
        self.pixels.get(y as usize * self.width as usize + x as usize).copied()
    }

    pub fn put_pixel(&mut self, x: i32, y: i32, color: u32) -> bool {
        if x < 0 || y < 0 || x >= self.width as i32 || y >= self.height as i32 {
            return false;
        }
        if let Some(slot) = self.pixels.get_mut(y as usize * self.width as usize + x as usize) {
            *slot = color;
            return true;
        }
        false
    }

    pub fn fill_rect(&mut self, r: Rect, color: u32) {
        let area = Rect::from_coords(0, 0, self.width as i32, self.height as i32).intersect(r);
        let Some(area) = area else { return };
        for y in area.min.y..area.max.y {
            for x in area.min.x..area.max.x {
                self.put_pixel(x, y, color);
            }
        }
    }

    pub fn resize_preserve(&mut self, width: u32, height: u32, color: u32) {
        if self.width == width && self.height == height {
            return;
        }
        let mut pixels = alloc::vec![color; width as usize * height as usize];
        let copy_width = self.width.min(width) as usize;
        let copy_height = self.height.min(height) as usize;
        for y in 0..copy_height {
            let old = y * self.width as usize;
            let new = y * width as usize;
            pixels[new..new + copy_width].copy_from_slice(&self.pixels[old..old + copy_width]);
        }
        self.width = width;
        self.height = height;
        self.pixels = pixels;
    }

    fn scroll_up(&mut self, rows: u32, color: u32) {
        let rows = rows.min(self.height);
        let width = self.width as usize;
        let count = rows as usize * width;
        self.pixels.copy_within(count.., 0);
        let end = self.pixels.len();
        self.pixels[end - count..].fill(color);
    }
}

/// A refusal from the draw codec.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DrawError {
    Truncated,
    BadImage(u32),
    BadFormat,
    BadRect,
    BadPacket,
    Unsupported(u8),
    NameInUse,
    NoName,
    NoMem,
    ImageExists,
    NoScreen,
}

impl DrawError {
    pub const fn message(self) -> &'static str {
        match self {
            DrawError::Truncated => "devdraw: short draw message",
            DrawError::BadImage(_) => "devdraw: unknown id for draw image",
            DrawError::BadFormat => "devdraw: unknown image channel",
            DrawError::BadRect => "devdraw: bad rectangle",
            DrawError::BadPacket => "devdraw: bad draw packet",
            DrawError::Unsupported(_) => "devdraw: unsupported draw opcode",
            DrawError::NameInUse => "devdraw: image name in use",
            DrawError::NoName => "devdraw: no image with that name",
            DrawError::NoMem => "devdraw: image memory allocation failed",
            DrawError::ImageExists => "devdraw: image id in use",
            DrawError::NoScreen => "devdraw: unknown id for draw screen",
        }
    }
}

pub type DrawResult<T> = core::result::Result<T, DrawError>;

fn draw_err<T>(r: DrawResult<T>) -> Result<T> {
    r.map_err(DrawError::message)
}

/// The host-blit command sent to the hook: the clipped rectangle of the
/// source image, in its own coordinates, and the destination point.
/// `src_stride` is the source image's bytes to a row and `src_origin` its
/// top-left pixel: the image's pixels lie in its resource from offset 0,
/// a row at a time (four bytes to a pixel).  `dst_res` is the
/// destination's host resource when it has one — live, the scanout's —
/// and 0 when it has none.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BlitCmd {
    pub src_res: u32,
    pub dst_res: u32,
    pub src_rect: Rect,
    pub dst_point: Point,
    pub src_stride: u32,
    pub src_origin: Point,
}

/// The host copy seam.  A `blit` reads the command's rectangle out of
/// the source's blob into `rows` — `4 × width` bytes a row, `height`
/// rows, in the scanout's memory order — and, when the destination is
/// the scanout's resource, lays them into the scanout; the core puts the
/// rows into the destination image.
pub trait HostBlit {
    fn blit(&mut self, cmd: &BlitCmd, rows: &mut Vec<u8>) -> Result<()>;
    /// The size of the mapped blob `res`, when the host has one.
    fn blob_len(&self, res: u32) -> Option<u64>;
}

/// One image's geometry and host binding.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageMeta {
    pub id: u32,
    pub rect: Rect,
    pub clipr: Rect,
    pub repl: bool,
    pub origin: Point,
    pub chan: u32,
    pub format: PixelFormat,
    pub gpu_res_id: Option<u32>,
}

/// An off-screen image.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Image {
    pub id: u32,
    pub rect: Rect,
    pub clipr: Rect,
    pub repl: bool,
    pub origin: Point,
    pub chan: u32,
    pub format: PixelFormat,
    pub gpu_res_id: Option<u32>,
    pub pixels: Vec<u32>,
}

impl Image {
    fn meta(&self) -> ImageMeta {
        ImageMeta {
            id: self.id,
            rect: self.rect,
            clipr: self.clipr,
            repl: self.repl,
            origin: self.origin,
            chan: self.chan,
            format: self.format,
            gpu_res_id: self.gpu_res_id,
        }
    }

    fn index(&self, x: i32, y: i32) -> Option<usize> {
        if !self.rect.contains(x, y) {
            return None;
        }
        let w = self.rect.width_usize();
        let row = (i64::from(y) - i64::from(self.rect.min.y)) as usize;
        let col = (i64::from(x) - i64::from(self.rect.min.x)) as usize;
        row.checked_mul(w)?.checked_add(col)
    }

    pub fn pixel(&self, x: i32, y: i32) -> Option<u32> {
        self.pixels.get(self.index(x, y)?).copied()
    }
}

pub struct DrawClient {
    id: u32,
    refs: usize,
    fb: Arc<Framebuffer2D>,
    screen: ImageMeta,
    /// The client's ids (Harvey `DImage`) and their bodies in the device store.
    images: BTreeMap<u32, ClientImage>,
    next_image_id: u32,
    op: u8,
    pending: Vec<u8>,
    /// How far `packet_len` has framed an incomplete `p`/`P` at the front
    /// of `pending`: (byte offset, coordinates), so a trickled polygon is
    /// scanned once, not once per write.
    poly_scan: core::cell::Cell<(usize, usize)>,
    /// Rects written since the last `v`, with the image each was written to.
    dirty: Vec<(u32, Rect)>,
    /// Pending `refresh` records, one per image id (Harvey `drawrefresh`).
    refresh: Vec<(u32, Rect)>,
    refresh_waiters: usize,
    refresh_wake: bool,
    colormap: Vec<u8>,
    label: String,
    /// Local image ids attached via `b'n'` mapped to `(owner_client, owner_image)`.
    named_links: BTreeMap<u32, (u32, u32)>,
    /// Harvey `infoid`: the image the next `ctl` read reports, once; set by
    /// `'n'` and 4-byte `ctl` writes, the screen (0) at open.
    infoid: Option<u32>,
    /// Open `ctl` references; a second open is refused (Harvey `busy`).
    ctl_refs: usize,
    /// The last `'r'` result, read once from `data`.
    readdata: Option<Vec<u8>>,
    /// `composite on`: children write backing only and report damage here.
    composite: bool,
    damage: Vec<Rect>,
    damage_overflow: bool,
    damage_snap: Vec<u8>,
    damage_pos: usize,
}

impl DrawClient {
    fn new(id: u32, width: u32, height: u32, scanout_res: Option<u32>) -> Self {
        let rect = Rect::from_coords(0, 0, width as i32, height as i32);
        let mut colormap = Vec::with_capacity(768);
        for i in 0..256u32 {
            colormap.push(i as u8);
            colormap.push(i as u8);
            colormap.push(i as u8);
        }
        Self {
            id,
            refs: 1,
            fb: Arc::new(Framebuffer2D::new(width, height, 0x0000_00FF)),
            screen: ImageMeta {
                id: 0,
                rect,
                clipr: rect,
                repl: false,
                origin: Point::new(0, 0),
                chan: CHAN_RGBA32,
                format: PixelFormat::RGBA32,
                gpu_res_id: scanout_res,
            },
            images: BTreeMap::new(),
            next_image_id: 1,
            op: OP_SOVERD,
            pending: Vec::new(),
            poly_scan: core::cell::Cell::new((0, 0)),
            dirty: Vec::new(),
            refresh: Vec::new(),
            refresh_waiters: 0,
            refresh_wake: false,
            colormap,
            label: String::new(),
            named_links: BTreeMap::new(),
            infoid: Some(0),
            ctl_refs: 1,
            readdata: None,
            composite: false,
            damage: Vec::new(),
            damage_overflow: false,
            damage_snap: Vec::new(),
            damage_pos: 0,
        }
    }

    fn add_damage(&mut self, mut r: Rect) {
        if self.damage_overflow {
            return;
        }
        while let Some(i) = self.damage.iter().position(|d| {
            d.min.x <= r.max.x && r.min.x <= d.max.x && d.min.y <= r.max.y && r.min.y <= d.max.y
        }) {
            let d = self.damage.remove(i);
            r = Rect::from_coords(
                r.min.x.min(d.min.x),
                r.min.y.min(d.min.y),
                r.max.x.max(d.max.x),
                r.max.y.max(d.max.y),
            );
        }
        if self.damage.len() == MAX_DAMAGE {
            self.damage.clear();
            self.damage_overflow = true;
        } else {
            self.damage.push(r);
        }
    }

    fn clear_damage(&mut self) {
        self.damage.clear();
        self.damage_overflow = false;
        self.damage_snap.clear();
        self.damage_pos = 0;
    }

    /// Drain-snapshot reads: the cursor is internal, so offsets are ignored.
    fn read_damage(&mut self, buf: &mut [u8]) -> usize {
        if self.damage_snap.is_empty() {
            let rects = if core::mem::take(&mut self.damage_overflow) {
                alloc::vec![self.screen.rect]
            } else {
                core::mem::take(&mut self.damage)
            };
            for r in rects {
                self.damage_snap.extend_from_slice(&rect_bytes(r));
            }
        }
        let n = buf.len().min(self.damage_snap.len() - self.damage_pos);
        buf[..n].copy_from_slice(&self.damage_snap[self.damage_pos..self.damage_pos + n]);
        self.damage_pos += n;
        if self.damage_pos == self.damage_snap.len() {
            self.damage_snap.clear();
            self.damage_pos = 0;
        }
        n
    }

    pub fn framebuffer(&self) -> &Framebuffer2D {
        &self.fb
    }

    pub fn framebuffer_mut(&mut self) -> &mut Framebuffer2D {
        Arc::make_mut(&mut self.fb)
    }

    pub fn screen(&self) -> &ImageMeta {
        &self.screen
    }

    pub fn take_dirty(&mut self) -> Vec<Rect> {
        core::mem::take(&mut self.dirty).into_iter().map(|(_, r)| r).collect()
    }

    fn image_in<'a>(&self, store: &'a ImageStore, id: u32) -> Option<&'a Image> {
        store.get(self.images.get(&id)?.handle)
    }

    fn image_mut_in<'a>(&self, store: &'a mut ImageStore, id: u32) -> Option<&'a mut Image> {
        store.get_mut(self.images.get(&id)?.handle)
    }

    fn pixel_in(&self, store: &ImageStore, id: u32, x: i32, y: i32) -> Option<u32> {
        if id == 0 {
            return self.fb.pixel(x, y);
        }
        self.image_in(store, id)?.pixel(x, y)
    }

    /// Bind an image (or the screen, id 0) to a host resource.
    fn set_gpu_resource(
        &mut self,
        store: &mut ImageStore,
        image_id: u32,
        gpu_res_id: Option<u32>,
    ) -> DrawResult<()> {
        if image_id == 0 {
            self.screen.gpu_res_id = gpu_res_id;
            return Ok(());
        }
        let Some(image) = self.image_mut_in(store, image_id) else {
            return Err(DrawError::BadImage(image_id));
        };
        image.gpu_res_id = gpu_res_id;
        Ok(())
    }

    /// `id`'s geometry as this client names it.
    fn meta(&self, store: &ImageStore, id: u32) -> Option<ImageMeta> {
        if id == 0 {
            return Some(self.screen.clone());
        }
        self.image_in(store, id).map(|image| ImageMeta { id, ..image.meta() })
    }

    fn set_pixel(&mut self, store: &mut ImageStore, id: u32, x: i32, y: i32, color: u32) {
        if id == 0 {
            Arc::make_mut(&mut self.fb).put_pixel(x, y, color);
        } else if let Some(image) = self.image_mut_in(store, id)
            && let Some(index) = image.index(x, y)
            && let Some(slot) = image.pixels.get_mut(index)
        {
            *slot = color;
        }
    }

    /// An image's stored rectangle and row-major pixels (the screen for id 0).
    fn view<'a>(&'a self, store: &'a ImageStore, id: u32) -> Option<PixelView<'a>> {
        if id == 0 {
            let rect = Rect::from_coords(0, 0, self.fb.width as i32, self.fb.height as i32);
            return Some(PixelView { rect, pixels: &self.fb.pixels });
        }
        self.image_in(store, id).map(|image| PixelView { rect: image.rect, pixels: &image.pixels })
    }

    fn pixels_mut<'a>(
        &'a mut self,
        store: &'a mut ImageStore,
        id: u32,
    ) -> Option<(Rect, &'a mut [u32])> {
        if id == 0 {
            let fb = Arc::make_mut(&mut self.fb);
            return Some((
                Rect::from_coords(0, 0, fb.width as i32, fb.height as i32),
                &mut fb.pixels,
            ));
        }
        self.image_mut_in(store, id).map(|image| (image.rect, image.pixels.as_mut_slice()))
    }

    fn push_dirty(&mut self, id: u32, r: Rect) {
        if !r.is_empty() {
            self.dirty.push((id, r));
        }
    }

    /// Harvey `drawflush`/`dstflush`: the dirty-rectangle hint a `v` from
    /// this client reports for `presenter`'s framebuffer, only rects
    /// written to a screen: its own (0) when it presents itself, else
    /// images still mirrored into the owner's.  An image whose link was cut
    /// is off screen.  `None` when nothing visible changed.  This is a
    /// scheduling/diagnostic hint only; presentation always replaces the
    /// complete frame.
    fn flush_bounds(&mut self, presents_itself: bool) -> Option<Rect> {
        let dirty = core::mem::take(&mut self.dirty);
        let links = &self.named_links;
        let on_screen = |id: u32| if presents_itself { id == 0 } else { links.contains_key(&id) };
        dirty.into_iter().filter(|&(id, _)| on_screen(id)).map(|(_, r)| r).reduce(|acc, r| {
            Rect::from_coords(
                acc.min.x.min(r.min.x),
                acc.min.y.min(r.min.y),
                acc.max.x.max(r.max.x),
                acc.max.y.max(r.max.y),
            )
        })
    }

    /// Install `image` as this client's `id`.
    fn install(&mut self, store: &mut ImageStore, id: u32, image: Image) -> DrawResult<()> {
        let handle = store.insert(image).ok_or(DrawError::NoMem)?;
        self.images.insert(id, ClientImage { handle, font: None });
        if id >= self.next_image_id {
            self.next_image_id = id.saturating_add(1);
        }
        Ok(())
    }

    /// Drop this client's `id`; the body goes with its last reference.
    fn uninstall(&mut self, store: &mut ImageStore, id: u32) -> bool {
        let Some(entry) = self.images.remove(&id) else { return false };
        store.release(entry.handle);
        true
    }

    fn alloc_image(&mut self, store: &mut ImageStore, spec: AllocSpec) -> DrawResult<()> {
        // Id 0 is the client's screen image, so Harvey reports it in use too.
        if spec.id == 0 || self.images.contains_key(&spec.id) {
            return Err(DrawError::ImageExists);
        }
        // No `A`/`S` screens yet (H8), so every screen id is unknown; Harvey looks
        // the screen up before it checks refresh.
        if spec.screen_id != 0 {
            return Err(DrawError::NoScreen);
        }
        let Some(format) = format_from_chan(spec.chan) else {
            return Err(DrawError::BadFormat);
        };
        let width = spec.rect.width_usize();
        let height = spec.rect.height_usize();
        if spec.rect.is_empty()
            || width > MAX_IMAGE_DIM as usize
            || height > MAX_IMAGE_DIM as usize
            || width.saturating_mul(height) > MAX_IMAGE_PIXELS
        {
            return Err(DrawError::BadRect);
        }
        let clipr = if spec.repl {
            spec.clipr
        } else {
            spec.clipr.intersect(spec.rect).unwrap_or_default()
        };
        let color = format.normalize(spec.color, &self.colormap);
        let len = width * height;
        let image = Image {
            id: spec.id,
            rect: spec.rect,
            clipr,
            repl: spec.repl,
            origin: spec.rect.min,
            chan: spec.chan,
            format,
            gpu_res_id: None,
            pixels: alloc::vec![color; len],
        };
        self.install(store, spec.id, image)
    }
}

/// A client with the device store its ids resolve in.
pub struct ClientRef<'a> {
    client: &'a DrawClient,
    store: &'a ImageStore,
}

impl core::ops::Deref for ClientRef<'_> {
    type Target = DrawClient;

    fn deref(&self) -> &DrawClient {
        self.client
    }
}

impl<'a> ClientRef<'a> {
    pub fn image(&self, id: u32) -> Option<&'a Image> {
        self.client.image_in(self.store, id)
    }

    /// The font cache `i` made of image `id`, if any.
    pub fn font(&self, id: u32) -> Option<&'a FontCache> {
        self.client.font(id)
    }

    pub fn pixel(&self, id: u32, x: i32, y: i32) -> Option<u32> {
        self.client.pixel_in(self.store, id, x, y)
    }
}

/// [`ClientRef`] for callers that change the client.
pub struct ClientMut<'a> {
    client: &'a mut DrawClient,
    store: &'a mut ImageStore,
}

impl core::ops::Deref for ClientMut<'_> {
    type Target = DrawClient;

    fn deref(&self) -> &DrawClient {
        self.client
    }
}

impl core::ops::DerefMut for ClientMut<'_> {
    fn deref_mut(&mut self) -> &mut DrawClient {
        self.client
    }
}

impl ClientMut<'_> {
    pub fn image(&self, id: u32) -> Option<&Image> {
        self.client.image_in(self.store, id)
    }

    pub fn pixel(&self, id: u32, x: i32, y: i32) -> Option<u32> {
        self.client.pixel_in(self.store, id, x, y)
    }

    pub fn bind_gpu_resource(&mut self, image_id: u32, gpu_res_id: u32) -> DrawResult<()> {
        self.client.set_gpu_resource(self.store, image_id, Some(gpu_res_id))
    }

    pub fn unbind_gpu_resource(&mut self, image_id: u32) -> DrawResult<()> {
        self.client.set_gpu_resource(self.store, image_id, None)
    }
}

/// One client id (Harvey `DImage`): the store body it names and the font
/// cache `i` made of it, which is per id, not per body (devdraw.c 123).
struct ClientImage {
    handle: ImageHandle,
    font: Option<FontCache>,
}

#[derive(Clone, Copy, Debug)]
struct AllocSpec {
    id: u32,
    screen_id: u16,
    chan: u32,
    repl: bool,
    rect: Rect,
    clipr: Rect,
    color: u32,
}

/// The `/dev/draw` device.
pub struct DrawDevice {
    clients: BTreeMap<u32, DrawClient>,
    /// Every client's image bodies (H8c-1).
    store: ImageStore,
    next_client_id: u32,
    named: BTreeMap<Vec<u8>, (u32, u32)>,
    host_blit: Option<Box<dyn HostBlit>>,
    width: u32,
    height: u32,
    /// The host scanout resource every client's screen is bound to (the
    /// live 2D backend's), when one was published.
    scanout_res: Option<u32>,
    cons_x: i32,
    cons_y: i32,
    console_claimed: bool,
    /// Framebuffer awaiting a flush and the dirty hint (not a partial
    /// presentation request; consumers present the complete frame).
    pending_flush: Option<(Arc<Framebuffer2D>, Option<Rect>)>,
}

impl DrawDevice {
    /// A device whose `new` clients see a `width × height` screen.
    pub fn new() -> Self {
        Self::with_screen(1024, 768)
    }

    /// A device whose `new` clients see a `width × height` screen.
    pub fn with_screen(width: u32, height: u32) -> Self {
        Self {
            clients: BTreeMap::new(),
            store: ImageStore::new(),
            next_client_id: 1,
            named: BTreeMap::new(),
            host_blit: None,
            width: width.clamp(1, MAX_IMAGE_DIM as u32),
            height: height.clamp(1, MAX_IMAGE_DIM as u32),
            scanout_res: None,
            cons_x: 0,
            cons_y: 0,
            console_claimed: false,
            pending_flush: None,
        }
    }

    /// Bind the screen (id 0) of every client to the host scanout resource.
    pub fn set_scanout_resource(&mut self, res: u32) {
        self.scanout_res = Some(res);
        for client in self.clients.values_mut() {
            client.screen.gpu_res_id = Some(res);
        }
    }

    pub fn resize_screen(&mut self, width: u32, height: u32, res: u32) {
        let width = width.clamp(1, MAX_IMAGE_DIM as u32);
        let height = height.clamp(1, MAX_IMAGE_DIM as u32);
        let rect = Rect::from_coords(0, 0, width as i32, height as i32);
        self.pending_flush = None;
        self.width = width;
        self.height = height;
        self.scanout_res = Some(res);
        for client in self.clients.values_mut() {
            Arc::make_mut(&mut client.fb).resize_preserve(width, height, 0x0000_00FF);
            client.screen.rect = rect;
            client.screen.clipr = client.screen.clipr.intersect(rect).unwrap_or(rect);
            client.screen.gpu_res_id = Some(res);
            client.queue_refresh(0, rect);
        }
    }

    fn console_write(&mut self, bytes: &[u8]) {
        if self.console_claimed {
            return;
        }
        if !self.clients.contains_key(&0) {
            self.clients.insert(0, DrawClient::new(0, self.width, self.height, self.scanout_res));
        }
        let mut x = self.cons_x;
        let mut y = self.cons_y;
        self.pending_flush = None;
        let client = self.clients.get_mut(&0).expect("boot console client");
        for &byte in bytes {
            match byte {
                b'\r' => x = 0,
                b'\n' => {
                    x = 0;
                    y += 8;
                }
                8 => {
                    x = (x - 6).max(0);
                    Arc::make_mut(&mut client.fb).fill_rect(Rect::from_coords(x, y, x + 6, y + 8), 0x0000_00FF);
                }
                b'\t' => x = (x + 24) & !23,
                32..=126 => {
                    if x + 6 > self.width as i32 {
                        x = 0;
                        y += 8;
                    }
                    if y + 8 > self.height as i32 {
                        Arc::make_mut(&mut client.fb).scroll_up(8, 0x0000_00FF);
                        y -= 8;
                    }
                    Arc::make_mut(&mut client.fb).fill_rect(Rect::from_coords(x, y, x + 6, y + 8), 0x0000_00FF);
                    for (row, bits) in console_glyph(byte).iter().enumerate() {
                        for col in 0..5 {
                            if bits & (1 << (4 - col)) != 0 {
                                Arc::make_mut(&mut client.fb).put_pixel(x + col, y + row as i32, 0xFFFF_FFFF);
                            }
                        }
                    }
                    x += 6;
                }
                _ => {}
            }
            if y + 8 > self.height as i32 {
                Arc::make_mut(&mut client.fb).scroll_up(8, 0x0000_00FF);
                y -= 8;
            }
        }
        self.cons_x = x;
        self.cons_y = y;
        self.pending_flush = Some((Arc::clone(&client.fb), None));
    }

    /// Install the host VRAM copy hook.
    pub fn set_host_blit(&mut self, hook: Box<dyn HostBlit>) {
        self.host_blit = Some(hook);
    }

    pub fn host_blit_installed(&self) -> bool {
        self.host_blit.is_some()
    }

    pub fn client(&self, id: u32) -> Option<ClientRef<'_>> {
        Some(ClientRef { client: self.clients.get(&id)?, store: &self.store })
    }

    pub fn client_mut(&mut self, id: u32) -> Option<ClientMut<'_>> {
        Some(ClientMut { client: self.clients.get_mut(&id)?, store: &mut self.store })
    }

    pub fn client_count(&self) -> usize {
        self.clients.len()
    }

    /// Bind a window image to a host resource (the `/dev/wsys` seam).  With
    /// a hook installed the resource must be one of its blobs: refused
    /// here, once, and not by every draw from the image after.
    pub fn bind_gpu_resource(
        &mut self,
        client_id: u32,
        image_id: u32,
        gpu_res_id: u32,
    ) -> Result<()> {
        if self.host_blit.as_ref().is_some_and(|hook| hook.blob_len(gpu_res_id).is_none()) {
            return Err("devdraw: bind-gpu: the resource is not a mapped blob");
        }
        let (client, store) = self.split(client_id)?;
        draw_err(client.set_gpu_resource(store, image_id, Some(gpu_res_id)))
    }

    pub fn unbind_gpu_resource(&mut self, client_id: u32, image_id: u32) -> Result<()> {
        let (client, store) = self.split(client_id)?;
        draw_err(client.set_gpu_resource(store, image_id, None))
    }

    /// The live images in the device store (every client's).
    pub fn stored_images(&self) -> usize {
        self.store.len()
    }

    fn split(&mut self, id: u32) -> Result<(&mut DrawClient, &mut ImageStore)> {
        let client = self.clients.get_mut(&id).ok_or("devdraw: unknown client")?;
        Ok((client, &mut self.store))
    }

    /// Harvey drawclose's teardown: the client goes with every image it holds.
    fn remove_client(&mut self, id: u32) {
        let Some(client) = self.clients.remove(&id) else { return };
        for entry in client.images.values() {
            self.store.release(entry.handle);
        }
    }

    // -- tree ---------------------------------------------------------------

    pub fn attach(&self) -> Chan {
        let mut c =
            Chan::new(DEV_DRAW, Qid { path: qid_path(0, NODE_ROOT), vers: 0, typ: QTDIR }, 0);
        c.path = Vec::from(&b"#i"[..]);
        c
    }

    pub fn walk(&self, c: &Chan, name: &[u8]) -> Result<Chan> {
        if c.qid.typ != QTDIR {
            return Err("devdraw: not a directory");
        }
        if name.is_empty() || name.contains(&b'/') {
            return Err("devdraw: walk takes a single name component");
        }
        let (path, typ) = match qid_node(c.qid.path) {
            NODE_ROOT => {
                if name == b"new" {
                    (qid_path(0, NODE_NEW), QTFILE)
                } else if name == b"mouse" {
                    (qid_path(0, NODE_MOUSE), QTFILE)
                } else if name == b"mousex" {
                    (qid_path(0, NODE_MOUSEX), QTFILE)
                } else {
                    let Some(id) = parse_dec_u32(name) else {
                        return Err("devdraw: no such file");
                    };
                    if !self.clients.contains_key(&id) {
                        return Err("devdraw: unknown client");
                    }
                    (qid_path(id, NODE_CLIENTDIR), QTDIR)
                }
            }
            NODE_CLIENTDIR => {
                let id = qid_client(c.qid.path);
                if !self.clients.contains_key(&id) {
                    return Err("devdraw: unknown client");
                }
                let node = match name {
                    b"ctl" => NODE_CTL,
                    b"data" => NODE_DATA,
                    b"colormap" => NODE_COLORMAP,
                    b"refresh" => NODE_REFRESH,
                    b"damage" => NODE_DAMAGE,
                    _ => return Err("devdraw: no such file"),
                };
                (qid_path(id, node), QTFILE)
            }
            _ => return Err("devdraw: not a directory"),
        };
        let mut nc = c.dup();
        nc.qid = Qid { path, vers: 0, typ };
        nc.path = c.path.clone();
        nc.path.push(b'/');
        nc.path.extend_from_slice(name);
        Ok(nc)
    }

    pub fn open(&mut self, c: &Chan, mode: u32) -> Result<Chan> {
        let node = qid_node(c.qid.path);
        let access = mode & OMASK;
        if c.qid.typ == QTDIR {
            return if access == OREAD {
                Ok(c.dup())
            } else {
                Err("devdraw: directory is read-only")
            };
        }
        if node == NODE_NEW {
            if !matches!(access, OREAD | OWRITE | ORDWR) {
                return Err("devdraw: new opens for reading or writing");
            }
            if self.clients.len() >= MAX_CLIENTS {
                return Err("devdraw: too many clients");
            }
            let id = self.next_client_id;
            if id > 0x00FF_FFFF {
                return Err("devdraw: client id space exhausted");
            }
            self.next_client_id += 1;
            self.clients.insert(id, DrawClient::new(id, self.width, self.height, self.scanout_res));
            // Harvey drawopen: the new chan becomes the client's busy ctl.
            let mut nc = c.dup();
            nc.qid = Qid { path: qid_path(id, NODE_CTL), vers: 0, typ: QTFILE };
            nc.mode = mode;
            return Ok(nc);
        }
        if node == NODE_MOUSE || node == NODE_MOUSEX {
            if access != OREAD {
                return Err("devdraw: mouse opens read-only");
            }
            let mut nc = c.dup();
            nc.mode = mode;
            return Ok(nc);
        }
        let id = qid_client(c.qid.path);
        let Some(client) = self.clients.get_mut(&id) else {
            return Err("devdraw: unknown client");
        };
        match node {
            NODE_CTL if client.ctl_refs != 0 => return Err("devdraw: ctl in use"),
            NODE_CTL => client.ctl_refs = 1,
            NODE_DATA | NODE_COLORMAP if matches!(access, OREAD | OWRITE | ORDWR) => {}
            NODE_REFRESH if access == OREAD || access == ORDWR => {}
            NODE_DATA | NODE_COLORMAP => return Err("devdraw: bad open mode"),
            NODE_REFRESH => return Err("devdraw: refresh opens OREAD or ORDWR"),
            NODE_DAMAGE if access == OREAD => {}
            NODE_DAMAGE => return Err("devdraw: damage opens OREAD"),
            _ => return Err("devdraw: not a file"),
        }
        client.refs += 1;
        let mut nc = c.dup();
        nc.mode = mode;
        Ok(nc)
    }

    pub fn read(&mut self, c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
        let offset = if offset == u64::MAX { c.offset } else { offset };
        let node = qid_node(c.qid.path);
        let id = qid_client(c.qid.path);
        if node == NODE_MOUSE {
            return Ok(read_mouse(buf));
        }
        if node == NODE_REFRESH {
            // The device core never sleeps; the live `read` blocks on `None`.
            let n =
                self.client_mut_or(id)?.read_refresh(buf)?.ok_or("devdraw: no refresh pending")?;
            c.offset = c.offset.saturating_add(n);
            return Ok(n);
        }
        if node == NODE_DAMAGE {
            let client = self.client_mut_or(id)?;
            let n = client.read_damage(buf) as u64;
            c.offset = c.offset.saturating_add(n);
            return Ok(n);
        }
        if node == NODE_CTL || node == NODE_DATA {
            let (client, store) = self.split(id)?;
            let n =
                if node == NODE_CTL { client.read_ctl(store, buf)? } else { client.read_data(buf)? };
            c.offset = c.offset.saturating_add(n);
            return Ok(n);
        }
        let bytes = match node {
            NODE_COLORMAP => self.client_mut_or(id)?.colormap_text(),
            _ => return Err("devdraw: file is not readable"),
        };
        let start = offset as usize;
        if start >= bytes.len() {
            return Ok(0);
        }
        let n = core::cmp::min(buf.len(), bytes.len() - start);
        buf[..n].copy_from_slice(&bytes[start..start + n]);
        c.offset = offset.saturating_add(n as u64);
        Ok(n as u64)
    }

    pub fn write(&mut self, c: &mut Chan, buf: &[u8], _offset: u64) -> Result<u64> {
        let node = qid_node(c.qid.path);
        let id = qid_client(c.qid.path);
        match node {
            NODE_DATA => {
                self.write_data(id, buf)?;
                Ok(buf.len() as u64)
            }
            NODE_CTL => {
                if let Ok(word) = <[u8; 4]>::try_from(buf) {
                    self.client_mut_or(id)?.infoid = Some(u32::from_le_bytes(word));
                } else {
                    self.ctl_write(id, buf)?;
                }
                Ok(buf.len() as u64)
            }
            NODE_COLORMAP => self.client_mut_or(id)?.write_colormap(buf),
            _ => Err("devdraw: file is not writable"),
        }
    }

    pub fn close(&mut self, c: &Chan) {
        let node = qid_node(c.qid.path);
        if !matches!(
            node,
            NODE_NEW | NODE_CTL | NODE_DATA | NODE_COLORMAP | NODE_REFRESH | NODE_DAMAGE
        ) {
            return;
        }
        let id = qid_client(c.qid.path);
        let Some(client) = self.clients.get_mut(&id) else { return };
        if node == NODE_CTL {
            client.ctl_refs = client.ctl_refs.saturating_sub(1);
        }
        client.refs = client.refs.saturating_sub(1);
        if client.refs != 0 {
            return;
        }
        self.remove_client(id);
        self.named.retain(|_, (owner, _)| *owner != id);
        for other in self.clients.values_mut() {
            other.named_links.retain(|_, (owner, _)| *owner != id);
        }
    }

    // -- ctl and the data stream -------------------------------------------

    fn ctl_write(&mut self, id: u32, buf: &[u8]) -> Result<()> {
        let text = core::str::from_utf8(buf).map_err(|_| "devdraw: ctl is not UTF-8 text")?;
        for line in text.lines() {
            let mut words = line.split_ascii_whitespace();
            let Some(verb) = words.next() else { continue };
            match verb {
                "bind-gpu" => {
                    let image = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devdraw: bind-gpu takes an image id")?;
                    let res = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devdraw: bind-gpu takes a resource id")?;
                    self.bind_gpu_resource(id, image, res)?;
                }
                "unbind-gpu" => {
                    let image = words
                        .next()
                        .and_then(|w| parse_dec_u32(w.as_bytes()))
                        .ok_or("devdraw: unbind-gpu takes an image id")?;
                    self.unbind_gpu_resource(id, image)?;
                }
                "label" => {
                    let Some(client) = self.clients.get_mut(&id) else {
                        return Err("devdraw: unknown client");
                    };
                    client.label = line.trim_start_matches("label").trim().into();
                }
                "composite" => {
                    if words.next() != Some("on") || words.next().is_some() {
                        return Err("devdraw: composite takes on");
                    }
                    self.client_mut_or(id)?.composite = true;
                }
                "top" | "resize" => {}
                _ => return Err("devdraw: unknown ctl verb"),
            }
        }
        Ok(())
    }

    /// Append bytes to a client's opcode stream and apply every complete
    /// packet in place, without a second full-screen packet allocation.  A
    /// short trailing packet stays buffered for the next write.
    pub fn write_data(&mut self, id: u32, bytes: &[u8]) -> Result<()> {
        self.write_data_until(id, bytes, &mut || false).map(|_| ())
    }

    /// [`DrawDevice::write_data`] that stops after any packet once `over`
    /// says so: `Ok(false)` leaves the rest in the client's stream, and a
    /// call with no new bytes resumes it.
    fn write_data_until(
        &mut self,
        id: u32,
        bytes: &[u8],
        over: &mut dyn FnMut() -> bool,
    ) -> Result<bool> {
        let Some(client) = self.clients.get_mut(&id) else {
            return Err("devdraw: unknown client");
        };
        if client.pending.len() + bytes.len() > 4 * 1024 * 1024 {
            return Err("devdraw: draw stream buffer full");
        }
        let mut pending = core::mem::take(&mut client.pending);
        pending.extend_from_slice(bytes);
        let mut consumed = 0;
        let mut result = Ok(());
        let mut paused = false;
        loop {
            let len = {
                let Some(client) = self.clients.get(&id) else {
                    return Err("devdraw: unknown client");
                };
                match packet_len(client, &self.store, &pending[consumed..]) {
                    Ok(len) => len,
                    Err(error) => {
                        result = Err(error);
                        break;
                    }
                }
            };
            let Some(len) = len else { break };
            let end = consumed + len;
            // One write can hold IRQs masked for seconds; ack remote TLB
            // shootdowns between packets.
            crate::smp::poll_shootdown_if_pending();
            result = self.apply_packet(id, &pending[consumed..end]);
            consumed = end;
            if result.is_err() {
                break;
            }
            if over() {
                paused = true;
                break;
            }
        }
        if result.is_err() {
            pending.clear();
        } else {
            pending.drain(..consumed);
        }
        let client = self.client_mut_or(id)?;
        client.pending = pending;
        if client.pending.is_empty() {
            client.poly_scan.set((0, 0));
        }
        result.map(|()| !paused)
    }

    /// Apply one complete binary packet.
    pub fn apply(&mut self, client_id: u32, packet: &[u8]) -> Result<()> {
        self.apply_packet(client_id, packet)
    }

    fn apply_packet(&mut self, client_id: u32, packet: &[u8]) -> Result<()> {
        if packet.first() == Some(&b'v') {
            return self.apply_packet_inner(client_id, packet);
        }
        let pending = self.pending_flush.take();
        // Preserve only the dirty hint across another packet; the hook
        // still presents the complete frame.
        let owner_rect = pending.as_ref().and_then(|(fb, rect)| {
            self.clients
                .iter()
                .find(|(_, client)| Arc::ptr_eq(&client.fb, fb))
                .map(|(&id, _)| (id, *rect))
        });
        drop(pending);
        let result = self.apply_packet_inner(client_id, packet);
        if let Some((owner, rect)) = owner_rect
            && let Some(client) = self.clients.get(&owner)
        {
            self.pending_flush = Some((Arc::clone(&client.fb), rect));
        }
        result
    }

    fn apply_packet_inner(&mut self, client_id: u32, packet: &[u8]) -> Result<()> {
        let Some(&op) = packet.first() else {
            return Err(DrawError::Truncated.message());
        };
        match op {
            b'b' => {
                let spec = parse_alloc(packet)?;
                let (client, store) = self.split(client_id)?;
                draw_err(client.alloc_image(store, spec))
            }
            b'c' => {
                require_len(packet, 22)?;
                let id = read_u32(packet, 1)?;
                let repl = packet[5] != 0;
                let clipr = read_rect(packet, 6)?;
                let (client, store) = self.split(client_id)?;
                if id == 0 {
                    client.screen.repl = repl;
                    client.screen.clipr = clipr;
                } else {
                    let Some(image) = client.image_mut_in(store, id) else {
                        return Err(DrawError::BadImage(id).message());
                    };
                    image.repl = repl;
                    image.clipr =
                        if repl { clipr } else { clipr.intersect(image.rect).unwrap_or_default() };
                }
                Ok(())
            }
            b'd' => self.draw_packet(client_id, packet),
            // `D val[1]` toggles server debugging, which this core does not print.
            b'D' => require_len(packet, 2),
            b'L' | b'p' | b'P' | b'e' | b'E' => self.primitive(client_id, packet),
            b'i' | b'l' | b's' | b'x' => self.font_op(client_id, packet),
            b'f' => {
                require_len(packet, 5)?;
                let id = read_u32(packet, 1)?;
                if id == 0 {
                    return Ok(());
                }
                let (client, store) = self.split(client_id)?;
                if !client.uninstall(store, id) {
                    return Err(DrawError::BadImage(id).message());
                }
                client.named_links.remove(&id);
                self.named.retain(|_, (owner, image)| !(*owner == client_id && *image == id));
                for other in self.clients.values_mut() {
                    other.named_links.retain(|_, &mut link| link != (client_id, id));
                }
                self.drop_stale_damage(client_id);
                Ok(())
            }
            b'n' => {
                if packet.len() < 6 {
                    return Err(DrawError::Truncated.message());
                }
                let new_id = read_u32(packet, 1)?;
                let j = packet[5] as usize;
                if j == 0 || packet.len() != 6 + j {
                    return Err(DrawError::Truncated.message());
                }
                let name = &packet[6..6 + j];
                let Some(&(owner, source)) = self.named.get(name) else {
                    return Err(DrawError::NoName.message());
                };
                if new_id == 0 {
                    return Err(DrawError::BadImage(new_id).message());
                }
                let Some(source_client) = self.clients.get(&owner) else {
                    return Err(DrawError::NoName.message());
                };
                let mut copy = if source == 0 {
                    Image {
                        id: new_id,
                        rect: source_client.screen.rect,
                        clipr: source_client.screen.clipr,
                        repl: source_client.screen.repl,
                        origin: source_client.screen.origin,
                        chan: source_client.screen.chan,
                        format: source_client.screen.format,
                        gpu_res_id: source_client.screen.gpu_res_id,
                        pixels: {
                            let mut pixels = Vec::with_capacity(
                                source_client.fb.width() as usize
                                    * source_client.fb.height() as usize,
                            );
                            for y in 0..source_client.fb.height() as i32 {
                                for x in 0..source_client.fb.width() as i32 {
                                    pixels
                                        .push(source_client.fb.pixel(x, y).unwrap_or(0x0000_00FF));
                                }
                            }
                            pixels
                        },
                    }
                } else {
                    let Some(image) = source_client.image_in(&self.store, source) else {
                        return Err(DrawError::NoName.message());
                    };
                    image.clone()
                };
                copy.id = new_id;
                let (client, store) = self.split(client_id)?;
                if client.images.contains_key(&new_id) {
                    return Err(DrawError::BadImage(new_id).message());
                }
                draw_err(client.install(store, new_id, copy))?;
                client.named_links.insert(new_id, (owner, source));
                client.infoid = Some(new_id);
                Ok(())
            }
            b'N' => {
                if packet.len() < 7 {
                    return Err(DrawError::Truncated.message());
                }
                let id = read_u32(packet, 1)?;
                let publish = packet[5] != 0;
                let j = packet[6] as usize;
                if j == 0 || packet.len() != 7 + j {
                    return Err(DrawError::Truncated.message());
                }
                let name = Vec::from(&packet[7..7 + j]);
                if publish {
                    if id != 0
                        && !self
                            .clients
                            .get(&client_id)
                            .is_some_and(|client| client.images.contains_key(&id))
                    {
                        return Err(DrawError::BadImage(id).message());
                    }
                    if !self.clients.contains_key(&client_id) {
                        return Err("devdraw: unknown client");
                    }
                    if let Some(&(existing_owner, _)) = self.named.get(&name)
                        && existing_owner != client_id
                    {
                        return Err(DrawError::NameInUse.message());
                    }
                    self.named.insert(name, (client_id, id));
                } else {
                    match self.named.get(&name) {
                        Some(&(owner, image)) if owner == client_id && image == id => {
                            self.named.remove(&name);
                        }
                        _ => return Err(DrawError::NoName.message()),
                    }
                    // Children stop mirroring once no name still publishes the image.
                    if !self.named.values().any(|&link| link == (client_id, id)) {
                        for other in self.clients.values_mut() {
                            other.named_links.retain(|_, &mut link| link != (client_id, id));
                        }
                    }
                    self.drop_stale_damage(client_id);
                }
                Ok(())
            }
            b'o' => {
                require_len(packet, 21)?;
                let id = read_u32(packet, 1)?;
                let min = Point::new(read_i32(packet, 5)?, read_i32(packet, 9)?);
                let scr = Point::new(read_i32(packet, 13)?, read_i32(packet, 17)?);
                let (client, store) = self.split(client_id)?;
                if id == 0 {
                    client.screen.origin = scr;
                } else {
                    let Some(image) = client.image_mut_in(store, id) else {
                        return Err(DrawError::BadImage(id).message());
                    };
                    let dx = image.rect.dx();
                    let dy = image.rect.dy();
                    let (Some(max_x), Some(max_y)) =
                        (min.x.checked_add(dx), min.y.checked_add(dy))
                    else {
                        return Err(DrawError::BadRect.message());
                    };
                    image.rect = Rect::from_coords(min.x, min.y, max_x, max_y);
                    image.origin = scr;
                }
                Ok(())
            }
            // Any byte is kept; memimagedraw skips a draw whose op is past SoverD.
            b'O' => {
                require_len(packet, 2)?;
                let client = self.client_mut_or(client_id)?;
                client.op = packet[1];
                Ok(())
            }
            b'v' => {
                require_len(packet, 1)?;
                // The outer entry point invokes the GPU hook after releasing DRAW.
                let flush_owner = self
                    .clients
                    .get(&client_id)
                    .and_then(|c| c.named_links.values().next().map(|&(owner, _)| owner))
                    .filter(|&owner| owner != client_id && self.clients.contains_key(&owner))
                    .unwrap_or(client_id);
                // A composite owner presents its own frame; the child only damaged backing.
                let managed = flush_owner != client_id
                    && self.clients.get(&flush_owner).is_some_and(|owner| owner.composite)
                    && self
                        .clients
                        .get(&client_id)
                        .and_then(|c| c.named_links.values().next())
                        .is_some_and(|&(_, image)| image != 0);
                let bounds = self.client_mut_or(client_id)?.flush_bounds(flush_owner == client_id);
                self.pending_flush = match bounds {
                    // `Some(r)` is a scheduling/diagnostic hint; consumers
                    // present the complete framebuffer.
                    Some(r) if !managed => {
                        self.clients.get(&flush_owner).map(|c| (Arc::clone(&c.fb), Some(r)))
                    }
                    _ => None,
                };
                Ok(())
            }
            b'y' => self.load_uncompressed(client_id, packet),
            b'Y' => self.load_compressed(client_id, packet),
            b'r' => {
                require_len(packet, 21)?;
                let id = read_u32(packet, 1)?;
                let r = read_rect(packet, 5)?;
                let (client, store) = self.split(client_id)?;
                client.readdata = None;
                client.readdata = Some(client.unload(store, id, r)?);
                Ok(())
            }
            other => Err(DrawError::Unsupported(other).message()),
        }
    }

    fn client_mut_or(&mut self, id: u32) -> Result<&mut DrawClient> {
        self.clients.get_mut(&id).ok_or("devdraw: unknown client")
    }

    fn load_uncompressed(&mut self, client_id: u32, packet: &[u8]) -> Result<()> {
        if packet.len() < 21 {
            return Err(DrawError::Truncated.message());
        }
        let id = read_u32(packet, 1)?;
        let r = read_rect(packet, 5)?;
        if r.is_empty() {
            return Err(DrawError::BadRect.message());
        }
        let Some(meta) = self.clients.get(&client_id).and_then(|c| c.meta(&self.store, id)) else {
            return Err(DrawError::BadImage(id).message());
        };
        if r.min.x < meta.rect.min.x
            || r.min.y < meta.rect.min.y
            || r.max.x > meta.rect.max.x
            || r.max.y > meta.rect.max.y
        {
            return Err(DrawError::BadRect.message());
        }
        let need = meta
            .format
            .data_len(r)
            .and_then(|bytes| 21usize.checked_add(bytes))
            .ok_or(DrawError::BadRect.message())?;
        if packet.len() != need {
            return Err(DrawError::Truncated.message());
        }
        self.store_wire_pixels(client_id, id, r, &packet[21..], meta.format)?;
        Ok(())
    }

    fn store_wire_pixels(
        &mut self,
        client_id: u32,
        id: u32,
        r: Rect,
        wire: &[u8],
        format: PixelFormat,
    ) -> Result<()> {
        if id == 0 && format == PixelFormat::RGBA32 && r.min.x >= 0 && r.min.y >= 0 {
            let (client, _store) = self.split(client_id)?;
            let fb = Arc::make_mut(&mut client.fb);
            let fw = fb.width as usize;
            let fh = fb.height as usize;
            let x0 = (r.min.x as usize).min(fw);
            let x1 = (r.max.x as usize).min(fw);
            let y0 = (r.min.y as usize).min(fh);
            let y1 = (r.max.y as usize).min(fh);
            let row_w = r.dx() as usize;
            let copy_w = x1.saturating_sub(x0);
            for (dy, y) in (y0..y1).enumerate() {
                let src_row = dy * row_w * 4;
                let dst_row = y * fw + x0;
                let dst = &mut fb.pixels[dst_row..dst_row + copy_w];
                let src = &wire[src_row..src_row + copy_w * 4];
                for (slot, chunk) in dst.iter_mut().zip(src.chunks_exact(4)) {
                    *slot = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                }
            }
            client.push_dirty(0, r);
            return Ok(());
        }
        if format == PixelFormat::RGBA32 {
            let row_w = r.dx() as usize;
            let height = r.dy() as usize;
            let copied = {
                let (client, store) = self.split(client_id)?;
                let Some((rect, pixels)) = client.pixels_mut(store, id) else {
                    return Err(DrawError::BadImage(id).message());
                };
                let dst_w = rect.width_usize();
                let x0 = i64::from(r.min.x) - i64::from(rect.min.x);
                let y0 = i64::from(r.min.y) - i64::from(rect.min.y);
                if x0 >= 0
                    && y0 >= 0
                    && (x0 as usize) + row_w <= dst_w
                    && (y0 as usize) + height <= rect.height_usize()
                {
                    let x0 = x0 as usize;
                    let y0 = y0 as usize;
                    for (dy, y) in (y0..y0 + height).enumerate() {
                        let src_row = dy * row_w * 4;
                        let dst_row = y * dst_w + x0;
                        let dst = &mut pixels[dst_row..dst_row + row_w];
                        let src = &wire[src_row..src_row + row_w * 4];
                        for (slot, chunk) in dst.iter_mut().zip(src.chunks_exact(4)) {
                            *slot = u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]);
                        }
                    }
                    client.push_dirty(id, r);
                    true
                } else {
                    false
                }
            };
            if copied {
                self.mirror_named_pixels(client_id, id, r);
                return Ok(());
            }
        }
        let (client, store) = self.split(client_id)?;
        let bpl = bytes_per_line(r, format.depth());
        let cmap = core::mem::take(&mut client.colormap);
        for (row, y) in wire.chunks_exact(bpl.max(1)).zip(r.min.y..r.max.y) {
            for x in r.min.x..r.max.x {
                let pixel = format.decode(format.read_wire(row, r, x), &cmap);
                client.set_pixel(store, id, x, y, pixel);
            }
        }
        client.colormap = cmap;
        client.push_dirty(id, r);
        self.mirror_named_pixels(client_id, id, r);
        Ok(())
    }

    fn mirror_named_pixels(&mut self, client_id: u32, id: u32, r: Rect) {
        let Some(&(owner_id, owner_img_id)) =
            self.clients.get(&client_id).and_then(|c| c.named_links.get(&id))
        else {
            return;
        };
        if owner_id == client_id {
            return;
        }
        let Some(owner_rect) =
            self.clients.get(&owner_id).and_then(|o| o.meta(&self.store, owner_img_id)).map(|m| m.rect)
        else {
            return;
        };
        let Some(area) = r.intersect(owner_rect) else {
            return;
        };
        let Some(src_pixels) = self.clients.get(&client_id).map(|c| {
            let mut buf = Vec::with_capacity(area.dx() as usize * area.dy() as usize);
            for y in area.min.y..area.max.y {
                for x in area.min.x..area.max.x {
                    buf.push(c.pixel_in(&self.store, id, x, y).unwrap_or(0x0000_00FF));
                }
            }
            buf
        }) else {
            return;
        };
        let Ok((owner, store)) = self.split(owner_id) else {
            return;
        };
        let managed = owner.composite && owner_img_id != 0;
        let mut idx = 0;
        for y in area.min.y..area.max.y {
            for x in area.min.x..area.max.x {
                let pixel = src_pixels[idx];
                idx += 1;
                if owner_img_id != 0 {
                    owner.set_pixel(store, owner_img_id, x, y, pixel);
                }
                if !managed {
                    owner.set_pixel(store, 0, x, y, pixel);
                }
            }
        }
        if managed {
            owner.add_damage(area);
        }
    }

    fn drop_stale_damage(&mut self, owner: u32) {
        if !self.named.values().any(|&(o, image)| o == owner && image != 0)
            && let Some(client) = self.clients.get_mut(&owner)
        {
            client.clear_damage();
        }
    }

    fn load_compressed(&mut self, client_id: u32, packet: &[u8]) -> Result<()> {
        if packet.len() < 21 {
            return Err(DrawError::Truncated.message());
        }
        let id = read_u32(packet, 1)?;
        let r = read_rect(packet, 5)?;
        if r.is_empty() {
            return Err(DrawError::BadRect.message());
        }
        let Some(meta) = self.clients.get(&client_id).and_then(|c| c.meta(&self.store, id)) else {
            return Err(DrawError::BadImage(id).message());
        };
        if r.min.x < meta.rect.min.x
            || r.min.y < meta.rect.min.y
            || r.max.x > meta.rect.max.x
            || r.max.y > meta.rect.max.y
        {
            return Err(DrawError::BadRect.message());
        }
        let bpl = bytes_per_line(r, meta.format.depth());
        let out_len = meta.format.data_len(r).ok_or(DrawError::BadRect.message())?;
        let decoded = decode_compressed(&packet[21..], out_len, bpl)?;
        self.store_wire_pixels(client_id, id, r, &decoded, meta.format)?;
        Ok(())
    }

    /// `d dstid[4] srcid[4] maskid[4] R[16] P[8] P[8]`: draw(3)'s 45-byte draw,
    /// composited as libmemdraw `memimagedraw` (draw.c:105-215).
    fn draw_packet(&mut self, client_id: u32, packet: &[u8]) -> Result<()> {
        require_len(packet, 45)?;
        let dst_id = read_u32(packet, 1)?;
        let src_id = read_u32(packet, 5)?;
        let mask_id = read_u32(packet, 9)?;
        let r = read_rect(packet, 13)?;
        let p0 = Point::new(read_i32(packet, 29)?, read_i32(packet, 33)?);
        let p1 = Point::new(read_i32(packet, 37)?, read_i32(packet, 41)?);
        // Harvey looks every image up before drawclientop, so a bad id
        // leaves the pending op in place.
        let client = self.clients.get(&client_id).ok_or("devdraw: unknown client")?;
        for id in
            [Some(dst_id), Some(src_id), (mask_id != 0).then_some(mask_id)].into_iter().flatten()
        {
            if client.meta(&self.store, id).is_none() {
                return Err(DrawError::BadImage(id).message());
            }
        }
        let op = self.take_op(client_id)?;
        self.memdraw(client_id, dst_id, r, src_id, p0, (mask_id != 0).then_some((mask_id, p1)), op)
    }

    /// devdraw.c `drawclientop` (812): the pending operator, reset to SoverD.
    fn take_op(&mut self, client_id: u32) -> Result<u8> {
        Ok(core::mem::replace(&mut self.client_mut_or(client_id)?.op, OP_SOVERD))
    }

    /// `memdraw(dst, r, src, p0, mask, p1, op)`, composited as libmemdraw
    /// `memimagedraw` (draw.c:105-215); no mask is memopaque.
    #[allow(clippy::too_many_arguments)]
    fn memdraw(
        &mut self,
        client_id: u32,
        dst_id: u32,
        r: Rect,
        src_id: u32,
        p0: Point,
        mask: Option<(u32, Point)>,
        op: u8,
    ) -> Result<()> {
        let (mask_id, p1) = mask.unwrap_or_default();
        let client = self.clients.get(&client_id).ok_or("devdraw: unknown client")?;
        let store = &self.store;
        let Some(dst) = client.meta(store, dst_id) else {
            return Err(DrawError::BadImage(dst_id).message());
        };
        let Some(src) = client.meta(store, src_id) else {
            return Err(DrawError::BadImage(src_id).message());
        };
        let mask = match mask_id {
            0 => None,
            id => Some(client.meta(store, id).ok_or(DrawError::BadImage(id).message())?),
        };
        let mask_geom = mask.as_ref().map_or(OPAQUE_MASK, Geom::of);
        let Some(clip) = drawclip(Geom::of(&dst), r, Geom::of(&src), p0, mask_geom, p1) else {
            return Ok(());
        };
        if op > OP_SOVERD {
            return Ok(());
        }

        let full_mask = {
            let client = self.clients.get(&client_id).ok_or("devdraw: unknown client")?;
            let store = &self.store;
            let douts = op & OP_DOUTS != 0;
            if douts && simple_pixel(client, store, &src).is_some_and(|px| px & 0xFF == 0) {
                return Ok(());
            }
            let mask_bits = mask.as_ref().and_then(|m| {
                simple_pixel(client, store, m).map(|px| m.format.encode(px, &client.colormap))
            });
            if douts && mask_bits == Some(0) {
                return Ok(());
            }
            match &mask {
                None => true,
                Some(m) => mask_bits == Some(all_ones(m.format.depth())),
            }
        };

        // An opaque mask and a non-replicated source that S or an opaque
        // SoverD reduces to a copy goes to the hook (memoptdraw's memmove
        // case, draw.c:2222-2224) when the SOURCE has a host resource: the
        // hook takes the copy's rows out of it, into the scanout as well
        // when the destination is the scanout's resource.
        let copy =
            full_mask && !src.repl && (op == OP_S || (op == OP_SOVERD && !src.format.has(CALPHA)));
        if copy && let (Some(src_res), Some(hook)) = (src.gpu_res_id, self.host_blit.as_mut()) {
            let src_rect = Rect::from_coords(
                clip.sp.x,
                clip.sp.y,
                clip.sp.x.saturating_add(clip.r.dx()),
                clip.sp.y.saturating_add(clip.r.dy()),
            );
            let cmd = BlitCmd {
                src_res,
                dst_res: dst.gpu_res_id.unwrap_or(0),
                src_rect,
                dst_point: clip.r.min,
                src_stride: src.rect.dx().max(0) as u32 * 4,
                src_origin: src.rect.min,
            };
            let area = usize::try_from(clip.r.dx())
                .unwrap_or(0)
                .saturating_mul(usize::try_from(clip.r.dy()).unwrap_or(0));
            let mut rows = Vec::with_capacity(area.saturating_mul(4));
            hook.blit(&cmd, &mut rows)?;
            // The rows into the destination image, where the software path
            // below puts its composite.  A hook hands back the scanout's
            // memory order (B, G, R, A to a pixel); an image stores
            // `0xRRGGBBAA`.
            let (client, store) = self.split(client_id)?;
            if let Some((rect, pixels)) = client.pixels_mut(store, dst_id) {
                let w = clip.r.width_usize();
                for (j, row) in rows.chunks_exact(w.max(1) * 4).enumerate() {
                    let y = i64::from(clip.r.min.y) + j as i64;
                    for (i, px) in row.chunks_exact(4).enumerate() {
                        let x = i64::from(clip.r.min.x) + i as i64;
                        if let Some(slot) =
                            pixel_index(rect, x, y).and_then(|at| pixels.get_mut(at))
                        {
                            *slot = u32::from_le_bytes([px[0], px[1], px[2], px[3]]).rotate_left(8);
                        }
                    }
                }
            }
            client.push_dirty(dst_id, clip.r);
            self.mirror_named_pixels(client_id, dst_id, clip.r);
            return Ok(());
        }

        if full_mask
            && dst_id != src_id
            && dst.format == PixelFormat::RGBA32
            && src.format == PixelFormat::RGBA32
            && !src.repl
            && !dst.repl
            && (op == OP_S || op == OP_SOVERD)
        {
            let w = clip.r.width_usize();
            let h = clip.r.height_usize();
            let sw = src.rect.width_usize();
            let sh = src.rect.height_usize();
            let dw = dst.rect.width_usize();
            let dh = dst.rect.height_usize();
            let sx0 = i64::from(clip.sp.x) - i64::from(src.rect.min.x);
            let sy0 = i64::from(clip.sp.y) - i64::from(src.rect.min.y);
            let dx0 = i64::from(clip.r.min.x) - i64::from(dst.rect.min.x);
            let dy0 = i64::from(clip.r.min.y) - i64::from(dst.rect.min.y);
            if sx0 >= 0
                && sy0 >= 0
                && dx0 >= 0
                && dy0 >= 0
                && (sx0 as usize) + w <= sw
                && (sy0 as usize) + h <= sh
                && (dx0 as usize) + w <= dw
                && (dy0 as usize) + h <= dh
            {
                let (sx0, sy0) = (sx0 as usize, sy0 as usize);
                let (client, store) = self.split(client_id)?;
                let src_pixels = if src_id == 0 {
                    let fb = Arc::make_mut(&mut client.fb);
                    core::mem::take(&mut fb.pixels)
                } else if let Some(image) = client.image_mut_in(store, src_id) {
                    core::mem::take(&mut image.pixels)
                } else {
                    Vec::new()
                };
                let mut wrote = false;
                if !src_pixels.is_empty()
                    && let Some((rect, dst_pixels)) = client.pixels_mut(store, dst_id)
                {
                    let dst_w = rect.width_usize();
                    let x0 = i64::from(clip.r.min.x) - i64::from(rect.min.x);
                    let y0 = i64::from(clip.r.min.y) - i64::from(rect.min.y);
                    if x0 >= 0
                        && y0 >= 0
                        && (x0 as usize) + w <= dst_w
                        && (y0 as usize) + h <= rect.height_usize()
                    {
                        let (x0, y0) = (x0 as usize, y0 as usize);
                        for j in 0..h {
                            let s_at = (sy0 + j) * sw + sx0;
                            let srow = &src_pixels[s_at..s_at + w];
                            let d_at = (y0 + j) * dst_w + x0;
                            let drow = &mut dst_pixels[d_at..d_at + w];
                            if op == OP_S {
                                drow.copy_from_slice(srow);
                            } else {
                                for (&s, d) in srow.iter().zip(drow.iter_mut()) {
                                    let sa = s & 0xFF;
                                    if sa == 0xFF {
                                        *d = s;
                                    } else if sa != 0 {
                                        let px = composite(
                                            OP_SOVERD,
                                            [
                                                (s >> 24) & 0xFF,
                                                (s >> 16) & 0xFF,
                                                (s >> 8) & 0xFF,
                                                sa,
                                            ],
                                            255,
                                            [
                                                (*d >> 24) & 0xFF,
                                                (*d >> 16) & 0xFF,
                                                (*d >> 8) & 0xFF,
                                                *d & 0xFF,
                                            ],
                                        );
                                        *d = (px[0] << 24)
                                            | (px[1] << 16)
                                            | (px[2] << 8)
                                            | px[3];
                                    }
                                }
                            }
                        }
                        wrote = true;
                    }
                }
                if src_id == 0 {
                    let fb = Arc::make_mut(&mut client.fb);
                    fb.pixels = src_pixels;
                } else if let Some(image) = client.image_mut_in(store, src_id) {
                    image.pixels = src_pixels;
                }
                if wrote {
                    client.push_dirty(dst_id, clip.r);
                    self.mirror_named_pixels(client_id, dst_id, clip.r);
                    return Ok(());
                }
            }
        }

        let out = {
            let (client, store) = self.split(client_id)?;
            composite_rect(
                client,
                store,
                op,
                &dst,
                &src,
                if full_mask { None } else { mask.as_ref() },
                &clip,
            )
        };
        let (client, store) = self.split(client_id)?;
        if let Some((rect, pixels)) = client.pixels_mut(store, dst_id) {
            let w = clip.r.width_usize();
            let h = clip.r.height_usize();
            let dst_w = rect.width_usize();
            let x0 = i64::from(clip.r.min.x) - i64::from(rect.min.x);
            let y0 = i64::from(clip.r.min.y) - i64::from(rect.min.y);
            if !out.is_empty()
                && w > 0
                && x0 >= 0
                && y0 >= 0
                && (x0 as usize) + w <= dst_w
                && (y0 as usize) + h <= rect.height_usize()
            {
                let (x0, y0) = (x0 as usize, y0 as usize);
                for (j, row) in out.chunks_exact(w).enumerate() {
                    let at = (y0 + j) * dst_w + x0;
                    pixels[at..at + w].copy_from_slice(row);
                }
            } else {
                for (j, row) in out.chunks_exact(w.max(1)).enumerate() {
                    let y = i64::from(clip.r.min.y) + j as i64;
                    for (i, &px) in row.iter().enumerate() {
                        let x = i64::from(clip.r.min.x) + i as i64;
                        if let Some(slot) =
                            pixel_index(rect, x, y).and_then(|at| pixels.get_mut(at))
                        {
                            *slot = px;
                        }
                    }
                }
            }
        }
        client.push_dirty(dst_id, clip.r);
        self.mirror_named_pixels(client_id, dst_id, clip.r);
        Ok(())
    }
}

impl Default for DrawDevice {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------------------
// libdraw primitives: Harvey devdraw.c `L p P e E` over libmemdraw geometry
// ---------------------------------------------------------------------------

/// The largest semidiameter or thickness `e`/`E` accepts.  Harvey's `int`
/// products (ellipse.c `a*a`) overflow past 46340, and this also bounds the
/// rows one message scans.
pub const MAX_SEMIAXIS: i32 = 0x7FFF;

/// One primitive's spans: each is a [`DrawDevice::memdraw`] through memopaque.
struct Painter<'a> {
    dev: &'a mut DrawDevice,
    client: u32,
    dst: u32,
    src: u32,
    err: Option<&'static str>,
}

impl memgeom::Sink for Painter<'_> {
    fn draw(&mut self, r: memgeom::Rect, sp: memgeom::Pt, op: u8) {
        if self.err.is_some() {
            return;
        }
        let r = Rect::from_coords(r.min.x, r.min.y, r.max.x, r.max.y);
        let sp = Point::new(sp.x, sp.y);
        if let Err(e) = self.dev.memdraw(self.client, self.dst, r, self.src, sp, None, op) {
            self.err = Some(e);
        }
    }
}

/// The work one `L p P e E` message may cost (an r9 bound; Harvey's DRAW
/// is a sleeping qlock, this one an MCS spin lock).  A span costs
/// [`SPAN_UNITS`] plus its pixels and a geometry loop step [`STEP_UNITS`];
/// a dry run counts them and a message over the budget is refused before
/// any pixel changes.  On the H8 review stress harness (release) a unit is
/// 0.5-1.5 ns: the costliest accepted message, a 65536-point `P` zig-zag,
/// holds DRAW 62 ms, and refusals return within 40 ms where the messages
/// would have held it up to 15.7 s (`p` of 65536 points, radius 20) or
/// 1.3 s (`P` with 65536 full-height edges).
pub const MAX_MESSAGE_UNITS: u64 = 1 << 26;
const SPAN_UNITS: u64 = 512;
const STEP_UNITS: u64 = 8;

/// A dry run of one primitive: counts its spans, their pixels and the
/// geometry's loop steps, and stops it once over [`MAX_MESSAGE_UNITS`].
#[derive(Default)]
struct Meter {
    units: u64,
}

impl Meter {
    fn charge(&mut self, units: u64) -> bool {
        self.units = self.units.saturating_add(units);
        self.units <= MAX_MESSAGE_UNITS
    }
}

impl memgeom::Sink for Meter {
    fn draw(&mut self, r: memgeom::Rect, _sp: memgeom::Pt, _op: u8) {
        let w = (i64::from(r.max.x) - i64::from(r.min.x)).max(0) as u64;
        let h = (i64::from(r.max.y) - i64::from(r.min.y)).max(0) as u64;
        self.charge(SPAN_UNITS.saturating_add(w.saturating_mul(h)));
    }

    fn work(&mut self, steps: u64) -> bool {
        self.charge(steps.saturating_mul(STEP_UNITS))
    }
}

const fn geom_rect(r: Rect) -> memgeom::Rect {
    memgeom::Rect::new(r.min.x, r.min.y, r.max.x, r.max.y)
}

fn geom_dst(m: &ImageMeta) -> memgeom::Dst {
    memgeom::Dst { rect: geom_rect(m.rect), clipr: geom_rect(m.clipr) }
}

fn geom_src(m: &ImageMeta) -> memgeom::Src {
    memgeom::Src { rect: geom_rect(m.rect), clipr: geom_rect(m.clipr), repl: m.repl }
}

/// devdraw.c `drawcoord` (1357): a 7-bit signed delta from `old`, or with
/// the top bit set a 23-bit signed absolute value in three bytes.
fn drawcoord(data: &[u8], at: &mut usize, old: i32) -> Option<i32> {
    let b = *data.get(*at)?;
    *at += 1;
    let mut x = i32::from(b & 0x7F);
    if b & 0x80 != 0 {
        let rest = data.get(*at..*at + 2)?;
        *at += 2;
        x |= i32::from(rest[0]) << 7 | i32::from(rest[1]) << 15;
        if x & 1 << 22 != 0 {
            x |= !0 << 23;
        }
    } else {
        if b & 0x40 != 0 {
            x |= !0 << 7;
        }
        x = x.wrapping_add(old);
    }
    Some(x)
}

/// The n+1 points of a `p`/`P` message, or None while it is incomplete.
fn poly_points(packet: &[u8]) -> Option<(Vec<memgeom::Pt>, usize)> {
    let n = usize::from(u16::from_le_bytes(packet.get(5..7)?.try_into().ok()?)) + 1;
    if packet.len() < 31 {
        return None;
    }
    let (mut at, mut ox, mut oy) = (31usize, 0, 0);
    let mut points = Vec::with_capacity(n);
    for _ in 0..n {
        ox = drawcoord(packet, &mut at, ox)?;
        oy = drawcoord(packet, &mut at, oy)?;
        points.push(memgeom::pt(ox, oy));
    }
    Some((points, at))
}

/// The length of the `p`/`P` message at the front of `pending`, if whole.
/// `scan` carries the progress over an incomplete message between writes.
fn poly_len(pending: &[u8], scan: &core::cell::Cell<(usize, usize)>) -> Option<usize> {
    if pending.len() < 31 {
        return None;
    }
    let coords = 2 * (usize::from(u16::from_le_bytes([pending[5], pending[6]])) + 1);
    let (mut at, mut done) = scan.get();
    if at == 0 {
        (at, done) = (31, 0);
    }
    while done < coords {
        let start = at;
        if drawcoord(pending, &mut at, 0).is_none() {
            scan.set((start, done));
            return None;
        }
        done += 1;
    }
    scan.set((0, 0));
    Some(at)
}

impl DrawDevice {
    fn meta_or(&self, client_id: u32, id: u32) -> Result<ImageMeta> {
        self.clients
            .get(&client_id)
            .and_then(|c| c.meta(&self.store, id))
            .ok_or(DrawError::BadImage(id).message())
    }

    /// Meter a primitive's geometry, refuse it over budget, else run it
    /// from `src` into `dst` and fold the dirty spans it pushed into one.
    fn paint(
        &mut self,
        client_id: u32,
        dst: u32,
        src: u32,
        f: impl Fn(&mut dyn memgeom::Sink),
    ) -> Result<()> {
        let mut meter = Meter::default();
        f(&mut meter);
        if meter.units > MAX_MESSAGE_UNITS {
            return Err("devdraw: draw message over the work budget");
        }
        let mark = self.client_mut_or(client_id)?.dirty.len();
        let mut painter = Painter { dev: self, client: client_id, dst, src, err: None };
        f(&mut painter);
        let err = painter.err;
        self.fold_dirty(client_id, mark);
        err.map_or(Ok(()), Err)
    }

    /// Fold the dirty rects pushed since `mark` into their bounding rect;
    /// one message's spans all name the same destination image.
    fn fold_dirty(&mut self, client_id: u32, mark: usize) {
        let Some(client) = self.clients.get_mut(&client_id) else { return };
        let spans = client.dirty.split_off(mark.min(client.dirty.len()));
        if let Some(bounds) = spans.into_iter().reduce(|(id, a), (_, b)| {
            let r = Rect::from_coords(
                a.min.x.min(b.min.x),
                a.min.y.min(b.min.y),
                a.max.x.max(b.max.x),
                a.max.y.max(b.max.y),
            );
            (id, r)
        }) {
            client.dirty.push(bounds);
        }
    }

    /// `L`, `p`/`P` and `e`/`E`, parsed in Harvey's order so the same
    /// errors win (devdraw.c 1605-1638, 1715-1740, 1848-1923).
    fn primitive(&mut self, client_id: u32, packet: &[u8]) -> Result<()> {
        match packet[0] {
            // L dstid[4] p0[8] p1[8] end0[4] end1[4] radius[4] srcid[4] sp[8]
            b'L' => {
                require_len(packet, 45)?;
                let dst_id = read_u32(packet, 1)?;
                let dst = geom_dst(&self.meta_or(client_id, dst_id)?);
                let p0 = memgeom::pt(read_i32(packet, 5)?, read_i32(packet, 9)?);
                let p1 = memgeom::pt(read_i32(packet, 13)?, read_i32(packet, 17)?);
                let (e0, e1) = (read_i32(packet, 21)?, read_i32(packet, 25)?);
                let radius = read_i32(packet, 29)?;
                if radius < 0 {
                    return Err("devdraw: negative line width");
                }
                let src_id = read_u32(packet, 33)?;
                let src = geom_src(&self.meta_or(client_id, src_id)?);
                let sp = memgeom::pt(read_i32(packet, 37)?, read_i32(packet, 41)?);
                let op = self.take_op(client_id)?;
                self.paint(client_id, dst_id, src_id, |s| {
                    memgeom::line(s, &dst, p0, p1, e0, e1, radius, &src, sp, op);
                })
            }
            // p/P dstid[4] n[2] end0[4] end1[4] radius[4] srcid[4] sp[8] p0 dp...
            b'p' | b'P' => {
                if packet.len() < 31 {
                    return Err(DrawError::Truncated.message());
                }
                let filled = packet[0] == b'P';
                let dst_id = read_u32(packet, 1)?;
                let dmeta = self.meta_or(client_id, dst_id)?;
                let (e0, e1) = (read_i32(packet, 7)?, read_i32(packet, 11)?);
                let radius = if filled { 0 } else { read_i32(packet, 15)? };
                if radius < 0 {
                    return Err("devdraw: negative polygon line width");
                }
                let src_id = read_u32(packet, 19)?;
                let src = geom_src(&self.meta_or(client_id, src_id)?);
                let sp = memgeom::pt(read_i32(packet, 23)?, read_i32(packet, 27)?);
                let Some((points, len)) = poly_points(packet) else {
                    return Err(DrawError::Truncated.message());
                };
                require_len(packet, len)?;
                let op = self.take_op(client_id)?;
                // fillpoly scans dst->clipr; ∩ dst->r is the same set of
                // rows for every image whose clipr lies inside its rect and
                // bounds the scan for replicated ones.
                let mut dst = geom_dst(&dmeta);
                let bounded = dmeta.clipr.intersect(dmeta.rect).unwrap_or_default();
                let fill_dst = memgeom::Dst { rect: dst.rect, clipr: geom_rect(bounded) };
                if filled {
                    dst = fill_dst;
                }
                self.paint(client_id, dst_id, src_id, |s| {
                    if filled {
                        memgeom::fillpoly(s, &dst, &points, e0, sp, op);
                    } else {
                        memgeom::poly(s, &dst, &points, e0, e1, radius, &src, sp, op);
                    }
                })
            }
            // e/E dstid[4] srcid[4] c[8] a[4] b[4] thick[4] sp[8] alpha[4] phi[4]
            _ => {
                require_len(packet, 45)?;
                let dst_id = read_u32(packet, 1)?;
                let dst = geom_dst(&self.meta_or(client_id, dst_id)?);
                let src_id = read_u32(packet, 5)?;
                self.meta_or(client_id, src_id)?;
                let c = memgeom::pt(read_i32(packet, 9)?, read_i32(packet, 13)?);
                let (a, b) = (read_i32(packet, 17)?, read_i32(packet, 21)?);
                if a < 0 || b < 0 {
                    return Err("devdraw: invalid ellipse semidiameter");
                }
                let thick = read_i32(packet, 25)?;
                if thick < 0 {
                    return Err("devdraw: negative ellipse thickness");
                }
                if a > MAX_SEMIAXIS || b > MAX_SEMIAXIS || thick > MAX_SEMIAXIS {
                    return Err("devdraw: ellipse too large");
                }
                let sp = memgeom::pt(read_i32(packet, 29)?, read_i32(packet, 33)?);
                let t = if packet[0] == b'E' { -1 } else { thick };
                // A set top bit asks for an arc; bit 30 keeps alpha negative.
                let mut alpha = read_u32(packet, 37)?;
                let is_arc = alpha & 1 << 31 != 0;
                if is_arc && alpha & 1 << 30 == 0 {
                    alpha &= !(1 << 31);
                }
                let phi = read_i32(packet, 41)?;
                let op = self.take_op(client_id)?;
                self.paint(client_id, dst_id, src_id, |s| {
                    if is_arc {
                        memgeom::arc(s, &dst, c, a, b, t, sp, alpha as i32, phi, op);
                    } else {
                        memgeom::ellipse(s, &dst, c, a, b, t, sp, op);
                    }
                })
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Font cache: Harvey devdraw.c `i l s x` and `drawchar`
// ---------------------------------------------------------------------------

/// devdraw.c `'i'`: at most 4096 glyphs per cache image.
pub const MAX_FONT_CHARS: u32 = 4096;
/// The glyph slots one client may hold across its cache images (an r9
/// bound; Harvey has none): 16 full caches, 768 KiB of [`FontChar`]s.
pub const MAX_CLIENT_FONT_CHARS: usize = 16 * MAX_FONT_CHARS as usize;

/// devdraw.c `FChar` (107): one cached glyph cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FontChar {
    pub minx: i32,
    pub maxx: i32,
    pub miny: u8,
    pub maxy: u8,
    pub left: i8,
    pub width: u8,
}

/// The `i` state of a cache image: a fixed array sized once, as Harvey's
/// `malloc(ni*sizeof(FChar))`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct FontCache {
    pub ascent: u8,
    pub chars: Box<[FontChar]>,
}

impl DrawClient {
    /// The font cache `i` made of image `id`, if any.
    pub fn font(&self, id: u32) -> Option<&FontCache> {
        self.images.get(&id)?.font.as_ref()
    }

    /// Swap image `id`'s clip rectangle, returning the old one.
    fn swap_clipr(&mut self, store: &mut ImageStore, id: u32, clipr: Rect) -> Option<Rect> {
        let slot = if id == 0 {
            &mut self.screen.clipr
        } else {
            &mut store.get_mut(self.images.get(&id)?.handle)?.clipr
        };
        Some(core::mem::replace(slot, clipr))
    }
}

/// devdraw.c `drawrectangle`: four words, unchecked.
fn raw_rect(packet: &[u8], at: usize) -> Result<Rect> {
    Ok(Rect::from_coords(
        read_i32(packet, at)?,
        read_i32(packet, at + 4)?,
        read_i32(packet, at + 8)?,
        read_i32(packet, at + 12)?,
    ))
}

/// One `s`/`x` message, parsed.
struct StringMsg {
    dst: u32,
    src: u32,
    font: u32,
    p: Point,
    sp: Point,
    bg: Option<(u32, Point)>,
}

impl DrawDevice {
    /// `i`, `l`, `s` and `x` (devdraw.c 1662-1713, 1949-2014).
    fn font_op(&mut self, client_id: u32, packet: &[u8]) -> Result<()> {
        match packet[0] {
            // i fontid[4] nchars[4] ascent[1]
            b'i' => {
                require_len(packet, 10)?;
                let id = read_u32(packet, 1)?;
                if id == 0 {
                    return Err("devdraw: cannot use display as font");
                }
                self.meta_or(client_id, id)?;
                let n = read_u32(packet, 5)?;
                if n == 0 || n > MAX_FONT_CHARS {
                    return Err("devdraw: bad font size (4096 chars max)");
                }
                let client = self.client_mut_or(client_id)?;
                let held: usize = client
                    .images
                    .iter()
                    .filter(|(k, _)| **k != id)
                    .filter_map(|(_, e)| e.font.as_ref())
                    .map(|f| f.chars.len())
                    .sum();
                if held + n as usize > MAX_CLIENT_FONT_CHARS {
                    return Err("devdraw: no memory for font");
                }
                let chars = alloc::vec![FontChar::default(); n as usize].into_boxed_slice();
                if let Some(entry) = client.images.get_mut(&id) {
                    entry.font = Some(FontCache { ascent: packet[9], chars });
                }
                Ok(())
            }
            // l fontid[4] srcid[4] index[2] R[16] P[8] left[1] width[1]
            b'l' => {
                require_len(packet, 37)?;
                let font_id = read_u32(packet, 1)?;
                self.meta_or(client_id, font_id)?;
                let n = self
                    .clients
                    .get(&client_id)
                    .and_then(|c| c.font(font_id))
                    .map_or(0, |f| f.chars.len());
                if n == 0 {
                    return Err("devdraw: image not a font");
                }
                let src_id = read_u32(packet, 5)?;
                self.meta_or(client_id, src_id)?;
                let ci = usize::from(u16::from_le_bytes([packet[9], packet[10]]));
                if ci >= n {
                    return Err("devdraw: character index out of range");
                }
                let r = raw_rect(packet, 11)?;
                let p = Point::new(read_i32(packet, 27)?, read_i32(packet, 31)?);
                // memdraw(font->image, r, src, p, memopaque, p, S): the client op stays.
                self.memdraw(client_id, font_id, r, src_id, p, None, OP_S)?;
                let client = self.client_mut_or(client_id)?;
                if let Some(slot) = client
                    .images
                    .get_mut(&font_id)
                    .and_then(|e| e.font.as_mut())
                    .and_then(|f| f.chars.get_mut(ci))
                {
                    *slot = FontChar {
                        minx: r.min.x,
                        maxx: r.max.x,
                        miny: r.min.y as u8,
                        maxy: r.max.y as u8,
                        left: packet[35] as i8,
                        width: packet[36],
                    };
                }
                Ok(())
            }
            // s dstid[4] srcid[4] fontid[4] P[8] clipr[16] sp[8] ni[2] index[2n];
            // x adds bgid[4] bgpt[8] before the indices
            _ => {
                let head = if packet[0] == b'x' { 59 } else { 47 };
                if packet.len() < head {
                    return Err(DrawError::Truncated.message());
                }
                let dst = read_u32(packet, 1)?;
                self.meta_or(client_id, dst)?;
                let src = read_u32(packet, 5)?;
                self.meta_or(client_id, src)?;
                let font = read_u32(packet, 9)?;
                let font_dy = self.meta_or(client_id, font)?.rect.dy();
                if self
                    .clients
                    .get(&client_id)
                    .and_then(|c| c.font(font))
                    .is_none_or(|f| f.chars.is_empty())
                {
                    return Err("devdraw: image not a font");
                }
                let ni = usize::from(u16::from_le_bytes([packet[45], packet[46]]));
                require_len(packet, head + 2 * ni)?;
                let index = &packet[head..];
                let bg = if head == 59 {
                    let q = Point::new(read_i32(packet, 51)?, read_i32(packet, 55)?);
                    Some((read_u32(packet, 47)?, q))
                } else {
                    None
                };
                let msg = StringMsg {
                    dst,
                    src,
                    font,
                    p: Point::new(read_i32(packet, 13)?, read_i32(packet, 17)?),
                    sp: Point::new(read_i32(packet, 37)?, read_i32(packet, 41)?),
                    bg,
                };
                // dst->clipr = r for the message, restored after it.
                let clipr = raw_rect(packet, 21)?;
                let (client, store) = self.split(client_id)?;
                let saved = client.swap_clipr(store, dst, clipr);
                let op = self.take_op(client_id)?;
                let mark = self.client_mut_or(client_id)?.dirty.len();
                // The cache leaves the table for the message instead of being
                // copied; memdraw reads the cache image, never the glyph table.
                let client = self.client_mut_or(client_id)?;
                let cache =
                    client.images.get_mut(&font).and_then(|e| e.font.take()).unwrap_or_default();
                let result = self.string(client_id, &msg, &cache, font_dy, index, op);
                if let Some(client) = self.clients.get_mut(&client_id) {
                    if let Some(entry) = client.images.get_mut(&font) {
                        entry.font = Some(cache);
                    }
                    if let Some(old) = saved {
                        client.swap_clipr(&mut self.store, dst, old);
                    }
                }
                self.fold_dirty(client_id, mark);
                result
            }
        }
    }

    /// The body of `s`/`x` with the message clipr installed on `dst`:
    /// metered first (a span per glyph plus its visible pixels, as for the
    /// primitives), then drawn.  `index` holds the 2-byte glyph indices.
    fn string(
        &mut self,
        client_id: u32,
        m: &StringMsg,
        font: &FontCache,
        font_dy: i32,
        index: &[u8],
        op: u8,
    ) -> Result<()> {
        let glyphs =
            || index.chunks_exact(2).map(|c| usize::from(u16::from_le_bytes([c[0], c[1]])));
        let ascent = i32::from(font.ascent);
        let cell = |q: Point, fc: &FontChar| {
            let (miny, maxy) = (i32::from(fc.miny), i32::from(fc.maxy));
            let x0 = q.x + i32::from(fc.left);
            let y0 = q.y - (ascent - miny);
            Rect::from_coords(x0, y0, x0 + (fc.maxx - fc.minx), y0 + (maxy - miny))
        };
        let dmeta = self.meta_or(client_id, m.dst)?;
        let clip = dmeta.clipr.intersect(dmeta.rect);
        let visible = |r: Rect| {
            clip.and_then(|c| c.intersect(r))
                .map_or(0, |v| v.width_usize() as u64 * v.height_usize() as u64)
        };
        let mut meter = Meter::default();
        let mut bg_rect = None;
        if let Some((bg, _)) = m.bg {
            self.meta_or(client_id, bg)?;
            let top = m.p.y - ascent;
            let mut r = Rect::from_coords(m.p.x, top, m.p.x, top + font_dy);
            for ci in glyphs() {
                let fc = font.chars.get(ci).ok_or("devdraw: character index out of range")?;
                r.max.x += i32::from(fc.width);
            }
            meter.charge(SPAN_UNITS + visible(r));
            bg_rect = Some(r);
        }
        let mut q = m.p;
        for ci in glyphs() {
            // A bad index stops here when drawn, so it stops the count too.
            let Some(fc) = font.chars.get(ci) else { break };
            meter.charge(SPAN_UNITS + visible(cell(q, fc)));
            q.x += i32::from(fc.width);
        }
        if meter.units > MAX_MESSAGE_UNITS {
            return Err("devdraw: draw message over the work budget");
        }
        if let (Some(r), Some((bg, q))) = (bg_rect, m.bg) {
            self.memdraw(client_id, m.dst, r, bg, q, None, op)?;
        }
        let (mut q, mut sp) = (m.p, m.sp);
        for ci in glyphs() {
            let fc = *font.chars.get(ci).ok_or("devdraw: character index out of range")?;
            // drawchar: the glyph cell, the cache image as mask at (minx, miny).
            let sp1 = Point::new(sp.x + i32::from(fc.left), sp.y + i32::from(fc.miny));
            let mask = Some((m.font, Point::new(fc.minx, i32::from(fc.miny))));
            self.memdraw(client_id, m.dst, cell(q, &fc), m.src, sp1, mask, op)?;
            q.x += i32::from(fc.width);
            sp.x += i32::from(fc.width);
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------------
// Packet helpers
// ---------------------------------------------------------------------------

fn require_len(packet: &[u8], len: usize) -> Result<()> {
    if packet.len() != len {
        return Err(DrawError::Truncated.message());
    }
    Ok(())
}

fn read_u32(packet: &[u8], off: usize) -> Result<u32> {
    let bytes = packet.get(off..off + 4).ok_or("devdraw: short draw message")?;
    Ok(u32::from_le_bytes(bytes.try_into().expect("4")))
}

fn read_i32(packet: &[u8], off: usize) -> Result<i32> {
    let bytes = packet.get(off..off + 4).ok_or("devdraw: short draw message")?;
    Ok(i32::from_le_bytes(bytes.try_into().expect("4")))
}

fn read_rect(packet: &[u8], off: usize) -> Result<Rect> {
    let min_x = read_i32(packet, off)?;
    let min_y = read_i32(packet, off + 4)?;
    let max_x = read_i32(packet, off + 8)?;
    let max_y = read_i32(packet, off + 12)?;
    if max_x < min_x || max_y < min_y {
        return Err(DrawError::BadRect.message());
    }
    Ok(Rect::from_coords(min_x, min_y, max_x, max_y))
}

/// Harvey devdraw.c 1467: `b` id[4] screenid[4] refresh[1] chan[4] repl[1]
/// R[16] clipR[16] color[4].  Harvey reads screenid with BGSHORT, so only
/// its low 16 bits count.
fn parse_alloc(packet: &[u8]) -> Result<AllocSpec> {
    require_len(packet, 51)?;
    Ok(AllocSpec {
        id: read_u32(packet, 1)?,
        screen_id: u16::from_le_bytes([packet[5], packet[6]]),
        chan: read_u32(packet, 10)?,
        repl: packet[14] != 0,
        rect: read_rect(packet, 15)?,
        clipr: read_rect(packet, 31)?,
        color: read_u32(packet, 47)?,
    })
}

/// The length of the complete packet at the front of `pending`, if any.
fn packet_len(client: &DrawClient, store: &ImageStore, pending: &[u8]) -> Result<Option<usize>> {
    let Some(&op) = pending.first() else { return Ok(None) };
    let len = match op {
        b'b' => 51,
        b'c' => 22,
        b'd' => 45,
        b'D' => 2,
        b'L' | b'e' | b'E' => 45,
        b'p' | b'P' => match poly_len(pending, &client.poly_scan) {
            Some(len) => len,
            None => return Ok(None),
        },
        b'i' => 10,
        b'l' => 37,
        b's' | b'x' => {
            if pending.len() < 47 {
                return Ok(None);
            }
            let head = if op == b'x' { 59 } else { 47 };
            head + 2 * usize::from(u16::from_le_bytes([pending[45], pending[46]]))
        }
        b'f' => 5,
        b'o' => 21,
        b'O' => 2,
        b'r' => 21,
        b'v' => 1,
        b'n' => {
            if pending.len() < 6 {
                return Ok(None);
            }
            6 + pending[5] as usize
        }
        b'N' => {
            if pending.len() < 7 {
                return Ok(None);
            }
            7 + pending[6] as usize
        }
        b'y' => {
            if pending.len() < 21 {
                return Ok(None);
            }
            let id = read_u32(pending, 1)?;
            let r = read_rect(pending, 5)?;
            let Some(meta) = client.meta(store, id) else {
                return Err(DrawError::BadImage(id).message());
            };
            if r.is_empty()
                || r.min.x < meta.rect.min.x
                || r.min.y < meta.rect.min.y
                || r.max.x > meta.rect.max.x
                || r.max.y > meta.rect.max.y
            {
                return Err(DrawError::BadRect.message());
            }
            meta.format
                .data_len(r)
                .and_then(|bytes| 21usize.checked_add(bytes))
                .ok_or(DrawError::BadRect.message())?
        }
        b'Y' => {
            if pending.len() < 21 {
                return Ok(None);
            }
            let id = read_u32(pending, 1)?;
            let r = read_rect(pending, 5)?;
            let Some(meta) = client.meta(store, id) else {
                return Err(DrawError::BadImage(id).message());
            };
            if r.is_empty()
                || r.min.x < meta.rect.min.x
                || r.min.y < meta.rect.min.y
                || r.max.x > meta.rect.max.x
                || r.max.y > meta.rect.max.y
            {
                return Err(DrawError::BadRect.message());
            }
            let bpl = bytes_per_line(r, meta.format.depth());
            let out_len = meta.format.data_len(r).ok_or(DrawError::BadRect.message())?;
            match compressed_consumed(&pending[21..], out_len, bpl) {
                Some(used) => 21usize.checked_add(used).ok_or(DrawError::BadRect.message())?,
                None => return Ok(None),
            }
        }
        other => return Err(DrawError::Unsupported(other).message()),
    };
    Ok((pending.len() >= len).then_some(len))
}

fn push_i32(buf: &mut Vec<u8>, value: i32) {
    buf.extend_from_slice(&value.to_le_bytes());
}

// ---------------------------------------------------------------------------
// Pixel conversion and software memdraw
// ---------------------------------------------------------------------------

/// One image's stored rectangle and row-major `0xRRGGBBAA` pixels.
struct PixelView<'a> {
    rect: Rect,
    pixels: &'a [u32],
}

impl PixelView<'_> {
    fn at(&self, x: i64, y: i64) -> u32 {
        pixel_index(self.rect, x, y).and_then(|at| self.pixels.get(at)).copied().unwrap_or(0)
    }
}

fn pixel_index(rect: Rect, x: i64, y: i64) -> Option<usize> {
    let (col, row) = (x - i64::from(rect.min.x), y - i64::from(rect.min.y));
    if col < 0 || row < 0 || col >= i64::from(rect.dx()) || row >= i64::from(rect.dy()) {
        return None;
    }
    (row as usize).checked_mul(rect.width_usize())?.checked_add(col as usize)
}

/// What `drawclip` reads from one image.
#[derive(Clone, Copy)]
struct Geom {
    rect: Rect,
    clipr: Rect,
    repl: bool,
}

impl Geom {
    fn of(meta: &ImageMeta) -> Self {
        Self { rect: meta.rect, clipr: meta.clipr, repl: meta.repl }
    }
}

/// libmemdraw `memopaque` (draw.c:80-96), the mask of a draw naming none.
const OPAQUE_MASK: Geom = Geom {
    rect: Rect::from_coords(0, 0, 1, 1),
    clipr: Rect::from_coords(-0x3FF_FFFF, -0x3FF_FFFF, 0x3FF_FFFF, 0x3FF_FFFF),
    repl: true,
};

/// The clipped destination rectangle and the source and mask points
/// matching its minimum, each inside its image's rectangle.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DrawClip {
    r: Rect,
    sp: Point,
    mp: Point,
}

/// A rectangle in i64 so clipping arithmetic cannot overflow.
#[derive(Clone, Copy)]
struct Span {
    min_x: i64,
    min_y: i64,
    max_x: i64,
    max_y: i64,
}

impl Span {
    fn of(r: Rect) -> Self {
        Self {
            min_x: r.min.x.into(),
            min_y: r.min.y.into(),
            max_x: r.max.x.into(),
            max_y: r.max.y.into(),
        }
    }

    fn at(x: i64, y: i64, dx: i64, dy: i64) -> Self {
        Self { min_x: x, min_y: y, max_x: x + dx, max_y: y + dy }
    }

    fn dx(&self) -> i64 {
        self.max_x - self.min_x
    }

    fn dy(&self) -> i64 {
        self.max_y - self.min_y
    }

    /// libdraw `rectclip`: false unless the two overlap (`rectXrect`).
    fn clip(&mut self, b: Rect) -> bool {
        let b = Span::of(b);
        if !(self.min_x < b.max_x
            && b.min_x < self.max_x
            && self.min_y < b.max_y
            && b.min_y < self.max_y)
        {
            return false;
        }
        self.min_x = self.min_x.max(b.min_x);
        self.min_y = self.min_y.max(b.min_y);
        self.max_x = self.max_x.min(b.max_x);
        self.max_y = self.max_y.min(b.max_y);
        true
    }
}

/// libdraw `drawreplxy`.
fn replxy(min: i32, max: i32, x: i64) -> i64 {
    let (min, max) = (i64::from(min), i64::from(max));
    if max <= min { min } else { min + (x - min).rem_euclid(max - min) }
}

/// libmemdraw `drawclip` (draw.c:228-316).
fn drawclip(dst: Geom, r: Rect, src: Geom, p0: Point, mask: Geom, p1: Point) -> Option<DrawClip> {
    if r.is_empty() {
        return None;
    }
    let split = p0 != p1;
    let mut dr = Span::of(r);
    if !dr.clip(dst.rect) || !dr.clip(dst.clipr) {
        return None;
    }
    let (ox, oy) = (dr.min_x - i64::from(r.min.x), dr.min_y - i64::from(r.min.y));
    let (mut p1x, mut p1y) = (i64::from(p1.x) + ox, i64::from(p1.y) + oy);
    let (p0x, p0y) = (i64::from(p0.x) + ox, i64::from(p0.y) + oy);
    let mut sr = Span::at(p0x, p0y, dr.dx(), dr.dy());
    if (!src.repl && !sr.clip(src.rect)) || !sr.clip(src.clipr) {
        return None;
    }
    if split {
        p1x += sr.min_x - p0x;
        p1y += sr.min_y - p0y;
        let omr = Span::at(p1x, p1y, sr.dx(), sr.dy());
        let mut mr = omr;
        if (!mask.repl && !mr.clip(mask.rect)) || !mr.clip(mask.clipr) {
            return None;
        }
        sr.min_x += mr.min_x - omr.min_x;
        sr.min_y += mr.min_y - omr.min_y;
        sr.max_x += mr.max_x - omr.max_x;
        sr.max_y += mr.max_y - omr.max_y;
        (p1x, p1y) = (mr.min_x, mr.min_y);
    } else {
        if (!mask.repl && !sr.clip(mask.rect)) || !sr.clip(mask.clipr) {
            return None;
        }
        (p1x, p1y) = (sr.min_x, sr.min_y);
    }
    let (ddx, ddy) = (dr.min_x - p0x, dr.min_y - p0y);
    let out = Span::at(sr.min_x + ddx, sr.min_y + ddy, sr.dx(), sr.dy());
    let (mut sx, mut sy) = (sr.min_x, sr.min_y);
    if src.repl {
        sx = replxy(src.rect.min.x, src.rect.max.x, sx);
        sy = replxy(src.rect.min.y, src.rect.max.y, sy);
    }
    let mx = replxy(mask.rect.min.x, mask.rect.max.x, p1x);
    let my = replxy(mask.rect.min.y, mask.rect.max.y, p1y);
    let i = |v: i64| i32::try_from(v).ok();
    let r = Rect::from_coords(i(out.min_x)?, i(out.min_y)?, i(out.max_x)?, i(out.max_y)?);
    if r.is_empty() {
        return None;
    }
    Some(DrawClip { r, sp: Point::new(i(sx)?, i(sy)?), mp: Point::new(i(mx)?, i(my)?) })
}

/// The pixel of a 1×1 replicated image (memimagedraw's `Simplesrc`/`Simplemask`).
fn simple_pixel(client: &DrawClient, store: &ImageStore, meta: &ImageMeta) -> Option<u32> {
    (meta.repl && meta.rect.dx() == 1 && meta.rect.dy() == 1)
        .then(|| client.pixel_in(store, meta.id, meta.rect.min.x, meta.rect.min.y))
        .flatten()
}

/// `pixelbits(..) == ~0`: every bit of a `depth`-bit pixel set.
const fn all_ones(depth: u32) -> u32 {
    if depth >= 32 { u32::MAX } else { (1 << depth) - 1 }
}

/// draw.c `MUL`: `a*b/255` rounded to nearest.
const fn mul(a: u32, b: u32) -> u32 {
    let t = a * b + 128;
    (t + (t >> 8)) >> 8
}

/// draw.c `MUL2`: `(u*v + x*y)/255`, rounded once.
const fn mul2(u: u32, v: u32, x: u32, y: u32) -> u32 {
    let t = u * v + x * y + 128;
    (t + (t >> 8)) >> 8
}

/// One pixel of the byte-path calculators (draw.c:810-1049): `s` and `d`
/// are premultiplied r,g,b,a, `m` the mask coverage.  Results are stored
/// as `uchar`, so channels wrap exactly as memdraw's do.
fn composite(op: u8, s: [u32; 4], m: u32, d: [u32; 4]) -> [u32; 4] {
    let (sa, da) = (s[3], d[3]);
    let out = match op {
        OP_CLEAR => [0; 4],
        OP_D => d,
        OP_DOUTS | OP_DINS => {
            let fd = mul(sa, m);
            let fd = if op == OP_DOUTS { 255 - fd } else { fd };
            d.map(|c| mul(fd, c))
        }
        OP_SOUTD | OP_SIND | OP_S => {
            let fs = match op {
                OP_S => m,
                OP_SOUTD => mul(m, 255 - da),
                _ => mul(m, da),
            };
            s.map(|c| mul(fs, c))
        }
        OP_SOVERD => {
            let fd = 255 - mul(sa, m);
            core::array::from_fn(|i| mul2(m, s[i], fd, d[i]))
        }
        _ => {
            let fs = if op == OP_SATOPD { mul(m, da) } else { mul(m, 255 - da) };
            let fd = match op {
                OP_DOVERS => 255,
                OP_DATOPS => mul(sa, m),
                _ => 255 - mul(sa, m),
            };
            core::array::from_fn(|i| mul2(fs, s[i], fd, d[i]))
        }
    };
    out.map(|c| c & 0xFF)
}

/// How memdraw's readers see one stored pixel: channels a format lacks read
/// as 0 (r,g,b) or 255 (alpha), and a grey destination reads colour as RGB2K.
#[derive(Clone, Copy)]
struct Reader {
    no_colour: bool,
    grey: bool,
}

impl Reader {
    fn new(format: PixelFormat, grey: bool) -> Self {
        let no_colour = !format.has(CRED) && !format.has(CGREY) && !format.has(CMAP);
        Self { no_colour, grey }
    }

    fn read(self, px: u32) -> [u32; 4] {
        let (mut r, mut g, mut b) = (px >> 24, (px >> 16) & 0xFF, (px >> 8) & 0xFF);
        if self.no_colour {
            (r, g, b) = (0, 0, 0);
        }
        if self.grey {
            let k = rgb2k(r, g, b);
            (r, g, b) = (k, k, k);
        }
        [r, g, b, px & 0xFF]
    }
}

/// Mask coverage (draw.c:711-731): the alpha channel, else the grey value.
fn coverage(format: PixelFormat, reader: Reader, px: u32) -> u32 {
    let [r, g, b, a] = reader.read(px);
    if format.has(CALPHA) { a } else { rgb2k(r, g, b) }
}

/// How a computed pixel is stored, as the destination's `writebyte` would.
#[derive(Clone, Copy)]
enum Store {
    Exact,
    Opaque,
    Normalize,
}

impl Store {
    fn of(format: PixelFormat) -> Self {
        let bytes = [24u32, 16, 8, 0].iter().all(|&s| {
            let c = (format.chan() >> s) & 0xFF;
            c == 0 || c & 15 == 8
        });
        if !bytes || format.has(CMAP) || !(format.has(CRED) || format.has(CGREY)) {
            Store::Normalize
        } else if format.has(CALPHA) {
            Store::Exact
        } else {
            Store::Opaque
        }
    }

    fn put(self, format: PixelFormat, cmap: &[u8], [r, g, b, a]: [u32; 4]) -> u32 {
        let px = (r << 24) | (g << 16) | (b << 8) | a;
        match self {
            Store::Exact => px,
            Store::Opaque => px | 0xFF,
            Store::Normalize => format.normalize(px, cmap),
        }
    }
}

/// memimagedraw's software path over a clipped draw: the new destination
/// pixels of `clip.r`, row-major.
fn composite_rect(
    client: &DrawClient,
    store: &ImageStore,
    op: u8,
    dst: &ImageMeta,
    src: &ImageMeta,
    mask: Option<&ImageMeta>,
    clip: &DrawClip,
) -> Vec<u32> {
    let (Some(dv), Some(sv)) = (client.view(store, dst.id), client.view(store, src.id)) else {
        return Vec::new();
    };
    if mask.is_none()
        && dst.format == PixelFormat::RGBA32
        && src.format == PixelFormat::RGBA32
        && !src.repl
        && !dst.repl
        && (op == OP_S || op == OP_SOVERD)
    {
        let w = clip.r.width_usize();
        let h = clip.r.height_usize();
        let sw = sv.rect.width_usize();
        let sh = sv.rect.height_usize();
        let dw = dv.rect.width_usize();
        let dh = dv.rect.height_usize();
        let sx0 = i64::from(clip.sp.x) - i64::from(sv.rect.min.x);
        let sy0 = i64::from(clip.sp.y) - i64::from(sv.rect.min.y);
        let dx0 = i64::from(clip.r.min.x) - i64::from(dv.rect.min.x);
        let dy0 = i64::from(clip.r.min.y) - i64::from(dv.rect.min.y);
        if sx0 >= 0
            && sy0 >= 0
            && dx0 >= 0
            && dy0 >= 0
            && (sx0 as usize) + w <= sw
            && (sy0 as usize) + h <= sh
            && (dx0 as usize) + w <= dw
            && (dy0 as usize) + h <= dh
        {
            let (sx0, sy0, dx0, dy0) = (sx0 as usize, sy0 as usize, dx0 as usize, dy0 as usize);
            let mut out = Vec::with_capacity(w * h);
            for j in 0..h {
                let s_at = (sy0 + j) * sw + sx0;
                let srow = &sv.pixels[s_at..s_at + w];
                if op == OP_S {
                    out.extend_from_slice(srow);
                } else {
                    let d_at = (dy0 + j) * dw + dx0;
                    let drow = &dv.pixels[d_at..d_at + w];
                    for (&s, &d) in srow.iter().zip(drow) {
                        let sa = s & 0xFF;
                        if sa == 0xFF {
                            out.push(s);
                        } else if sa == 0 {
                            out.push(d);
                        } else {
                            let px = composite(
                                OP_SOVERD,
                                [(s >> 24) & 0xFF, (s >> 16) & 0xFF, (s >> 8) & 0xFF, sa],
                                255,
                                [(d >> 24) & 0xFF, (d >> 16) & 0xFF, (d >> 8) & 0xFF, d & 0xFF],
                            );
                            out.push((px[0] << 24) | (px[1] << 16) | (px[2] << 8) | px[3]);
                        }
                    }
                }
            }
            return out;
        }
    }
    let mv = mask.and_then(|m| Some((m, client.view(store, m.id)?)));
    let grey = dst.format.has(CGREY);
    let (sread, dread) = (Reader::new(src.format, grey), Reader::new(dst.format, false));
    let mread = mask.map(|m| Reader::new(m.format, false));
    let put = Store::of(dst.format);
    let wrap = |g: &ImageMeta, start: i32, off: i64, x: bool| {
        let v = i64::from(start) + off;
        match (g.repl, x) {
            (false, _) => v,
            (true, true) => replxy(g.rect.min.x, g.rect.max.x, v),
            (true, false) => replxy(g.rect.min.y, g.rect.max.y, v),
        }
    };
    let (w, h) = (clip.r.width_usize(), clip.r.height_usize());
    let mut out = Vec::with_capacity(w * h);
    for j in 0..h as i64 {
        let y = i64::from(clip.r.min.y) + j;
        let sy = wrap(src, clip.sp.y, j, false);
        let my = mask.map_or(0, |m| wrap(m, clip.mp.y, j, false));
        for i in 0..w as i64 {
            let x = i64::from(clip.r.min.x) + i;
            let s = sread.read(sv.at(wrap(src, clip.sp.x, i, true), sy));
            let m = match (&mv, mread) {
                (Some((meta, view)), Some(reader)) => {
                    coverage(meta.format, reader, view.at(wrap(meta, clip.mp.x, i, true), my))
                }
                _ => 255,
            };
            let d = dread.read(dv.at(x, y));
            out.push(put.put(dst.format, &client.colormap, composite(op, s, m, d)));
        }
    }
    out
}

/// Plan 9's compressed image stream (`_cloadmemimage`): a literal run is
/// `128 + count - 1` followed by count bytes; a match is one control byte
/// `(len - 3) << 2 | (offset >> 8)`, one low offset byte, and copies
/// `len` bytes from the 1024-byte ring window.
const NMEM: usize = 1024;
const NMATCH: usize = 3;

fn compressed_consumed(input: &[u8], out_len: usize, bpl: usize) -> Option<usize> {
    let mut mem = [0u8; NMEM];
    let mut memp = 0usize;
    let mut produced = 0usize;
    let mut row_pos = 0usize;
    let mut at = 0usize;
    while produced < out_len {
        let control = *input.get(at)?;
        at += 1;
        if control >= 128 {
            let count = control as usize - 128 + 1;
            for _ in 0..count {
                let byte = *input.get(at)?;
                at += 1;
                if row_pos == bpl {
                    row_pos = 0;
                }
                if produced >= out_len {
                    return None;
                }
                mem[memp] = byte;
                memp = (memp + 1) % NMEM;
                produced += 1;
                row_pos += 1;
            }
        } else {
            let low = *input.get(at)? as usize;
            at += 1;
            let offset = low + ((control as usize & 3) << 8) + 1;
            let count = (control as usize >> 2) + NMATCH;
            let mut omemp =
                if memp < offset { (memp + NMEM - offset) % NMEM } else { memp - offset };
            for _ in 0..count {
                if produced >= out_len {
                    return None;
                }
                let byte = mem[omemp];
                mem[memp] = byte;
                memp = (memp + 1) % NMEM;
                omemp = (omemp + 1) % NMEM;
                produced += 1;
                row_pos += 1;
            }
        }
    }
    Some(at)
}

fn decode_compressed(input: &[u8], out_len: usize, bpl: usize) -> Result<Vec<u8>> {
    let mut mem = [0u8; NMEM];
    let mut memp = 0usize;
    let mut out = Vec::with_capacity(out_len);
    let mut row_pos = 0usize;
    let mut at = 0usize;
    while out.len() < out_len {
        let control = *input.get(at).ok_or(DrawError::Truncated.message())?;
        at += 1;
        if control >= 128 {
            let count = control as usize - 128 + 1;
            for _ in 0..count {
                let byte = *input.get(at).ok_or(DrawError::Truncated.message())?;
                at += 1;
                if row_pos == bpl {
                    row_pos = 0;
                }
                if out.len() >= out_len {
                    return Err(DrawError::BadRect.message());
                }
                out.push(byte);
                mem[memp] = byte;
                memp = (memp + 1) % NMEM;
                row_pos += 1;
            }
        } else {
            let low = *input.get(at).ok_or(DrawError::Truncated.message())? as usize;
            at += 1;
            let offset = low + ((control as usize & 3) << 8) + 1;
            let count = (control as usize >> 2) + NMATCH;
            let mut omemp =
                if memp < offset { (memp + NMEM - offset) % NMEM } else { memp - offset };
            for _ in 0..count {
                if row_pos == bpl {
                    row_pos = 0;
                }
                if out.len() >= out_len {
                    return Err(DrawError::BadRect.message());
                }
                let byte = mem[omemp];
                out.push(byte);
                mem[memp] = byte;
                memp = (memp + 1) % NMEM;
                omemp = (omemp + 1) % NMEM;
                row_pos += 1;
            }
        }
    }
    Ok(out)
}

fn parse_dec_u32(bytes: &[u8]) -> Option<u32> {
    parse_dec_u64(bytes).and_then(|v| u32::try_from(v).ok())
}

fn parse_dec_u64(bytes: &[u8]) -> Option<u64> {
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0u64;
    for &b in bytes {
        if !b.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((b - b'0') as u64)?;
    }
    Some(value)
}

fn ctl_field(record: &mut Vec<u8>, text: impl Into<String>) {
    let text = text.into();
    let start = record.len();
    record.resize(start + 12, b' ');
    let at = start + 11 - text.len();
    record[at..at + text.len()].copy_from_slice(text.as_bytes());
}

// -- the per-client files: ctl, data readback, refresh, colormap (draw(3)) --

impl DrawClient {
    /// The 144-byte info block for `infoid` (Harvey devdraw.c 1182-1205).
    fn ctl_record(&self, store: &ImageStore) -> Result<Vec<u8>> {
        let id = self.infoid.ok_or(DrawError::BadImage(0).message())?;
        let meta = self.meta(store, id).ok_or(DrawError::BadImage(id).message())?;
        let mut record = Vec::with_capacity(CTL_RECORD);
        ctl_field(&mut record, self.id.to_string());
        ctl_field(&mut record, id.to_string());
        ctl_field(&mut record, chan_to_str(meta.chan).unwrap_or_default());
        ctl_field(&mut record, if meta.repl { "1" } else { "0" });
        let (r, c) = (meta.rect, meta.clipr);
        for value in [r.min.x, r.min.y, r.max.x, r.max.y, c.min.x, c.min.y, c.max.x, c.max.y] {
            ctl_field(&mut record, value.to_string());
        }
        Ok(record)
    }

    /// One `ctl` read: the whole block, after which `infoid` is spent.
    fn read_ctl(&mut self, store: &ImageStore, buf: &mut [u8]) -> Result<u64> {
        if buf.len() < CTL_RECORD {
            return Err("devdraw: draw read too short");
        }
        let record = self.ctl_record(store)?;
        self.infoid = None;
        buf[..record.len()].copy_from_slice(&record);
        Ok(record.len() as u64)
    }

    /// One `data` read: the pending `'r'` result, whole and once.
    fn read_data(&mut self, buf: &mut [u8]) -> Result<u64> {
        let Some(data) = self.readdata.as_ref() else {
            return Err("devdraw: no draw data");
        };
        if buf.len() < data.len() {
            return Err("devdraw: draw read too short");
        }
        let data = self.readdata.take().unwrap_or_default();
        buf[..data.len()].copy_from_slice(&data);
        Ok(data.len() as u64)
    }

    /// libmemdraw `unloadmemimage`: `r` of image `id` in its channel's
    /// memory order, `bytesperline(r) × Dy(r)` bytes (`'r'`, devdraw.c 1919).
    fn unload(&self, store: &ImageStore, id: u32, r: Rect) -> Result<Vec<u8>> {
        let meta = self.meta(store, id).ok_or(DrawError::BadImage(id).message())?;
        let inside = r.min.x >= meta.rect.min.x
            && r.min.y >= meta.rect.min.y
            && r.max.x <= meta.rect.max.x
            && r.max.y <= meta.rect.max.y
            && r.min.x <= r.max.x
            && r.min.y <= r.max.y;
        if !inside {
            return Err("devdraw: readimage outside image");
        }
        let format = meta.format;
        let bpl = bytes_per_line(r, format.depth());
        let mut out = alloc::vec![0u8; format.data_len(r).ok_or(DrawError::BadRect.message())?];
        for (row, y) in out.chunks_exact_mut(bpl.max(1)).zip(r.min.y..r.max.y) {
            for x in r.min.x..r.max.x {
                let pixel = self.pixel_in(store, id, x, y).unwrap_or(0);
                format.write_wire(row, r, x, format.encode(pixel, &self.colormap));
            }
        }
        Ok(out)
    }

    /// Harvey `drawrefresh`: one record per image, rects combined.
    fn queue_refresh(&mut self, id: u32, r: Rect) {
        if let Some((_, acc)) = self.refresh.iter_mut().find(|(img, _)| *img == id) {
            *acc = Rect::from_coords(
                acc.min.x.min(r.min.x),
                acc.min.y.min(r.min.y),
                acc.max.x.max(r.max.x),
                acc.max.y.max(r.max.y),
            );
        } else {
            self.refresh.push((id, r));
        }
        self.sync_refresh_wake();
    }

    /// Whole 20-byte records that fit `buf`, or `None` when none are queued.
    fn read_refresh(&mut self, buf: &mut [u8]) -> Result<Option<u64>> {
        if buf.len() < REFRESH_RECORD {
            return Err("devdraw: refresh reads take 20-byte records");
        }
        if self.refresh.is_empty() {
            return Ok(None);
        }
        let take = self.refresh.len().min(buf.len() / REFRESH_RECORD);
        let mut bytes = Vec::with_capacity(take * REFRESH_RECORD);
        for (id, r) in self.refresh.drain(..take) {
            bytes.extend_from_slice(&id.to_le_bytes());
            for v in [r.min.x, r.min.y, r.max.x, r.max.y] {
                push_i32(&mut bytes, v);
            }
        }
        buf[..bytes.len()].copy_from_slice(&bytes);
        self.sync_refresh_wake();
        Ok(Some(bytes.len() as u64))
    }

    /// The blocking reader's step: read, or register as a waiter.
    fn poll_refresh(&mut self, buf: &mut [u8], waiting: &mut bool) -> Result<Option<u64>> {
        let got = self.read_refresh(buf)?;
        if got.is_some() == *waiting {
            *waiting = !*waiting;
            self.set_refresh_waiting(*waiting);
        }
        Ok(got)
    }

    fn set_refresh_waiting(&mut self, on: bool) {
        self.refresh_waiters =
            if on { self.refresh_waiters + 1 } else { self.refresh_waiters.saturating_sub(1) };
        self.sync_refresh_wake();
    }

    fn sync_refresh_wake(&mut self) {
        let want = self.refresh_waiters != 0 && !self.refresh.is_empty();
        if want != self.refresh_wake {
            self.refresh_wake = want;
            if want {
                REFRESH_WAKE.fetch_add(1, Ordering::Release);
            } else {
                REFRESH_WAKE.fetch_sub(1, Ordering::Release);
            }
        }
    }

    /// 256 lines of `"%11d %11lud %11lud %11lud\n"` (devdraw.c 1207-1222).
    fn colormap_text(&self) -> Vec<u8> {
        let mut text = Vec::with_capacity(256 * COLORMAP_LINE);
        for (index, rgb) in self.colormap.chunks_exact(3).take(256).enumerate() {
            ctl_field(&mut text, index.to_string());
            for &v in rgb {
                ctl_field(&mut text, v.to_string());
            }
            if let Some(last) = text.last_mut() {
                *last = b'\n';
            }
        }
        text
    }

    /// Text `index r g b` lines (devdraw.c 1307-1341).  Bytes after the
    /// last newline, or a line over 127 bytes, are left unconsumed.
    fn write_colormap(&mut self, buf: &[u8]) -> Result<u64> {
        let mut used = 0;
        while used < buf.len() {
            let window = &buf[used..buf.len().min(used + 127)];
            let Some(nl) = window.iter().position(|&b| b == b'\n') else { break };
            let line = core::str::from_utf8(&window[..nl]).map_err(|_| "devdraw: bad colormap")?;
            used += nl + 1;
            let mut fields = line.split_ascii_whitespace().map(|f| strtoul0(f.as_bytes()));
            let mut next = || fields.next().flatten().ok_or("devdraw: bad colormap line");
            let (i, r, g, b) = (next()?, next()?, next()?, next()?);
            if i > 255 || r > 255 || g > 255 || b > 255 {
                return Err("devdraw: bad colormap line");
            }
            let at = 3 * i as usize;
            self.colormap[at..at + 3].copy_from_slice(&[r as u8, g as u8, b as u8]);
        }
        Ok(used as u64)
    }
}

impl Drop for DrawClient {
    fn drop(&mut self) {
        if self.refresh_wake {
            REFRESH_WAKE.fetch_sub(1, Ordering::Release);
        }
    }
}

impl PixelFormat {
    /// The inverse of [`Self::read_wire`]: store `val` at column `x`.
    fn write_wire(self, row: &mut [u8], r: Rect, x: i32, val: u32) {
        let d = i64::from(self.depth);
        if d >= 8 {
            let bpp = (d / 8) as usize;
            let at = (i64::from(x) - i64::from(r.min.x)) as usize * bpp;
            row[at..at + bpp].copy_from_slice(&val.to_le_bytes()[..bpp]);
            return;
        }
        let bit = i64::from(x) * d - (i64::from(r.min.x) * d).div_euclid(8) * 8;
        let shift = 8 - d - bit % 8;
        let mask = ((1u32 << d) - 1) as u8;
        let byte = &mut row[(bit / 8) as usize];
        *byte = (*byte & !(mask << shift)) | (((val as u8) & mask) << shift);
    }
}

/// C `strtoul(s, &end, 0)` for one non-negative token; `None` without a digit.
fn strtoul0(s: &[u8]) -> Option<u32> {
    let s = s.strip_prefix(b"+").unwrap_or(s);
    let (base, digits) = match s {
        [b'0', b'x' | b'X', rest @ ..] if rest.first().is_some_and(u8::is_ascii_hexdigit) => {
            (16, rest)
        }
        [b'0', ..] => (8, s),
        _ => (10, s),
    };
    let mut value = 0u64;
    let mut any = false;
    for &c in digits {
        let Some(v) = (c as char).to_digit(base) else { break };
        value = (value * u64::from(base) + u64::from(v)).min(u64::from(u32::MAX));
        any = true;
    }
    any.then_some(value as u32)
}

// ---------------------------------------------------------------------------
// The live device: namec's `#i` arms and the 2D scanout hook.
// ---------------------------------------------------------------------------

struct MouseStream<const N: usize> {
    records: [[u8; N]; 256],
    head: usize,
    len: usize,
    partial: Option<([u8; N], usize)>,
    msec: u32,
}

impl<const N: usize> MouseStream<N> {
    const fn new() -> Self {
        Self { records: [[b' '; N]; 256], head: 0, len: 0, partial: None, msec: 0 }
    }

    fn push(&mut self, record: [u8; N]) {
        if self.len == self.records.len() {
            self.head = (self.head + 1) % self.records.len();
            self.len -= 1;
        }
        let at = (self.head + self.len) % self.records.len();
        self.records[at] = record;
        self.len += 1;
    }

    fn pop(&mut self) -> Option<[u8; N]> {
        if self.len == 0 {
            return None;
        }
        let record = self.records[self.head];
        self.head = (self.head + 1) % self.records.len();
        self.len -= 1;
        Some(record)
    }

    fn pending(&self) -> bool {
        self.partial.is_some() || self.len != 0
    }

    fn coalesce_motion(
        &mut self,
        opcode: u8,
        buttons: i32,
        matches: impl FnOnce(&[u8; N]) -> bool,
        rewrite: impl FnOnce(&mut [u8; N]),
    ) -> bool {
        if opcode != b'm' || buttons & 0x18 != 0 || self.len == 0 {
            return false;
        }
        let at = (self.head + self.len - 1) % self.records.len();
        let tail = &mut self.records[at];
        if tail[0] != b'm' {
            return false;
        }
        let tail_buttons = record_mouse_buttons(&tail[..49]);
        if tail_buttons != buttons || tail_buttons & 0x18 != 0 || !matches(tail) {
            return false;
        }
        rewrite(tail);
        true
    }

    fn read_into(&mut self, buf: &mut [u8]) -> Option<usize> {
        let (record, mut at) = match self.partial.take() {
            Some(partial) => partial,
            None => (self.pop()?, 0),
        };
        let n = core::cmp::min(buf.len(), N - at);
        buf[..n].copy_from_slice(&record[at..at + n]);
        at += n;
        if at < N {
            self.partial = Some((record, at));
        }
        Some(n)
    }
}

fn record_mouse_buttons(record: &[u8]) -> i32 {
    let mut value = 0i64;
    let mut negative = false;
    let mut started = false;
    for &byte in &record[25..37] {
        match byte {
            b' ' if !started => {}
            b'-' if !started => {
                negative = true;
                started = true;
            }
            b'0'..=b'9' => {
                started = true;
                value = value
                    .saturating_mul(10)
                    .saturating_add(i64::from(byte - b'0'))
                    .min(i64::from(i32::MAX) + 1);
            }
            _ => break,
        }
    }
    let signed = if negative { -value } else { value };
    signed.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

pub const MOUSEX_RECORD: usize = 54;
pub const MOUSEX_RESET: u8 = 0x10;

/// `#i/mousex`: one opener; the 49-byte record with real wrapping ms, then
/// the modifier byte and a little-endian `u32` sequence number.
struct MouseX {
    ring: MouseStream<MOUSEX_RECORD>,
    opens: u32,
    x: i32,
    y: i32,
    mods: u8,
}

impl MouseX {
    const fn new() -> Self {
        Self { ring: MouseStream::new(), opens: 0, x: 0, y: 0, mods: 0 }
    }

    fn open(&mut self, ms: u32) -> Result<()> {
        if self.opens != 0 {
            return Err("devdraw: mousex in use");
        }
        self.opens = 1;
        self.discard();
        self.push_reset(ms);
        Ok(())
    }

    fn dup(&mut self) {
        if self.opens != 0 {
            self.opens += 1;
        }
    }

    fn close(&mut self) {
        self.opens = self.opens.saturating_sub(1);
        if self.opens == 0 {
            self.discard();
        }
    }

    fn discard(&mut self) {
        self.ring.head = 0;
        self.ring.len = 0;
        self.ring.partial = None;
    }

    fn encode(&mut self, opcode: u8, x: i32, y: i32, buttons: i32, ms: u32, mods: u8) -> [u8; 54] {
        let mut record = [0u8; MOUSEX_RECORD];
        record[..49].copy_from_slice(&mouse_record(opcode, x, y, buttons, i64::from(ms)));
        record[49] = mods;
        record[50..].copy_from_slice(&self.ring.msec.to_le_bytes());
        self.ring.msec = self.ring.msec.wrapping_add(1);
        record
    }

    fn push_reset(&mut self, ms: u32) {
        let record = self.encode(b'm', self.x, self.y, 0, ms, self.mods | MOUSEX_RESET);
        self.ring.push(record);
    }

    fn record(&mut self, opcode: u8, x: i32, y: i32, buttons: i32, mods: u8, ms: u32) {
        if opcode == b'm' {
            (self.x, self.y, self.mods) = (x, y, mods & 0x0F);
        }
        if self.opens == 0 {
            return;
        }
        let mods = self.mods;
        if self.ring.coalesce_motion(
            opcode,
            buttons,
            |tail| tail[49] == mods,
            |tail| {
                tail[..49].copy_from_slice(&mouse_record(b'm', x, y, buttons, i64::from(ms)));
            },
        ) {
            return;
        }
        if self.ring.len == self.ring.records.len() {
            self.overflow(ms);
        }
        let record = self.encode(opcode, x, y, buttons, ms, self.mods);
        self.ring.push(record);
    }

    // Overflow drops the queued records (a sequence gap) behind one reset,
    // keeping the newest unread resize.
    fn overflow(&mut self, ms: u32) {
        let resize = (0..self.ring.len)
            .map(|i| self.ring.records[(self.ring.head + i) % self.ring.records.len()])
            .rfind(|record| record[0] == b'r');
        self.ring.head = 0;
        self.ring.len = 0;
        self.push_reset(ms);
        if let Some(mut record) = resize {
            record[50..].copy_from_slice(&self.ring.msec.to_le_bytes());
            self.ring.msec = self.ring.msec.wrapping_add(1);
            self.ring.push(record);
        }
    }
}

static MOUSE: IrqSpinLock<MouseStream<49>> =
    IrqSpinLock::new("devmouse", LockRank::MouseIrq, MouseStream::new());
static MOUSEX: IrqSpinLock<MouseX> =
    IrqSpinLock::new("devmousex", LockRank::MouseIrq, MouseX::new());
// The live screen size, readable from the input pump's IRQ path.
static SCREEN_SIZE: AtomicU64 = AtomicU64::new((1024 << 32) | 768);
type MousePollHook = fn();
static MOUSE_POLL_HOOK: Lock<Option<MousePollHook>> = Lock::new("devmousepoll", None);

pub fn set_mouse_poll_hook(hook: MousePollHook) {
    let node = LockNode::new();
    *MOUSE_POLL_HOOK.lock(&node) = Some(hook);
}

fn mouse_field(out: &mut [u8], value: i64) {
    out.fill(b' ');
    let negative = value < 0;
    let mut magnitude = value.unsigned_abs();
    let mut digits = [0u8; 20];
    let mut len = 0;
    loop {
        digits[len] = b'0' + (magnitude % 10) as u8;
        len += 1;
        magnitude /= 10;
        if magnitude == 0 {
            break;
        }
    }
    let mut at = out.len() - 1 - len - usize::from(negative);
    if negative {
        out[at] = b'-';
        at += 1;
    }
    while len > 0 {
        len -= 1;
        out[at] = digits[len];
        at += 1;
    }
}

fn mouse_record(opcode: u8, x: i32, y: i32, buttons: i32, msec: i64) -> [u8; 49] {
    let mut record = [b' '; 49];
    record[0] = opcode;
    mouse_field(&mut record[1..13], i64::from(x));
    mouse_field(&mut record[13..25], i64::from(y));
    mouse_field(&mut record[25..37], i64::from(buttons));
    mouse_field(&mut record[37..49], msec);
    record
}

fn queue_mouse(opcode: u8, x: i32, y: i32, buttons: i32, mods: u8) {
    {
        let node = LockNode::new();
        let mut mouse = MOUSE.lock(&node);
        mouse.msec = mouse.msec.wrapping_add(1);
        let msec = mouse.msec;
        if !mouse.coalesce_motion(
            opcode,
            buttons,
            |tail| tail[0] == b'm',
            |tail| *tail = mouse_record(b'm', x, y, buttons, i64::from(msec as i32)),
        ) {
            let record = mouse_record(opcode, x, y, buttons, i64::from(msec as i32));
            mouse.push(record);
        }
    }
    let ms = crate::smp::ticks() as u32;
    let node = LockNode::new();
    MOUSEX.lock(&node).record(opcode, x, y, buttons, mods, ms);
}

/// One pointer sample to `#i/mouse` and, while open, `#i/mousex`.
pub fn push_mouse(x: i32, y: i32, buttons: i32, mods: u8) {
    queue_mouse(b'm', x, y, buttons, mods);
}

/// The tick's display-event test: mouse records, or a blocked `refresh` reader with records.
pub fn mouse_pending() -> bool {
    let pending = {
        let node = LockNode::new();
        MOUSE.lock(&node).pending()
    };
    let node = LockNode::new();
    pending || MOUSEX.lock(&node).ring.pending() || REFRESH_WAKE.load(Ordering::Acquire) != 0
}

fn push_resize_mouse(width: u32, height: u32) {
    queue_mouse(b'r', width as i32, height as i32, 0, 0);
}

fn read_stream(buf: &mut [u8], take: fn(&mut [u8]) -> Option<usize>) -> u64 {
    loop {
        // The timer wakes blocked readers on a display event; the controlq
        // transaction runs here in process context, outside the DRAW lock.
        let _ = crate::devgpu::poll_resize();
        if let Some(hook) = {
            let node = LockNode::new();
            *MOUSE_POLL_HOOK.lock(&node)
        } {
            hook();
        }
        crate::smp::prepare_block();
        if let Some(n) = take(buf) {
            return n as u64;
        }
        crate::devcons::block_current();
    }
}

fn read_mouse(buf: &mut [u8]) -> u64 {
    read_stream(buf, |buf| MOUSE.lock(&LockNode::new()).read_into(buf))
}

fn read_mousex(buf: &mut [u8]) -> u64 {
    read_stream(buf, |buf| MOUSEX.lock(&LockNode::new()).ring.read_into(buf))
}

fn note_screen_size(width: u32, height: u32) {
    SCREEN_SIZE.store((u64::from(width) << 32) | u64::from(height), Ordering::Relaxed);
}

static EARLY_CONS: Lock<Vec<u8>> = Lock::new("earlycons", Vec::new());
/// Process context only: `with` parks a contender, so no interrupt path,
/// spin-lock holder or proc-less boot code may take it that way.
static DRAW: QLock<Option<DrawDevice>> = QLock::new("devdraw", None);
/// Console text waiting for DRAW: a print may hold any spin lock.
static CONS_DEFERRED: Lock<Vec<u8>> = Lock::new("drawcons", Vec::new());
/// `Chan::dup` refs taken under the fd-group spin lock, applied at the
/// next DRAW acquire (before any close can be applied).
static DEFERRED_REFS: crate::fdgrp::RefQueue = crate::fdgrp::RefQueue::new("drawrefs");
/// Serializes the host tests that use the global DRAW device: the
/// sleeplock pin asserts DRAW is free and the console unclaimed.
#[cfg(test)]
pub(crate) static GLOBAL_DRAW_TESTS: std::sync::Mutex<()> = std::sync::Mutex::new(());
const CONS_DEFERRED_MAX: usize = 64 * 1024;
/// The live backend's 2D flush.  The `Option<Rect>` is devdraw's dirty
/// scheduling/diagnostic hint only: a hook must present the complete frame.
type ScanoutHook = fn(&Framebuffer2D, Option<Rect>) -> Result<()>;
static SCANOUT_HOOK: Lock<Option<ScanoutHook>> = Lock::new("drawscanout", None);

/// Install the live backend's 2D flush (the `'v'` opcode calls it).  The
/// dirty hint passed to the hook never narrows presentation: every hook
/// scans out the complete framebuffer.
pub fn set_scanout_hook(hook: ScanoutHook) {
    let node = LockNode::new();
    *SCANOUT_HOOK.lock(&node) = Some(hook);
    let early = core::mem::take(&mut *EARLY_CONS.lock(&node));
    if !early.is_empty() {
        console_write(&early);
    }
}

fn scanout_hook() -> Option<ScanoutHook> {
    let node = LockNode::new();
    *SCANOUT_HOOK.lock(&node)
}

fn append_bounded(buf: &mut Vec<u8>, bytes: &[u8]) {
    let excess = buf.len().saturating_add(bytes.len()).saturating_sub(CONS_DEFERRED_MAX);
    if excess > 0 {
        buf.drain(..excess.min(buf.len()));
    }
    buf.extend_from_slice(&bytes[bytes.len().saturating_sub(CONS_DEFERRED_MAX)..]);
}

/// The print mirror: never blocks (Harvey's screenputs `canqlock`); a
/// busy DRAW leaves the text for its holder's release to draw.
pub fn console_write(bytes: &[u8]) {
    let Some(hook) = scanout_hook() else {
        let node = LockNode::new();
        append_bounded(&mut EARLY_CONS.lock(&node), bytes);
        return;
    };
    if !bytes.is_empty() {
        let node = LockNode::new();
        append_bounded(&mut CONS_DEFERRED.lock(&node), bytes);
    }
    while cons_deferred_pending() {
        let Some(pending) = DRAW.try_with(|slot| {
            let device = device_of(slot);
            let text = core::mem::take(&mut *CONS_DEFERRED.lock(&LockNode::new()));
            device.console_write(&text);
            device.pending_flush.take()
        }) else {
            return;
        };
        if let Some((fb, dirty)) = pending {
            let _ = hook(&fb, dirty);
        }
    }
}

fn cons_deferred_pending() -> bool {
    let node = LockNode::new();
    !CONS_DEFERRED.lock(&node).is_empty()
}

/// Publish the live screen: its size and the host scanout resource every
/// client's screen binds to.  Boot context, once (a soft `#i` came first
/// only when no GPU was bound).
pub fn publish_screen(width: u32, height: u32, res: Option<u32>) {
    DRAW.with_spin(|guard| publish_screen_locked(guard, width, height, res));
    after_release();
}

fn publish_screen_locked(
    guard: &mut Option<DrawDevice>,
    width: u32,
    height: u32,
    res: Option<u32>,
) {
    match guard.as_mut() {
        Some(device) => {
            if let Some(res) = res {
                device.resize_screen(width, height, res);
            } else {
                device.width = width.clamp(1, MAX_IMAGE_DIM as u32);
                device.height = height.clamp(1, MAX_IMAGE_DIM as u32);
            }
        }
        None => {
            let mut device = DrawDevice::with_screen(width, height);
            if let Some(res) = res {
                device.set_scanout_resource(res);
            }
            *guard = Some(device);
        }
    }
    if let Some(device) = guard.as_ref() {
        note_screen_size(device.width, device.height);
    }
}

pub fn resize_live_screen(width: u32, height: u32, res: u32) {
    DRAW.with(|guard| {
        let device = guard.get_or_insert_with(|| DrawDevice::with_screen(width, height));
        apply_deferred_refs(device);
        device.resize_screen(width, height, res);
        note_screen_size(device.width, device.height);
    });
    after_release();
    push_resize_mouse(width, height);
}

/// Lock-free, so the input pump may read it from the timer tick.
pub fn live_screen_size() -> (u32, u32) {
    let size = SCREEN_SIZE.load(Ordering::Relaxed);
    ((size >> 32) as u32, size as u32)
}

/// Install the host-blit hook.
pub fn install_host_blit(hook: Box<dyn HostBlit>) {
    DRAW.with_spin(|guard| device_of(guard).set_host_blit(hook));
    after_release();
}

fn apply_deferred_refs(device: &mut DrawDevice) {
    DEFERRED_REFS.apply(|path| device.ref_open(path));
}

fn device_of(slot: &mut Option<DrawDevice>) -> &mut DrawDevice {
    let device = slot.get_or_insert_with(DrawDevice::new);
    apply_deferred_refs(device);
    device
}

/// Draw console text a print deferred while this holder had DRAW.
fn after_release() {
    if cons_deferred_pending() {
        console_write(&[]);
    }
}

fn with_device<R>(f: impl FnOnce(&mut DrawDevice) -> Result<R>) -> Result<R> {
    let out = DRAW.with(|slot| f(device_of(slot)));
    after_release();
    out
}

fn with_device_spin<R>(f: impl FnOnce(&mut DrawDevice) -> Result<R>) -> Result<R> {
    let out = DRAW.with_spin(|slot| f(device_of(slot)));
    after_release();
    out
}

/// `#i`'s attach (namec's registry arm).
pub fn attach() -> Result<Chan> {
    with_device(|device| Ok(device.attach()))
}

/// One walk component.
pub fn walk(c: &Chan, name: &[u8]) -> Result<Chan> {
    with_device(|device| device.walk(c, name))
}

/// Open a walked node.
pub fn open(c: &Chan, mode: u32) -> Result<Chan> {
    let opened = with_device(|device| device.open(c, mode))?;
    if qid_node(opened.qid.path) == NODE_MOUSEX {
        let ms = crate::smp::ticks() as u32;
        MOUSEX.lock(&LockNode::new()).open(ms)?;
    }
    if qid_node(c.qid.path) == NODE_NEW {
        let _ = with_device(|device| {
            device.remove_client(0);
            device.cons_x = 0;
            device.cons_y = 0;
            device.console_claimed = true;
            Ok(())
        });
    }
    Ok(opened)
}

/// Read a node at an offset.
pub fn read(c: &mut Chan, buf: &mut [u8], offset: u64) -> Result<u64> {
    if qid_node(c.qid.path) == NODE_MOUSE {
        return Ok(read_mouse(buf));
    }
    if qid_node(c.qid.path) == NODE_MOUSEX {
        return Ok(read_mousex(buf));
    }
    if qid_node(c.qid.path) == NODE_REFRESH {
        let n = read_refresh(qid_client(c.qid.path), buf)?;
        c.offset = c.offset.saturating_add(n);
        return Ok(n);
    }
    let _ = crate::devgpu::poll_resize();
    with_device(|device| device.read(c, buf, offset))
}

/// Harvey's `refresh` read: sleep until a record is queued.  The tick
/// wakes the reader through [`mouse_pending`] while `REFRESH_WAKE` is set.
fn read_refresh(id: u32, buf: &mut [u8]) -> Result<u64> {
    let mut waiting = false;
    let got = loop {
        let _ = crate::devgpu::poll_resize();
        crate::smp::prepare_block();
        match with_device(|device| device.client_mut_or(id)?.poll_refresh(buf, &mut waiting)) {
            Ok(Some(n)) => break Ok(n),
            Ok(None) => crate::devcons::block_current(),
            Err(e) => break Err(e),
        }
    };
    if waiting {
        let _ = with_device(|device| {
            device.client_mut_or(id)?.set_refresh_waiting(false);
            Ok(())
        });
    }
    got
}

/// CPU time one DRAW hold may run before the holder yields, keeping DRAW.
const DRAW_SLICE_US: u64 = 2_000;

/// What a long write does with its CPU between slices.
trait Pause {
    fn yield_now(&mut self);
    fn sleep_tick(&mut self);
}

struct KernelPause;

impl Pause for KernelPause {
    fn yield_now(&mut self) {
        let _ = crate::kproc::yield_now();
    }
    fn sleep_tick(&mut self) {
        let _ = crate::kproc::sleep_ms(1);
    }
}

/// One slice of a DRAW hold.  CPU 0's tick is the timebase, so an
/// unmoved tick count on CPU 0 means this hold is what masks it.
#[derive(Clone, Copy)]
struct Slice {
    start_us: Option<u64>,
    start_tick: u64,
}

impl Slice {
    fn start() -> Slice {
        Slice { start_us: crate::console::now_us(), start_tick: crate::smp::ticks() }
    }

    fn spent(&self) -> bool {
        match (self.start_us, crate::console::now_us()) {
            (Some(start), Some(now)) => now.saturating_sub(start) >= DRAW_SLICE_US,
            _ => false,
        }
    }

    /// Yield to queued work; on a starved CPU 0, sleep to the next tick so
    /// the input pump and the timeouts run.
    fn pause(self, pause: &mut impl Pause) -> Slice {
        if crate::smp::current_cpu_id() == 0 && crate::smp::ticks() == self.start_tick {
            pause.sleep_tick();
        } else {
            pause.yield_now();
        }
        Slice::start()
    }
}

type Flush = Option<(Arc<Framebuffer2D>, Option<Rect>)>;

/// The write under DRAW: a data stream pauses between packets each
/// [`DRAW_SLICE_US`], still holding DRAW, so no other holder interleaves
/// and the pending flush stays this write's.
fn write_held(
    lock: &QLock<Option<DrawDevice>>,
    c: &mut Chan,
    buf: &[u8],
    offset: u64,
    pause: &mut impl Pause,
) -> (Result<u64>, Flush) {
    let data = qid_node(c.qid.path) == NODE_DATA;
    let id = qid_client(c.qid.path);
    let mut fresh = Some(buf);
    let slice = core::cell::Cell::new(Slice::start());
    lock.with_pauses(
        |slot| {
            let device = device_of(slot);
            let written = if data {
                let bytes = fresh.take().unwrap_or_default();
                match device.write_data_until(id, bytes, &mut || slice.get().spent()) {
                    Ok(false) => return None,
                    done => done.map(|_| buf.len() as u64),
                }
            } else {
                device.write(c, buf, offset)
            };
            Some((written, device.pending_flush.take()))
        },
        || slice.set(slice.get().pause(pause)),
    )
}

/// Write a node at an offset.
pub fn write(c: &mut Chan, buf: &[u8], offset: u64) -> Result<u64> {
    let _ = crate::devgpu::poll_resize();
    let (written, pending) = write_held(&DRAW, c, buf, offset, &mut KernelPause);
    after_release();
    let flushed = match (scanout_hook(), pending) {
        (Some(hook), Some((fb, dirty))) => hook(&fb, dirty),
        _ => Ok(()),
    };
    let written = written?;
    flushed?;
    Ok(written)
}

/// Close one open reference.
pub fn close(c: &Chan) {
    if qid_node(c.qid.path) == NODE_MOUSEX {
        return MOUSEX.lock(&LockNode::new()).close();
    }
    let _ = with_device(|device| {
        device.close(c);
        Ok(())
    });
}

/// Bump a client's open count for a dup'd chan or an fd op's hold.  Both
/// run under the fd-group spin lock, so the bump is queued, not taken
/// under DRAW.
pub fn ref_open(path: u64) {
    if qid_node(path) == NODE_MOUSEX {
        return MOUSEX.lock(&LockNode::new()).dup();
    }
    DEFERRED_REFS.push(path);
}

/// Stat a node.
pub fn stat(c: &Chan, sb: &mut [u8]) -> Result<u64> {
    with_device(|device| device.stat(c, sb))
}

impl DrawDevice {
    pub fn ref_open(&mut self, path: u64) {
        let node = qid_node(path);
        if matches!(
            node,
            NODE_NEW | NODE_CTL | NODE_DATA | NODE_COLORMAP | NODE_REFRESH | NODE_DAMAGE
        ) && let Some(client) = self.clients.get_mut(&qid_client(path))
        {
            client.refs += 1;
            if node == NODE_CTL {
                client.ctl_refs += 1;
            }
        }
    }

    fn stat(&self, c: &Chan, sb: &mut [u8]) -> Result<u64> {
        let node = qid_node(c.qid.path);
        let dir = c.qid.typ == QTDIR;
        let name: &[u8] = match node {
            NODE_ROOT => b"#i",
            NODE_NEW => b"new",
            NODE_CLIENTDIR => b".",
            NODE_CTL => b"ctl",
            NODE_DATA => b"data",
            NODE_COLORMAP => b"colormap",
            NODE_REFRESH => b"refresh",
            NODE_MOUSE => b"mouse",
            NODE_MOUSEX => b"mousex",
            NODE_DAMAGE => b"damage",
            _ => return Err("devdraw: stat of unknown file"),
        };
        let need = 41 + (2 + name.len()) + 3 * (2 + 6);
        if sb.len() < need {
            return Err("devdraw: stat buffer too small");
        }
        let mode = if dir {
            0x8000_0000 | 0o555
        } else if node == NODE_DAMAGE {
            0o444
        } else {
            0o666
        };
        let mut w = crate::dat::StatWriter::new(sb);
        w.u16(0);
        w.u32(DEV_DRAW as u32);
        w.u8(if dir { QTDIR } else { QTFILE });
        w.u32(c.qid.vers);
        w.u64(c.qid.path);
        w.u32(mode);
        w.u32(0);
        w.u32(0);
        w.u64(0);
        w.string(name);
        w.string(b"glenda");
        w.string(b"glenda");
        w.string(b"glenda");
        Ok(w.finish())
    }
}

/// The boot gate's `#i` proof: attach, `new`, one image, one draw to the
/// screen, the `'v'` flush (which reaches the live 2D scanout when one is
/// published), and an `'r'` readback of the drawn rect.  Boot context, once.
pub fn boot_check() -> Result<()> {
    let (client, width, height, pending) = with_device_spin(|device| {
        let root = device.attach();
        let new = device.walk(&root, b"new")?;
        let opened = device.open(&new, ORDWR)?;
        let client = qid_client(opened.qid.path);
        let dir = device.walk(&root, alloc::format!("{client}").as_bytes())?;
        let data = device.walk(&dir, b"data")?;
        let mut data = device.open(&data, ORDWR)?;
        // `b`: id 1, RGBA32, 64x64 at the origin, premultiplied transparent.
        let mut alloc = alloc::vec![0u8; 51];
        alloc[0] = b'b';
        alloc[1..5].copy_from_slice(&1u32.to_le_bytes());
        alloc[10..14].copy_from_slice(&CHAN_RGBA32.to_le_bytes());
        alloc[14] = 0;
        alloc[15..31].copy_from_slice(&rect_bytes(Rect::from_coords(0, 0, 64, 64)));
        alloc[31..47].copy_from_slice(&rect_bytes(Rect::from_coords(0, 0, 64, 64)));
        alloc[47..51].copy_from_slice(&0u32.to_le_bytes());
        device.write(&mut data, &alloc, 0)?;
        // `d`: image 1 onto the screen (id 0), no mask, 64x64 at (0,0).
        let mut draw = alloc::vec![0u8; 45];
        draw[0] = b'd';
        draw[1..5].copy_from_slice(&0u32.to_le_bytes());
        draw[5..9].copy_from_slice(&1u32.to_le_bytes());
        draw[9..13].copy_from_slice(&0u32.to_le_bytes());
        draw[13..29].copy_from_slice(&rect_bytes(Rect::from_coords(0, 0, 64, 64)));
        draw[29..33].copy_from_slice(&0i32.to_le_bytes());
        draw[33..37].copy_from_slice(&0i32.to_le_bytes());
        device.write(&mut data, &draw, 0)?;
        // `v`: the flush boundary.
        device.write(&mut data, b"v", 0)?;
        // `r` + data read: the screen's top-left and bottom-right drawn pixels.
        let mut read = alloc::vec![b'r'];
        read.extend_from_slice(&0u32.to_le_bytes());
        read.extend_from_slice(&rect_bytes(Rect::from_coords(0, 0, 64, 64)));
        device.write(&mut data, &read, 0)?;
        let mut pixels = alloc::vec![0u8; 64 * 64 * 4];
        if device.read(&mut data, &mut pixels, 0)? as usize != pixels.len() {
            return Err("devdraw: readback is not the drawn 64x64");
        }
        let fb = device.clients.get(&client).ok_or("devdraw: boot client vanished")?.framebuffer();
        let corner = |at: usize, x, y| {
            fb.pixel(x, y).map(u32::to_le_bytes).as_ref().map(<[u8; 4]>::as_slice)
                == pixels.get(at..at + 4)
        };
        if !corner(0, 0, 0) || !corner(pixels.len() - 4, 63, 63) {
            return Err("devdraw: readback differs from the flushed screen");
        }
        Ok((client, device.width, device.height, device.pending_flush.take()))
    })?;
    if let (Some(hook), Some((fb, dirty))) = (scanout_hook(), pending) {
        hook(&fb, dirty)?;
    }
    crate::println!("devdraw: #i client {client} screen {width}x{height} draw 64x64 flush ok");
    Ok(())
}

fn console_glyph(byte: u8) -> [u8; 7] {
    match byte.to_ascii_uppercase() as char {
        'A' => [0x0E, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'B' => [0x1E, 0x11, 0x11, 0x1E, 0x11, 0x11, 0x1E],
        'C' => [0x0E, 0x11, 0x10, 0x10, 0x10, 0x11, 0x0E],
        'D' => [0x1E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x1E],
        'E' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x1F],
        'F' => [0x1F, 0x10, 0x10, 0x1E, 0x10, 0x10, 0x10],
        'G' => [0x0E, 0x11, 0x10, 0x17, 0x11, 0x11, 0x0F],
        'H' => [0x11, 0x11, 0x11, 0x1F, 0x11, 0x11, 0x11],
        'I' => [0x0E, 0x04, 0x04, 0x04, 0x04, 0x04, 0x0E],
        'J' => [0x07, 0x02, 0x02, 0x02, 0x02, 0x12, 0x0C],
        'K' => [0x11, 0x12, 0x14, 0x18, 0x14, 0x12, 0x11],
        'L' => [0x10, 0x10, 0x10, 0x10, 0x10, 0x10, 0x1F],
        'M' => [0x11, 0x1B, 0x15, 0x15, 0x11, 0x11, 0x11],
        'N' => [0x11, 0x19, 0x15, 0x13, 0x11, 0x11, 0x11],
        'O' => [0x0E, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'P' => [0x1E, 0x11, 0x11, 0x1E, 0x10, 0x10, 0x10],
        'Q' => [0x0E, 0x11, 0x11, 0x11, 0x15, 0x12, 0x0D],
        'R' => [0x1E, 0x11, 0x11, 0x1E, 0x14, 0x12, 0x11],
        'S' => [0x0F, 0x10, 0x10, 0x0E, 0x01, 0x01, 0x1E],
        'T' => [0x1F, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        'U' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x11, 0x0E],
        'V' => [0x11, 0x11, 0x11, 0x11, 0x11, 0x0A, 0x04],
        'W' => [0x11, 0x11, 0x11, 0x15, 0x15, 0x15, 0x0A],
        'X' => [0x11, 0x11, 0x0A, 0x04, 0x0A, 0x11, 0x11],
        'Y' => [0x11, 0x11, 0x0A, 0x04, 0x04, 0x04, 0x04],
        'Z' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x10, 0x1F],
        '0' => [0x0E, 0x11, 0x13, 0x15, 0x19, 0x11, 0x0E],
        '1' => [0x04, 0x0C, 0x04, 0x04, 0x04, 0x04, 0x0E],
        '2' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0x08, 0x1F],
        '3' => [0x1F, 0x02, 0x04, 0x02, 0x01, 0x11, 0x0E],
        '4' => [0x02, 0x06, 0x0A, 0x12, 0x1F, 0x02, 0x02],
        '5' => [0x1F, 0x10, 0x1E, 0x01, 0x01, 0x11, 0x0E],
        '6' => [0x06, 0x08, 0x10, 0x1E, 0x11, 0x11, 0x0E],
        '7' => [0x1F, 0x01, 0x02, 0x04, 0x08, 0x08, 0x08],
        '8' => [0x0E, 0x11, 0x11, 0x0E, 0x11, 0x11, 0x0E],
        '9' => [0x0E, 0x11, 0x11, 0x0F, 0x01, 0x02, 0x0C],
        '.' => [0, 0, 0, 0, 0, 0x0C, 0x0C],
        ',' => [0, 0, 0, 0, 0x0C, 0x04, 0x08],
        ':' => [0, 0x0C, 0x0C, 0, 0x0C, 0x0C, 0],
        '-' => [0, 0, 0, 0x1F, 0, 0, 0],
        '_' => [0, 0, 0, 0, 0, 0, 0x1F],
        '/' => [0x01, 0x02, 0x02, 0x04, 0x08, 0x08, 0x10],
        '\\' => [0x10, 0x08, 0x08, 0x04, 0x02, 0x02, 0x01],
        '(' => [0x02, 0x04, 0x08, 0x08, 0x08, 0x04, 0x02],
        ')' => [0x08, 0x04, 0x02, 0x02, 0x02, 0x04, 0x08],
        '[' => [0x0E, 0x08, 0x08, 0x08, 0x08, 0x08, 0x0E],
        ']' => [0x0E, 0x02, 0x02, 0x02, 0x02, 0x02, 0x0E],
        '+' => [0, 0x04, 0x04, 0x1F, 0x04, 0x04, 0],
        '=' => [0, 0, 0x1F, 0, 0x1F, 0, 0],
        '*' => [0, 0x0A, 0x04, 0x1F, 0x04, 0x0A, 0],
        '!' => [0x04, 0x04, 0x04, 0x04, 0x04, 0, 0x04],
        '?' => [0x0E, 0x11, 0x01, 0x02, 0x04, 0, 0x04],
        '\'' => [0x04, 0x04, 0x08, 0, 0, 0, 0],
        '"' => [0x0A, 0x0A, 0, 0, 0, 0, 0],
        '#' => [0x0A, 0x0A, 0x1F, 0x0A, 0x1F, 0x0A, 0x0A],
        '%' => [0x18, 0x19, 0x02, 0x04, 0x08, 0x13, 0x03],
        '<' => [0x02, 0x04, 0x08, 0x10, 0x08, 0x04, 0x02],
        '>' => [0x08, 0x04, 0x02, 0x01, 0x02, 0x04, 0x08],
        '|' => [0x04, 0x04, 0x04, 0x04, 0x04, 0x04, 0x04],
        '@' => [0x0E, 0x11, 0x01, 0x0D, 0x15, 0x15, 0x0E],
        _ => [0; 7],
    }
}

fn rect_bytes(rect: Rect) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0..4].copy_from_slice(&rect.min.x.to_le_bytes());
    b[4..8].copy_from_slice(&rect.min.y.to_le_bytes());
    b[8..12].copy_from_slice(&rect.max.x.to_le_bytes());
    b[12..16].copy_from_slice(&rect.max.y.to_le_bytes());
    b
}

#[cfg(test)]
mod resize_tests {
    use super::*;

    #[test]
    fn default_screen_is_1024_by_768() {
        let device = DrawDevice::new();
        assert_eq!((device.width, device.height), (1024, 768));
    }

    #[test]
    fn mouse_records_are_fixed_width_and_the_ring_drops_oldest() {
        let mut field = [b' '; 12];
        mouse_field(&mut field, -123);
        assert_eq!(&field, b"       -123 ");
        let mut stream =
            MouseStream { records: [[b' '; 49]; 256], head: 0, len: 0, partial: None, msec: 0 };
        for n in 0..=256u16 {
            let mut record = [b' '; 49];
            record[0] = n as u8;
            stream.push(record);
        }
        assert_eq!(stream.len, 256);
        assert_eq!(stream.head, 1);
        assert_eq!(stream.pop().expect("oldest live record")[0], 1);
    }

    fn read_all<const N: usize>(ring: &mut MouseStream<N>) -> Vec<[u8; N]> {
        let mut out = Vec::new();
        let mut record = [0u8; N];
        while ring.read_into(&mut record) == Some(N) {
            out.push(record);
        }
        out
    }

    fn seq(record: &[u8; MOUSEX_RECORD]) -> u32 {
        u32::from_le_bytes(record[50..54].try_into().expect("4"))
    }

    #[test]
    fn legacy_mouse_record_bytes_are_unchanged() {
        assert_eq!(
            &mouse_record(b'm', 12, -3, 5, 7),
            b"m         12          -3           5           7 "
        );
        assert_eq!(
            &mouse_record(b'r', 1024, 768, 0, i64::from(-2i32)),
            b"r       1024         768           0          -2 "
        );
    }

    #[test]
    fn mousex_record_golden_vector() {
        let mut x = MouseX::new();
        x.ring.msec = 0x0102_0304;
        let record = x.encode(b'm', 640, 480, 9, u32::MAX, MOD_TEST_CTRL_META);
        let mut want = [0u8; MOUSEX_RECORD];
        want[..49].copy_from_slice(b"m        640         480           9  4294967295 ");
        want[49] = 0x09;
        want[50..].copy_from_slice(&[0x04, 0x03, 0x02, 0x01]);
        assert_eq!(record, want);
        assert_eq!(x.ring.msec, 0x0102_0305);
    }

    const MOD_TEST_CTRL_META: u8 = 0x01 | 0x08;

    #[test]
    fn mousex_has_one_opener_counted_across_dups() {
        let mut x = MouseX::new();
        x.record(b'm', 1, 2, 0, 0x04, 10);
        assert!(!x.ring.pending());
        x.open(11).expect("first open");
        assert_eq!(x.open(12), Err("devdraw: mousex in use"));
        x.dup();
        x.close();
        x.record(b'm', 3, 4, 1, 0x01, 13);
        assert_eq!(read_all(&mut x.ring).len(), 2);
        x.close();
        x.record(b'm', 5, 6, 0, 0, 14);
        assert!(!x.ring.pending());
        x.dup();
        assert_eq!(x.opens, 0);
        x.open(15).expect("reopen after the last close");
    }

    #[test]
    fn mousex_open_discards_stale_records_and_queues_a_reset() {
        let mut x = MouseX::new();
        x.open(0).expect("open");
        x.record(b'm', 7, 8, 4, 0x02, 1);
        let mut head = [0u8; 10];
        assert_eq!(x.ring.read_into(&mut head), Some(10));
        x.close();
        x.open(2).expect("reopen");
        let records = read_all(&mut x.ring);
        assert_eq!(records.len(), 1);
        assert_eq!(&records[0][..49], &mouse_record(b'm', 7, 8, 0, 2));
        assert_eq!(records[0][49], 0x02 | MOUSEX_RESET);
    }

    #[test]
    fn mousex_short_reads_resume_mid_record() {
        let mut x = MouseX::new();
        x.open(0).expect("open");
        read_all(&mut x.ring);
        x.record(b'm', 1, 2, 1, 0x01, 3);
        let mut bytes = Vec::new();
        for size in [1usize, 48, 4, 100] {
            let mut chunk = vec![0u8; size];
            let n = x.ring.read_into(&mut chunk).expect("partial record");
            bytes.extend_from_slice(&chunk[..n]);
        }
        assert_eq!(bytes.len(), MOUSEX_RECORD);
        assert_eq!(&bytes[..49], &mouse_record(b'm', 1, 2, 1, 3));
        assert_eq!(bytes[49], 0x01);
        assert_eq!(x.ring.read_into(&mut [0u8; 8]), None);
    }

    #[test]
    fn mousex_coalesces_pure_motion_without_gaps() {
        let mut x = MouseX::new();
        x.open(0).expect("open");
        read_all(&mut x.ring);
        x.record(b'm', 10, 20, 1, 0x01, 100);
        x.record(b'm', 11, 21, 1, 0x01, 101);
        x.record(b'm', 12, 22, 1, 0x01, 102);
        let records = read_all(&mut x.ring);
        assert_eq!(records.len(), 1);
        assert_eq!(&records[0][..49], &mouse_record(b'm', 12, 22, 1, 102));
        assert_eq!(records[0][49], 0x01);
        assert_eq!(seq(&records[0]), 1);

        x.record(b'm', 13, 23, 1, 0x02, 103);
        x.record(b'm', 14, 24, 5, 0x02, 104);
        x.record(b'm', 15, 25, 5 | 8, 0x02, 105);
        x.record(b'm', 16, 26, 5, 0x02, 106);
        x.record(b'm', 17, 27, 5, 0x02, 107);
        let records = read_all(&mut x.ring);
        assert_eq!(records.len(), 4);
        assert_eq!(&records[0][..49], &mouse_record(b'm', 13, 23, 1, 103));
        assert_eq!(records[0][49], 0x02);
        assert_eq!(&records[1][..49], &mouse_record(b'm', 14, 24, 5, 104));
        assert_eq!(&records[2][..49], &mouse_record(b'm', 15, 25, 5 | 8, 105));
        assert_eq!(&records[3][..49], &mouse_record(b'm', 17, 27, 5, 107));
        let seqs: Vec<u32> = records.iter().map(seq).collect();
        assert_eq!(seqs.windows(2).map(|w| w[1] == w[0] + 1).collect::<Vec<_>>(), [true, true, true]);
    }

    #[test]
    fn mousex_sequence_wraps_and_overflow_resets_with_a_gap() {
        let mut x = MouseX::new();
        x.ring.msec = u32::MAX;
        x.open(0).expect("open");
        x.record(b'm', 0, 0, 0, 0, 1);
        let seqs: Vec<u32> = read_all(&mut x.ring).iter().map(seq).collect();
        assert_eq!(seqs, [u32::MAX, 0]);
        x.record(b'r', 800, 600, 0, 0, 2);
        for n in 0..300 {
            let buttons = 1 + ((n & 1) << 1);
            x.record(b'm', n, n, buttons, 0x04, 3);
        }
        let records = read_all(&mut x.ring);
        let reset = records.iter().rposition(|r| r[49] & MOUSEX_RESET != 0).expect("reset");
        assert_eq!(seq(&records[reset]), 1 + 256);
        assert_eq!(&records[reset][..49], &mouse_record(b'm', 255, 255, 0, 3));
        assert_eq!(records[reset + 1][0], b'r');
        assert_eq!(seq(&records[reset + 1]), 258);
        assert_eq!(seq(records.last().expect("newest")), 1 + 300 + 2);
        assert!(records.windows(2).skip(reset + 1).all(|w| seq(&w[1]) == seq(&w[0]) + 1));
    }

    #[test]
    fn resize_reaches_both_mouse_rings() {
        MOUSEX.lock(&LockNode::new()).open(0).expect("open");
        read_mousex_all();
        push_resize_mouse(800, 600);
        let legacy = read_all(&mut MOUSE.lock(&LockNode::new()));
        assert_eq!(&legacy.last().expect("legacy r")[..25], &mouse_record(b'r', 800, 600, 0, 0)[..25]);
        let ext = read_mousex_all();
        assert_eq!(&ext[0][..25], &legacy.last().expect("legacy r")[..25]);
        MOUSEX.lock(&LockNode::new()).close();
    }

    fn read_mousex_all() -> Vec<[u8; MOUSEX_RECORD]> {
        read_all(&mut MOUSEX.lock(&LockNode::new()).ring)
    }

    #[test]
    fn new_control_record_is_144_bytes_and_new_is_the_ctl_fd() {
        let mut device = DrawDevice::with_screen(1024, 768);
        let root = device.attach();
        let new = device.walk(&root, b"new").expect("walk new");
        let mut opened = device.open(&new, ORDWR).expect("open new");
        let mut record = [0u8; 144];
        assert_eq!(device.read(&mut opened, &mut record, u64::MAX).expect("read ctl"), 144);
        assert_eq!(opened.offset, 144);
        assert_eq!(qid_node(opened.qid.path), NODE_CTL, "Harvey: new opens as ctl");
        assert!(device.write(&mut opened, b"v", 0).is_err(), "the new fd takes no draw data");
        let dir = device.walk(&root, qid_client(opened.qid.path).to_string().as_bytes());
        let data = device.walk(&dir.expect("client dir"), b"data").expect("walk data");
        let mut opened = device.open(&data, ORDWR).expect("open data");
        assert_eq!(record.chunks_exact(12).count(), 12);
        assert!(record.chunks_exact(12).any(|field| field == b"   r8g8b8a8 "));
        assert!(record.chunks_exact(12).any(|field| field == b"       1024 "));
        assert!(record.chunks_exact(12).any(|field| field == b"        768 "));
        device.write(&mut opened, b"v", 0).expect("flush through new");
        let client_id = qid_client(opened.qid.path);
        let mut alloc = [0u8; 51];
        alloc[0] = b'b';
        alloc[1..5].copy_from_slice(&1u32.to_le_bytes());
        alloc[10..14].copy_from_slice(&CHAN_RGBA32.to_le_bytes());
        alloc[15..31].copy_from_slice(&rect_bytes(Rect::from_coords(0, 0, 16, 16)));
        alloc[31..47].copy_from_slice(&rect_bytes(Rect::from_coords(0, 0, 16, 16)));
        device.write(&mut opened, &alloc, 0).expect("client-library alloc layout");
        let client = device.client(client_id).expect("client");
        assert_eq!(client.image(1).expect("allocated image").rect, Rect::from_coords(0, 0, 16, 16));
    }

    #[test]
    fn resize_preserves_overlap_rebinds_and_notifies_refresh() {
        let mut device = DrawDevice::with_screen(64, 64);
        let root = device.attach();
        let new = device.walk(&root, b"new").expect("walk new");
        let opened = device.open(&new, ORDWR).expect("open new");
        let client_id = qid_client(opened.qid.path);
        let mut client = device.client_mut(client_id).expect("client");
        Arc::make_mut(&mut client.fb).put_pixel(3, 4, 0x1122_3344);

        device.resize_screen(128, 96, 7);
        let client = device.client(client_id).expect("resized client");
        assert_eq!((client.fb.width(), client.fb.height()), (128, 96));
        assert_eq!(client.fb.pixel(3, 4), Some(0x1122_3344));
        assert_eq!(client.fb.pixel(100, 80), Some(0x0000_00FF));
        assert_eq!(client.screen.rect, Rect::from_coords(0, 0, 128, 96));
        assert_eq!(client.screen.gpu_res_id, Some(7));

        let dir = device.walk(&root, client_id.to_string().as_bytes()).expect("client dir");
        let refresh = device.walk(&dir, b"refresh").expect("refresh");
        let mut refresh = device.open(&refresh, OREAD).expect("open refresh");
        let mut bytes = [0u8; 40];
        assert_eq!(device.read(&mut refresh, &mut bytes, 0).expect("read refresh"), 20);
        let mut want = 0u32.to_le_bytes().to_vec();
        want.extend_from_slice(&rect_bytes(Rect::from_coords(0, 0, 128, 96)));
        assert_eq!(&bytes[..20], &want[..], "id 0, then the new screen rect");
        assert!(device.read(&mut refresh, &mut bytes, 0).is_err(), "drained: a live read blocks");

        device.resize_screen(32, 32, 8);
        let client = device.client(client_id).expect("shrunk client");
        assert_eq!(client.fb.pixel(3, 4), Some(0x1122_3344));
        assert_eq!(client.fb.pixel(40, 40), None);
        assert_eq!(client.screen.gpu_res_id, Some(8));
    }
}

#[cfg(test)]
mod refresh_wake_tests {
    use super::*;

    #[test]
    fn the_tick_wakes_only_a_waiting_reader_with_records() {
        let mut client = DrawClient::new(1, 8, 8, None);
        let mut buf = [0u8; REFRESH_RECORD];
        let mut waiting = false;
        assert_eq!(client.poll_refresh(&mut buf, &mut waiting), Ok(None));
        assert!(waiting && client.refresh_waiters == 1 && !client.refresh_wake);
        client.queue_refresh(0, Rect::from_coords(0, 0, 8, 8));
        assert!(client.refresh_wake, "a record for a sleeping reader wakes the tick");
        assert_eq!(client.poll_refresh(&mut buf, &mut waiting), Ok(Some(20)));
        assert!(!waiting && client.refresh_waiters == 0 && !client.refresh_wake);
        client.queue_refresh(0, Rect::from_coords(0, 0, 4, 4));
        assert!(!client.refresh_wake, "unread records with no reader cost no wakes");
    }
}

#[cfg(test)]
mod composite_tests {
    use super::*;
    use alloc::rc::Rc;
    use core::cell::RefCell;

    const BLACK: u32 = 0x0000_00FF;
    const RED: u32 = 0xFF00_00FF;
    const WIN: Rect = Rect::from_coords(0, 0, 48, 48);

    struct Fixture {
        dev: DrawDevice,
        owner: u32,
        owner_new: Chan,
        owner_data: Chan,
        owner_ctl: Chan,
        child: u32,
        child_new: Chan,
        child_data: Chan,
    }

    fn new_client(dev: &mut DrawDevice) -> (u32, Chan) {
        let root = dev.attach();
        let new = dev.walk(&root, b"new").expect("walk new");
        let new = dev.open(&new, ORDWR).expect("open new");
        (qid_client(new.qid.path), new)
    }

    fn walk_file(dev: &DrawDevice, id: u32, name: &[u8]) -> Chan {
        let root = dev.attach();
        let dir = dev.walk(&root, id.to_string().as_bytes()).expect("client dir");
        dev.walk(&dir, name).expect("walk file")
    }

    fn open_file(dev: &mut DrawDevice, id: u32, name: &[u8], mode: u32) -> Chan {
        let file = walk_file(dev, id, name);
        dev.open(&file, mode).expect("open file")
    }

    fn alloc(id: u32, rect: Rect, repl: bool, color: u32) -> Vec<u8> {
        let clip = if repl { Rect::from_coords(-9999, -9999, 9999, 9999) } else { rect };
        let mut p = alloc::vec![0u8; 51];
        p[0] = b'b';
        p[1..5].copy_from_slice(&id.to_le_bytes());
        p[10..14].copy_from_slice(&CHAN_RGBA32.to_le_bytes());
        p[14] = u8::from(repl);
        p[15..31].copy_from_slice(&rect_bytes(rect));
        p[31..47].copy_from_slice(&rect_bytes(clip));
        p[47..51].copy_from_slice(&color.to_le_bytes());
        p
    }

    fn name_packet(op: u8, id: u32, publish: Option<bool>, name: &[u8]) -> Vec<u8> {
        let mut p = alloc::vec![op];
        p.extend_from_slice(&id.to_le_bytes());
        if let Some(publish) = publish {
            p.push(u8::from(publish));
        }
        p.push(name.len() as u8);
        p.extend_from_slice(name);
        p
    }

    fn load(id: u32, r: Rect, color: u32) -> Vec<u8> {
        let mut p = alloc::vec![b'y'];
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&rect_bytes(r));
        for _ in 0..(r.dx() * r.dy()) {
            p.extend_from_slice(&color.to_le_bytes());
        }
        p
    }

    fn draw(dst: u32, src: u32, r: Rect) -> Vec<u8> {
        let mut p = alloc::vec![b'd'];
        p.extend_from_slice(&dst.to_le_bytes());
        p.extend_from_slice(&src.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(&rect_bytes(r));
        for _ in 0..2 {
            p.extend_from_slice(&r.min.x.to_le_bytes());
            p.extend_from_slice(&r.min.y.to_le_bytes());
        }
        p
    }

    fn free(id: u32) -> Vec<u8> {
        let mut p = alloc::vec![b'f'];
        p.extend_from_slice(&id.to_le_bytes());
        p
    }

    fn fixture(composite: bool) -> Fixture {
        let mut dev = DrawDevice::with_screen(64, 64);
        let (owner, owner_new) = new_client(&mut dev);
        let mut owner_data = open_file(&mut dev, owner, b"data", OWRITE);
        let mut owner_ctl = owner_new.dup();
        dev.ref_open(owner_ctl.qid.path);
        if composite {
            dev.write(&mut owner_ctl, b"composite on\n", 0).expect("composite on");
        }
        dev.write(&mut owner_data, &alloc(1, WIN, false, BLACK), 0).expect("owner alloc");
        dev.write(&mut owner_data, &name_packet(b'N', 1, Some(true), b"win"), 0).expect("publish");
        let (child, child_new) = new_client(&mut dev);
        let mut child_data = open_file(&mut dev, child, b"data", OWRITE);
        dev.write(&mut child_data, &name_packet(b'n', 5, None, b"win"), 0).expect("attach");
        Fixture { dev, owner, owner_new, owner_data, owner_ctl, child, child_new, child_data }
    }

    fn rects(bytes: &[u8]) -> Vec<Rect> {
        bytes
            .chunks_exact(16)
            .map(|b| {
                let f = |i: usize| i32::from_le_bytes(b[i..i + 4].try_into().expect("4"));
                Rect::from_coords(f(0), f(4), f(8), f(12))
            })
            .collect()
    }

    fn drain(dev: &mut DrawDevice, damage: &mut Chan) -> Vec<Rect> {
        let mut buf = [0u8; 1024];
        let n = dev.read(damage, &mut buf, 0).expect("read damage") as usize;
        assert_eq!(dev.read(damage, &mut buf, 0).expect("drained"), 0);
        rects(&buf[..n])
    }

    fn flush_fb(dev: &DrawDevice) -> Option<*const Framebuffer2D> {
        dev.pending_flush.as_ref().map(|(fb, _)| Arc::as_ptr(fb))
    }

    fn fb_of(dev: &DrawDevice, id: u32) -> *const Framebuffer2D {
        Arc::as_ptr(&dev.client(id).expect("client").fb)
    }

    fn child_load(f: &mut Fixture, id: u32, r: Rect) {
        f.dev.write(&mut f.child_data, &load(id, r, RED), 0).expect("child load");
    }

    #[test]
    fn legacy_child_writes_mirror_into_owner_image_and_screen() {
        let mut f = fixture(false);
        child_load(&mut f, 5, Rect::from_coords(2, 3, 6, 7));
        let owner = f.dev.client(f.owner).expect("owner");
        assert_eq!(owner.pixel(1, 2, 3), Some(RED));
        assert_eq!(owner.pixel(0, 2, 3), Some(RED));
    }

    #[test]
    fn legacy_child_flush_presents_owner_framebuffer() {
        let mut f = fixture(false);
        child_load(&mut f, 5, Rect::from_coords(0, 0, 2, 2));
        f.dev.write(&mut f.child_data, b"v", 0).expect("flush");
        assert_eq!(flush_fb(&f.dev), Some(fb_of(&f.dev, f.owner)));
    }

    #[test]
    fn unpublish_cuts_child_links() {
        let mut f = fixture(false);
        let unpublish = name_packet(b'N', 1, Some(false), b"win");
        f.dev.write(&mut f.owner_data, &unpublish, 0).expect("unpublish");
        child_load(&mut f, 5, Rect::from_coords(0, 0, 2, 2));
        let owner = f.dev.client(f.owner).expect("owner");
        assert_eq!(owner.pixel(1, 0, 0), Some(BLACK));
        assert_eq!(owner.pixel(0, 0, 0), Some(BLACK));
        assert!(f.dev.client(f.child).expect("child").named_links.is_empty());
    }

    #[test]
    fn composite_ctl_verb_is_idempotent_and_strict() {
        let mut f = fixture(true);
        f.dev.write(&mut f.owner_ctl, b"composite on\n", 0).expect("idempotent");
        assert!(f.dev.write(&mut f.owner_ctl, b"composite off\n", 0).is_err());
        assert!(f.dev.write(&mut f.owner_ctl, b"composite\n", 0).is_err());
    }

    #[test]
    fn composite_writes_backing_only_and_damage_owner() {
        let mut f = fixture(true);
        let mut damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        let y = Rect::from_coords(2, 3, 6, 7);
        child_load(&mut f, 5, y);
        let big_y = Rect::from_coords(20, 0, 21, 1);
        let mut compressed = alloc::vec![b'Y'];
        compressed.extend_from_slice(&5u32.to_le_bytes());
        compressed.extend_from_slice(&rect_bytes(big_y));
        // A,B,G,R: Plan 9 r8g8b8a8 memory order for opaque green.
        compressed.extend_from_slice(&[0x83, 0xFF, 0x00, 0xFF, 0x00]);
        f.dev.write(&mut f.child_data, &compressed, 0).expect("Y");
        let src = alloc(2, Rect::from_coords(0, 0, 1, 1), true, RED);
        f.dev.write(&mut f.child_data, &src, 0).expect("src");
        let d = Rect::from_coords(10, 20, 30, 30);
        f.dev.write(&mut f.child_data, &draw(5, 2, d), 0).expect("d");
        let owner = f.dev.client(f.owner).expect("owner");
        assert_eq!(owner.pixel(1, 2, 3), Some(RED));
        assert_eq!(owner.pixel(1, 20, 0), Some(0x00FF_00FF));
        assert_eq!(owner.pixel(1, 15, 25), Some(RED));
        assert!(owner.fb.pixels().iter().all(|&p| p == BLACK));
        assert_eq!(drain(&mut f.dev, &mut damage), [y, big_y, d]);
    }

    #[test]
    fn composite_child_flush_presents_nothing_but_owner_flush_does() {
        let mut f = fixture(true);
        let r = Rect::from_coords(0, 0, 2, 2);
        child_load(&mut f, 5, r);
        f.dev.write(&mut f.child_data, b"v", 0).expect("child flush");
        assert!(f.dev.pending_flush.is_none());
        assert!(f.dev.client(f.child).expect("child").refresh.is_empty(), "v queues no refresh");
        f.dev.write(&mut f.owner_data, &draw(0, 1, r), 0).expect("owner shows");
        f.dev.write(&mut f.owner_data, b"v", 0).expect("owner flush");
        assert_eq!(flush_fb(&f.dev), Some(fb_of(&f.dev, f.owner)));
    }

    /// A hook that answers a command with its rectangle of `bytes`-colored
    /// pixels and knows every resource as a 64 KiB blob.
    struct FakeBlit {
        calls: Rc<RefCell<Vec<BlitCmd>>>,
        bytes: Rc<Vec<u8>>,
    }

    impl HostBlit for FakeBlit {
        fn blit(&mut self, cmd: &BlitCmd, rows: &mut Vec<u8>) -> Result<()> {
            self.calls.borrow_mut().push(*cmd);
            for _ in 0..cmd.src_rect.dx() * cmd.src_rect.dy() {
                rows.extend_from_slice(&self.bytes);
            }
            Ok(())
        }

        fn blob_len(&self, _res: u32) -> Option<u64> {
            Some(64 * 1024)
        }
    }

    /// A hook with no blob to its name.
    struct NoBlobs;

    impl HostBlit for NoBlobs {
        fn blit(&mut self, _cmd: &BlitCmd, _rows: &mut Vec<u8>) -> Result<()> {
            panic!("nothing is bound, so nothing is blitted")
        }

        fn blob_len(&self, _res: u32) -> Option<u64> {
            None
        }
    }

    /// The hook's pixel for B = 0x10, G = 0x20, R = 0x30, A = 0xFF: the
    /// scanout's bytes are `0x10 0x20 0x30 0xFF` and an image stores
    /// `0xRRGGBBAA`.
    const FROM_HOOK: u32 = 0x3020_10FF;

    #[test]
    fn host_blit_rows_go_into_the_destination_and_mirror_into_its_owner() {
        let mut f = fixture(true);
        let calls = Rc::new(RefCell::new(Vec::new()));
        f.dev.set_host_blit(Box::new(FakeBlit {
            calls: Rc::clone(&calls),
            bytes: Rc::new(alloc::vec![0x10, 0x20, 0x30, 0xFF]),
        }));
        let mut damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        let mut child_ctl = f.child_new.dup();
        f.dev.write(&mut f.child_data, &alloc(2, WIN, false, RED), 0).expect("src");
        f.dev.write(&mut child_ctl, b"bind-gpu 2 100\n", 0).expect("bind");
        let r = Rect::from_coords(4, 4, 12, 12);
        // S is a straight copy for any source; SoverD only for an opaque one.
        f.dev.write(&mut f.child_data, &[b'O', OP_S], 0).expect("op S");
        f.dev.write(&mut f.child_data, &draw(5, 2, r), 0).expect("blit");
        assert_eq!(calls.borrow().len(), 1);
        let call = calls.borrow()[0];
        // The source image travels with the command: its stride and its top-left pixel.
        assert_eq!((call.src_stride, call.src_origin), (48 * 4, WIN.min));
        assert_eq!((call.src_rect, call.dst_point), (r, r.min));
        // The window's image has no host resource, and 0 says so.
        assert_eq!(call.dst_res, 0);
        let child = f.dev.client(f.child).expect("child");
        assert_eq!(child.pixel(5, 4, 4), Some(FROM_HOOK));
        assert_eq!(child.pixel(5, 5, 5), Some(FROM_HOOK));
        assert_eq!(child.pixel(5, 11, 11), Some(FROM_HOOK));
        assert_eq!(child.pixel(5, 12, 12), Some(BLACK), "the rectangle's edges are outside it");
        // Into the owner's image for its composite, and damaged there; a
        // managed owner's screen is its own to present.
        let owner = f.dev.client(f.owner).expect("owner");
        assert_eq!(owner.pixel(1, 5, 5), Some(FROM_HOOK));
        assert!(owner.fb.pixels().iter().all(|&p| p == BLACK));
        assert_eq!(drain(&mut f.dev, &mut damage), [r]);
    }

    #[test]
    fn host_blit_rows_reach_a_presenting_clients_screen_and_its_flush_covers_them() {
        let mut dev = DrawDevice::with_screen(64, 64);
        dev.set_scanout_resource(3);
        let calls = Rc::new(RefCell::new(Vec::new()));
        dev.set_host_blit(Box::new(FakeBlit {
            calls: Rc::clone(&calls),
            bytes: Rc::new(alloc::vec![0x10, 0x20, 0x30, 0xFF]),
        }));
        let (id, mut ctl) = new_client(&mut dev);
        let mut data = open_file(&mut dev, id, b"data", OWRITE);
        dev.write(&mut data, &alloc(1, WIN, false, RED), 0).expect("src");
        dev.write(&mut ctl, b"bind-gpu 1 100\n", 0).expect("bind");
        let r = Rect::from_coords(4, 4, 12, 12);
        // S is a straight copy for any source; SoverD only for an opaque one.
        dev.write(&mut data, &[b'O', OP_S], 0).expect("op S");
        dev.write(&mut data, &draw(0, 1, r), 0).expect("blit");
        assert_eq!(calls.borrow()[0].dst_res, 3, "the destination is the scanout's resource");
        assert_eq!(dev.client(id).expect("client").pixel(0, 5, 5), Some(FROM_HOOK));
        assert!(
            dev.pending_flush.is_none(),
            "the hook showed it; the flush is the client's to ask"
        );
        dev.write(&mut data, b"v", 0).expect("flush");
        // The flush that follows sends the image's own pixels for the
        // rectangle: the same ones now, so what was read back stays shown.
        assert_eq!(dev.pending_flush.as_ref().map(|(_, dirty)| *dirty), Some(Some(r)));
    }

    #[test]
    fn a_bind_names_a_blob_once_a_hook_is_installed() {
        let mut f = fixture(false);
        let mut child_ctl = f.child_new.dup();
        // No hook: nothing to check the resource against.
        f.dev.write(&mut child_ctl, b"bind-gpu 5 100\n", 0).expect("bind");
        f.dev.set_host_blit(Box::new(NoBlobs));
        assert_eq!(
            f.dev.write(&mut child_ctl, b"bind-gpu 5 101\n", 0),
            Err("devdraw: bind-gpu: the resource is not a mapped blob")
        );
        assert_eq!(
            f.dev.client(f.child).expect("child").image(5).expect("the window's image").gpu_res_id,
            Some(100)
        );
    }

    #[test]
    fn owner_paints_generate_no_damage() {
        let mut f = fixture(true);
        let mut damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        let r = Rect::from_coords(0, 0, 4, 4);
        f.dev.write(&mut f.owner_data, &load(1, r, RED), 0).expect("image");
        f.dev.write(&mut f.owner_data, &load(0, r, RED), 0).expect("screen");
        f.dev.write(&mut f.owner_data, b"v", 0).expect("flush");
        assert!(drain(&mut f.dev, &mut damage).is_empty());
    }

    #[test]
    fn damage_coalesces_intersecting_and_touching_rects() {
        let mut f = fixture(true);
        let mut damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        for r in [
            Rect::from_coords(0, 0, 4, 4),
            Rect::from_coords(2, 2, 6, 6),
            Rect::from_coords(6, 0, 8, 2),
            Rect::from_coords(20, 20, 22, 22),
        ] {
            child_load(&mut f, 5, r);
        }
        assert_eq!(
            drain(&mut f.dev, &mut damage),
            [Rect::from_coords(0, 0, 8, 6), Rect::from_coords(20, 20, 22, 22)]
        );
    }

    fn scatter(f: &mut Fixture, count: i32) {
        for i in 0..count {
            let (x, y) = ((i % 16) * 2, (i / 16) * 2);
            child_load(f, 5, Rect::from_coords(x, y, x + 1, y + 1));
        }
    }

    #[test]
    fn damage_overflow_collapses_to_one_screen_rect() {
        let mut f = fixture(true);
        let mut damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        scatter(&mut f, 32);
        assert_eq!(drain(&mut f.dev, &mut damage).len(), 32);
        scatter(&mut f, 33);
        assert_eq!(drain(&mut f.dev, &mut damage), [Rect::from_coords(0, 0, 64, 64)]);
        assert!(drain(&mut f.dev, &mut damage).is_empty());
    }

    #[test]
    fn damage_split_reads_ignore_offset_and_snapshot_per_drain() {
        let mut f = fixture(true);
        let mut damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        let mut buf = [0u8; 64];
        assert_eq!(f.dev.read(&mut damage, &mut buf, 0).expect("clean"), 0);
        for split in [1usize, 7] {
            let r = Rect::from_coords(10, 20, 30, 30);
            child_load(&mut f, 5, r);
            let mut record = [0u8; 16];
            let head = f.dev.read(&mut damage, &mut record[..split], 999).expect("head");
            assert_eq!(head, split as u64);
            let later = Rect::from_coords(40, 40, 41, 41);
            child_load(&mut f, 5, later);
            let tail = f.dev.read(&mut damage, &mut record[split..], 0).expect("tail");
            assert_eq!(tail, (16 - split) as u64);
            assert_eq!(rects(&record), [r]);
            assert_eq!(drain(&mut f.dev, &mut damage), [later]);
        }
    }

    #[test]
    fn freeing_owner_image_cuts_links_and_drops_damage() {
        let mut f = fixture(true);
        let mut damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        child_load(&mut f, 5, Rect::from_coords(0, 0, 2, 2));
        f.dev.write(&mut f.owner_data, &free(1), 0).expect("free");
        assert!(f.dev.client(f.child).expect("child").named_links.is_empty());
        assert!(drain(&mut f.dev, &mut damage).is_empty());
    }

    #[test]
    fn composite_unpublish_cuts_links_drops_damage_and_child_presents_itself() {
        let mut f = fixture(true);
        let mut damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        child_load(&mut f, 5, Rect::from_coords(0, 0, 2, 2));
        let unpublish = name_packet(b'N', 1, Some(false), b"win");
        f.dev.write(&mut f.owner_data, &unpublish, 0).expect("unpublish");
        assert!(drain(&mut f.dev, &mut damage).is_empty());
        child_load(&mut f, 5, Rect::from_coords(4, 4, 6, 6));
        f.dev.write(&mut f.child_data, b"v", 0).expect("flush");
        assert!(drain(&mut f.dev, &mut damage).is_empty());
        assert!(f.dev.pending_flush.is_none(), "image 5 is off screen now");
        child_load(&mut f, 0, Rect::from_coords(4, 4, 6, 6));
        f.dev.write(&mut f.child_data, b"v", 0).expect("flush");
        let presented = f.dev.pending_flush.as_ref().map(|(fb, r)| (Arc::as_ptr(fb), *r));
        let want = (fb_of(&f.dev, f.child), Some(Rect::from_coords(4, 4, 6, 6)));
        assert_eq!(presented, Some(want), "its own screen still presents");
    }

    #[test]
    fn owner_close_lets_child_present_itself() {
        let mut f = fixture(true);
        for chan in [&f.owner_new, &f.owner_data, &f.owner_ctl] {
            f.dev.close(chan);
        }
        assert!(f.dev.client(f.owner).is_none());
        child_load(&mut f, 5, Rect::from_coords(0, 0, 2, 2));
        f.dev.write(&mut f.child_data, b"v", 0).expect("flush");
        assert!(f.dev.pending_flush.is_none(), "the window image went with its owner");
        child_load(&mut f, 0, Rect::from_coords(0, 0, 2, 2));
        f.dev.write(&mut f.child_data, b"v", 0).expect("flush");
        assert_eq!(flush_fb(&f.dev), Some(fb_of(&f.dev, f.child)));
    }

    /// iter6-acme 18-acme-exited.png: rio reallocated acme's window image on
    /// resize (freeing the old one, as Harvey rio does) and acme's next `v`
    /// scanned its private, never-drawn framebuffer out over the whole screen.
    #[test]
    fn a_child_whose_window_image_was_freed_never_scans_out_its_framebuffer() {
        for composite in [false, true] {
            let mut f = fixture(composite);
            child_load(&mut f, 5, Rect::from_coords(0, 0, 8, 8));
            f.dev.write(&mut f.owner_data, &free(1), 0).expect("owner frees old window image");
            f.dev.write(&mut f.child_data, b"v", 0).expect("flush after the cut");
            assert!(f.dev.pending_flush.is_none(), "composite={composite}: writes before the cut");
            child_load(&mut f, 5, Rect::from_coords(8, 8, 16, 16));
            f.dev.write(&mut f.child_data, b"v", 0).expect("flush");
            assert!(f.dev.pending_flush.is_none(), "composite={composite}: writes after the cut");
            f.dev.write(&mut f.child_data, b"v", 0).expect("empty flush");
            assert!(f.dev.pending_flush.is_none(), "composite={composite}: empty flush");
        }
    }

    /// Harvey drawflush: a `v` scans out the screen rects drawn since the last
    /// one, and nothing when none were; off-screen images are never flushed.
    #[test]
    fn pending_flush_does_not_force_framebuffer_copy_on_later_draws() {
        let mut f = fixture(false);
        f.dev.write(&mut f.owner_data, &alloc(2, WIN, false, RED), 0).expect("alloc");
        let r = Rect::from_coords(1, 1, 5, 5);
        f.dev.write(&mut f.owner_data, &load(2, r, RED), 0).expect("load");
        f.dev.write(&mut f.owner_data, &draw(0, 2, r), 0).expect("show");
        f.dev.write(&mut f.owner_data, b"v", 0).expect("flush");
        assert!(f.dev.pending_flush.is_some());
        let before = fb_of(&f.dev, f.owner);
        let shown = Rect::from_coords(2, 2, 6, 6);
        f.dev.write(&mut f.owner_data, &draw(0, 2, shown), 0).expect("second show");
        assert_eq!(fb_of(&f.dev, f.owner), before, "pending weak flush forced a copy");
    }

    #[test]
    fn flush_scans_out_only_screen_rects() {
        let mut f = fixture(false);
        f.dev.write(&mut f.owner_data, b"v", 0).expect("empty flush");
        assert!(f.dev.pending_flush.is_none());
        f.dev.write(&mut f.owner_data, &alloc(2, WIN, false, RED), 0).expect("off-screen alloc");
        let load2 = load(2, Rect::from_coords(0, 0, 40, 40), RED);
        f.dev.write(&mut f.owner_data, &load2, 0).expect("off-screen load");
        f.dev.write(&mut f.owner_data, b"v", 0).expect("off-screen flush");
        assert!(f.dev.pending_flush.is_none());
        let shown = Rect::from_coords(3, 4, 9, 10);
        f.dev.write(&mut f.owner_data, &draw(0, 2, shown), 0).expect("show");
        f.dev.write(&mut f.owner_data, b"v", 0).expect("flush");
        let (fb, r) = f.dev.pending_flush.take().expect("presents");
        assert_eq!((Arc::as_ptr(&fb), r), (fb_of(&f.dev, f.owner), Some(shown)));
    }

    #[test]
    fn the_store_holds_one_body_per_id_until_free_or_close() {
        let mut f = fixture(true);
        assert_eq!(f.dev.stored_images(), 2, "the owner's image and the child's n snapshot");
        f.dev.write(&mut f.child_data, &free(5), 0).expect("child free");
        assert_eq!(f.dev.stored_images(), 1);
        assert!(f.dev.write(&mut f.child_data, &free(5), 0).is_err(), "a freed id is unknown");
        f.dev.write(&mut f.child_data, &name_packet(b'n', 5, None, b"win"), 0).expect("re-attach");
        assert_eq!(f.dev.stored_images(), 2);
        for chan in [&f.owner_new, &f.owner_data, &f.owner_ctl] {
            f.dev.close(chan);
        }
        assert_eq!(f.dev.stored_images(), 1, "the owner's close released its image");
        child_load(&mut f, 5, Rect::from_coords(0, 0, 2, 2));
        assert_eq!(f.dev.client(f.child).expect("child").pixel(5, 1, 1), Some(RED));
        f.dev.close(&f.child_data);
        f.dev.close(&f.child_new);
        assert_eq!(f.dev.stored_images(), 0);
    }

    #[test]
    fn child_close_keeps_owner_damage() {
        let mut f = fixture(true);
        let mut damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        let r = Rect::from_coords(1, 1, 3, 3);
        child_load(&mut f, 5, r);
        f.dev.close(&f.child_data);
        f.dev.close(&f.child_new);
        assert!(f.dev.client(f.child).is_none());
        assert_eq!(drain(&mut f.dev, &mut damage), [r]);
    }

    #[test]
    fn reattach_links_new_image_and_free_cuts_old() {
        let mut f = fixture(true);
        let mut damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        f.dev.write(&mut f.child_data, &name_packet(b'n', 6, None, b"win"), 0).expect("reattach");
        f.dev.write(&mut f.child_data, &free(5), 0).expect("free old");
        assert_eq!(f.dev.client(f.child).expect("child").named_links.len(), 1);
        let r = Rect::from_coords(8, 8, 9, 9);
        child_load(&mut f, 6, r);
        f.dev.write(&mut f.child_data, b"v", 0).expect("flush");
        assert!(f.dev.pending_flush.is_none());
        assert_eq!(drain(&mut f.dev, &mut damage), [r]);
    }

    #[test]
    fn damage_alone_keeps_client_alive() {
        let mut f = fixture(true);
        let damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        let dup = damage.dup();
        f.dev.ref_open(dup.qid.path);
        for chan in [&f.owner_new, &f.owner_data, &f.owner_ctl, &dup] {
            f.dev.close(chan);
        }
        assert!(f.dev.client(f.owner).is_some());
        f.dev.close(&damage);
        assert!(f.dev.client(f.owner).is_none());
    }

    #[test]
    fn published_image_zero_keeps_legacy_presentation() {
        let mut f = fixture(true);
        let mut damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        let publish = name_packet(b'N', 0, Some(true), b"scr");
        f.dev.write(&mut f.owner_data, &publish, 0).expect("publish 0");
        f.dev.write(&mut f.child_data, &name_packet(b'n', 7, None, b"scr"), 0).expect("attach 0");
        f.dev.write(&mut f.child_data, &free(5), 0).expect("drop win link");
        child_load(&mut f, 7, Rect::from_coords(0, 0, 2, 2));
        f.dev.write(&mut f.child_data, b"v", 0).expect("flush");
        assert_eq!(f.dev.client(f.owner).expect("owner").pixel(0, 0, 0), Some(RED));
        assert_eq!(flush_fb(&f.dev), Some(fb_of(&f.dev, f.owner)));
        assert!(drain(&mut f.dev, &mut damage).is_empty());
    }

    #[test]
    fn damage_is_read_only_and_stats_0444() {
        let mut f = fixture(true);
        let file = walk_file(&f.dev, f.owner, b"damage");
        assert_eq!(qid_node(file.qid.path), 0x09);
        assert!(f.dev.open(&file, OWRITE).is_err());
        assert!(f.dev.open(&file, ORDWR).is_err());
        let mut damage = f.dev.open(&file, OREAD).expect("OREAD");
        assert!(f.dev.write(&mut damage, b"x", 0).is_err());
        let mut sb = [0u8; 128];
        let n = f.dev.stat(&damage, &mut sb).expect("stat") as usize;
        assert_eq!(u32::from_le_bytes(sb[21..25].try_into().expect("4")), 0o444);
        assert!(sb[..n].windows(6).any(|w| w == b"damage"));
    }

    #[test]
    fn abi_vectors() {
        let hex = |b: &[u8]| b.iter().map(|x| alloc::format!("{x:02x}")).collect::<String>();
        assert_eq!(hex(b"composite on\n"), "636f6d706f73697465206f6e0a");
        let mut f = fixture(true);
        let mut damage = open_file(&mut f.dev, f.owner, b"damage", OREAD);
        child_load(&mut f, 5, Rect::from_coords(10, 20, 30, 30));
        child_load(&mut f, 5, Rect::from_coords(10, 30, 30, 40));
        let mut buf = [0u8; 32];
        assert_eq!(f.dev.read(&mut damage, &mut buf, 0).expect("read"), 16);
        assert_eq!(hex(&buf[..16]), "0a000000140000001e00000028000000");
    }
}

#[cfg(test)]
mod chan_tests {
    use super::*;

    const RED: u32 = 0xFF00_00FF;
    const BLUE: u32 = 0x0000_FFFF;

    /// A client and its `data` chan (the `new` chan is its ctl).
    fn client(dev: &mut DrawDevice) -> (u32, Chan) {
        let root = dev.attach();
        let new = dev.walk(&root, b"new").expect("walk new");
        let opened = dev.open(&new, ORDWR).expect("open new");
        let id = qid_client(opened.qid.path);
        let dir = dev.walk(&root, id.to_string().as_bytes()).expect("client dir");
        let data = dev.walk(&dir, b"data").expect("walk data");
        (id, dev.open(&data, ORDWR).expect("open data"))
    }

    fn alloc(id: u32, chan: u32, rect: Rect, repl: bool, color: u32) -> Vec<u8> {
        let mut p = alloc::vec![0u8; 51];
        p[0] = b'b';
        p[1..5].copy_from_slice(&id.to_le_bytes());
        p[10..14].copy_from_slice(&chan.to_le_bytes());
        p[14] = u8::from(repl);
        p[15..31].copy_from_slice(&rect_bytes(rect));
        p[31..47].copy_from_slice(&rect_bytes(rect));
        p[47..51].copy_from_slice(&color.to_le_bytes());
        p
    }

    fn load(id: u32, r: Rect, data: &[u8]) -> Vec<u8> {
        let mut p = alloc::vec![b'y'];
        p.extend_from_slice(&id.to_le_bytes());
        p.extend_from_slice(&rect_bytes(r));
        p.extend_from_slice(data);
        p
    }

    /// Harvey devdraw.c 1579: `d` dstid srcid maskid R[16] sp[8] mp[8].
    fn draw(dst: u32, src: u32, mask: u32, r: Rect, sp: Point, mp: Point) -> Vec<u8> {
        let mut p = alloc::vec![b'd'];
        for v in [dst, src, mask] {
            p.extend_from_slice(&v.to_le_bytes());
        }
        p.extend_from_slice(&rect_bytes(r));
        for v in [sp.x, sp.y, mp.x, mp.y] {
            p.extend_from_slice(&v.to_le_bytes());
        }
        p
    }

    #[test]
    fn channel_codes_match_draw_h() {
        let table = [
            (CHAN_GREY1, 0x31, "k1", 1),
            (CHAN_GREY2, 0x32, "k2", 2),
            (CHAN_GREY4, 0x34, "k4", 4),
            (CHAN_GREY8, 0x38, "k8", 8),
            (CHAN_CMAP8, 0x58, "m8", 8),
            (CHAN_RGB15, 0x6105_1525, "x1r5g5b5", 16),
            (CHAN_RGB16, 0x0005_1625, "r5g6b5", 16),
            (CHAN_RGB24, 0x0008_1828, "r8g8b8", 24),
            (CHAN_BGR24, 0x0028_1808, "b8g8r8", 24),
            (CHAN_RGBA32, 0x0818_2848, "r8g8b8a8", 32),
            (CHAN_ARGB32, 0x4808_1828, "a8r8g8b8", 32),
            (CHAN_XRGB32, 0x6808_1828, "x8r8g8b8", 32),
            (CHAN_ABGR32, 0x4828_1808, "a8b8g8r8", 32),
            (CHAN_XBGR32, 0x6828_1808, "x8b8g8r8", 32),
        ];
        for (chan, value, name, depth) in table {
            assert_eq!(chan, value, "{name}");
            assert_eq!(chan_to_str(chan).as_deref(), Some(name));
            assert_eq!(chan_depth(chan), Some(depth), "{name}");
        }
        // The retired r9 shorthands, k3 and a bad channel type are refused.
        for bad in [0, 0x4444, 0x0444, 0x0008, 0x33, 0x78] {
            assert!(format_from_chan(bad).is_none(), "{bad:#x}");
        }
    }

    #[test]
    fn ctl_reports_the_screen_chan_string() {
        let mut dev = DrawDevice::with_screen(8, 8);
        let new = dev.walk(&dev.attach(), b"new").expect("walk new");
        let mut new = dev.open(&new, ORDWR).expect("open new");
        let mut record = [0u8; 144];
        assert_eq!(dev.read(&mut new, &mut record, 0).expect("ctl"), 144);
        assert_eq!(&record[24..36], b"   r8g8b8a8 ");
    }

    #[test]
    fn plan9_memory_order_keeps_red_red_and_blue_blue() {
        let mut dev = DrawDevice::with_screen(8, 8);
        let (id, mut new) = client(&mut dev);
        let one = Rect::from_coords(0, 0, 1, 1);
        let two = Rect::from_coords(0, 0, 2, 1);
        let cases: [(u32, &[u8]); 7] = [
            (CHAN_RGBA32, &[0xFF, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x00, 0x00]),
            (CHAN_ABGR32, &[0xFF, 0x00, 0x00, 0xFF, 0x00, 0x00, 0xFF, 0xFF]),
            (CHAN_ARGB32, &[0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0xFF]),
            (CHAN_XRGB32, &[0x00, 0x00, 0xFF, 0x12, 0xFF, 0x00, 0x00, 0x34]),
            (CHAN_XBGR32, &[0xFF, 0x00, 0x00, 0x12, 0x00, 0x00, 0xFF, 0x34]),
            (CHAN_RGB24, &[0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00]),
            (CHAN_BGR24, &[0xFF, 0x00, 0x00, 0x00, 0x00, 0xFF]),
        ];
        for (n, (chan, bytes)) in cases.iter().enumerate() {
            let img = 10 + n as u32;
            dev.write(&mut new, &alloc(img, *chan, two, false, 0), 0).expect("alloc");
            dev.write(&mut new, &load(img, two, bytes), 0).expect("load");
            let c = dev.client(id).expect("client");
            assert_eq!(c.pixel(img, 0, 0), Some(RED), "{:?} red", chan_to_str(*chan));
            assert_eq!(c.pixel(img, 1, 0), Some(BLUE), "{:?} blue", chan_to_str(*chan));
        }
        // The screen fast path decodes the same A,B,G,R order.
        dev.write(&mut new, &load(0, one, &[0xFF, 0x00, 0x00, 0xFF]), 0).expect("screen");
        assert_eq!(dev.client(id).expect("client").pixel(0, 0, 0), Some(RED));
    }

    #[test]
    fn sub_byte_grey_cmap_and_rgb16_decode() {
        let mut dev = DrawDevice::with_screen(8, 8);
        let (id, mut new) = client(&mut dev);
        let r = Rect::from_coords(0, 0, 8, 1);
        dev.write(&mut new, &alloc(1, CHAN_GREY1, r, false, 0), 0).expect("k1");
        dev.write(&mut new, &load(1, r, &[0b1010_0000]), 0).expect("load k1");
        let c = dev.client(id).expect("client");
        assert_eq!(c.pixel(1, 0, 0), Some(0xFFFF_FFFF));
        assert_eq!(c.pixel(1, 1, 0), Some(0x0000_00FF));
        assert_eq!(c.pixel(1, 2, 0), Some(0xFFFF_FFFF));
        // An unaligned k2 rectangle starts mid-byte: x=3 is bits 1..0 of byte 0.
        let r2 = Rect::from_coords(3, 0, 5, 1);
        dev.write(&mut new, &alloc(2, CHAN_GREY2, Rect::from_coords(0, 0, 8, 1), false, 0), 0)
            .expect("k2");
        assert_eq!(bytes_per_line(r2, 2), 2);
        dev.write(&mut new, &load(2, r2, &[0b0000_0011, 0b0100_0000]), 0).expect("load k2");
        let c = dev.client(id).expect("client");
        assert_eq!(c.pixel(2, 3, 0), Some(0xFFFF_FFFF));
        assert_eq!(c.pixel(2, 4, 0), Some(0x5555_55FF));
        let one = Rect::from_coords(0, 0, 1, 1);
        dev.write(&mut new, &alloc(3, CHAN_CMAP8, one, false, 0), 0).expect("m8");
        dev.write(&mut new, &load(3, one, &[0x40]), 0).expect("load m8");
        assert_eq!(dev.client(id).expect("client").pixel(3, 0, 0), Some(0x4040_40FF));
        dev.write(&mut new, &alloc(4, CHAN_RGB16, one, false, 0), 0).expect("r5g6b5");
        dev.write(&mut new, &load(4, one, &0xF800u16.to_le_bytes()), 0).expect("load r5g6b5");
        assert_eq!(dev.client(id).expect("client").pixel(4, 0, 0), Some(RED));
    }

    #[test]
    fn alloc_color_is_stored_through_the_channel() {
        let mut dev = DrawDevice::with_screen(8, 8);
        let (id, mut new) = client(&mut dev);
        let one = Rect::from_coords(0, 0, 1, 1);
        dev.write(&mut new, &alloc(1, CHAN_XRGB32, one, false, 0x1122_3344), 0).expect("x");
        dev.write(&mut new, &alloc(2, CHAN_GREY8, one, false, 0xFFFF_FFFF), 0).expect("k8");
        dev.write(&mut new, &alloc(3, CHAN_GREY1, one, false, 0x0000_00FF), 0).expect("k1");
        let c = dev.client(id).expect("client");
        assert_eq!(c.pixel(1, 0, 0), Some(0x1122_33FF));
        assert_eq!(c.pixel(2, 0, 0), Some(0xFFFF_FFFF));
        assert_eq!(c.pixel(3, 0, 0), Some(0x0000_00FF));
    }

    #[test]
    fn two_point_draw_samples_the_mask_at_mp_and_d_upper_is_two_bytes() {
        let mut dev = DrawDevice::with_screen(8, 8);
        let (id, mut new) = client(&mut dev);
        let row = Rect::from_coords(0, 0, 4, 1);
        dev.write(&mut new, &alloc(1, CHAN_RGBA32, row, false, BLUE), 0).expect("dst");
        dev.write(&mut new, &alloc(2, CHAN_RGBA32, row, false, RED), 0).expect("src");
        dev.write(&mut new, &alloc(3, CHAN_GREY8, row, false, 0), 0).expect("mask");
        // The mask is opaque only at x=2..4.
        dev.write(&mut new, &load(3, row, &[0, 0, 0xFF, 0xFF]), 0).expect("mask load");
        let left = Rect::from_coords(0, 0, 2, 1);
        let mut stream = draw(1, 2, 3, left, Point::new(0, 0), Point::new(2, 0));
        assert_eq!(stream.len(), 45);
        stream.extend_from_slice(&[b'D', 1]);
        stream.push(b'v');
        dev.write(&mut new, &stream, 0).expect("d D v");
        let c = dev.client(id).expect("client");
        assert_eq!(c.pixel(1, 0, 0), Some(RED), "mask read at mp, not sp");
        assert_eq!(c.pixel(1, 1, 0), Some(RED));
        assert_eq!(c.pixel(1, 2, 0), Some(BLUE));
        assert!(c.pending.is_empty());
        let short = draw(1, 2, 3, row, Point::new(0, 0), Point::new(0, 0));
        dev.write(&mut new, &short[..37], 0).expect("buffered");
        assert_eq!(dev.client(id).expect("client").pending.len(), 37, "37 bytes is a short d");
    }

    fn unhex(s: &str) -> Vec<u8> {
        let digits: Vec<u8> = s.bytes().filter(u8::is_ascii_hexdigit).collect();
        digits
            .chunks_exact(2)
            .map(|d| u8::from_str_radix(core::str::from_utf8(d).expect("hex"), 16).expect("hex"))
            .collect()
    }

    // Harvey devdraw.c 1467: b id[4]@1 screenid[4]@5 refresh[1]@9 chan[4]@10
    // repl[1]@14 R[16]@15 clipR[16]@31 color[4]@47.
    const B_XRGB32: &str = "62 07000000 00000000 00 28180868 00 \
        01000000 02000000 09000000 0a000000 00000000 00000000 04000000 04000000 44332211";
    const B_GREY8_REPL: &str = "62 08000000 00000000 00 38000000 01 \
        00000000 00000000 01000000 01000000 f0ffffff f0ffffff 10000000 10000000 ffffffff";
    const B_CMAP8: &str = "62 09000000 00000000 00 58000000 00 \
        00000000 00000000 02000000 02000000 00000000 00000000 02000000 02000000 000000ff";

    #[test]
    fn b_golden_bytes_use_the_harvey_offsets() {
        let mut dev = DrawDevice::with_screen(8, 8);
        let (id, mut new) = client(&mut dev);
        for golden in [B_XRGB32, B_GREY8_REPL, B_CMAP8] {
            let p = unhex(golden);
            assert_eq!(p.len(), 51);
            dev.write(&mut new, &p, 0).expect("canonical b");
        }
        let c = dev.client(id).expect("client");
        assert!(c.pending.is_empty());
        let x = c.image(7).expect("xrgb32");
        assert_eq!((x.chan, x.repl), (CHAN_XRGB32, false));
        assert_eq!(x.rect, Rect::from_coords(1, 2, 9, 10));
        assert_eq!(x.clipr, Rect::from_coords(1, 2, 4, 4), "clipr clipped to r");
        assert_eq!(c.pixel(7, 1, 2), Some(0x1122_33FF));
        let k = c.image(8).expect("grey8");
        assert_eq!((k.chan, k.repl), (CHAN_GREY8, true));
        assert_eq!(k.clipr, Rect::from_coords(-16, -16, 16, 16), "repl keeps clipr");
        assert_eq!(c.pixel(8, 0, 0), Some(0xFFFF_FFFF));
        let m = c.image(9).expect("cmap8");
        assert_eq!((m.chan, m.rect), (CHAN_CMAP8, Rect::from_coords(0, 0, 2, 2)));
        let r = Rect::from_coords(1, 2, 9, 10);
        let mut helper = alloc(7, CHAN_XRGB32, r, false, 0x1122_3344);
        helper[31..47].copy_from_slice(&rect_bytes(Rect::from_coords(0, 0, 4, 4)));
        assert_eq!(helper, unhex(B_XRGB32));
    }

    #[test]
    fn b_with_a_screen_id_is_an_unknown_screen() {
        let mut dev = DrawDevice::with_screen(8, 8);
        let (id, mut new) = client(&mut dev);
        let mut p = unhex(B_XRGB32);
        p[5] = 1;
        p[9] = 1;
        assert_eq!(dev.write(&mut new, &p, 0), Err("devdraw: unknown id for draw screen"));
        assert!(dev.client(id).expect("client").image(7).is_none());
        // Harvey reads screenid with BGSHORT; refresh only matters with a screen.
        p[5] = 0;
        p[7] = 1;
        p[9] = 7;
        dev.write(&mut new, &p, 0).expect("screen id 0x10000 is screen 0");
        assert!(dev.client(id).expect("client").image(7).is_some());
    }

    #[test]
    fn b_id_zero_or_in_use_is_eimageexists() {
        let mut dev = DrawDevice::with_screen(8, 8);
        let (_, mut new) = client(&mut dev);
        let one = Rect::from_coords(0, 0, 1, 1);
        assert_eq!(
            dev.write(&mut new, &alloc(0, CHAN_RGBA32, one, false, 0), 0),
            Err("devdraw: image id in use")
        );
        dev.write(&mut new, &alloc(1, CHAN_RGBA32, one, false, 0), 0).expect("first");
        assert_eq!(
            dev.write(&mut new, &alloc(1, CHAN_RGBA32, one, false, 0), 0),
            Err("devdraw: image id in use")
        );
    }

    #[test]
    fn b_is_51_bytes_with_no_49_byte_or_padded_form() {
        let mut dev = DrawDevice::with_screen(8, 8);
        let (id, mut new) = client(&mut dev);
        let one = Rect::from_coords(0, 0, 1, 1);
        let p = alloc(1, CHAN_XRGB32, one, false, 0);
        dev.write(&mut new, &p[..49], 0).expect("held");
        assert_eq!(dev.client(id).expect("client").pending.len(), 49, "49 bytes is a short b");
        dev.write(&mut new, &p[49..], 0).expect("completed");
        let c = dev.client(id).expect("client");
        assert!(c.pending.is_empty());
        assert_eq!(c.image(1).expect("image").chan, CHAN_XRGB32);
        // The retired padded layout (chan@14) now reads chan 0 at byte 10.
        let mut padded = alloc::vec![0u8; 51];
        padded[0] = b'b';
        padded[1..5].copy_from_slice(&2u32.to_le_bytes());
        padded[14..18].copy_from_slice(&CHAN_RGBA32.to_le_bytes());
        padded[19..35].copy_from_slice(&rect_bytes(one));
        assert!(dev.write(&mut new, &padded, 0).is_err());
        assert!(dev.client(id).expect("client").image(2).is_none());
    }

    #[test]
    fn mask_without_alpha_uses_grey_value() {
        let rgb = PixelFormat::from_chan(CHAN_RGB24).expect("rgb24");
        let read = |f: PixelFormat| Reader::new(f, false);
        assert_eq!(coverage(rgb, read(rgb), 0xFFFF_FFFF), 255);
        assert_eq!(coverage(rgb, read(rgb), 0x0000_00FF), 0);
        let rgba = PixelFormat::RGBA32;
        assert_eq!(coverage(rgba, read(rgba), 0xFFFF_FF80), 0x80);
    }
}

#[cfg(test)]
mod h8a_tests {
    //! `L p P e E` through the `data` file: golden bytes laid out at Harvey
    //! libdraw's BPLONG offsets, pixels checked against libmemdraw semantics
    //! (the geometry itself is golden-checked in `memgeom::tests`).
    use super::*;

    const BLACK: u32 = 0x0000_00FF;
    const RED: u32 = 0xFF00_00FF;
    const SIDE: i32 = 64;
    const BIG: Rect = Rect::from_coords(-0x3FFF_FFFF, -0x3FFF_FFFF, 0x3FFF_FFFF, 0x3FFF_FFFF);
    const ZERO: memgeom::Pt = memgeom::pt(0, 0);

    struct Fx {
        dev: DrawDevice,
        id: u32,
        data: Chan,
    }

    fn words(op: u8, w: &[i32]) -> Vec<u8> {
        let mut a = alloc::vec![op];
        for v in w {
            a.extend_from_slice(&v.to_le_bytes());
        }
        a
    }

    fn alloc(id: u32, rect: Rect, clipr: Rect, repl: bool, color: u32) -> Vec<u8> {
        let mut p = alloc::vec![0u8; 51];
        p[0] = b'b';
        p[1..5].copy_from_slice(&id.to_le_bytes());
        p[10..14].copy_from_slice(&CHAN_RGBA32.to_le_bytes());
        p[14] = u8::from(repl);
        p[15..31].copy_from_slice(&rect_bytes(rect));
        p[31..47].copy_from_slice(&rect_bytes(clipr));
        p[47..51].copy_from_slice(&color.to_le_bytes());
        p
    }

    fn fixture() -> Fx {
        let mut dev = DrawDevice::with_screen(SIDE as u32, SIDE as u32);
        let root = dev.attach();
        let new = dev.walk(&root, b"new").expect("walk new");
        let new = dev.open(&new, ORDWR).expect("open new");
        let id = qid_client(new.qid.path);
        let dir = dev.walk(&root, id.to_string().as_bytes()).expect("client dir");
        let data = dev.walk(&dir, b"data").expect("walk data");
        let mut data = dev.open(&data, OWRITE).expect("open data");
        let full = Rect::from_coords(0, 0, SIDE, SIDE);
        let tile = Rect::from_coords(0, 0, 1, 1);
        dev.write(&mut data, &alloc(1, full, full, false, BLACK), 0).expect("dst");
        dev.write(&mut data, &alloc(2, tile, BIG, true, RED), 0).expect("src");
        Fx { dev, id, data }
    }

    impl Fx {
        fn send(&mut self, bytes: &[u8]) -> Result<u64> {
            self.dev.write(&mut self.data, bytes, 0)
        }

        fn pixels(&self) -> Vec<u32> {
            let c = self.dev.client(self.id).expect("client");
            let mut out = Vec::new();
            for y in 0..SIDE {
                for x in 0..SIDE {
                    out.push(c.pixel(1, x, y).expect("pixel"));
                }
            }
            out
        }
    }

    /// libmemdraw onto opaque black from an opaque red tile: S and SoverD
    /// give red, the split-mask Clear runs give zero.
    struct Expect(Vec<u32>);

    impl memgeom::Sink for Expect {
        fn draw(&mut self, r: memgeom::Rect, _sp: memgeom::Pt, op: u8) {
            for y in r.min.y.max(0)..r.max.y.min(SIDE) {
                for x in r.min.x.max(0)..r.max.x.min(SIDE) {
                    self.0[(y * SIDE + x) as usize] = if op == OP_CLEAR { 0 } else { RED };
                }
            }
        }
    }

    fn expect(f: impl FnOnce(&mut Expect, &memgeom::Dst, &memgeom::Src)) -> Vec<u32> {
        let full = memgeom::Rect::new(0, 0, SIDE, SIDE);
        let dst = memgeom::Dst { rect: full, clipr: full };
        let tile = memgeom::Rect::new(0, 0, 1, 1);
        let src = memgeom::Src { rect: tile, clipr: geom_rect(BIG), repl: true };
        let mut e = Expect(alloc::vec![BLACK; (SIDE * SIDE) as usize]);
        f(&mut e, &dst, &src);
        e.0
    }

    fn count(px: &[u32], v: u32) -> usize {
        px.iter().filter(|&&p| p == v).count()
    }

    /// libdraw poly.c `addcoord` for the test points.
    fn coords(points: &[(i32, i32)]) -> Vec<u8> {
        let mut out = Vec::new();
        let (mut ox, mut oy) = (0, 0);
        for &(x, y) in points {
            for (old, new) in [(ox, x), (oy, y)] {
                let d: i32 = new - old;
                if (d.wrapping_add(0x40) as u32) <= 0x7F {
                    out.push((d & 0x7F) as u8);
                } else {
                    out.extend_from_slice(&[
                        0x80 | (new & 0x7F) as u8,
                        (new >> 7) as u8,
                        (new >> 15) as u8,
                    ]);
                }
            }
            (ox, oy) = (x, y);
        }
        out
    }

    /// libdraw poly.c `dopoly`: a+5 n-1, a+7 end0, a+11 end1, a+15 radius, a+19 src, a+23 sp.
    fn poly(op: u8, points: &[(i32, i32)], end0: i32, end1: i32, radius: i32) -> Vec<u8> {
        let mut a = words(op, &[1]);
        a.extend_from_slice(&((points.len() - 1) as u16).to_le_bytes());
        a.extend(words(0, &[end0, end1, radius, 2, 0, 0]).into_iter().skip(1));
        a.extend(coords(points));
        a
    }

    #[test]
    fn primitives_paint_the_libmemdraw_pixel_set() {
        let arrow = 2 | (9 << 5) | (11 << 14) | (3 << 23);
        let pts = [(4, 4), (60, 10), (-90, 50), (30, 60)];
        let gpts: Vec<memgeom::Pt> = pts.iter().map(|&(x, y)| memgeom::pt(x, y)).collect();
        let c = memgeom::pt(32, 30);
        let arc_alpha = (30u32 | 1 << 31) as i32;
        let cases: Vec<(Vec<u8>, Vec<u32>)> = alloc::vec![
            (
                words(b'L', &[1, 5, 9, 57, 40, 1, arrow, 2, 2, 0, 0]),
                expect(|s, d, src| {
                    let (p0, p1) = (memgeom::pt(5, 9), memgeom::pt(57, 40));
                    memgeom::line(s, d, p0, p1, 1, arrow, 2, src, ZERO, OP_SOVERD)
                }),
            ),
            (
                poly(b'p', &pts, 0, 2, 1),
                expect(|s, d, src| memgeom::poly(s, d, &gpts, 0, 2, 1, src, ZERO, OP_SOVERD)),
            ),
            (
                poly(b'P', &pts, 1, 0, 0),
                expect(|s, d, _| memgeom::fillpoly(s, d, &gpts, 1, ZERO, OP_SOVERD)),
            ),
            (
                words(b'e', &[1, 2, 32, 30, 25, 14, 3, 0, 0, 0, 0]),
                expect(|s, d, _| memgeom::ellipse(s, d, c, 25, 14, 3, ZERO, OP_SOVERD)),
            ),
            (
                words(b'E', &[1, 2, 32, 30, 25, 14, 0, 0, 0, 0, 0]),
                expect(|s, d, _| memgeom::ellipse(s, d, c, 25, 14, -1, ZERO, OP_SOVERD)),
            ),
            (
                words(b'e', &[1, 2, 32, 30, 25, 14, 2, 0, 0, arc_alpha, 200]),
                expect(|s, d, _| memgeom::arc(s, d, c, 25, 14, 2, ZERO, 30, 200, OP_SOVERD)),
            ),
        ];
        for (packet, want) in cases {
            let mut fx = fixture();
            fx.send(&packet).expect("primitive");
            assert!(count(&want, RED) > 50, "{}", packet[0] as char);
            assert_eq!(fx.pixels(), want, "{}", packet[0] as char);
        }
    }

    #[test]
    fn op_s_zeroes_the_disc_square_outside_the_disc_like_boolcalc1011() {
        let mut fx = fixture();
        let line = words(b'L', &[1, 10, 20, 50, 33, 1, 1, 4, 2, 0, 0]);
        let mut stream = alloc::vec![b'O', OP_S];
        stream.extend_from_slice(&line);
        fx.send(&stream).expect("S line");
        let want = expect(|s, d, src| {
            let (p0, p1) = (memgeom::pt(10, 20), memgeom::pt(50, 33));
            memgeom::line(s, d, p0, p1, 1, 1, 4, src, ZERO, OP_S)
        });
        let got = fx.pixels();
        assert!(count(&got, 0) > 0, "disc-square corners cleared");
        assert_eq!(got, want);
        assert_eq!(fx.dev.client(fx.id).unwrap().op, OP_SOVERD, "drawclientop reset the op");

        // The same line under SoverD leaves the corners black.
        let mut fx = fixture();
        fx.send(&line).expect("SoverD line");
        assert_eq!(count(&fx.pixels(), 0), 0);
    }

    #[test]
    fn a_primitive_folds_its_spans_into_one_dirty_rect() {
        let mut fx = fixture();
        fx.dev.client_mut(fx.id).unwrap().take_dirty();
        fx.send(&words(b'E', &[1, 2, 32, 30, 10, 6, 0, 0, 0, 0, 0])).expect("E");
        let dirty = fx.dev.client_mut(fx.id).unwrap().take_dirty();
        assert_eq!(dirty, [Rect::from_coords(22, 24, 43, 37)]);
    }

    #[test]
    fn a_polygon_split_across_writes_is_held_until_whole() {
        let mut fx = fixture();
        let p = poly(b'P', &[(2, 2), (300, 2), (2, 40)], !0, 0, 0);
        assert_eq!(&p[31..], &[2, 2, 0x80 | 44, 2, 0, 0, 0x80 | 2, 0, 0, 38]);
        let (head, tail) = p.split_at(34);
        fx.send(head).expect("first half buffered");
        assert_eq!(count(&fx.pixels(), RED), 0);
        fx.send(tail).expect("second half applies");
        let want = expect(|s, d, _| {
            let pts = [memgeom::pt(2, 2), memgeom::pt(300, 2), memgeom::pt(2, 40)];
            memgeom::fillpoly(s, d, &pts, !0, ZERO, OP_SOVERD)
        });
        assert_eq!(fx.pixels(), want);
    }

    #[test]
    fn an_over_budget_message_is_refused_before_any_pixel_changes() {
        let mut fx = fixture();
        let tall = Rect::from_coords(0, 0, 1024, 1024);
        fx.send(&alloc(6, tall, tall, false, BLACK)).expect("tall dst");
        fx.dev.client_mut(fx.id).unwrap().take_dirty();
        let image = |fx: &Fx| fx.dev.client(fx.id).unwrap().image(6).unwrap().pixels.clone();
        let before = image(&fx);
        // 65536 full-height edges: 1024 rows × 65536 edges of scanning.
        let zig: Vec<(i32, i32)> =
            (0..65536).map(|i| ((i % 2) * 1000, (i % 4 / 2) * 1023)).collect();
        let on6 = |pts: &[(i32, i32)]| {
            let mut m = poly(b'P', pts, !0, 0, 0);
            m[1] = 6;
            m
        };
        assert_eq!(fx.send(&on6(&zig)), Err("devdraw: draw message over the work budget"));
        assert!(image(&fx) == before, "no pixel changed");
        assert!(fx.dev.client_mut(fx.id).unwrap().take_dirty().is_empty());
        // 4096 of those edges are within budget and draw.
        fx.send(&on6(&zig[..4096])).expect("in budget");
        assert!(image(&fx) != before, "the smaller polygon fills");
    }

    #[test]
    fn a_short_p_with_a_bad_dst_reports_the_dst_as_harvey() {
        let mut fx = fixture();
        let mut p = poly(b'p', &[(0, 0), (5, 5)], 0, 0, 1);
        p[1] = 9;
        p.truncate(32);
        // devdraw.c 1855-1886: dst, radius and src are checked before the coordinates.
        assert_eq!(fx.dev.apply(fx.id, &p), Err(DrawError::BadImage(9).message()));
        let mut good = poly(b'p', &[(0, 0), (5, 5)], 0, 0, 1);
        good.truncate(32);
        assert_eq!(fx.dev.apply(fx.id, &good), Err(DrawError::Truncated.message()));
    }

    #[test]
    fn a_polygon_trickled_a_byte_at_a_time_frames_once_and_draws_the_same() {
        let pts: Vec<(i32, i32)> = (0..200).map(|i| ((i * 37) % 64, (i * 11) % 64)).collect();
        let p = poly(b'P', &pts, 1, 0, 0);
        let mut whole = fixture();
        whole.send(&p).expect("whole");
        let mut trickled = fixture();
        for b in &p {
            trickled.send(core::slice::from_ref(b)).expect("byte");
        }
        assert_eq!(trickled.pixels(), whole.pixels());
        let scan = trickled.dev.client(trickled.id).unwrap().poly_scan.get();
        assert_eq!(scan, (0, 0), "reset once the message is whole");

        // A buffered polygon that completes and fails drops the scan with it.
        let mut fx = fixture();
        let mut bad = p.clone();
        bad[1] = 9;
        fx.send(&bad[..100]).expect("partial");
        assert_ne!(fx.dev.client(fx.id).unwrap().poly_scan.get(), (0, 0));
        assert_eq!(fx.send(&bad[100..]), Err(DrawError::BadImage(9).message()));
        assert_eq!(fx.dev.client(fx.id).unwrap().poly_scan.get(), (0, 0));
        fx.send(&p).expect("a fresh polygon frames from its start");
        assert_eq!(fx.pixels(), whole.pixels());
    }

    #[test]
    fn bad_primitives_are_refused_with_harvey_errors() {
        let mut fx = fixture();
        let line = |dst: i32, radius: i32| words(b'L', &[dst, 0, 0, 9, 9, 0, 0, radius, 2, 0, 0]);
        assert_eq!(fx.send(&line(1, -1)), Err("devdraw: negative line width"));
        assert_eq!(fx.send(&line(7, -1)), Err(DrawError::BadImage(7).message()), "dst first");
        let p = poly(b'p', &[(0, 0), (5, 5)], 0, 0, -2);
        assert_eq!(fx.send(&p), Err("devdraw: negative polygon line width"));
        let e = |a: i32, b: i32, t: i32| words(b'e', &[1, 2, 9, 9, a, b, t, 0, 0, 0, 0]);
        assert_eq!(fx.send(&e(-1, 4, 0)), Err("devdraw: invalid ellipse semidiameter"));
        assert_eq!(fx.send(&e(4, 4, -1)), Err("devdraw: negative ellipse thickness"));
        assert_eq!(fx.send(&e(MAX_SEMIAXIS + 1, 4, 0)), Err("devdraw: ellipse too large"));
        let bad_src = words(b'E', &[1, 9, 9, 9, 4, 4, 0, 0, 0, 0, 0]);
        assert_eq!(fx.send(&bad_src), Err(DrawError::BadImage(9).message()));
        assert_eq!(count(&fx.pixels(), RED), 0);
    }
}

#[cfg(test)]
mod h8b_tests {
    //! `i l s x` through the `data` file; messages laid out at Harvey
    //! libdraw font.c / string.c offsets, glyph placement as devdraw.c
    //! `drawchar` (887).
    use super::*;

    const BLACK: u32 = 0x0000_00FF;
    const RED: u32 = 0xFF00_00FF;
    const BLUE: u32 = 0x0000_FFFF;
    const SIDE: i32 = 64;
    const BIG: Rect = Rect::from_coords(-0x3FFF_FFFF, -0x3FFF_FFFF, 0x3FFF_FFFF, 0x3FFF_FFFF);
    const FULL: Rect = Rect::from_coords(0, 0, SIDE, SIDE);

    struct Fx {
        dev: DrawDevice,
        id: u32,
        data: Chan,
    }

    fn words(op: u8, w: &[i32]) -> Vec<u8> {
        let mut a = alloc::vec![op];
        for v in w {
            a.extend_from_slice(&v.to_le_bytes());
        }
        a
    }

    fn alloc(id: u32, chan: u32, rect: Rect, clipr: Rect, repl: bool, color: u32) -> Vec<u8> {
        let mut p = alloc::vec![0u8; 51];
        p[0] = b'b';
        p[1..5].copy_from_slice(&id.to_le_bytes());
        p[10..14].copy_from_slice(&chan.to_le_bytes());
        p[14] = u8::from(repl);
        p[15..31].copy_from_slice(&rect_bytes(rect));
        p[31..47].copy_from_slice(&rect_bytes(clipr));
        p[47..51].copy_from_slice(&color.to_le_bytes());
        p
    }

    /// font.c: 'i' a+1 id, a+5 ncache, a[9] ascent.
    fn init(id: i32, n: i32, ascent: u8) -> Vec<u8> {
        let mut a = words(b'i', &[id, n]);
        a.push(ascent);
        a
    }

    /// font.c loadchar: a+1 cache, a+5 bits, a+9 index[2], a+11 R, a+27 P, a[35] left, a[36] width.
    fn load(
        font: i32,
        src: i32,
        index: u16,
        r: [i32; 4],
        p: [i32; 2],
        left: i8,
        width: u8,
    ) -> Vec<u8> {
        let mut a = words(b'l', &[font, src]);
        a.extend_from_slice(&index.to_le_bytes());
        a.extend(words(0, &[r[0], r[1], r[2], r[3], p[0], p[1]]).into_iter().skip(1));
        a.extend_from_slice(&[left as u8, width]);
        a
    }

    /// string.c _string: b+1 dst, b+5 src, b+9 font, b+13 P, b+21 clipr,
    /// b+37 sp, b+45 n, ['x': b+47 bg, b+51 bgp], then the indices.
    fn string(p: [i32; 2], clipr: Rect, indices: &[u16], bg: Option<(i32, [i32; 2])>) -> Vec<u8> {
        let c = clipr;
        let op = if bg.is_some() { b'x' } else { b's' };
        let mut a = words(op, &[1, 2, 3, p[0], p[1], c.min.x, c.min.y, c.max.x, c.max.y, 0, 0]);
        a.extend_from_slice(&(indices.len() as u16).to_le_bytes());
        if let Some((id, q)) = bg {
            a.extend(words(0, &[id, q[0], q[1]]).into_iter().skip(1));
        }
        for i in indices {
            a.extend_from_slice(&i.to_le_bytes());
        }
        a
    }

    /// Image 1 black dst, 2 red tile, 5 blue tile, 4 a GREY8 subfont whose
    /// glyph 0 is a 3x4 block at rows 1..5 and glyph 1 a bar at column 5;
    /// image 3 the 2-glyph cache (ascent 5) loaded from it.
    fn fixture() -> Fx {
        let mut dev = DrawDevice::with_screen(SIDE as u32, SIDE as u32);
        let root = dev.attach();
        let new = dev.walk(&root, b"new").expect("walk new");
        let new = dev.open(&new, ORDWR).expect("open new");
        let id = qid_client(new.qid.path);
        let dir = dev.walk(&root, id.to_string().as_bytes()).expect("client dir");
        let data = dev.walk(&dir, b"data").expect("walk data");
        let data = dev.open(&data, OWRITE).expect("open data");
        let mut fx = Fx { dev, id, data };
        let tile = Rect::from_coords(0, 0, 1, 1);
        let cell = Rect::from_coords(0, 0, 8, 6);
        fx.send(&alloc(1, CHAN_RGBA32, FULL, FULL, false, BLACK)).expect("dst");
        fx.send(&alloc(2, CHAN_RGBA32, tile, BIG, true, RED)).expect("red");
        fx.send(&alloc(5, CHAN_RGBA32, tile, BIG, true, BLUE)).expect("blue");
        fx.send(&alloc(3, CHAN_GREY8, cell, cell, false, 0)).expect("cache");
        fx.send(&alloc(4, CHAN_GREY8, cell, cell, false, 0)).expect("subfont");
        let mut y = words(b'y', &[4, 0, 0, 8, 6]);
        let mut raster = [0u8; 48];
        for row in 1..5 {
            raster[row * 8..row * 8 + 3].fill(0xFF);
            raster[row * 8 + 5] = 0xFF;
        }
        y.extend_from_slice(&raster);
        fx.send(&y).expect("subfont bits");
        fx.send(&init(3, 2, 5)).expect("i");
        fx.send(&load(3, 4, 0, [0, 0, 4, 6], [0, 0], 0, 4)).expect("l 0");
        fx.send(&load(3, 4, 1, [4, 0, 8, 6], [4, 0], 1, 3)).expect("l 1");
        fx
    }

    impl Fx {
        fn send(&mut self, bytes: &[u8]) -> Result<u64> {
            self.dev.write(&mut self.data, bytes, 0)
        }

        fn at(&self, x: i32, y: i32) -> u32 {
            self.dev.client(self.id).unwrap().pixel(1, x, y).unwrap()
        }

        fn client(&self) -> ClientRef<'_> {
            self.dev.client(self.id).unwrap()
        }
    }

    #[test]
    fn l_fills_the_cache_cell_and_records_fchar() {
        let fx = fixture();
        let font = fx.client().font(3).expect("font");
        assert_eq!(font.ascent, 5);
        let g = FontChar { minx: 4, maxx: 8, miny: 0, maxy: 6, left: 1, width: 3 };
        assert_eq!(font.chars[1], g);
        let cache = fx.client().image(3).unwrap();
        assert_eq!(cache.pixel(5, 2), Some(0xFFFF_FFFF), "subfont bar copied with S");
        assert_eq!(cache.pixel(6, 2).map(|p| p >> 8), Some(0));
    }

    #[test]
    fn s_places_glyphs_as_drawchar() {
        let mut fx = fixture();
        fx.send(&string([10, 20], FULL, &[0, 1, 0], None)).expect("s");
        // Cell top = baseline 20 - ascent 5; glyph rows 1..5 land on 16..20.
        // Glyph 0 at x 10..13, glyph 1's bar at 14+1+1, glyph 0 again at 17..20.
        let row: Vec<u32> = (10..21).map(|x| fx.at(x, 17)).collect();
        let r = RED;
        let k = BLACK;
        assert_eq!(row, [r, r, r, k, k, k, r, r, r, r, k]);
        assert_eq!((fx.at(10, 15), fx.at(10, 16), fx.at(10, 19), fx.at(10, 20)), (k, r, r, k));
        let dirty = fx.dev.client_mut(fx.id).unwrap().take_dirty();
        assert_eq!(dirty.last(), Some(&Rect::from_coords(10, 15, 21, 21)), "one folded rect");
    }

    #[test]
    fn x_paints_the_background_and_the_message_clipr_replaces_the_dst_clip() {
        let mut fx = fixture();
        let narrow = Rect::from_coords(0, 0, 12, SIDE);
        fx.send(&string([10, 20], narrow, &[0, 1], Some((5, [0, 0])))).expect("x");
        assert_eq!(fx.at(10, 17), RED, "glyph");
        assert_eq!(fx.at(10, 15), BLUE, "background over the cell height");
        assert_eq!(fx.at(11, 20), BLUE, "row 20 is the last cell row");
        assert_eq!(fx.at(10, 21), BLACK);
        assert_eq!(fx.at(12, 15), BLACK, "clipped by the message clipr");
        assert_eq!(fx.client().image(1).unwrap().clipr, FULL, "dst clipr restored");
    }

    #[test]
    fn the_op_is_consumed_by_s_not_by_l() {
        let mut fx = fixture();
        fx.send(&[b'O', OP_CLEAR]).expect("O");
        fx.send(&load(3, 4, 0, [0, 0, 4, 6], [0, 0], 0, 4)).expect("l uses S");
        assert_eq!(fx.client().op, OP_CLEAR, "l keeps the pending op");
        assert_eq!(fx.client().image(3).unwrap().pixel(0, 2), Some(0xFFFF_FFFF));
        fx.send(&string([10, 20], FULL, &[0], None)).expect("s with Clear");
        assert_eq!(fx.at(10, 17), 0, "the glyph cleared");
        // Clear is alphacalc0 (M draw.c 811): it zeroes the whole clipped cell
        // whatever the mask says, so the cell's empty top row goes too.
        assert_eq!(fx.at(10, 15), 0, "Clear ignores the cache mask");
        assert_eq!(fx.at(14, 17), BLACK, "outside the cell");
        assert_eq!(fx.client().op, OP_SOVERD);
    }

    #[test]
    fn bad_font_messages_are_refused_as_harvey() {
        let mut fx = fixture();
        assert_eq!(fx.send(&init(0, 1, 1)), Err("devdraw: cannot use display as font"));
        assert_eq!(fx.send(&init(9, 1, 1)), Err(DrawError::BadImage(9).message()));
        assert_eq!(fx.send(&init(3, 4097, 1)), Err("devdraw: bad font size (4096 chars max)"));
        assert_eq!(fx.send(&init(3, 0, 1)), Err("devdraw: bad font size (4096 chars max)"));
        let not_font = load(1, 4, 0, [0, 0, 1, 1], [0, 0], 0, 1);
        assert_eq!(fx.send(&not_font), Err("devdraw: image not a font"));
        let past_end = load(3, 4, 2, [0, 0, 1, 1], [0, 0], 0, 1);
        assert_eq!(fx.send(&past_end), Err("devdraw: character index out of range"));

        // s draws the glyphs before a bad index; x checks every index first.
        let bad = Err("devdraw: character index out of range");
        assert_eq!(fx.send(&string([10, 20], FULL, &[0, 7], None)), bad);
        assert_eq!(fx.at(10, 17), RED);
        assert_eq!(fx.send(&string([30, 40], FULL, &[0, 7], Some((5, [0, 0])))), bad);
        assert_eq!((fx.at(30, 37), fx.at(30, 35)), (BLACK, BLACK));
        assert_eq!(fx.client().image(1).unwrap().clipr, FULL, "clipr restored on error");

        // Freeing the cache image drops its glyphs.
        fx.send(&words(b'f', &[3])).expect("free");
        assert!(fx.client().font(3).is_none());
    }

    #[test]
    fn a_string_over_the_work_budget_is_refused_untouched() {
        let mut fx = fixture();
        let big = Rect::from_coords(0, 0, 64, 64);
        fx.send(&alloc(7, CHAN_GREY8, big, big, false, 0xFFFF_FFFF)).expect("bits");
        fx.send(&alloc(8, CHAN_GREY8, big, big, false, 0)).expect("cache");
        fx.send(&init(8, 1, 0)).expect("i");
        fx.send(&load(8, 7, 0, [0, 0, 64, 64], [0, 0], 0, 0)).expect("one 64x64 cell, width 0");
        let px = |fx: &Fx| {
            (0..SIDE)
                .flat_map(|y| (0..SIDE).map(move |x| (x, y)))
                .map(|(x, y)| fx.at(x, y))
                .collect::<Vec<_>>()
        };
        let before = px(&fx);
        let font8 = |n: usize| {
            let mut a = string([0, 0], FULL, &alloc::vec![0u16; n], None);
            a[9] = 8;
            a
        };
        // 65535 visible 64x64 cells stacked in place: 268 M pixels.
        assert_eq!(fx.send(&font8(0xFFFF)), Err("devdraw: draw message over the work budget"));
        assert!(px(&fx) == before, "no pixel changed");
        assert!(fx.client().font(8).is_some(), "the cache is back in the table");
        assert_eq!(fx.client().image(1).unwrap().clipr, FULL);
        fx.send(&font8(8)).expect("eight cells are fine");
        assert_eq!(fx.at(5, 5), RED);
        assert_eq!(fx.client().font(8).map(|f| f.chars.len()), Some(1));
    }

    #[test]
    fn a_client_holds_at_most_sixteen_full_caches() {
        let mut fx = fixture();
        let cell = Rect::from_coords(0, 0, 1, 1);
        for id in 10..26 {
            fx.send(&alloc(id, CHAN_GREY8, cell, cell, false, 0)).expect("cache image");
        }
        fx.send(&init(3, 1, 1)).expect("shrink the fixture cache to one glyph");
        for id in 10..25 {
            fx.send(&init(id as i32, 4096, 1)).expect("full cache");
        }
        assert_eq!(fx.send(&init(25, 4096, 1)), Err("devdraw: no memory for font"));
        fx.send(&init(25, 4095, 1)).expect("exactly at the bound");
        fx.send(&init(25, 4095, 1)).expect("re-init replaces, not adds");
    }
}

#[cfg(test)]
mod hold_probe;

#[cfg(test)]
mod sleeplock_tests {
    use super::*;

    static FLUSHES: AtomicUsize = AtomicUsize::new(0);

    fn count_flush(_: &Framebuffer2D, _: Option<Rect>) -> Result<()> {
        FLUSHES.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn lit(device: &DrawDevice) -> bool {
        let fb = device.clients.get(&0).expect("console client").framebuffer();
        (0..8).any(|y| (0..6).any(|x| fb.pixel(x, y).is_some_and(|p| p != 0x0000_00FF)))
    }

    /// The two acquirers that may run under a spin lock defer instead of
    /// waiting: a print's text is drawn by the holder's release, and a
    /// dup's ref lands before the next close.
    #[test]
    fn print_and_dup_under_a_held_draw_defer_to_the_release() {
        let _draw = GLOBAL_DRAW_TESTS.lock().unwrap_or_else(|e| e.into_inner());
        // Another pin's `new` open claims the console for good.
        DRAW.with_spin(|slot| device_of(slot).console_claimed = false);
        set_scanout_hook(count_flush);
        DRAW.try_with(|_| {
            console_write(b"A\n");
            assert!(cons_deferred_pending(), "the print did not wait for DRAW");
        })
        .expect("DRAW free");
        let before = FLUSHES.load(Ordering::Relaxed);
        after_release();
        assert!(!cons_deferred_pending());
        assert!(FLUSHES.load(Ordering::Relaxed) > before, "the deferred text was presented");
        assert!(DRAW.with_spin(|slot| lit(device_of(slot))), "the deferred text was drawn");

        let root = attach().expect("attach");
        let new = walk(&root, b"new").expect("walk new");
        let ctl = open(&new, ORDWR).expect("open new");
        let id = qid_client(ctl.qid.path);
        DRAW.try_with(|_| ref_open(ctl.qid.path)).expect("DRAW free");
        let exists = || DRAW.with_spin(|slot| device_of(slot).clients.contains_key(&id));
        close(&ctl);
        assert!(exists(), "the deferred dup kept the client");
        close(&ctl);
        assert!(!exists(), "the last close freed it");
    }
}

#[cfg(test)]
mod yield_tests {
    use super::*;
    use crate::{console, smp};
    use core::cell::Cell;

    std::thread_local! {
        static NOW: Cell<u64> = const { Cell::new(0) };
    }

    /// Every read moves the clock 700 µs: a slice is three packets.
    fn ticking_clock() -> Option<u64> {
        NOW.with(|n| {
            n.set(n.get() + 700);
            Some(n.get())
        })
    }

    struct Counting<'a> {
        lock: &'a QLock<Option<DrawDevice>>,
        yields: usize,
        sleeps: usize,
    }

    impl Pause for Counting<'_> {
        fn yield_now(&mut self) {
            assert!(self.lock.try_with(|_| ()).is_none(), "DRAW was free during a yield");
            self.yields += 1;
        }
        fn sleep_tick(&mut self) {
            assert!(self.lock.try_with(|_| ()).is_none(), "DRAW was free during a sleep");
            self.sleeps += 1;
        }
    }

    fn alloc(id: u32, color: u32) -> Vec<u8> {
        let r = Rect::from_coords(0, 0, 1, 1);
        let clip = Rect::from_coords(-9999, -9999, 9999, 9999);
        let mut p = alloc::vec![0u8; 51];
        p[0] = b'b';
        p[1..5].copy_from_slice(&id.to_le_bytes());
        p[10..14].copy_from_slice(&CHAN_RGBA32.to_le_bytes());
        p[14] = 1;
        p[15..31].copy_from_slice(&rect_bytes(r));
        p[31..47].copy_from_slice(&rect_bytes(clip));
        p[47..51].copy_from_slice(&color.to_le_bytes());
        p
    }

    fn draw(dst: u32, src: u32, r: Rect) -> Vec<u8> {
        let mut p = alloc::vec![b'd'];
        p.extend_from_slice(&dst.to_le_bytes());
        p.extend_from_slice(&src.to_le_bytes());
        p.extend_from_slice(&0u32.to_le_bytes());
        p.extend_from_slice(&rect_bytes(r));
        p.extend_from_slice(&[0u8; 16]);
        p
    }

    /// Overlapping strips in many colors, a flush early, more strips, and
    /// half a packet left over: order, the flush and the tail all show.
    fn stream() -> (Vec<u8>, Vec<u8>) {
        let mut s = Vec::new();
        for k in 0..24u32 {
            s.extend(alloc(k + 1, 0x0101_01FF * (k + 1)));
        }
        for k in 0..24i32 {
            s.extend(draw(0, k as u32 + 1, Rect::from_coords(k * 2, 0, k * 2 + 20, 64)));
            if k == 4 {
                s.push(b'v');
            }
        }
        let last = draw(0, 1, Rect::from_coords(0, 30, 64, 34));
        s.extend_from_slice(&last[..20]);
        (s, last[20..].to_vec())
    }

    fn device() -> (DrawDevice, u32, Chan) {
        let mut dev = DrawDevice::with_screen(64, 64);
        let root = dev.attach();
        let new = dev.walk(&root, b"new").expect("walk new");
        let new = dev.open(&new, ORDWR).expect("open new");
        let id = qid_client(new.qid.path);
        let dir = dev.walk(&root, id.to_string().as_bytes()).expect("client dir");
        let data = dev.walk(&dir, b"data").expect("walk data");
        let data = dev.open(&data, OWRITE).expect("open data");
        (dev, id, data)
    }

    fn pixels(dev: &DrawDevice, id: u32) -> Vec<Option<u32>> {
        let client = dev.client(id).expect("client");
        (0..64)
            .flat_map(|y| (0..64).map(move |x| (x, y)))
            .map(|(x, y)| client.pixel(0, x, y))
            .collect()
    }

    fn stream_left(q: &QLock<Option<DrawDevice>>, id: u32) -> usize {
        q.with_spin(|slot| slot.as_ref().expect("device").clients[&id].pending.len())
    }

    #[test]
    fn a_long_write_yields_holding_draw_and_ends_as_an_unpaced_write() {
        static Q: QLock<Option<DrawDevice>> = QLock::new("drawyield", None);
        let (s, tail) = stream();
        let (mut plain, plain_id, mut plain_data) = device();
        plain.write(&mut plain_data, &s, 0).expect("plain write");
        assert!(plain.pending_flush.take().is_some());
        plain.write(&mut plain_data, &tail, 0).expect("plain tail");

        let (dev, id, mut data) = device();
        Q.with_spin(|slot| *slot = Some(dev));
        console::test_hooks::set_clock(Some(ticking_clock));
        smp::test_hooks::set_cpu_id(1);
        let mut pause = Counting { lock: &Q, yields: 0, sleeps: 0 };
        let (written, flush) = write_held(&Q, &mut data, &s, 0, &mut pause);
        assert_eq!(written, Ok(s.len() as u64));
        assert!(flush.is_some(), "the early v survived the yields");
        assert!(pause.yields >= 10, "only {} yields", pause.yields);
        assert_eq!(pause.sleeps, 0, "cpu 1 never sleeps for the tick");
        assert_eq!(stream_left(&Q, id), 20, "the half packet stays queued");
        let (written, _) = write_held(&Q, &mut data, &tail, 0, &mut pause);
        console::test_hooks::set_clock(None);
        assert_eq!(written, Ok(tail.len() as u64));
        let paced = Q.with_spin(|slot| pixels(slot.as_ref().expect("device"), id));
        let mut colors: Vec<_> = paced.iter().flatten().collect();
        colors.sort();
        colors.dedup();
        assert!(colors.len() > 20, "the strips were not drawn");
        assert_eq!(paced, pixels(&plain, plain_id), "the paced write drew something else");
        assert_eq!(stream_left(&Q, id), 0);
    }

    #[test]
    fn a_failing_packet_after_a_yield_fails_the_write_and_clears_the_stream() {
        static Q: QLock<Option<DrawDevice>> = QLock::new("drawyielderr", None);
        let (dev, id, mut data) = device();
        Q.with_spin(|slot| *slot = Some(dev));
        let mut s = Vec::new();
        for k in 0..8u32 {
            s.extend(alloc(k + 1, 0xFF));
        }
        s.extend(draw(0, 77, Rect::from_coords(0, 0, 8, 8)));
        s.extend(draw(0, 1, Rect::from_coords(0, 0, 8, 8)));
        console::test_hooks::set_clock(Some(ticking_clock));
        smp::test_hooks::set_cpu_id(1);
        let mut pause = Counting { lock: &Q, yields: 0, sleeps: 0 };
        let (written, _) = write_held(&Q, &mut data, &s, 0, &mut pause);
        console::test_hooks::set_clock(None);
        assert!(written.is_err());
        assert!(pause.yields > 0);
        assert_eq!(stream_left(&Q, id), 0);
        assert!(Q.try_with(|_| ()).is_some(), "DRAW released after the error");
    }

    #[test]
    fn no_clock_means_one_hold() {
        static Q: QLock<Option<DrawDevice>> = QLock::new("drawnoclock", None);
        let (dev, _, mut data) = device();
        Q.with_spin(|slot| *slot = Some(dev));
        let (s, _) = stream();
        let mut pause = Counting { lock: &Q, yields: 0, sleeps: 0 };
        let (written, _) = write_held(&Q, &mut data, &s, 0, &mut pause);
        assert_eq!(written, Ok(s.len() as u64));
        assert_eq!((pause.yields, pause.sleeps), (0, 0));
    }

    #[test]
    fn a_starved_cpu0_sleeps_for_its_tick_and_otherwise_yields() {
        struct Log(Vec<&'static str>);
        impl Pause for Log {
            fn yield_now(&mut self) {
                self.0.push("yield");
            }
            fn sleep_tick(&mut self) {
                self.0.push("sleep");
            }
        }
        let mut log = Log(Vec::new());
        smp::test_hooks::set_ticks(10);
        smp::test_hooks::set_cpu_id(0);
        let slice = Slice::start().pause(&mut log);
        smp::test_hooks::advance_ticks(1);
        let slice = slice.pause(&mut log);
        smp::test_hooks::set_cpu_id(2);
        slice.pause(&mut log);
        assert_eq!(log.0, ["sleep", "yield", "yield"]);
    }
}
