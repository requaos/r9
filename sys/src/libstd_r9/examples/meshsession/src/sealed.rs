//! A byte stream sealed under the session: `r9term-proto`'s
//! [`SealedAeadMux`] packets (the 28-byte header, header MAC, ChaCha body,
//! payload MAC, per-lane sequence numbers and replay window), one lane byte
//! before each, as cpusrv's sealed lanes travel.
//!
//! Each direction is its own mux and key chain.  A data packet is a
//! raw byte chunk under opcode 118 on the metadata lane, without a 9P
//! `Twrite` parameter block; a `Tclunk` frame with no body
//! is the writer's end of file; a `Tflush` frame with no body is a re-key:
//! the writer moves to the next key after sending it, the reader after
//! reading it, so nothing in flight is ever opened under the wrong key.
//! Every packet carries tag 1: `9P2000.aead` refuses tag 0, and a byte
//! stream has no requests to tell apart.
//! A direction re-keys after [`SealedStream::REKEY_AFTER`] packets, or
//! sooner when the mux says its sequence space is near its end.
//!
//! A [`Guard`] (the live CRL check, [`crate::crl`]) runs before every packet
//! in either direction; once it refuses, that half zeroizes its keys and
//! stays closed.

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::sync::Arc;

use crypto::lane::{Direction, MeshLane};
use crypto::mac::{Blake3, blake3_keyed};
use r9term_proto::mux::{SealedAeadMux, read_lane_frame, write_lane_frame};
use zeroize::Zeroizing;

use crate::Role;

const DATA: u8 = 118;
const REKEY: u8 = 108;
const CLOSE: u8 = 120;
const LANE: MeshLane = MeshLane::Metadata;
/// Header, header MAC and payload MAC.
const OVERHEAD: usize = 28 + 16 + 32;

struct Chain {
    secret: Zeroizing<[u8; 32]>,
    h: [u8; 32],
    generation: u32,
    tx: Direction,
    rx: Direction,
    msize: u32,
}

impl Chain {
    fn mux(&self) -> SealedAeadMux {
        SealedAeadMux::bootstrap_byte_stream(&self.secret, &self.h, self.tx, self.rx, self.msize)
    }

    fn advance(&mut self) -> SealedAeadMux {
        let mut msg = b"r9mesh rekey".to_vec();
        msg.extend_from_slice(&self.generation.to_le_bytes());
        let next = blake3_keyed(&self.secret, &msg);
        let mut h = Blake3::new();
        h.update(b"r9mesh rekey");
        h.update(&self.h);
        h.update(&self.generation.to_le_bytes());
        self.h = h.finalize();
        *self.secret = next;
        self.generation += 1;
        self.mux()
    }
}

/// A per-packet admission check: `Err` closes the stream.
pub type Guard = Arc<dyn Fn() -> Result<(), String> + Send + Sync>;

fn refused(why: String) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, format!("sealed stream: {why}"))
}

fn invalid(e: impl std::fmt::Debug) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, format!("sealed stream: {e:?}"))
}

/// The reading half.
pub struct SealedReader<R> {
    inner: R,
    mux: SealedAeadMux,
    chain: Chain,
    buf: Vec<u8>,
    pending: Vec<u8>,
    at: usize,
    eof: bool,
    failed: bool,
    guard: Option<Guard>,
}

/// The writing half.
pub struct SealedWriter<W> {
    inner: W,
    mux: SealedAeadMux,
    chain: Chain,
    buf: Vec<u8>,
    sent: u64,
    rekey_after: u64,
    closed: bool,
    guard: Option<Guard>,
}

/// Both halves.
pub struct SealedStream<R, W> {
    pub reader: SealedReader<R>,
    pub writer: SealedWriter<W>,
}

/// A sealed stream as one `Read + Write` duplex, for synchronous 9P servers
/// and clients that own both directions of a connection.
pub struct SealedDuplex<R, W> {
    reader: SealedReader<R>,
    writer: SealedWriter<W>,
}

impl<R, W> SealedDuplex<R, W> {
    pub fn new(reader: SealedReader<R>, writer: SealedWriter<W>) -> Self {
        Self { reader, writer }
    }

    /// Run `guard` before every packet, both ways.
    pub fn guarded(mut self, guard: Guard) -> Self {
        self.reader.guard = Some(Arc::clone(&guard));
        self.writer.guard = Some(guard);
        self
    }

    pub fn into_parts(self) -> (SealedReader<R>, SealedWriter<W>) {
        (self.reader, self.writer)
    }
}

impl<R: Read, W: Write> Read for SealedDuplex<R, W> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        self.reader.read(out)
    }
}

impl<R, W: Write> Write for SealedDuplex<R, W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.writer.write(data)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.writer.flush()
    }
}

impl<R: Read, W: Write> SealedStream<R, W> {
    /// Packets a direction sends before it re-keys.
    pub const REKEY_AFTER: u64 = 1 << 32;

    pub fn new(
        role: Role,
        secret: &[u8; 32],
        h0: &[u8; 32],
        msize: u32,
        r: R,
        w: W,
    ) -> Self {
        let (mine, theirs) = match role {
            Role::Client => (Direction::ClientToServer, Direction::ServerToClient),
            Role::Server => (Direction::ServerToClient, Direction::ClientToServer),
        };
        let msize = msize.max(4096);
        let chain = |tx, rx| Chain {
            secret: Zeroizing::new(*secret),
            h: *h0,
            generation: 0,
            tx,
            rx,
            msize,
        };
        // Both halves seal as `mine` and open as `theirs`; each uses one side.
        let wchain = chain(mine, theirs);
        let rchain = chain(mine, theirs);
        let (wmux, rmux) = (wchain.mux(), rchain.mux());
        SealedStream {
            reader: SealedReader {
                inner: r,
                mux: rmux,
                chain: rchain,
                buf: vec![0u8; msize as usize],
                pending: Vec::new(),
                at: 0,
                eof: false,
                failed: false,
                guard: None,
            },
            writer: SealedWriter {
                inner: w,
                mux: wmux,
                chain: wchain,
                buf: vec![0u8; msize as usize],
                sent: 0,
                rekey_after: Self::REKEY_AFTER,
                closed: false,
                guard: None,
            },
        }
    }

    /// Run `guard` before every packet, both ways.
    pub fn guarded(mut self, guard: Guard) -> Self {
        self.reader.guard = Some(Arc::clone(&guard));
        self.writer.guard = Some(guard);
        self
    }

    /// The two halves, for a thread each.
    pub fn split(self) -> (SealedReader<R>, SealedWriter<W>) {
        (self.reader, self.writer)
    }

    /// One synchronous duplex over the same sealed session.
    pub fn into_duplex(self) -> SealedDuplex<R, W> {
        SealedDuplex::new(self.reader, self.writer)
    }
}

impl<W: Write> SealedWriter<W> {
    /// Re-key after `n` packets instead of [`SealedStream::REKEY_AFTER`].
    pub fn set_rekey_after(&mut self, n: u64) {
        self.rekey_after = n.max(1);
    }

    /// The writer's key generation.
    pub fn generation(&self) -> u32 {
        self.chain.generation
    }

    fn admit(&mut self) -> io::Result<()> {
        if let Some(Err(why)) = self.guard.as_ref().map(|g| g()) {
            self.closed = true;
            self.mux.zeroize_all();
            return Err(refused(why));
        }
        Ok(())
    }

    fn packet(&mut self, typ: u8, body: &[u8]) -> io::Result<()> {
        self.admit()?;
        let n =
            self.mux.seal(LANE, typ, 1, [0u8; 8], 0, &[], body, &mut self.buf).map_err(invalid)?;
        write_lane_frame(&mut self.inner, LANE, &self.buf[..n]).map_err(invalid)
    }

    fn data(&mut self, chunk: &[u8]) -> io::Result<()> {
        self.packet(DATA, chunk)?;
        self.sent += 1;
        if self.sent >= self.rekey_after || self.mux.needs_rekey() {
            self.packet(REKEY, &[])?;
            self.mux.zeroize_all();
            self.mux = self.chain.advance();
            self.sent = 0;
        }
        Ok(())
    }

    /// Send end of file: the peer's reads return 0 from here on.
    pub fn close_write(&mut self) -> io::Result<()> {
        if !self.closed {
            self.closed = true;
            self.packet(CLOSE, &[])?;
            self.inner.flush()?;
        }
        Ok(())
    }

    /// The wrapped writer.
    pub fn get_mut(&mut self) -> &mut W {
        &mut self.inner
    }
}

impl<W: Write> Write for SealedWriter<W> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        if self.closed {
            return Err(io::ErrorKind::BrokenPipe.into());
        }
        let max = self.chain.msize as usize - OVERHEAD - 64;
        for chunk in data.chunks(max) {
            self.data(chunk)?;
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

impl<W> Drop for SealedWriter<W> {
    fn drop(&mut self) {
        self.mux.zeroize_all();
    }
}

impl<R> Drop for SealedReader<R> {
    fn drop(&mut self) {
        self.mux.zeroize_all();
        self.pending.fill(0);
    }
}

impl<R: Read> SealedReader<R> {
    /// The reader's key generation.
    pub fn generation(&self) -> u32 {
        self.chain.generation
    }

    fn fill(&mut self) -> io::Result<()> {
        loop {
            let msize = self.chain.msize;
            let Some((lane, n)) =
                read_lane_frame(&mut self.inner, &mut self.buf, msize).map_err(invalid)?
            else {
                self.eof = true;
                return Ok(());
            };
            let (typ, body) = {
                let frame = self.mux.open(lane, &mut self.buf[..n]).map_err(invalid)?;
                (frame.header.typ, frame.body.to_vec())
            };
            if let Some(Err(why)) = self.guard.as_ref().map(|g| g()) {
                return Err(refused(why));
            }
            match typ {
                DATA if !body.is_empty() => {
                    self.pending = body;
                    self.at = 0;
                    return Ok(());
                }
                REKEY => {
                    self.mux.zeroize_all();
                    self.mux = self.chain.advance();
                }
                CLOSE => {
                    self.eof = true;
                    return Ok(());
                }
                other => return Err(invalid(format!("unexpected packet type {other}"))),
            }
        }
    }
}

impl<R: Read> Read for SealedReader<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if self.failed {
            return Err(invalid("closed after a bad packet"));
        }
        if self.at == self.pending.len() {
            if self.eof {
                return Ok(0);
            }
            if let Err(e) = self.fill() {
                self.failed = true;
                self.mux.zeroize_all();
                return Err(e);
            }
            if self.at == self.pending.len() {
                return Ok(0);
            }
        }
        let n = out.len().min(self.pending.len() - self.at);
        out[..n].copy_from_slice(&self.pending[self.at..self.at + n]);
        self.at += n;
        Ok(n)
    }
}
