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
/// Primitives render into an offscreen image the size of the window content
/// and each frame is blitted to the window image once, so rio never presents
/// a half-drawn frame (the white flash between redraws).
pub struct SharedDisplay<T: DrawTransport + 'static> {
    display: RefCell<Display<T>>,
    buffer: RefCell<Option<(Rectangle, Image)>>,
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
        if slot.as_ref().is_none_or(|(cached, _)| *cached != screen) {
            *slot = None;
            let w = screen.dx().max(1);
            let h = screen.dy().max(1);
            let img = display.alloc_image(
                Rectangle::from_coords(0, 0, w, h),
                RGBA32,
                false,
                Color::TRANSPARENT,
            )?;
            *slot = Some((screen, img));
        }
        let (_, img) = slot.as_mut().expect("buffer allocated above");
        img.fill_rect(rect, color)
    }

    fn flush(&self) -> io::Result<()> {
        let display = self.display.borrow();
        if let Some((screen, img)) = self.buffer.borrow().as_ref() {
            display.draw_screen(*screen, img, None, Point::new(0, 0))?;
        }
        Display::flush(&*display)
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
