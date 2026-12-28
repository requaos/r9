//! The background drawterm session: dial, Noise_IKpsk2, and the 9P pump.

use std::fmt;
use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crypto::identity::ParsedCredential;
use crypto::mac::blake3_hash;
use crypto::noise_ik::{Dh25519, X25519};
use meshsession::segmented::{file_rpc, terminal};
use r9term_proto::handshake::{
    BootstrapSecrets, EnrolledCredentials, HandshakeError, complete_sealed_bootstrap,
    reverse_ctl, run_enrolled_phase1,
};
use r9term_proto::mux::MuxError;
use r9term_vfs::server::Term9pServer;
use r9term_vfs::session::{TermSession, TermSessionError};
use zeroize::Zeroizing;

use crate::cli::{DEFAULT_PORT, Options};
use crate::host::{DesktopEvent, DesktopHost};
use crate::profile::{ProfileError, ProfileStore};
use crate::surface::{FrameMailbox, MailboxPresenter};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
const IO_TIMEOUT: Duration = Duration::from_secs(30);
const POLL_TIMEOUT: Duration = Duration::from_millis(100);

/// The stored canonical credentials of an enrolled desktop client.
///
/// The client static secret is generated locally and never leaves this
/// profile; the offline verification QR only carries the public anchor and
/// commits to the enrollment file.
#[derive(Clone, Eq, PartialEq)]
pub struct EnrolledLogin {
    /// The locally generated client X25519 static secret.
    pub client_static_secret: Zeroizing<[u8; 32]>,
    /// Exact canonical `R9CRED\0\0` bytes for the client `User` credential.
    pub user_cred: Vec<u8>,
    /// Exact canonical `R9CRED\0\0` bytes for the gateway `Node` credential.
    pub gateway_cred: Vec<u8>,
    /// The domain PSK (all zero when the offline bundle carries none).
    pub psk: Zeroizing<[u8; 32]>,
    /// The Pi's X25519 static public key (bound by the gateway credential).
    pub server_pub: [u8; 32],
    /// The authentication domain.
    pub domain: String,
    /// The remote Plan 9 user.
    pub uname: String,
    /// The gateway dial string (`tcp!host!port`, `host:port`, ...).
    pub endpoint: String,
    /// The root authority key id.
    pub root_kid: u16,
    /// The root authority issuer id.
    pub root_issuer: [u8; 16],
    /// The root authority Ed25519 public key.
    pub root_ed25519_pub: [u8; 32],
    /// The observed domain epoch.
    pub observed_epoch: u16,
}

/// Summary of canonical credentials that passed local verification.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct VerifiedEnrolled {
    pub uid: u64,
    pub user_serial: u64,
    pub gateway_serial: u64,
    pub user_groups: Vec<u64>,
    pub gateway_groups: Vec<u64>,
}

impl EnrolledLogin {
    /// The X25519 public key bound to the stored static secret.
    pub fn client_public_key(&self) -> [u8; 32] {
        X25519.pubkey_from_secret(&self.client_static_secret)
    }

    /// Digest of the exact stored user credential bytes.
    pub fn user_cred_digest(&self) -> [u8; 32] {
        blake3_hash(&self.user_cred)
    }

    /// Digest of the exact stored gateway credential bytes.
    pub fn gateway_cred_digest(&self) -> [u8; 32] {
        blake3_hash(&self.gateway_cred)
    }

    /// Parse the stored client credential without trusting it.
    pub fn user_credential(&self) -> Result<ParsedCredential, SessionError> {
        ParsedCredential::from_bytes(&self.user_cred)
            .map_err(|error| SessionError::new(format!("client credential refused: {error:?}")))
    }

    /// Parse the stored gateway credential without trusting it.
    pub fn gateway_credential(&self) -> Result<ParsedCredential, SessionError> {
        ParsedCredential::from_bytes(&self.gateway_cred)
            .map_err(|error| SessionError::new(format!("server credential refused: {error:?}")))
    }

    /// Verify the stored canonical credentials, domain, endpoint and key
    /// bindings.  No network traffic is sent before this succeeds.
    pub fn verify(&self) -> Result<VerifiedEnrolled, SessionError> {
        validate_auth_domain(&self.domain)?;
        validate_remote_user(&self.uname)?;
        let _endpoint = parse_dial_endpoint(&self.endpoint)?;
        if self.server_pub == [0u8; 32] {
            return Err(SessionError::new("server public key is all zero"));
        }
        let root = crate::canonical::root_pin(
            &self.domain,
            self.root_kid,
            self.root_issuer,
            self.root_ed25519_pub,
        )
        .map_err(SessionError::new)?;
        let local_pub = self.client_public_key();
        let pair = crate::canonical::verify_pair(
            &root,
            &self.user_cred,
            &self.gateway_cred,
            &local_pub,
            &self.server_pub,
            self.observed_epoch,
        )
        .map_err(SessionError::new)?;
        Ok(VerifiedEnrolled {
            uid: pair.uid,
            user_serial: pair.user_serial,
            gateway_serial: pair.gateway_serial,
            user_groups: pair.user_groups,
            gateway_groups: pair.gateway_groups,
        })
    }
}

impl fmt::Debug for EnrolledLogin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EnrolledLogin")
            .field("client_static_secret", &"<redacted>")
            .field("user_cred", &crate::profile::hex_encode(&self.user_cred_digest()))
            .field("gateway_cred", &crate::profile::hex_encode(&self.gateway_cred_digest()))
            .field("psk", &"<redacted>")
            .field("server_pub", &crate::profile::hex_encode(&self.server_pub))
            .field("domain", &self.domain)
            .field("uname", &self.uname)
            .field("endpoint", &self.endpoint)
            .field("root_kid", &self.root_kid)
            .field("root_issuer", &crate::profile::hex_encode(&self.root_issuer))
            .field("root_ed25519_pub", &crate::profile::hex_encode(&self.root_ed25519_pub))
            .field("observed_epoch", &self.observed_epoch)
            .finish()
    }
}

/// How a session authenticates.
#[derive(Clone, Eq, PartialEq)]
#[allow(clippy::large_enum_variant)]
pub enum Login {
    Certified { profile: String, rpc: String },
    Enrolled(EnrolledLogin),
}

impl fmt::Debug for Login {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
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
        let login = match &options.profile {
            Some(profile) => Login::Certified {
                profile: profile.clone(),
                rpc: options
                    .factotum_rpc
                    .clone()
                    .unwrap_or_else(|| meshsession::FACTOTUM_RPC.into()),
            },
            None => {
                return Err(SessionError::new(
                    "remote mode requires --profile or --enrolled-profile",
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
        Login::Certified { .. } => Ok(()),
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
    /// The authenticated principal (full width).
    pub uid: u64,
    /// The authenticated certificate serial (full width).
    pub serial: u64,
    /// The authenticated effective group set (full width).
    pub groups: Vec<u64>,
}

impl std::fmt::Display for SessionInfo {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} {}@{} uid={} serial={} groups={:?} msize={} node={}",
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
        Login::Enrolled(enrolled) => {
            let secrets = run_phase1(config, &mut stream)?;
            let ctl = reverse_ctl(secrets.negotiated_msize, &config.remote_cmd)?;
            let reverse = complete_sealed_bootstrap(&secrets, &config.uname, &ctl, &mut stream)?;
            let verified = enrolled.verify()?;
            (
                reverse,
                SessionInfo {
                    endpoint: config.endpoint(),
                    domain: config.domain.clone(),
                    uname: config.uname.clone(),
                    peer_node_id: secrets.peer_node_id,
                    msize: secrets.negotiated_msize,
                    uid: verified.uid,
                    serial: verified.user_serial,
                    groups: verified.user_groups,
                }
                .to_string(),
            )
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

/// Run the canonical enrolled-client bootstrap over `stream`.
pub fn run_phase1<RW: Read + Write>(
    config: &SessionConfig,
    stream: &mut RW,
) -> Result<BootstrapSecrets, SessionError> {
    validate_config(config)?;
    match &config.login {
        Login::Certified { .. } => Err(SessionError::new("wrong login mode")),
        Login::Enrolled(enrolled) => {
            let root = crate::canonical::root_pin(
                &enrolled.domain,
                enrolled.root_kid,
                enrolled.root_issuer,
                enrolled.root_ed25519_pub,
            )
            .map_err(SessionError::new)?;
            let mut ephemeral_secret = Zeroizing::new([0u8; 32]);
            getrandom::fill(&mut *ephemeral_secret)
                .map_err(|_| SessionError::new("platform RNG failed"))?;
            let mut nonce_salt = [0u8; 8];
            getrandom::fill(&mut nonce_salt)
                .map_err(|_| SessionError::new("platform RNG failed"))?;
            let credentials = EnrolledCredentials {
                domain: enrolled.domain.clone(),
                uname: config.uname.clone(),
                local_static_priv: *enrolled.client_static_secret,
                psk: *enrolled.psk,
                ephemeral_secret: *ephemeral_secret,
                nonce_salt,
                user_cred: enrolled.user_cred.clone(),
                gateway_cred: enrolled.gateway_cred.clone(),
                root,
                server_pub: enrolled.server_pub,
                observed_epoch: enrolled.observed_epoch,
                requested_msize: config.msize,
            };
            run_enrolled_phase1(&credentials, stream).map_err(SessionError::from)
        }
    }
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
            login: Login::Certified {
                profile: "work".to_string(),
                rpc: "/mnt/agent/rpc".to_string(),
            },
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
    fn remote_options_require_a_profile() {
        let mut options = Options::default();
        assert!(SessionConfig::from_options(&options).is_err());
        options.profile = Some("work".to_string());
        let config = SessionConfig::from_options(&options).unwrap();
        assert_eq!(
            config.login,
            Login::Certified {
                profile: "work".to_string(),
                rpc: meshsession::FACTOTUM_RPC.to_string(),
            }
        );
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
            groups: vec![0, 5],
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
    fn protected_profile_builds_the_certified_login() {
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
    fn login_debug_redacts_enrolled_secrets() {
        let enrolled = EnrolledLogin {
            client_static_secret: Zeroizing::new([0x5A; 32]),
            user_cred: vec![0xAB; 304],
            gateway_cred: vec![0xCD; 304],
            psk: Zeroizing::new([0x5B; 32]),
            server_pub: [0x3C; 32],
            domain: "lab.r9".into(),
            uname: "glenda".into(),
            endpoint: "tcp!127.0.0.1!17010".into(),
            root_kid: 1,
            root_issuer: [0x11; 16],
            root_ed25519_pub: [0x99; 32],
            observed_epoch: 1,
        };
        let debug = format!("{:?}", Login::Enrolled(enrolled));
        assert!(!debug.contains("5a5a5a5a"));
        assert!(!debug.contains("5b5b5b5b"));
        assert!(!debug.contains("abababab"));
        assert!(debug.contains("3c3c3c3c"));
        assert!(debug.contains("<redacted>"));
    }
}
