//! A pure-safe server-side `/dev/draw` opcode interpreter.
//!
//! The supported subset is the one `r9-draw`, `rio` and `acme` use for
//! image allocation, pixel loads, copies, clipping and flushing, plus the
//! libmemdraw primitives `L p P e E` (geometry from [`crate::memgeom`]) and
//! the font cache `i l s x`, as Harvey devdraw.c 1605-1740, 1848-2014.
//! Screens and windows (`A F S t`) are refused.
//!
//! Channels are Plan 9 descriptors and `y` payloads use Plan 9 memory
//! order, the same as the kernel's `devdraw`: the pixel word packs the
//! first-named channel highest and is stored little-endian, so
//! `r8g8b8a8` arrives as A,B,G,R.  Every image is held as straight
//! R,G,B,A bytes after decoding.

#![forbid(unsafe_code)]

use std::collections::HashMap;

use crate::Point;
use crate::memgeom::{self, pt};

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

pub const GREY1: u32 = dc(CGREY, 1);
pub const GREY8: u32 = dc(CGREY, 8);
pub const CMAP8: u32 = dc(CMAP, 8);
pub const RGB24: u32 = dc(CRED, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CBLUE, 8);
pub const RGBA32: u32 = dc(CRED, 8) << 24 | dc(CGREEN, 8) << 16 | dc(CBLUE, 8) << 8 | dc(CALPHA, 8);
pub const ARGB32: u32 = dc(CALPHA, 8) << 24 | dc(CRED, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CBLUE, 8);
pub const XRGB32: u32 =
    dc(CIGNORE, 8) << 24 | dc(CRED, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CBLUE, 8);
pub const ABGR32: u32 = dc(CALPHA, 8) << 24 | dc(CBLUE, 8) << 16 | dc(CGREEN, 8) << 8 | dc(CRED, 8);

/// `(type, nbits)` from the most significant channel down.
fn components(chan: u32) -> impl DoubleEndedIterator<Item = (u32, u32)> {
    [24u32, 16, 8, 0].into_iter().filter_map(move |s| {
        let c = (chan >> s) & 0xFF;
        (c != 0).then_some(((c >> 4) & 15, c & 15))
    })
}

/// libdraw `chantodepth`.
pub fn chan_depth(chan: u32) -> Option<u32> {
    let mut depth = 0;
    for (t, n) in components(chan) {
        if t >= NCHAN || n == 0 || n > 8 {
            return None;
        }
        depth += n;
    }
    let ok = depth != 0 && !(depth > 8 && depth % 8 != 0) && !(depth < 8 && 8 % depth != 0);
    ok.then_some(depth)
}

/// libdraw `chantostr`.
pub fn chan_to_str(chan: u32) -> Option<String> {
    chan_depth(chan)?;
    Some(
        components(chan)
            .flat_map(|(t, n)| [CHAN_NAMES[t as usize] as char, char::from(b'0' + n as u8)])
            .collect(),
    )
}

/// The kernel's acceptance rule: `chantodepth`-valid, each type once, and
/// all of r, g, b or none (refuses the retired 0x4444/0x0444/0x0008).
fn valid_chan(chan: u32) -> Option<u32> {
    let depth = chan_depth(chan)?;
    let mut seen = 0u32;
    for (t, _) in components(chan) {
        if seen & (1 << t) != 0 {
            return None;
        }
        seen |= 1 << t;
    }
    matches!(seen & 0b111, 0 | 0b111).then_some(depth)
}

fn has(chan: u32, t: u32) -> bool {
    components(chan).any(|(ct, _)| ct == t)
}

fn rgb2k(r: u8, g: u8, b: u8) -> u8 {
    ((156763 * u32::from(r) + 307758 * u32::from(g) + 59769 * u32::from(b)) >> 19) as u8
}

/// libmemdraw `rgbatoimg`; an `m` channel takes the grey index.
fn encode(chan: u32, [r, g, b, a]: [u8; 4]) -> u32 {
    let (mut v, mut d) = (0u32, 0u32);
    for (t, n) in components(chan).rev() {
        let comp = match t {
            CRED => r,
            CGREEN => g,
            CBLUE => b,
            CALPHA => a,
            CGREY | CMAP => rgb2k(r, g, b),
            _ => 0,
        };
        v |= (u32::from(comp) >> (8 - n)) << d;
        d += n;
    }
    v
}

/// libmemdraw `imgtorgba`; an `m` channel reads as grey.
fn decode(chan: u32, mut val: u32) -> [u8; 4] {
    let mut out = [0xAA, 0xAA, 0xAA, 0xFF];
    for (t, n) in components(chan).rev() {
        let mut nb = n;
        let mut v = val & ((1u32 << nb) - 1);
        val >>= nb;
        while nb < 8 {
            v |= v << nb;
            nb *= 2;
        }
        let v = (v >> (nb - 8)) as u8;
        match t {
            CRED => out[0] = v,
            CGREEN => out[1] = v,
            CBLUE => out[2] = v,
            CALPHA => out[3] = v,
            CGREY | CMAP => (out[0], out[1], out[2]) = (v, v, v),
            _ => {}
        }
    }
    out
}

/// libdraw `bytesperline`.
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

/// The packed pixel at column `x` of one `y` payload row of `r`.
fn read_wire(row: &[u8], r: Rect, depth: u32, x: i32) -> u32 {
    let d = i64::from(depth);
    if d >= 8 {
        let bpp = (d / 8) as usize;
        let at = (i64::from(x) - i64::from(r.min.x)) as usize * bpp;
        let mut word = [0u8; 4];
        word[..bpp].copy_from_slice(&row[at..at + bpp]);
        return u32::from_le_bytes(word);
    }
    let bit = i64::from(x) * d - (i64::from(r.min.x) * d).div_euclid(8) * 8;
    u32::from(row[(bit / 8) as usize] >> (8 - d - bit % 8)) & ((1 << d) - 1)
}

/// An axis-aligned rectangle.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct Rect {
    pub min: Point,
    pub max: Point,
}

impl Rect {
    pub const fn from_coords(min_x: i32, min_y: i32, max_x: i32, max_y: i32) -> Self {
        Self { min: Point::new(min_x, min_y), max: Point::new(max_x, max_y) }
    }

    pub const fn dx(&self) -> i32 {
        self.max.x.saturating_sub(self.min.x)
    }

    pub const fn dy(&self) -> i32 {
        self.max.y.saturating_sub(self.min.y)
    }

    pub const fn is_empty(&self) -> bool {
        self.min.x >= self.max.x || self.min.y >= self.max.y
    }

    pub fn intersect(&self, other: Rect) -> Option<Rect> {
        let min_x = self.min.x.max(other.min.x);
        let min_y = self.min.y.max(other.min.y);
        let max_x = self.max.x.min(other.max.x);
        let max_y = self.max.y.min(other.max.y);
        (min_x < max_x && min_y < max_y).then(|| Rect::from_coords(min_x, min_y, max_x, max_y))
    }

    pub fn union(&self, other: Rect) -> Rect {
        if self.is_empty() {
            return other;
        }
        if other.is_empty() {
            return *self;
        }
        Rect::from_coords(
            self.min.x.min(other.min.x),
            self.min.y.min(other.min.y),
            self.max.x.max(other.max.x),
            self.max.y.max(other.max.y),
        )
    }
}

/// A draw refusal.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum DrawError {
    Truncated,
    BadImage(u32),
    BadFormat,
    BadRect,
    Unsupported(u8),
    /// A bad argument: negative width, semidiameter or thickness, font id 0.
    BadArg,
    /// devdraw `Enotfont`: `l`, `s` or `x` names an image without `i`.
    NotFont,
    /// devdraw `Eindex`: a glyph index outside the font cache.
    BadIndex,
    /// The kernel's per-message work budget (`MAX_MESSAGE_UNITS`).
    OverBudget,
    /// The kernel's per-client glyph bound ("no memory for font").
    NoFontMemory,
}

/// devdraw.c `FChar`: one cached glyph.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct FontChar {
    pub minx: i32,
    pub maxx: i32,
    pub miny: u8,
    pub maxy: u8,
    pub left: i8,
    pub width: u8,
}

/// The `i` state of a font cache image.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct FontCache {
    pub ascent: u8,
    pub chars: Vec<FontChar>,
}

/// devdraw.c `'i'`: at most 4096 glyphs per cache image.
pub const MAX_FONT_CHARS: u32 = 4096;
/// The kernel's bounds, mirrored so a client that passes here passes there:
/// glyph slots across one client's caches, and one message's work (a span
/// is `SPAN_UNITS` plus its pixels, a geometry loop step `STEP_UNITS`).
pub const MAX_CLIENT_FONT_CHARS: usize = 16 * MAX_FONT_CHARS as usize;
pub const MAX_MESSAGE_UNITS: u64 = 1 << 26;
pub const SPAN_UNITS: u64 = 512;
pub const STEP_UNITS: u64 = 8;

/// The kernel's dry run: counts a primitive's spans, pixels and steps.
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

fn area(r: Rect) -> u64 {
    u64::from(r.dx().max(0) as u32) * u64::from(r.dy().max(0) as u32)
}

/// One image slot; `pixels` are straight R,G,B,A bytes, row-major over `rect`.
#[derive(Clone, Debug)]
pub struct DrawImage {
    pub id: u32,
    pub chan: u32,
    pub depth: u32,
    pub repl: bool,
    pub rect: Rect,
    pub clipr: Rect,
    pub origin: Point,
    pub pixels: Vec<u8>,
}

impl DrawImage {
    fn new(
        id: u32,
        chan: u32,
        depth: u32,
        repl: bool,
        rect: Rect,
        clipr: Rect,
        color: u32,
    ) -> Self {
        let rgba = decode(chan, encode(chan, color.to_be_bytes()));
        let count = (rect.dx().max(0) * rect.dy().max(0)) as usize;
        Self { id, chan, depth, repl, rect, clipr, origin: rect.min, pixels: rgba.repeat(count) }
    }

    /// The channel name, as `ctl` prints it.
    pub fn chan_name(&self) -> String {
        chan_to_str(self.chan).unwrap_or_default()
    }

    fn index(&self, x: i32, y: i32) -> usize {
        (((y - self.rect.min.y) as usize) * self.rect.dx() as usize
            + (x - self.rect.min.x) as usize)
            * 4
    }

    fn rgba(&self, x: i32, y: i32) -> [u8; 4] {
        let idx = self.index(x, y);
        self.pixels[idx..idx + 4].try_into().expect("4")
    }

    fn contains(&self, x: i32, y: i32) -> bool {
        self.rect.intersect(Rect::from_coords(x, y, x + 1, y + 1)).is_some()
    }
}

/// The sink a flush commits dirty screen rectangles to.
pub trait FramePresenter {
    /// Upload and present `dirty_rects` from a `screen_rgba` raster.
    fn present_dirty_rects(
        &mut self,
        screen_rgba: &[u8],
        screen_width: u32,
        screen_height: u32,
        dirty_rects: &[Rect],
    );
}

/// The interpreter.
pub struct DevDrawServer {
    images: HashMap<u32, DrawImage>,
    fonts: HashMap<u32, FontCache>,
    next_id: u32,
    dirty: Vec<Rect>,
    porter_duff: u8,
}

impl Default for DevDrawServer {
    fn default() -> Self {
        Self::new()
    }
}

impl DevDrawServer {
    pub fn new() -> Self {
        Self {
            images: HashMap::new(),
            fonts: HashMap::new(),
            next_id: 1,
            dirty: Vec::new(),
            porter_duff: SOVERD,
        }
    }

    /// Interpret one wire packet.
    pub fn apply(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        let Some(&op) = packet.first() else { return Err(DrawError::Truncated) };
        match op {
            b'b' => self.alloc(packet),
            b'y' => self.load(packet),
            b'd' => self.draw(packet),
            // `D val[1]`: the debug toggle, nothing to print here.
            b'D' => fixed(packet, 2),
            b'c' => self.clip(packet),
            b'o' => self.origin(packet),
            b'O' => {
                fixed(packet, 2)?;
                self.porter_duff = packet[1];
                Ok(())
            }
            b'f' => {
                fixed(packet, 5)?;
                let id = u32::from_le_bytes(packet[1..5].try_into().expect("4"));
                if id != 0 {
                    self.images.remove(&id).ok_or(DrawError::BadImage(id))?;
                    self.fonts.remove(&id);
                }
                Ok(())
            }
            b'v' => fixed(packet, 1),
            b'L' => self.line(packet),
            b'p' | b'P' => self.poly(packet),
            b'e' | b'E' => self.ellipse(packet),
            b'i' => self.init_font(packet),
            b'l' => self.load_char(packet),
            b's' | b'x' => self.string(packet),
            other => Err(DrawError::Unsupported(other)),
        }
    }

    /// Interpret one `data` write: every message in it, in order; a trailing
    /// partial message is refused after the whole ones have been applied.
    pub fn apply_stream(&mut self, mut data: &[u8]) -> Result<(), DrawError> {
        while !data.is_empty() {
            let len = self.packet_len(data)?;
            if data.len() < len {
                return Err(DrawError::Truncated);
            }
            self.apply(&data[..len])?;
            data = &data[len..];
        }
        Ok(())
    }

    fn packet_len(&self, data: &[u8]) -> Result<usize, DrawError> {
        Ok(match data[0] {
            b'b' => 51,
            b'c' => 22,
            b'd' => 45,
            b'D' => 2,
            b'f' => 5,
            b'O' => 2,
            b'o' => 21,
            b'v' => 1,
            b'L' | b'e' | b'E' => 45,
            b'i' => 10,
            b'l' => 37,
            b's' | b'x' => {
                let head = if data[0] == b'x' { 59 } else { 47 };
                if data.len() < head {
                    return Err(DrawError::Truncated);
                }
                head + 2 * usize::from(u16::from_le_bytes([data[45], data[46]]))
            }
            b'p' | b'P' => poly_len(data)?,
            b'y' => {
                if data.len() < 21 {
                    return Err(DrawError::Truncated);
                }
                let id = u32::from_le_bytes(data[1..5].try_into().expect("4"));
                let r = rect_at(data, 5)?;
                let depth = self.images.get(&id).ok_or(DrawError::BadImage(id))?.depth;
                bytes_per_line(r, depth)
                    .checked_mul(r.dy() as usize)
                    .and_then(|n| n.checked_add(21))
                    .ok_or(DrawError::BadRect)?
            }
            other => return Err(DrawError::Unsupported(other)),
        })
    }

    /// The 144-byte `ctl` record (12 × `%11d `) describing image 0, the screen.
    pub fn ctl_record(&self, client_id: u32) -> Vec<u8> {
        let (chan, repl, rect, clipr) = match self.screen_image_id().and_then(|id| self.image(id)) {
            Some(screen) => (screen.chan_name(), screen.repl, screen.rect, screen.clipr),
            None => {
                (chan_to_str(RGBA32).unwrap_or_default(), false, Rect::default(), Rect::default())
            }
        };
        let mut out = format!("{client_id:>11} {:>11} {chan:>11} {:>11} ", 0, u8::from(repl));
        for r in [rect, clipr] {
            for v in [r.min.x, r.min.y, r.max.x, r.max.y] {
                out.push_str(&format!("{v:>11} "));
            }
        }
        out.into_bytes()
    }

    /// Take the accumulated dirty rectangles.
    pub fn take_dirty(&mut self) -> Vec<Rect> {
        std::mem::take(&mut self.dirty)
    }

    /// Commit the accumulated dirty rectangles of one image to `presenter`.
    ///
    /// A `'v'` flush calls this once; dirty state is consumed even when there
    /// is nothing to present.
    pub fn present_to<P: FramePresenter>(
        &mut self,
        presenter: &mut P,
        screen_id: u32,
    ) -> Result<(), DrawError> {
        let dirty = self.take_dirty();
        if dirty.is_empty() {
            return Ok(());
        }
        let image = self.images.get(&screen_id).ok_or(DrawError::BadImage(screen_id))?;
        presenter.present_dirty_rects(
            &image.pixels,
            image.rect.dx().max(0) as u32,
            image.rect.dy().max(0) as u32,
            &dirty,
        );
        Ok(())
    }

    /// The image slot, if any.
    pub fn image(&self, id: u32) -> Option<&DrawImage> {
        self.images.get(&id)
    }

    /// The largest color image with alpha, which is the screen a flush should present.
    pub fn screen_image_id(&self) -> Option<u32> {
        self.images
            .values()
            .filter(|image| has(image.chan, CRED) && has(image.chan, CALPHA))
            .max_by_key(|image| image.rect.dx().max(0) as i64 * image.rect.dy().max(0) as i64)
            .map(|image| image.id)
    }

    fn alloc(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        fixed(packet, 51)?;
        let id = u32::from_le_bytes(packet[1..5].try_into().expect("4"));
        let chan = u32::from_le_bytes(packet[10..14].try_into().expect("4"));
        let repl = packet[14] != 0;
        let rect = rect_at(packet, 15)?;
        let clipr = rect_at(packet, 31)?;
        let color = u32::from_le_bytes(packet[47..51].try_into().expect("4"));
        let depth = valid_chan(chan).ok_or(DrawError::BadFormat)?;
        // The side limits keep DrawImage::new's i32 area in range.
        if rect.is_empty() || rect.dx() > 16_384 || rect.dy() > 16_384 {
            return Err(DrawError::BadRect);
        }
        let Some(num_bytes) = (rect.dx() as usize).checked_mul(rect.dy() as usize * 4) else {
            return Err(DrawError::BadRect);
        };
        if num_bytes > 256 * 1024 * 1024 {
            return Err(DrawError::BadRect);
        }
        let id = if id == 0 { self.next_id } else { id };
        self.next_id = self.next_id.max(id.saturating_add(1));
        self.images.insert(id, DrawImage::new(id, chan, depth, repl, rect, clipr, color));
        Ok(())
    }

    fn load(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        if packet.len() < 21 {
            return Err(DrawError::Truncated);
        }
        let id = u32::from_le_bytes(packet[1..5].try_into().expect("4"));
        let r = rect_at(packet, 5)?;
        let image = self.images.get_mut(&id).ok_or(DrawError::BadImage(id))?;
        let bpl = bytes_per_line(r, image.depth);
        let Some(need) = bpl.checked_mul(r.dy().max(0) as usize) else {
            return Err(DrawError::BadRect);
        };
        if packet.len() != 21usize.checked_add(need).ok_or(DrawError::Truncated)? {
            return Err(DrawError::Truncated);
        }
        let Some(area) = image.rect.intersect(r) else { return Ok(()) };
        let src = &packet[21..];
        for y in area.min.y..area.max.y {
            let row = &src[(y - r.min.y) as usize * bpl..][..bpl];
            for x in area.min.x..area.max.x {
                let pixel = decode(image.chan, read_wire(row, r, image.depth, x));
                let idx = image.index(x, y);
                image.pixels[idx..idx + 4].copy_from_slice(&pixel);
            }
        }
        self.dirty.push(area);
        Ok(())
    }

    /// `d dstid[4] srcid[4] maskid[4] R[16] sp[8] mp[8]`, composited as
    /// libmemdraw `memimagedraw`: `drawclip`, replicated tiling,
    /// premultiplied alpha and all twelve operators.
    fn draw(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        fixed(packet, 45)?;
        let le = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("4"));
        let (dst_id, src_id, mask_id) = (le(1), le(5), le(9));
        let r = rect_at(packet, 13)?;
        let sp = Point::new(le(29) as i32, le(33) as i32);
        let mp = Point::new(le(37) as i32, le(41) as i32);
        // Every image is looked up before drawclientop, so a bad id keeps the op.
        for id in
            [Some(src_id), (mask_id != 0).then_some(mask_id), Some(dst_id)].into_iter().flatten()
        {
            if !self.images.contains_key(&id) {
                return Err(DrawError::BadImage(id));
            }
        }
        let op = self.take_op();
        self.memdraw(dst_id, r, src_id, sp, (mask_id != 0).then_some((mask_id, mp)), op)
    }

    /// devdraw.c `drawclientop` (812): the pending operator, reset to SoverD.
    fn take_op(&mut self) -> u8 {
        std::mem::replace(&mut self.porter_duff, SOVERD)
    }

    /// `memdraw(dst, r, src, sp, mask, mp, op)`, composited as libmemdraw
    /// `memimagedraw`; no mask is memopaque.
    fn memdraw(
        &mut self,
        dst_id: u32,
        r: Rect,
        src_id: u32,
        sp: Point,
        mask: Option<(u32, Point)>,
        op: u8,
    ) -> Result<(), DrawError> {
        let (mask_id, mp) = mask.unwrap_or_default();
        let src = self.images.get(&src_id).ok_or(DrawError::BadImage(src_id))?;
        let mask = match mask_id {
            0 => None,
            id => Some(self.images.get(&id).ok_or(DrawError::BadImage(id))?),
        };
        let dst = self.images.get(&dst_id).ok_or(DrawError::BadImage(dst_id))?;
        let mask_geom = mask.map_or(OPAQUE_MASK, Geom::of);
        let Some(clip) = drawclip(Geom::of(dst), r, Geom::of(src), sp, mask_geom, mp) else {
            return Ok(());
        };
        if op > SOVERD {
            return Ok(());
        }
        let douts = op & DOUTS != 0;
        if douts && simple(src).is_some_and(|p| p[3] == 0) {
            return Ok(());
        }
        let mask_bits = mask.and_then(|m| simple(m).map(|p| encode(m.chan, p)));
        if douts && mask_bits == Some(0) {
            return Ok(());
        }

        let grey = has(dst.chan, CGREY);
        let (w, h) = (clip.r.dx() as usize, clip.r.dy() as usize);
        let mut out = Vec::with_capacity(w * h);
        for j in 0..h as i64 {
            let sy = wrap_y(src, clip.sp.y, j);
            let my = mask.map_or(0, |m| wrap_y(m, clip.mp.y, j));
            for i in 0..w as i64 {
                let s = read(src, wrap_x(src, clip.sp.x, i), sy, grey);
                let m = mask.map_or(255, |m| {
                    let [r, g, b, a] = read(m, wrap_x(m, clip.mp.x, i), my, false);
                    if has(m.chan, CALPHA) {
                        a
                    } else {
                        u32::from(rgb2k(r as u8, g as u8, b as u8))
                    }
                });
                let (x, y) = (i64::from(clip.r.min.x) + i, i64::from(clip.r.min.y) + j);
                let d = read(dst, x, y, false);
                let c = composite(op, s, m, d).map(|v| v as u8);
                out.push(decode(dst.chan, encode(dst.chan, c)));
            }
        }
        let dst = self.images.get_mut(&dst_id).ok_or(DrawError::BadImage(dst_id))?;
        for (k, px) in out.into_iter().enumerate() {
            let x = clip.r.min.x + (k % w) as i32;
            let y = clip.r.min.y + (k / w) as i32;
            let idx = dst.index(x, y);
            dst.pixels[idx..idx + 4].copy_from_slice(&px);
        }
        self.dirty.push(clip.r);
        Ok(())
    }

    /// Fold the dirty rects pushed since `mark` into their union.
    fn fold_dirty(&mut self, mark: usize) {
        let spans = self.dirty.split_off(mark);
        if let Some(bounds) = spans.into_iter().reduce(|a, b| a.union(b)) {
            self.dirty.push(bounds);
        }
    }

    /// Meter a primitive as the kernel does, then run its geometry as
    /// `memdraw`s from `src_id` into `dst_id`.
    fn paint(
        &mut self,
        dst_id: u32,
        src_id: u32,
        f: impl Fn(&mut dyn memgeom::Sink),
    ) -> Result<(), DrawError> {
        let mut meter = Meter::default();
        f(&mut meter);
        if meter.units > MAX_MESSAGE_UNITS {
            return Err(DrawError::OverBudget);
        }
        let mark = self.dirty.len();
        let mut painter = Painter { server: self, dst_id, src_id, err: None };
        f(&mut painter);
        let err = painter.err;
        self.fold_dirty(mark);
        err.map_or(Ok(()), Err)
    }

    fn geometry(&self, id: u32) -> Result<(memgeom::Dst, memgeom::Src), DrawError> {
        let image = self.images.get(&id).ok_or(DrawError::BadImage(id))?;
        let g = |r: Rect| memgeom::Rect::new(r.min.x, r.min.y, r.max.x, r.max.y);
        Ok((
            memgeom::Dst { rect: g(image.rect), clipr: g(image.clipr) },
            memgeom::Src { rect: g(image.rect), clipr: g(image.clipr), repl: image.repl },
        ))
    }

    /// `L dstid[4] p0[8] p1[8] end0[4] end1[4] radius[4] srcid[4] sp[8]` (devdraw.c 1715).
    fn line(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        fixed(packet, 45)?;
        let le = |at: usize| i32::from_le_bytes(packet[at..at + 4].try_into().expect("4"));
        let (dst_id, src_id) = (le(1) as u32, le(33) as u32);
        let (dst, _) = self.geometry(dst_id)?;
        let radius = le(29);
        if radius < 0 {
            return Err(DrawError::BadArg);
        }
        let (_, src) = self.geometry(src_id)?;
        let op = self.take_op();
        let (p0, p1, sp) = (pt(le(5), le(9)), pt(le(13), le(17)), pt(le(37), le(41)));
        let (e0, e1) = (le(21), le(25));
        self.paint(dst_id, src_id, |s| memgeom::line(s, &dst, p0, p1, e0, e1, radius, &src, sp, op))
    }

    /// `p`/`P dstid[4] n[2] end0[4] end1[4] radius[4] srcid[4] sp[8] p0 dp...`
    /// (devdraw.c 1848); coordinates use `drawcoord` (1357).
    fn poly(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        let len = poly_len(packet)?;
        if packet.len() != len {
            return Err(DrawError::Truncated);
        }
        let le = |at: usize| i32::from_le_bytes(packet[at..at + 4].try_into().expect("4"));
        let filled = packet[0] == b'P';
        let (dst_id, src_id) = (le(1) as u32, le(19) as u32);
        let (mut dst, _) = self.geometry(dst_id)?;
        if filled {
            // As the kernel: scan clipr ∩ r, which bounds a replicated dst.
            let mut clipr = dst.clipr;
            if !memgeom::rectclip(&mut clipr, dst.rect) {
                clipr = memgeom::Rect::default();
            }
            dst.clipr = clipr;
        }
        let (e0, e1) = (le(7), le(11));
        let radius = if filled { 0 } else { le(15) };
        if radius < 0 {
            return Err(DrawError::BadArg);
        }
        let (_, src) = self.geometry(src_id)?;
        let sp = pt(le(23), le(27));
        let points = poly_points(packet)?;
        let op = self.take_op();
        self.paint(dst_id, src_id, |s| {
            if filled {
                memgeom::fillpoly(s, &dst, &points, e0, sp, op);
            } else {
                memgeom::poly(s, &dst, &points, e0, e1, radius, &src, sp, op);
            }
        })
    }

    /// `e`/`E dstid[4] srcid[4] c[8] a[4] b[4] thick[4] sp[8] alpha[4] phi[4]`
    /// (devdraw.c 1605); bit 31 of alpha asks for an arc.
    fn ellipse(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        fixed(packet, 45)?;
        let le = |at: usize| i32::from_le_bytes(packet[at..at + 4].try_into().expect("4"));
        let (dst_id, src_id) = (le(1) as u32, le(5) as u32);
        let (dst, _) = self.geometry(dst_id)?;
        self.geometry(src_id)?;
        let (c, a, b, thick, sp) = (pt(le(9), le(13)), le(17), le(21), le(25), pt(le(29), le(33)));
        if a < 0
            || b < 0
            || thick < 0
            || a > MAX_SEMIAXIS
            || b > MAX_SEMIAXIS
            || thick > MAX_SEMIAXIS
        {
            return Err(DrawError::BadArg);
        }
        let t = if packet[0] == b'E' { -1 } else { thick };
        let (mut alpha, phi) = (le(37) as u32, le(41));
        let is_arc = alpha & 1 << 31 != 0;
        if is_arc && alpha & 1 << 30 == 0 {
            alpha &= !(1 << 31);
        }
        let op = self.take_op();
        self.paint(dst_id, src_id, |s| {
            if is_arc {
                memgeom::arc(s, &dst, c, a, b, t, sp, alpha as i32, phi, op);
            } else {
                memgeom::ellipse(s, &dst, c, a, b, t, sp, op);
            }
        })
    }

    /// `i fontid[4] nchars[4] ascent[1]` (devdraw.c 1662).
    fn init_font(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        fixed(packet, 10)?;
        let id = u32::from_le_bytes(packet[1..5].try_into().expect("4"));
        if id == 0 {
            return Err(DrawError::BadArg);
        }
        if !self.images.contains_key(&id) {
            return Err(DrawError::BadImage(id));
        }
        let n = u32::from_le_bytes(packet[5..9].try_into().expect("4"));
        if n == 0 || n > MAX_FONT_CHARS {
            return Err(DrawError::BadArg);
        }
        let held: usize =
            self.fonts.iter().filter(|(k, _)| **k != id).map(|(_, f)| f.chars.len()).sum();
        if held + n as usize > MAX_CLIENT_FONT_CHARS {
            return Err(DrawError::NoFontMemory);
        }
        let chars = vec![FontChar::default(); n as usize];
        self.fonts.insert(id, FontCache { ascent: packet[9], chars });
        Ok(())
    }

    /// `l fontid[4] srcid[4] index[2] R[16] P[8] left[1] width[1]` (devdraw.c 1688).
    fn load_char(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        fixed(packet, 37)?;
        let le = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("4"));
        let (font_id, src_id) = (le(1), le(5));
        if !self.images.contains_key(&font_id) {
            return Err(DrawError::BadImage(font_id));
        }
        let n = self.fonts.get(&font_id).map_or(0, |f| f.chars.len());
        if n == 0 {
            return Err(DrawError::NotFont);
        }
        if !self.images.contains_key(&src_id) {
            return Err(DrawError::BadImage(src_id));
        }
        let ci = usize::from(u16::from_le_bytes([packet[9], packet[10]]));
        if ci >= n {
            return Err(DrawError::BadIndex);
        }
        let r = raw_rect(packet, 11);
        let p = Point::new(le(27) as i32, le(31) as i32);
        self.memdraw(font_id, r, src_id, p, None, 10)?;
        self.fonts.get_mut(&font_id).expect("font").chars[ci] = FontChar {
            minx: r.min.x,
            maxx: r.max.x,
            miny: r.min.y as u8,
            maxy: r.max.y as u8,
            left: packet[35] as i8,
            width: packet[36],
        };
        Ok(())
    }

    /// `s dstid[4] srcid[4] fontid[4] P[8] clipr[16] sp[8] ni[2] index[2n]`;
    /// `x` puts `bgid[4] bgpt[8]` before the indices (devdraw.c 1949).
    fn string(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        let le = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("4"));
        let bg = packet[0] == b'x';
        let head = if bg { 59 } else { 47 };
        if packet.len() < head {
            return Err(DrawError::Truncated);
        }
        let (dst_id, src_id, font_id) = (le(1), le(5), le(9));
        for id in [dst_id, src_id, font_id] {
            if !self.images.contains_key(&id) {
                return Err(DrawError::BadImage(id));
            }
        }
        let Some(font) = self.fonts.get(&font_id).filter(|f| !f.chars.is_empty()).cloned() else {
            return Err(DrawError::NotFont);
        };
        let p = Point::new(le(13) as i32, le(17) as i32);
        let clipr = raw_rect(packet, 21);
        let mut sp = Point::new(le(37) as i32, le(41) as i32);
        let ni = usize::from(u16::from_le_bytes([packet[45], packet[46]]));
        if packet.len() != head + 2 * ni {
            return Err(DrawError::Truncated);
        }
        let index = |k: usize| {
            usize::from(u16::from_le_bytes([packet[head + 2 * k], packet[head + 2 * k + 1]]))
        };
        let font_dy = self.images[&font_id].rect.dy();
        // Harvey looks up the background before it reads any index.
        if bg && !self.images.contains_key(&le(47)) {
            return Err(DrawError::BadImage(le(47)));
        }
        // The kernel's budget: a span per glyph (and the background) plus
        // its visible pixels, counted up to the first bad index.
        let dst_rect = self.images[&dst_id].rect;
        let visible =
            |r: Rect| clipr.intersect(dst_rect).and_then(|c| c.intersect(r)).map_or(0, area);
        let ascent = i32::from(font.ascent);
        let mut meter = Meter::default();
        let mut q = p;
        let mut width = 0;
        for k in 0..ni {
            let Some(fc) = font.chars.get(index(k)) else { break };
            let (miny, maxy) = (i32::from(fc.miny), i32::from(fc.maxy));
            let x0 = q.x + i32::from(fc.left);
            let y0 = q.y - (ascent - miny);
            meter.charge(
                SPAN_UNITS
                    + visible(Rect::from_coords(
                        x0,
                        y0,
                        x0 + (fc.maxx - fc.minx),
                        y0 + (maxy - miny),
                    )),
            );
            q.x += i32::from(fc.width);
            width += i32::from(fc.width);
        }
        if bg {
            let top = p.y - ascent;
            meter.charge(
                SPAN_UNITS + visible(Rect::from_coords(p.x, top, p.x + width, top + font_dy)),
            );
        }
        if meter.units > MAX_MESSAGE_UNITS {
            return Err(DrawError::OverBudget);
        }
        let saved = std::mem::replace(&mut self.images.get_mut(&dst_id).expect("dst").clipr, clipr);
        let op = self.take_op();
        let mark = self.dirty.len();
        let mut result = Ok(());
        if bg {
            let bg_id = le(47);
            let q = Point::new(le(51) as i32, le(55) as i32);
            let min = Point::new(p.x, p.y - i32::from(font.ascent));
            let mut r = Rect::from_coords(min.x, min.y, min.x, min.y + font_dy);
            for k in 0..ni {
                match font.chars.get(index(k)) {
                    Some(fc) => r.max.x += i32::from(fc.width),
                    None => result = Err(DrawError::BadIndex),
                }
            }
            if result.is_ok() {
                result = self.memdraw(dst_id, r, bg_id, q, None, op);
            }
        }
        let mut q = p;
        for k in 0..ni {
            if result.is_err() {
                break;
            }
            let Some(&fc) = font.chars.get(index(k)) else {
                result = Err(DrawError::BadIndex);
                break;
            };
            match self.draw_char(dst_id, q, src_id, &mut sp, font_id, font.ascent, fc, op) {
                Ok(next) => q = next,
                Err(e) => result = Err(e),
            }
        }
        if let Some(image) = self.images.get_mut(&dst_id) {
            image.clipr = saved;
        }
        self.fold_dirty(mark);
        result
    }

    /// devdraw.c `drawchar` (887): the glyph cell through the font image.
    #[allow(clippy::too_many_arguments)]
    fn draw_char(
        &mut self,
        dst_id: u32,
        p: Point,
        src_id: u32,
        sp: &mut Point,
        font_id: u32,
        ascent: u8,
        fc: FontChar,
        op: u8,
    ) -> Result<Point, DrawError> {
        let (miny, maxy) = (i32::from(fc.miny), i32::from(fc.maxy));
        let min = Point::new(p.x + i32::from(fc.left), p.y - (i32::from(ascent) - miny));
        let r = Rect::from_coords(min.x, min.y, min.x + (fc.maxx - fc.minx), min.y + (maxy - miny));
        let sp1 = Point::new(sp.x + i32::from(fc.left), sp.y + miny);
        self.memdraw(dst_id, r, src_id, sp1, Some((font_id, Point::new(fc.minx, miny))), op)?;
        sp.x += i32::from(fc.width);
        Ok(Point::new(p.x + i32::from(fc.width), p.y))
    }

    /// The font cache `i` made of an image, if any.
    pub fn font(&self, id: u32) -> Option<&FontCache> {
        self.fonts.get(&id)
    }

    fn clip(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        fixed(packet, 22)?;
        let id = u32::from_le_bytes(packet[1..5].try_into().expect("4"));
        let repl = packet[5] != 0;
        let clipr = rect_at(packet, 6)?;
        let image = self.images.get_mut(&id).ok_or(DrawError::BadImage(id))?;
        image.repl = repl;
        image.clipr = clipr;
        Ok(())
    }

    fn origin(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        fixed(packet, 21)?;
        let le = |at: usize| i32::from_le_bytes(packet[at..at + 4].try_into().expect("4"));
        let id = u32::from_le_bytes(packet[1..5].try_into().expect("4"));
        let min = Point::new(le(5), le(9));
        let scr = Point::new(le(13), le(17));
        let image = self.images.get_mut(&id).ok_or(DrawError::BadImage(id))?;
        let dx = image.rect.dx();
        let dy = image.rect.dy();
        image.rect.min = min;
        image.rect.max = Point::new(min.x.saturating_add(dx), min.y.saturating_add(dy));
        image.origin = scr;
        Ok(())
    }
}

/// The largest semidiameter or thickness accepted: Harvey's `int` products
/// (ellipse.c `a*a`) overflow past 46340.
pub const MAX_SEMIAXIS: i32 = 0x7FFF;

/// A primitive's sink: each opaque-mask span is one `memdraw`.
struct Painter<'a> {
    server: &'a mut DevDrawServer,
    dst_id: u32,
    src_id: u32,
    err: Option<DrawError>,
}

impl memgeom::Sink for Painter<'_> {
    fn draw(&mut self, r: memgeom::Rect, sp: memgeom::Pt, op: u8) {
        if self.err.is_some() {
            return;
        }
        let r = Rect::from_coords(r.min.x, r.min.y, r.max.x, r.max.y);
        let sp = Point::new(sp.x, sp.y);
        if let Err(e) = self.server.memdraw(self.dst_id, r, self.src_id, sp, None, op) {
            self.err = Some(e);
        }
    }
}

/// devdraw.c `drawcoord` (1357): a 1-byte delta or a 3-byte absolute value.
fn drawcoord(data: &[u8], at: &mut usize, old: i32) -> Result<i32, DrawError> {
    let b = *data.get(*at).ok_or(DrawError::Truncated)?;
    *at += 1;
    let mut x = i32::from(b & 0x7F);
    if b & 0x80 != 0 {
        let Some(&[b1, b2]) = data.get(*at..*at + 2) else {
            return Err(DrawError::Truncated);
        };
        *at += 2;
        x |= i32::from(b1) << 7 | i32::from(b2) << 15;
        if x & 1 << 22 != 0 {
            x |= !0 << 23;
        }
    } else {
        if b & 0x40 != 0 {
            x |= !0 << 7;
        }
        x = x.wrapping_add(old);
    }
    Ok(x)
}

/// The n+1 points of a `p`/`P` message.
fn poly_points(data: &[u8]) -> Result<Vec<memgeom::Pt>, DrawError> {
    if data.len() < 31 {
        return Err(DrawError::Truncated);
    }
    let n = usize::from(u16::from_le_bytes([data[5], data[6]])) + 1;
    let (mut at, mut ox, mut oy) = (31usize, 0, 0);
    let mut points = Vec::with_capacity(n);
    for _ in 0..n {
        ox = drawcoord(data, &mut at, ox)?;
        oy = drawcoord(data, &mut at, oy)?;
        points.push(pt(ox, oy));
    }
    Ok(points)
}

/// The length of the `p`/`P` message at the front of `data`.
fn poly_len(data: &[u8]) -> Result<usize, DrawError> {
    if data.len() < 31 {
        return Err(DrawError::Truncated);
    }
    let n = usize::from(u16::from_le_bytes([data[5], data[6]])) + 1;
    let mut at = 31usize;
    for _ in 0..2 * n {
        drawcoord(data, &mut at, 0)?;
    }
    Ok(at)
}

/// devdraw.c `drawrectangle`: four words, unchecked.
fn raw_rect(packet: &[u8], at: usize) -> Rect {
    let le = |at: usize| i32::from_le_bytes(packet[at..at + 4].try_into().expect("4"));
    Rect::from_coords(le(at), le(at + 4), le(at + 8), le(at + 12))
}

fn fixed(packet: &[u8], len: usize) -> Result<(), DrawError> {
    if packet.len() == len { Ok(()) } else { Err(DrawError::Truncated) }
}

const DOUTS: u8 = 1;
const SOUTD: u8 = 2;
const DINS: u8 = 4;
const D: u8 = 5;
const DATOPS: u8 = 6;
const DOVERS: u8 = 7;
const SATOPD: u8 = 9;
const S: u8 = 10;
const SOVERD: u8 = 11;

/// What `drawclip` reads from one image.
#[derive(Clone, Copy)]
struct Geom {
    rect: Rect,
    clipr: Rect,
    repl: bool,
}

impl Geom {
    fn of(image: &DrawImage) -> Self {
        Self { rect: image.rect, clipr: image.clipr, repl: image.repl }
    }
}

/// libmemdraw `memopaque`, the mask of a draw naming none.
const OPAQUE_MASK: Geom = Geom {
    rect: Rect::from_coords(0, 0, 1, 1),
    clipr: Rect::from_coords(-0x3FF_FFFF, -0x3FF_FFFF, 0x3FF_FFFF, 0x3FF_FFFF),
    repl: true,
};

struct Clip {
    r: Rect,
    sp: Point,
    mp: Point,
}

/// `[min.x, min.y, max.x, max.y]` in i64.
type Span = [i64; 4];

fn span(r: Rect) -> Span {
    [r.min.x.into(), r.min.y.into(), r.max.x.into(), r.max.y.into()]
}

/// libdraw `rectclip`.
fn rectclip(a: &mut Span, b: Rect) -> bool {
    let b = span(b);
    if !(a[0] < b[2] && b[0] < a[2] && a[1] < b[3] && b[1] < a[3]) {
        return false;
    }
    *a = [a[0].max(b[0]), a[1].max(b[1]), a[2].min(b[2]), a[3].min(b[3])];
    true
}

/// libdraw `drawreplxy`.
fn replxy(min: i32, max: i32, x: i64) -> i64 {
    let (min, max) = (i64::from(min), i64::from(max));
    if max <= min { min } else { min + (x - min).rem_euclid(max - min) }
}

/// libmemdraw `drawclip` (draw.c:228-316).
fn drawclip(dst: Geom, r: Rect, src: Geom, p0: Point, mask: Geom, p1: Point) -> Option<Clip> {
    if r.is_empty() {
        return None;
    }
    let split = p0 != p1;
    let mut dr = span(r);
    if !rectclip(&mut dr, dst.rect) || !rectclip(&mut dr, dst.clipr) {
        return None;
    }
    let (ox, oy) = (dr[0] - i64::from(r.min.x), dr[1] - i64::from(r.min.y));
    let (p0x, p0y) = (i64::from(p0.x) + ox, i64::from(p0.y) + oy);
    let (mut p1x, mut p1y) = (i64::from(p1.x) + ox, i64::from(p1.y) + oy);
    let mut sr = [p0x, p0y, p0x + dr[2] - dr[0], p0y + dr[3] - dr[1]];
    if (!src.repl && !rectclip(&mut sr, src.rect)) || !rectclip(&mut sr, src.clipr) {
        return None;
    }
    if split {
        p1x += sr[0] - p0x;
        p1y += sr[1] - p0y;
        let omr = [p1x, p1y, p1x + sr[2] - sr[0], p1y + sr[3] - sr[1]];
        let mut mr = omr;
        if (!mask.repl && !rectclip(&mut mr, mask.rect)) || !rectclip(&mut mr, mask.clipr) {
            return None;
        }
        for k in 0..4 {
            sr[k] += mr[k] - omr[k];
        }
        (p1x, p1y) = (mr[0], mr[1]);
    } else {
        if (!mask.repl && !rectclip(&mut sr, mask.rect)) || !rectclip(&mut sr, mask.clipr) {
            return None;
        }
        (p1x, p1y) = (sr[0], sr[1]);
    }
    let (dx, dy) = (dr[0] - p0x, dr[1] - p0y);
    let (mut sx, mut sy) = (sr[0], sr[1]);
    if src.repl {
        sx = replxy(src.rect.min.x, src.rect.max.x, sx);
        sy = replxy(src.rect.min.y, src.rect.max.y, sy);
    }
    let mx = replxy(mask.rect.min.x, mask.rect.max.x, p1x);
    let my = replxy(mask.rect.min.y, mask.rect.max.y, p1y);
    let i = |v: i64| i32::try_from(v).ok();
    let r = Rect::from_coords(i(sr[0] + dx)?, i(sr[1] + dy)?, i(sr[2] + dx)?, i(sr[3] + dy)?);
    (!r.is_empty()).then_some(())?;
    Some(Clip { r, sp: Point::new(i(sx)?, i(sy)?), mp: Point::new(i(mx)?, i(my)?) })
}

fn wrap_x(image: &DrawImage, start: i32, off: i64) -> i64 {
    let v = i64::from(start) + off;
    if image.repl { replxy(image.rect.min.x, image.rect.max.x, v) } else { v }
}

fn wrap_y(image: &DrawImage, start: i32, off: i64) -> i64 {
    let v = i64::from(start) + off;
    if image.repl { replxy(image.rect.min.y, image.rect.max.y, v) } else { v }
}

/// The pixel of a 1×1 replicated image (`Simplesrc`/`Simplemask`).
fn simple(image: &DrawImage) -> Option<[u8; 4]> {
    (image.repl && image.rect.dx() == 1 && image.rect.dy() == 1)
        .then(|| image.rgba(image.rect.min.x, image.rect.min.y))
}

/// A pixel as memdraw's readers see it: missing colour reads 0, and a grey
/// destination reads colour through RGB2K.
fn read(image: &DrawImage, x: i64, y: i64, grey: bool) -> [u32; 4] {
    let (Ok(x), Ok(y)) = (i32::try_from(x), i32::try_from(y)) else { return [0; 4] };
    if !image.contains(x, y) {
        return [0; 4];
    }
    let [mut r, mut g, mut b, a] = image.rgba(x, y);
    if !has(image.chan, CRED) && !has(image.chan, CGREY) && !has(image.chan, CMAP) {
        (r, g, b) = (0, 0, 0);
    }
    if grey {
        let k = rgb2k(r, g, b);
        (r, g, b) = (k, k, k);
    }
    [r, g, b, a].map(u32::from)
}

/// draw.c `MUL`.
fn mul(a: u32, b: u32) -> u32 {
    let t = a * b + 128;
    (t + (t >> 8)) >> 8
}

/// draw.c `MUL2`.
fn mul2(u: u32, v: u32, x: u32, y: u32) -> u32 {
    let t = u * v + x * y + 128;
    (t + (t >> 8)) >> 8
}

/// One pixel of memdraw's byte-path calculators (draw.c:810-1049) on
/// premultiplied r,g,b,a; results wrap as memdraw's `uchar` stores do.
fn composite(op: u8, s: [u32; 4], m: u32, d: [u32; 4]) -> [u32; 4] {
    let (sa, da) = (s[3], d[3]);
    let out = match op {
        0 => [0; 4],
        D => d,
        DOUTS | DINS => {
            let fd = mul(sa, m);
            let fd = if op == DOUTS { 255 - fd } else { fd };
            d.map(|c| mul(fd, c))
        }
        SOUTD | 8 | S => {
            let fs = match op {
                S => m,
                SOUTD => mul(m, 255 - da),
                _ => mul(m, da),
            };
            s.map(|c| mul(fs, c))
        }
        SOVERD => {
            let fd = 255 - mul(sa, m);
            std::array::from_fn(|i| mul2(m, s[i], fd, d[i]))
        }
        _ => {
            let fs = if op == SATOPD { mul(m, da) } else { mul(m, 255 - da) };
            let fd = match op {
                DOVERS => 255,
                DATOPS => mul(sa, m),
                _ => 255 - mul(sa, m),
            };
            std::array::from_fn(|i| mul2(fs, s[i], fd, d[i]))
        }
    };
    out.map(|c| c & 0xFF)
}

fn rect_at(packet: &[u8], offset: usize) -> Result<Rect, DrawError> {
    if offset + 16 > packet.len() {
        return Err(DrawError::Truncated);
    }
    let le = |at: usize| i32::from_le_bytes(packet[at..at + 4].try_into().expect("4"));
    let (min_x, min_y, max_x, max_y) =
        (le(offset), le(offset + 4), le(offset + 8), le(offset + 12));
    if max_x < min_x || max_y < min_y {
        return Err(DrawError::BadRect);
    }
    Ok(Rect::from_coords(min_x, min_y, max_x, max_y))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RED: [u8; 4] = [0xFF, 0x00, 0x00, 0xFF];
    const BLUE: [u8; 4] = [0x00, 0x00, 0xFF, 0xFF];

    fn alloc(server: &mut DevDrawServer, id: u32, w: i32, h: i32, chan: u32, color: u32) {
        let mut p = vec![0u8; 51];
        p[0] = b'b';
        p[1..5].copy_from_slice(&id.to_le_bytes());
        p[10..14].copy_from_slice(&chan.to_le_bytes());
        for (i, v) in [0, 0, w, h, 0, 0, w, h].iter().enumerate() {
            p[15 + 4 * i..19 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        p[47..51].copy_from_slice(&color.to_le_bytes());
        server.apply(&p).unwrap();
    }

    fn load(id: u32, r: Rect, data: &[u8]) -> Vec<u8> {
        let mut p = vec![b'y'];
        p.extend_from_slice(&id.to_le_bytes());
        for v in [r.min.x, r.min.y, r.max.x, r.max.y] {
            p.extend_from_slice(&v.to_le_bytes());
        }
        p.extend_from_slice(data);
        p
    }

    fn draw(dst: u32, src: u32, mask: u32, r: Rect, sp: Point, mp: Point) -> Vec<u8> {
        let mut d = vec![b'd'];
        for v in [dst, src, mask] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        for v in [r.min.x, r.min.y, r.max.x, r.max.y, sp.x, sp.y, mp.x, mp.y] {
            d.extend_from_slice(&v.to_le_bytes());
        }
        d
    }

    #[test]
    fn channel_codes_match_draw_h() {
        assert_eq!(RGBA32, 0x0818_2848);
        assert_eq!(ARGB32, 0x4808_1828);
        assert_eq!(XRGB32, 0x6808_1828);
        assert_eq!(ABGR32, 0x4828_1808);
        assert_eq!(RGB24, 0x0008_1828);
        assert_eq!((GREY1, GREY8, CMAP8), (0x31, 0x38, 0x58));
        assert_eq!(chan_to_str(RGBA32).as_deref(), Some("r8g8b8a8"));
        assert_eq!(chan_to_str(XRGB32).as_deref(), Some("x8r8g8b8"));
        for retired in [0x4444, 0x0444, 0x0008, 0] {
            assert_eq!(valid_chan(retired), None, "{retired:#x}");
        }
    }

    #[test]
    fn alloc_fills_rgba_and_reports_dirty_pixels() {
        let mut server = DevDrawServer::new();
        alloc(&mut server, 1, 2, 2, RGBA32, 0x11223344);
        let image = server.image(1).unwrap();
        assert_eq!(image.chan_name(), "r8g8b8a8");
        assert_eq!(&image.pixels, &[0x11, 0x22, 0x33, 0x44].repeat(4));
        alloc(&mut server, 2, 1, 1, XRGB32, 0x11223344);
        assert_eq!(&server.image(2).unwrap().pixels, &[0x11, 0x22, 0x33, 0xFF]);
    }

    #[test]
    fn load_decodes_plan9_memory_order_so_red_stays_red() {
        let mut server = DevDrawServer::new();
        let r = Rect::from_coords(0, 0, 2, 1);
        let cases: [(u32, &[u8]); 5] = [
            (RGBA32, &[0xFF, 0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x00, 0x00]),
            (ARGB32, &[0x00, 0x00, 0xFF, 0xFF, 0xFF, 0x00, 0x00, 0xFF]),
            (ABGR32, &[0xFF, 0x00, 0x00, 0xFF, 0x00, 0x00, 0xFF, 0xFF]),
            (XRGB32, &[0x00, 0x00, 0xFF, 0x00, 0xFF, 0x00, 0x00, 0x00]),
            (RGB24, &[0x00, 0x00, 0xFF, 0xFF, 0x00, 0x00]),
        ];
        for (n, (chan, bytes)) in cases.iter().enumerate() {
            let id = 10 + n as u32;
            alloc(&mut server, id, 2, 1, *chan, 0);
            server.apply(&load(id, r, bytes)).unwrap();
            let pixels = &server.image(id).unwrap().pixels;
            assert_eq!(&pixels[..4], &RED, "{:?}", chan_to_str(*chan));
            assert_eq!(&pixels[4..], &BLUE, "{:?}", chan_to_str(*chan));
        }
        alloc(&mut server, 1, 8, 1, GREY1, 0);
        server.apply(&load(1, Rect::from_coords(0, 0, 8, 1), &[0b1000_0000])).unwrap();
        assert_eq!(&server.image(1).unwrap().pixels[..8], &[0xFF, 0xFF, 0xFF, 0xFF, 0, 0, 0, 0xFF]);
        assert_eq!(server.take_dirty().len(), 6);
    }

    #[test]
    fn draw_honours_clip_and_samples_the_mask_at_mp() {
        let mut server = DevDrawServer::new();
        alloc(&mut server, 1, 2, 1, RGBA32, 0x0000_FFFF);
        alloc(&mut server, 2, 2, 1, RGBA32, 0x00FF_00FF);
        alloc(&mut server, 3, 4, 1, GREY8, 0);
        server.apply(&load(3, Rect::from_coords(0, 0, 4, 1), &[0, 0, 0xFF, 0xFF])).unwrap();
        let full = Rect::from_coords(0, 0, 2, 1);
        let zero = Point::new(0, 0);
        let d = draw(2, 1, 0, full, zero, zero);
        assert_eq!(d.len(), 45);
        server.apply(&d).unwrap();
        assert_eq!(&server.image(2).unwrap().pixels[..4], &BLUE);

        alloc(&mut server, 2, 2, 1, RGBA32, 0x00FF_00FF);
        server.apply(&draw(2, 1, 3, full, zero, zero)).unwrap();
        assert_eq!(&server.image(2).unwrap().pixels[..4], &[0, 0xFF, 0, 0xFF], "mask 0 at sp");
        server.apply(&draw(2, 1, 3, full, zero, Point::new(2, 0))).unwrap();
        assert_eq!(&server.image(2).unwrap().pixels[..4], &BLUE, "mask opaque at mp");

        let mut c = vec![0u8; 22];
        c[0] = b'c';
        c[1..5].copy_from_slice(&2u32.to_le_bytes());
        c[14..18].copy_from_slice(&1i32.to_le_bytes());
        c[18..22].copy_from_slice(&1i32.to_le_bytes());
        alloc(&mut server, 2, 2, 1, RGBA32, 0x00FF_00FF);
        server.apply(&c).unwrap();
        server.apply(&draw(2, 1, 0, full, zero, zero)).unwrap();
        assert_eq!(&server.image(2).unwrap().pixels[..4], &BLUE);
        assert_eq!(&server.image(2).unwrap().pixels[4..8], &[0, 0xFF, 0, 0xFF]);
    }

    #[test]
    fn d_is_45_bytes_and_d_upper_is_the_2_byte_debug_toggle() {
        let mut server = DevDrawServer::new();
        alloc(&mut server, 1, 1, 1, RGBA32, 0xFF00_00FF);
        let one = Rect::from_coords(0, 0, 1, 1);
        let mut stream = draw(1, 1, 0, one, Point::new(0, 0), Point::new(0, 0));
        stream.extend_from_slice(&[b'D', 1, b'v']);
        server.apply_stream(&stream).unwrap();
        assert_eq!(server.apply(&stream[..37]), Err(DrawError::Truncated));
        assert_eq!(server.apply_stream(&stream[..37]), Err(DrawError::Truncated));
    }

    /// Harvey devdraw.c 1848-1923: `p`/`P` length is the header plus the
    /// `drawcoord` bytes, so a stream can mix them with fixed messages.
    #[test]
    fn primitive_and_font_messages_frame_in_one_stream() {
        let mut server = DevDrawServer::new();
        alloc(&mut server, 1, 32, 32, RGBA32, 0x0000_00FF);
        alloc(&mut server, 2, 1, 1, RGBA32, 0xFF00_00FF);
        alloc(&mut server, 3, 8, 8, GREY8, 0);
        let mut stream = Vec::new();
        let words = |op: u8, w: &[i32]| -> Vec<u8> {
            let mut a = vec![op];
            for v in w {
                a.extend_from_slice(&v.to_le_bytes());
            }
            a
        };
        stream.extend(words(b'L', &[1, 1, 1, 30, 20, 1, 0, 1, 2, 0, 0]));
        // P with n=2: (2,2) as 1-byte deltas, (300,2) as a 3-byte value, (2,20).
        let mut p = words(b'P', &[1]);
        p.extend_from_slice(&2u16.to_le_bytes());
        p.extend(words(0, &[-1, 0, 0, 2, 0, 0])[1..].iter());
        p.extend_from_slice(&[
            2,
            2,
            0x80 | (300 & 0x7F) as u8,
            (300 >> 7) as u8,
            0,
            0,
            0x80 | 2,
            0,
            0,
            18,
        ]);
        stream.extend(&p);
        stream.extend(words(b'E', &[1, 2, 16, 16, 5, 3, 0, 0, 0, 0, 0]));
        let mut i = words(b'i', &[3, 1]);
        i.push(4);
        stream.extend(i);
        let mut l = words(b'l', &[3, 3]);
        l.extend_from_slice(&0u16.to_le_bytes());
        l.extend(words(0, &[0, 0, 2, 2, 0, 0])[1..].iter());
        l.extend_from_slice(&[0, 2]);
        stream.extend(l);
        let mut s = words(b's', &[1, 2, 3, 4, 8, 0, 0, 32, 32, 0, 0]);
        s.extend_from_slice(&1u16.to_le_bytes());
        s.extend_from_slice(&0u16.to_le_bytes());
        let mut x = s.clone();
        x[0] = b'x';
        x.splice(47..47, words(0, &[2, 0, 0])[1..].iter().copied());
        stream.extend(s);
        stream.extend(x);
        stream.push(b'v');
        assert_eq!(server.packet_len(&p), Ok(p.len()));
        server.apply_stream(&stream).unwrap();
        assert_eq!(&server.image(1).unwrap().pixels[4 * (32 + 1)..][..4], &RED, "L from (1,1)");
        assert_eq!(server.font(3).unwrap().chars[0].width, 2);
        assert_eq!(server.apply_stream(&p[..p.len() - 1]), Err(DrawError::Truncated));
    }

    #[test]
    fn origin_moves_the_logical_rectangle_without_realloc() {
        let mut server = DevDrawServer::new();
        alloc(&mut server, 1, 2, 2, RGBA32, 0x11223344);
        let mut p = vec![0u8; 21];
        p[0] = b'o';
        p[1..5].copy_from_slice(&1u32.to_le_bytes());
        p[5..9].copy_from_slice(&10i32.to_le_bytes());
        p[9..13].copy_from_slice(&20i32.to_le_bytes());
        p[13..17].copy_from_slice(&30i32.to_le_bytes());
        p[17..21].copy_from_slice(&40i32.to_le_bytes());
        server.apply(&p).unwrap();
        let image = server.image(1).unwrap();
        assert_eq!(image.rect, Rect::from_coords(10, 20, 12, 22));
        assert_eq!(image.origin, Point::new(30, 40));
        assert_eq!(image.pixels.len(), 16);
    }

    #[test]
    fn bad_ids_and_unsupported_ops_are_refused() {
        let mut server = DevDrawServer::new();
        assert_eq!(server.apply(b"v"), Ok(()));
        assert_eq!(server.apply(b"q"), Err(DrawError::Unsupported(b'q')));
        assert_eq!(server.apply(&[b'f', 1, 0, 0, 0]), Err(DrawError::BadImage(1)));
        assert_eq!(server.apply(b"b"), Err(DrawError::Truncated));

        let mut b = vec![0u8; 51];
        b[0] = b'b';
        b[1..5].copy_from_slice(&2u32.to_le_bytes());
        b[10..14].copy_from_slice(&RGBA32.to_le_bytes());
        b[23..27].copy_from_slice(&100_000i32.to_le_bytes()); // width > 16384
        b[27..31].copy_from_slice(&100_000i32.to_le_bytes());
        assert_eq!(server.apply(&b), Err(DrawError::BadRect));
        b[10..14].copy_from_slice(&0x4444u32.to_le_bytes());
        assert_eq!(server.apply(&b), Err(DrawError::BadFormat), "retired shorthand");
    }

    fn alloc_repl(
        server: &mut DevDrawServer,
        id: u32,
        r: Rect,
        chan: u32,
        clipr: Rect,
        color: u32,
    ) {
        let mut p = vec![0u8; 51];
        p[0] = b'b';
        p[1..5].copy_from_slice(&id.to_le_bytes());
        p[10..14].copy_from_slice(&chan.to_le_bytes());
        p[14] = 1;
        for (i, v) in
            [r.min.x, r.min.y, r.max.x, r.max.y, clipr.min.x, clipr.min.y, clipr.max.x, clipr.max.y]
                .iter()
                .enumerate()
        {
            p[15 + 4 * i..19 + 4 * i].copy_from_slice(&v.to_le_bytes());
        }
        p[47..51].copy_from_slice(&color.to_le_bytes());
        server.apply(&p).unwrap();
    }

    const BIG: Rect = Rect::from_coords(-0x3FFF_FFFF, -0x3FFF_FFFF, 0x3FFF_FFFF, 0x3FFF_FFFF);

    #[test]
    fn replicated_source_tiles_and_source_clipr_clips() {
        let mut server = DevDrawServer::new();
        let tile = Rect::from_coords(0, 0, 2, 2);
        alloc_repl(&mut server, 1, tile, RGBA32, BIG, 0);
        let px: Vec<u8> =
            [0x11u8, 0x22, 0x33, 0x44].iter().flat_map(|&v| [0xFF, v, v, v]).collect();
        server.apply(&load(1, tile, &px)).unwrap();
        alloc(&mut server, 2, 5, 3, RGBA32, 0x0000_00FF);
        server
            .apply(&draw(
                2,
                1,
                0,
                Rect::from_coords(1, 1, 5, 3),
                Point::new(0, 0),
                Point::new(0, 0),
            ))
            .unwrap();
        let at = |s: &DevDrawServer, x: i32, y: i32| s.image(2).unwrap().rgba(x, y)[0];
        assert_eq!(
            [at(&server, 1, 1), at(&server, 2, 1), at(&server, 3, 2), at(&server, 4, 2)],
            [0x11, 0x22, 0x33, 0x44]
        );
        assert_eq!(at(&server, 0, 0), 0);

        alloc_repl(
            &mut server,
            3,
            Rect::from_coords(0, 0, 1, 1),
            RGBA32,
            Rect::from_coords(0, 0, 2, 2),
            0x00FF_00FF,
        );
        alloc(&mut server, 2, 4, 4, RGBA32, 0x0000_00FF);
        server
            .apply(&draw(
                2,
                3,
                0,
                Rect::from_coords(0, 0, 4, 4),
                Point::new(0, 0),
                Point::new(0, 0),
            ))
            .unwrap();
        assert_eq!(server.image(2).unwrap().rgba(1, 1), [0, 0xFF, 0, 0xFF]);
        assert_eq!(server.image(2).unwrap().rgba(2, 2), [0, 0, 0, 0xFF], "outside src clipr");
    }

    #[test]
    fn twelve_ops_premultiplied_match_the_kernel_goldens() {
        // port/tests/devdraw_memdraw.rs OPS_FULL / OPS_HALF.
        let full: [u32; 12] = [
            0,
            0x1020_4060,
            0x180C_0020,
            0x282C_407F,
            0x1020_4060,
            0x2040_80C0,
            0x282C_4080,
            0x384C_80E0,
            0x4824_0060,
            0x5844_40C0,
            0x6030_0080,
            0x7050_40E0,
        ];
        let half: [u32; 12] = [
            0,
            0x1830_6090,
            0x0C06_0010,
            0x2436_60A0,
            0x0810_2030,
            0x2040_80C0,
            0x1416_2040,
            0x2C46_80D0,
            0x2412_0030,
            0x3C42_60C0,
            0x3018_0040,
            0x4848_60D0,
        ];
        let one = Rect::from_coords(0, 0, 1, 1);
        for (m, table) in [(0xFFu32, full), (0x80, half)] {
            for op in 0..12u8 {
                let mut server = DevDrawServer::new();
                alloc(&mut server, 1, 1, 1, RGBA32, 0x6030_0080);
                alloc(&mut server, 2, 1, 1, RGBA32, 0x2040_80C0);
                alloc_repl(&mut server, 3, one, GREY8, BIG, (m * 0x0101_0100) | 0xFF);
                server.apply(&[b'O', op]).unwrap();
                server.apply(&draw(2, 1, 3, one, Point::new(0, 0), Point::new(0, 0))).unwrap();
                let got = u32::from_be_bytes(server.image(2).unwrap().rgba(0, 0));
                assert_eq!(got, table[op as usize], "op {op} m {m:#x}");
            }
        }
    }

    #[test]
    fn straight_alpha_wraps_and_transparent_simple_source_is_a_noop() {
        let mut server = DevDrawServer::new();
        let row = Rect::from_coords(0, 0, 2, 1);
        alloc(&mut server, 1, 2, 1, RGBA32, 0xFF00_0080);
        alloc(&mut server, 2, 2, 1, RGBA32, 0xFFFF_FFFF);
        server.apply(&draw(2, 1, 0, row, Point::new(0, 0), Point::new(0, 0))).unwrap();
        assert_eq!(server.image(2).unwrap().rgba(0, 0), [0x7E, 0x7F, 0x7F, 0xFF]);

        alloc_repl(&mut server, 3, Rect::from_coords(0, 0, 1, 1), RGBA32, BIG, 0xFF00_0000);
        alloc(&mut server, 2, 2, 1, RGBA32, 0x2040_80C0);
        server.apply(&draw(2, 3, 0, row, Point::new(0, 0), Point::new(0, 0))).unwrap();
        assert_eq!(server.image(2).unwrap().rgba(0, 0), [0x20, 0x40, 0x80, 0xC0]);
        server.apply(&[b'O', 0]).unwrap();
        server
            .apply(&draw(
                2,
                3,
                0,
                Rect::from_coords(9, 9, 10, 10),
                Point::new(0, 0),
                Point::new(0, 0),
            ))
            .unwrap();
        server.apply(&draw(2, 1, 0, row, Point::new(0, 0), Point::new(0, 0))).unwrap();
        assert_ne!(
            server.image(2).unwrap().rgba(0, 0),
            [0, 0, 0, 0],
            "op reset after a clipped draw"
        );
    }

    struct Recorder {
        frames: usize,
        last: Vec<Rect>,
        width: u32,
    }

    impl FramePresenter for Recorder {
        fn present_dirty_rects(
            &mut self,
            screen_rgba: &[u8],
            screen_width: u32,
            screen_height: u32,
            dirty_rects: &[Rect],
        ) {
            assert_eq!(screen_rgba.len(), (screen_width * screen_height * 4) as usize);
            self.frames += 1;
            self.width = screen_width;
            self.last = dirty_rects.to_vec();
        }
    }

    #[test]
    fn flush_hands_only_dirty_rects_to_the_presenter() {
        let mut server = DevDrawServer::new();
        alloc(&mut server, 1, 4, 3, RGBA32, 0x11223344);
        let mut rec = Recorder { frames: 0, last: Vec::new(), width: 0 };
        server.present_to(&mut rec, 1).unwrap();
        assert_eq!(rec.frames, 0, "allocation dirties no pixels");

        server.apply(&load(1, Rect::from_coords(1, 1, 2, 2), &[0; 4])).unwrap();
        server.present_to(&mut rec, 1).unwrap();
        assert_eq!(rec.frames, 1);
        assert_eq!(rec.width, 4);
        assert_eq!(rec.last, vec![Rect::from_coords(1, 1, 2, 2)]);
        assert!(server.take_dirty().is_empty());
    }
}
