//! A pure-safe server-side `/dev/draw` opcode interpreter.
//!
//! The supported subset is the one `r9-draw`, `rio` and `acme` use for
//! image allocation, pixel loads, copies, clipping and flushing.  Font and
//! ellipse opcodes are refused rather than silently mis-rendered.
//!
//! Channels are Plan 9 descriptors and `y` payloads use Plan 9 memory
//! order, the same as the kernel's `devdraw`: the pixel word packs the
//! first-named channel highest and is stored little-endian, so
//! `r8g8b8a8` arrives as A,B,G,R.  Every image is held as straight
//! R,G,B,A bytes after decoding.

#![forbid(unsafe_code)]

use std::collections::HashMap;

use crate::Point;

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

    /// Mask coverage: the alpha channel, else the grey value (draw(2)).
    fn coverage(&self, x: i32, y: i32) -> u8 {
        let [r, g, b, a] = self.rgba(x, y);
        if has(self.chan, CALPHA) { a } else { rgb2k(r, g, b) }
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
        Self { images: HashMap::new(), next_id: 1, dirty: Vec::new(), porter_duff: 11 }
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
                }
                Ok(())
            }
            b'v' => fixed(packet, 1),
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

    /// `d dstid[4] srcid[4] maskid[4] R[16] sp[8] mp[8]`.
    fn draw(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        fixed(packet, 45)?;
        let le = |at: usize| u32::from_le_bytes(packet[at..at + 4].try_into().expect("4"));
        let (dst_id, src_id, mask_id) = (le(1), le(5), le(9));
        let r = rect_at(packet, 13)?;
        let sp = Point::new(le(29) as i32, le(33) as i32);
        let mp = Point::new(le(37) as i32, le(41) as i32);

        let src = self.images.get(&src_id).ok_or(DrawError::BadImage(src_id))?.clone();
        let mask = if mask_id == 0 {
            None
        } else {
            Some(self.images.get(&mask_id).ok_or(DrawError::BadImage(mask_id))?.clone())
        };
        let dst = self.images.get_mut(&dst_id).ok_or(DrawError::BadImage(dst_id))?;
        let Some(area) = dst.clipr.intersect(dst.rect).and_then(|clip| clip.intersect(r)) else {
            return Ok(());
        };
        for y in area.min.y..area.max.y {
            for x in area.min.x..area.max.x {
                let coverage = match &mask {
                    Some(mask) => {
                        let (mx, my) =
                            (sample(mask, mp.x, x, r.min.x), sample_y(mask, mp.y, y, r.min.y));
                        if !mask.contains(mx, my) {
                            continue;
                        }
                        mask.coverage(mx, my)
                    }
                    None => 0xFF,
                };
                if coverage == 0 {
                    continue;
                }
                let (sx, sy) = (sample(&src, sp.x, x, r.min.x), sample_y(&src, sp.y, y, r.min.y));
                if !src.contains(sx, sy) {
                    continue;
                }
                let s = src.rgba(sx, sy);
                let idx = dst.index(x, y);
                let d: [u8; 4] = dst.pixels[idx..idx + 4].try_into().expect("4");
                let out = match self.porter_duff {
                    0 => [0, 0, 0, 0],
                    10 => s,
                    _ => {
                        let sa = u32::from(s[3]) * u32::from(coverage) / 255;
                        let inv = 255 - sa;
                        let mix =
                            |s: u8, d: u8| ((u32::from(s) * sa + u32::from(d) * inv) / 255) as u8;
                        let a = (sa + u32::from(d[3]) * inv / 255) as u8;
                        [mix(s[0], d[0]), mix(s[1], d[1]), mix(s[2], d[2]), a]
                    }
                };
                let stored = decode(dst.chan, encode(dst.chan, out));
                dst.pixels[idx..idx + 4].copy_from_slice(&stored);
            }
        }
        self.porter_duff = 11;
        self.dirty.push(area);
        Ok(())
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

fn fixed(packet: &[u8], len: usize) -> Result<(), DrawError> {
    if packet.len() == len { Ok(()) } else { Err(DrawError::Truncated) }
}

fn sample(image: &DrawImage, p0: i32, x: i32, r_min_x: i32) -> i32 {
    if image.repl { image.rect.min.x } else { p0.saturating_add(x.saturating_sub(r_min_x)) }
}

fn sample_y(image: &DrawImage, p0: i32, y: i32, r_min_y: i32) -> i32 {
    if image.repl { image.rect.min.y } else { p0.saturating_add(y.saturating_sub(r_min_y)) }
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
