//! The Android session runtime: dial, credential verification, input routing,
//! and the per-session `/mnt/term` handler.
//!
//! Networking is synchronous and owns one `TcpStream`; Kotlin calls it from a
//! background dispatcher.  The 9P byte pump itself is transport code, while
//! input, audio, and VFS state live here so they are host-testable.

use std::collections::HashMap;
use std::net::{TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use crypto::identity::{
    AuthorityKey, CertificateRef, Domain, IssuerId, KeyId, ParsedCredential, Revocations, RootPin,
    Subject, Uid,
};
use crypto::noise_ik::Dh25519;
use crypto::noise_ik::X25519;
use r9term_draw::Point;
use r9term_draw::chord::{
    ChordTuning, InlinePacketBatch, MobileChordMachine, P9_BTN_1, P9_BTN_2, P9_BTN_3,
    P9_BTN_WHEEL_DOWN, P9_BTN_WHEEL_UP, PointerTool, TouchAction,
};
use r9term_proto::handshake::{
    EnrolledCredentials, HandshakeError, ReverseTermSession, complete_sealed_bootstrap,
    reverse_ctl, run_enrolled_phase1,
};
use r9term_vfs::devs::PlatformHost;
use r9term_vfs::server::Term9pServer;
use zeroize::Zeroizing;

use crate::audio_io::PcmQueue;

/// Android `MotionEvent.ACTION_DOWN`.
pub const ACTION_DOWN: i32 = 0;
/// Android `MotionEvent.ACTION_UP`.
pub const ACTION_UP: i32 = 1;
/// Android `MotionEvent.ACTION_MOVE`.
pub const ACTION_MOVE: i32 = 2;
/// Android `MotionEvent.ACTION_CANCEL`.
pub const ACTION_CANCEL: i32 = 3;
/// Android `MotionEvent.ACTION_HOVER_MOVE`.
pub const ACTION_HOVER: i32 = 4;
/// A `ChordAccessoryBar` pill tap carried in the chord mask.
pub const ACTION_BAR: i32 = 5;

/// `PointerTool::Finger`.
pub const TOOL_FINGER: i32 = 0;
/// `PointerTool::Stylus`.
pub const TOOL_STYLUS: i32 = 1;
/// `PointerTool::Mouse`.
pub const TOOL_MOUSE: i32 = 2;

/// The dial and canonical enrolled-profile parameters for one session.
pub struct ConnectParams {
    pub endpoint: String,
    pub domain: String,
    pub uname: String,
    pub private_key: Zeroizing<[u8; 32]>,
    pub user_cred: Vec<u8>,
    pub gateway_cred: Vec<u8>,
    pub root_kid: u16,
    pub root_issuer: [u8; 16],
    pub root_ed25519_pub: [u8; 32],
    pub observed_epoch: u16,
    pub psk: Zeroizing<[u8; 32]>,
    pub msize: u32,
}

/// Offline profiles carry no independently published CRL snapshot. Chain
/// signatures, validity, principal bindings and delegated ceilings are still
/// checked; live revocation is enforced by the canonical session.
struct OfflineRevocations {
    domain: Domain,
}

impl Revocations for OfflineRevocations {
    fn domain(&self) -> Domain {
        self.domain
    }
    fn min_valid_epoch(&self) -> u16 {
        0
    }
    fn is_certificate_revoked(&self, _reference: CertificateRef) -> bool {
        false
    }
    fn is_user_revoked(&self, _domain: Domain, _uid: Uid) -> bool {
        false
    }
}

/// A refused connect, with a JNI-friendly negative code.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct SessionError {
    pub code: i32,
    pub message: String,
}

impl SessionError {
    fn new(code: i32, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }
}

impl From<HandshakeError> for SessionError {
    fn from(error: HandshakeError) -> Self {
        Self::new(-5, format!("bootstrap refused: {error:?}"))
    }
}

/// The negotiated session summary.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct SessionSummary {
    pub uid: u64,
    pub serial: u64,
    pub groups: Vec<u64>,
    pub server_epoch: u16,
}

pub struct SessionInfo {
    pub endpoint: String,
    pub domain: String,
    pub uname: String,
    pub peer_node_id: [u8; 16],
    pub msize: u32,
    /// Full-width authenticated identity when the client knows it (enrolled
    /// profile); protected Factotum profiles carry no principal assertion.
    pub summary: Option<SessionSummary>,
}

impl SessionInfo {
    /// A JSON object for `NativeBridge.nativeSessionInfo`.
    pub fn to_json(&self) -> String {
        let auth = match &self.summary {
            Some(v) => format!(
                "\"identity\":\"certified\",\"uid\":\"{}\",\"serial\":\"{}\",\"server_epoch\":{},\"groups\":[{}]",
                v.uid,
                v.serial,
                v.server_epoch,
                v.groups.iter().map(|g| format!("\"{g}\"")).collect::<Vec<_>>().join(",")
            ),
            None => "\"identity\":\"certified\"".into(),
        };
        format!(
            "{{\"endpoint\":{},\"domain\":{},\"uname\":{},\"peer_node_id\":\"{}\",\
             \"msize\":{},{}}}",
            json_string(&self.endpoint),
            json_string(&self.domain),
            json_string(&self.uname),
            hex(&self.peer_node_id),
            self.msize,
            auth
        )
    }
}

/// One live terminal session.
pub struct Session<H: PlatformHost> {
    pub id: i32,
    pub info: SessionInfo,
    pub server: Mutex<Term9pServer<H>>,
    pub audio: PcmQueue,
    chord: Mutex<MobileChordMachine>,
    transport: Mutex<Option<TcpStream>>,
    host: Arc<H>,
    dims: Mutex<(i32, i32)>,
}

impl<H: PlatformHost> Session<H> {
    /// Build a session around an already-verified identity.
    pub fn new(id: i32, host: Arc<H>, info: SessionInfo) -> Self {
        let server = Term9pServer::new_shared(host.clone());
        Self {
            id,
            info,
            server: Mutex::new(server),
            audio: PcmQueue::default(),
            chord: Mutex::new(MobileChordMachine::new(ChordTuning::default())),
            transport: Mutex::new(None),
            host,
            dims: Mutex::new((1, 1)),
        }
    }

    fn with_transport(&self, stream: TcpStream) {
        *self.transport.lock().unwrap_or_else(|e| e.into_inner()) = Some(stream);
    }

    /// Whether the TCP transport is still held.
    pub fn is_connected(&self) -> bool {
        self.transport.lock().unwrap_or_else(|e| e.into_inner()).is_some()
    }

    /// Close the transport.
    pub fn disconnect(self: &Arc<Self>) -> bool {
        self.transport
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take()
            .inspect(|stream| {
                let _ = stream.shutdown(std::net::Shutdown::Both);
            })
            .is_some()
    }

    /// The platform host.
    pub fn host(&self) -> &H {
        &self.host
    }

    /// The last logical screen size.
    pub fn dims(&self) -> (i32, i32) {
        *self.dims.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Apply one normalized pointer step and queue the 49-byte records.
    #[allow(clippy::too_many_arguments)]
    pub fn send_mouse_motion(
        &self,
        tool: i32,
        action: i32,
        x: i32,
        y: i32,
        hw_buttons: i32,
        chord_mask: i32,
        pointer_count: i32,
        msec: u32,
    ) -> usize {
        let tool = match tool {
            TOOL_STYLUS => PointerTool::Stylus,
            TOOL_MOUSE => PointerTool::Mouse,
            _ => PointerTool::Finger,
        };
        let xy = Point::new(x, y);
        let pointers = pointer_count.clamp(1, 10) as u8;
        if action == ACTION_BAR {
            return self.send_chord_modifier(chord_mask, msec);
        }
        let touch = match action {
            ACTION_DOWN if pointers > 1 => {
                TouchAction::PointerDown { pointer_id: 1, xy, total_pointers: pointers }
            }
            ACTION_DOWN => TouchAction::Down { pointer_id: 0, xy },
            ACTION_UP => TouchAction::Up { xy },
            ACTION_MOVE => {
                TouchAction::Move { primary_xy: xy, centroid_xy: xy, total_pointers: pointers }
            }
            ACTION_CANCEL => TouchAction::Cancel,
            ACTION_HOVER => TouchAction::HoverOrScroll { xy, vscroll_ticks: 0 },
            _ => return 0,
        };
        let batch = self
            .chord
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .on_pointer_event(tool, touch, hw_buttons, msec);
        self.push_batch(&batch)
    }

    /// Translate a `[B1]`/`[B2]`/`[B3]` bar mask into chord records.
    pub fn send_chord_modifier(&self, mask: i32, msec: u32) -> usize {
        let mut total = 0usize;
        let mut chord = self.chord.lock().unwrap_or_else(|e| e.into_inner());
        if mask & P9_BTN_1 != 0 {
            let batch = chord.on_toggle_b1_latch(msec);
            total += self.push_batch_locked(&batch);
        }
        for bit in [P9_BTN_2, P9_BTN_3] {
            if mask & bit != 0 {
                let batch = chord.on_accessory_modifier_tap(bit, msec);
                total += self.push_batch_locked(&batch);
            }
        }
        total
    }

    /// Queue standalone wheel pulses.
    pub fn send_scroll(&self, x: i32, y: i32, ticks: i32, msec: u32) -> usize {
        if ticks == 0 {
            return 0;
        }
        let bit = if ticks > 0 { P9_BTN_WHEEL_UP } else { P9_BTN_WHEEL_DOWN };
        let mut batch = InlinePacketBatch::empty();
        let chord = self.chord.lock().unwrap_or_else(|e| e.into_inner());
        for _ in 0..ticks.unsigned_abs().min(4) {
            let base =
                chord.ui_state().active_wire_buttons & !(P9_BTN_WHEEL_UP | P9_BTN_WHEEL_DOWN);
            batch.push(r9term_draw::chord::Plan9MouseRecord::motion(
                Point::new(x, y),
                base | bit,
                msec,
            ));
            batch.push(r9term_draw::chord::Plan9MouseRecord::motion(Point::new(x, y), base, msec));
        }
        self.push_batch_locked(&batch)
    }

    /// Toggle the latched `B1` selection.
    pub fn toggle_b1_latch(&self, msec: u32) -> usize {
        let batch = self.chord.lock().unwrap_or_else(|e| e.into_inner()).on_toggle_b1_latch(msec);
        self.push_batch(&batch)
    }

    /// Queue one UTF-8 rune for `/dev/cons`.
    pub fn send_key_rune(&self, rune: u32) -> bool {
        let Some(ch) = char::from_u32(rune) else { return false };
        self.server.lock().unwrap_or_else(|e| e.into_inner()).input.push_cons_rune(ch);
        true
    }

    /// Sync `/dev/snarf` through the platform clipboard callback.
    pub fn sync_snarf(&self) -> Result<(), &'static str> {
        let text = self.host.get_clipboard()?;
        self.host.set_clipboard(&text)
    }

    /// Push PCM into the local queue and the Android sink.
    pub fn write_audio(&self, pcm: &[u8]) -> usize {
        let accepted = self.audio.push(pcm);
        let _ = self.host.write_audio(pcm);
        accepted
    }

    /// Tell `/dev/mouse` readers about a rotation or split-screen resize.
    pub fn resize(&self, width: i32, height: i32, msec: u32) {
        *self.dims.lock().unwrap_or_else(|e| e.into_inner()) = (width, height);
        self.server
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .input
            .notify_resize(width, height, msec);
    }

    fn push_batch(&self, batch: &InlinePacketBatch) -> usize {
        self.push_batch_locked(batch)
    }

    fn push_batch_locked(&self, batch: &InlinePacketBatch) -> usize {
        let n = batch.as_slice().len();
        if n != 0 {
            self.server.lock().unwrap_or_else(|e| e.into_inner()).input.push_mouse_batch(batch);
        }
        n
    }
}

/// The process-wide session table.
pub struct SessionRuntime<H: PlatformHost> {
    host: Arc<H>,
    sessions: Mutex<HashMap<i32, Arc<Session<H>>>>,
    next_id: AtomicI32,
    last_error: Mutex<String>,
}

impl<H: PlatformHost> SessionRuntime<H> {
    /// A runtime over one platform host.
    pub fn new(host: H) -> Self {
        Self {
            host: Arc::new(host),
            sessions: Mutex::new(HashMap::new()),
            next_id: AtomicI32::new(1),
            last_error: Mutex::new(String::new()),
        }
    }

    /// The last connect failure.
    pub fn last_error(&self) -> String {
        self.last_error.lock().unwrap_or_else(|e| e.into_inner()).clone()
    }

    /// The platform host.
    pub fn host(&self) -> &Arc<H> {
        &self.host
    }

    /// Dial, verify, and register a session.
    pub fn connect(self: &Arc<Self>, params: ConnectParams) -> Result<i32, SessionError> {
        match self.try_connect(params) {
            Ok(id) => Ok(id),
            Err(error) => {
                *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = error.message.clone();
                Err(error)
            }
        }
    }

    fn try_connect(self: &Arc<Self>, params: ConnectParams) -> Result<i32, SessionError> {
        let addr = parse_endpoint(&params.endpoint)?;
        if params.observed_epoch == 0 {
            return Err(SessionError::new(-3, "enrollment epoch must be nonzero"));
        }
        if params.root_ed25519_pub == [0u8; 32] {
            return Err(SessionError::new(-3, "root public key is all zero"));
        }
        let root = RootPin {
            domain: Domain::from_name(&params.domain),
            key: AuthorityKey {
                issuer_id: IssuerId::new(params.root_issuer)
                    .map_err(|_| SessionError::new(-3, "root issuer must be nonzero"))?,
                kid: KeyId::new(params.root_kid)
                    .map_err(|_| SessionError::new(-3, "root key id must be nonzero"))?,
                ed25519_pub: params.root_ed25519_pub,
            },
        };
        let local_pub = X25519.pubkey_from_secret(&params.private_key);
        let revocations = OfflineRevocations { domain: root.domain };
        let user_parsed = ParsedCredential::from_bytes(&params.user_cred)
            .map_err(|e| SessionError::new(-3, format!("client credential refused: {e:?}")))?;
        let user = user_parsed
            .verify(&root, &local_pub, params.observed_epoch, &revocations)
            .map_err(|e| SessionError::new(-3, format!("client credential refused: {e:?}")))?;
        if !matches!(user.leaf().fields.subject, Subject::User(_)) {
            return Err(SessionError::new(-3, "client credential must carry a named user"));
        }
        let gateway = ParsedCredential::from_bytes(&params.gateway_cred)
            .map_err(|e| SessionError::new(-3, format!("server credential refused: {e:?}")))?;
        if gateway.leaf().fields.subject != Subject::Node {
            return Err(SessionError::new(-3, "server credential must carry the node role"));
        }
        let gateway_pub = gateway.leaf().fields.static_x25519_pub;
        gateway
            .verify(&root, &gateway_pub, params.observed_epoch, &revocations)
            .map_err(|e| SessionError::new(-3, format!("server credential refused: {e:?}")))?;

        let mut ephemeral_secret = Zeroizing::new([0u8; 32]);
        getrandom_fill(&mut ephemeral_secret[..])?;
        let mut nonce_salt = [0u8; 8];
        getrandom_fill(&mut nonce_salt)?;
        let credentials = EnrolledCredentials {
            domain: params.domain.clone(),
            uname: params.uname.clone(),
            local_static_priv: *params.private_key,
            psk: *params.psk,
            ephemeral_secret: *ephemeral_secret,
            nonce_salt,
            user_cred: params.user_cred.clone(),
            gateway_cred: params.gateway_cred.clone(),
            root,
            server_pub: gateway_pub,
            observed_epoch: params.observed_epoch,
            requested_msize: params.msize,
        };
        let mut stream = dial(&addr)?;
        let secrets = run_enrolled_phase1(&credentials, &mut stream).map_err(SessionError::from)?;
        let ctl = reverse_ctl(secrets.negotiated_msize, "rio").map_err(SessionError::from)?;
        let reverse = complete_sealed_bootstrap(&secrets, &params.uname, &ctl, &mut stream)
            .map_err(SessionError::from)?;
        let info = SessionInfo {
            endpoint: params.endpoint.clone(),
            domain: params.domain.clone(),
            uname: params.uname.clone(),
            peer_node_id: secrets.peer_node_id,
            msize: secrets.negotiated_msize,
            summary: Some(SessionSummary {
                uid: secrets.uid,
                serial: secrets.serial,
                groups: secrets.effective_groups.clone(),
                server_epoch: secrets.server_epoch,
            }),
        };
        self.register_terminal(stream, reverse, info)
    }

    /// Managed devices use the same protected profile and sealed terminal as desktop.
    pub fn connect_profile(
        self: &Arc<Self>,
        endpoint: String,
        domain: String,
        uname: String,
        profile: &str,
        rpc: &str,
    ) -> Result<i32, SessionError> {
        use meshsession::segmented::{file_rpc, terminal};
        let connect = || {
            if !std::path::Path::new(rpc).is_absolute() {
                return Err(SessionError::new(-2, "invalid profile endpoint"));
            }
            terminal::profile(profile).map_err(|e| SessionError::new(-2, e))?;
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .open(rpc)
                .map_err(|_| SessionError::new(-3, "protected profile unavailable"))?;
            let agent = file_rpc(file, 4096).map_err(|e| SessionError::new(-3, e))?;
            let mut stream = dial(&parse_endpoint(&endpoint)?)?;
            let channel = terminal::dial(&mut stream, agent, profile, "/mnt/cpu", &uname)
                .map_err(|e| SessionError::new(-5, e))?;
            let ctl = reverse_ctl(channel.msize, "rio").map_err(SessionError::from)?;
            let reverse = channel.bootstrap().finish(&uname, &ctl, &mut stream)
                .map_err(SessionError::from)?;
            let info = SessionInfo {
                endpoint,
                domain,
                uname,
                peer_node_id: channel.peer,
                msize: channel.msize,
                summary: None,
            };
            self.register_terminal(stream, reverse, info)
        };
        connect().inspect_err(|err| {
            *self.last_error.lock().unwrap_or_else(|e| e.into_inner()) = err.message.clone()
        })
    }

    fn register_terminal(
        self: &Arc<Self>,
        mut stream: TcpStream,
        reverse: ReverseTermSession,
        info: SessionInfo,
    ) -> Result<i32, SessionError> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let session = Session::new(id, self.host.clone(), info);
        let input = session
            .server
            .lock()
            .map_err(|_| SessionError::new(-5, "terminal unavailable"))?
            .input
            .clone();
        let mut term = r9term_vfs::session::TermSession::new(
            reverse,
            Term9pServer::new_shared_with_input(self.host.clone(), input),
        );
        stream
            .set_read_timeout(None)
            .map_err(|_| SessionError::new(-4, "transport unavailable"))?;
        session.with_transport(
            stream.try_clone().map_err(|_| SessionError::new(-4, "transport unavailable"))?,
        );
        let runtime = Arc::downgrade(self);
        self.register(session);
        if std::thread::Builder::new()
            .spawn(move || {
                let _ = term.serve(&mut stream);
                if let Some(runtime) = runtime.upgrade() {
                    runtime.disconnect(id);
                }
            })
            .is_err()
        {
            self.disconnect(id);
            return Err(SessionError::new(-5, "terminal worker unavailable"));
        }
        Ok(id)
    }

    /// Register a pre-built session (tests and loopback harnesses).
    pub fn register(&self, session: Session<H>) -> i32 {
        let id = session.id;
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).insert(id, Arc::new(session));
        id
    }

    /// Look up a session.
    pub fn session(&self, id: i32) -> Option<Arc<Session<H>>> {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).get(&id).cloned()
    }

    /// Drop and close a session.
    pub fn disconnect(&self, id: i32) -> bool {
        let session = self.sessions.lock().unwrap_or_else(|e| e.into_inner()).remove(&id);
        session.is_some_and(|session| session.disconnect())
    }

    /// The live session count.
    pub fn len(&self) -> usize {
        self.sessions.lock().unwrap_or_else(|e| e.into_inner()).len()
    }

    /// Whether no session is registered.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

fn parse_endpoint(endpoint: &str) -> Result<String, SessionError> {
    let endpoint = endpoint.trim();
    if endpoint.is_empty() {
        return Err(SessionError::new(-2, "empty endpoint"));
    }
    let Some(rest) = endpoint.strip_prefix("tcp!") else {
        return Ok(endpoint.to_string());
    };
    let mut parts = rest.split('!');
    let host = parts.next().unwrap_or("");
    let port = parts.next().unwrap_or("564");
    if host.is_empty() || port.parse::<u16>().is_err() {
        return Err(SessionError::new(-2, "malformed tcp!host!port endpoint"));
    }
    let host = if host.contains(':') && !host.starts_with('[') {
        format!("[{host}]")
    } else {
        host.to_string()
    };
    Ok(format!("{host}:{port}"))
}

fn getrandom_fill(bytes: &mut [u8]) -> Result<(), SessionError> {
    getrandom::fill(bytes).map_err(|_| SessionError::new(-4, "platform RNG failed"))
}

fn dial(addr: &str) -> Result<TcpStream, SessionError> {
    let target = addr
        .to_socket_addrs()
        .map_err(|e| SessionError::new(-2, format!("endpoint resolve failed: {e}")))?
        .next()
        .ok_or_else(|| SessionError::new(-2, "endpoint resolved to no address"))?;
    let stream = TcpStream::connect_timeout(&target, Duration::from_secs(15))
        .map_err(|e| SessionError::new(-4, format!("TCP connect failed: {e}")))?;
    let _ = stream.set_nodelay(true);
    let _ = stream.set_read_timeout(Some(Duration::from_secs(30)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(30)));
    Ok(stream)
}

fn hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(DIGITS[(byte >> 4) as usize] as char);
        out.push(DIGITS[(byte & 0x0f) as usize] as char);
    }
    out
}

fn json_string(value: &str) -> String {
    let mut out = String::with_capacity(value.len() + 2);
    out.push('"');
    for ch in value.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use r9term_vfs::devs::{SafEntryMeta, SensorSnapshot};
    use std::os::fd::OwnedFd;

    struct MockHost;

    impl PlatformHost for MockHost {
        fn get_clipboard(&self) -> Result<String, &'static str> {
            Ok("snarf".into())
        }
        fn set_clipboard(&self, _text: &str) -> Result<(), &'static str> {
            Ok(())
        }
        fn stat_saf_path(&self, _rel_path: &str) -> Result<SafEntryMeta, &'static str> {
            Ok(SafEntryMeta { name: "x".into(), is_dir: false, size: 0, mtime_sec: 0, qid_hash: 0 })
        }
        fn list_saf_dir(&self, _rel_path: &str) -> Result<Vec<SafEntryMeta>, &'static str> {
            Ok(Vec::new())
        }
        fn open_saf_fd(
            &self,
            _rel_path: &str,
            _mode: u8,
            _create: bool,
        ) -> Result<OwnedFd, &'static str> {
            Err("mock")
        }
        fn read_sensors(&self) -> SensorSnapshot {
            SensorSnapshot::default()
        }
        fn capture_jpeg(&self, _lens: &str) -> Result<Vec<u8>, &'static str> {
            Err("mock")
        }
        fn scan_qr_once(&self) -> Result<String, &'static str> {
            Err("mock")
        }
        fn post_notification(&self, _title: &str, _body: &str) -> Result<(), &'static str> {
            Ok(())
        }
        fn launch_intent_uri(&self, _uri_or_mime: &str) -> Result<(), &'static str> {
            Ok(())
        }
        fn write_audio(&self, _pcm: &[u8]) -> Result<(), &'static str> {
            Ok(())
        }
    }

    fn info() -> SessionInfo {
        SessionInfo {
            endpoint: "tcp!10.0.0.1!564".into(),
            domain: "lab.r9".into(),
            uname: "alice".into(),
            peer_node_id: [0xAB; 16],
            msize: 65_536,
            summary: Some(SessionSummary {
                uid: (1u64 << 53) + 1,
                serial: 7,
                groups: vec![0, (1u64 << 32) + 1],
                server_epoch: 4,
            }),
        }
    }

    fn session() -> Arc<Session<MockHost>> {
        Arc::new(Session::new(1, Arc::new(MockHost), info()))
    }

    #[test]
    fn pointer_motion_becomes_exact_49_byte_mouse_records() {
        let s = session();
        assert_eq!(s.send_mouse_motion(TOOL_FINGER, ACTION_DOWN, 40, 80, 0, 0, 1, 1000), 1);
        assert_eq!(s.send_mouse_motion(TOOL_FINGER, ACTION_MOVE, 140, 80, 0, 0, 1, 1080), 1);
        let mut out = [0u8; 49];
        {
            let hub = &s.server.lock().unwrap().input;
            assert_eq!(hub.read_mouse_49b(&mut out), 49);
            assert_eq!(&out[..13], b"m        140 ");
            assert_eq!(&out[25..37], b"          1 ");
            assert_eq!(hub.read_mouse_49b(&mut out), 0, "pure motion coalesces");
        }
        assert_eq!(s.send_mouse_motion(TOOL_FINGER, ACTION_UP, 140, 80, 0, 0, 1, 1200), 1);
        let hub = &s.server.lock().unwrap().input;
        assert_eq!(hub.read_mouse_49b(&mut out), 49);
        assert_eq!(hub.pop_mouse(), None);
    }

    #[test]
    fn bar_modifier_pins_the_b1_selection_and_emits_cut() {
        let s = session();
        s.send_mouse_motion(TOOL_FINGER, ACTION_DOWN, 10, 20, 0, 0, 1, 0);
        let n = s.send_chord_modifier(P9_BTN_2, 20);
        assert_eq!(n, 2);
        let hub = &s.server.lock().unwrap().input;
        assert_eq!(hub.pop_mouse().unwrap().buttons, P9_BTN_1);
        let chord = hub.pop_mouse().unwrap();
        assert_eq!(chord.buttons, P9_BTN_1 | P9_BTN_2);
        assert_eq!(chord.xy, Point::new(10, 20));
        assert_eq!(hub.pop_mouse().unwrap().buttons, P9_BTN_1);
    }

    #[test]
    fn keys_scroll_audio_and_resize_reach_the_terminal_tree() {
        let s = session();
        assert!(s.send_key_rune('é' as u32));
        {
            let mut cons = [0u8; 4];
            let hub = &s.server.lock().unwrap().input;
            assert_eq!(hub.read_cons(&mut cons), 2);
            assert_eq!(&cons[..2], "é".as_bytes());
        }

        assert_eq!(s.send_scroll(5, 6, -2, 30), 4);
        assert_eq!(s.audio.push(&[1, 2, 3, 4]), 4);
        assert_eq!(s.write_audio(&[5, 6]), 2);
        assert_eq!(s.audio.len(), 6);
        s.resize(1080, 1920, 40);
        assert_eq!(s.dims(), (1080, 1920));
        assert!(s.sync_snarf().is_ok());
    }

    #[test]
    fn runtime_registers_and_removes_test_sessions() {
        let runtime = SessionRuntime::new(MockHost);
        let s = Session::new(42, Arc::new(MockHost), info());
        assert_eq!(runtime.register(s), 42);
        assert_eq!(runtime.len(), 1);
        assert_eq!(
            runtime.session(42).unwrap().info.summary.as_ref().unwrap().uid,
            (1u64 << 53) + 1
        );
        assert!(!runtime.disconnect(42));
        assert!(runtime.is_empty());
        assert!(runtime.session(42).is_none());
    }

    #[test]
    fn endpoint_forms_are_normalized_and_refused() {
        assert_eq!(parse_endpoint("tcp!10.0.0.1!564").unwrap(), "10.0.0.1:564");
        assert_eq!(parse_endpoint("tcp!edge.lab.r9").unwrap(), "edge.lab.r9:564");
        assert_eq!(parse_endpoint("tcp!fe80::1!564").unwrap(), "[fe80::1]:564");
        assert!(parse_endpoint("tcp!!564").is_err());
        assert!(parse_endpoint("").is_err());
    }

    #[test]
    fn certified_metadata_uses_full_width_identity_and_no_legacy_ids() {
        let summary = SessionInfo { summary: None, ..info() }.to_json();
        assert!(summary.contains("\"identity\":\"certified\""));
        assert!(!summary.contains("\"uid\"") && !summary.contains("\"serial\""));
        let full = info().to_json();
        assert!(full.contains("\"identity\":\"certified\""));
        assert!(full.contains(&format!("\"uid\":\"{}\"", (1u64 << 53) + 1)));
        assert!(full.contains(&format!("\"groups\":[\"0\",\"{}\"]", (1u64 << 32) + 1)));
        assert!(!full.contains("legacy"));
        let runtime = Arc::new(SessionRuntime::new(MockHost));
        assert!(
            runtime
                .connect_profile(
                    "127.0.0.1:1".into(),
                    "lab.r9".into(),
                    "alice".into(),
                    "work",
                    "relative"
                )
                .is_err()
        );
        assert!(runtime.is_empty());
    }

    #[test]
    fn info_json_is_valid_kotlin_json_input() {
        let json = info().to_json();
        assert!(json.contains("\"domain\":\"lab.r9\""));
        assert!(json.contains(&format!("\"uid\":\"{}\"", (1u64 << 53) + 1)));
        assert!(json.contains("\"peer_node_id\":\"abab"));
        assert_eq!(r9term_proto::handshake::NOISE_PROLOGUE, b"9P2000.aead/factotum");
    }
}
