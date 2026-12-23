//! The background drawterm session: dial, Noise_IKpsk2, and the 9P pump.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crypto::cert::{
    CertFlags, DalekEd25519, InlineAuthorityDir, MeshCert, NoRevocations, VerifiedChainOutcome,
    hash_auth_domain,
};
use crypto::mac::Blake3;
use crypto::noise_ik::{
    AUTH_FLAG_HAS_CERT, ClientAuthPayload, Dh25519, InitiatorHandshake, MSG1_LEN, MSG2_LEN, X25519,
};
use crypto::userdir::ANON_UID;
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

use crate::cli::{DEFAULT_PORT, Options};
use crate::host::{DesktopEvent, DesktopHost};
use crate::profile::{ProfileError, ProfileStore};
use crate::surface::{FrameMailbox, MailboxPresenter};

const BOOTSTRAP_TAG: u16 = 1;
const BOOTSTRAP_AFID: u32 = 1;
const MESSAGE_LIMIT: usize = 65_536;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_TIMEOUT: Duration = Duration::from_millis(100);

/// The stored credentials of an enrolled desktop client.
///
/// The client static secret is generated locally and never leaves this
/// profile; the QR invitation only carries its certified public key.
#[derive(Clone, Eq, PartialEq)]
pub struct EnrolledLogin {
    /// The locally generated client X25519 static secret.
    pub client_static_secret: Zeroizing<[u8; 32]>,
    /// The domain-authority-signed `NODE | USER` client certificate.
    pub client_cert: MeshCert,
    /// The Pi entry gateway's signed `NODE` certificate.
    pub edge_cert: MeshCert,
    /// The domain PSK.
    pub psk: Zeroizing<[u8; 32]>,
    /// The Pi's X25519 static public key (bound by `edge_cert`).
    pub server_pub: [u8; 32],
    /// The authentication domain.
    pub domain: String,
    /// The remote Plan 9 user.
    pub uname: String,
    /// The gateway dial string (`tcp!host!port`, `host:port`, ...).
    pub endpoint: String,
    /// The root authority key id.
    pub ca_kid: u16,
    /// The root authority Ed25519 public key.
    pub ca_ed25519_pub: [u8; 32],
    /// The observed domain epoch sent in Message 1.
    pub observed_epoch: u16,
}

impl EnrolledLogin {
    /// The X25519 public key bound to the stored static secret.
    pub fn client_public_key(&self) -> [u8; 32] {
        X25519.pubkey_from_secret(&self.client_static_secret)
    }

    /// Verify the stored certificates, domain, endpoint and key binding.
    ///
    /// Returns the verified user certificate outcome.  No network traffic is
    /// sent before this succeeds.
    pub fn verify(&self) -> Result<VerifiedChainOutcome, SessionError> {
        validate_auth_domain(&self.domain)?;
        validate_remote_user(&self.uname)?;
        let _endpoint = parse_dial_endpoint(&self.endpoint)?;
        if self.client_cert.is_empty() {
            return Err(SessionError::new("client certificate is empty"));
        }
        if self.edge_cert.is_empty() {
            return Err(SessionError::new("server certificate is empty"));
        }
        if self.client_cert.cert_flags != (CertFlags::NODE | CertFlags::USER) {
            return Err(SessionError::new("client certificate must carry NODE | USER roles"));
        }
        if self.edge_cert.cert_flags != CertFlags::NODE {
            return Err(SessionError::new("server certificate must carry the NODE role"));
        }
        let uid = self.client_cert.principal_uid();
        if uid == 0 || uid == ANON_UID {
            return Err(SessionError::new("client certificate carries a reserved principal uid"));
        }
        if self.client_cert.serial_id() == 0 {
            return Err(SessionError::new("client certificate carries a zero serial"));
        }
        if self.server_pub == [0u8; 32] {
            return Err(SessionError::new("server public key is all zero"));
        }
        if self.edge_cert.static_x25519_pub != self.server_pub {
            return Err(SessionError::new(
                "server public key does not match the server certificate",
            ));
        }
        let local_pub = self.client_public_key();
        if self.client_cert.static_x25519_pub != local_pub {
            return Err(SessionError::new(
                "client static secret does not match the client certificate",
            ));
        }
        let dir = InlineAuthorityDir {
            root_kid: self.ca_kid,
            root_ed25519_pub: self.ca_ed25519_pub,
            delegated: None,
        };
        let domain_hash = hash_auth_domain(&self.domain);
        let user = self
            .client_cert
            .verify_chain(
                &DalekEd25519,
                &NoRevocations,
                &dir,
                &domain_hash,
                CertFlags::NODE | CertFlags::USER,
                self.observed_epoch,
                Some(&local_pub),
            )
            .map_err(|error| SessionError::new(format!("client certificate refused: {error:?}")))?;
        self.edge_cert
            .verify_chain(
                &DalekEd25519,
                &NoRevocations,
                &dir,
                &domain_hash,
                CertFlags::NODE,
                self.observed_epoch,
                Some(&self.server_pub),
            )
            .map_err(|error| SessionError::new(format!("server certificate refused: {error:?}")))?;
        Ok(user)
    }
}

impl fmt::Debug for EnrolledLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrolledLogin")
            .field("client_static_secret", &"<redacted>")
            .field("client_cert", &CertSummary(&self.client_cert))
            .field("edge_cert", &CertSummary(&self.edge_cert))
            .field("psk", &"<redacted>")
            .field("server_pub", &crate::profile::hex_encode(&self.server_pub))
            .field("domain", &self.domain)
            .field("uname", &self.uname)
            .field("endpoint", &self.endpoint)
            .field("ca_kid", &self.ca_kid)
            .field("ca_ed25519_pub", &crate::profile::hex_encode(&self.ca_ed25519_pub))
            .field("observed_epoch", &self.observed_epoch)
            .finish()
    }
}

struct CertSummary<'a>(&'a MeshCert);

impl fmt::Debug for CertSummary<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "MeshCert(flags=0x{:02x}, uid={}, serial={}, epoch={}..={})",
            self.0.cert_flags,
            self.0.principal_uid(),
            self.0.serial_id(),
            self.0.valid_from_epoch(),
            self.0.expires_epoch()
        )
    }
}

/// How a session authenticates.
#[derive(Clone, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Login {
    Pinned { psk: [u8; 32], server_pub: [u8; 32] },
    Certified { profile: String, rpc: String },
    Enrolled(EnrolledLogin),
}

impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Login::Pinned { server_pub, .. } => f
                .debug_struct("Pinned")
                .field("psk", &"<redacted>")
                .field("server_pub", &crate::profile::hex_encode(server_pub))
                .finish(),
            Login::Certified { profile, rpc } => {
                f.debug_struct("Certified").field("profile", profile).field("rpc", rpc).finish()
            }
            Login::Enrolled(enrolled) => f.debug_tuple("Enrolled").field(enrolled).finish(),
        }
    }
}

/// A parsed `tcp!host!port`, `host:port`, `[v6]:port` or `host` endpoint.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DialEndpoint {
    pub host: String,
    pub port: u16,
}

fn parse_endpoint_port(text: &str) -> Result<u16, SessionError> {
    text.parse::<u16>()
        .ok()
        .filter(|port| *port != 0)
        .ok_or_else(|| SessionError::new("invalid endpoint port"))
}

/// Parse and validate a gateway dial string from an offline invitation.
pub fn parse_dial_endpoint(dial: &str) -> Result<DialEndpoint, SessionError> {
    if dial.is_empty()
        || dial
            .bytes()
            .any(|b| b.is_ascii_whitespace() || b.is_ascii_control() || b == b'=' || b == b'\\')
    {
        return Err(SessionError::new("invalid endpoint"));
    }
    let (raw_host, port) = if let Some(rest) = dial.strip_prefix("tcp!") {
        let mut parts = rest.split('!');
        let host = parts.next().unwrap_or("");
        let port = match parts.next() {
            Some(text) => parse_endpoint_port(text)?,
            None => DEFAULT_PORT,
        };
        if parts.next().is_some() || host.is_empty() {
            return Err(SessionError::new("invalid tcp! endpoint"));
        }
        (host.to_string(), port)
    } else if let Some(rest) = dial.strip_prefix('[') {
        let (host, after) =
            rest.split_once(']').ok_or_else(|| SessionError::new("invalid bracketed endpoint"))?;
        let port = if after.is_empty() {
            DEFAULT_PORT
        } else if let Some(text) = after.strip_prefix(':') {
            parse_endpoint_port(text)?
        } else {
            return Err(SessionError::new("invalid bracketed endpoint"));
        };
        (host.to_string(), port)
    } else if dial.matches(':').count() == 1 {
        let (host, text) = dial.split_once(':').expect("one colon");
        (host.to_string(), parse_endpoint_port(text)?)
    } else {
        (dial.to_string(), DEFAULT_PORT)
    };
    let host = raw_host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(&raw_host)
        .to_string();
    if host.is_empty()
        || host.len() > 255
        || host == "*"
        || host == "0.0.0.0"
        || host == "::"
        || host.bytes().any(|b| {
            b.is_ascii_whitespace()
                || b.is_ascii_control()
                || matches!(b, b'/' | b'\\' | b'@' | b'!' | b'=')
        })
    {
        return Err(SessionError::new("invalid endpoint host"));
    }
    Ok(DialEndpoint { host, port })
}

pub(crate) fn validate_auth_domain(domain: &str) -> Result<(), SessionError> {
    if domain.is_empty()
        || domain.len() > 255
        || domain.bytes().any(|b| {
            b.is_ascii_whitespace()
                || b.is_ascii_control()
                || matches!(b, b'/' | b'\\' | b'=' | b'!')
        })
    {
        return Err(SessionError::new("invalid authentication domain"));
    }
    Ok(())
}

pub(crate) fn validate_remote_user(uname: &str) -> Result<(), SessionError> {
    if uname.is_empty()
        || uname.len() > 255
        || uname.bytes().any(|b| {
            b.is_ascii_whitespace()
                || b.is_ascii_control()
                || matches!(b, b'/' | b'\\' | b'=' | b'!')
        })
    {
        return Err(SessionError::new("invalid remote user"));
    }
    Ok(())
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
        if let Some(name) = &options.enrolled_profile {
            if options.profile.is_some()
                || options.psk.is_some()
                || options.server_pub.is_some()
                || options.factotum_rpc.is_some()
                || options.demo
            {
                return Err(SessionError::new(
                    "--enrolled-profile requires a dedicated remote session",
                ));
            }
            let store = ProfileStore::from_env().map_err(profile_session_error)?;
            return Self::from_enrolled_profile(name, &store);
        }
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
        let config = Self {
            host: options.host.clone(),
            port: options.port,
            uname: options.user.clone(),
            domain: options.domain.clone(),
            login,
            remote_cmd: crate::cli::DEFAULT_REMOTE_CMD.to_string(),
            msize: 65_536,
        };
        validate_config(&config)?;
        Ok(config)
    }

    /// Load one saved enrolled profile into a remote configuration.
    pub fn from_enrolled_profile(name: &str, store: &ProfileStore) -> Result<Self, SessionError> {
        let profile = store.load_enrolled(name).map_err(profile_session_error)?;
        Self::from_enrolled_login(profile.login)
    }

    /// Build a configuration around an already-verified enrolled login.
    pub fn from_enrolled_login(login: EnrolledLogin) -> Result<Self, SessionError> {
        let endpoint = parse_dial_endpoint(&login.endpoint)?;
        let config = Self {
            host: endpoint.host,
            port: endpoint.port,
            uname: login.uname.clone(),
            domain: login.domain.clone(),
            login: Login::Enrolled(login),
            remote_cmd: crate::cli::DEFAULT_REMOTE_CMD.to_string(),
            msize: 65_536,
        };
        validate_config(&config)?;
        Ok(config)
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

    /// Verify that the configuration and enrolled credentials are consistent.
    pub fn validate(&self) -> Result<(), SessionError> {
        validate_config(self)
    }
}

fn profile_session_error(error: ProfileError) -> SessionError {
    SessionError::new(error.message().to_string())
}

/// Validate a session configuration before dialing or sending any frame.
pub fn validate_config(config: &SessionConfig) -> Result<(), SessionError> {
    if config.host.is_empty() {
        return Err(SessionError::new("host must not be empty"));
    }
    if config.uname.is_empty() {
        return Err(SessionError::new("user must not be empty"));
    }
    if config.domain.is_empty() {
        return Err(SessionError::new("domain must not be empty"));
    }
    match &config.login {
        Login::Pinned { .. } | Login::Certified { .. } => Ok(()),
        Login::Enrolled(enrolled) => {
            enrolled.verify()?;
            if enrolled.domain != config.domain {
                return Err(SessionError::new(
                    "enrolled profile domain does not match the session domain",
                ));
            }
            if enrolled.uname != config.uname {
                return Err(SessionError::new(
                    "enrolled profile user does not match the session user",
                ));
            }
            let endpoint = parse_dial_endpoint(&enrolled.endpoint)?;
            let host = config
                .host
                .strip_prefix('[')
                .and_then(|host| host.strip_suffix(']'))
                .unwrap_or(&config.host);
            if !host.eq_ignore_ascii_case(&endpoint.host) || endpoint.port != config.port {
                return Err(SessionError::new(
                    "enrolled profile endpoint does not match the session endpoint",
                ));
            }
            Ok(())
        }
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
    validate_config(config)?;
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
        Login::Pinned { .. } | Login::Enrolled(_) => {
            let secrets = run_phase1(config, &mut stream)?;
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

/// Run the plain 9P bootstrap plus Noise_IKpsk2 Message 1/2.
///
/// Pinned mode generates a fresh client static key and an empty certificate;
/// enrolled mode presents the stored static key and signed certificate.
pub fn run_phase1<RW: Read + Write>(
    config: &SessionConfig,
    stream: &mut RW,
) -> Result<BootstrapSecrets, SessionError> {
    validate_config(config)?;
    let mut transcript = Blake3::new();
    let (server_pub, psk, auth_flags, client_epoch, cert, tv_epoch, expected_user) =
        match &config.login {
            Login::Pinned { psk, server_pub } => {
                (*server_pub, Zeroizing::new(*psk), 0u8, 0u16, MeshCert::empty(), 0u16, None)
            }
            Login::Enrolled(enrolled) => {
                let user = enrolled.verify()?;
                (
                    enrolled.server_pub,
                    Zeroizing::new(*enrolled.psk),
                    AUTH_FLAG_HAS_CERT,
                    enrolled.observed_epoch,
                    enrolled.client_cert,
                    enrolled.observed_epoch,
                    Some(user),
                )
            }
            Login::Certified { .. } => return Err(SessionError::new("wrong login mode")),
        };
    let msize = config.msize.max(16_384);
    let version = Msg::Tversion { tag: NOTAG, msize, version: DIALECT_AEAD.to_vec() };
    let reply = exchange_version(stream, &mut transcript, version, tv_epoch)?;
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
    match &config.login {
        Login::Enrolled(enrolled) => {
            static_secret.copy_from_slice(&*enrolled.client_static_secret);
        }
        _ => {
            getrandom::fill(&mut *static_secret)
                .map_err(|_| SessionError::new("platform RNG failed"))?;
        }
    }
    getrandom::fill(&mut *ephemeral_secret)
        .map_err(|_| SessionError::new("platform RNG failed"))?;
    getrandom::fill(&mut nonce_salt).map_err(|_| SessionError::new("platform RNG failed"))?;

    let mut handshake = InitiatorHandshake::new(
        &X25519,
        NOISE_PROLOGUE,
        *static_secret,
        *ephemeral_secret,
        server_pub,
        *psk,
    );
    let auth = ClientAuthPayload {
        auth_flags,
        reserved: [0; 3],
        client_epoch_le: client_epoch.to_le_bytes(),
        mount_flags_le: [0; 2],
        nonce_salt,
        cert,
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
    if let Some(user) = expected_user
        && (outcome.cap_grant.principal_uid_le != user.principal_uid.to_le_bytes()
            || outcome.cap_grant.cert_serial_le != user.leaf_serial.to_le_bytes()
            || u64::from_le_bytes(outcome.cap_grant.groups_mask_le) & !user.effective_groups_mask
                != 0)
    {
        return Err(SessionError::new("server grant does not match the client certificate"));
    }
    Ok(BootstrapSecrets {
        session_secret: outcome.session_secret,
        h0: transcript.finalize(),
        cap_grant: outcome.cap_grant,
        peer_node_id: outcome.peer_node_id,
        negotiated_msize,
    })
}

fn exchange<RW: Read + Write>(
    stream: &mut RW,
    transcript: &mut Blake3,
    message: Msg,
) -> Result<Msg, SessionError> {
    let bytes = message.to_vec().ok_or_else(|| SessionError::new("request does not fit"))?;
    exchange_bytes(stream, transcript, &bytes)
}

fn exchange_version<RW: Read + Write>(
    stream: &mut RW,
    transcript: &mut Blake3,
    message: Msg,
    epoch: u16,
) -> Result<Msg, SessionError> {
    let mut bytes = message.to_vec().ok_or_else(|| SessionError::new("Tversion does not fit"))?;
    bytes.extend_from_slice(&epoch.to_le_bytes());
    let size = u32::try_from(bytes.len()).map_err(|_| SessionError::new("Tversion too long"))?;
    bytes[0..4].copy_from_slice(&size.to_le_bytes());
    exchange_bytes(stream, transcript, &bytes)
}

fn exchange_bytes<RW: Read + Write>(
    stream: &mut RW,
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
    #[test]
    fn dial_endpoints_parse_common_forms_and_refuse_wildcards() {
        assert_eq!(
            parse_dial_endpoint("tcp!10.0.0.1!17010").unwrap(),
            DialEndpoint { host: "10.0.0.1".into(), port: 17010 }
        );
        assert_eq!(
            parse_dial_endpoint("tcp!cpu.lab.r9").unwrap(),
            DialEndpoint { host: "cpu.lab.r9".into(), port: DEFAULT_PORT }
        );
        assert_eq!(
            parse_dial_endpoint("cpu.lab.r9:17011").unwrap(),
            DialEndpoint { host: "cpu.lab.r9".into(), port: 17011 }
        );
        assert_eq!(
            parse_dial_endpoint("tcp!fe80::1!17010").unwrap(),
            DialEndpoint { host: "fe80::1".into(), port: 17010 }
        );
        assert_eq!(
            parse_dial_endpoint("[fe80::1]:17010").unwrap(),
            DialEndpoint { host: "fe80::1".into(), port: 17010 }
        );
        for bad in [
            "",
            "tcp!!17010",
            "tcp!*!17010",
            "tcp!0.0.0.0!17010",
            "host:0",
            "host:notaport",
            "a b:1",
        ] {
            assert!(parse_dial_endpoint(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn profile_v2_still_builds_the_certified_login() {
        let mut options = Options {
            profile: Some("work".to_string()),
            factotum_rpc: Some("/mnt/agent/rpc".to_string()),
            ..Options::default()
        };
        let config = SessionConfig::from_options(&options).unwrap();
        assert_eq!(
            config.login,
            Login::Certified { profile: "work".into(), rpc: "/mnt/agent/rpc".into() }
        );
        options.factotum_rpc = None;
        let config = SessionConfig::from_options(&options).unwrap();
        assert_eq!(
            config.login,
            Login::Certified { profile: "work".into(), rpc: meshsession::FACTOTUM_RPC.into() }
        );
    }

    #[test]
    fn login_debug_redacts_pinned_and_enrolled_secrets() {
        let pinned = Login::Pinned { psk: [0x5A; 32], server_pub: [0x3C; 32] };
        let debug = format!("{pinned:?}");
        assert!(!debug.contains("5a5a5a5a"));
        assert!(debug.contains("3c3c3c3c"));
        assert!(debug.contains("<redacted>"));
    }
}
