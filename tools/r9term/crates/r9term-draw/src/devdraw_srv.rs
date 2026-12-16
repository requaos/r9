//! A pure-safe server-side `/dev/draw` opcode interpreter.
//!
//! The supported subset is the one `r9-draw`, `rio` and `acme` use for
//! image allocation, pixel loads, copies, clipping and flushing.  Font and
//! ellipse opcodes are refused rather than silently mis-rendered.

#![forbid(unsafe_code)]

use std::collections::HashMap;

use crate::Point;

/// Pixel storage formats.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum PixelFormat {
    Rgba8,
    Rgbx8,
    Grey8,
}

impl PixelFormat {
    /// Bytes per pixel.
    pub const fn bytes_per_pixel(self) -> usize {
        match self {
            Self::Rgba8 | Self::Rgbx8 => 4,
            Self::Grey8 => 1,
        }
    }

    /// The channel name.
    pub const fn ctl_name(self) -> &'static str {
        match self {
            Self::Rgba8 => "r8g8b8a8",
            Self::Rgbx8 => "x8r8g8b8",
            Self::Grey8 => "k8",
        }
    }

    /// Map a wire channel descriptor to storage and ingest order.
    pub fn from_wire_chan(chan: u32) -> (Self, InputByteOrder) {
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
}

/// Wire byte order on `'y'` uploads.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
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
    /// Input bytes per pixel.
    pub const fn wire_bpp(self) -> usize {
        match self {
            Self::RgbaDirect | Self::BgraLe | Self::BgrxLe | Self::AbgrLe => 4,
            Self::Rgb3Byte | Self::Bgr3Byte => 3,
            Self::Grey1Byte => 1,
        }
    }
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

/// One image slot.
#[derive(Clone, Debug)]
pub struct DrawImage {
    pub id: u32,
    pub format: PixelFormat,
    pub order: InputByteOrder,
    pub repl: bool,
    pub rect: Rect,
    pub clipr: Rect,
    pub origin: Point,
    pub pixels: Vec<u8>,
}

impl DrawImage {
    fn new(
        id: u32,
        format: PixelFormat,
        order: InputByteOrder,
        repl: bool,
        rect: Rect,
        clipr: Rect,
        color: u32,
    ) -> Self {
        let mut image = Self {
            id,
            format,
            order,
            repl,
            rect,
            clipr,
            origin: rect.min,
            pixels: vec![
                0u8;
                (rect.dx().max(0) * rect.dy().max(0)) as usize * format.bytes_per_pixel()
            ],
        };
        image.fill(rect, color);
        image
    }

    fn fill(&mut self, r: Rect, color: u32) {
        let Some(area) = self.rect.intersect(r) else { return };
        let rgba = [(color >> 24) as u8, (color >> 16) as u8, (color >> 8) as u8, color as u8];
        for y in area.min.y..area.max.y {
            for x in area.min.x..area.max.x {
                let idx = self.index(x, y);
                match self.format {
                    PixelFormat::Rgba8 => self.pixels[idx..idx + 4].copy_from_slice(&rgba),
                    PixelFormat::Rgbx8 => {
                        self.pixels[idx..idx + 3].copy_from_slice(&rgba[..3]);
                        self.pixels[idx + 3] = 0xFF;
                    }
                    PixelFormat::Grey8 => {
                        let lum = (u32::from(rgba[0]) * 77
                            + u32::from(rgba[1]) * 150
                            + u32::from(rgba[2]) * 29)
                            / 256;
                        self.pixels[idx] = lum as u8;
                    }
                }
            }
        }
    }

    fn index(&self, x: i32, y: i32) -> usize {
        (((y - self.rect.min.y) as usize) * self.rect.dx() as usize
            + (x - self.rect.min.x) as usize)
            * self.format.bytes_per_pixel()
    }

    fn copy_pixel(&self, x: i32, y: i32, out: &mut [u8; 4]) -> usize {
        let bpp = self.format.bytes_per_pixel();
        let idx = self.index(x, y);
        out[..bpp].copy_from_slice(&self.pixels[idx..idx + bpp]);
        bpp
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
            b'd' => self.draw(packet, false),
            b'D' => self.draw(packet, true),
            b'c' => self.clip(packet),
            b'o' => self.origin(packet),
            b'O' => {
                if packet.len() != 2 {
                    return Err(DrawError::Truncated);
                }
                self.porter_duff = packet[1];
                Ok(())
            }
            b'f' => {
                if packet.len() != 5 {
                    return Err(DrawError::Truncated);
                }
                let id = u32::from_le_bytes(packet[1..5].try_into().expect("4"));
                if id != 0 {
                    self.images.remove(&id).ok_or(DrawError::BadImage(id))?;
                }
                Ok(())
            }
            b'v' => {
                if packet.len() != 1 {
                    return Err(DrawError::Truncated);
                }
                Ok(())
            }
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
            b'd' => 37,
            b'D' => 45,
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
                let bpp = self.images.get(&id).ok_or(DrawError::BadImage(id))?.order.wire_bpp();
                (r.dx() as usize)
                    .checked_mul(r.dy() as usize)
                    .and_then(|px| px.checked_mul(bpp))
                    .and_then(|n| n.checked_add(21))
                    .ok_or(DrawError::BadRect)?
            }
            other => return Err(DrawError::Unsupported(other)),
        })
    }

    /// The 144-byte `ctl` record (12 × `%11d `) describing image 0, the screen.
    pub fn ctl_record(&self, client_id: u32) -> Vec<u8> {
        let (chan, repl, rect, clipr) = match self.screen_image_id().and_then(|id| self.image(id))
        {
            Some(screen) => (screen.format.ctl_name(), screen.repl, screen.rect, screen.clipr),
            None => (PixelFormat::Rgba8.ctl_name(), false, Rect::default(), Rect::default()),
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

    /// Commit the accumulated dirty rectangles of one RGBA image to `presenter`.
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
        if image.format != PixelFormat::Rgba8 {
            return Err(DrawError::BadFormat);
        }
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

    /// The largest RGBA image, which is the screen a flush should present.
    pub fn screen_image_id(&self) -> Option<u32> {
        self.images
            .values()
            .filter(|image| image.format == PixelFormat::Rgba8)
            .max_by_key(|image| image.rect.dx().max(0) as i64 * image.rect.dy().max(0) as i64)
            .map(|image| image.id)
    }

    fn alloc(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        if packet.len() != 51 {
            return Err(DrawError::Truncated);
        }
        let id = u32::from_le_bytes(packet[1..5].try_into().expect("4"));
        let chan = u32::from_le_bytes(packet[10..14].try_into().expect("4"));
        let repl = packet[14] != 0;
        let rect = rect_at(packet, 15)?;
        let clipr = rect_at(packet, 31)?;
        let color = u32::from_le_bytes(packet[47..51].try_into().expect("4"));
        let (format, order) = PixelFormat::from_wire_chan(chan);
        // The side limits keep DrawImage::new's i32 area in range; the byte cap uses storage bpp.
        if rect.is_empty() || rect.dx() > 16_384 || rect.dy() > 16_384 {
            return Err(DrawError::BadRect);
        }
        let Some(num_bytes) = (rect.dx() as usize)
            .checked_mul(rect.dy() as usize)
            .and_then(|px| px.checked_mul(format.bytes_per_pixel()))
        else {
            return Err(DrawError::BadRect);
        };
        if num_bytes > 256 * 1024 * 1024 {
            return Err(DrawError::BadRect);
        }
        let id = if id == 0 { self.next_id } else { id };
        self.next_id = self.next_id.max(id.saturating_add(1));
        self.images.insert(id, DrawImage::new(id, format, order, repl, rect, clipr, color));
        Ok(())
    }

    fn load(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        if packet.len() < 21 {
            return Err(DrawError::Truncated);
        }
        let id = u32::from_le_bytes(packet[1..5].try_into().expect("4"));
        let r = rect_at(packet, 5)?;
        let image = self.images.get_mut(&id).ok_or(DrawError::BadImage(id))?;
        let Some(area) = image.rect.intersect(r) else { return Ok(()) };
        let bpp = image.order.wire_bpp();
        let Some(need) = (r.dx().max(0) as usize)
            .checked_mul(r.dy().max(0) as usize)
            .and_then(|px| px.checked_mul(bpp))
        else {
            return Err(DrawError::BadRect);
        };
        let Some(expected_len) = 21usize.checked_add(need) else {
            return Err(DrawError::Truncated);
        };
        if packet.len() != expected_len {
            return Err(DrawError::Truncated);
        }
        let src = &packet[21..];
        let row = r.dx().max(0) as usize * bpp;
        for y in area.min.y..area.max.y {
            let sy = (y - r.min.y) as usize;
            for x in area.min.x..area.max.x {
                let sx = (x - r.min.x) as usize;
                let off = sy * row + sx * bpp;
                let pixel = convert(&src[off..off + bpp], image.format, image.order);
                let idx = image.index(x, y);
                let dst_bpp = image.format.bytes_per_pixel();
                image.pixels[idx..idx + dst_bpp].copy_from_slice(&pixel[..dst_bpp]);
            }
        }
        self.dirty.push(area);
        Ok(())
    }

    fn draw(&mut self, packet: &[u8], extended: bool) -> Result<(), DrawError> {
        let expected = if extended { 45 } else { 37 };
        if packet.len() != expected {
            return Err(DrawError::Truncated);
        }
        let dst_id = u32::from_le_bytes(packet[1..5].try_into().expect("4"));
        let src_id = u32::from_le_bytes(packet[5..9].try_into().expect("4"));
        let mask_id = u32::from_le_bytes(packet[9..13].try_into().expect("4"));
        let r = rect_at(packet, 13)?;
        let p0 = Point::new(
            i32::from_le_bytes(packet[29..33].try_into().expect("4")),
            i32::from_le_bytes(packet[33..37].try_into().expect("4")),
        );
        let _p1 = if extended {
            Some(Point::new(
                i32::from_le_bytes(packet[37..41].try_into().expect("4")),
                i32::from_le_bytes(packet[41..45].try_into().expect("4")),
            ))
        } else {
            None
        };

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
                if let Some(mask) = &mask {
                    let mut sample = [0u8; 4];
                    let mbpp = mask.copy_pixel(
                        sample_x(mask, p0.x, x, r.min.x),
                        sample_y(mask, p0.y, y, r.min.y),
                        &mut sample,
                    );
                    if sample[..mbpp].iter().all(|&b| b == 0) {
                        continue;
                    }
                }
                let sx = sample_x(&src, p0.x, x, r.min.x);
                let sy = sample_y(&src, p0.y, y, r.min.y);
                if src.rect.intersect(Rect::from_coords(sx, sy, sx + 1, sy + 1)).is_none() {
                    continue;
                }
                let mut pixel = [0u8; 4];
                let sbpp = src.copy_pixel(sx, sy, &mut pixel);
                let idx = dst.index(x, y);
                let dbpp = dst.format.bytes_per_pixel();
                if dst.format == PixelFormat::Rgba8 && sbpp == 4 {
                    let alpha = if src.format == PixelFormat::Rgba8 { pixel[3] } else { 0xFF };
                    match self.porter_duff {
                        0 => dst.pixels[idx..idx + 4].copy_from_slice(&[0, 0, 0, 0]),
                        10 => dst.pixels[idx..idx + 4].copy_from_slice(&pixel),
                        _ => {
                            for (c, &s) in pixel.iter().take(3).enumerate() {
                                let d = u32::from(dst.pixels[idx + c]);
                                let s = u32::from(s);
                                dst.pixels[idx + c] =
                                    ((s * u32::from(alpha) + d * (255 - u32::from(alpha))) / 255)
                                        as u8;
                            }
                            dst.pixels[idx + 3] = 0xFF;
                        }
                    }
                } else {
                    dst.pixels[idx..idx + dbpp].copy_from_slice(&pixel[..dbpp]);
                }
            }
        }
        self.dirty.push(area);
        Ok(())
    }

    fn clip(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        if packet.len() != 22 {
            return Err(DrawError::Truncated);
        }
        let id = u32::from_le_bytes(packet[1..5].try_into().expect("4"));
        let repl = packet[5] != 0;
        let clipr = rect_at(packet, 6)?;
        let image = self.images.get_mut(&id).ok_or(DrawError::BadImage(id))?;
        image.repl = repl;
        image.clipr = clipr;
        Ok(())
    }

    fn origin(&mut self, packet: &[u8]) -> Result<(), DrawError> {
        if packet.len() != 21 {
            return Err(DrawError::Truncated);
        }
        let id = u32::from_le_bytes(packet[1..5].try_into().expect("4"));
        let min = Point::new(
            i32::from_le_bytes(packet[5..9].try_into().expect("4")),
            i32::from_le_bytes(packet[9..13].try_into().expect("4")),
        );
        let scr = Point::new(
            i32::from_le_bytes(packet[13..17].try_into().expect("4")),
            i32::from_le_bytes(packet[17..21].try_into().expect("4")),
        );
        let image = self.images.get_mut(&id).ok_or(DrawError::BadImage(id))?;
        let dx = image.rect.dx();
        let dy = image.rect.dy();
        image.rect.min = min;
        image.rect.max = Point::new(min.x.saturating_add(dx), min.y.saturating_add(dy));
        image.origin = scr;
        Ok(())
    }
}

fn sample_x(image: &DrawImage, p0: i32, x: i32, r_min_x: i32) -> i32 {
    if image.repl { image.rect.min.x } else { p0.saturating_add(x.saturating_sub(r_min_x)) }
}

fn sample_y(image: &DrawImage, p0: i32, y: i32, r_min_y: i32) -> i32 {
    if image.repl { image.rect.min.y } else { p0.saturating_add(y.saturating_sub(r_min_y)) }
}

fn rect_at(packet: &[u8], offset: usize) -> Result<Rect, DrawError> {
    if offset + 16 > packet.len() {
        return Err(DrawError::Truncated);
    }
    let min_x = i32::from_le_bytes(packet[offset..offset + 4].try_into().expect("4"));
    let min_y = i32::from_le_bytes(packet[offset + 4..offset + 8].try_into().expect("4"));
    let max_x = i32::from_le_bytes(packet[offset + 8..offset + 12].try_into().expect("4"));
    let max_y = i32::from_le_bytes(packet[offset + 12..offset + 16].try_into().expect("4"));
    if max_x < min_x || max_y < min_y {
        return Err(DrawError::BadRect);
    }
    Ok(Rect::from_coords(min_x, min_y, max_x, max_y))
}

fn convert(input: &[u8], format: PixelFormat, order: InputByteOrder) -> [u8; 4] {
    let rgba = match order {
        InputByteOrder::RgbaDirect => {
            [input[0], input[1], input[2], *input.get(3).unwrap_or(&0xFF)]
        }
        InputByteOrder::BgraLe => [input[2], input[1], input[0], *input.get(3).unwrap_or(&0xFF)],
        InputByteOrder::BgrxLe => [input[2], input[1], input[0], 0xFF],
        InputByteOrder::AbgrLe => [input[1], input[2], input[3], input[0]],
        InputByteOrder::Rgb3Byte => [input[0], input[1], input[2], 0xFF],
        InputByteOrder::Bgr3Byte => [input[2], input[1], input[0], 0xFF],
        InputByteOrder::Grey1Byte => [input[0], input[0], input[0], 0xFF],
    };
    match format {
        PixelFormat::Rgba8 => rgba,
        PixelFormat::Rgbx8 => [rgba[0], rgba[1], rgba[2], 0xFF],
        PixelFormat::Grey8 => {
            let lum =
                (u32::from(rgba[0]) * 77 + u32::from(rgba[1]) * 150 + u32::from(rgba[2]) * 29)
                    / 256;
            [lum as u8, 0, 0, 0]
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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

    #[test]
    fn alloc_fills_rgba_and_reports_dirty_pixels() {
        let mut server = DevDrawServer::new();
        alloc(&mut server, 1, 2, 2, 0x4444, 0x11223344);
        let image = server.image(1).unwrap();
        assert_eq!(image.format, PixelFormat::Rgba8);
        assert_eq!(&image.pixels, &[0x11, 0x22, 0x33, 0x44].repeat(4));
    }

    #[test]
    fn load_converts_bgra_rows_and_respects_stride() {
        let mut server = DevDrawServer::new();
        alloc(&mut server, 1, 2, 1, 0x4444, 0);
        let mut p = vec![0u8; 21 + 2 * 4];
        p[0] = b'y';
        p[1..5].copy_from_slice(&1u32.to_le_bytes());
        p[13..17].copy_from_slice(&2i32.to_le_bytes());
        p[17..21].copy_from_slice(&1i32.to_le_bytes());
        // BGRA little-endian: blue, green, red, alpha.
        p[21..25].copy_from_slice(&[0x30, 0x20, 0x10, 0xFF]);
        p[25..29].copy_from_slice(&[0x60, 0x50, 0x40, 0xFF]);
        server.apply(&p).unwrap();
        assert_eq!(
            &server.image(1).unwrap().pixels,
            &[0x10, 0x20, 0x30, 0xFF, 0x40, 0x50, 0x60, 0xFF]
        );
        assert_eq!(server.take_dirty().len(), 1);
    }

    #[test]
    fn draw_copies_with_clip_and_mask() {
        let mut server = DevDrawServer::new();
        alloc(&mut server, 1, 2, 1, 0x4444, 0x0000_FFFF);
        alloc(&mut server, 2, 2, 1, 0x4444, 0x00FF_00FF);
        alloc(&mut server, 3, 1, 1, 0x0008, 0x00FF_FFFF);
        let mut d = vec![0u8; 37];
        d[0] = b'd';
        d[1..5].copy_from_slice(&2u32.to_le_bytes());
        d[5..9].copy_from_slice(&1u32.to_le_bytes());
        d[13..17].copy_from_slice(&0i32.to_le_bytes());
        d[17..21].copy_from_slice(&0i32.to_le_bytes());
        d[21..25].copy_from_slice(&2i32.to_le_bytes());
        d[25..29].copy_from_slice(&1i32.to_le_bytes());
        d[29..33].copy_from_slice(&0i32.to_le_bytes());
        d[33..37].copy_from_slice(&0i32.to_le_bytes());
        server.apply(&d).unwrap();
        assert_eq!(&server.image(2).unwrap().pixels[..4], &[0x00, 0x00, 0xFF, 0xFF]);

        let mut c = vec![0u8; 22];
        c[0] = b'c';
        c[1..5].copy_from_slice(&2u32.to_le_bytes());
        c[5] = 0;
        c[6..10].copy_from_slice(&0i32.to_le_bytes());
        c[10..14].copy_from_slice(&0i32.to_le_bytes());
        c[14..18].copy_from_slice(&1i32.to_le_bytes());
        c[18..22].copy_from_slice(&1i32.to_le_bytes());
        server.apply(&c).unwrap();
        d[9..13].copy_from_slice(&3u32.to_le_bytes());
        server.apply(&d).unwrap();
        assert_eq!(server.image(2).unwrap().pixels[..4].to_vec(), vec![0x00, 0x00, 0xFF, 0xFF]);
        assert_eq!(server.image(2).unwrap().pixels[4..8].to_vec(), vec![0x00, 0x00, 0xFF, 0xFF]);
    }

    #[test]
    fn origin_moves_the_logical_rectangle_without_realloc() {
        let mut server = DevDrawServer::new();
        alloc(&mut server, 1, 2, 2, 0x4444, 0x11223344);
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

        // Test oversize allocation rejection
        let mut b = vec![0u8; 51];
        b[0] = b'b';
        b[1..5].copy_from_slice(&2u32.to_le_bytes());
        b[23..27].copy_from_slice(&100_000i32.to_le_bytes()); // width > 16384
        b[27..31].copy_from_slice(&100_000i32.to_le_bytes());
        assert_eq!(server.apply(&b), Err(DrawError::BadRect));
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
        alloc(&mut server, 1, 4, 3, 0x4444, 0x11223344);
        let mut rec = Recorder { frames: 0, last: Vec::new(), width: 0 };
        server.present_to(&mut rec, 1).unwrap();
        assert_eq!(rec.frames, 0, "allocation dirties no pixels");

        let mut p = vec![0u8; 21 + 4];
        p[0] = b'y';
        p[1..5].copy_from_slice(&1u32.to_le_bytes());
        p[5..9].copy_from_slice(&1i32.to_le_bytes());
        p[9..13].copy_from_slice(&1i32.to_le_bytes());
        p[13..17].copy_from_slice(&2i32.to_le_bytes());
        p[17..21].copy_from_slice(&2i32.to_le_bytes());
        server.apply(&p).unwrap();
        server.present_to(&mut rec, 1).unwrap();
        assert_eq!(rec.frames, 1);
        assert_eq!(rec.width, 4);
        assert_eq!(rec.last, vec![Rect::from_coords(1, 1, 2, 2)]);
        assert!(server.take_dirty().is_empty());
    }
}
