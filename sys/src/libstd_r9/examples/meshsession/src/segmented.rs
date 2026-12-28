//! Explicit IS-4 transports. One conversation per stream, never auto-detect
//! a dialect. Callers must set a timeout on blocking I/O and close on error.

use std::io::{self, Read, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Instant;

use crypto::identity::{Domain, ParsedCredential, Principal};
use r9_9p::{IO_HDR_SZ, client::Client};
use r9_identity_transport::MAX_RPC;
pub use r9_identity_transport::{
    Body, Kind, MAX_GRANT, MAX_MSG1, MAX_MSG2, MAX_SERVER_DONE, MIN_GRANT, MIN_MSG1, MIN_MSG2,
    MIN_SERVER_DONE, Rpc, ServerDone, server_done,
};

pub use crate::ninep::AuthenticatedClientIdentity;
pub use stream::{
    CancelToken, ClientSession, CloseHandle, DEFAULT_TIMEOUT, InterruptHandle, MSIZE, Options,
    REXEC_SERVICE, ServerAccepted, ServerSession, ShutdownStream, Watchdog, accept, accept_with,
    dial, dial_with, guard_and_watch, interrupt_stream, validate_service, validate_user,
};

/// Parse a complete canonical `ServerDone` into the full verified client identity.
pub fn server_done_identity(done: &Body) -> Result<AuthenticatedClientIdentity, String> {
    crate::ninep::parse_server_done(done).map(|(identity, _)| identity)
}

mod auth;
mod raw;
pub mod stream;
pub mod terminal;
#[cfg(all(test, unix))]
mod stream_tests;
#[cfg(all(test, unix))]
mod tests;

/// Consistency-checked Factotum output, still requiring current authorization.
/// Only accept a trusted responder RPC's own result, never bytes from the peer.
pub struct UserResult<'a> {
    pub identity: AuthenticatedClientIdentity,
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
    let ServerDone { shared, grant, .. } = server_done(done)?;
    let (identity, credential) = crate::ninep::parse_server_done(done).map_err(|_| "inconsistent responder identity")?;
    if !matches!(identity.principal, Principal::User(_, _)) {
        return Err("user credential required");
    }
    Ok(UserResult {
        epoch: identity.server_epoch,
        serving: identity.serving_domain,
        effective_frame: &grant[144..],
        session_secret: shared[..32].try_into().unwrap(),
        cap_token: shared[32..64].try_into().unwrap(),
        identity,
        credential,
    })
}

enum CancelSource<'a> {
    Flag(&'a AtomicBool),
    Token(CancelToken),
}

impl CancelSource<'_> {
    fn is_cancelled(&self) -> bool {
        match self {
            Self::Flag(flag) => flag.load(Ordering::Acquire),
            Self::Token(token) => token.is_cancelled(),
        }
    }
}

/// Absolute deadline, including time inside protocol callbacks. Check between
/// short reads/writes as well as after the last I/O before returning a result.
pub struct Exchange<'a, S> {
    stream: S,
    deadline: Instant,
    cancelled: CancelSource<'a>,
    _watchdog: Option<Watchdog>,
}

impl<'a, S> Exchange<'a, S> {
    pub fn new(stream: S, deadline: Instant, cancelled: &'a AtomicBool) -> Self {
        Self {
            stream,
            deadline,
            cancelled: CancelSource::Flag(cancelled),
            _watchdog: None,
        }
    }

    pub fn with_cancel(stream: S, deadline: Instant, cancel: &'a CancelToken) -> Self {
        Self {
            stream,
            deadline,
            cancelled: CancelSource::Token(cancel.clone()),
            _watchdog: None,
        }
    }

    /// Arm a watchdog that shuts the stream down when `deadline` or `cancel`
    /// fires, interrupting a blocked read or write when shutdown is available.
    pub fn interruptible(
        stream: S,
        deadline: Instant,
        cancel: &'a CancelToken,
        interrupt: InterruptHandle,
    ) -> Self {
        let watchdog = Watchdog::arm(deadline, cancel.clone(), interrupt);
        Self {
            stream,
            deadline,
            cancelled: CancelSource::Token(cancel.clone()),
            _watchdog: Some(watchdog),
        }
    }

    fn check(&self) -> io::Result<()> {
        if self.cancelled.is_cancelled() {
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

    fn after<T>(&self, result: io::Result<T>) -> io::Result<T> {
        let value = result?;
        self.check()?;
        Ok(value)
    }

    fn after_err<T>(&self, result: io::Result<T>) -> io::Result<T> {
        match result {
            Ok(value) => self.check().map(|_| value),
            Err(e) => match self.check() {
                Err(why) => Err(why),
                Ok(()) => Err(e),
            },
        }
    }
}

impl<S: Read> Read for Exchange<'_, S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.check()?;
        let result = self.stream.read(buf);
        self.after_err(result)
    }
}

impl<S: Write> Write for Exchange<'_, S> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.check()?;
        let result = self.stream.write(buf);
        self.after_err(result)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.check()?;
        let result = self.stream.flush();
        self.after(result)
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
