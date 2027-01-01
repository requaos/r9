//! Live serving-node transport to the authenticated `domstate` service.
//!
//! The transport owns the Noise IK handshake, the bounded length-prefixed
//! sealed frames, the exact `svc://domstate/<domain>/<cluster>` envelope and
//! bounded leader redirects.  It is deliberately generic over a byte link so
//! the kernel `#I` adapter and host/guest fixtures share the same protocol.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crypto::identity::{
    AuthorityKey, CrlState, Domain, IssuerId, KeyId, ParsedCredential, RootPin, VerifiedCrl,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Verifier, Key};
use crypto::mac::Blake3;
use crypto::noise_ik::{self as noise, MAX_MSG2};
use crypto::session;
use r9_domstate::client::ServiceTransport;
use r9_domstate::record::{Id, ReplyStatus, ServiceReply, ServiceRequest, ZERO_ID};

const FRAME_LABEL: &[u8] = b"r9 domstate live frame\0";
const SESSION_LABEL: &[u8] = b"r9 domstate live noise\0";
const MAX_PLAIN_FRAME: usize = 16 * 1024 * 1024;
const SERVICE_TAG: u8 = 1;
const HANDSHAKE_TIMEOUT_MS: u64 = 2_000;
const CALL_TIMEOUT_MS: u64 = 2_000;
const MAX_CALL_ATTEMPTS: usize = 4;

/// A connected byte stream.  Implementations bound blocking reads.
pub trait QuotaLink {
    fn write_all(&mut self, data: &[u8]) -> Result<(), &'static str>;
    fn read_exact(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<(), &'static str>;
}

/// Constructs a fresh link to one service endpoint.
pub trait QuotaLinkFactory {
    type Link: QuotaLink;
    fn connect(&mut self, address: &str, port: u16, timeout_ms: u64) -> Result<Self::Link, &'static str>;
}

/// Kernel link over the existing `#I/tcp` dialer.
pub struct KernelQuotaLink {
    reader: crate::devmnt::MntIoBox,
    writer: crate::devmnt::MntIoBox,
}

impl QuotaLink for KernelQuotaLink {
    fn write_all(&mut self, data: &[u8]) -> Result<(), &'static str> {
        let mut sent = 0usize;
        while sent < data.len() {
            let n = self.writer.0.write_msg(&data[sent..]).map_err(|_| "quota transport: write failed")? as usize;
            if n == 0 {
                return Err("quota transport: short write");
            }
            sent += n;
        }
        Ok(())
    }

    fn read_exact(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<(), &'static str> {
        let mut got = 0usize;
        while got < buf.len() {
            let n = self
                .reader
                .0
                .read_deadline(&mut buf[got..], timeout_ms)
                .map_err(|_| "quota transport: read failed")? as usize;
            if n == 0 {
                return Err("quota transport: eof");
            }
            got += n;
        }
        Ok(())
    }
}

pub struct KernelQuotaLinkFactory;

impl QuotaLinkFactory for KernelQuotaLinkFactory {
    type Link = KernelQuotaLink;
    fn connect(&mut self, address: &str, port: u16, _timeout_ms: u64) -> Result<Self::Link, &'static str> {
        let (reader, writer) = crate::mesh::dial(address, port).map_err(|_| "quota transport: connect failed")?;
        Ok(KernelQuotaLink {
            reader: crate::devmnt::MntIoBox(reader),
            writer: crate::devmnt::MntIoBox(writer),
        })
    }
}

/// One signed static service endpoint.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DomstateEndpoint {
    pub family: u8,
    pub port: u16,
    pub address: [u8; 16],
}

impl DomstateEndpoint {
    pub fn decode(raw: &[u8]) -> Result<Self, &'static str> {
        if raw.len() != 20 || raw[1] != 0 {
            return Err("domstate fixture: bad endpoint");
        }
        let family = raw[0];
        let port = u16::from_le_bytes([raw[2], raw[3]]);
        let address: [u8; 16] = raw[4..20].try_into().map_err(|_| "domstate fixture: endpoint")?;
        if port == 0 || !(family == 4 || family == 6) {
            return Err("domstate fixture: bad endpoint");
        }
        if family == 4 {
            if address[0..10] != [0u8; 10]
                || address[10..12] != [0xff, 0xff]
                || address[12..16] == [0u8; 4]
            {
                return Err("domstate fixture: bad endpoint");
            }
        } else if address == [0u8; 16] {
            return Err("domstate fixture: zero endpoint");
        }
        Ok(Self { family, port, address })
    }

    pub fn ipv4_string(&self) -> Result<(String, u16), &'static str> {
        if self.family != 4 {
            return Err("domstate fixture: only IPv4 test endpoints");
        }
        let o = &self.address[12..16];
        let mut s = String::new();
        s.push_str(&alloc::format!("{}.{}.{}.{}", o[0], o[1], o[2], o[3]));
        Ok((s, self.port))
    }
}

/// Parsed signed domstate fixture for one serving node.
pub struct DomstateFixture {
    pub pin: RootPin,
    pub domain: Id,
    pub cluster_id: Id,
    pub voters: [Id; 3],
    pub endpoints: [DomstateEndpoint; 3],
    pub server_pubs: [[u8; 32]; 3],
    pub psk: [u8; 32],
    pub secret: [u8; 32],
    pub credential: Vec<u8>,
    pub crl_bytes: Vec<u8>,
    pub published_unix: u64,
    pub serving_node_id: Id,
}

fn hex_nibble(b: u8) -> Result<u8, &'static str> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err("domstate fixture: bad hex"),
    }
}

fn hex_decode(text: &[u8]) -> Result<Vec<u8>, &'static str> {
    let mut out = Vec::with_capacity(text.len() / 2);
    let mut high = None;
    for &b in text {
        if b.is_ascii_whitespace() {
            continue;
        }
        let nib = hex_nibble(b)?;
        match high {
            Some(hi) => {
                out.push((hi << 4) | nib);
                high = None;
            }
            None => high = Some(nib),
        }
    }
    if high.is_some() {
        return Err("domstate fixture: odd hex");
    }
    Ok(out)
}

fn hex32(text: &[u8]) -> Result<[u8; 32], &'static str> {
    let raw = hex_decode(text)?;
    raw.try_into().map_err(|_| "domstate fixture: expected 32 bytes")
}

fn hex_encode_into(out: &mut String, bytes: &[u8]) {
    const H: &[u8; 16] = b"0123456789abcdef";
    for &b in bytes {
        out.push(H[(b >> 4) as usize] as char);
        out.push(H[(b & 15) as usize] as char);
    }
}

fn parse_u64_text(raw: &[u8]) -> Result<u64, &'static str> {
    let text = core::str::from_utf8(raw).map_err(|_| "domstate fixture: utf8")?.trim();
    text.parse().map_err(|_| "domstate fixture: integer")
}

fn read_pin(raw: &[u8]) -> Result<RootPin, &'static str> {
    if raw.len() != 66 {
        return Err("domstate fixture: pin length");
    }
    let domain = Domain(raw[0..16].try_into().map_err(|_| "domstate fixture: pin")?);
    let issuer_id = IssuerId::new(raw[16..32].try_into().map_err(|_| "domstate fixture: pin")?)
        .map_err(|_| "domstate fixture: issuer")?;
    let kid = u16::from_le_bytes([raw[32], raw[33]]);
    let kid = KeyId::new(kid).map_err(|_| "domstate fixture: kid")?;
    let ed25519_pub: [u8; 32] = raw[34..66].try_into().map_err(|_| "domstate fixture: pin")?;
    Ok(RootPin { domain, key: AuthorityKey { issuer_id, kid, ed25519_pub } })
}

impl DomstateFixture {
    /// Load the shared signed fixture and one serving node's credential.
    pub fn load(
        serving_slot: u8,
        read: &mut dyn FnMut(&str, usize) -> Result<Vec<u8>, &'static str>,
    ) -> Result<Self, &'static str> {
        if serving_slot > 1 {
            return Err("domstate fixture: serving slot");
        }
        let pin = read_pin(&read("pin.bin", 66)?)?;
        let membership = read("membership.bin", 276)?;
        if membership.len() != 276 || &membership[..8] != b"R9DSMBR\0" {
            return Err("domstate fixture: membership length/magic");
        }
        if membership[68..70] != [3, 0] || membership[70..72] != [0, 0] {
            return Err("domstate fixture: membership voters");
        }
        let domain: Id = membership[20..36].try_into().map_err(|_| "domstate fixture: domain")?;
        let cluster_id: Id = membership[36..52].try_into().map_err(|_| "domstate fixture: cluster")?;
        let issuer: Id = membership[52..68].try_into().map_err(|_| "domstate fixture: issuer")?;
        if domain != pin.domain.0 || issuer != *pin.key.issuer_id.as_bytes() {
            return Err("domstate fixture: membership pin mismatch");
        }
        let tbs = &membership[..180];
        let mut h = Blake3::new();
        h.update(b"r9 domstate config\0");
        h.update(tbs);
        if h.finalize() != membership[180..212] {
            return Err("domstate fixture: membership digest");
        }
        let signature: [u8; 64] = membership[212..276].try_into().map_err(|_| "domstate fixture: sig")?;
        if !DalekEd25519.verify_strict(
            &pin.key.ed25519_pub,
            b"r9 domstate membership\0",
            tbs,
            &signature,
        ) {
            return Err("domstate fixture: membership signature");
        }
        let mut voters = [[0u8; 16]; 3];
        for (i, voter) in voters.iter_mut().enumerate() {
            *voter = membership[72 + i * 16..88 + i * 16].try_into().map_err(|_| "domstate fixture: voter")?;
            if *voter == ZERO_ID {
                return Err("domstate fixture: zero voter");
            }
        }
        if !(voters[0] < voters[1] && voters[1] < voters[2]) {
            return Err("domstate fixture: voter order");
        }
        let mut endpoints = [DomstateEndpoint { family: 0, port: 0, address: [0u8; 16] }; 3];
        for (i, endpoint) in endpoints.iter_mut().enumerate() {
            let off = 120 + i * 20;
            *endpoint = DomstateEndpoint::decode(&membership[off..off + 20])?;
        }
        let psk = hex32(&read("psk.hex", 128)?)?;
        let secret = hex32(&read(&alloc::format!("serving{serving_slot}.key"), 128)?)?;
        let credential = read(&alloc::format!("serving{serving_slot}.cred"), 1 << 20)?;
        let parsed = ParsedCredential::from_bytes(&credential).map_err(|_| "domstate fixture: serving credential")?;
        let serving_node_id = parsed.leaf().fields.node_id().0;
        if serving_node_id == ZERO_ID {
            return Err("domstate fixture: serving node id");
        }
        let mut server_pubs = [[0u8; 32]; 3];
        for (i, pubkey) in server_pubs.iter_mut().enumerate() {
            *pubkey = hex32(&read(&alloc::format!("node{i}.pub"), 128)?)?;
            if crypto::mac::node_id_from_pubkey(pubkey) != voters[i] {
                return Err("domstate fixture: server pubkey/voter mismatch");
            }
        }
        let crl_bytes = read("crl.bin", 1 << 20)?;
        let published_unix = parse_u64_text(&read("published_unix.txt", 64)?)?;
        let verified = VerifiedCrl::verify(&crl_bytes, &pin, published_unix)
            .map_err(|_| "domstate fixture: CRL publish")?;
        let current_epoch = verified.fields().current_epoch;
        let crl = CrlState::restore(verified);
        let fresh = crl.fresh(published_unix).map_err(|_| "domstate fixture: CRL freshness")?;
        let public = crypto::noise_ik::X25519.pubkey_from_secret(&secret);
        let verified_serving = parsed
            .verify(&pin, &public, current_epoch, &fresh)
            .map_err(|_| "domstate fixture: serving credential verify")?;
        if !verified_serving.granted_groups().contains(900) {
            return Err("domstate fixture: serving credential lacks WRITE group");
        }
        Ok(Self {
            pin,
            domain,
            cluster_id,
            voters,
            endpoints,
            server_pubs,
            psk,
            secret,
            credential,
            crl_bytes,
            published_unix,
            serving_node_id,
        })
    }

    pub fn scope(&self) -> String {
        let mut out = String::from("svc://domstate/");
        hex_encode_into(&mut out, &self.domain);
        out.push('/');
        hex_encode_into(&mut out, &self.cluster_id);
        out
    }
}

fn random_bytes<const N: usize>(rand: fn() -> u64) -> [u8; N] {
    let mut out = [0u8; N];
    let mut i = 0;
    while i < N {
        let word = rand().to_le_bytes();
        let n = (N - i).min(8);
        out[i..i + n].copy_from_slice(&word[..n]);
        i += n;
    }
    out
}

struct SealedLink<L: QuotaLink> {
    link: L,
    tx_seq: u64,
    rx_seq: u64,
    tx: session::DirectionKeys,
    rx: session::DirectionKeys,
}

fn write_raw<L: QuotaLink>(link: &mut L, bytes: &[u8]) -> Result<(), &'static str> {
    if bytes.is_empty() || bytes.len() > MAX_PLAIN_FRAME {
        return Err("quota transport: frame length");
    }
    let len = u32::try_from(bytes.len()).map_err(|_| "quota transport: frame length")?;
    link.write_all(&len.to_le_bytes())?;
    link.write_all(bytes)
}

fn read_raw<L: QuotaLink>(link: &mut L, max: usize, timeout_ms: u64) -> Result<Vec<u8>, &'static str> {
    let mut len = [0u8; 4];
    link.read_exact(&mut len, timeout_ms)?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > max {
        return Err("quota transport: frame length out of bounds");
    }
    let mut out = vec![0u8; len];
    link.read_exact(&mut out, timeout_ms)?;
    Ok(out)
}

impl<L: QuotaLink> SealedLink<L> {
    fn dial(mut link: L, fixture: &DomstateFixture, server_idx: usize, now: u64, rand: fn() -> u64) -> Result<Self, &'static str> {
        if server_idx >= 3 {
            return Err("quota transport: endpoint index");
        }
        let server_pub = fixture.server_pubs[server_idx];
        if crypto::mac::node_id_from_pubkey(&server_pub) != fixture.voters[server_idx] {
            return Err("quota transport: server key mismatch");
        }
        let verified = VerifiedCrl::verify(&fixture.crl_bytes, &fixture.pin, fixture.published_unix)
            .map_err(|_| "quota transport: CRL")?;
        let crl = CrlState::restore(verified);
        let trust = noise::Trust { pin: &fixture.pin, crl: &crl, epoch_floor: 1 };
        let client = noise::Client {
            local: noise::Local {
                secret: &fixture.secret,
                psk: &fixture.psk,
                credential: &fixture.credential,
                trust,
            },
            server_pin: server_pub,
            policy_domain: fixture.pin.domain,
        };
        let ephemeral = noise::Secret::new(random_bytes::<32>(rand));
        let salt = noise::Salt::new(random_bytes::<8>(rand));
        let (pending, msg1) = client.start(now, ephemeral, salt).map_err(|_| "quota transport: noise start")?;
        write_raw(&mut link, &msg1)?;
        let msg2 = read_raw(&mut link, MAX_MSG2 + 64, HANDSHAKE_TIMEOUT_MS)?;
        let outcome = pending.finish(&client, now, &msg2).map_err(|_| "quota transport: noise finish")?;
        if outcome.peer_node_id() != fixture.voters[server_idx] {
            return Err("quota transport: noise peer mismatch");
        }
        let mut h = Blake3::new();
        h.update(SESSION_LABEL);
        h.update(&msg1);
        h.update(&msg2);
        let transcript = h.finalize();
        let keys = session::derive(&Key::from_bytes(*outcome.session_secret), &transcript, 0);
        Ok(Self { link, tx_seq: 0, rx_seq: 0, tx: keys.c2s, rx: keys.s2c })
    }

    fn write_plain(&mut self, payload: &[u8]) -> Result<(), &'static str> {
        if payload.is_empty() || payload.len() > MAX_PLAIN_FRAME - 4 {
            return Err("quota transport: plain frame bounds");
        }
        let mut frame = Vec::with_capacity(4 + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(payload);
        let mut cipher = frame.clone();
        self.tx.keystream(self.tx_seq, 0, &mut cipher).map_err(|_| "quota transport: seal")?;
        let tag = self.tx.domain_tag(FRAME_LABEL, &cipher);
        let mut sealed = Vec::with_capacity(cipher.len() + 32);
        sealed.extend_from_slice(&cipher);
        sealed.extend_from_slice(&tag);
        write_raw(&mut self.link, &sealed)?;
        self.tx_seq = self.tx_seq.saturating_add(1);
        Ok(())
    }

    fn read_plain(&mut self) -> Result<Vec<u8>, &'static str> {
        let wire = read_raw(&mut self.link, MAX_PLAIN_FRAME + 32, CALL_TIMEOUT_MS)?;
        if wire.len() <= 32 {
            return Err("quota transport: sealed frame short");
        }
        let split = wire.len() - 32;
        let (cipher, tag) = wire.split_at(split);
        self.rx.verify_domain_tag(FRAME_LABEL, cipher, tag).map_err(|_| "quota transport: frame mac")?;
        let mut plain = cipher.to_vec();
        self.rx.keystream(self.rx_seq, 0, &mut plain).map_err(|_| "quota transport: open")?;
        self.rx_seq = self.rx_seq.saturating_add(1);
        if plain.len() < 4 {
            return Err("quota transport: plain frame truncated");
        }
        let inner = u32::from_le_bytes(plain[..4].try_into().unwrap()) as usize;
        if inner != plain.len() - 4 {
            return Err("quota transport: inner length mismatch");
        }
        Ok(plain[4..].to_vec())
    }
}

fn encode_envelope(scope: &str, request: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(4 + scope.len() + request.len());
    out.extend_from_slice(&(scope.len() as u32).to_le_bytes());
    out.extend_from_slice(scope.as_bytes());
    out.extend_from_slice(request);
    out
}

fn decode_tagged(raw: &[u8]) -> Result<(u8, &[u8]), &'static str> {
    let (tag, rest) = raw.split_first().ok_or("quota transport: empty frame")?;
    Ok((*tag, rest))
}

/// Stateful client transport with one authenticated connection and bounded
/// endpoint/leader redirects.
pub struct DomstateTransport<F: QuotaLinkFactory> {
    factory: F,
    fixture: DomstateFixture,
    clock: Option<fn() -> u64>,
    rand: fn() -> u64,
    conn: Option<(usize, SealedLink<F::Link>)>,
    leader: Option<usize>,
}

impl<F: QuotaLinkFactory> DomstateTransport<F> {
    pub fn new(fixture: DomstateFixture, factory: F) -> Self {
        Self {
            factory,
            fixture,
            clock: None,
            rand: crate::devcons::random_u64,
            conn: None,
            leader: None,
        }
    }

    pub fn new_with_clock(fixture: DomstateFixture, factory: F, clock: fn() -> u64) -> Self {
        Self {
            factory,
            fixture,
            clock: Some(clock),
            rand: crate::devcons::random_u64,
            conn: None,
            leader: None,
        }
    }

    pub fn with_random(mut self, rand: fn() -> u64) -> Self {
        self.rand = rand;
        self
    }

    pub fn fixture(&self) -> &DomstateFixture {
        &self.fixture
    }

    fn now_unix(&self) -> u64 {
        match self.clock {
            Some(clock) => clock(),
            None => crate::devcons::unix_seconds().unwrap_or(self.fixture.published_unix.max(1)),
        }
    }

    fn connect_endpoint(&mut self, idx: usize) -> Result<(), &'static str> {
        if idx >= 3 {
            return Err("quota transport: endpoint index");
        }
        if self.conn.as_ref().is_some_and(|(current, _)| *current == idx) {
            return Ok(());
        }
        self.conn = None;
        let (address, port) = self.fixture.endpoints[idx].ipv4_string()?;
        let link = self.factory.connect(&address, port, CALL_TIMEOUT_MS)?;
        let now = self.now_unix();
        let sealed = SealedLink::dial(link, &self.fixture, idx, now, self.rand)?;
        self.conn = Some((idx, sealed));
        Ok(())
    }

    fn exchange(&mut self, idx: usize, scope: &str, request: &[u8]) -> Result<ServiceReply, &'static str> {
        self.connect_endpoint(idx)?;
        let envelope = encode_envelope(scope, request);
        let mut tagged = Vec::with_capacity(1 + envelope.len());
        tagged.push(SERVICE_TAG);
        tagged.extend_from_slice(&envelope);
        let Some((_, conn)) = self.conn.as_mut() else { return Err("quota transport: no connection") };
        conn.write_plain(&tagged)?;
        let reply_frame = conn.read_plain()?;
        let (tag, body) = decode_tagged(&reply_frame)?;
        if tag != SERVICE_TAG {
            return Err("quota transport: wrong reply tag");
        }
        ServiceReply::decode(body).map_err(|_| "quota transport: malformed reply")
    }
}

impl<F: QuotaLinkFactory> ServiceTransport for DomstateTransport<F> {
    fn call(&mut self, endpoint_hint: Option<u16>, request_raw: &[u8]) -> Result<Vec<u8>, &'static str> {
        let request = ServiceRequest::decode(request_raw).map_err(|_| "quota transport: malformed request")?;
        let scope = self.fixture.scope();
        let mut hint = endpoint_hint
            .map(|h| h as usize)
            .filter(|h| *h < 3)
            .or(self.leader);
        let mut tried = [false; 3];
        let mut last = "quota transport: no endpoint";
        for _ in 0..MAX_CALL_ATTEMPTS {
            let idx = match hint {
                Some(idx) if idx < 3 => idx,
                _ => {
                    let Some(idx) = tried.iter().position(|done| !done) else { break };
                    idx
                }
            };
            tried[idx] = true;
            match self.exchange(idx, &scope, request_raw) {
                Ok(reply) => {
                    if reply.request_id != request.request_id {
                        return Err("quota transport: reply request id mismatch");
                    }
                    match reply.status {
                        ReplyStatus::NotLeader if reply.leader_endpoint_index.is_some() => {
                            let next = reply.leader_endpoint_index.unwrap() as usize;
                            if next < 3 {
                                hint = Some(next);
                                self.leader = Some(next);
                                continue;
                            }
                            return Err("quota transport: bad leader hint");
                        }
                        ReplyStatus::NotLeader => {
                            self.conn = None;
                            return Err("quota transport: no leader hint");
                        }
                        ReplyStatus::NoQuorum => {
                            return Ok(reply.encode());
                        }
                        _ => {
                            self.leader = Some(idx);
                            return Ok(reply.encode());
                        }
                    }
                }
                Err(err) => {
                    last = err;
                    self.conn = None;
                    hint = None;
                }
            }
        }
        Err(last)
    }
}
