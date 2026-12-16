//! The `/dev/draw` client connection and screen root.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::marker::PhantomData;
use std::rc::Rc;

use crate::color::{Channel, Color, GREY8};
use crate::damage::{CompositeSupport, DamageReader, DevDrawFiles, DrawFiles};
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
    opaque: Option<u32>,
    screen_rect: Rectangle,
    screen_channel: Channel,
    client_id: Option<u32>,
    files: Box<dyn DrawFiles>,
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
            opaque: None,
            screen_rect,
            screen_channel,
            client_id: None,
            files: Box::new(DevDrawFiles),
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

    /// libdraw's `display->opaque`: a 1×1 replicated white mask, since id 0
    /// is the screen image and never means "no mask".
    pub(crate) fn opaque_mask(&mut self) -> io::Result<u32> {
        if let Some(id) = self.opaque {
            return Ok(id);
        }
        let id = self.next_id();
        let rect = Rectangle::from_coords(0, 0, 1, 1);
        let clipr = Rectangle::from_coords(-BIG_COORD, -BIG_COORD, BIG_COORD, BIG_COORD);
        let packet = wire::encode_alloc(id, 0, GREY8, true, rect, clipr, Color::WHITE.0);
        self.queue(&packet)?;
        self.opaque = Some(id);
        Ok(id)
    }

    pub(crate) fn mask_or_opaque(&mut self, mask: Option<&Image>) -> io::Result<u32> {
        match mask {
            Some(mask) => Ok(mask.id()),
            None => self.opaque_mask(),
        }
    }
}

impl Drop for DisplayInner {
    fn drop(&mut self) {
        let mut ids: Vec<u32> = self.color_tiles.drain().map(|(_, id)| id).collect();
        ids.extend(self.opaque.take());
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
        display.inner.borrow_mut().client_id = Some(ctl.client_id);
        display
    }

    /// The `/dev/draw/<cid>` client id, known for any connection built from a ctl record.
    pub fn client_id(&self) -> Option<u32> {
        self.inner.borrow().client_id
    }

    /// Replace the per-client file access (host tests inject a fake).
    pub fn set_draw_files(&mut self, files: impl DrawFiles + 'static) {
        self.inner.borrow_mut().files = Box::new(files);
    }

    /// Write one message to this client's `ctl` (opened ORDWR).
    pub fn ctl_write(&self, msg: &str) -> io::Result<()> {
        let mut inner = self.inner.borrow_mut();
        let cid = inner.client_id.ok_or_else(no_client_id)?;
        inner.files.write_ctl(cid, msg.as_bytes())
    }

    /// Probe and enable compositor-managed presentation; call before the first
    /// [`Self::publish_named`].  Opens `damage` first, then writes `composite on`.
    pub fn enable_composite(&self) -> io::Result<CompositeSupport> {
        let mut inner = self.inner.borrow_mut();
        let cid = inner.client_id.ok_or_else(no_client_id)?;
        let damage = match inner.files.open_damage(cid) {
            Ok(damage) => damage,
            Err(e) => return Ok(CompositeSupport::Unsupported(format!("damage: {e}"))),
        };
        if let Err(e) = inner.files.write_ctl(cid, wire::COMPOSITE_ON.as_bytes()) {
            return Ok(CompositeSupport::Unsupported(format!("composite on: {e}")));
        }
        Ok(CompositeSupport::Enabled(DamageReader::new(damage)))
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
        let mask = inner.opaque_mask()?;
        let packet = wire::encode_draw(self.screen.id, tile, mask, r, ZP);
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
        let mut inner = self.inner.borrow_mut();
        let mask_id = inner.mask_or_opaque(mask)?;
        let packet = wire::encode_draw(self.screen.id, src.id(), mask_id, r, p0);
        inner.queue(&packet)
    }

    /// Publish an image under a global `/dev/draw` name (`b'N'`).
    pub fn publish_named(&self, img: &Image, name: &str) -> io::Result<()> {
        let packet = wire::encode_named_define(img.id(), true, name).map_err(io::Error::other)?;
        let mut inner = self.inner.borrow_mut();
        inner.queue(&packet)?;
        inner.flush_pending()
    }

    /// Withdraw a previously published global `/dev/draw` name (`b'N'`).
    pub fn unpublish_named(&self, img: &Image, name: &str) -> io::Result<()> {
        let packet = wire::encode_named_define(img.id(), false, name).map_err(io::Error::other)?;
        let mut inner = self.inner.borrow_mut();
        inner.queue(&packet)?;
        inner.flush_pending()
    }
}

impl Display<FsDrawTransport> {
    /// Connect to the namespace's `/dev/draw`, automatically attaching to
    /// `/dev/winname` when running inside a `rio` window.
    pub fn connect() -> io::Result<Self> {
        let (mut transport, ctl) = FsDrawTransport::connect()?;
        if let Ok(raw) = std::fs::read_to_string("/dev/winname") {
            let winname = raw.trim();
            if !winname.is_empty() {
                let win_id = 1u32;
                let attach = wire::encode_named_attach(win_id, winname).map_err(io::Error::other)?;
                transport.write_all(&attach)?;
                transport.flush()?;
                let mut ctl_file = File::open(format!("/dev/draw/{}/ctl", ctl.client_id))?;
                let win_ctl = read_ctl(&mut ctl_file)?;
                let mut inner_state =
                    DisplayInner::new(Box::new(transport), win_ctl.rect, win_ctl.channel);
                inner_state.client_id = Some(ctl.client_id);
                let inner = Rc::new(RefCell::new(inner_state));
                let screen = Image::named_screen(
                    inner.clone(),
                    win_id,
                    win_ctl.rect,
                    win_ctl.clipr,
                    win_ctl.channel,
                );
                return Ok(Self {
                    inner,
                    screen,
                    default_font: Font::builtin_8x16(),
                    _transport: PhantomData,
                });
            }
        }
        Ok(Self::from_ctl(transport, ctl))
    }

    /// Connect directly to the root `/dev/draw` screen, ignoring `/dev/winname`.
    pub fn connect_root() -> io::Result<Self> {
        let (transport, ctl) = FsDrawTransport::connect()?;
        Ok(Self::from_ctl(transport, ctl))
    }

    /// Re-attach to `/dev/winname` after a `rio` window resize (`'r'` mouse record).
    pub fn reattach_winname(&mut self) -> io::Result<Rectangle> {
        let raw = std::fs::read_to_string("/dev/winname")?;
        let winname = raw.trim();
        if winname.is_empty() {
            return Err(io::Error::new(io::ErrorKind::InvalidData, "empty /dev/winname"));
        }
        let (new_id, client_id) = {
            let mut inner = self.inner.borrow_mut();
            (inner.next_id(), inner.client_id)
        };
        let attach = wire::encode_named_attach(new_id, winname).map_err(io::Error::other)?;
        {
            let mut inner = self.inner.borrow_mut();
            inner.queue(&attach)?;
            inner.flush_pending()?;
            inner.transport.flush()?;
        }
        // Prefer the attached image's clip rectangle over the window bounds.
        let (win_rect, win_clipr, channel) = if let Some(cid) = client_id
            && let Ok(mut ctl_file) = File::open(format!("/dev/draw/{cid}/ctl"))
            && let Ok(win_ctl) = read_ctl(&mut ctl_file)
        {
            (win_ctl.rect, win_ctl.clipr, win_ctl.channel)
        } else {
            let r = parse_window_file().unwrap_or(self.screen.rect);
            (r, r, self.screen.channel)
        };
        let old = std::mem::replace(
            &mut self.screen,
            Image::named_screen(self.inner.clone(), new_id, win_rect, win_clipr, channel),
        );
        drop(old);
        self.inner.borrow_mut().screen_rect = win_rect;
        Ok(win_rect)
    }

    /// Compatibility spelling for graphical clients.
    pub fn init(_label: &str) -> io::Result<Self> {
        Self::connect()
    }
}

fn no_client_id() -> io::Error {
    io::Error::new(io::ErrorKind::NotConnected, "draw connection has no client id")
}

fn parse_window_file() -> Option<Rectangle> {
    let text = std::fs::read_to_string("/dev/window").ok()?;
    let nums: Vec<i32> = text.split_whitespace().filter_map(|w| w.parse().ok()).collect();
    if nums.len() >= 4 {
        Some(Rectangle::from_coords(nums[0], nums[1], nums[2], nums[3]))
    } else {
        None
    }
}
