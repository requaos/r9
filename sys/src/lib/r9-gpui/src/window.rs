//! `R9Window`: bounds, wctl resize/bind-gpu, input and dual presentation.

use std::cell::{Cell, RefCell};
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use r9_draw::Rectangle;
use r9_draw::scroll::{DEV_SCROLL, ScrollLines, read_scroll};

use crate::atlas::SharedGlyphAtlas;
use crate::display::R9Display;
use crate::event::{EventLoop, PlatformEvent};
use crate::frame::PrepaintFrame;
use crate::geometry::{Bounds, Pixels, Point, Size, px};
use crate::presenter::{
    GpuWindowFactory, Presentation, PresentedFrame, PresenterError, ScenePresenter,
};
use crate::scene::Scene;
use crate::software::{SoftwareScenePresenter, SoftwareSurface};
use crate::wsys::{WsysBackend, bind_gpu_command, resize_command};

/// Whether this window is drawing through `#G` or `r9-draw`.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum WindowRenderPath {
    Venus,
    Software,
    /// A Venus render failed and the window switched to the CPU path.
    SoftwareFallback,
}

/// The GPUI-shaped window surface.
pub trait PlatformWindow {
    fn window_id(&self) -> u32;
    fn bounds(&self) -> Bounds<Pixels>;
    fn scale_factor(&self) -> f32;
    fn resize(&self, size: Size<Pixels>) -> io::Result<()>;
    fn draw(&self, scene: &Scene) -> Result<PresentedFrame, PresenterError>;
    fn uses_gpu(&self) -> bool;
}

/// A Plan 9 window bound to one `/dev/wsys/<id>/wctl` control file.
pub struct R9Window {
    id: u32,
    display: RefCell<R9Display>,
    backend: Rc<dyn WsysBackend>,
    surface: Rc<dyn SoftwareSurface>,
    presenter: RefCell<Box<dyn ScenePresenter>>,
    bounds: RefCell<Bounds<Pixels>>,
    scale_factor: f32,
    input: RefCell<EventLoop>,
    last_frame: RefCell<Option<PresentedFrame>>,
    render_path: Cell<WindowRenderPath>,
    line_height: Cell<Option<f32>>,
    scroll_file: RefCell<PathBuf>,
}

impl R9Window {
    pub fn new(
        id: u32,
        display: R9Display,
        backend: Rc<dyn WsysBackend>,
        surface: Rc<dyn SoftwareSurface>,
        gpu_factory: Option<Rc<dyn GpuWindowFactory>>,
    ) -> Self {
        let scale_factor = display.scale_factor();
        let bounds = display.bounds();
        let device = display.device_size();
        let mut input = EventLoop::new();
        let origin_x = (bounds.origin.x.0 * scale_factor).round() as i32;
        let origin_y = (bounds.origin.y.0 * scale_factor).round() as i32;
        input.set_window_rect(
            Rectangle::from_coords(
                origin_x,
                origin_y,
                origin_x + device.width as i32,
                origin_y + device.height as i32,
            ),
            scale_factor,
        );

        let presenter: Box<dyn ScenePresenter> = gpu_factory
            .as_ref()
            .and_then(|factory| factory.create(device.width, device.height).ok())
            .unwrap_or_else(|| {
                Box::new(SoftwareScenePresenter::new(
                    Rc::clone(&surface),
                    device.width,
                    device.height,
                ))
            });
        let render_path =
            if presenter.uses_gpu() { WindowRenderPath::Venus } else { WindowRenderPath::Software };

        Self {
            id,
            display: RefCell::new(display),
            backend,
            surface,
            presenter: RefCell::new(presenter),
            bounds: RefCell::new(bounds),
            scale_factor,
            input: RefCell::new(input),
            last_frame: RefCell::new(None),
            render_path: Cell::new(render_path),
            line_height: Cell::new(None),
            scroll_file: RefCell::new(PathBuf::from(DEV_SCROLL)),
        }
    }

    pub fn id(&self) -> u32 {
        self.id
    }

    pub fn display(&self) -> R9Display {
        self.display.borrow().clone()
    }

    pub fn resize(&self, size: Size<Pixels>) -> io::Result<()> {
        let width = size.width.0.max(1.0);
        let height = size.height.0.max(1.0);
        let bounds = Bounds::new(self.bounds().origin, Size::new(Pixels(width), Pixels(height)));
        let rect = self.device_rect(bounds);
        self.backend.write_wctl(self.id, &resize_command(rect))?;
        self.bounds.replace(bounds);
        self.display.borrow_mut().set_bounds(bounds);
        let device = self.display.borrow().device_size();
        let resize_result = self.presenter.borrow_mut().resize(device.width, device.height);
        self.input.borrow_mut().set_window_rect(rect, self.scale_factor);
        self.sync_viewport_rows();
        if let Err(err) = resize_result {
            if self.presenter.borrow().uses_gpu() {
                self.render_path.set(WindowRenderPath::SoftwareFallback);
                let atlas = self.presenter.borrow().shared_atlas();
                let mut software = SoftwareScenePresenter::new(
                    Rc::clone(&self.surface),
                    device.width,
                    device.height,
                );
                if let Some(atlas) = atlas {
                    software = software.with_shared_atlas(atlas);
                }
                *self.presenter.borrow_mut() = Box::new(software);
                return Ok(());
            }
            return Err(presenter_to_io(err));
        }
        Ok(())
    }

    /// Publish the current Venus render target to rio.
    pub fn present_venus(
        &self,
        gpu_res_id: u32,
        width: u32,
        height: u32,
        _damage: Option<Rectangle>,
    ) -> io::Result<()> {
        self.backend.write_wctl(self.id, &bind_gpu_command(gpu_res_id, width, height))
    }

    /// Render a prepainted frame's complete scene through the window presenter.
    pub fn draw_frame(&self, frame: &PrepaintFrame) -> Result<PresentedFrame, PresenterError> {
        self.draw(frame.scene())
    }

    pub fn draw(&self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        let rendered = self.presenter.borrow_mut().render(scene);
        match rendered {
            Ok(frame) => {
                self.present_frame(&frame)?;
                Ok(frame)
            }
            Err(err) => {
                let was_gpu = self.presenter.borrow().uses_gpu();
                if !was_gpu {
                    return Err(err);
                }
                self.render_path.set(WindowRenderPath::SoftwareFallback);
                let device = self.display.borrow().device_size();
                let atlas = self.presenter.borrow().shared_atlas();
                let mut software = SoftwareScenePresenter::new(
                    Rc::clone(&self.surface),
                    device.width,
                    device.height,
                );
                if let Some(atlas) = atlas {
                    software = software.with_shared_atlas(atlas);
                }
                *self.presenter.borrow_mut() = Box::new(software);
                let frame = self.presenter.borrow_mut().render(scene)?;
                self.present_frame(&frame)?;
                Ok(frame)
            }
        }
    }

    pub fn handle_mouse(&self, packet: r9_draw::input::MouseEvent) -> Vec<PlatformEvent> {
        // A `'r'` record is rio's window resize/move notice, not a pointer
        // sample; the caller reattaches through `reattach`.
        if packet.resized {
            return Vec::new();
        }
        let mut input = self.input.borrow_mut();
        if packet.buttons & 0x18 != 0 {
            let lines = read_scroll(&*self.scroll_file.borrow()).ok().flatten();
            input.set_scroll_lines(lines.unwrap_or(ScrollLines::STANDALONE));
        }
        input.push_mouse(packet)
    }

    /// Ask rio to present this window's frame: a no-argument `move` is a
    /// geometry no-op whose wctl handler marks the frame dirty.
    pub fn request_present(&self) {
        let _ = self.backend.write_wctl(self.id, "move\n");
    }

    /// Re-attach to rio's republished window image after a resize or move and
    /// return the new window-local size in logical pixels.
    pub fn reattach(&self) -> io::Result<Option<(i32, i32)>> {
        let Some(rect) = self.surface.reattach()? else {
            return Ok(None);
        };
        let scale = self.scale_factor.max(0.25);
        let width = (rect.dx() as f32 / scale).round().max(1.0);
        let height = (rect.dy() as f32 / scale).round().max(1.0);
        let origin = Point::new(px(rect.min.x as f32 / scale), px(rect.min.y as f32 / scale));
        let bounds = Bounds::new(origin, Size::new(px(width), px(height)));
        self.bounds.replace(bounds);
        self.display.borrow_mut().set_bounds(bounds);
        let device = self.display.borrow().device_size();
        self.presenter.borrow_mut().resize(device.width, device.height).map_err(presenter_to_io)?;
        self.input.borrow_mut().set_window_rect(rect, scale);
        Ok(Some((width.round() as i32, height.round() as i32)))
    }

    /// Client viewport height in text rows, for `page` wheel steps.
    pub fn set_viewport_rows(&self, rows: u64) {
        self.input.borrow_mut().set_viewport_rows(rows);
    }

    /// The app's text line height; viewport rows then follow the window height.
    pub fn set_line_height(&self, line_height: Pixels) {
        self.line_height.set((line_height.0 > 0.0).then_some(line_height.0));
        self.sync_viewport_rows();
    }

    /// Where the wheel step is read; `/dev/scroll` unless overridden.
    pub fn set_scroll_file(&self, path: impl AsRef<Path>) {
        self.scroll_file.replace(path.as_ref().to_path_buf());
    }

    pub fn handle_key(&self, event: r9_draw::input::KeyEvent) -> PlatformEvent {
        self.input.borrow_mut().push_key(event)
    }

    pub fn handle_rune(&self, rune: char) -> PlatformEvent {
        self.input.borrow_mut().push_rune(rune)
    }

    /// A device point in the window-local pixels its events use.
    pub fn local_position(&self, xy: r9_draw::Point) -> Point<Pixels> {
        self.input.borrow().local_position(xy)
    }

    pub fn mouse_position(&self) -> Point<Pixels> {
        self.input.borrow().position()
    }

    pub fn modifiers(&self) -> crate::keymap::Modifiers {
        self.input.borrow().modifiers()
    }

    pub fn set_title(&self, title: &str) -> io::Result<()> {
        self.backend.write_wctl(self.id, &format!("label {title}\n"))
    }

    /// Ask rio to reload its desktop configuration through this window's
    /// `wctl` (the installer's live appearance preview).
    pub fn reload_config(&self) -> io::Result<()> {
        self.backend.write_wctl(self.id, "reload\n")
    }

    pub fn close(&self) {
        self.backend.close_window(self.id);
    }

    pub fn render_path(&self) -> WindowRenderPath {
        self.render_path.get()
    }

    pub fn uses_gpu(&self) -> bool {
        self.presenter.borrow().uses_gpu()
    }

    pub fn shared_atlas(&self) -> Option<SharedGlyphAtlas> {
        self.presenter.borrow().shared_atlas()
    }

    pub fn last_frame(&self) -> Option<PresentedFrame> {
        self.last_frame.borrow().clone()
    }

    pub fn bounds(&self) -> Bounds<Pixels> {
        *self.bounds.borrow()
    }

    pub fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    fn present_frame(&self, frame: &PresentedFrame) -> Result<(), PresenterError> {
        // Only the Venus #G path publishes a Venus resource id. Native Mali/V3D
        // presenters have already flipped their own target; software has none.
        if let Presentation::VenusResource(gpu_res_id) = frame.presentation {
            self.present_venus(gpu_res_id, frame.width, frame.height, None)?;
        }
        self.last_frame.replace(Some(frame.clone()));
        Ok(())
    }

    fn sync_viewport_rows(&self) {
        if let Some(line_height) = self.line_height.get() {
            let rows = (self.bounds().size.height.0 / line_height).floor().max(0.0) as u64;
            self.set_viewport_rows(rows);
        }
    }

    fn device_rect(&self, bounds: Bounds<Pixels>) -> Rectangle {
        let scale = self.scale_factor;
        Rectangle::from_coords(
            (bounds.origin.x.0 * scale).round() as i32,
            (bounds.origin.y.0 * scale).round() as i32,
            (bounds.max_x().0 * scale).round() as i32,
            (bounds.max_y().0 * scale).round() as i32,
        )
    }
}

impl PlatformWindow for R9Window {
    fn window_id(&self) -> u32 {
        self.id
    }

    fn bounds(&self) -> Bounds<Pixels> {
        self.bounds()
    }

    fn scale_factor(&self) -> f32 {
        self.scale_factor
    }

    fn resize(&self, size: Size<Pixels>) -> io::Result<()> {
        self.resize(size)
    }

    fn draw(&self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        self.draw(scene)
    }

    fn uses_gpu(&self) -> bool {
        self.uses_gpu()
    }
}

fn presenter_to_io(err: PresenterError) -> io::Error {
    io::Error::other(err)
}
