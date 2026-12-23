//! `R9Platform`: displays, windows, `/dev/snarf` clipboard and the
//! automatic `#G` to `r9-draw` fallback.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::OpenOptions;
use std::io::{self, Write};
use std::rc::Rc;

use r9_draw::{Display, Rectangle};

use crate::display::R9Display;
use crate::geometry::Size;
use crate::presenter::GpuWindowFactory;
use crate::software::{SharedDisplay, SoftwareSurface};
use crate::window::R9Window;
use crate::wsys::{FsWsysBackend, WindowRequest, WsysBackend};

/// What the window should be called and how large it starts.
#[derive(Clone, Debug, PartialEq)]
pub struct WindowOptions {
    pub title: String,
    pub width: u32,
    pub height: u32,
    pub min_x: i32,
    pub min_y: i32,
    pub scale_factor: Option<f32>,
}

impl Default for WindowOptions {
    fn default() -> Self {
        Self {
            title: String::from("r9-gpui"),
            width: 800,
            height: 600,
            min_x: 0,
            min_y: 0,
            scale_factor: None,
        }
    }
}

impl WindowOptions {
    pub fn new(title: impl Into<String>, width: u32, height: u32) -> Self {
        Self { title: title.into(), width, height, ..Self::default() }
    }
}

/// A clipboard payload; Plan 9 has one text snarf buffer.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ClipboardItem {
    text: String,
}

impl ClipboardItem {
    pub fn new_string(text: impl Into<String>) -> Self {
        Self { text: text.into() }
    }

    pub fn text(&self) -> String {
        self.text.clone()
    }

    pub fn as_str(&self) -> &str {
        &self.text
    }
}

/// Whether the platform has a usable `#G` factory.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum GpuStatus {
    Venus,
    SoftwareFallback,
}

/// The GPUI-shaped platform surface.
pub trait Platform {
    fn displays(&self) -> Vec<R9Display>;
    fn primary_display(&self) -> Option<R9Display>;
    fn open_window(&self, options: WindowOptions) -> io::Result<Rc<R9Window>>;
    fn read_clipboard(&self) -> io::Result<Option<ClipboardItem>>;
    fn write_clipboard(&self, item: &ClipboardItem) -> io::Result<()>;
    fn gpu_status(&self) -> GpuStatus;
}

/// The Plan r9 platform root.
pub struct R9Platform {
    label: String,
    backend: Rc<dyn WsysBackend>,
    surface: Rc<dyn SoftwareSurface>,
    gpu_factory: Option<Rc<dyn GpuWindowFactory>>,
    primary_display: R9Display,
    windows: RefCell<BTreeMap<u32, Rc<R9Window>>>,
}

impl R9Platform {
    /// Connect to `/dev/draw` and `/dev/wsys` with no GPU factory.  Callers
    /// that have a `#G` transport use [`R9Platform::with_parts`] with a
    /// [`VenusWindowFactory`](crate::gpu::VenusWindowFactory).
    pub fn new(label: &str) -> io::Result<Self> {
        Self::connect(label, None)
    }

    /// Connect to the namespace and attach an optional `#G` factory.
    pub fn connect(label: &str, gpu_factory: Option<Rc<dyn GpuWindowFactory>>) -> io::Result<Self> {
        let display = Display::connect()?;
        let screen = display.screen_rect();
        let surface: Rc<dyn SoftwareSurface> = Rc::new(SharedDisplay::new(display));
        let backend: Rc<dyn WsysBackend> = Rc::new(FsWsysBackend::new());
        let primary = R9Display::from_rect(0, screen);
        Ok(Self::with_parts(label, backend, surface, gpu_factory, primary))
    }

    /// Build from injected seams.  `gpu_factory == None` is the automatic
    /// software fallback for a namespace without `#G`.
    pub fn with_parts(
        label: &str,
        backend: Rc<dyn WsysBackend>,
        surface: Rc<dyn SoftwareSurface>,
        gpu_factory: Option<Rc<dyn GpuWindowFactory>>,
        primary_display: R9Display,
    ) -> Self {
        Self {
            label: label.to_owned(),
            backend,
            surface,
            gpu_factory,
            primary_display,
            windows: RefCell::new(BTreeMap::new()),
        }
    }

    pub fn label(&self) -> &str {
        &self.label
    }

    pub fn backend(&self) -> &Rc<dyn WsysBackend> {
        &self.backend
    }

    pub fn gpu_status(&self) -> GpuStatus {
        if self.gpu_factory.is_some() { GpuStatus::Venus } else { GpuStatus::SoftwareFallback }
    }

    pub fn open_window(&self, options: WindowOptions) -> io::Result<Rc<R9Window>> {
        let scale = options.scale_factor.unwrap_or_else(|| self.primary_display.scale_factor());
        let width = options.width.max(1);
        let height = options.height.max(1);
        // The primary display's origin is the window's content origin in
        // screen coordinates (rio's /dev/mouse records are screen-absolute).
        let origin = self.primary_display.bounds().origin;
        let origin_x = (origin.x.0 * scale).round() as i32;
        let origin_y = (origin.y.0 * scale).round() as i32;
        let min_x = options.min_x + origin_x;
        let min_y = options.min_y + origin_y;
        let rect = Rectangle::from_coords(
            min_x,
            min_y,
            min_x + (width as f32 * scale).round() as i32,
            min_y + (height as f32 * scale).round() as i32,
        );
        let request = WindowRequest::new(options.title.clone(), rect);
        let handle = self.backend.create_window(&request)?;
        let display = R9Display::with_scale(handle.id, handle.rect, scale);
        let window = Rc::new(R9Window::new(
            handle.id,
            display,
            Rc::clone(&self.backend),
            Rc::clone(&self.surface),
            self.gpu_factory.as_ref().map(Rc::clone),
        ));
        self.windows.borrow_mut().insert(handle.id, Rc::clone(&window));
        Ok(window)
    }

    pub fn window(&self, id: u32) -> Option<Rc<R9Window>> {
        self.windows.borrow().get(&id).cloned()
    }

    pub fn windows(&self) -> Vec<Rc<R9Window>> {
        self.windows.borrow().values().cloned().collect()
    }

    pub fn read_clipboard(&self) -> io::Result<Option<ClipboardItem>> {
        let text = self.backend.read_snarf()?;
        if text.is_empty() { Ok(None) } else { Ok(Some(ClipboardItem::new_string(text))) }
    }

    pub fn write_clipboard(&self, item: &ClipboardItem) -> io::Result<()> {
        self.backend.write_snarf(item.as_str())
    }

    /// Open a URL through Plan 9's plumber.
    pub fn open_url(&self, url: &str) {
        let Ok(mut file) = OpenOptions::new().write(true).open("/mnt/plumb/send") else {
            return;
        };
        let packet = format!("{}\n\n/\ntext\n\n{}\n{}", self.label, url.len(), url);
        let _ = file.write_all(packet.as_bytes());
    }

    pub fn close_all(&self) {
        for window in self.windows.borrow().values() {
            window.close();
        }
        self.windows.borrow_mut().clear();
    }

    pub fn primary_display(&self) -> R9Display {
        self.primary_display.clone()
    }

    pub fn pitch(&self) -> Size<u32> {
        self.primary_display.device_size()
    }
}

impl Platform for R9Platform {
    fn displays(&self) -> Vec<R9Display> {
        vec![self.primary_display.clone()]
    }

    fn primary_display(&self) -> Option<R9Display> {
        Some(self.primary_display.clone())
    }

    fn open_window(&self, options: WindowOptions) -> io::Result<Rc<R9Window>> {
        R9Platform::open_window(self, options)
    }

    fn read_clipboard(&self) -> io::Result<Option<ClipboardItem>> {
        R9Platform::read_clipboard(self)
    }

    fn write_clipboard(&self, item: &ClipboardItem) -> io::Result<()> {
        R9Platform::write_clipboard(self, item)
    }

    fn gpu_status(&self) -> GpuStatus {
        R9Platform::gpu_status(self)
    }
}

impl Drop for R9Platform {
    fn drop(&mut self) {
        self.close_all();
    }
}
