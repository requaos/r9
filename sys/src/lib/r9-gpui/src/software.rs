//! The automatic `r9-draw` fallback used when `#G` is absent or refuses.

use std::cell::RefCell;
use std::io;

use r9_draw::display::DrawTransport;
use r9_draw::{Color, Display, Image, Point, RGBA32, Rectangle};

use crate::atlas::SharedGlyphAtlas;
use crate::presenter::{
    Presentation, PresentedFrame, PresenterCapabilities, PresenterError, ScenePresenter,
};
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
/// each frame uploads and blits the complete buffer so rio never presents a
/// half-drawn frame and removed content cannot leave stale pixels behind.
pub struct SharedDisplay<T: DrawTransport + 'static> {
    display: RefCell<Display<T>>,
    buffer: RefCell<Option<SharedBuffer>>,
}

struct SharedBuffer {
    screen: Rectangle,
    pixels: Vec<u8>,
    image: Image,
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
        Ok(Self { screen, pixels: vec![0u8; len], image })
    }

    fn matches_screen(&self, screen: Rectangle) -> bool {
        self.screen.dx() == screen.dx() && self.screen.dy() == screen.dy()
    }

    fn reposition(&mut self, screen: Rectangle) {
        if self.screen != screen {
            self.screen = screen;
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
        let w = buf.screen.dx().max(1);
        let h = buf.screen.dy().max(1);
        let frame = Rectangle::from_coords(0, 0, w, h);
        buf.image.load_rgba(frame, &buf.pixels)?;
        let dst = Rectangle::from_coords(
            buf.screen.min.x,
            buf.screen.min.y,
            buf.screen.min.x + w,
            buf.screen.min.y + h,
        );
        display.draw_screen(dst, &buf.image, None, Point::new(0, 0))?;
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
    atlas: Option<SharedGlyphAtlas>,
}

impl SoftwareScenePresenter {
    pub fn new(surface: std::rc::Rc<dyn SoftwareSurface>, width: u32, height: u32) -> Self {
        Self { surface, width: width.max(1), height: height.max(1), atlas: None }
    }

    /// Attach the shared text atlas so CPU rendering drains pending uploads
    /// (glyph masks travel in the scene, the atlas queue is bookkeeping only).
    pub fn with_shared_atlas(mut self, atlas: SharedGlyphAtlas) -> Self {
        self.atlas = Some(atlas);
        self
    }
}

impl ScenePresenter for SoftwareScenePresenter {
    fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        self.width = width.max(1);
        self.height = height.max(1);
        Ok(())
    }

    fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        let screen = Rectangle::from_coords(0, 0, self.width as i32, self.height as i32);
        self.surface.fill_rect(screen, scene.background)?;
        for primitive in scene.primitives() {
            match primitive {
                ScenePrimitive::Quad(quad) => {
                    if quad.bounds.is_empty() {
                        continue;
                    }
                    let Some(clip) = effective_clip(quad.bounds, quad.clip, screen) else {
                        continue;
                    };
                    self.surface.fill_rect(clip, quad.background)?;
                    let widths = quad.border_widths;
                    if widths.iter().any(|width| *width > 0.0) {
                        fill_border(self.surface.as_ref(), quad.bounds, widths, quad.border, clip)?;
                    }
                }
                ScenePrimitive::Shadow(shadow) => {
                    if !shadow.bounds.is_empty()
                        && let Some(clip) = effective_clip(shadow.bounds, shadow.clip, screen)
                    {
                        self.surface.fill_rect(clip, shadow.color)?;
                    }
                }
                ScenePrimitive::MonochromeSprite(sprite) => {
                    if !sprite.bounds.is_empty()
                        && let Some(clip) = effective_clip(sprite.bounds, sprite.clip, screen)
                    {
                        if sprite.mask.is_empty() {
                            self.surface.fill_rect(clip, sprite.color)?;
                        } else {
                            draw_mono_mask(self.surface.as_ref(), sprite, clip)?;
                        }
                    }
                }
                ScenePrimitive::PolychromeSprite(sprite) => {
                    if !sprite.bounds.is_empty()
                        && let Some(clip) = effective_clip(sprite.bounds, sprite.clip, screen)
                    {
                        let alpha = (sprite.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
                        if alpha > 0 {
                            self.surface.fill_rect(clip, Color::WHITE.with_alpha(alpha))?;
                        }
                    }
                }
                ScenePrimitive::Underline(underline) => {
                    if !underline.bounds.is_empty()
                        && let Some(clip) = effective_clip(underline.bounds, underline.clip, screen)
                    {
                        self.surface.fill_rect(clip, underline.color)?;
                    }
                }
            }
        }
        self.surface.flush()?;
        let atlas_uploads = match &self.atlas {
            Some(atlas) => atlas.borrow_mut().take_uploads().len(),
            None => 0,
        };
        Ok(PresentedFrame {
            presentation: Presentation::SoftwareFrame {
                width: self.width,
                height: self.height,
            },
            width: self.width,
            height: self.height,
            fence: None,
            software: true,
            primitives: scene.len(),
            draw_calls: scene.len(),
            atlas_uploads,
        })
    }

    fn uses_gpu(&self) -> bool {
        false
    }

    // Opaque fills only: shadows become solid rects and colour sprites white.
    fn capabilities(&self) -> PresenterCapabilities {
        PresenterCapabilities::NONE
    }

    fn shared_atlas(&self) -> Option<SharedGlyphAtlas> {
        self.atlas.as_ref().map(std::rc::Rc::clone)
    }
}

/// Clip `bounds` to the primitive `clip` and the presenter's screen.
fn effective_clip(bounds: Rectangle, clip: Rectangle, screen: Rectangle) -> Option<Rectangle> {
    let rect = bounds.canonical().intersect(clip.canonical())?.intersect(screen)?;
    (!rect.is_empty()).then_some(rect)
}

/// Draw a glyph mask as one fill per horizontal run of lit pixels, clipped to
/// the effective bounds/clip/screen rectangle.
fn draw_mono_mask(
    surface: &dyn SoftwareSurface,
    sprite: &MonochromeSprite,
    clip: Rectangle,
) -> io::Result<()> {
    let mask_w = sprite.tile.rect.width as usize;
    let mask_h = sprite.tile.rect.height as usize;
    if mask_w == 0 || mask_h == 0 || sprite.mask.len() < mask_w * mask_h {
        return surface.fill_rect(clip, sprite.color);
    }
    if let Some(result) =
        surface.blend_mask(sprite.bounds, clip, sprite.color, &sprite.mask, mask_w, mask_h)
    {
        return result;
    }
    let Some(clip) = clip.canonical().intersect(sprite.bounds.canonical()) else {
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
    clip: Rectangle,
) -> io::Result<()> {
    let [top, right, bottom, left] = widths.map(|width| width.max(0.0) as i32);
    let mut strips = Vec::new();
    if top > 0 {
        strips.push(Rectangle::from_coords(rect.min.x, rect.min.y, rect.max.x, rect.min.y + top));
    }
    if bottom > 0 {
        strips.push(Rectangle::from_coords(
            rect.min.x,
            rect.max.y - bottom,
            rect.max.x,
            rect.max.y,
        ));
    }
    if left > 0 {
        strips.push(Rectangle::from_coords(
            rect.min.x,
            rect.min.y + top,
            rect.min.x + left,
            rect.max.y,
        ));
    }
    if right > 0 {
        strips.push(Rectangle::from_coords(
            rect.max.x - right,
            rect.min.y + top,
            rect.max.x,
            rect.max.y,
        ));
    }
    for strip in strips {
        if let Some(strip) = strip.intersect(clip) {
            surface.fill_rect(strip, color)?;
        }
    }
    Ok(())
}
