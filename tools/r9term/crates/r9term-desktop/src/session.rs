//! The background drawterm session: dial, Noise_IKpsk2, and the 9P pump.

use std::io;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crypto::mac::Blake3;
use crypto::noise_ik::{ClientAuthPayload, InitiatorHandshake, MSG1_LEN, MSG2_LEN, X25519};
use meshsession::segmented::{file_rpc, terminal};
use r9_9p::{Msg, NOTAG, read_message, write_message};
use r9term_proto::handshake::{
    BootstrapSecrets, DIALECT_AEAD, HandshakeError, NOISE_PROLOGUE, complete_sealed_bootstrap,
    decode_plain_frame,
};
use r9term_proto::mux::MuxError;
use r9term_vfs::server::Term9pServer;
use r9term_vfs::session::{TermSession, TermSessionError};
use zeroize::Zeroizing;

use crate::cli::Options;
use crate::host::{DesktopEvent, DesktopHost};
use crate::surface::{FrameMailbox, MailboxPresenter};

const BOOTSTRAP_TAG: u16 = 1;
const BOOTSTRAP_AFID: u32 = 1;
const MESSAGE_LIMIT: usize = 65_536;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_TIMEOUT: Duration = Duration::from_millis(100);

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum Login {
    Pinned { psk: [u8; 32], server_pub: [u8; 32] },
    Certified { profile: String, rpc: String },
}

/// The dial parameters for one desktop session.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionConfig {
    /// The CPU server host.
    pub host: String,
    /// The CPU server port.
    pub port: u16,
    /// The remote user.
    pub uname: String,
    /// The authentication domain.
    pub domain: String,
    pub login: Login,
    /// The remote command.
    pub remote_cmd: String,
    /// The requested plain-frame size.
    pub msize: u32,
}

impl SessionConfig {
    /// Build a remote configuration from parsed options.
    pub fn from_options(options: &Options) -> Result<Self, SessionError> {
        let login = match (&options.profile, options.pinned_credentials()) {
            (Some(profile), None) if options.psk.is_none() && options.server_pub.is_none() => {
                Login::Certified {
                    profile: profile.clone(),
                    rpc: options
                        .factotum_rpc
                        .clone()
                        .unwrap_or_else(|| meshsession::FACTOTUM_RPC.into()),
                }
            }
            (None, Some((psk, server_pub))) => Login::Pinned { psk, server_pub },
            _ => {
                return Err(SessionError::new(
                    "remote mode requires --profile-v2 or both --psk and --server-pub",
                ));
            }
        };
        Ok(Self {
            host: options.host.clone(),
            port: options.port,
            uname: options.user.clone(),
            domain: options.domain.clone(),
            login,
            remote_cmd: crate::cli::DEFAULT_REMOTE_CMD.to_string(),
            msize: 65_536,
        })
    }

    /// The `host:port` endpoint.
    pub fn endpoint(&self) -> String {
        let host = if self.host.contains(':') && !self.host.starts_with('[') {
            format!("[{}]", self.host)
        } else {
            self.host.clone()
        };
        format!("{host}:{}", self.port)
    }
}

/// The authenticated session summary.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionInfo {
    /// The dial endpoint.
    pub endpoint: String,
    /// The authentication domain.
    pub domain: String,
    /// The remote user.
    pub uname: String,
    /// The CPU node's transport id.
    pub peer_node_id: [u8; 16],
    /// The negotiated plain-frame size.
    pub msize: u32,
    /// The authenticated principal.
    pub uid: u32,
    /// The authenticated certificate serial.
    pub serial: u32,
    /// The authenticated group mask.
    pub groups: u64,
}

impl std::fmt::Display for SessionInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {}@{} uid={} serial={} groups=0x{:016x} msize={} node={}",
            self.endpoint,
            self.uname,
            self.domain,
            self.uid,
            self.serial,
            self.groups,
            self.msize,
            hex(&self.peer_node_id)
        )
    }
}

/// A refused session step.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionError {
    message: String,
}

impl SessionError {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }

    /// The human-readable reason.
    pub fn message(&self) -> &str {
        &self.message
    }
}

impl std::fmt::Display for SessionError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for SessionError {}

impl From<HandshakeError> for SessionError {
    fn from(error: HandshakeError) -> Self {
        Self::new(format!("bootstrap refused: {error:?}"))
    }
}

impl From<io::Error> for SessionError {
    fn from(error: io::Error) -> Self {
        Self::new(format!("transport: {error}"))
    }
}

impl From<TermSessionError> for SessionError {
    fn from(error: TermSessionError) -> Self {
        Self::new(format!("session: {error:?}"))
    }
}

/// One live background session.
pub struct SessionHandle {
    shutdown: Arc<AtomicBool>,
    transport: Arc<Mutex<Option<TcpStream>>>,
    join: Option<JoinHandle<()>>,
}

impl SessionHandle {
    /// Dial and serve on a background thread.
    pub fn spawn(config: SessionConfig, host: Arc<DesktopHost>, frames: Arc<FrameMailbox>) -> Self {
        spawn(config, host, frames)
    }

    /// Stop the worker and close its transport.
    pub fn stop(&mut self) {
        self.shutdown.store(true, Ordering::SeqCst);
        if let Some(stream) =
            self.transport.lock().unwrap_or_else(|error| error.into_inner()).take()
        {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
    }

    /// Whether the worker has not been stopped.
    pub fn is_running(&self) -> bool {
        self.join.as_ref().is_some_and(|join| !join.is_finished())
    }
}

impl Drop for SessionHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

/// Dial and serve a remote `/mnt/term` export on a background thread.
pub fn spawn(
    config: SessionConfig,
    host: Arc<DesktopHost>,
    frames: Arc<FrameMailbox>,
) -> SessionHandle {
    let shutdown = Arc::new(AtomicBool::new(false));
    let transport = Arc::new(Mutex::new(None));
    let worker_shutdown = shutdown.clone();
    let worker_transport = transport.clone();
    let join = thread::Builder::new()
        .name("r9term-session".to_string())
        .spawn(move || {
            run(config, host, frames, worker_shutdown, worker_transport);
        })
        .expect("session thread");
    SessionHandle { shutdown, transport, join: Some(join) }
}

fn run(
    config: SessionConfig,
    host: Arc<DesktopHost>,
    frames: Arc<FrameMailbox>,
    shutdown: Arc<AtomicBool>,
    transport: Arc<Mutex<Option<TcpStream>>>,
) {
    match serve(&config, &host, &frames, &shutdown, &transport) {
        Ok(()) => frames.notify(DesktopEvent::SessionClosed),
        Err(error) => frames.notify(DesktopEvent::SessionError(error.message().to_string())),
    }
}

fn serve(
    config: &SessionConfig,
    host: &Arc<DesktopHost>,
    frames: &Arc<FrameMailbox>,
    shutdown: &AtomicBool,
    transport: &Mutex<Option<TcpStream>>,
) -> Result<(), SessionError> {
    let mut stream = dial(config)?;
    *transport.lock().unwrap_or_else(|error| error.into_inner()) =
        Some(stream.try_clone().map_err(SessionError::from)?);

    let (reverse, info) = match &config.login {
        Login::Certified { profile, rpc } => {
            let file = std::fs::OpenOptions::new().read(true).write(true).open(rpc)?;
            let agent = file_rpc(file, 4096).map_err(SessionError::new)?;
            let channel = terminal::dial(&mut stream, agent, profile, "/mnt/cpu", &config.uname)
                .map_err(SessionError::new)?;
            let ctl = r9term_proto::handshake::reverse_ctl(channel.msize, &config.remote_cmd)?;
            let reverse = channel.bootstrap().finish(&config.uname, &ctl, &mut stream)?;
            (
                reverse,
                format!(
                    "{} {} profile={} node={}",
                    config.endpoint(),
                    config.uname,
                    profile,
                    hex(&channel.peer)
                ),
            )
        }
        Login::Pinned { .. } => {
            let secrets = pinned_phase1(&mut stream, config)?;
            let reverse = complete_sealed_bootstrap(
                &secrets,
                &config.uname,
                &config.remote_cmd,
                &mut stream,
            )?;
            let info = SessionInfo {
                endpoint: config.endpoint(),
                domain: config.domain.clone(),
                uname: config.uname.clone(),
                peer_node_id: reverse.peer_node_id,
                msize: reverse.mux.negotiated_msize(),
                uid: u32::from_le_bytes(secrets.cap_grant.principal_uid_le),
                serial: u32::from_le_bytes(secrets.cap_grant.cert_serial_le),
                groups: u64::from_le_bytes(secrets.cap_grant.groups_mask_le),
            };
            (reverse, info.to_string())
        }
    };
    frames.notify(DesktopEvent::SessionInfo(info));

    stream.set_read_timeout(Some(POLL_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    let vfs = Term9pServer::new_shared_with_input(host.clone(), host.input_handle());
    let mut term = TermSession::new(reverse, vfs);
    let mut presenter = MailboxPresenter::new(frames.clone());
    host.announce_size();
    while !shutdown.load(Ordering::SeqCst) {
        match term.step(&mut stream) {
            Ok(true) => {}
            Ok(false) => return Ok(()),
            Err(TermSessionError::Mux(MuxError::Io(kind))) | Err(TermSessionError::Io(kind))
                if matches!(kind, io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut) =>
            {
                continue;
            }
            Err(error) => return Err(error.into()),
        }
        if let Some(screen) = term.vfs_mut().draw_mut().screen_image_id()
            && let Err(error) = term.vfs_mut().draw_mut().present_to(&mut presenter, screen)
        {
            eprintln!("r9term: draw presentation: {error:?}");
        }
    }
    Ok(())
}

fn dial(config: &SessionConfig) -> Result<TcpStream, SessionError> {
    let target = config
        .endpoint()
        .to_socket_addrs()
        .map_err(|error| SessionError::new(format!("resolve {}: {error}", config.endpoint())))?
        .next()
        .ok_or_else(|| SessionError::new("endpoint resolved to no address"))?;
    let stream = TcpStream::connect_timeout(&target, CONNECT_TIMEOUT)
        .map_err(|error| SessionError::new(format!("connect {}: {error}", config.endpoint())))?;
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(IO_TIMEOUT))?;
    stream.set_write_timeout(Some(IO_TIMEOUT))?;
    Ok(stream)
}

fn pinned_phase1(
    stream: &mut TcpStream,
    config: &SessionConfig,
) -> Result<BootstrapSecrets, SessionError> {
    let mut transcript = Blake3::new();
    let Login::Pinned { psk, server_pub } = config.login else {
        return Err(SessionError::new("wrong login mode"));
    };
    let msize = config.msize.max(16_384);
    let version = Msg::Tversion { tag: NOTAG, msize, version: DIALECT_AEAD.to_vec() };
    let reply = exchange_version(stream, &mut transcript, version)?;
    let Msg::Rversion { msize: server_msize, version, .. } = reply else {
        return Err(SessionError::new("server refused the 9P2000.aead version"));
    };
    if version != DIALECT_AEAD {
        return Err(SessionError::new("server answered another 9P dialect"));
    }
    let negotiated_msize = msize.min(server_msize);

    let reply = exchange(
        stream,
        &mut transcript,
        Msg::Tauth {
            tag: BOOTSTRAP_TAG,
            afid: BOOTSTRAP_AFID,
            uname: config.uname.as_bytes().to_vec(),
            aname: b"/mnt/cpu".to_vec(),
        },
    )?;
    if !matches!(reply, Msg::Rauth { .. }) {
        return Err(SessionError::new("server refused Tauth"));
    }

    let mut static_secret = Zeroizing::new([0u8; 32]);
    let mut ephemeral_secret = Zeroizing::new([0u8; 32]);
    let mut nonce_salt = [0u8; 8];
    getrandom::fill(&mut *static_secret).map_err(|_| SessionError::new("platform RNG failed"))?;
    getrandom::fill(&mut *ephemeral_secret)
        .map_err(|_| SessionError::new("platform RNG failed"))?;
    getrandom::fill(&mut nonce_salt).map_err(|_| SessionError::new("platform RNG failed"))?;

    let mut handshake = InitiatorHandshake::new(
        &X25519,
        NOISE_PROLOGUE,
        *static_secret,
        *ephemeral_secret,
        server_pub,
        psk,
    );
    let auth = ClientAuthPayload {
        auth_flags: 0,
        reserved: [0; 3],
        client_epoch_le: 0u16.to_le_bytes(),
        mount_flags_le: [0; 2],
        nonce_salt,
        cert: crypto::cert::MeshCert::empty(),
    };
    let mut msg1 = [0u8; MSG1_LEN];
    handshake
        .write_msg1(&X25519, &auth, &mut msg1)
        .map_err(|error| SessionError::new(format!("Noise message 1: {error:?}")))?;
    let reply = exchange(
        stream,
        &mut transcript,
        Msg::Twrite { tag: 2, fid: BOOTSTRAP_AFID, offset: 0, data: msg1.to_vec() },
    )?;
    match reply {
        Msg::Rwrite { count, .. } if count as usize == MSG1_LEN => {}
        _ => return Err(SessionError::new("server refused Noise message 1")),
    }

    let reply = exchange(
        stream,
        &mut transcript,
        Msg::Tread { tag: 3, fid: BOOTSTRAP_AFID, offset: 0, count: MSG2_LEN as u32 },
    )?;
    let Msg::Rread { data, .. } = reply else {
        return Err(SessionError::new("server sent no Noise message 2"));
    };
    if data.len() != MSG2_LEN {
        return Err(SessionError::new("server sent a malformed Noise message 2"));
    }
    let msg2: [u8; MSG2_LEN] = data.try_into().expect("checked length");
    let outcome = handshake
        .read_msg2(&X25519, &msg2)
        .map_err(|error| SessionError::new(format!("Noise message 2: {error:?}")))?;
    if outcome.peer_static_pub != server_pub {
        return Err(SessionError::new("server static key does not match --server-pub"));
    }
    Ok(BootstrapSecrets {
        session_secret: outcome.session_secret,
        h0: transcript.finalize(),
        cap_grant: outcome.cap_grant,
        peer_node_id: outcome.peer_node_id,
        negotiated_msize,
    })
}

fn exchange(
    stream: &mut TcpStream,
    transcript: &mut Blake3,
    message: Msg,
) -> Result<Msg, SessionError> {
    let bytes = message.to_vec().ok_or_else(|| SessionError::new("request does not fit"))?;
    exchange_bytes(stream, transcript, &bytes)
}

fn exchange_version(
    stream: &mut TcpStream,
    transcript: &mut Blake3,
    message: Msg,
) -> Result<Msg, SessionError> {
    let mut bytes = message.to_vec().ok_or_else(|| SessionError::new("Tversion does not fit"))?;
    bytes.extend_from_slice(&0u16.to_le_bytes());
    let size = u32::try_from(bytes.len()).map_err(|_| SessionError::new("Tversion too long"))?;
    bytes[0..4].copy_from_slice(&size.to_le_bytes());
    exchange_bytes(stream, transcript, &bytes)
}

fn exchange_bytes(
    stream: &mut TcpStream,
    transcript: &mut Blake3,
    bytes: &[u8],
) -> Result<Msg, SessionError> {
    transcript.update(bytes);
    write_message(stream, bytes).map_err(|error| SessionError::new(format!("write: {error}")))?;
    let reply = read_message(stream, MESSAGE_LIMIT)
        .map_err(|error| SessionError::new(format!("read: {error}")))?
        .ok_or_else(|| SessionError::new("server closed during the plain exchange"))?;
    transcript.update(&reply);
    decode_plain_frame(&reply)
        .ok_or_else(|| SessionError::new("server sent a malformed plain frame"))
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> SessionConfig {
        SessionConfig {
            host: "cpu.lab.r9".to_string(),
            port: 5640,
            uname: "glenda".to_string(),
            domain: "lab.r9".to_string(),
            login: Login::Pinned { psk: [1; 32], server_pub: [2; 32] },
            remote_cmd: "rio".to_string(),
            msize: 65_536,
        }
    }

    #[test]
    fn endpoints_are_normalized() {
        assert_eq!(config().endpoint(), "cpu.lab.r9:5640");
        let mut ipv6 = config();
        ipv6.host = "fe80::1".to_string();
        assert_eq!(ipv6.endpoint(), "[fe80::1]:5640");
        ipv6.host = "[fe80::1]".to_string();
        assert_eq!(ipv6.endpoint(), "[fe80::1]:5640");
    }

    #[test]
    fn remote_options_require_both_pinned_halves() {
        let mut options = Options::default();
        assert!(SessionConfig::from_options(&options).is_err());
        options.psk = Some([3; 32]);
        assert!(SessionConfig::from_options(&options).is_err());
        options.server_pub = Some([4; 32]);
        let config = SessionConfig::from_options(&options).unwrap();
        assert_eq!(config.login, Login::Pinned { psk: [3; 32], server_pub: [4; 32] });
        assert_eq!(config.remote_cmd, "rio");
    }

    #[test]
    fn info_formats_the_authenticated_identity() {
        let info = SessionInfo {
            endpoint: "cpu.lab.r9:5640".to_string(),
            domain: "lab.r9".to_string(),
            uname: "glenda".to_string(),
            peer_node_id: [0xAB; 16],
            msize: 65_536,
            uid: 1001,
            serial: 7,
            groups: 5,
        };
        let text = info.to_string();
        assert!(text.contains("uid=1001"));
        assert!(text.contains("node=abababab"));
        assert!(text.contains("msize=65536"));
    }
}
