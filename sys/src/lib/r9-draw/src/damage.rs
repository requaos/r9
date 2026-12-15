//! Compositor-managed presentation: the `<cid>/ctl` writer, the read-only
//! `<cid>/damage` stream and the `composite on` probe.

use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};

use crate::geom::Rectangle;
use crate::wire::{self, DAMAGE_RECORD_LEN};

/// The per-client `/dev/draw/<cid>` files the composite protocol touches.
pub trait DrawFiles {
    /// Open `<cid>/damage` for reading.
    fn open_damage(&mut self, client_id: u32) -> io::Result<Box<dyn Read>>;
    /// Write one message to `<cid>/ctl`.
    fn write_ctl(&mut self, client_id: u32, bytes: &[u8]) -> io::Result<()>;
}

/// The real `/dev/draw` namespace.
#[derive(Clone, Copy, Debug, Default)]
pub struct DevDrawFiles;

impl DrawFiles for DevDrawFiles {
    fn open_damage(&mut self, client_id: u32) -> io::Result<Box<dyn Read>> {
        Ok(Box::new(File::open(format!("/dev/draw/{client_id}/damage"))?))
    }

    fn write_ctl(&mut self, client_id: u32, bytes: &[u8]) -> io::Result<()> {
        // The kernel refuses ctl verbs on an OREAD handle.
        let mut ctl =
            OpenOptions::new().read(true).write(true).open(format!("/dev/draw/{client_id}/ctl"))?;
        ctl.write_all(bytes)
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
