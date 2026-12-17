//! Explicit IS-4 transports. One conversation per stream, never auto-detect
//! a dialect. Callers must set a timeout on blocking I/O and close on error.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use r9_9p::{IO_HDR_SZ, client::Client};
use r9_identity_transport::MAX_RPC;
pub use r9_identity_transport::{Body, Kind, Rpc, ServerDone, server_done};

mod auth;
mod raw;
#[cfg(all(test, unix))]
mod tests;

/// Absolute deadline, including time inside protocol callbacks. Check between
/// short reads/writes as well as after the last I/O before returning a result.
pub struct Exchange<'a, S> {
    stream: S,
    deadline: Instant,
    cancelled: &'a AtomicBool,
}

impl<'a, S> Exchange<'a, S> {
    pub fn new(stream: S, deadline: Instant, cancelled: &'a AtomicBool) -> Self {
        Self { stream, deadline, cancelled }
    }

    fn check(&self) -> io::Result<()> {
        if self.cancelled.load(Ordering::Acquire) {
            return Err(io::Error::other("identity transfer cancelled"));
        }
        if Instant::now() >= self.deadline {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(())
    }

    fn active(&self) -> Result<(), String> {
        self.check().map_err(|e| e.to_string())
    }
}

impl<S: Read> Read for Exchange<'_, S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        let n = self.stream.read(buf)?;
        self.check()?;
        Ok(n)
    }
}

impl<S: Write> Write for Exchange<'_, S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.check()?;
        let n = self.stream.write(buf)?;
        self.check()?;
        Ok(n)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.check()?;
        self.stream.flush()?;
        self.check()
    }
}

pub type RpcResult<F> = Result<Rpc<F>, &'static str>;

/// Atomic file RPCs: a short write is a failed request, never a second command.
pub fn file_rpc<S: Read + Write>(
    mut file: S,
    io_limit: usize,
) -> RpcResult<impl FnMut(&[u8]) -> Result<Vec<u8>, String>> {
    Rpc::new(
        move |line: &[u8]| {
            if file.write(line).map_err(|e| e.to_string())? != line.len() {
                return Err("short factotum write".into());
            }
            let mut reply = vec![0; io_limit.min(MAX_RPC)];
            let n = file.read(&mut reply).map_err(|e| e.to_string())?;
            reply.truncate(n);
            Ok(reply)
        },
        io_limit,
    )
}

/// Pass the msize returned by `version`: `Client::msize` rounds up to 256.
/// The file server reserves IO_HDR_SZ in both directions.
pub fn fid_rpc<S: Read + Write>(
    client: &mut Client<S>,
    fid: u32,
    negotiated_msize: u32,
    iounit: u32,
) -> RpcResult<impl FnMut(&[u8]) -> Result<Vec<u8>, String>> {
    let msize = negotiated_msize.min(client.msize()) as usize;
    let mut limit = msize.saturating_sub(IO_HDR_SZ).min(MAX_RPC);
    if iounit != 0 {
        limit = limit.min(iounit as usize);
    }
    Rpc::new(
        move |line: &[u8]| {
            if client.write(fid, 0, line).map_err(|e| e.to_string())? as usize != line.len() {
                return Err("short factotum Twrite".into());
            }
            client.read(fid, 0, limit as u32).map_err(|e| e.to_string())
        },
        limit,
    )
}
