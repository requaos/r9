//! The automatic `r9-draw` fallback used when `#G` is absent or refuses.

use std::cell::RefCell;
use std::io;

use r9_draw::display::DrawTransport;
use r9_draw::{Color, Display, Image, Point, RGBA32, Rectangle};

use crate::presenter::{PresentedFrame, PresenterCapabilities, PresenterError, ScenePresenter};
use crate::scene::{MonochromeSprite, Scene, ScenePrimitive};

/// The tiny `/dev/draw` surface the CPU presenter needs.
pub trait SoftwareSurface {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> io::Result<()>;
    fn flush(&self) -> io::Result<()>;

    /// Re-attach after `rio` reallocated the window image (resize or move);
    /// returns the new window content rect when the surface is a draw
    /// connection.  Injected surfaces keep their geometry (`None`).
    fn reattach(&self) -> io::Result<Option<Rectangle>> {
        Ok(None)
    }

    /// Optional fast path for a monochrome glyph mask: blend each lit pixel
    /// with its coverage as alpha.  Surfaces without a local framebuffer
    /// return `None` and the presenter falls back to horizontal fill runs.
    fn blend_mask(
        &self,
        _bounds: Rectangle,
        _clip: Rectangle,
        _color: Color,
        _mask: &[u8],
        _mask_w: usize,
        _mask_h: usize,
    ) -> Option<io::Result<()>> {
        None
    }
}

impl<T: DrawTransport + 'static> SoftwareSurface for Display<T> {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> io::Result<()> {
        // Scene coordinates are window-local; the attached named screen is
        // positioned at its content rect in the draw server's coordinates.
        let origin = self.screen_rect().min;
        self.fill_screen(
            Rectangle::from_coords(
                rect.min.x + origin.x,
                rect.min.y + origin.y,
                rect.max.x + origin.x,
                rect.max.y + origin.y,
            ),
            color,
        )
    }

    fn flush(&self) -> io::Result<()> {
        Display::flush(self)
    }
}

/// A shared `Display` the window can re-attach on a `rio` resize or move.
/// The presenter holds it as `Rc<dyn SoftwareSurface>`; the interior
/// `RefCell` lets `reattach_winname` take the mutable `Display` it needs.
/// Primitives render into a CPU RGBA buffer the size of the window content;
/// each frame uploads and blits only the dirty 64px tile rows, so rio never
/// presents a half-drawn frame (the white flash between redraws) and a
/// small widget update does not read back or upload the whole window.
pub struct SharedDisplay<T: DrawTransport + 'static> {
    display: RefCell<Display<T>>,
    buffer: RefCell<Option<SharedBuffer>>,
}

struct SharedBuffer {
    screen: Rectangle,
    pixels: Vec<u8>,
    previous: Vec<u8>,
    image: Image,
    force_full: bool,
}

impl SharedBuffer {
    fn new<T: DrawTransport + 'static>(
        display: &mut Display<T>,
        screen: Rectangle,
    ) -> io::Result<Self> {
        let w = screen.dx().max(1);
        let h = screen.dy().max(1);
        let image = display.alloc_image(
            Rectangle::from_coords(0, 0, w, h),
            RGBA32,
            false,
            Color::TRANSPARENT,
        )?;
        let len = (w as usize) * (h as usize) * 4;
        Ok(Self {
            screen,
            pixels: vec![0u8; len],
            previous: vec![0u8; len],
            image,
            force_full: false,
        })
    }

    fn matches_screen(&self, screen: Rectangle) -> bool {
        self.screen.dx() == screen.dx() && self.screen.dy() == screen.dy()
    }

    fn reposition(&mut self, screen: Rectangle) {
        if self.screen != screen {
            self.screen = screen;
            self.force_full = true;
        }
    }

    fn fill_rect(&mut self, rect: Rectangle, color: Color) {
        let w = self.screen.dx().max(1);
        let h = self.screen.dy().max(1);
        let Some(r) = rect.intersect(Rectangle::from_coords(0, 0, w, h)) else { return };
        if r.is_empty() || color.a() == 0 {
            return;
        }
        let (sr, sg, sb, sa) = (color.r(), color.g(), color.b(), color.a());
        let stride = w as usize * 4;
        for y in r.min.y..r.max.y {
            let row = y as usize * stride;
            for x in r.min.x..r.max.x {
                let off = row + x as usize * 4;
                if sa == 255 {
                    self.pixels[off] = sr;
                    self.pixels[off + 1] = sg;
                    self.pixels[off + 2] = sb;
                    self.pixels[off + 3] = 255;
                } else {
                    let a = u32::from(sa);
                    let inv = 255 - a;
                    let blend = |s: u8, d: u8| -> u8 {
                        ((u32::from(s) * a + u32::from(d) * inv + 127) / 255) as u8
                    };
                    self.pixels[off] = blend(sr, self.pixels[off]);
                    self.pixels[off + 1] = blend(sg, self.pixels[off + 1]);
                    self.pixels[off + 2] = blend(sb, self.pixels[off + 2]);
                    self.pixels[off + 3] = 255;
                }
            }
        }
    }

    /// Dirty tile rows between this frame and the last uploaded frame.
    /// One rectangle per dirty 64px tile row keeps a small widget update to
    /// a few `load`/`draw` packets instead of the whole window.
    fn dirty_rects(&self) -> Vec<Rectangle> {
        const TILE: usize = 64;
        let w = self.screen.dx().max(1) as usize;
        let h = self.screen.dy().max(1) as usize;
        if self.force_full {
            return vec![Rectangle::from_coords(0, 0, w as i32, h as i32)];
        }
        let mut out = Vec::new();
        let mut ty = 0;
        while ty < h {
            let y1 = (ty + TILE).min(h);
            let mut min_tx = None;
            let mut max_tx = 0;
            let mut tx = 0;
            while tx < w {
                let x1 = (tx + TILE).min(w);
                let mut dirty = false;
                'tile: for y in ty..y1 {
                    let row = y * w * 4;
                    for x in tx..x1 {
                        let off = row + x * 4;
                        if self.pixels[off..off + 4] != self.previous[off..off + 4] {
                            dirty = true;
                            break 'tile;
                        }
                    }
                }
                if dirty {
                    if min_tx.is_none() {
                        min_tx = Some(tx);
                    }
                    max_tx = tx;
                }
                tx = x1;
            }
            if let Some(min_tx) = min_tx {
                let x1 = (max_tx + TILE).min(w);
                out.push(Rectangle::from_coords(min_tx as i32, ty as i32, x1 as i32, y1 as i32));
            }
            ty = y1;
        }
        out
    }

    fn subrect(&self, r: Rectangle) -> Vec<u8> {
        let w = self.screen.dx().max(1) as usize;
        let rw = r.dx() as usize;
        let rh = r.dy() as usize;
        let mut out = vec![0u8; rw * rh * 4];
        for y in 0..rh {
            let src = ((r.min.y as usize + y) * w + r.min.x as usize) * 4;
            out[y * rw * 4..(y + 1) * rw * 4].copy_from_slice(&self.pixels[src..src + rw * 4]);
        }
        out
    }
}

impl<T: DrawTransport + 'static> SharedDisplay<T> {
    pub fn new(display: Display<T>) -> Self {
        Self { display: RefCell::new(display), buffer: RefCell::new(None) }
    }
}

impl<T: DrawTransport + 'static> SoftwareSurface for SharedDisplay<T> {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> io::Result<()> {
        if rect.is_empty() {
            return Ok(());
        }
        let mut display = self.display.borrow_mut();
        let screen = display.screen_rect();
        let mut slot = self.buffer.borrow_mut();
        if slot.as_ref().is_none_or(|cached| !cached.matches_screen(screen)) {
            *slot = Some(SharedBuffer::new(&mut display, screen)?);
        } else if let Some(cached) = slot.as_mut() {
            cached.reposition(screen);
        }
        slot.as_mut().expect("buffer allocated above").fill_rect(rect, color);
        Ok(())
    }

    fn flush(&self) -> io::Result<()> {
        let display = self.display.borrow();
        let mut slot = self.buffer.borrow_mut();
        let Some(buf) = slot.as_mut() else {
            return Display::flush(&*display);
        };
        let origin = buf.screen.min;
        let dirty = buf.dirty_rects();
        for r in dirty {
            let sub = buf.subrect(r);
            buf.image.load_rgba(r, &sub)?;
            let dst = Rectangle::from_coords(
                r.min.x + origin.x,
                r.min.y + origin.y,
                r.max.x + origin.x,
                r.max.y + origin.y,
            );
            display.draw_screen(dst, &buf.image, None, Point::new(r.min.x, r.min.y))?;
        }
        buf.previous.copy_from_slice(&buf.pixels);
        buf.force_full = false;
        Display::flush(&*display)
    }

    fn blend_mask(
        &self,
        bounds: Rectangle,
        clip: Rectangle,
        color: Color,
        mask: &[u8],
        mask_w: usize,
        mask_h: usize,
    ) -> Option<io::Result<()>> {
        if mask_w == 0 || mask_h == 0 || mask.len() < mask_w * mask_h {
            return None;
        }
        let Some(clip) = bounds.intersect(clip) else {
            return Some(Ok(()));
        };
        let mut display = self.display.borrow_mut();
        let screen = display.screen_rect();
        let mut slot = self.buffer.borrow_mut();
        if slot.as_ref().is_none_or(|cached| !cached.matches_screen(screen)) {
            match SharedBuffer::new(&mut display, screen) {
                Ok(buf) => *slot = Some(buf),
                Err(err) => return Some(Err(err)),
            }
        } else if let Some(cached) = slot.as_mut() {
            cached.reposition(screen);
        }
        let Some(buf) = slot.as_mut() else { return Some(Ok(())) };
        let w = buf.screen.dx().max(1);
        let h = buf.screen.dy().max(1);
        let Some(clip) = clip.intersect(Rectangle::from_coords(0, 0, w, h)) else {
            return Some(Ok(()));
        };
        let x_off = (clip.min.x - bounds.min.x).max(0) as usize;
        let y_off = (clip.min.y - bounds.min.y).max(0) as usize;
        let cols = (clip.dx().min((mask_w.saturating_sub(x_off)) as i32)).max(0) as usize;
        let rows = (clip.dy().min((mask_h.saturating_sub(y_off)) as i32)).max(0) as usize;
        let (sr, sg, sb, ca) = (color.r(), color.g(), color.b(), u32::from(color.a()));
        let stride = w as usize * 4;
        for row in 0..rows {
            let mask_row = (row + y_off) * mask_w;
            for col in 0..cols {
                let coverage = mask[mask_row + col + x_off];
                if coverage == 0 {
                    continue;
                }
                let a = (ca * u32::from(coverage) + 127) / 255;
                if a == 0 {
                    continue;
                }
                let x = clip.min.x + col as i32;
                let y = clip.min.y + row as i32;
                let off = y as usize * stride + x as usize * 4;
                let inv = 255 - a;
                let blend = |s: u8, d: u8| -> u8 {
                    ((u32::from(s) * a + u32::from(d) * inv + 127) / 255) as u8
                };
                buf.pixels[off] = blend(sr, buf.pixels[off]);
                buf.pixels[off + 1] = blend(sg, buf.pixels[off + 1]);
                buf.pixels[off + 2] = blend(sb, buf.pixels[off + 2]);
                buf.pixels[off + 3] = 255;
            }
        }
        Some(Ok(()))
    }

    fn reattach(&self) -> io::Result<Option<Rectangle>> {
        let mut display = self.display.borrow_mut();
        let rect = display.reattach_winname()?;
        *self.buffer.borrow_mut() = None;
        Ok(Some(rect))
    }
}

/// A CPU presenter: every primitive becomes a draw(3) fill or border.
pub struct SoftwareScenePresenter {
    surface: std::rc::Rc<dyn SoftwareSurface>,
    width: u32,
    height: u32,
}

impl SoftwareScenePresenter {
    pub fn new(surface: std::rc::Rc<dyn SoftwareSurface>, width: u32, height: u32) -> Self {
        Self { surface, width: width.max(1), height: height.max(1) }
    }
}

impl ScenePresenter for SoftwareScenePresenter {
    fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        self.width = width.max(1);
        self.height = height.max(1);
        Ok(())
    }

    fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        for primitive in scene.primitives() {
            match primitive {
                ScenePrimitive::Quad(quad) => {
                    if quad.bounds.is_empty() {
                        continue;
                    }
                    self.surface.fill_rect(quad.bounds, quad.background)?;
                    let widths = quad.border_widths;
                    if widths.iter().any(|width| *width > 0.0) {
                        fill_border(self.surface.as_ref(), quad.bounds, widths, quad.border)?;
                    }
                }
                ScenePrimitive::Shadow(shadow) => {
                    if !shadow.bounds.is_empty() {
                        self.surface.fill_rect(shadow.bounds, shadow.color)?;
                    }
                }
                ScenePrimitive::MonochromeSprite(sprite) => {
                    if !sprite.bounds.is_empty() {
                        if sprite.mask.is_empty() {
                            self.surface.fill_rect(sprite.bounds, sprite.color)?;
                        } else {
                            draw_mono_mask(self.surface.as_ref(), sprite)?;
                        }
                    }
                }
                ScenePrimitive::PolychromeSprite(sprite) => {
                    if !sprite.bounds.is_empty() {
                        self.surface.fill_rect(sprite.bounds, Color::WHITE)?;
                    }
                }
                ScenePrimitive::Underline(underline) => {
                    if !underline.bounds.is_empty() {
                        self.surface.fill_rect(underline.bounds, underline.color)?;
                    }
                }
            }
        }
        self.surface.flush()?;
        Ok(PresentedFrame {
            gpu_res_id: None,
            width: self.width,
            height: self.height,
            fence: None,
            software: true,
            primitives: scene.len(),
            draw_calls: scene.len(),
            atlas_uploads: 0,
        })
    }

    fn uses_gpu(&self) -> bool {
        false
    }

    // Opaque fills only: shadows become solid rects and colour sprites white.
    fn capabilities(&self) -> PresenterCapabilities {
        PresenterCapabilities::NONE
    }
}

/// Draw a glyph mask as one fill per horizontal run of lit pixels, clipped to
/// the sprite's bounds and clip rect.
fn draw_mono_mask(surface: &dyn SoftwareSurface, sprite: &MonochromeSprite) -> io::Result<()> {
    let mask_w = sprite.tile.rect.width as usize;
    let mask_h = sprite.tile.rect.height as usize;
    if mask_w == 0 || mask_h == 0 || sprite.mask.len() < mask_w * mask_h {
        return surface.fill_rect(sprite.bounds, sprite.color);
    }
    if let Some(result) =
        surface.blend_mask(sprite.bounds, sprite.clip, sprite.color, &sprite.mask, mask_w, mask_h)
    {
        return result;
    }
    let Some(clip) = sprite.bounds.intersect(sprite.clip) else {
        return Ok(());
    };
    let x_off = (clip.min.x - sprite.bounds.min.x).max(0) as usize;
    let y_off = (clip.min.y - sprite.bounds.min.y).max(0) as usize;
    let cols = (clip.dx().min((mask_w - x_off.min(mask_w)) as i32)).max(0) as usize;
    let rows = (clip.dy().min((mask_h - y_off.min(mask_h)) as i32)).max(0) as usize;
    for row in 0..rows {
        let mask_row = (row + y_off) * mask_w;
        let mut col = 0;
        while col < cols {
            if sprite.mask[mask_row + col + x_off] == 0 {
                col += 1;
                continue;
            }
            let start = col;
            while col < cols && sprite.mask[mask_row + col + x_off] != 0 {
                col += 1;
            }
            surface.fill_rect(
                Rectangle::from_coords(
                    clip.min.x + start as i32,
                    clip.min.y + row as i32,
                    clip.min.x + col as i32,
                    clip.min.y + row as i32 + 1,
                ),
                sprite.color,
            )?;
        }
    }
    Ok(())
}

fn fill_border(
    surface: &dyn SoftwareSurface,
    rect: Rectangle,
    widths: [f32; 4],
    color: Color,
) -> io::Result<()> {
    let [top, right, bottom, left] = widths.map(|width| width.max(0.0) as i32);
    if top > 0 {
        surface.fill_rect(
            Rectangle::from_coords(rect.min.x, rect.min.y, rect.max.x, rect.min.y + top),
            color,
        )?;
    }
    if bottom > 0 {
        surface.fill_rect(
            Rectangle::from_coords(rect.min.x, rect.max.y - bottom, rect.max.x, rect.max.y),
            color,
        )?;
    }
    if left > 0 {
        surface.fill_rect(
            Rectangle::from_coords(rect.min.x, rect.min.y + top, rect.min.x + left, rect.max.y),
            color,
        )?;
    }
    if right > 0 {
        surface.fill_rect(
            Rectangle::from_coords(rect.max.x - right, rect.min.y + top, rect.max.x, rect.max.y),
            color,
        )?;
    }
    Ok(())
}
