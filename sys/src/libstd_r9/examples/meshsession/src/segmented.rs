//! Explicit IS-4 transports. One conversation per stream, never auto-detect
//! a dialect. Callers must set a timeout on blocking I/O and close on error.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crypto::identity::{Domain, ParsedCredential, Subject};
use crypto::mac::Blake3;
use r9_9p::{IO_HDR_SZ, client::Client};
use r9_identity_transport::MAX_RPC;
pub use r9_identity_transport::{Body, Kind, Rpc, ServerDone, server_done};

mod auth;
mod raw;
pub mod terminal;
#[cfg(all(test, unix))]
mod tests;

/// Consistency-checked Factotum output, still requiring current authorization.
/// Only accept a trusted responder RPC's own result, never bytes from the peer.
pub struct UserResult<'a> {
    pub credential: ParsedCredential,
    pub epoch: u16,
    pub serving: Domain,
    pub effective_frame: &'a [u8],
    pub session_secret: &'a [u8; 32],
    pub cap_token: &'a [u8; 32],
}

/// Factotum proves possession of the static key and binds the token to the full
/// chain. Check its peer node and grant here; compare the frame byte-for-byte
/// with the serving policy's canonical result before accepting the secret.
pub fn user_result(done: &Body) -> Result<UserResult<'_>, &'static str> {
    done.expect(Kind::ServerDone)?;
    let ServerDone { shared, grant, credential } = server_done(done)?;
    let credential = ParsedCredential::from_bytes(credential).map_err(|_| "invalid credential")?;
    let leaf = credential.leaf().fields;
    let Subject::User(uid) = leaf.subject else {
        return Err("user credential required");
    };
    let serving = Domain(grant[64..80].try_into().unwrap());
    let effective_frame = &grant[144..];
    let mut hash = Blake3::new();
    hash.update(b"r9 mesh groups\0");
    hash.update(&serving.0);
    hash.update(effective_frame);
    if shared[64..80] != leaf.node_id().0
        || grant[12] != 3
        || grant[16..32] != leaf.reference.domain.0
        || grant[32..48] != *leaf.reference.issuer_id.as_bytes()
        || grant[48..56] != leaf.reference.serial.get().to_le_bytes()
        || grant[56..64] != uid.get().to_le_bytes()
        || grant[80..112] != hash.finalize()
    {
        return Err("inconsistent responder identity");
    }
    Ok(UserResult {
        credential,
        epoch: u16::from_le_bytes(grant[14..16].try_into().unwrap()),
        serving,
        effective_frame,
        session_secret: shared[..32].try_into().unwrap(),
        cap_token: shared[32..64].try_into().unwrap(),
    })
}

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
