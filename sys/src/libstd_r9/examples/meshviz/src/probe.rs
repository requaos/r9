#![forbid(unsafe_code)]

//! Sealed compound probe client, live bounded transport, and authenticated
//! inference principal-capability bridge (M4.3).
//!
//! The probe sends one `Walk -> Open(OBIN) -> Read -> Clunk` compound script
//! with `SOFT_MOUNT` and a relative `EXT_DEADLINE` over the sealed
//! `9P2000.aead` metadata lane. It reports exact request/response wire bytes
//! (including framing), requires the volatile reply class/granted mode, and
//! supports active close cancellation of an in-flight request.

use std::collections::BTreeMap;
use std::io::{self, Read, Write};
use std::net::{Shutdown, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crypto::identity::Uid;
use crypto::lane::{Direction, MeshLane};
use crypto::mac::Blake3;
use r9_9p::tlv::{Exts, QidVolatility};
use r9_9p::{FID_CURRENT, Msg, NOFID, NOTAG, OREAD, VolatilityClass, read_message, write_message};
use r9_rbac::PermMask;
use r9term_proto::handshake::BootstrapSecrets;
use r9term_proto::mux::{FrameFlags, MuxError, SealedAeadMux};

use crate::collector::{
    CancelAck, PeerTarget, ProbeRequest, ProbeSubmitError, ProbeTransport, TransportOutcome,
    WireBytes,
};
use crate::wire::{RecordFormat, SnapshotToken, MAX_RECORD_BYTES};

pub const PROBE_MSIZE: u32 = 8192;
pub const PROBE_ROOT_FID: u32 = 1;
pub const PROBE_TEARDOWN_CLOSE_BYTES: u64 = 0;
const NANOS_PER_MS: u64 = 1_000_000;
const MAX_PROBE_PATH_COMPONENTS: usize = 16;
const MAX_DEADLINE_MS: u64 = u64::MAX / NANOS_PER_MS;
const MAX_PROBE_COUNT: u32 = (512 * MAX_RECORD_BYTES) as u32;

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum ProbeError {
    Io(String),
    Sealed(String),
    Protocol(&'static str),
    Refused(String),
    PermissionDenied,
    DeadlineExpired,
    Closed,
    Unsupported(&'static str),
}

impl std::fmt::Display for ProbeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Io(message) => write!(f, "probe io: {message}"),
            Self::Sealed(message) => write!(f, "probe sealed: {message}"),
            Self::Protocol(message) => write!(f, "probe protocol: {message}"),
            Self::Refused(message) => write!(f, "probe refused: {message}"),
            Self::PermissionDenied => write!(f, "probe: permission denied"),
            Self::DeadlineExpired => write!(f, "probe: deadline expired"),
            Self::Closed => write!(f, "probe: connection closed"),
            Self::Unsupported(message) => write!(f, "probe: unsupported {message}"),
        }
    }
}

impl std::error::Error for ProbeError {}

impl From<io::Error> for ProbeError {
    fn from(error: io::Error) -> Self {
        Self::Io(error.to_string())
    }
}

impl From<MuxError> for ProbeError {
    fn from(error: MuxError) -> Self {
        Self::Sealed(format!("{error:?}"))
    }
}

/// Checked millisecond-to-nanosecond conversion for a relative deadline.
pub fn relative_deadline_ns(ms: u64) -> Result<u64, ProbeError> {
    if ms == 0 || ms > MAX_DEADLINE_MS {
        return Err(ProbeError::DeadlineExpired);
    }
    ms.checked_mul(NANOS_PER_MS).ok_or(ProbeError::DeadlineExpired)
}

/// Exact wire-byte counters shared by a connection and its canceller.
#[derive(Clone, Debug, Default)]
pub struct ProbeWireCounters {
    tx: Arc<AtomicU64>,
    rx: Arc<AtomicU64>,
}

impl ProbeWireCounters {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn record_tx_bytes(&self, bytes: usize) {
        self.add_tx(bytes);
    }

    pub fn record_rx_bytes(&self, bytes: usize) {
        self.add_rx(bytes);
    }

    fn add_tx(&self, bytes: usize) {
        let _ = self.tx.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            Some(current.saturating_add(bytes as u64))
        });
    }

    fn add_rx(&self, bytes: usize) {
        let _ = self.rx.fetch_update(Ordering::Relaxed, Ordering::Relaxed, |current| {
            Some(current.saturating_add(bytes as u64))
        });
    }

    pub fn tx_bytes(&self) -> u64 {
        self.tx.load(Ordering::Acquire)
    }

    pub fn rx_bytes(&self) -> u64 {
        self.rx.load(Ordering::Acquire)
    }

    pub fn total_bytes(&self) -> u64 {
        self.tx_bytes().saturating_add(self.rx_bytes())
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum ProbeFormat {
    Binary,
    Ascii,
}

/// One sealed compound probe reply.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct CompoundProbeResult {
    pub data: Vec<u8>,
    pub completed: u16,
    pub status: u16,
    pub volatility: Option<QidVolatility>,
    pub request_wire_bytes: u64,
    pub response_wire_bytes: u64,
}

impl CompoundProbeResult {
    pub fn total_wire_bytes(&self) -> u64 {
        self.request_wire_bytes
            .saturating_add(self.response_wire_bytes)
    }
}

struct OpenedFrame {
    typ: u8,
    tag: u16,
    flags: u8,
    volatility: Option<QidVolatility>,
    bulk: bool,
    body: Vec<u8>,
}

fn request_lane(typ: u8) -> MeshLane {
    match typ {
        130 | 142 | 143 | 144 | 145 => MeshLane::Metadata,
        132 => MeshLane::BulkPage,
        _ => MeshLane::Control,
    }
}

fn response_lane(packet: &[u8]) -> MeshLane {
    match packet.get(4).copied() {
        Some(133) => MeshLane::BulkPage,
        Some(131 | 142 | 143 | 144 | 145) => MeshLane::Metadata,
        Some(117) if packet.get(7).copied().is_some_and(|flags| flags & FrameFlags::PAGE_ALIGNED != 0) => {
            MeshLane::BulkPage
        }
        _ => MeshLane::Control,
    }
}

/// Extended sealed `9P2000.aead` compound probe client.
///
/// The caller supplies an already-authenticated sealed session (for example
/// from `meshsession::handshake_with(...).into_bootstrap()` or
/// [`connect_sealed`]).
pub struct SealedProbeClient<S: Read + Write> {
    stream: S,
    mux: SealedAeadMux,
    msize: u32,
    next_tag: u16,
    root_fid: u32,
    attached: bool,
    uname: String,
    aname: String,
    cap_token: Option<[u8; 32]>,
    wire: Arc<ProbeWireCounters>,
    closed: bool,
}

impl<S: Read + Write> SealedProbeClient<S> {
    pub fn from_bootstrap(stream: S, secrets: &BootstrapSecrets) -> Result<Self, ProbeError> {
        Self::from_secrets(
            stream,
            &secrets.session_secret,
            &secrets.h0,
            secrets.negotiated_msize,
        )
    }

    pub fn from_secrets(
        stream: S,
        session_secret: &[u8; 32],
        h0: &[u8; 32],
        msize: u32,
    ) -> Result<Self, ProbeError> {
        Self::from_secrets_with_cap(stream, session_secret, h0, msize, None)
    }

    fn from_secrets_with_cap(
        stream: S,
        session_secret: &[u8; 32],
        h0: &[u8; 32],
        msize: u32,
        cap_token: Option<[u8; 32]>,
    ) -> Result<Self, ProbeError> {
        if msize < 256 {
            return Err(ProbeError::Protocol("msize too small"));
        }
        let mux = SealedAeadMux::bootstrap(
            session_secret,
            h0,
            Direction::ClientToServer,
            Direction::ServerToClient,
            msize,
            false,
        );
        Ok(Self {
            stream,
            mux,
            msize,
            next_tag: 1,
            root_fid: PROBE_ROOT_FID,
            attached: false,
            uname: String::from("none"),
            aname: String::new(),
            cap_token,
            wire: Arc::new(ProbeWireCounters::new()),
            closed: false,
        })
    }

    pub fn wire_counters(&self) -> Arc<ProbeWireCounters> {
        Arc::clone(&self.wire)
    }

    pub fn msize(&self) -> u32 {
        self.msize
    }

    pub fn is_attached(&self) -> bool {
        self.attached
    }

    fn next_tag(&mut self) -> Result<u16, ProbeError> {
        let tag = self.next_tag;
        if tag == 0 || tag == r9_9p::NOTAG {
            self.next_tag = 1;
            return Ok(1);
        }
        self.next_tag = tag.wrapping_add(1);
        if self.next_tag == 0 || self.next_tag == r9_9p::NOTAG {
            self.next_tag = 1;
        }
        Ok(tag)
    }

    fn send_frame(
        &mut self,
        typ: u8,
        tag: u16,
        fid_handle: [u8; 8],
        exts: &Exts,
        soft_mount: bool,
        body: &[u8],
    ) -> Result<u64, ProbeError> {
        if self.closed {
            return Err(ProbeError::Closed);
        }
        let mut tlv = Vec::new();
        r9_9p::tlv::encode(exts, &mut tlv);
        let lane = request_lane(typ);
        let extra_flags = if soft_mount { FrameFlags::SOFT_MOUNT } else { 0 };
        let mut out = vec![0u8; self.msize as usize];
        let size = self.mux.seal_with_flags(
            lane,
            typ,
            tag,
            fid_handle,
            extra_flags,
            exts.mask(),
            &tlv,
            body,
            &mut out,
        )?;
        write_message(&mut self.stream, &out[..size])
            .map_err(|error| ProbeError::Io(error.to_string()))?;
        self.wire.add_tx(size);
        Ok(size as u64)
    }

    fn read_exact(&mut self, buf: &mut [u8]) -> Result<(), ProbeError> {
        let mut got = 0usize;
        while got < buf.len() {
            match self.stream.read(&mut buf[got..]) {
                Ok(0) => return Err(ProbeError::Closed),
                Ok(n) => got += n,
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(error) => return Err(ProbeError::Io(error.to_string())),
            }
        }
        Ok(())
    }

    fn receive_frame(&mut self) -> Result<OpenedFrame, ProbeError> {
        if self.closed {
            return Err(ProbeError::Closed);
        }
        let mut prefix = [0u8; 4];
        self.read_exact(&mut prefix)?;
        let size = u32::from_le_bytes(prefix) as usize;
        if size < r9term_proto::mux::MIN_PACKET_LEN || size > self.msize as usize {
            return Err(ProbeError::Protocol("bad sealed frame size"));
        }
        let mut packet = vec![0u8; size];
        packet[..4].copy_from_slice(&prefix);
        self.read_exact(&mut packet[4..])?;
        self.wire.add_rx(size);
        let lane = response_lane(&packet);
        let frame = self.mux.open(lane, &mut packet)?;
        let volatility = frame.extensions.qid_volatility.map(|value| QidVolatility {
            class: value[0],
            lease_gen: u64::from_le_bytes(value[1..9].try_into().expect("8")),
            granted_mode: value[9],
        });
        Ok(OpenedFrame {
            typ: frame.header.typ,
            tag: frame.header.tag,
            flags: frame.header.flags,
            volatility,
            bulk: frame.extensions.bulk.is_some(),
            body: frame.body.to_vec(),
        })
    }

    fn decode_body(typ: u8, tag: u16, body: &[u8]) -> Result<Msg, ProbeError> {
        Msg::decode_body(typ, tag, body).ok_or(ProbeError::Protocol("malformed 9P body"))
    }

    pub fn attach(&mut self, uname: &str, aname: &str) -> Result<(), ProbeError> {
        if self.attached {
            return Ok(());
        }
        self.uname = uname.to_string();
        self.aname = aname.to_string();
        let tag = self.next_tag()?;
        let message = Msg::Tattach {
            tag,
            fid: self.root_fid,
            afid: NOFID,
            uname: uname.as_bytes().to_vec(),
            aname: aname.as_bytes().to_vec(),
        };
        let body = message.encode_body_vec().ok_or(ProbeError::Protocol("Tattach encode"))?;
        let exts = Exts { cap_token: self.cap_token, ..Exts::default() };
        self.send_frame(104, tag, [0u8; 8], &exts, false, &body)?;
        let reply = self.receive_frame()?;
        if reply.tag != tag {
            return Err(ProbeError::Protocol("Tattach tag mismatch"));
        }
        if reply.typ == 107 {
            let message = Self::decode_body(107, tag, &reply.body)?;
            let Msg::Rerror { ename, .. } = message else {
                return Err(ProbeError::Protocol("malformed Rerror"));
            };
            return Err(map_refusal(ename));
        }
        if reply.typ != 105 {
            return Err(ProbeError::Protocol("expected Rattach"));
        }
        let message = Self::decode_body(105, tag, &reply.body)?;
        if !matches!(message, Msg::Rattach { .. }) {
            return Err(ProbeError::Protocol("expected Rattach"));
        }
        self.attached = true;
        Ok(())
    }

    pub fn ensure_attached(&mut self) -> Result<(), ProbeError> {
        if self.attached {
            return Ok(());
        }
        self.attach(&self.uname.clone(), &self.aname.clone())
    }

    #[allow(clippy::too_many_arguments)]
    pub fn compound_read_with_format(
        &mut self,
        path: &str,
        offset: u64,
        count: u32,
        deadline_ns: Option<u64>,
        format: ProbeFormat,
        soft_mount: bool,
    ) -> Result<CompoundProbeResult, ProbeError> {
        if count == 0 || count > MAX_PROBE_COUNT {
            return Err(ProbeError::Protocol("bad probe count"));
        }
        let offset_i64 = i64::try_from(offset).map_err(|_| ProbeError::Protocol("bad offset"))?;
        if let Some(deadline) = deadline_ns
            && deadline == 0
        {
            return Err(ProbeError::DeadlineExpired);
        }
        self.ensure_attached()?;
        let names: Vec<Vec<u8>> = path
            .split('/')
            .filter(|name| !name.is_empty())
            .map(|name| name.as_bytes().to_vec())
            .collect();
        if names.is_empty()
            || names.len() > MAX_PROBE_PATH_COMPONENTS
            || names.iter().any(|name| name == b"." || name == b".." || name.contains(&0))
        {
            return Err(ProbeError::Protocol("bad probe path"));
        }
        let ops = [
            Msg::Twalk {
                tag: 10,
                fid: self.root_fid,
                newfid: FID_CURRENT,
                wname: names.clone(),
            },
            Msg::Topen { tag: 11, fid: FID_CURRENT, mode: OREAD },
            Msg::Tread { tag: 12, fid: FID_CURRENT, offset: offset_i64, count },
            Msg::Tclunk { tag: 13, fid: FID_CURRENT },
        ];
        let mut op_stream = Vec::new();
        for op in &ops {
            let bytes = op
                .to_vec()
                .ok_or(ProbeError::Protocol("compound op encode"))?;
            op_stream.extend_from_slice(&bytes);
        }
        let tag = self.next_tag()?;
        let message = Msg::Tcompound {
            tag,
            num_ops: ops.len() as u16,
            op_stream,
        };
        let body = message
            .encode_body_vec()
            .ok_or(ProbeError::Protocol("Tcompound encode"))?;
        let exts = Exts {
            deadline: deadline_ns,
            obinary: format == ProbeFormat::Binary,
            ..Exts::default()
        };
        let tx_before = self.wire.tx_bytes();
        let rx_before = self.wire.rx_bytes();
        self.send_frame(130, tag, [0u8; 8], &exts, soft_mount, &body)?;
        let reply = self.receive_frame()?;
        let request_wire_bytes = self.wire.tx_bytes().saturating_sub(tx_before);
        let response_wire_bytes = self.wire.rx_bytes().saturating_sub(rx_before);
        if reply.tag != tag {
            return Err(ProbeError::Protocol("Rcompound tag mismatch"));
        }
        if reply.typ == 107 {
            let message = Self::decode_body(107, tag, &reply.body)?;
            let Msg::Rerror { ename, .. } = message else {
                return Err(ProbeError::Protocol("malformed Rerror"));
            };
            return Err(map_refusal(ename));
        }
        if reply.typ != 131 {
            return Err(ProbeError::Protocol("expected Rcompound"));
        }
        if reply.flags & FrameFlags::PAGE_ALIGNED != 0 || reply.bulk {
            return Err(ProbeError::Protocol("volatile compound reply was bulk/page converted"));
        }
        let message = Self::decode_body(131, tag, &reply.body)?;
        let Msg::Rcompound { num_completed, status, result_stream, .. } = message else {
            return Err(ProbeError::Protocol("expected Rcompound"));
        };
        if status != 0 {
            // The export compound folds RBAC walk/open denial into EIO with no
            // completed operation; preserve that as the deniable case.
            if status == 5 && num_completed == 0 {
                return Err(ProbeError::PermissionDenied);
            }
            return Err(ProbeError::Refused(format!("compound status {status}")));
        }
        if num_completed != ops.len() as u16 {
            return Err(ProbeError::Protocol("short compound completion"));
        }
        let mut results = Vec::with_capacity(ops.len());
        let mut rest = result_stream.as_slice();
        while !rest.is_empty() {
            let size = u32::from_le_bytes(
                rest.get(0..4)
                    .ok_or(ProbeError::Protocol("short compound result"))?
                    .try_into()
                    .expect("4"),
            ) as usize;
            if size < 7 || size > rest.len() {
                return Err(ProbeError::Protocol("bad compound result frame"));
            }
            let typ = rest[4];
            let rtag = u16::from_le_bytes([rest[5], rest[6]]);
            results.push(Self::decode_body(typ, rtag, &rest[7..size])?);
            rest = &rest[size..];
        }
        if results.len() != ops.len() {
            return Err(ProbeError::Protocol("compound result count"));
        }
        for (result, expected_tag) in results.iter().zip([10u16, 11, 12, 13]) {
            if result.tag() != expected_tag {
                return Err(ProbeError::Protocol("compound result tag mismatch"));
            }
        }
        match &results[0] {
            Msg::Rwalk { wqid, .. } if wqid.len() == names.len() => {}
            _ => return Err(ProbeError::Protocol("Rwalk mismatch")),
        }
        if !matches!(results[1], Msg::Ropen { .. }) {
            return Err(ProbeError::Protocol("Ropen missing"));
        }
        let Msg::Rread { data, .. } = &results[2] else {
            return Err(ProbeError::Protocol("Rread missing"));
        };
        if data.len() > count as usize {
            return Err(ProbeError::Protocol("Rread exceeds count"));
        }
        if !matches!(results[3], Msg::Rclunk { .. }) {
            return Err(ProbeError::Protocol("Rclunk missing"));
        }
        let volatility = match reply.volatility {
            Some(value)
                if VolatilityClass::from_byte(value.class) == Some(VolatilityClass::Volatile)
                    && value.granted_mode == 0 =>
            {
                Some(value)
            }
            _ => return Err(ProbeError::Protocol("missing volatile class 0x80 reply")),
        };
        Ok(CompoundProbeResult {
            data: data.clone(),
            completed: num_completed,
            status,
            volatility,
            request_wire_bytes,
            response_wire_bytes,
        })
    }

    /// The telemetry probe: binary OBIN, `SOFT_MOUNT`, relative deadline,
    /// volatile reply, and exact wire byte accounting.
    pub fn probe_read(
        &mut self,
        path: &str,
        offset: u64,
        count: u32,
        deadline_ns: u64,
    ) -> Result<CompoundProbeResult, ProbeError> {
        self.compound_read_with_format(
            path,
            offset,
            count,
            Some(deadline_ns),
            ProbeFormat::Binary,
            true,
        )
    }

    /// ASCII control compound read (same volatile/error rules).
    pub fn compound_read_ascii(
        &mut self,
        path: &str,
        offset: u64,
        count: u32,
        deadline_ns: Option<u64>,
    ) -> Result<CompoundProbeResult, ProbeError> {
        self.compound_read_with_format(
            path,
            offset,
            count,
            deadline_ns,
            ProbeFormat::Ascii,
            false,
        )
    }

    /// Access the sealed stream for caller-controlled teardown.
    pub fn into_inner(self) -> S {
        self.stream
    }
}

fn map_refusal(ename: Vec<u8>) -> ProbeError {
    let text = String::from_utf8_lossy(&ename).into_owned();
    if text.contains("permission denied") {
        ProbeError::PermissionDenied
    } else if text.contains("deadline") {
        ProbeError::DeadlineExpired
    } else {
        ProbeError::Refused(text)
    }
}

fn bootstrap_call<S: Read + Write>(
    stream: &mut S,
    transcript: &mut Blake3,
    request: Msg,
) -> Result<Msg, ProbeError> {
    let bytes = request.to_vec().ok_or(ProbeError::Protocol("bootstrap request encode"))?;
    write_message(stream, &bytes).map_err(|e| ProbeError::Sealed(e.to_string()))?;
    transcript.update(&bytes);
    let reply = read_message(stream, PROBE_MSIZE as usize)
        .map_err(|e| ProbeError::Sealed(e.to_string()))?
        .ok_or(ProbeError::Closed)?;
    transcript.update(&reply);
    let (message, used) =
        Msg::decode(&reply).ok_or(ProbeError::Protocol("bootstrap reply decode"))?;
    if used != reply.len() || message.tag() != request.tag() {
        return Err(ProbeError::Protocol("bootstrap reply mismatch"));
    }
    if let Msg::Rerror { ename, .. } = &message {
        return Err(map_refusal(ename.clone()));
    }
    Ok(message)
}

/// Establish a sealed 9P session with factotum over `stream` using the
/// canonical protected profile and the kernel exporter's 9P bootstrap.
pub fn connect_sealed<S: Read + Write, R: meshsession::RpcLine>(
    mut stream: S,
    rpc: R,
    profile: &str,
    service: &str,
    user: &str,
) -> Result<SealedProbeClient<S>, ProbeError> {
    if service != "/mnt/export" {
        return Err(ProbeError::Protocol("kernel export service required"));
    }
    meshsession::segmented::validate_user(user).map_err(ProbeError::Sealed)?;
    const AFID: u32 = 7;
    const VERSION_AEAD: &[u8] = b"9P2000.aead";

    let mut transcript = Blake3::new();
    let rversion = bootstrap_call(
        &mut stream,
        &mut transcript,
        Msg::Tversion { tag: NOTAG, msize: PROBE_MSIZE, version: VERSION_AEAD.to_vec() },
    )?;
    let (msize, version) = match rversion {
        Msg::Rversion { msize, version, .. }
        | Msg::RversionEpoch { msize, version, .. }
        | Msg::RversionFeature { msize, version, .. } => (msize, version),
        _ => return Err(ProbeError::Protocol("expected Rversion")),
    };
    if version != VERSION_AEAD || msize < 256 {
        return Err(ProbeError::Protocol("certified export version refused"));
    }
    let rpc = meshsession::line_rpc(rpc, 4096).map_err(|e| ProbeError::Sealed(e.to_string()))?;
    let params = meshsession::segmented::terminal::profile(profile).map_err(ProbeError::Sealed)?;
    let (pending, msg1) = rpc.client(&params).map_err(ProbeError::Sealed)?;
    let rauth = bootstrap_call(
        &mut stream,
        &mut transcript,
        Msg::Tauth { tag: 1, afid: AFID, uname: user.as_bytes().to_vec(), aname: Vec::new() },
    )?;
    if !matches!(rauth, Msg::Rauth { .. }) {
        return Err(ProbeError::Protocol("expected Rauth"));
    }
    let stop = AtomicBool::new(false);
    let msg2 = meshsession::segmented::Exchange::new(
        &mut stream,
        Instant::now() + Duration::from_secs(60),
        &stop,
    )
    .auth_client(AFID, msize, &mut transcript, &msg1)
    .map_err(ProbeError::Sealed)?;
    let done = pending.finish(&msg2).map_err(ProbeError::Sealed)?;
    done.expect(meshsession::segmented::Kind::ClientDone)
        .map_err(|e| ProbeError::Sealed(e.to_string()))?;
    if done.len() != 80
        || done[..32] == [0; 32]
        || done[32..64] == [0; 32]
        || done[64..80] == [0; 16]
    {
        return Err(ProbeError::Protocol("invalid protected client result"));
    }
    let session_secret: &[u8; 32] = done[..32].try_into().unwrap();
    let cap_token: [u8; 32] = done[32..64].try_into().unwrap();
    let h0 = transcript.finalize();
    SealedProbeClient::from_secrets_with_cap(stream, session_secret, &h0, msize, Some(cap_token))
}

// ---------------------------------------------------------------------------
// Bounded live transport
// ---------------------------------------------------------------------------

pub trait ProbeCloser: Send + Sync {
    /// Close the underlying transport and return counted teardown bytes.
    fn close(&self) -> u64;
}

pub struct CallbackCloser {
    close: Box<dyn Fn() + Send + Sync>,
    close_bytes: u64,
    closed: AtomicBool,
}

impl CallbackCloser {
    pub fn new(close: impl Fn() + Send + Sync + 'static, close_bytes: u64) -> Self {
        Self {
            close: Box::new(close),
            close_bytes,
            closed: AtomicBool::new(false),
        }
    }
}

impl ProbeCloser for CallbackCloser {
    fn close(&self) -> u64 {
        if self.closed.swap(true, Ordering::AcqRel) {
            return 0;
        }
        (self.close)();
        self.close_bytes
    }
}

/// Closer for a host TCP stream: `shutdown(Both)` wakes blocked readers and
/// writers without unsafe fd manipulation.
pub fn tcp_closer(stream: &TcpStream, close_bytes: u64) -> Result<Arc<dyn ProbeCloser>, ProbeError> {
    let handle = stream
        .try_clone()
        .map_err(|error| ProbeError::Io(error.to_string()))?;
    Ok(Arc::new(CallbackCloser::new(
        move || {
            let _ = handle.shutdown(Shutdown::Both);
        },
        close_bytes,
    )))
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct ProbeJob {
    pub path: String,
    pub offset: u64,
    pub count: u32,
    pub format: RecordFormat,
    pub deadline_ns: Option<u64>,
}

pub trait ProbeConnection: Send {
    fn execute(&mut self, job: &ProbeJob) -> Result<CompoundProbeResult, ProbeError>;
    fn closer(&self) -> Arc<dyn ProbeCloser>;
    fn wire_counters(&self) -> Arc<ProbeWireCounters>;
}

pub trait ProbeConnectionFactory: Send {
    fn connect(
        &mut self,
        target: &PeerTarget,
        now_ms: u64,
    ) -> Result<Box<dyn ProbeConnection>, ProbeError>;
}

/// Adapter turning a closure into a [`ProbeConnectionFactory`].
pub struct FnProbeFactory<F>(pub F);

impl<F> ProbeConnectionFactory for FnProbeFactory<F>
where
    F: FnMut(&PeerTarget, u64) -> Result<Box<dyn ProbeConnection>, ProbeError> + Send,
{
    fn connect(
        &mut self,
        target: &PeerTarget,
        now_ms: u64,
    ) -> Result<Box<dyn ProbeConnection>, ProbeError> {
        (self.0)(target, now_ms)
    }
}

/// A sealed probe connection over any `Read + Write` stream, with a caller
/// supplied active closer (for example [`tcp_closer`]).
pub struct SealedProbeConnection<S: Read + Write + Send> {
    client: SealedProbeClient<S>,
    closer: Arc<dyn ProbeCloser>,
    uname: String,
    aname: String,
}

impl<S: Read + Write + Send> SealedProbeConnection<S> {
    pub fn from_secrets(
        stream: S,
        session_secret: &[u8; 32],
        h0: &[u8; 32],
        msize: u32,
        closer: Arc<dyn ProbeCloser>,
    ) -> Result<Self, ProbeError> {
        Ok(Self {
            client: SealedProbeClient::from_secrets(stream, session_secret, h0, msize)?,
            closer,
            uname: String::from("none"),
            aname: String::new(),
        })
    }

    pub fn from_bootstrap(
        stream: S,
        secrets: &BootstrapSecrets,
        closer: Arc<dyn ProbeCloser>,
    ) -> Result<Self, ProbeError> {
        Ok(Self {
            client: SealedProbeClient::from_bootstrap(stream, secrets)?,
            closer,
            uname: String::from("none"),
            aname: String::new(),
        })
    }

    pub fn from_client(client: SealedProbeClient<S>, closer: Arc<dyn ProbeCloser>) -> Self {
        Self {
            client,
            closer,
            uname: String::from("none"),
            aname: String::new(),
        }
    }

    pub fn set_attach_names(&mut self, uname: &str, aname: &str) {
        self.uname = uname.to_string();
        self.aname = aname.to_string();
    }
}

impl<S: Read + Write + Send> ProbeConnection for SealedProbeConnection<S> {
    fn execute(&mut self, job: &ProbeJob) -> Result<CompoundProbeResult, ProbeError> {
        let tx_before = self.client.wire.tx_bytes();
        let rx_before = self.client.wire.rx_bytes();
        self.client.attach(&self.uname, &self.aname)?;
        let mut result = self.client.compound_read_with_format(
            &job.path,
            job.offset,
            job.count,
            job.deadline_ns,
            ProbeFormat::Binary,
            true,
        )?;
        result.request_wire_bytes = self.client.wire.tx_bytes().saturating_sub(tx_before);
        result.response_wire_bytes = self.client.wire.rx_bytes().saturating_sub(rx_before);
        Ok(result)
    }

    fn closer(&self) -> Arc<dyn ProbeCloser> {
        Arc::clone(&self.closer)
    }

    fn wire_counters(&self) -> Arc<ProbeWireCounters> {
        self.client.wire_counters()
    }
}

pub const MAX_LIVE_OPS: usize = 64;

struct LiveOp {
    request: ProbeRequest,
    receiver: std::sync::mpsc::Receiver<Result<CompoundProbeResult, ProbeError>>,
    wire: Arc<ProbeWireCounters>,
    tx_base: u64,
    rx_base: u64,
    closer: Arc<dyn ProbeCloser>,
    worker: Option<JoinHandle<()>>,
}

impl LiveOp {
    fn wire_delta(&self) -> (u64, u64) {
        (
            self.wire.tx_bytes().saturating_sub(self.tx_base),
            self.wire.rx_bytes().saturating_sub(self.rx_base),
        )
    }

    fn wire_total(&self) -> u64 {
        let (tx, rx) = self.wire_delta();
        tx.saturating_add(rx)
    }
}

/// Polling transport implementing the collector's [`ProbeTransport`] with
/// one worker thread per in-flight probe and active close cancellation.
pub struct LiveProbeTransport {
    factory: Arc<Mutex<Box<dyn ProbeConnectionFactory>>>,
    ops: BTreeMap<u64, LiveOp>,
    next_op_id: u64,
}

impl LiveProbeTransport {
    pub fn new(factory: Box<dyn ProbeConnectionFactory>) -> Self {
        Self {
            factory: Arc::new(Mutex::new(factory)),
            ops: BTreeMap::new(),
            next_op_id: 1,
        }
    }

    pub fn active_ops(&self) -> usize {
        self.ops.len()
    }

    fn next_id(&mut self) -> u64 {
        let id = self.next_op_id;
        self.next_op_id = self.next_op_id.saturating_add(1).max(1);
        id
    }
}

impl Drop for LiveProbeTransport {
    fn drop(&mut self) {
        let ops = std::mem::take(&mut self.ops);
        for (_, mut op) in ops {
            let _ = op.closer.close();
            if let Some(worker) = op.worker.take() {
                let _ = worker.join();
            }
        }
    }
}

impl ProbeTransport for LiveProbeTransport {
    fn submit(
        &mut self,
        request: ProbeRequest,
        now_ms: u64,
    ) -> Result<u64, ProbeSubmitError> {
        if self.ops.len() >= MAX_LIVE_OPS {
            return Err(ProbeSubmitError::Rejected);
        }
        let remaining_ms = request.deadline_ms.saturating_sub(now_ms);
        let deadline_ns = relative_deadline_ns(remaining_ms).map_err(|_| ProbeSubmitError::Rejected)?;
        let target = request.target.clone();
        let mut connection = {
            let mut factory = self.factory.lock().unwrap_or_else(|p| p.into_inner());
            factory.connect(&target, now_ms).map_err(|_| ProbeSubmitError::Rejected)?
        };
        let closer = connection.closer();
        let wire = connection.wire_counters();
        let tx_base = wire.tx_bytes();
        let rx_base = wire.rx_bytes();
        let job = ProbeJob {
            path: target.mount.clone(),
            offset: request.offset,
            count: request.count,
            format: request.format,
            deadline_ns: Some(deadline_ns),
        };
        let (sender, receiver) = std::sync::mpsc::channel();
        let worker = thread::spawn(move || {
            let result = connection.execute(&job);
            let _ = sender.send(result);
        });
        let op_id = self.next_id();
        self.ops.insert(
            op_id,
            LiveOp {
                request,
                receiver,
                wire,
                tx_base,
                rx_base,
                closer,
                worker: Some(worker),
            },
        );
        Ok(op_id)
    }

    fn poll(&mut self, op_id: u64, _now_ms: u64) -> TransportOutcome {
        let Some(op) = self.ops.get(&op_id) else {
            return TransportOutcome::Failed {
                op_id,
                wire: WireBytes::default(),
            };
        };
        match op.receiver.try_recv() {
            Ok(result) => {
                let mut op = self.ops.remove(&op_id).expect("checked");
                if let Some(worker) = op.worker.take() {
                    let _ = worker.join();
                }
                let (request_bytes, response_bytes) = op.wire_delta();
                match result {
                    Ok(result) => TransportOutcome::Success {
                        op_id,
                        token: SnapshotToken::new(
                            op.request.target.policy_seq,
                            op.request.generation,
                        ),
                        bytes: result.data,
                        wire: WireBytes::new(request_bytes, response_bytes, 0),
                    },
                    Err(ProbeError::PermissionDenied) => TransportOutcome::Denied {
                        op_id,
                        wire: WireBytes::new(request_bytes, response_bytes, 0),
                    },
                    Err(ProbeError::DeadlineExpired) => TransportOutcome::Timeout {
                        op_id,
                        wire: WireBytes::new(request_bytes, response_bytes, 0),
                    },
                    Err(_) => TransportOutcome::Failed {
                        op_id,
                        wire: WireBytes::new(request_bytes, response_bytes, 0),
                    },
                }
            }
            Err(std::sync::mpsc::TryRecvError::Empty) => TransportOutcome::Pending,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                let mut op = self.ops.remove(&op_id).expect("checked");
                if let Some(worker) = op.worker.take() {
                    let _ = worker.join();
                }
                let (request_bytes, response_bytes) = op.wire_delta();
                TransportOutcome::Failed {
                    op_id,
                    wire: WireBytes::new(request_bytes, response_bytes, 0),
                }
            }
        }
    }

    fn cancel(&mut self, op_id: u64, now_ms: u64) -> CancelAck {
        let Some(mut op) = self.ops.remove(&op_id) else {
            return CancelAck {
                op_id,
                acknowledged_at_ms: now_ms,
                pre_ack_wire_bytes: 0,
                teardown_close_bytes: 0,
                emissions_after_ack: 0,
            };
        };
        let started = Instant::now();
        let close_bytes = op.closer.close();
        if let Some(worker) = op.worker.take() {
            let _ = worker.join();
        }
        let elapsed_ms = started.elapsed().as_millis().min(u64::MAX as u128) as u64;
        let acknowledged_at_ms = now_ms.saturating_add(elapsed_ms);
        let pre_ack_wire_bytes = op.wire_total();
        CancelAck {
            op_id,
            acknowledged_at_ms,
            pre_ack_wire_bytes,
            teardown_close_bytes: close_bytes,
            emissions_after_ack: 0,
        }
    }
}

// ---------------------------------------------------------------------------
// Authenticated inference principal-capability bridge
// ---------------------------------------------------------------------------

pub const CAPABILITY_BRIDGE_DOMAIN: &[u8] = b"r9 infer principal capability bridge\0";
pub const CAPABILITY_CLAIMS_LEN: usize = 32;
pub const CAPABILITY_WIRE_LEN: usize = 48;

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum InferenceScope {
    RemoteLlm = 1,
    ExportedGpu = 2,
}

impl InferenceScope {
    fn from_byte(raw: u8) -> Option<Self> {
        match raw {
            1 => Some(Self::RemoteLlm),
            2 => Some(Self::ExportedGpu),
            _ => None,
        }
    }

    const fn as_byte(self) -> u8 {
        self as u8
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub enum AuthTier {
    Anonymous = 0,
    Federated = 1,
    DomainMember = 2,
    SystemPool = 0xFF,
}

impl AuthTier {
    pub const fn from_u8(raw: u8) -> Option<Self> {
        match raw {
            0 => Some(Self::Anonymous),
            1 => Some(Self::Federated),
            2 => Some(Self::DomainMember),
            0xFF => Some(Self::SystemPool),
            _ => None,
        }
    }

    pub const fn as_u8(self) -> u8 {
        self as u8
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct PrincipalKey {
    pub provider_slot: u16,
    pub auth_tier: AuthTier,
    pub principal_uid: Option<Uid>,
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SealedPrincipalClaims {
    pub provider_slot: u16,
    pub auth_tier: AuthTier,
    pub principal_uid: Option<Uid>,
    pub mapped_uid: Option<Uid>,
    pub policy_seq: u64,
    pub scope_id: u16,
    pub perm_mask: u16,
    pub scope: InferenceScope,
}

/// A verified sealed-session principal. Construct only from the enclosing
/// authenticated session/factotum grant; never from `uname` or display state.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct SealedSessionIdentity {
    pub provider_slot: u16,
    pub auth_tier: AuthTier,
    pub principal_uid: Option<Uid>,
    pub mapped_uid: Option<Uid>,
    pub peer_node_id: [u8; 16],
    pub cap_token: [u8; 32],
}

impl SealedSessionIdentity {
    pub const fn anonymous(peer_node_id: [u8; 16]) -> Self {
        Self {
            provider_slot: 0,
            auth_tier: AuthTier::Anonymous,
            principal_uid: None,
            mapped_uid: None,
            peer_node_id,
            cap_token: [0u8; 32],
        }
    }

    pub const fn system_pool(peer_node_id: [u8; 16]) -> Self {
        Self {
            provider_slot: 0,
            auth_tier: AuthTier::SystemPool,
            principal_uid: None,
            mapped_uid: None,
            peer_node_id,
            cap_token: [0u8; 32],
        }
    }

    pub const fn domain_member(
        principal_uid: Uid,
        mapped_uid: Uid,
        peer_node_id: [u8; 16],
        cap_token: [u8; 32],
    ) -> Self {
        Self {
            provider_slot: 0,
            auth_tier: AuthTier::DomainMember,
            principal_uid: Some(principal_uid),
            mapped_uid: Some(mapped_uid),
            peer_node_id,
            cap_token,
        }
    }

    pub const fn federated(
        provider_slot: u16,
        principal_uid: Uid,
        mapped_uid: Uid,
        peer_node_id: [u8; 16],
        cap_token: [u8; 32],
    ) -> Self {
        Self {
            provider_slot,
            auth_tier: AuthTier::Federated,
            principal_uid: Some(principal_uid),
            mapped_uid: Some(mapped_uid),
            peer_node_id,
            cap_token,
        }
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct PrincipalCapability {
    claims: SealedPrincipalClaims,
    mac: [u8; 16],
}

impl PrincipalCapability {
    pub fn provider_slot(&self) -> u16 {
        self.claims.provider_slot
    }
    pub fn principal_uid(&self) -> Option<Uid> {
        self.claims.principal_uid
    }
    pub fn mapped_uid(&self) -> Option<Uid> {
        self.claims.mapped_uid
    }
    pub fn auth_tier_kind(&self) -> AuthTier {
        self.claims.auth_tier
    }
    pub fn auth_tier(&self) -> u8 {
        self.claims.auth_tier.as_u8()
    }
    pub fn policy_seq(&self) -> u64 {
        self.claims.policy_seq
    }
    pub fn scope_id(&self) -> u16 {
        self.claims.scope_id
    }
    pub fn perm_mask(&self) -> PermMask {
        PermMask(self.claims.perm_mask)
    }
    pub fn scope(&self) -> InferenceScope {
        self.claims.scope
    }
    pub fn claims(&self) -> SealedPrincipalClaims {
        self.claims
    }
    pub fn mac(&self) -> [u8; 16] {
        self.mac
    }
    pub fn key(&self) -> PrincipalKey {
        PrincipalKey {
            provider_slot: self.claims.provider_slot,
            auth_tier: self.claims.auth_tier,
            principal_uid: self.claims.principal_uid,
        }
    }
    pub fn is_anonymous(&self) -> bool {
        self.claims.auth_tier == AuthTier::Anonymous
    }

    fn canonical_bytes(&self) -> [u8; CAPABILITY_CLAIMS_LEN] {
        let mut out = [0u8; CAPABILITY_CLAIMS_LEN];
        out[0..2].copy_from_slice(&self.claims.provider_slot.to_le_bytes());
        out[2] = self.claims.auth_tier.as_u8();
        out[3] = self.claims.scope.as_byte();
        out[4..12].copy_from_slice(&self.claims.principal_uid.map_or(0, Uid::get).to_le_bytes());
        out[12..20].copy_from_slice(&self.claims.mapped_uid.map_or(0, Uid::get).to_le_bytes());
        out[20..22].copy_from_slice(&self.claims.scope_id.to_le_bytes());
        out[22..24].copy_from_slice(&self.claims.perm_mask.to_le_bytes());
        out[24..32].copy_from_slice(&self.claims.policy_seq.to_le_bytes());
        out
    }

    fn compute_mac(bridge_key: &[u8; 32], claims: &SealedPrincipalClaims) -> [u8; 16] {
        let mut hasher = crypto::mac::Blake3::new_keyed(bridge_key);
        hasher.update(CAPABILITY_BRIDGE_DOMAIN);
        let zero = Self { claims: *claims, mac: [0; 16] };
        hasher.update(&zero.canonical_bytes());
        let digest = hasher.finalize();
        let mut mac = [0u8; 16];
        mac.copy_from_slice(&digest[..16]);
        mac
    }

    fn verify_mac(&self, bridge_key: &[u8; 32]) -> bool {
        let expected = Self::compute_mac(bridge_key, &self.claims);
        let mut diff = 0u8;
        for index in 0..16 {
            diff |= expected[index] ^ self.mac[index];
        }
        diff == 0
    }

    /// Canonical capability wire form: 32-byte claims + 16-byte MAC.
    pub fn to_bytes(&self) -> [u8; CAPABILITY_WIRE_LEN] {
        let mut out = [0u8; CAPABILITY_WIRE_LEN];
        out[..CAPABILITY_CLAIMS_LEN].copy_from_slice(&self.canonical_bytes());
        out[CAPABILITY_CLAIMS_LEN..].copy_from_slice(&self.mac);
        out
    }

    pub fn from_bytes(bytes: &[u8; CAPABILITY_WIRE_LEN]) -> Result<Self, BridgeError> {
        let auth_tier = AuthTier::from_u8(bytes[2]).ok_or(BridgeError::InvalidIdentity)?;
        let scope = InferenceScope::from_byte(bytes[3]).ok_or(BridgeError::ScopeDenied)?;
        let uid = |raw: [u8; 8]| -> Result<Option<Uid>, BridgeError> {
            let value = u64::from_le_bytes(raw);
            if value == 0 {
                Ok(None)
            } else {
                Uid::new(value).map(Some).map_err(|_| BridgeError::InvalidIdentity)
            }
        };
        let claims = SealedPrincipalClaims {
            provider_slot: u16::from_le_bytes([bytes[0], bytes[1]]),
            auth_tier,
            principal_uid: uid(bytes[4..12].try_into().expect("8"))?,
            mapped_uid: uid(bytes[12..20].try_into().expect("8"))?,
            scope,
            scope_id: u16::from_le_bytes([bytes[20], bytes[21]]),
            perm_mask: u16::from_le_bytes([bytes[22], bytes[23]]),
            policy_seq: u64::from_le_bytes(bytes[24..32].try_into().expect("8")),
        };
        validate_claims(&claims)?;
        let mut mac = [0u8; 16];
        mac.copy_from_slice(&bytes[CAPABILITY_CLAIMS_LEN..]);
        Ok(Self { claims, mac })
    }
}

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum BridgeError {
    MissingCapability,
    InvalidCapability,
    InvalidIdentity,
    ScopeDenied,
}

impl std::fmt::Display for BridgeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

impl std::error::Error for BridgeError {}

fn validate_identity(claims: &SealedPrincipalClaims) -> Result<(), BridgeError> {
    let has_uids = claims.principal_uid.is_some() && claims.mapped_uid.is_some();
    let no_uids = claims.principal_uid.is_none() && claims.mapped_uid.is_none();
    let valid = match claims.auth_tier {
        AuthTier::Anonymous | AuthTier::SystemPool => claims.provider_slot == 0 && no_uids,
        AuthTier::DomainMember => claims.provider_slot == 0 && has_uids,
        AuthTier::Federated => claims.provider_slot != 0 && has_uids,
    };
    if valid { Ok(()) } else { Err(BridgeError::InvalidIdentity) }
}

fn validate_claims(claims: &SealedPrincipalClaims) -> Result<(), BridgeError> {
    validate_identity(claims)?;
    if PermMask(claims.perm_mask).has_reserved_bits() {
        return Err(BridgeError::InvalidIdentity);
    }
    if InferenceScope::from_byte(claims.scope.as_byte()).is_none() {
        return Err(BridgeError::ScopeDenied);
    }
    Ok(())
}

/// Issues capabilities from verified sealed-session claims only. Missing or
/// invalid bridge/session inputs fail closed.
pub struct SealedTransportBridge {
    bridge_key: [u8; 32],
}

impl SealedTransportBridge {
    pub const fn new(bridge_key: [u8; 32]) -> Self {
        Self { bridge_key }
    }

    pub fn issue(&self, claims: SealedPrincipalClaims) -> Result<PrincipalCapability, BridgeError> {
        validate_claims(&claims)?;
        let mac = PrincipalCapability::compute_mac(&self.bridge_key, &claims);
        Ok(PrincipalCapability { claims, mac })
    }

    pub fn issue_from_sealed_session(
        &self,
        session: Option<&SealedSessionIdentity>,
        policy_seq: u64,
        scope: InferenceScope,
        scope_id: u16,
        perm_mask: PermMask,
    ) -> Result<PrincipalCapability, BridgeError> {
        let session = session.ok_or(BridgeError::MissingCapability)?;
        if policy_seq == 0
            || (session.cap_token == [0u8; 32]
                && matches!(session.auth_tier, AuthTier::Federated | AuthTier::DomainMember))
        {
            return Err(BridgeError::InvalidIdentity);
        }
        let claims = SealedPrincipalClaims {
            provider_slot: session.provider_slot,
            auth_tier: session.auth_tier,
            principal_uid: session.principal_uid,
            mapped_uid: session.mapped_uid,
            policy_seq,
            scope_id,
            perm_mask: perm_mask.0,
            scope,
        };
        self.issue(claims)
    }

    pub fn verify(&self, capability: &PrincipalCapability) -> Result<(), BridgeError> {
        validate_claims(&capability.claims)?;
        if capability.verify_mac(&self.bridge_key) {
            Ok(())
        } else {
            Err(BridgeError::InvalidCapability)
        }
    }

    /// Decode and verify the canonical capability wire form.
    pub fn decode(&self, bytes: &[u8; CAPABILITY_WIRE_LEN]) -> Result<PrincipalCapability, BridgeError> {
        let capability = PrincipalCapability::from_bytes(bytes)?;
        self.verify(&capability)?;
        Ok(capability)
    }
}
