//! RAII handles for server-side draw images.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use crate::color::{Channel, Color};
use crate::display::{BIG_COORD, DisplayInner};
use crate::geom::{Point, Rectangle, ZP};
use crate::wire;

const MAX_LOAD_PAYLOAD: usize = 64 * 1024;

/// A rectangular raster held by the display server.
pub struct Image {
    pub(crate) id: u32,
    pub(crate) rect: Rectangle,
    pub(crate) clipr: Rectangle,
    pub(crate) channel: Channel,
    pub(crate) replicated: bool,
    pub(crate) inner: Rc<RefCell<DisplayInner>>,
    owned: bool,
}

impl Image {
    pub(crate) fn screen(
        inner: Rc<RefCell<DisplayInner>>,
        rect: Rectangle,
        channel: Channel,
    ) -> Self {
        Self { id: 0, rect, clipr: rect, channel, replicated: false, inner, owned: false }
    }

    pub(crate) fn named_screen(
        inner: Rc<RefCell<DisplayInner>>,
        id: u32,
        rect: Rectangle,
        clipr: Rectangle,
        channel: Channel,
    ) -> Self {
        Self { id, rect, clipr, channel, replicated: false, inner, owned: true }
    }

    pub(crate) fn owned(
        inner: Rc<RefCell<DisplayInner>>,
        id: u32,
        rect: Rectangle,
        channel: Channel,
        replicated: bool,
    ) -> Self {
        Self {
            id,
            rect,
            clipr: Rectangle::from_coords(-BIG_COORD, -BIG_COORD, BIG_COORD, BIG_COORD),
            channel,
            replicated,
            inner,
            owned: true,
        }
    }

    #[inline]
    pub fn id(&self) -> u32 {
        self.id
    }

    #[inline]
    pub fn rect(&self) -> Rectangle {
        self.rect
    }

    #[inline]
    pub fn clip_rect(&self) -> Rectangle {
        self.clipr
    }

    #[inline]
    pub fn channel(&self) -> Channel {
        self.channel
    }

    #[inline]
    pub fn replicated(&self) -> bool {
        self.replicated
    }

    /// libdraw `draw(dst, r, src, mask, p0)`: source and mask both at `p0`.
    pub fn draw(
        &mut self,
        r: Rectangle,
        src: &Image,
        mask: Option<&Image>,
        p0: Point,
    ) -> io::Result<()> {
        self.gendraw(r, src, p0, mask, p0)
    }

    /// libdraw `gendraw(dst, r, src, p0, mask, p1)`: independent source and
    /// mask points in one 45-byte `'d'`.
    pub fn gendraw(
        &mut self,
        r: Rectangle,
        src: &Image,
        p0: Point,
        mask: Option<&Image>,
        p1: Point,
    ) -> io::Result<()> {
        if r.is_empty() {
            return Ok(());
        }
        let mut inner = self.inner.borrow_mut();
        let mask_id = inner.mask_or_opaque(mask)?;
        let packet = wire::encode_draw(self.id, src.id, mask_id, r, p0, p1);
        inner.queue(&packet)
    }

    /// Fill `r` with a solid color through the display's replicated tile
    /// cache.
    pub fn fill_rect(&mut self, r: Rectangle, color: Color) -> io::Result<()> {
        if r.is_empty() {
            return Ok(());
        }
        let mut inner = self.inner.borrow_mut();
        let tile = inner.color_tile(color)?;
        let mask = inner.opaque_mask()?;
        let packet = wire::encode_draw(self.id, tile, mask, r, ZP, ZP);
        inner.queue(&packet)
    }

    /// Stroke an inward border of `width` pixels.
    pub fn border(&mut self, r: Rectangle, width: i32, color: Color) -> io::Result<()> {
        if width <= 0 || r.is_empty() {
            return Ok(());
        }
        let w = width.min(r.dx()).min(r.dy());
        self.fill_rect(Rectangle::from_coords(r.min.x, r.min.y, r.max.x, r.min.y + w), color)?;
        self.fill_rect(Rectangle::from_coords(r.min.x, r.max.y - w, r.max.x, r.max.y), color)?;
        self.fill_rect(
            Rectangle::from_coords(r.min.x, r.min.y + w, r.min.x + w, r.max.y - w),
            color,
        )?;
        self.fill_rect(
            Rectangle::from_coords(r.max.x - w, r.min.y + w, r.max.x, r.max.y - w),
            color,
        )
    }

    /// Upload raw pixels already in the channel's Plan 9 memory order (for
    /// `RGBA32` that is A,B,G,R; see [`crate::color`]).  `bpp` must be the
    /// channel's whole bytes per pixel.  Large rectangles are split into
    /// `'y'` packets.
    pub fn load_pixels(&mut self, r: Rectangle, pixels: &[u8], bpp: usize) -> io::Result<()> {
        if r.is_empty() {
            return Ok(());
        }
        if bpp == 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "zero bytes per pixel"));
        }
        let expected = (r.dx() as usize)
            .checked_mul(r.dy() as usize)
            .and_then(|px| px.checked_mul(bpp))
            .ok_or_else(|| {
                io::Error::new(io::ErrorKind::InvalidInput, "pixel rectangle overflow")
            })?;
        if pixels.len() != expected {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("pixel buffer is {} bytes, expected {expected}", pixels.len()),
            ));
        }
        let row_bytes = r.dx() as usize * bpp;
        let mut inner = self.inner.borrow_mut();
        if row_bytes <= MAX_LOAD_PAYLOAD {
            let rows = (MAX_LOAD_PAYLOAD / row_bytes).max(1) as i32;
            let mut y = r.min.y;
            while y < r.max.y {
                let y1 = (y + rows).min(r.max.y);
                let sub = Rectangle::from_coords(r.min.x, y, r.max.x, y1);
                let off = (y - r.min.y) as usize * row_bytes;
                let len = sub.dx() as usize * sub.dy() as usize * bpp;
                let packet = wire::encode_load(self.id, sub, &pixels[off..off + len], bpp)
                    .map_err(io::Error::other)?;
                inner.queue(&packet)?;
                y = y1;
            }
        } else {
            let strip_px = (MAX_LOAD_PAYLOAD / bpp).max(1) as i32;
            let mut x = r.min.x;
            while x < r.max.x {
                let x1 = (x + strip_px).min(r.max.x);
                for y in r.min.y..r.max.y {
                    let sub = Rectangle::from_coords(x, y, x1, y + 1);
                    let off = (y - r.min.y) as usize * row_bytes + (x - r.min.x) as usize * bpp;
                    let len = sub.dx() as usize * bpp;
                    let packet = wire::encode_load(self.id, sub, &pixels[off..off + len], bpp)
                        .map_err(io::Error::other)?;
                    inner.queue(&packet)?;
                }
                x = x1;
            }
        }
        Ok(())
    }

    /// Upload pixels already in the image channel's memory order.
    pub fn load_pixels_channel(&mut self, r: Rectangle, pixels: &[u8]) -> io::Result<()> {
        let bpp = self.channel.bytes_per_pixel();
        self.load_pixels(r, pixels, bpp)
    }

    /// Upload an R,G,B,A byte raster covering `r`, packed into this image's
    /// channel (so red stays red whatever the channel's byte order).  As in
    /// Plan 9, alpha channels hold premultiplied colour: premultiply first.
    pub fn load_rgba(&mut self, r: Rectangle, rgba: &[u8]) -> io::Result<()> {
        let bpp = self.channel.bytes_per_pixel();
        if bpp == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("load_rgba needs a whole-byte channel, not {:?}", self.channel.ctl_name()),
            ));
        }
        let packed = self.channel.pack_rgba(r, rgba).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("rgba buffer is {} bytes, expected {}", rgba.len(), area_bytes(r)),
            )
        })?;
        self.load_pixels(r, &packed, bpp)
    }

    /// Read back an R,G,B,A byte raster covering `r` via `'r'` (`unloadimage`).
    /// Chunks large rectangles into horizontal strips <= 128 KiB so each reply
    /// fits within the kernel's `MAX_IO_PIN` (256 KiB) read cap.
    pub fn unload_rgba(&self, r: Rectangle) -> io::Result<Vec<u8>> {
        const MAX_UNLOAD_CHUNK: usize = 128 * 1024;
        let bpp = self.channel.bytes_per_pixel();
        if bpp == 0 || r.is_empty() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "unload_rgba: invalid rect or channel",
            ));
        }
        let width = r.dx() as usize;
        let height = r.dy() as usize;
        let row_bytes = width
            .checked_mul(bpp)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unload_rgba: row overflow"))?;
        let total_raw = row_bytes
            .checked_mul(height)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "unload_rgba: size overflow"))?;
        let mut raw = vec![0u8; total_raw];
        let mut inner = self.inner.borrow_mut();

        let rows_per_chunk = (MAX_UNLOAD_CHUNK / row_bytes.max(1)).max(1) as i32;
        if row_bytes <= MAX_UNLOAD_CHUNK {
            let mut y = r.min.y;
            while y < r.max.y {
                let y1 = (y + rows_per_chunk).min(r.max.y);
                let sub = Rectangle::from_coords(r.min.x, y, r.max.x, y1);
                let need = (y1 - y) as usize * row_bytes;
                let off = (y - r.min.y) as usize * row_bytes;
                let packet = wire::encode_unload(self.id, sub);
                inner.queue(&packet)?;
                inner.flush_pending()?;
                let mut filled = 0usize;
                while filled < need {
                    let n = inner.read_reply(&mut raw[off + filled..off + need])?;
                    if n == 0 {
                        return Err(io::Error::new(
                            io::ErrorKind::UnexpectedEof,
                            "unload_rgba: short reply",
                        ));
                    }
                    filled += n;
                }
                y = y1;
            }
        } else {
            let strip_px = (MAX_UNLOAD_CHUNK / bpp).max(1) as i32;
            for y in r.min.y..r.max.y {
                let mut x = r.min.x;
                while x < r.max.x {
                    let x1 = (x + strip_px).min(r.max.x);
                    let sub = Rectangle::from_coords(x, y, x1, y + 1);
                    let need = (x1 - x) as usize * bpp;
                    let off = (y - r.min.y) as usize * row_bytes + (x - r.min.x) as usize * bpp;
                    let packet = wire::encode_unload(self.id, sub);
                    inner.queue(&packet)?;
                    inner.flush_pending()?;
                    let mut filled = 0usize;
                    while filled < need {
                        let n = inner.read_reply(&mut raw[off + filled..off + need])?;
                        if n == 0 {
                            return Err(io::Error::new(
                                io::ErrorKind::UnexpectedEof,
                                "unload_rgba: short reply",
                            ));
                        }
                        filled += n;
                    }
                    x = x1;
                }
            }
        }
        drop(inner);
        self.channel
            .unpack_rgba(r, &raw)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "unload_rgba: unpack failed"))
    }

    /// `'c'`: change replication and the clip rectangle.
    pub fn set_clip(&mut self, replicated: bool, clipr: Rectangle) -> io::Result<()> {
        let packet = wire::encode_clip(self.id, replicated, clipr);
        self.replicated = replicated;
        self.clipr = clipr;
        self.inner.borrow_mut().queue(&packet)
    }

    /// `'o'`: move the logical origin.
    pub fn origin(&mut self, min: Point, screen_min: Point) -> io::Result<()> {
        let dx = min.x - self.rect.min.x;
        let dy = min.y - self.rect.min.y;
        let packet = wire::encode_origin(self.id, min, screen_min);
        self.rect = self.rect.add_pt(Point::new(dx, dy));
        self.clipr = self.clipr.add_pt(Point::new(dx, dy));
        self.inner.borrow_mut().queue(&packet)
    }
}

impl Drop for Image {
    fn drop(&mut self) {
        if self.owned
            && self.id != 0
            && let Ok(mut inner) = self.inner.try_borrow_mut()
        {
            let _ = inner.queue(&wire::encode_free(self.id));
        }
    }
}

fn area_bytes(r: Rectangle) -> i64 {
    i64::from(r.dx().max(0)) * i64::from(r.dy().max(0)) * 4
}
