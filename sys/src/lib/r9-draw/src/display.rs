//! The `/dev/draw` client connection and screen root.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::rc::Rc;

use crate::color::{Channel, Color};
use crate::font::Font;
use crate::geom::{Point, Rectangle, ZP};
use crate::image::Image;
use crate::wire::{self, DrawCtl};

/// The byte stream a [`Display`] writes draw opcodes to.
pub trait DrawTransport {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()>;

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl DrawTransport for Vec<u8> {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        self.extend_from_slice(bytes);
        Ok(())
    }
}

impl DrawTransport for File {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        Write::write_all(self, bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Write::flush(self)
    }
}

/// The transport behind `/dev/draw/new` (or its per-client `data` file).
pub struct FsDrawTransport {
    data: File,
}

impl FsDrawTransport {
    /// Open `/dev/draw/new`, read the 144-byte control record and keep the
    /// client's data channel.
    pub fn connect() -> io::Result<(Self, DrawCtl)> {
        let first_error = match OpenOptions::new().read(true).write(true).open("/dev/draw/new") {
            Ok(mut file) => {
                let mut ctl = [0u8; wire::CTL_LEN];
                file.read_exact(&mut ctl)?;
                let ctl = wire::parse_new_ctl(&ctl).map_err(io::Error::other)?;
                return Ok((Self { data: file }, ctl));
            }
            Err(err) => err,
        };

        let mut file = File::open("/dev/draw/new")?;
        let ctl = read_ctl(&mut file)?;
        let paths = [format!("/dev/draw/{}/data", ctl.client_id), "/dev/draw/data".to_string()];
        for path in paths {
            if let Ok(data) = OpenOptions::new().write(true).open(&path) {
                return Ok((Self { data }, ctl));
            }
        }
        Err(first_error)
    }
}

fn read_ctl(file: &mut File) -> io::Result<DrawCtl> {
    let mut ctl = [0u8; wire::CTL_LEN];
    file.read_exact(&mut ctl)?;
    wire::parse_new_ctl(&ctl).map_err(io::Error::other)
}

impl DrawTransport for FsDrawTransport {
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        Write::write_all(&mut self.data, bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        Write::flush(&mut self.data)
    }
}

/// A large clip bound used by off-screen images.
pub const BIG_COORD: i32 = 0x3FFF_FFFF;

/// The shared connection state behind a display and its images.
pub struct DisplayInner {
    transport: Box<dyn DrawTransport>,
    pending: Vec<u8>,
    next_id: u32,
    color_tiles: HashMap<u32, u32>,
    screen_rect: Rectangle,
    screen_channel: Channel,
}

impl DisplayInner {
    fn new(
        transport: Box<dyn DrawTransport>,
        screen_rect: Rectangle,
        screen_channel: Channel,
    ) -> Self {
        Self {
            transport,
            pending: Vec::with_capacity(4096),
            next_id: 10,
            color_tiles: HashMap::new(),
            screen_rect,
            screen_channel,
        }
    }

    pub(crate) fn next_id(&mut self) -> u32 {
        let id = self.next_id;
        self.next_id = self.next_id.saturating_add(1).max(10);
        id
    }

    pub(crate) fn queue(&mut self, bytes: &[u8]) -> io::Result<()> {
        const THRESHOLD: usize = 4096;
        if !self.pending.is_empty() && self.pending.len() + bytes.len() > THRESHOLD {
            self.flush_pending()?;
        }
        if bytes.len() >= THRESHOLD {
            self.transport.write_all(bytes)
        } else {
            self.pending.extend_from_slice(bytes);
            Ok(())
        }
    }

    pub(crate) fn flush_pending(&mut self) -> io::Result<()> {
        if self.pending.is_empty() {
            return Ok(());
        }
        self.transport.write_all(&self.pending)?;
        self.pending.clear();
        Ok(())
    }

    pub(crate) fn color_tile(&mut self, color: Color) -> io::Result<u32> {
        if let Some(id) = self.color_tiles.get(&color.0) {
            return Ok(*id);
        }
        let id = self.next_id();
        let rect = Rectangle::from_coords(0, 0, 1, 1);
        let clipr = Rectangle::from_coords(-BIG_COORD, -BIG_COORD, BIG_COORD, BIG_COORD);
        let packet = wire::encode_alloc(id, 0, self.screen_channel, true, rect, clipr, color.0);
        self.queue(&packet)?;
        self.color_tiles.insert(color.0, id);
        Ok(id)
    }
}

impl Drop for DisplayInner {
    fn drop(&mut self) {
        let ids: Vec<u32> = self.color_tiles.drain().map(|(_, id)| id).collect();
        for id in ids {
            let _ = self.queue(&wire::encode_free(id));
        }
        let _ = self.queue(&wire::encode_flush());
        let _ = self.flush_pending();
        let _ = self.transport.flush();
    }
}

/// A connection to the draw server, generic over its transport for host
/// testing.
pub struct Display<T: DrawTransport + 'static> {
    inner: Rc<RefCell<DisplayInner>>,
    pub screen: Image,
    pub default_font: Font,
    _transport: PhantomData<T>,
}

impl<T: DrawTransport + 'static> Display<T> {
    /// Wrap a transport with an already-known screen rectangle and channel.
    pub fn new(transport: T, screen_rect: Rectangle, screen_channel: Channel) -> Self {
        let inner = Rc::new(RefCell::new(DisplayInner::new(
            Box::new(transport),
            screen_rect,
            screen_channel,
        )));
        let screen = Image::screen(inner.clone(), screen_rect, screen_channel);
        Self { inner, screen, default_font: Font::builtin_8x16(), _transport: PhantomData }
    }

    /// Wrap a transport and the control record read from `/dev/draw/new`.
    pub fn from_ctl(transport: T, ctl: DrawCtl) -> Self {
        let mut display = Self::new(transport, ctl.rect, ctl.channel);
        display.screen.clipr = ctl.clipr;
        display
    }

    /// The screen rectangle.
    pub fn screen_rect(&self) -> Rectangle {
        self.screen.rect
    }

    /// The display channel.
    pub fn channel(&self) -> Channel {
        self.screen.channel
    }

    /// Allocate an off-screen image and return its RAII handle.
    pub fn alloc_image(
        &mut self,
        rect: Rectangle,
        channel: Channel,
        replicated: bool,
        color: Color,
    ) -> io::Result<Image> {
        if rect.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "empty image rectangle"));
        }
        let clipr = Rectangle::from_coords(-BIG_COORD, -BIG_COORD, BIG_COORD, BIG_COORD);
        let mut inner = self.inner.borrow_mut();
        let id = inner.next_id();
        let packet = wire::encode_alloc(id, 0, channel, replicated, rect, clipr, color.0);
        inner.queue(&packet)?;
        drop(inner);
        Ok(Image::owned(self.inner.clone(), id, rect, channel, replicated))
    }

    /// Update the screen rectangle after a `rio` resize event.
    pub fn resize_screen(&mut self, rect: Rectangle) {
        self.screen.rect = rect;
        self.screen.clipr = rect;
        self.inner.borrow_mut().screen_rect = rect;
    }

    /// Queue `'v'` and flush the transport.
    pub fn flush(&self) -> io::Result<()> {
        let mut inner = self.inner.borrow_mut();
        inner.flush_pending()?;
        inner.transport.write_all(&wire::encode_flush())?;
        inner.transport.flush()
    }

    /// Write an arbitrary encoded opcode stream through the same queue.
    pub fn write_opcodes(&self, bytes: &[u8]) -> io::Result<()> {
        self.inner.borrow_mut().queue(bytes)
    }

    /// Fill a screen rectangle using the display's tile cache.
    pub fn fill_screen(&self, r: Rectangle, color: Color) -> io::Result<()> {
        let mut inner = self.inner.borrow_mut();
        let tile = inner.color_tile(color)?;
        let packet = wire::encode_draw(0, tile, 0, r, ZP);
        inner.queue(&packet)
    }

    /// Composite an image onto the screen.
    pub fn draw_screen(
        &self,
        r: Rectangle,
        src: &Image,
        mask: Option<&Image>,
        p0: Point,
    ) -> io::Result<()> {
        let mask_id = mask.map_or(0, Image::id);
        let packet = wire::encode_draw(0, src.id(), mask_id, r, p0);
        self.inner.borrow_mut().queue(&packet)
    }
}

impl Display<FsDrawTransport> {
    /// Connect to the namespace's `/dev/draw`.
    pub fn connect() -> io::Result<Self> {
        let (transport, ctl) = FsDrawTransport::connect()?;
        Ok(Self::from_ctl(transport, ctl))
    }

    /// Compatibility spelling for graphical clients.
    pub fn init(_label: &str) -> io::Result<Self> {
        Self::connect()
    }
}
