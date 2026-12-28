//! Generic canonical protected-profile raw byte-stream handoff.
//!
//! Parameterized by canonical service and claimed user. Uses the existing
//! `r9mesh\0\0` raw exchange and bounded Factotum segmented RPC; no new wire
//! format or service-specific CPU/import behavior.

#![forbid(unsafe_code)]

use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
#[cfg(unix)]
use std::os::unix::net::UnixStream;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crypto::identity::ParsedCredential;
use crypto::mac::node_id_from_pubkey;
use zeroize::Zeroizing;

use super::{AuthenticatedClientIdentity, Exchange, Kind, Rpc, user_result};
use crate::Role;
use crate::raw::MAX_STR;
use crate::sealed::{Guard, SealedStream};

pub const MSIZE: u32 = super::terminal::MSIZE;
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(60);
/// Canonical raw admission aname for remote execution.
pub const REXEC_SERVICE: &str = "rexec";

/// Validate a protected profile name and produce the Factotum `profile=` param.
pub fn profile(name: &str) -> Result<String, String> {
    super::terminal::profile(name)
}

/// Validate a canonical raw service/aname.
pub fn validate_service(name: &str) -> Result<(), String> {
    if name.is_empty()
        || name.len() > MAX_STR
        || !name.is_ascii()
        || !name.bytes().all(|b| (0x21..=0x7e).contains(&b))
    {
        return Err("invalid service".into());
    }
    Ok(())
}

/// Validate a claimed user name. It is a claim, never an authorization.
pub fn validate_user(name: &str) -> Result<(), String> {
    if name.is_empty() || name.len() > MAX_STR || name.chars().any(char::is_control) {
        return Err("invalid user".into());
    }
    Ok(())
}

/// Shareable cancellation token for a handshake or sealed session.
#[derive(Clone, Default)]
pub struct CancelToken(Arc<AtomicBool>);

impl CancelToken {
    pub fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub fn cancel(&self) {
        self.0.store(true, Ordering::Release);
    }

    pub fn is_cancelled(&self) -> bool {
        self.0.load(Ordering::Acquire)
    }

    pub fn watch(&self, deadline: Instant, interrupt: InterruptHandle) -> Watchdog {
        Watchdog::arm(deadline, self.clone(), interrupt)
    }
}

/// Interrupt blocked stream I/O when the stream supports shutdown.
pub trait ShutdownStream {
    fn shutdown_stream(&self) -> bool;
}

impl ShutdownStream for TcpStream {
    fn shutdown_stream(&self) -> bool {
        self.shutdown(Shutdown::Both).is_ok()
    }
}

#[cfg(unix)]
impl ShutdownStream for UnixStream {
    fn shutdown_stream(&self) -> bool {
        self.shutdown(Shutdown::Both).is_ok()
    }
}

/// Interrupt blocked I/O on a stream that supports shutdown.
pub fn interrupt_stream<S: ShutdownStream + ?Sized>(stream: &S) -> bool {
    stream.shutdown_stream()
}

/// A cloneable shutdown action used to interrupt blocked transport I/O.
#[derive(Clone)]
pub struct InterruptHandle(Arc<dyn Fn() + Send + Sync>);

impl InterruptHandle {
    pub fn new(action: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Arc::new(action))
    }

    pub fn tcp(stream: &TcpStream) -> Self {
        match stream.try_clone() {
            Ok(clone) => Self::new(move || {
                let _ = clone.shutdown(Shutdown::Both);
            }),
            Err(_) => Self::new(|| {}),
        }
    }

    #[cfg(unix)]
    pub fn unix(stream: &UnixStream) -> Self {
        match stream.try_clone() {
            Ok(clone) => Self::new(move || {
                let _ = clone.shutdown(Shutdown::Both);
            }),
            Err(_) => Self::new(|| {}),
        }
    }

    pub fn interrupt(&self) {
        (self.0)();
    }
}

/// Watchdog that shuts a stream down when a deadline expires or cancellation fires.
pub struct Watchdog {
    halted: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl Watchdog {
    pub fn arm(deadline: Instant, cancel: CancelToken, interrupt: InterruptHandle) -> Self {
        let halted = Arc::new(AtomicBool::new(false));
        let flag = Arc::clone(&halted);
        let handle = thread::spawn(move || {
            while !flag.load(Ordering::Acquire) {
                if cancel.is_cancelled() || Instant::now() >= deadline {
                    interrupt.interrupt();
                    return;
                }
                thread::sleep(Duration::from_millis(2));
            }
        });
        Self { halted, handle: Some(handle) }
    }

    fn halt(&mut self) {
        self.halted.store(true, Ordering::Release);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.halt();
    }
}

/// Close handle that cancels a handshake/session and shuts its stream down.
#[derive(Clone)]
pub struct CloseHandle {
    cancel: CancelToken,
    interrupt: Option<InterruptHandle>,
}

impl CloseHandle {
    pub fn new(cancel: CancelToken, interrupt: Option<InterruptHandle>) -> Self {
        Self { cancel, interrupt }
    }

    pub fn close(&self) {
        self.cancel.cancel();
        if let Some(interrupt) = &self.interrupt {
            interrupt.interrupt();
        }
    }

    pub fn cancel_token(&self) -> CancelToken {
        self.cancel.clone()
    }

    pub fn is_closed(&self) -> bool {
        self.cancel.is_cancelled()
    }
}

/// Options for one bounded handshake.
#[derive(Clone)]
pub struct Options {
    pub deadline: Instant,
    pub cancel: CancelToken,
    pub expected_peer: Option<[u8; 16]>,
    pub interrupt: Option<InterruptHandle>,
}

impl Options {
    pub fn new(deadline: Instant, cancel: CancelToken) -> Self {
        Self { deadline, cancel, expected_peer: None, interrupt: None }
    }

    pub fn timeout(timeout: Duration) -> Self {
        Self::new(Instant::now() + timeout, CancelToken::new())
    }

    pub fn expect_peer(mut self, peer: [u8; 16]) -> Self {
        self.expected_peer = Some(peer);
        self
    }

    pub fn with_interrupt(mut self, interrupt: InterruptHandle) -> Self {
        self.interrupt = Some(interrupt);
        self
    }

    pub fn close_handle(&self, interrupt: Option<InterruptHandle>) -> CloseHandle {
        CloseHandle::new(self.cancel.clone(), interrupt)
    }

    pub fn check(&self) -> Result<(), String> {
        if self.cancel.is_cancelled() {
            return Err(io::Error::other("identity transfer cancelled").to_string());
        }
        if Instant::now() >= self.deadline {
            return Err(io::Error::from(io::ErrorKind::TimedOut).to_string());
        }
        Ok(())
    }
}

/// Client-side authenticated session material from the raw handoff.
/// `ClientDone` carries only the secret, token and peer node id; the full
/// authenticated identity is returned by the server-side `ServerSession`.
pub struct ClientSession {
    pub session_secret: Zeroizing<[u8; 32]>,
    pub token: Zeroizing<[u8; 32]>,
    pub h0: [u8; 32],
    pub msize: u32,
    pub peer: [u8; 16],
}

impl ClientSession {
    pub fn sealed<R: Read, W: Write>(&self, r: R, w: W) -> SealedStream<R, W> {
        SealedStream::new(Role::Client, &self.session_secret, &self.h0, self.msize, r, w)
    }

    pub fn sealed_guarded<R: Read, W: Write>(
        &self,
        r: R,
        w: W,
        guard: Guard,
    ) -> SealedStream<R, W> {
        self.sealed(r, w).guarded(guard)
    }
}

/// Server-side authenticated session material from the raw handoff.
pub struct ServerSession {
    /// Full identity parsed from the responder's canonical `ServerDone`.
    pub identity: AuthenticatedClientIdentity,
    pub credential: ParsedCredential,
    pub session_secret: Zeroizing<[u8; 32]>,
    pub token: Zeroizing<[u8; 32]>,
    pub h0: [u8; 32],
    pub msize: u32,
    pub peer: [u8; 16],
    pub peer_static: [u8; 32],
    pub service: String,
    pub user: String,
}

impl ServerSession {
    pub fn sealed<R: Read, W: Write>(&self, r: R, w: W) -> SealedStream<R, W> {
        SealedStream::new(Role::Server, &self.session_secret, &self.h0, self.msize, r, w)
    }

    pub fn sealed_guarded<R: Read, W: Write>(
        &self,
        r: R,
        w: W,
        guard: Guard,
    ) -> SealedStream<R, W> {
        self.sealed(r, w).guarded(guard)
    }

    pub fn effective_frame(&self) -> &[u8] {
        &self.identity.effective_frame
    }
}

pub struct ServerAccepted<T> {
    pub session: ServerSession,
    pub admission: T,
}

impl<T> ServerAccepted<T> {
    pub fn sealed<R: Read, W: Write>(&self, r: R, w: W) -> SealedStream<R, W> {
        self.session.sealed(r, w)
    }

    pub fn sealed_guarded<R: Read, W: Write>(
        &self,
        r: R,
        w: W,
        guard: Guard,
    ) -> SealedStream<R, W> {
        self.session.sealed_guarded(r, w, guard)
    }
}

/// Per-packet guard plus an idle watch that closes the session when admission is lost.
pub fn guard_and_watch(
    admit: impl Fn() -> Result<(), String> + Send + Sync + 'static,
    every: Duration,
    close: impl FnOnce() + Send + 'static,
) -> (Guard, crate::crl::Watch) {
    let admit: Arc<dyn Fn() -> Result<(), String> + Send + Sync> = Arc::new(admit);
    let per_packet = Arc::clone(&admit);
    let guard: Guard = Arc::new(move || per_packet());
    let watch = crate::crl::watch_check(every, move || admit().is_ok(), close);
    (guard, watch)
}

struct PendingServerSession {
    identity: AuthenticatedClientIdentity,
    credential: ParsedCredential,
    session_secret: Zeroizing<[u8; 32]>,
    token: Zeroizing<[u8; 32]>,
    peer: [u8; 16],
    peer_static: [u8; 32],
    service: String,
    user: String,
}

/// Dial a canonical protected-profile raw byte stream.
pub fn dial(
    conn: &mut (impl Read + Write),
    rpc: Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>>,
    profile_name: &str,
    service: &str,
    user: &str,
) -> Result<ClientSession, String> {
    dial_with(
        conn,
        rpc,
        profile_name,
        service,
        user,
        &Options::timeout(DEFAULT_TIMEOUT),
    )
}

#[allow(clippy::too_many_arguments)]
pub fn dial_with(
    conn: &mut (impl Read + Write),
    rpc: Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>>,
    profile_name: &str,
    service: &str,
    user: &str,
    options: &Options,
) -> Result<ClientSession, String> {
    let params = profile(profile_name)?;
    validate_service(service)?;
    validate_user(user)?;
    options.check()?;
    let (pending, msg1) = rpc.client(&params)?;
    options.check()?;
    let exchange = match &options.interrupt {
        Some(interrupt) => {
            Exchange::interruptible(conn, options.deadline, &options.cancel, interrupt.clone())
        }
        None => Exchange::with_cancel(conn, options.deadline, &options.cancel),
    };
    let (msg2, h0) = exchange.raw_client(service, user, &msg1)?;
    let done = pending.finish(&msg2)?;
    options.check()?;
    done.expect(Kind::ClientDone).map_err(str::to_string)?;
    if done.len() != 80 {
        return Err("invalid protected client result".into());
    }
    if done[..32] == [0; 32] || done[32..64] == [0; 32] || done[64..80] == [0; 16] {
        return Err("invalid protected client result".into());
    }
    let peer: [u8; 16] =
        done[64..80].try_into().map_err(|_| "invalid protected client result".to_string())?;
    if options.expected_peer.is_some_and(|expected| expected != peer) {
        return Err("wrong protected peer".into());
    }
    let session_secret = Zeroizing::new(
        <[u8; 32]>::try_from(&done[..32]).map_err(|_| "invalid protected client result")?,
    );
    let token = Zeroizing::new(
        <[u8; 32]>::try_from(&done[32..64]).map_err(|_| "invalid protected client result")?,
    );
    options.check()?;
    Ok(ClientSession { session_secret, token, h0, msize: MSIZE, peer })
}

/// Serve one canonical protected-profile raw byte stream.
pub fn accept<T>(
    conn: &mut (impl Read + Write),
    rpc: Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>>,
    profile_name: &str,
    service: &str,
    user: &str,
    admit: impl FnOnce(&AuthenticatedClientIdentity, &ParsedCredential) -> Result<T, String>,
) -> Result<ServerAccepted<T>, String> {
    accept_with(
        conn,
        rpc,
        profile_name,
        service,
        user,
        &Options::timeout(DEFAULT_TIMEOUT),
        admit,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn accept_with<T>(
    conn: &mut (impl Read + Write),
    rpc: Rpc<impl FnMut(&[u8]) -> Result<Vec<u8>, String>>,
    profile_name: &str,
    service: &str,
    user: &str,
    options: &Options,
    admit: impl FnOnce(&AuthenticatedClientIdentity, &ParsedCredential) -> Result<T, String>,
) -> Result<ServerAccepted<T>, String> {
    let params = profile(profile_name)?;
    validate_service(service)?;
    validate_user(user)?;
    options.check()?;
    let service = service.to_owned();
    let user = user.to_owned();
    let exchange = match &options.interrupt {
        Some(interrupt) => {
            Exchange::interruptible(conn, options.deadline, &options.cancel, interrupt.clone())
        }
        None => Exchange::with_cancel(conn, options.deadline, &options.cancel),
    };
    let ((pending, admission), h0) =
        exchange.raw_server(move |aname, uname, msg1| {
            options.check()?;
            if aname != service || uname != user {
                return Err("wrong service or user".into());
            }
            let (msg2, done) = rpc.server(&params, msg1)?;
            options.check()?;
            msg2.expect(Kind::Msg2).map_err(str::to_string)?;
            let result = user_result(&done)?;
            let peer_static = result.credential.leaf().fields.static_x25519_pub;
            let peer = result.identity.peer_node_id.0;
            if peer == [0; 16]
                || node_id_from_pubkey(&peer_static) != peer
                || *result.session_secret == [0; 32]
                || *result.cap_token == [0; 32]
            {
                return Err("invalid protected server result".into());
            }
            if msg2.len() != 64 + 144 + result.effective_frame.len() {
                return Err("invalid protected Msg2".into());
            }
            let admission = admit(&result.identity, &result.credential)?;
            options.check()?;
            let pending = PendingServerSession {
                identity: result.identity,
                credential: result.credential,
                session_secret: Zeroizing::new(*result.session_secret),
                token: Zeroizing::new(*result.cap_token),
                peer,
                peer_static,
                service,
                user,
            };
            Ok((msg2, (pending, admission)))
        })?;
    options.check()?;
    Ok(ServerAccepted {
        session: ServerSession {
            identity: pending.identity,
            credential: pending.credential,
            session_secret: pending.session_secret,
            token: pending.token,
            h0,
            msize: MSIZE,
            peer: pending.peer,
            peer_static: pending.peer_static,
            service: pending.service,
            user: pending.user,
        },
        admission,
    })
}
