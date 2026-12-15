//! The automatic `r9-draw` fallback used when `#G` is absent or refuses.

use std::io;

use r9_draw::display::DrawTransport;
use r9_draw::{Color, Display, Rectangle};

use crate::presenter::{PresentedFrame, PresenterCapabilities, PresenterError, ScenePresenter};
use crate::scene::{Scene, ScenePrimitive};

/// The tiny `/dev/draw` surface the CPU presenter needs.
pub trait SoftwareSurface {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> io::Result<()>;
    fn flush(&self) -> io::Result<()>;
}

impl<T: DrawTransport + 'static> SoftwareSurface for Display<T> {
    fn fill_rect(&self, rect: Rectangle, color: Color) -> io::Result<()> {
        self.fill_screen(rect, color)
    }

    fn flush(&self) -> io::Result<()> {
        Display::flush(self)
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
                        self.surface.fill_rect(sprite.bounds, sprite.color)?;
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
