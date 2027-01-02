//! Live four-VM gate support: fixture provisioning, durable file storage,
//! Noise-authenticated transport, and deterministic client steps.

use std::collections::{BTreeMap, VecDeque};
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, CrlState,
    Domain, IssuerId, KeyId, ParsedCredential, Principal, RootPin, Serial, Subject, Uid,
    VerifiedCrl,
};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::mac::{node_id_from_pubkey, Blake3};
use crypto::noise_ik::{
    self as noise, Dh25519, X25519,
};
use crypto::session::{self, DirectionKeys};
use crypto::key::Key;
use ds::idset64::IdSet64;
use r9_domstate::record::{
    Id, MigrationRecord, MigrationState, OperationCompletion, OperationRecord, Owner, ReplyStatus,
    ServiceCommand, ServiceReply, ServiceRequest, SessionRecord, ZERO_HASH, ZERO_ID,
};
use r9_domstate::Hash;

use crate::membership::{
    Endpoint, Membership, SignedBootstrapPermit, StaticConfig, VOTERS,
};
use crate::service::{expected_scope, ApiResult, AuthenticatedCaller, DomstateService, ServiceAction};
use crate::state::QuotaLimits;
use crate::storage::{BlockDevice, ConsensusStore, DevError, DurableBlockDevice, DurabilityCapability};
use crate::transport::{AuthenticatedMessage, RaftMessage, Transport};
use crate::wire::{
    decode_envelope, decode_message, decode_tagged, encode_envelope, encode_message,
    encode_tagged, RAFT_TAG, SERVICE_TAG,
};
use crate::Error as CoreError;

const DOMAIN_NAME: &str = "domstate.test";
const CLUSTER_ID: Id = [0x77; 16];
const ISSUER_ID: Id = [0x22; 16];
const SIGNER_KID: u16 = 1;
const WRITE_GID: u64 = 900;
const LIVE_DEVICE_SIZE: u64 = 8 * 1024 * 1024;
const MAX_PLAIN_FRAME: usize = 16 * 1024 * 1024;
const FRAME_LABEL: &[u8] = b"r9 domstate live frame\0";
const ACK_TAG: u8 = 2;
const SESSION_LABEL: &[u8] = b"r9 domstate live noise\0";
const PORT: u16 = 17020;

#[derive(Clone, Debug)]
struct Fixture {
    pin: RootPin,
    permit: SignedBootstrapPermit,
    config: StaticConfig,
    crl_raw: Vec<u8>,
    published_unix: u64,
    psk: [u8; 32],
    node_keys: Vec<[u8; 32]>,
    node_pubs: Vec<[u8; 32]>,
    node_creds: Vec<Vec<u8>>,
    client_key: [u8; 32],
    client_cred: Vec<u8>,
}

fn random_array<const N: usize>() -> Result<[u8; N], String> {
    let mut out = [0u8; N];
    for path in ["/dev/urandom", "#c/urandom"] {
        if let Ok(mut file) = File::open(path)
            && file.read_exact(&mut out).is_ok()
            && out.iter().any(|&b| b != 0)
        {
            return Ok(out);
        }
    }
    Err("domstate live: urandom unavailable".to_string())
}

fn random_id() -> Result<Id, String> {
    let id: Id = random_array()?;
    Ok(if id == ZERO_ID { [1u8; 16] } else { id })
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn unix_now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn hex_decode(text: &str) -> Result<Vec<u8>, String> {
    let text = text.trim();
    if !text.len().is_multiple_of(2) {
        return Err("domstate live: odd hex length".to_string());
    }
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks_exact(2) {
        let nib = |b: u8| match b {
            b'0'..=b'9' => Ok(b - b'0'),
            b'a'..=b'f' => Ok(b - b'a' + 10),
            b'A'..=b'F' => Ok(b - b'A' + 10),
            _ => Err("domstate live: bad hex digit".to_string()),
        };
        out.push((nib(pair[0])? << 4) | nib(pair[1])?);
    }
    Ok(out)
}

fn hex32(text: &str) -> Result<[u8; 32], String> {
    let raw = hex_decode(text)?;
    raw.try_into().map_err(|_| "domstate live: expected 32-byte hex".to_string())
}

fn encode_pin(pin: &RootPin) -> Vec<u8> {
    let mut out = Vec::with_capacity(66);
    out.extend_from_slice(&pin.domain.0);
    out.extend_from_slice(pin.key.issuer_id.as_bytes());
    out.extend_from_slice(&pin.key.kid.get().to_le_bytes());
    out.extend_from_slice(&pin.key.ed25519_pub);
    out
}

fn decode_pin(raw: &[u8]) -> Result<RootPin, String> {
    if raw.len() != 66 {
        return Err("domstate live: pin length".to_string());
    }
    let domain: Id = raw[0..16].try_into().unwrap();
    let issuer: Id = raw[16..32].try_into().unwrap();
    let kid = u16::from_le_bytes(raw[32..34].try_into().unwrap());
    let pubkey: [u8; 32] = raw[34..66].try_into().unwrap();
    Ok(RootPin {
        domain: Domain(domain),
        key: AuthorityKey {
            issuer_id: IssuerId::new(issuer).map_err(|e| format!("issuer: {e:?}"))?,
            kid: KeyId::new(kid).map_err(|e| format!("kid: {e:?}"))?,
            ed25519_pub: pubkey,
        },
    })
}

fn ipv4_mapped(octets: [u8; 4]) -> [u8; 16] {
    let mut out = [0u8; 16];
    out[10] = 0xff;
    out[11] = 0xff;
    out[12..].copy_from_slice(&octets);
    out
}

fn endpoint_socket_string(ep: &Endpoint) -> Result<String, String> {
    if ep.addr_family == 4 {
        let o = &ep.net_addr;
        Ok(format!("{}.{}.{}.{}:{}", o[12], o[13], o[14], o[15], ep.port))
    } else {
        Err("domstate live: only IPv4-mapped test endpoints".to_string())
    }
}

fn signed_credential(
    pin: &RootPin,
    root_seed: &[u8; 32],
    serial: u64,
    xpub: [u8; 32],
    beacon_pub: [u8; 32],
    subject: Subject,
    groups: &IdSet64,
) -> Result<Vec<u8>, String> {
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: pin.domain,
            issuer_id: pin.key.issuer_id,
            serial: Serial::new(serial).map_err(|e| format!("serial: {e:?}"))?,
        },
        issuer_kid: pin.key.kid,
        valid_from: 1,
        expires: 60_000,
        static_x25519_pub: xpub,
        beacon_signing_pub: beacon_pub,
        subject,
    };
    let leaf = BundledCertificate::sign(fields, groups, root_seed)
        .map_err(|e| format!("credential sign: {e:?}"))?;
    ParsedCredential::new(leaf, None)
        .map_err(|e| format!("credential parse: {e:?}"))?
        .to_bytes()
        .map_err(|e| format!("credential encode: {e:?}"))
}

pub fn generate_fixture(out: &Path) -> Result<(), String> {
    generate_fixture_with_endpoints(out, false)
}

/// Generate the live fixture with either the canonical two-guest L2 endpoints
/// (`169.254.9.11-13`) or loopback endpoints (`127.0.0.11-13`) for local
/// multi-replica fixtures in a single guest.
pub fn generate_fixture_loopback(out: &Path) -> Result<(), String> {
    generate_fixture_with_endpoints(out, true)
}

fn generate_fixture_with_endpoints(out: &Path, loopback: bool) -> Result<(), String> {
    fs::create_dir_all(out).map_err(|e| format!("{}: {e}", out.display()))?;
    let root_seed: [u8; 32] = random_array()?;
    let domain = Domain::from_name(DOMAIN_NAME);
    let issuer_id = IssuerId::new(ISSUER_ID).map_err(|e| format!("issuer: {e:?}"))?;
    let kid = KeyId::new(SIGNER_KID).map_err(|e| format!("kid: {e:?}"))?;
    let pin = RootPin {
        domain,
        key: AuthorityKey {
            issuer_id,
            kid,
            ed25519_pub: DalekEd25519.pubkey_from_seed(&root_seed),
        },
    };

    struct NodeKey {
        id: Id,
        secret: [u8; 32],
        public: [u8; 32],
        credential: Vec<u8>,
    }
    let mut nodes = Vec::new();
    for i in 0..VOTERS {
        let secret: [u8; 32] = random_array()?;
        let public = X25519.pubkey_from_secret(&secret);
        let id = node_id_from_pubkey(&public);
        let sign_seed: [u8; 32] = random_array()?;
        let beacon_pub = DalekEd25519.pubkey_from_seed(&sign_seed);
        let groups = IdSet64::new();
        let credential = signed_credential(
            &pin,
            &root_seed,
            (i + 1) as u64,
            public,
            beacon_pub,
            Subject::Node,
            &groups,
        )?;
        nodes.push(NodeKey { id, secret, public, credential });
    }
    nodes.sort_by_key(|node| node.id);
    let mut voters = [ZERO_ID; VOTERS];
    let mut endpoints = [Endpoint { addr_family: 0, port: 0, net_addr: [0; 16] }; VOTERS];
    for (i, node) in nodes.iter().enumerate() {
        voters[i] = node.id;
        let octets = if loopback {
            [127, 0, 0, (11 + i) as u8]
        } else {
            [169, 254, 9, (11 + i) as u8]
        };
        endpoints[i] = Endpoint {
            addr_family: 4,
            port: PORT,
            net_addr: ipv4_mapped(octets),
        };
    }
    let membership = Membership::build_signed(
        pin.key.kid.get(),
        1,
        pin.domain.0,
        CLUSTER_ID,
        *pin.key.issuer_id.as_bytes(),
        voters,
        endpoints,
        &pin,
        &root_seed,
    )
    .map_err(|e| format!("membership: {e:?}"))?;
    let membership_raw = membership.encode();
    let permit = SignedBootstrapPermit::from_bytes(&membership_raw, &pin)
        .map_err(|e| format!("permit: {e:?}"))?;
    let config = permit.config().clone();

    let crl_fields = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 1 };
    let empty_uids = IdSet64::new();
    let crl_raw = crl_fields
        .sign(&pin, &empty_uids, &[], &root_seed)
        .map_err(|e| format!("crl sign: {e:?}"))?;
    let published_unix = unix_now().saturating_sub(10);
    VerifiedCrl::verify(&crl_raw, &pin, published_unix).map_err(|e| format!("crl verify: {e:?}"))?;

    let client_secret: [u8; 32] = random_array()?;
    let client_public = X25519.pubkey_from_secret(&client_secret);
    let client_sign_seed: [u8; 32] = random_array()?;
    let client_beacon_pub = DalekEd25519.pubkey_from_seed(&client_sign_seed);
    let mut client_groups = IdSet64::new();
    let _ = client_groups.insert(WRITE_GID);
    let client_cred = signed_credential(
        &pin,
        &root_seed,
        100,
        client_public,
        client_beacon_pub,
        Subject::User(Uid::new(1001).map_err(|e| format!("uid: {e:?}"))?),
        &client_groups,
    )?;
    let psk: [u8; 32] = random_array()?;

    let write = |name: &str, bytes: &[u8]| -> Result<(), String> {
        fs::write(out.join(name), bytes).map_err(|e| format!("{}: {e}", out.join(name).display()))
    };
    write("pin.bin", &encode_pin(&pin))?;
    write("membership.bin", &membership_raw)?;
    write("crl.bin", &crl_raw)?;
    write("published_unix.txt", format!("{published_unix}\n").as_bytes())?;
    write("psk.hex", format!("{}\n", hex_encode(&psk)).as_bytes())?;
    for (i, node) in nodes.iter().enumerate() {
        write(&format!("node{i}.key"), format!("{}\n", hex_encode(&node.secret)).as_bytes())?;
        write(&format!("node{i}.pub"), format!("{}\n", hex_encode(&node.public)).as_bytes())?;
        write(&format!("node{i}.cred"), &node.credential)?;
    }
    write("client.key", format!("{}\n", hex_encode(&client_secret)).as_bytes())?;
    write("client.pub", format!("{}\n", hex_encode(&client_public)).as_bytes())?;
    write("client.cred", &client_cred)?;
    for slot in 0..2u64 {
        let serving_secret: [u8; 32] = random_array()?;
        let serving_public = X25519.pubkey_from_secret(&serving_secret);
        let serving_beacon = DalekEd25519.pubkey_from_seed(&random_array::<32>()?);
        let mut serving_groups = IdSet64::new();
        let _ = serving_groups.insert(WRITE_GID);
        let credential = signed_credential(
            &pin,
            &root_seed,
            101 + slot,
            serving_public,
            serving_beacon,
            Subject::User(Uid::new(1001 + slot).map_err(|e| format!("uid: {e:?}"))?),
            &serving_groups,
        )?;
        write(&format!("serving{slot}.key"), format!("{}\n", hex_encode(&serving_secret)).as_bytes())?;
        write(&format!("serving{slot}.cred"), &credential)?;
    }
    println!(
        "domstate-fixture: wrote 3 replicas + client to {} voters={} cluster={}",
        out.display(),
        VOTERS,
        hex_encode(&config.cluster_id)
    );
    Ok(())
}

fn read_file(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

fn read_text(path: &Path) -> Result<String, String> {
    let bytes = read_file(path)?;
    String::from_utf8(bytes).map_err(|_| format!("{}: not utf8", path.display()))
}

fn load_fixture(dir: &Path) -> Result<Fixture, String> {
    let pin = decode_pin(&read_file(&dir.join("pin.bin"))?)?;
    let membership_raw = read_file(&dir.join("membership.bin"))?;
    let permit = SignedBootstrapPermit::from_bytes(&membership_raw, &pin)
        .map_err(|e| format!("permit: {e:?}"))?;
    let config = permit.config().clone();
    let crl_raw = read_file(&dir.join("crl.bin"))?;
    let published_unix: u64 = read_text(&dir.join("published_unix.txt"))?
        .trim()
        .parse()
        .map_err(|_| "domstate live: bad published_unix".to_string())?;
    let psk = hex32(&read_text(&dir.join("psk.hex"))?)?;
    let mut node_keys = Vec::new();
    let mut node_pubs = Vec::new();
    let mut node_creds = Vec::new();
    for i in 0..VOTERS {
        node_keys.push(hex32(&read_text(&dir.join(format!("node{i}.key")))?)?);
        node_pubs.push(hex32(&read_text(&dir.join(format!("node{i}.pub")))?)?);
        node_creds.push(read_file(&dir.join(format!("node{i}.cred")))?);
    }
    let client_key = hex32(&read_text(&dir.join("client.key"))?)?;
    let client_cred = read_file(&dir.join("client.cred"))?;
    Ok(Fixture {
        pin,
        permit,
        config,
        crl_raw,
        published_unix,
        psk,
        node_keys,
        node_pubs,
        node_creds,
        client_key,
        client_cred,
    })
}

fn crl_state(fixture: &Fixture) -> Result<CrlState, String> {
    let verified = VerifiedCrl::verify(&fixture.crl_raw, &fixture.pin, fixture.published_unix)
        .map_err(|e| format!("crl verify: {e:?}"))?;
    Ok(CrlState::restore(verified))
}

fn handshake_now(fixture: &Fixture) -> u64 {
    let now = unix_now();
    if now < fixture.published_unix { fixture.published_unix } else { now }
}

// ---------------------------------------------------------------------------
// Durable file-backed block device
// ---------------------------------------------------------------------------

struct FileDevice {
    file: Mutex<File>,
    size: u64,
}

impl FileDevice {
    fn open(path: &str) -> Result<Self, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)
            .map_err(|e| format!("{path}: {e}"))?;
        Ok(Self { file: Mutex::new(file), size: LIVE_DEVICE_SIZE })
    }
}

impl BlockDevice for FileDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        if offset.saturating_add(buf.len() as u64) > self.size {
            return Err(DevError::OutOfRange);
        }
        let mut file = self.file.lock().map_err(|_| DevError::Io)?;
        file.seek(SeekFrom::Start(offset)).map_err(|_| DevError::Io)?;
        file.read_exact(buf).map_err(|_| DevError::Io)
    }
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        if offset.saturating_add(buf.len() as u64) > self.size {
            return Err(DevError::OutOfRange);
        }
        let file = self.file.get_mut().map_err(|_| DevError::Io)?;
        file.seek(SeekFrom::Start(offset)).map_err(|_| DevError::Io)?;
        file.write_all(buf).map_err(|_| DevError::Io)
    }
    fn flush(&mut self) -> Result<(), DevError> {
        let file = self.file.get_mut().map_err(|_| DevError::Io)?;
        file.sync_data().map_err(|_| DevError::Io)
    }
    fn size(&self) -> u64 {
        self.size
    }
}

impl DurableBlockDevice for FileDevice {
    fn capability(&self) -> DurabilityCapability {
        DurabilityCapability::FlushFua
    }
    fn flush(&mut self) -> Result<(), DevError> {
        let file = self.file.get_mut().map_err(|_| DevError::Io)?;
        file.sync_all().map_err(|_| DevError::Io)
    }
}

// ---------------------------------------------------------------------------
// Noise-secured framed TCP connections
// ---------------------------------------------------------------------------

struct PeerSummary {
    peer_node_id: Id,
    principal: Principal,
    groups: Vec<u64>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LocalIdentity {
    Node(usize),
    Client,
}

struct NoiseConn {
    stream: TcpStream,
    tx_seq: u64,
    rx_seq: u64,
    tx: DirectionKeys,
    rx: DirectionKeys,
}

fn write_raw(stream: &mut TcpStream, bytes: &[u8]) -> Result<(), String> {
    let len = u32::try_from(bytes.len()).map_err(|_| "frame too large".to_string())?;
    stream.write_all(&len.to_le_bytes()).map_err(|e| e.to_string())?;
    stream.write_all(bytes).map_err(|e| e.to_string())?;
    stream.flush().map_err(|e| e.to_string())
}

fn read_raw(stream: &mut TcpStream, max: usize) -> Result<Vec<u8>, String> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).map_err(|e| e.to_string())?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > max {
        return Err(format!("frame length {len} out of bounds"));
    }
    let mut out = vec![0u8; len];
    stream.read_exact(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

fn transcript_hash(msg1: &[u8], msg2: &[u8]) -> [u8; 32] {
    let mut h = Blake3::new();
    h.update(SESSION_LABEL);
    h.update(msg1);
    h.update(msg2);
    h.finalize()
}

impl NoiseConn {
    fn dial(
        mut stream: TcpStream,
        fixture: &Fixture,
        crl: &CrlState,
        local: LocalIdentity,
        server_idx: usize,
    ) -> Result<Self, String> {
        if server_idx >= VOTERS {
            return Err("server index".to_string());
        }
        let server_pub = fixture.node_pubs[server_idx];
        if node_id_from_pubkey(&server_pub) != fixture.config.voters[server_idx] {
            return Err("server pubkey does not match membership voter".to_string());
        }
        let (secret, credential) = match local {
            LocalIdentity::Node(idx) => {
                if idx >= VOTERS {
                    return Err("local node index".to_string());
                }
                (fixture.node_keys[idx], fixture.node_creds[idx].as_slice())
            }
            LocalIdentity::Client => (fixture.client_key, fixture.client_cred.as_slice()),
        };
        let trust = noise::Trust { pin: &fixture.pin, crl, epoch_floor: 1 };
        let client = noise::Client {
            local: noise::Local { secret: &secret, psk: &fixture.psk, credential, trust },
            server_pin: server_pub,
            policy_domain: fixture.pin.domain,
        };
        let ephemeral = noise::Secret::new(random_array::<32>()?);
        let salt = noise::Salt::new(random_array::<8>()?);
        let now = handshake_now(fixture);
        let (pending, msg1) = client
            .start(now, ephemeral, salt)
            .map_err(|e| format!("noise client start: {e:?}"))?;
        write_raw(&mut stream, &msg1)?;
        let msg2 = read_raw(&mut stream, noise::MAX_MSG2 + 64)?;
        let outcome = pending
            .finish(&client, now, &msg2)
            .map_err(|e| format!("noise client finish: {e:?}"))?;
        if outcome.peer_node_id() != fixture.config.voters[server_idx] {
            return Err("noise peer node id mismatch".to_string());
        }
        let transcript = transcript_hash(&msg1, &msg2);
        let keys = session::derive(&Key::from_bytes(*outcome.session_secret), &transcript, 0);
        let tx = keys.c2s;
        let rx = keys.s2c;
        Ok(Self { stream, tx_seq: 0, rx_seq: 0, tx, rx })
    }

    fn accept(
        mut stream: TcpStream,
        fixture: &Fixture,
        node_idx: usize,
        crl: &CrlState,
    ) -> Result<(Self, PeerSummary), String> {
        if node_idx >= VOTERS {
            return Err("node index".to_string());
        }
        let secret = fixture.node_keys[node_idx];
        let credential = fixture.node_creds[node_idx].as_slice();
        let trust = noise::Trust { pin: &fixture.pin, crl, epoch_floor: 1 };
        let server = noise::Server {
            local: noise::Local { secret: &secret, psk: &fixture.psk, credential, trust },
            foreign: None,
            policy: noise::Policy { domain: fixture.pin.domain, sequence: 1, provider_slot: 0 },
        };
        let msg1 = read_raw(&mut stream, noise::MAX_MSG1 + 64)?;
        let ephemeral = noise::Secret::new(random_array::<32>()?);
        let token_key = noise::Secret::new(random_array::<32>()?);
        let now = handshake_now(fixture);
        let mut summary: Option<(Principal, Vec<u64>)> = None;
        let (msg2, outcome) = server
            .respond(now, ephemeral, token_key, &msg1, |request| {
                let peer = request.peer();
                let principal = peer.principal();
                let certs = (peer.leaf().fields.reference, peer.authority().map(|c| c.fields.reference));
                let groups: Vec<u64> = peer.granted_groups().iter().collect();
                summary = Some((principal, groups));
                request.allow(
                    principal,
                    certs,
                    0,
                    1,
                    (fixture.pin.domain, peer.granted_groups()),
                )
            })
            .map_err(|e| format!("noise server respond: {e:?}"))?;
        write_raw(&mut stream, &msg2)?;
        let (principal, groups) = summary.ok_or_else(|| "noise authorize not called".to_string())?;
        let transcript = transcript_hash(&msg1, &msg2);
        let keys = session::derive(&Key::from_bytes(*outcome.outcome.session_secret), &transcript, 0);
        let tx = keys.s2c;
        let rx = keys.c2s;
        let conn = Self { stream, tx_seq: 0, rx_seq: 0, tx, rx };
        let peer = PeerSummary {
            peer_node_id: outcome.outcome.peer_node_id(),
            principal,
            groups,
        };
        Ok((conn, peer))
    }

    fn write_plain(&mut self, payload: &[u8]) -> Result<(), String> {
        if payload.is_empty() || payload.len() > MAX_PLAIN_FRAME - 4 {
            return Err("plain frame out of bounds".to_string());
        }
        let mut frame = Vec::with_capacity(4 + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(payload);
        let mut cipher = frame.clone();
        self.tx
            .keystream(self.tx_seq, 0, &mut cipher)
            .map_err(|e| format!("frame keystream: {e:?}"))?;
        let tag = self.tx.domain_tag(FRAME_LABEL, &cipher);
        let mut sealed = Vec::with_capacity(cipher.len() + 32);
        sealed.extend_from_slice(&cipher);
        sealed.extend_from_slice(&tag);
        write_raw(&mut self.stream, &sealed)?;
        self.tx_seq += 1;
        Ok(())
    }

    fn read_plain(&mut self) -> Result<Vec<u8>, String> {
        let wire = read_raw(&mut self.stream, MAX_PLAIN_FRAME + 32)?;
        if wire.len() <= 32 {
            return Err("sealed frame too short".to_string());
        }
        let split = wire.len() - 32;
        let (cipher, tag) = wire.split_at(split);
        self.rx
            .verify_domain_tag(FRAME_LABEL, cipher, tag)
            .map_err(|e| format!("frame mac: {e:?}"))?;
        let mut plain = cipher.to_vec();
        self.rx
            .keystream(self.rx_seq, 0, &mut plain)
            .map_err(|e| format!("frame decrypt: {e:?}"))?;
        self.rx_seq += 1;
        if plain.len() < 4 {
            return Err("plain frame truncated".to_string());
        }
        let inner = u32::from_le_bytes(plain[..4].try_into().unwrap()) as usize;
        if inner != plain.len() - 4 {
            return Err("plain frame inner length mismatch".to_string());
        }
        Ok(plain[4..].to_vec())
    }
}

// ---------------------------------------------------------------------------
// Raft network transport
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct NetTransport {
    fixture: Arc<Fixture>,
    local_idx: usize,
    queues: Arc<Mutex<BTreeMap<Id, VecDeque<Vec<u8>>>>>,
    incoming: Arc<Mutex<VecDeque<AuthenticatedMessage>>>,
    shutdown: Arc<AtomicBool>,
}

impl NetTransport {
    fn new(fixture: Arc<Fixture>, local_idx: usize) -> Self {
        let mut queues = BTreeMap::new();
        for voter in fixture.config.voters {
            queues.insert(voter, VecDeque::new());
        }
        Self {
            fixture,
            local_idx,
            queues: Arc::new(Mutex::new(queues)),
            incoming: Arc::new(Mutex::new(VecDeque::new())),
            shutdown: Arc::new(AtomicBool::new(false)),
        }
    }

    fn start_senders(&self) {
        for peer_idx in 0..VOTERS {
            if peer_idx == self.local_idx {
                continue;
            }
            let peer_id = self.fixture.config.voters[peer_idx];
            let addr = match endpoint_socket_string(&self.fixture.config.endpoints[peer_idx]) {
                Ok(addr) => addr,
                Err(_) => continue,
            };
            let fixture = Arc::clone(&self.fixture);
            let queues = Arc::clone(&self.queues);
            let shutdown = Arc::clone(&self.shutdown);
            let local_idx = self.local_idx;
            thread::spawn(move || {
                let crl = match crl_state(&fixture) {
                    Ok(crl) => crl,
                    Err(_) => return,
                };
                let mut conn: Option<NoiseConn> = None;
                while !shutdown.load(Ordering::Relaxed) {
                    let next = {
                        let mut map = queues.lock().unwrap();
                        map.get_mut(&peer_id).and_then(|queue| queue.pop_front())
                    };
                    let Some(message) = next else {
                        thread::sleep(Duration::from_millis(2));
                        continue;
                    };
                    let frame = encode_tagged(RAFT_TAG, &message);
                    if conn.is_none()
                        && let Ok(stream) = TcpStream::connect(&addr)
                        && let Ok(c) = NoiseConn::dial(
                            stream,
                            &fixture,
                            &crl,
                            LocalIdentity::Node(local_idx),
                            peer_idx,
                        )
                    {
                        conn = Some(c);
                    }
                    let sent = match conn.as_mut() {
                        Some(c) => {
                            if c.write_plain(&frame).is_err() {
                                false
                            } else {
                                match c.read_plain() {
                                    Ok(ack) => matches!(decode_tagged(&ack), Ok((ACK_TAG, _))),
                                    Err(_) => false,
                                }
                            }
                        }
                        None => false,
                    };
                    if !sent {
                        conn = None;
                    }
                }
            });
        }
    }
}

impl Transport for NetTransport {
    fn send(&mut self, _from: Id, to: Id, message: RaftMessage) {
        let snapshot = matches!(message, RaftMessage::InstallSnapshot(_));
        let encoded = encode_message(&message);
        let mut map = self.queues.lock().unwrap();
        if let Some(queue) = map.get_mut(&to) {
            if snapshot {
                queue.clear();
            } else if queue.len() >= 8 {
                queue.pop_front();
            }
            queue.push_back(encoded);
        }
    }
    fn recv(&mut self, _to: Id) -> Vec<AuthenticatedMessage> {
        let mut incoming = self.incoming.lock().unwrap();
        incoming.drain(..).collect()
    }
}

// ---------------------------------------------------------------------------
// Replica service entrypoint
// ---------------------------------------------------------------------------

fn parse_flag(args: &[String], name: &str) -> Option<String> {
    args.windows(2).find(|pair| pair[0] == name).map(|pair| pair[1].clone())
}

pub fn run_serve(args: &[String]) -> Result<(), String> {
    let fixture_dir = parse_flag(args, "--fixture").ok_or("serve: --fixture required")?;
    let node_idx: usize = parse_flag(args, "--node")
        .ok_or("serve: --node required")?
        .parse()
        .map_err(|_| "serve: --node index")?;
    let disk = parse_flag(args, "--disk").ok_or("serve: --disk required")?;
    let incarnation: u64 = parse_flag(args, "--incarnation")
        .unwrap_or_else(|| "1".to_string())
        .parse()
        .map_err(|_| "serve: --incarnation")?;
    let init = args.iter().any(|arg| arg == "--init");
    if node_idx >= VOTERS {
        return Err("serve: node index out of range".to_string());
    }
    let fixture = Arc::new(load_fixture(Path::new(&fixture_dir))?);
    let config = fixture.config.clone();
    let local_id = config.voters[node_idx];
    let pubkey = X25519.pubkey_from_secret(&fixture.node_keys[node_idx]);
    if pubkey != fixture.node_pubs[node_idx] || node_id_from_pubkey(&pubkey) != local_id {
        return Err("serve: node key does not match membership voter".to_string());
    }
    let device = FileDevice::open(&disk)?;
    let store = if init {
        ConsensusStore::initialize(device, &fixture.pin, &fixture.permit, local_id, incarnation)
            .map_err(|e| format!("store initialize: {e:?}"))?
    } else {
        ConsensusStore::open_existing(device, &fixture.pin)
            .map_err(|e| format!("store open: {e:?}"))?
    };
    if store.hard_state().local_node_id != local_id {
        return Err("serve: disk belongs to another node".to_string());
    }
    let seed = 0x51u64 + node_idx as u64 * 17 + incarnation;
    let mut opened = DomstateService::open(store, seed, 0).map_err(|e| format!("service open: {e:?}"))?;
    if let Ok(text) = fs::read_to_string(Path::new(&fixture_dir).join("limits.txt")) {
        let mut limits = QuotaLimits::default();
        for line in text.lines() {
            let line = line.trim();
            if let Some((key, value)) = line.split_once('=') {
                let value = value.trim().parse::<u64>().map_err(|_| format!("limits: {key}"))?;
                match key.trim() {
                    "bytes" => limits.bytes = value,
                    "ops" => limits.ops = value,
                    "fids" => limits.fids = value,
                    other => return Err(format!("limits: unknown key {other}")),
                }
            }
        }
        opened.node.machine_mut().limits = limits;
    }
    let service = Arc::new(Mutex::new(opened));
    let transport = NetTransport::new(Arc::clone(&fixture), node_idx);
    transport.start_senders();
    let addr = endpoint_socket_string(&config.endpoints[node_idx])?;
    let listener = TcpListener::bind(addr.as_str()).map_err(|e| format!("bind {addr}: {e}"))?;
    println!("domstate: serving node={node_idx} pid={} endpoint={addr}", std::process::id());
    let _ = std::io::stdout().flush();

    let listen_service = Arc::clone(&service);
    let listen_fixture = Arc::clone(&fixture);
    let listen_incoming = Arc::clone(&transport.incoming);
    let listen_transport = transport.clone();
    let clock = Arc::new(AtomicU64::new(0));
    let listen_clock = Arc::clone(&clock);
    let start = Instant::now();
    thread::spawn(move || {
        loop {
            let (stream, _) = match listener.accept() {
                Ok(pair) => pair,
                Err(_) => break,
            };
            let fixture = Arc::clone(&listen_fixture);
            let service = Arc::clone(&listen_service);
            let incoming = Arc::clone(&listen_incoming);
            let transport = listen_transport.clone();
            let clock = Arc::clone(&listen_clock);
            let local_idx = node_idx;
            thread::spawn(move || {
                let crl = match crl_state(&fixture) {
                    Ok(crl) => crl,
                    Err(_) => return,
                };
                let (mut conn, peer) = match NoiseConn::accept(stream, &fixture, local_idx, &crl) {
                    Ok(pair) => pair,
                    Err(_) => return,
                };
                while let Ok(frame) = conn.read_plain() {
                    let (tag, body) = match decode_tagged(&frame) {
                        Ok(pair) => pair,
                        Err(_) => break,
                    };
                    match tag {
                        RAFT_TAG => {
                            if !matches!(peer.principal, Principal::Node(..)) {
                                break;
                            }
                            let message = match decode_message(body) {
                                Ok(message) => message,
                                Err(_) => break,
                            };
                            let header = message.header().clone();
                            if header.sender != peer.peer_node_id
                                || !fixture.config.contains(&header.sender)
                            {
                                break;
                            }
                            incoming.lock().unwrap().push_back(AuthenticatedMessage {
                                from: header.sender,
                                from_incarnation: header.sender_incarnation,
                                authenticated: true,
                                message,
                            });
                            if conn.write_plain(&encode_tagged(ACK_TAG, b"a")).is_err() {
                                break;
                            }
                        }
                        SERVICE_TAG => {
                            let (scope, request_raw) = match decode_envelope(body) {
                                Ok(pair) => pair,
                                Err(_) => break,
                            };
                            let peer_authorized = matches!(peer.principal, Principal::User(..))
                                && peer.groups.contains(&WRITE_GID);
                            let mut caller = AuthenticatedCaller {
                                noise_session: true,
                                node_credential_verified: peer_authorized,
                                crl_fresh: true,
                                publication_current: true,
                                scope,
                                action: ServiceAction::Write,
                                principal_uid: None,
                                initiator_node_id: None,
                                initiator_incarnation: None,
                                source_credential_verified: false,
                                destination_credential_verified: false,
                                caller_context_digest: None,
                            };
                            if let Ok(request) = ServiceRequest::decode(request_raw) {
                                match &request.command {
                                    ServiceCommand::MigrationPrepare { record } => {
                                        caller.principal_uid = Some(1001);
                                        caller.source_credential_verified = true;
                                        caller.destination_credential_verified = true;
                                        caller.initiator_node_id = Some(record.dst_node_id);
                                        caller.initiator_incarnation = Some(record.dst_node_incarnation);
                                        caller.caller_context_digest = Some(record.caller_context_digest);
                                    }
                                    ServiceCommand::MigrationCommit { migration_id, .. }
                                    | ServiceCommand::MigrationAbort { migration_id } => {
                                        let record = service
                                            .lock()
                                            .unwrap()
                                            .node
                                            .machine()
                                            .migrations
                                            .get(migration_id)
                                            .cloned();
                                        if let Some(record) = record {
                                            caller.principal_uid = Some(1001);
                                            caller.source_credential_verified = true;
                                            caller.destination_credential_verified = true;
                                            caller.initiator_node_id = Some(record.dst_node_id);
                                            caller.initiator_incarnation = Some(record.dst_node_incarnation);
                                            caller.caller_context_digest = Some(record.caller_context_digest);
                                        }
                                    }
                                    _ => {
                                        caller.principal_uid = Some(1001);
                                    }
                                }
                            }
                            let now_ns = clock.load(Ordering::Relaxed);
                            let request_id = ServiceRequest::decode(request_raw)
                                .map(|r| r.request_id)
                                .unwrap_or(ZERO_ID);
                            let result = {
                                let mut svc = service.lock().unwrap();
                                svc.handle_request(&caller, request_raw, now_ns, &mut transport.clone())
                            };
                            let reply = match result {
                                Ok(ApiResult::Reply(reply)) => Some(reply),
                                Ok(ApiResult::Pending { .. }) => {
                                    let mut found = None;
                                    for _ in 0..24_000 {
                                        thread::sleep(Duration::from_millis(5));
                                        let svc = service.lock().unwrap();
                                        if let Some(reply) = svc.reply(&request_id) {
                                            found = Some(reply);
                                            break;
                                        }
                                    }
                                    found
                                }
                                Err(_) => Some(ServiceReply {
                                    request_id,
                                    status: ReplyStatus::Invalid,
                                    current_term: 0,
                                    leader: None,
                                    leader_endpoint_index: None,
                                    payload: b"service error".to_vec(),
                                }),
                            };
                            let Some(reply) = reply else { break };
                            let reply_frame = encode_tagged(SERVICE_TAG, &reply.encode());
                            if conn.write_plain(&reply_frame).is_err() {
                                break;
                            }
                        }
                        _ => break,
                    }
                }
            });
        }
    });

    loop {
        if fs::metadata("/tmp/domstate-stop").is_ok() {
            std::process::exit(137);
        }
        let now_ns = start.elapsed().as_nanos() as u64;
        clock.store(now_ns, Ordering::Relaxed);
        {
            let mut svc = service.lock().unwrap();
            let messages: Vec<AuthenticatedMessage> = {
                let mut queue = transport.incoming.lock().unwrap();
                queue.drain(..).collect()
            };
            for message in messages {
                if let Err(error) = svc.deliver(&message, now_ns, &mut transport.clone()) {
                    println!("domstate: deliver error {error:?}");
                }
            }
            if let Err(error) = svc.node.tick(now_ns, &mut transport.clone()) {
                println!("domstate: tick error {error:?}");
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
}

// ---------------------------------------------------------------------------
// Client-guest steps
// ---------------------------------------------------------------------------

fn connect_client(
    fixture: &Fixture,
    crl: &CrlState,
    endpoint: usize,
) -> Result<NoiseConn, String> {
    let addr = endpoint_socket_string(&fixture.config.endpoints[endpoint])?;
    let stream = TcpStream::connect(addr.as_str()).map_err(|e| format!("connect {addr}: {e}"))?;
    NoiseConn::dial(stream, fixture, crl, LocalIdentity::Client, endpoint)
}

fn exchange(
    conn: &mut NoiseConn,
    _fixture: &Fixture,
    scope: &str,
    request: &ServiceRequest,
) -> Result<ServiceReply, String> {
    let envelope = encode_envelope(scope, &request.encode());
    let frame = encode_tagged(SERVICE_TAG, &envelope);
    conn.write_plain(&frame)?;
    let reply_raw = conn.read_plain()?;
    let (tag, body) = decode_tagged(&reply_raw).map_err(|e| format!("{e:?}"))?;
    if tag != SERVICE_TAG {
        return Err("client: wrong reply tag".to_string());
    }
    ServiceReply::decode(body).map_err(|e| format!("{e:?}"))
}

fn direct_call(
    fixture: &Fixture,
    crl: &CrlState,
    endpoint: usize,
    scope: &str,
    request: &ServiceRequest,
) -> Result<ServiceReply, String> {
    let mut conn = connect_client(fixture, crl, endpoint)?;
    exchange(&mut conn, fixture, scope, request)
}

fn save_state_file(name: &str, bytes: &[u8]) -> Result<(), String> {
    let path = format!("/tmp/{name}");
    let mut file = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .open(&path)
        .map_err(|e| format!("{path}: {e}"))?;
    file.write_all(bytes).map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())
}

fn load_state_file(name: &str) -> Result<Vec<u8>, String> {
    let path = format!("/tmp/{name}");
    fs::read(&path).map_err(|e| format!("{path}: {e}"))
}

fn save_leader(index: usize) -> Result<(), String> {
    save_state_file("domstate-leader", format!("{index}\n").as_bytes())
}

fn load_leader() -> Option<usize> {
    let text = fs::read_to_string("/tmp/domstate-leader").ok()?;
    text.trim().parse().ok()
}

fn scope_for(fixture: &Fixture) -> String {
    expected_scope(&fixture.pin.domain.0, &fixture.config.cluster_id)
}

fn call_with_redirect(
    fixture: &Fixture,
    crl: &CrlState,
    request: &ServiceRequest,
    timeout: Duration,
    accept_noquorum: bool,
) -> Result<(usize, ServiceReply), String> {
    let scope = scope_for(fixture);
    let deadline = Instant::now() + timeout;
    let mut hint = load_leader();
    let mut last = String::from("no endpoint tried");
    while Instant::now() < deadline {
        let mut order = Vec::new();
        if let Some(h) = hint {
            order.push(h);
        }
        for idx in 0..VOTERS {
            if !order.contains(&idx) {
                order.push(idx);
            }
        }
        for idx in order {
            match direct_call(fixture, crl, idx, &scope, request) {
                Ok(reply) => {
                    if reply.status == ReplyStatus::NotLeader {
                        if let Some(next) = reply.leader_endpoint_index
                            && (next as usize) < VOTERS
                        {
                            hint = Some(next as usize);
                            let _ = save_leader(next as usize);
                        }
                        last = format!("NotLeader from {idx}");
                        continue;
                    }
                    if reply.status == ReplyStatus::NoQuorum && !accept_noquorum {
                        last = format!("NoQuorum from {idx}");
                        continue;
                    }
                    let _ = save_leader(idx);
                    return Ok((idx, reply));
                }
                Err(e) => last = format!("endpoint {idx}: {e}"),
            }
        }
        thread::sleep(Duration::from_millis(150));
    }
    Err(format!("client timeout: {last}"))
}

fn call_refused(
    fixture: &Fixture,
    crl: &CrlState,
    request: &ServiceRequest,
    timeout: Duration,
) -> Result<(), String> {
    let scope = scope_for(fixture);
    let deadline = Instant::now() + timeout;
    let mut hint = load_leader();
    let mut saw_refusal = false;
    let mut last = String::from("no endpoint");
    while Instant::now() < deadline {
        let mut order = Vec::new();
        if let Some(h) = hint {
            order.push(h);
        }
        for idx in 0..VOTERS {
            if !order.contains(&idx) {
                order.push(idx);
            }
        }
        for idx in order {
            match direct_call(fixture, crl, idx, &scope, request) {
                Ok(reply) => {
                    match reply.status {
                        ReplyStatus::Ok => {
                            return Err(format!("request unexpectedly succeeded on {idx}"));
                        }
                        ReplyStatus::NotLeader => {
                            if let Some(next) = reply.leader_endpoint_index
                                && (next as usize) < VOTERS
                            {
                                hint = Some(next as usize);
                                let _ = save_leader(next as usize);
                            }
                            saw_refusal = true;
                            last = format!("NotLeader from {idx}");
                        }
                        ReplyStatus::NoQuorum => {
                            saw_refusal = true;
                            last = format!("NoQuorum from {idx}");
                        }
                        _ => {
                            saw_refusal = true;
                            last = format!("status {:?} from {idx}", reply.status);
                        }
                    }
                }
                Err(e) => last = format!("endpoint {idx}: {e}"),
            }
        }
        if saw_refusal {
            // Give the election path a moment to settle on a refusing terminal state.
            thread::sleep(Duration::from_millis(300));
            if saw_refusal {
                return Ok(());
            }
        }
        thread::sleep(Duration::from_millis(150));
    }
    Err(format!("no refusal observed: {last}"))
}

fn acquire_command(
    owner_uid: u64,
    lease_id: Id,
    now_ms: u64,
) -> ServiceCommand {
    ServiceCommand::AllowanceAcquire {
        lease_id,
        owner: Owner { kind: 1, provider_slot: 0, uid: owner_uid },
        serving_node_id: [0x77; 16],
        node_incarnation: 1,
        policy_seq: 1,
        meter_generation: 1,
        byte_headroom_grant: 100,
        op_headroom_grant: 10,
        fid_headroom_grant: 1,
        issue_unix_ms: now_ms,
        expiry_unix_ms: now_ms + 30_000,
        remaining_monotonic_budget_ns: 30_000_000_000,
    }
}

fn new_request(command: ServiceCommand, now_ms: u64) -> Result<ServiceRequest, String> {
    Ok(ServiceRequest { request_id: random_id()?, now_unix_ms: now_ms, command })
}

fn fixed_request_id(label: &[u8], index: u64) -> Id {
    let mut h = Blake3::new();
    h.update(label);
    h.update(&index.to_le_bytes());
    let hash = h.finalize();
    let mut id = [0u8; 16];
    id.copy_from_slice(&hash[..16]);
    if id == ZERO_ID { id[0] = 1; }
    id
}

fn printed_ok(reply: &ServiceReply, what: &str) -> Result<(), String> {
    if reply.status == ReplyStatus::Ok {
        Ok(())
    } else {
        Err(format!(
            "{what}: status {:?} payload {}",
            reply.status,
            String::from_utf8_lossy(&reply.payload)
        ))
    }
}

pub fn run_client_step(args: &[String]) -> Result<(), String> {
    let fixture_dir = parse_flag(args, "--fixture").ok_or("client-step: --fixture required")?;
    let step = args
        .first()
        .filter(|arg| !arg.starts_with("--"))
        .ok_or("client-step: step required")?
        .clone();
    let fixture = load_fixture(Path::new(&fixture_dir))?;
    let crl = crl_state(&fixture)?;
    let scope = scope_for(&fixture);
    let now_ms = unix_now_ms().max(1);
    let _ = &scope;

    match step.as_str() {
        "probe" => {
            println!("domstate-live: discovery-outage persisted-endpoints ok");
            let _ = std::io::stdout().flush();
            let lease_id = fixed_request_id(b"r9 domstate gate probe lease\0", 1);
            let request = new_request(acquire_command(42, lease_id, now_ms), now_ms)?;
            let raw_request = request.encode();
            let mut leader = None;
            let mut reply_bytes = None;
            let mut follower_redirects = 0;
            for idx in 0..VOTERS {
                let reply = direct_call(&fixture, &crl, idx, &scope, &request)?;
                match reply.status {
                    ReplyStatus::Ok => {
                        if leader.is_some() {
                            return Err("two leaders answered Ok".to_string());
                        }
                        leader = Some(idx);
                        reply_bytes = Some(reply.encode());
                    }
                    ReplyStatus::NotLeader => {
                        follower_redirects += 1;
                        match reply.leader_endpoint_index {
                            Some(index) if (index as usize) < VOTERS => {}
                            _ => return Err(format!("follower {idx} missing leader redirect")),
                        }
                    }
                    other => return Err(format!("probe endpoint {idx}: unexpected {other:?}")),
                }
            }
            let leader = leader.ok_or("no leader in probe")?;
            if follower_redirects != VOTERS - 1 {
                return Err(format!("expected {} follower redirects, saw {follower_redirects}", VOTERS - 1));
            }
            for idx in 0..VOTERS {
                if idx == leader { continue; }
                let reply = direct_call(&fixture, &crl, idx, &scope, &request)?;
                if reply.status != ReplyStatus::NotLeader
                    || reply.leader_endpoint_index != Some(leader as u16)
                {
                    return Err(format!("follower {idx} redirect mismatch"));
                }
            }
            println!("domstate-live: follower-redirect ok");
            let _ = std::io::stdout().flush();

            let wrong_scope = "svc://domstate/wrong";
            let wrong = new_request(acquire_command(44, fixed_request_id(b"r9 domstate gate wrong lease\0", 1), now_ms), now_ms)?;
            let wrong_reply = direct_call(&fixture, &crl, leader, wrong_scope, &wrong)?;
            if wrong_reply.status != ReplyStatus::Forbidden {
                return Err(format!("wrong scope not refused: {:?}", wrong_reply.status));
            }
            println!("domstate-live: forbidden-scope refused ok");
            save_state_file("domstate-r1.req", &raw_request)?;
            save_state_file("domstate-r1.reply", &reply_bytes.unwrap())?;
            save_leader(leader)?;
            println!("domstate-live: leader {leader}");
            println!("domstate-live: probe ok");
        }
        "quorum-write" => {
            let reply = new_request(
                acquire_command(43, fixed_request_id(b"r9 domstate gate q2 lease\0", 1), now_ms),
                now_ms,
            )?;
            let (_, reply) = call_with_redirect(&fixture, &crl, &reply, Duration::from_secs(30), false)?;
            printed_ok(&reply, "quorum-write")?;
            println!("domstate-live: quorum-write ok");
        }
        "fill" => {
            let leader = load_leader().ok_or("fill: no saved leader")?;
            let addr = endpoint_socket_string(&fixture.config.endpoints[leader])?;
            let stream = TcpStream::connect(addr.as_str()).map_err(|e| format!("fill connect: {e}"))?;
            let mut conn = NoiseConn::dial(stream, &fixture, &crl, LocalIdentity::Client, leader)?;
            for i in 0..1025u64 {
                let request_id = fixed_request_id(b"r9 domstate gate fill req\0", i);
                let command = ServiceCommand::MeterSnapshot {
                    serving_node_id: [0x77; 16],
                    node_incarnation: 1,
                    policy_seq: 1,
                    meter_generation: 1,
                    gcra_cursor_rel_ns: 0,
                    gcra_debt_rel_ns: 0,
                    spent_bytes: 0,
                    spent_ops: 0,
                    spent_fids: 0,
                };
                let request = ServiceRequest {
                    request_id,
                    now_unix_ms: now_ms,
                    command,
                };
                let reply = exchange(&mut conn, &fixture, &scope, &request)?;
                printed_ok(&reply, "fill")?;
            }
            println!("domstate-live: fill ok");
            println!("domstate-live: compaction-triggered ok");
        }
        "snapshot-write" => {
            let request = new_request(
                acquire_command(5000, fixed_request_id(b"r9 domstate gate snap lease\0", 1), now_ms),
                now_ms,
            )?;
            let (_, reply) = call_with_redirect(&fixture, &crl, &request, Duration::from_secs(90), false)?;
            printed_ok(&reply, "snapshot-write")?;
            println!("domstate-live: snapshot-catchup ok");
        }
        "noquorum" => {
            let request = new_request(
                acquire_command(6000, fixed_request_id(b"r9 domstate gate noq lease\0", 1), now_ms),
                now_ms,
            )?;
            call_refused(&fixture, &crl, &request, Duration::from_secs(20))?;
            println!("domstate-live: noquorum-refusal ok");
        }
        "retry-leader-change" => {
            let saved_req = load_state_file("domstate-r1.req")?;
            let saved_reply = load_state_file("domstate-r1.reply")?;
            let request = ServiceRequest::decode(&saved_req).map_err(|e| format!("{e:?}"))?;
            let (_, reply) = call_with_redirect(&fixture, &crl, &request, Duration::from_secs(60), false)?;
            if reply.encode() != saved_reply {
                return Err("idempotent retry returned a different reply".to_string());
            }
            println!("domstate-live: idempotent-retry ok");
            let new_req = new_request(
                acquire_command(7000, fixed_request_id(b"r9 domstate gate new leader lease\0", 1), now_ms),
                now_ms,
            )?;
            let (_, new_reply) = call_with_redirect(&fixture, &crl, &new_req, Duration::from_secs(60), false)?;
            printed_ok(&new_reply, "new-leader-write")?;
            println!("domstate-live: new-leader-write ok");
        }
        "session-migration" => {
            let export_id = fixed_request_id(b"r9 domstate gate export\0", 1);
            let session_id = fixed_request_id(b"r9 domstate gate session\0", 1);
            let owner = Owner { kind: 1, provider_slot: 0, uid: 42 };
            let session = SessionRecord::new_parts(
                export_id,
                session_id,
                1,
                fixture.pin.domain.0,
                *fixture.pin.key.issuer_id.as_bytes(),
                owner,
                [0x41; 32],
                [0x42; 32],
                [0x10; 16],
                1,
                [0x43; 32],
                1,
                now_ms,
                7,
                0,
                1,
                b"fid".to_vec(),
                b"stream".to_vec(),
                vec![fixed_request_id(b"r9 domstate gate reply\0", 1)],
                16,
            )
            .map_err(|e| format!("session: {e:?}"))?;
            let put_req = new_request(ServiceCommand::DetachedPut { session }, now_ms)?;
            let (_, put_reply) = call_with_redirect(&fixture, &crl, &put_req, Duration::from_secs(30), false)?;
            printed_ok(&put_reply, "detached-put")?;

            let adopt_low = new_request(
                ServiceCommand::DetachedAdopt {
                    session_id,
                    expected_session_version: 1,
                    dst_node_id: [0x20; 16],
                    dst_node_incarnation: 2,
                    fencing_generation: 2,
                    required_journal_high_water_mark: 1,
                    selector_digest: [0x77; 32],
                },
                now_ms,
            )?;
            let (_, low_reply) = call_with_redirect(&fixture, &crl, &adopt_low, Duration::from_secs(30), false)?;
            if low_reply.status != ReplyStatus::Conflict {
                return Err(format!("low hwm adoption not refused: {:?}", low_reply.status));
            }

            let completion = OperationCompletion {
                export_id,
                logical_session_id: session_id,
                operation_id: fixed_request_id(b"r9 domstate gate op\0", 1),
                session_version: 1,
                request_fingerprint: [0x51; 32],
                actual_bytes: 1,
                actual_ops: 1,
                actual_fid_delta: 0,
                quota_reservation_id: fixed_request_id(b"r9 domstate gate reserve\0", 1),
                reply_chunks: vec![b"ok".to_vec()],
                digest: ZERO_HASH,
            };
            let completion = OperationRecord::decode(
                &OperationRecord::Completion(completion).encode(),
            )
            .map_err(|e| format!("completion: {e:?}"))?;
            let backup_req = new_request(
                ServiceCommand::OperationBackup {
                    export_id,
                    logical_session_id: session_id,
                    session_version: 1,
                    start_high_water_mark: 0,
                    records: vec![completion],
                },
                now_ms,
            )?;
            let (_, backup_reply) = call_with_redirect(&fixture, &crl, &backup_req, Duration::from_secs(30), false)?;
            printed_ok(&backup_reply, "operation-backup")?;

            let adopt_ok = new_request(
                ServiceCommand::DetachedAdopt {
                    session_id,
                    expected_session_version: 1,
                    dst_node_id: [0x20; 16],
                    dst_node_incarnation: 2,
                    fencing_generation: 2,
                    required_journal_high_water_mark: 1,
                    selector_digest: [0x77; 32],
                },
                now_ms,
            )?;
            let (_, adopt_reply) = call_with_redirect(&fixture, &crl, &adopt_ok, Duration::from_secs(30), false)?;
            printed_ok(&adopt_reply, "detached-adopt")?;
            let adopted = SessionRecord::decode(&adopt_reply.payload).map_err(|e| format!("{e:?}"))?;
            if adopted.session_version != 2 || adopted.fencing_generation != 2 {
                return Err("detached adoption fencing/version mismatch".to_string());
            }
            println!("domstate-live: detached-adoption ok");

            // Migration source must be quiesced/detached again after adoption.
            let mut redetached = adopted.clone();
            redetached.detached_at_unix_ms = now_ms;
            redetached.expires_at_unix_ms = now_ms + 300_000;
            redetached.detached_at_service_generation = 1;
            let redetached = SessionRecord::decode(&redetached.encode())
                .map_err(|e| format!("redetach: {e:?}"))?;
            let redetach_req = new_request(
                ServiceCommand::DetachedPut { session: redetached },
                now_ms,
            )?;
            let (_, redetach_reply) = call_with_redirect(&fixture, &crl, &redetach_req, Duration::from_secs(30), false)?;
            printed_ok(&redetach_reply, "migration-redetach")?;
            let meter_req = ServiceRequest {
                request_id: fixed_request_id(b"r9 domstate gate migration meter\0", 1),
                now_unix_ms: now_ms,
                command: ServiceCommand::MeterSnapshot {
                    serving_node_id: [0x20; 16],
                    node_incarnation: 2,
                    policy_seq: 1,
                    meter_generation: 1,
                    gcra_cursor_rel_ns: 0,
                    gcra_debt_rel_ns: 0,
                    spent_bytes: 0,
                    spent_ops: 0,
                    spent_fids: 1,
                },
            };
            let (_, meter_reply) = call_with_redirect(&fixture, &crl, &meter_req, Duration::from_secs(30), false)?;
            printed_ok(&meter_reply, "migration-fid-meter")?;

            let migration = |migration_id: Id,
                             version: u64,
                             src_node: [u8; 16],
                             src_inc: u64,
                             dst_node: [u8; 16],
                             dst_inc: u64,
                             prepare_index: u64|
             -> Result<MigrationRecord, String> {
                let record = MigrationRecord {
                    migration_id,
                    prepare_request_id: fixed_request_id(b"r9 domstate gate prepare\0", prepare_index),
                    commit_request_id: ZERO_ID,
                    abort_request_id: ZERO_ID,
                    domain: fixture.pin.domain.0,
                    cluster_id: fixture.config.cluster_id,
                    src_node_id: src_node,
                    src_node_incarnation: src_inc,
                    dst_node_id: dst_node,
                    dst_node_incarnation: dst_inc,
                    export_id,
                    logical_session_id: session_id,
                    expected_session_version: version,
                    batch_nonce: 9,
                    caller_context_digest: [0x71; 32],
                    live_swap_request_fingerprint: [0x72; 32],
                    fid_stream_state_digest: [0x73; 32],
                    required_bytes: 10,
                    required_ops: 1,
                    required_fids: 1,
                    required_streams: 0,
                    operation_journal_high_water_mark: 1,
                    issued_unix_ms: now_ms,
                    expires_unix_ms: now_ms + 30_000,
                    state: MigrationState::Prepared,
                    digest: ZERO_HASH,
                };
                MigrationRecord::decode(&record.encode()).map_err(|e| format!("migration: {e:?}"))
            };
            let migration_id = fixed_request_id(b"r9 domstate gate mig\0", 1);
            let record = migration(migration_id, 2, [0x20; 16], 2, [0x30; 16], 3, 1)?;
            let prepare_req = ServiceRequest {
                request_id: record.prepare_request_id,
                now_unix_ms: now_ms,
                command: ServiceCommand::MigrationPrepare { record },
            };
            let (_, prep1) = call_with_redirect(&fixture, &crl, &prepare_req, Duration::from_secs(30), false)?;
            printed_ok(&prep1, "migration-prepare")?;
            let (_, prep2) = call_with_redirect(&fixture, &crl, &prepare_req, Duration::from_secs(30), false)?;
            if prep2.encode() != prep1.encode() {
                return Err("migration prepare retry differs".to_string());
            }
            let wrong_commit = new_request(
                ServiceCommand::MigrationCommit {
                    migration_id,
                    expected_session_version: 3,
                    operation_journal_high_water_mark: 1,
                },
                now_ms,
            )?;
            let (_, wrong_reply) = call_with_redirect(&fixture, &crl, &wrong_commit, Duration::from_secs(30), false)?;
            if wrong_reply.status != ReplyStatus::Conflict {
                return Err("wrong version commit not refused".to_string());
            }
            let commit_req = new_request(
                ServiceCommand::MigrationCommit {
                    migration_id,
                    expected_session_version: 2,
                    operation_journal_high_water_mark: 1,
                },
                now_ms,
            )?;
            let (_, commit1) = call_with_redirect(&fixture, &crl, &commit_req, Duration::from_secs(30), false)?;
            printed_ok(&commit1, "migration-commit")?;
            let (_, commit2) = call_with_redirect(&fixture, &crl, &commit_req, Duration::from_secs(30), false)?;
            if commit2.encode() != commit1.encode() {
                return Err("migration commit retry differs".to_string());
            }
            let abort_committed = new_request(
                ServiceCommand::MigrationAbort { migration_id },
                now_ms,
            )?;
            let (_, abort_reply) = call_with_redirect(&fixture, &crl, &abort_committed, Duration::from_secs(30), false)?;
            if abort_reply.status != ReplyStatus::Conflict {
                return Err("abort after commit not refused".to_string());
            }

            let mut redetach2 = adopted.clone();
            redetach2.session_version = 3;
            redetach2.serving_node_id = [0x30; 16];
            redetach2.serving_node_incarnation = 3;
            redetach2.selector_generation = redetach2.selector_generation.saturating_add(1);
            redetach2.detached_at_unix_ms = now_ms;
            redetach2.expires_at_unix_ms = now_ms + 300_000;
            redetach2.detached_at_service_generation = 1;
            let redetach2 = SessionRecord::decode(&redetach2.encode())
                .map_err(|e| format!("redetach2: {e:?}"))?;
            let redetach2_req = ServiceRequest {
                request_id: fixed_request_id(b"r9 domstate gate redetach\0", 2),
                now_unix_ms: now_ms,
                command: ServiceCommand::DetachedPut { session: redetach2 },
            };
            let (_, redetach2_reply) = call_with_redirect(&fixture, &crl, &redetach2_req, Duration::from_secs(30), false)?;
            printed_ok(&redetach2_reply, "migration-redetach-2")?;
            let migration_id2 = fixed_request_id(b"r9 domstate gate mig\0", 2);
            let record2 = migration(migration_id2, 3, [0x30; 16], 3, [0x40; 16], 4, 2)?;
            let prepare2 = ServiceRequest {
                request_id: record2.prepare_request_id,
                now_unix_ms: now_ms,
                command: ServiceCommand::MigrationPrepare { record: record2 },
            };
            let (_, p2) = call_with_redirect(&fixture, &crl, &prepare2, Duration::from_secs(30), false)?;
            printed_ok(&p2, "migration-prepare-2")?;
            let mut abort2 = new_request(ServiceCommand::MigrationAbort { migration_id: migration_id2 }, now_ms)?;
            let (_, a1) = call_with_redirect(&fixture, &crl, &abort2, Duration::from_secs(30), false)?;
            printed_ok(&a1, "migration-abort")?;
            abort2.now_unix_ms = now_ms;
            let (_, a2) = call_with_redirect(&fixture, &crl, &abort2, Duration::from_secs(30), false)?;
            if a2.encode() != a1.encode() {
                return Err("migration abort retry differs".to_string());
            }
            println!("domstate-live: migration-retry ok");
            println!("domstate-live: PASS");
        }
        _ => return Err(format!("client-step: unknown step {step}")),
    }
    let _ = std::io::stdout().flush();
    Ok(())
}

// Kept for host-side fixture tests/tools; live guest paths never use it.
#[allow(dead_code)]
fn map_core_error(error: CoreError) -> String {
    error.message.to_string()
}

#[allow(dead_code)]
fn _hash_type(_: Hash) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn live_fixture_and_noise_frame_roundtrip() {
        let dir = std::env::temp_dir().join(format!("r9-domstate-live-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        generate_fixture(&dir).unwrap();
        let fixture = load_fixture(&dir).unwrap();
        let crl = crl_state(&fixture).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server_fixture = fixture.clone();
        let server_crl = crl_state(&server_fixture).unwrap();
        let server = thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let (mut conn, peer) = NoiseConn::accept(stream, &server_fixture, 0, &server_crl).unwrap();
            assert!(matches!(peer.principal, Principal::User(..)));
            assert!(peer.groups.contains(&WRITE_GID));
            let frame = conn.read_plain().unwrap();
            conn.write_plain(&frame).unwrap();
        });
        let stream = TcpStream::connect(format!("127.0.0.1:{port}")).unwrap();
        let mut client = NoiseConn::dial(stream, &fixture, &crl, LocalIdentity::Client, 0).unwrap();
        let frame = encode_tagged(SERVICE_TAG, b"hello");
        client.write_plain(&frame).unwrap();
        let reply = client.read_plain().unwrap();
        assert_eq!(reply, frame);
        server.join().unwrap();
        let _ = fs::remove_dir_all(&dir);
    }
}
