//! Compositor-managed presentation: the ctl verb writer, the read-only
//! `<cid>/damage` stream and the `composite on` probe.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::rc::Rc;

use crate::geom::Rectangle;
use crate::wire::{self, DAMAGE_RECORD_LEN, DrawCtl};

/// The per-client `/dev/draw/<cid>` files the composite protocol touches.
pub trait DrawFiles {
    /// Open `<cid>/damage` for reading.
    fn open_damage(&mut self, client_id: u32) -> io::Result<Box<dyn Read>>;
    /// Write one message to `<cid>/ctl`.
    fn write_ctl(&mut self, client_id: u32, bytes: &[u8]) -> io::Result<()>;
    /// Re-read the 144-byte ctl record (after `'n'`, it describes that image).
    fn read_ctl(&mut self, client_id: u32) -> io::Result<DrawCtl>;
}

/// The real `/dev/draw` namespace.  Reads use the ctl fd held since
/// `/dev/draw/new` was opened, as libdraw does; Plan 9 refuses a second open.
#[derive(Debug)]
pub struct DevDrawFiles {
    ctl: Option<Rc<File>>,
    dir: PathBuf,
    verbs_on_ctl: bool,
    verbs: Option<File>,
}

impl Default for DevDrawFiles {
    fn default() -> Self {
        Self { ctl: None, dir: PathBuf::from("/dev/draw"), verbs_on_ctl: false, verbs: None }
    }
}

impl DevDrawFiles {
    /// Hold `ctl`, the descriptor `/dev/draw/new` returned.
    pub fn with_ctl(ctl: File) -> Self {
        Self::shared(Rc::new(ctl), PathBuf::from("/dev/draw"), false)
    }

    pub(crate) fn shared(ctl: Rc<File>, dir: PathBuf, verbs_on_ctl: bool) -> Self {
        Self { ctl: Some(ctl), dir, verbs_on_ctl, verbs: None }
    }

    fn ctl_fd(&self) -> io::Result<&File> {
        self.ctl
            .as_deref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "no draw ctl descriptor"))
    }
}

impl DrawFiles for DevDrawFiles {
    fn open_damage(&mut self, client_id: u32) -> io::Result<Box<dyn Read>> {
        Ok(Box::new(File::open(self.dir.join(client_id.to_string()).join("damage"))?))
    }

    fn write_ctl(&mut self, client_id: u32, bytes: &[u8]) -> io::Result<()> {
        if self.verbs_on_ctl {
            if bytes.len() == 4 {
                let msg = "a 4-byte ctl write is an image id, not a verb";
                return Err(io::Error::new(io::ErrorKind::InvalidInput, msg));
            }
            return (&mut self.ctl_fd()?).write_all(bytes);
        }
        // Older kernels take draw data on `new`: verbs need the `ctl` node, opened once.
        if self.verbs.is_none() {
            let path = self.dir.join(client_id.to_string()).join("ctl");
            self.verbs = Some(OpenOptions::new().read(true).write(true).open(path)?);
        }
        self.verbs.as_mut().expect("opened above").write_all(bytes)
    }

    fn read_ctl(&mut self, _client_id: u32) -> io::Result<DrawCtl> {
        let mut ctl = self.ctl_fd()?;
        ctl.seek(SeekFrom::Start(0))?;
        let mut record = [0u8; wire::CTL_LEN];
        ctl.read_exact(&mut record)?;
        wire::parse_new_ctl(&record).map_err(io::Error::other)
    }
}

/// The outcome of [`crate::Display::enable_composite`].
pub enum CompositeSupport {
    /// The kernel composites; poll the reader for owner-coordinate damage.
    Enabled(DamageReader),
    /// Old kernel or refused verb; keep legacy mirroring.  Holds the reason.
    Unsupported(String),
}

/// Max kernel snapshot: 32 coalesced rects.
const READ_CHUNK: usize = 32 * DAMAGE_RECORD_LEN;

/// Decodes `<cid>/damage`, carrying partial records between reads.
pub struct DamageReader {
    src: Box<dyn Read>,
    buf: Vec<u8>,
    carry: Vec<u8>,
}

impl DamageReader {
    pub fn new(src: impl Read + 'static) -> Self {
        Self { src: Box::new(src), buf: vec![0; READ_CHUNK], carry: Vec::new() }
    }

    /// Drain pending damage; empty when clean.  Reads stop at a 0-byte read or
    /// once the stream sits on a record boundary.
    pub fn poll(&mut self) -> io::Result<Vec<Rectangle>> {
        loop {
            let n = match self.src.read(&mut self.buf) {
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            if n == 0 {
                break;
            }
            self.carry.extend_from_slice(&self.buf[..n]);
            if self.carry.len().is_multiple_of(DAMAGE_RECORD_LEN) {
                break;
            }
        }
        let whole = self.carry.len() - self.carry.len() % DAMAGE_RECORD_LEN;
        if whole == 0 {
            return Ok(Vec::new());
        }
        let rects = wire::decode_damage(&self.carry[..whole]).map_err(io::Error::other)?;
        self.carry.drain(..whole);
        Ok(rects)
    }
}
