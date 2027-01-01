#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, CrlState,
    Domain, IssuerId, KeyId, ParsedCredential, RootPin, Serial, Subject, Uid, VerifiedCrl,
};
use crypto::key::{DalekEd25519, Dh25519, Ed25519Signer, Key, X25519};
use crypto::mac::{node_id_from_pubkey, Blake3};
use crypto::noise_ik as noise;
use crypto::session;
use ds::idset64::IdSet64;
use port::domain_quota::{AllowanceRequest, DomainQuotaClient};
use port::quota_runtime::{QuotaGrant, QuotaRuntime};
use port::quota_transport::{
    DomstateEndpoint, DomstateFixture, DomstateTransport, QuotaLink, QuotaLinkFactory,
};
use r9_domstate::client::{MemoryCheckpointStore, ServiceTransport};
use r9_domstate::record::{
    Id, LeaseRecord, LeaseState, Owner, ReplyStatus, ServiceCommand, ServiceReply, ServiceRequest,
    ZERO_ID,
};

const FRAME_LABEL: &[u8] = b"r9 domstate live frame\0";
const SESSION_LABEL: &[u8] = b"r9 domstate live noise\0";
const DOMAIN: &str = "domstate.test";
const CLUSTER: Id = [0x77; 16];

fn hexstr(bytes: &[u8]) -> String {
    let mut s = String::new();
    for b in bytes {
        s.push_str(&format!("{b:02x}"));
    }
    s
}

fn signed_cred(
    pin: &RootPin,
    seed: &[u8; 32],
    serial: u64,
    secret: &[u8; 32],
    subject: Subject,
    groups: &IdSet64,
) -> Vec<u8> {
    let fields = CertificateFields {
        reference: CertificateRef {
            domain: pin.domain,
            issuer_id: pin.key.issuer_id,
            serial: Serial::new(serial).unwrap(),
        },
        issuer_kid: pin.key.kid,
        valid_from: 1,
        expires: 60_000,
        static_x25519_pub: X25519.pubkey_from_secret(secret),
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[0x44; 32]),
        subject,
    };
    let leaf = BundledCertificate::sign(fields, groups, seed).unwrap();
    ParsedCredential::new(leaf, None).unwrap().to_bytes().unwrap()
}

struct Fixture {
    pin: RootPin,
    root_seed: [u8; 32],
    psk: [u8; 32],
    node_secrets: [[u8; 32]; 3],
    node_creds: [Vec<u8>; 3],
    node_pubs: [[u8; 32]; 3],
    serving_secrets: [[u8; 32]; 2],
    files: BTreeMap<String, Vec<u8>>,
    domain: Id,
    published_unix: u64,
}

fn make_fixture() -> Fixture {
    let root_seed = [0x11; 32];
    let domain = Domain::from_name(DOMAIN);
    let pin = RootPin {
        domain,
        key: AuthorityKey {
            issuer_id: IssuerId::new([0x22; 16]).unwrap(),
            kid: KeyId::new(1).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(&root_seed),
        },
    };
    let mut secrets = [[0u8; 32]; 3];
    let mut creds: [Vec<u8>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut pubs = [[0u8; 32]; 3];
    for i in 0..3 {
        secrets[i] = [0x20 + i as u8; 32];
        pubs[i] = X25519.pubkey_from_secret(&secrets[i]);
        creds[i] = signed_cred(
            &pin,
            &root_seed,
            i as u64 + 1,
            &secrets[i],
            Subject::Node,
            &IdSet64::new(),
        );
    }
    let mut order: Vec<usize> = (0..3).collect();
    order.sort_by_key(|&i| node_id_from_pubkey(&pubs[i]));
    let mut node_secrets = [[0u8; 32]; 3];
    let mut node_creds: [Vec<u8>; 3] = [Vec::new(), Vec::new(), Vec::new()];
    let mut node_pubs = [[0u8; 32]; 3];
    for (slot, &orig) in order.iter().enumerate() {
        node_secrets[slot] = secrets[orig];
        node_creds[slot] = creds[orig].clone();
        node_pubs[slot] = pubs[orig];
    }
    let mut tbs = [0u8; 180];
    tbs[..8].copy_from_slice(b"R9DSMBR\0");
    tbs[8..10].copy_from_slice(&1u16.to_le_bytes());
    tbs[12..20].copy_from_slice(&1u64.to_le_bytes());
    tbs[20..36].copy_from_slice(&pin.domain.0);
    tbs[36..52].copy_from_slice(&CLUSTER);
    tbs[52..68].copy_from_slice(pin.key.issuer_id.as_bytes());
    tbs[68..70].copy_from_slice(&3u16.to_le_bytes());
    for slot in 0..3 {
        let id = node_id_from_pubkey(&node_pubs[slot]);
        tbs[72 + slot * 16..88 + slot * 16].copy_from_slice(&id);
        let off = 120 + slot * 20;
        tbs[off] = 4;
        tbs[off + 2..off + 4].copy_from_slice(&17020u16.to_le_bytes());
        tbs[off + 4..off + 14].copy_from_slice(&[0u8; 10]);
        tbs[off + 14..off + 16].copy_from_slice(&[0xff, 0xff]);
        tbs[off + 16..off + 20].copy_from_slice(&[169, 254, 9, 11 + slot as u8]);
    }
    let mut h = Blake3::new();
    h.update(b"r9 domstate config\0");
    h.update(&tbs);
    let digest = h.finalize();
    let signature = DalekEd25519.sign(&root_seed, b"r9 domstate membership\0", &tbs);
    let mut membership = Vec::with_capacity(276);
    membership.extend_from_slice(&tbs);
    membership.extend_from_slice(&digest);
    membership.extend_from_slice(&signature);
    let psk = [0x55; 32];
    let published_unix = 1_800_000_000u64;
    let crl = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 1 }
        .sign(&pin, &IdSet64::new(), &[], &root_seed)
        .unwrap();
    let mut groups = IdSet64::new();
    let _ = groups.insert(900);
    let serving_secrets = [[0x31; 32], [0x32; 32]];
    let mut serving_creds: [Vec<u8>; 2] = [Vec::new(), Vec::new()];
    for slot in 0..2 {
        serving_creds[slot] = signed_cred(
            &pin,
            &root_seed,
            101 + slot as u64,
            &serving_secrets[slot],
            Subject::User(Uid::new(1001 + slot as u64).unwrap()),
            &groups,
        );
    }
    let mut files = BTreeMap::new();
    let mut pin_bytes = Vec::new();
    pin_bytes.extend_from_slice(&pin.domain.0);
    pin_bytes.extend_from_slice(pin.key.issuer_id.as_bytes());
    pin_bytes.extend_from_slice(&pin.key.kid.get().to_le_bytes());
    pin_bytes.extend_from_slice(&pin.key.ed25519_pub);
    files.insert("pin.bin".to_string(), pin_bytes);
    files.insert("membership.bin".to_string(), membership);
    files.insert("crl.bin".to_string(), crl);
    files.insert("published_unix.txt".to_string(), format!("{published_unix}\n").into_bytes());
    files.insert("psk.hex".to_string(), hexstr(&psk).into_bytes());
    for slot in 0..2 {
        files.insert(format!("serving{slot}.key"), hexstr(&serving_secrets[slot]).into_bytes());
        files.insert(format!("serving{slot}.cred"), serving_creds[slot].clone());
    }
    for slot in 0..3 {
        files.insert(format!("node{slot}.pub"), hexstr(&node_pubs[slot]).into_bytes());
    }
    Fixture {
        pin,
        root_seed,
        psk,
        node_secrets,
        node_creds,
        node_pubs,
        serving_secrets,
        files,
        domain: pin.domain.0,
        published_unix,
    }
}

fn write_raw(stream: &mut TcpStream, bytes: &[u8]) -> Result<(), String> {
    let len = u32::try_from(bytes.len()).map_err(|_| "large".to_string())?;
    stream.write_all(&len.to_le_bytes()).map_err(|e| e.to_string())?;
    stream.write_all(bytes).map_err(|e| e.to_string())
}

fn read_raw(stream: &mut TcpStream, max: usize) -> Result<Vec<u8>, String> {
    let mut len = [0u8; 4];
    stream.read_exact(&mut len).map_err(|e| e.to_string())?;
    let len = u32::from_le_bytes(len) as usize;
    if len == 0 || len > max {
        return Err("length".to_string());
    }
    let mut out = vec![0u8; len];
    stream.read_exact(&mut out).map_err(|e| e.to_string())?;
    Ok(out)
}

struct ServerConn {
    stream: TcpStream,
    tx: session::DirectionKeys,
    rx: session::DirectionKeys,
    tx_seq: u64,
    rx_seq: u64,
}

impl ServerConn {
    fn accept(mut stream: TcpStream, fix: &Fixture, idx: usize) -> Result<Self, String> {
        let verified = VerifiedCrl::verify(&fix.files["crl.bin"], &fix.pin, fix.published_unix)
            .map_err(|_| "crl".to_string())?;
        let crl = CrlState::restore(verified);
        let secret = fix.node_secrets[idx];
        let credential = fix.node_creds[idx].as_slice();
        let trust = noise::Trust { pin: &fix.pin, crl: &crl, epoch_floor: 1 };
        let server = noise::Server {
            local: noise::Local { secret: &secret, psk: &fix.psk, credential, trust },
            foreign: None,
            policy: noise::Policy { domain: fix.pin.domain, sequence: 1, provider_slot: 0 },
        };
        let msg1 = read_raw(&mut stream, 1 << 20).map_err(|e| format!("msg1: {e}"))?;
        let ephemeral = noise::Secret::new([0x66; 32]);
        let token_key = noise::Secret::new([0x67; 32]);
        let (msg2, outcome) = server
            .respond(fix.published_unix, ephemeral, token_key, &msg1, |request| {
                let peer = request.peer();
                let principal = peer.principal();
                let certs = (
                    peer.leaf().fields.reference,
                    peer.authority().map(|c| c.fields.reference),
                );
                request.allow(
                    principal,
                    certs,
                    0,
                    1,
                    (fix.pin.domain, peer.granted_groups()),
                )
            })
            .map_err(|e| format!("noise respond: {e:?}"))?;
        write_raw(&mut stream, &msg2).map_err(|e| format!("msg2: {e}"))?;
        let mut h = Blake3::new();
        h.update(SESSION_LABEL);
        h.update(&msg1);
        h.update(&msg2);
        let transcript = h.finalize();
        let keys = session::derive(&Key::from_bytes(*outcome.outcome.session_secret), &transcript, 0);
        Ok(Self { stream, tx: keys.s2c, rx: keys.c2s, tx_seq: 0, rx_seq: 0 })
    }

    fn write_plain(&mut self, payload: &[u8]) -> Result<(), String> {
        let mut frame = Vec::with_capacity(4 + payload.len());
        frame.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        frame.extend_from_slice(payload);
        let mut cipher = frame.clone();
        self.tx.keystream(self.tx_seq, 0, &mut cipher).map_err(|_| "seal".to_string())?;
        let tag = self.tx.domain_tag(FRAME_LABEL, &cipher);
        let mut sealed = cipher;
        sealed.extend_from_slice(&tag);
        self.tx_seq += 1;
        write_raw(&mut self.stream, &sealed)
    }

    fn read_plain(&mut self) -> Result<Vec<u8>, String> {
        let wire = read_raw(&mut self.stream, 16 * 1024 * 1024 + 64)?;
        if wire.len() <= 32 {
            return Err("short".to_string());
        }
        let split = wire.len() - 32;
        let (cipher, tag) = wire.split_at(split);
        self.rx.verify_domain_tag(FRAME_LABEL, cipher, tag).map_err(|_| "mac".to_string())?;
        let mut plain = cipher.to_vec();
        self.rx.keystream(self.rx_seq, 0, &mut plain).map_err(|_| "open".to_string())?;
        self.rx_seq += 1;
        if plain.len() < 4 {
            return Err("truncated".to_string());
        }
        let n = u32::from_le_bytes(plain[..4].try_into().unwrap()) as usize;
        if n != plain.len() - 4 {
            return Err("inner".to_string());
        }
        Ok(plain[4..].to_vec())
    }
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
enum Mode {
    Redirect,
    Ok,
    NoQuorum,
    Forbidden,
    Malformed,
    WrongTag,
    Trailing,
    RedirectSelf,
}

#[derive(Default)]
struct Seen {
    requests: Vec<ServiceRequest>,
    scopes: Vec<String>,
}

fn lease_reply(fix: &Fixture, req: &ServiceRequest) -> ServiceReply {
    let ServiceCommand::AllowanceAcquire {
        lease_id,
        owner,
        serving_node_id,
        node_incarnation,
        policy_seq,
        meter_generation,
        byte_headroom_grant,
        op_headroom_grant,
        fid_headroom_grant,
        issue_unix_ms,
        expiry_unix_ms,
        remaining_monotonic_budget_ns,
    } = &req.command
    else {
        return ServiceReply {
            request_id: req.request_id,
            status: ReplyStatus::Ok,
            current_term: 1,
            leader: None,
            leader_endpoint_index: None,
            payload: b"ok".to_vec(),
        };
    };
    let record = LeaseRecord {
        domain: fix.domain,
        issuer_id: *fix.pin.key.issuer_id.as_bytes(),
        owner: *owner,
        serving_node_id: *serving_node_id,
        node_incarnation: *node_incarnation,
        lease_id: *lease_id,
        commit_term: 1,
        commit_index: 1,
        policy_seq: *policy_seq,
        meter_generation: *meter_generation,
        gcra_cursor_rel_ns: 0,
        gcra_debt_rel_ns: 0,
        byte_headroom_grant: *byte_headroom_grant,
        op_headroom_grant: *op_headroom_grant,
        fid_headroom_grant: *fid_headroom_grant,
        issue_unix_ms: *issue_unix_ms,
        expiry_unix_ms: *expiry_unix_ms,
        remaining_monotonic_budget_ns: *remaining_monotonic_budget_ns,
        state: LeaseState::Active,
        acquire_request_id: req.request_id,
        renew_request_id: ZERO_ID,
        return_request_id: ZERO_ID,
        digest: r9_domstate::record::ZERO_HASH,
    }
    .finish();
    ServiceReply {
        request_id: req.request_id,
        status: ReplyStatus::Ok,
        current_term: 1,
        leader: None,
        leader_endpoint_index: None,
        payload: record.encode(),
    }
}

fn handle_connection(
    mut conn: ServerConn,
    fix: &Fixture,
    idx: usize,
    mode: Mode,
    seen: Arc<Mutex<Seen>>,
) -> Result<(), String> {
    let expected_scope = format!("svc://domstate/{}/{}", hexstr(&fix.domain), hexstr(&CLUSTER));
    loop {
        let frame = match conn.read_plain() {
            Ok(frame) => frame,
            Err(_) => return Ok(()),
        };
        let (tag, body) = frame.split_first().ok_or("empty")?;
        if *tag != 1 || body.len() < 4 {
            return Err("tag/envelope".to_string());
        }
        let slen = u32::from_le_bytes(body[..4].try_into().unwrap()) as usize;
        if slen > 256 || body.len() < 4 + slen {
            return Err("scope length".to_string());
        }
        let scope = String::from_utf8(body[4..4 + slen].to_vec()).map_err(|_| "scope utf8".to_string())?;
        let req = ServiceRequest::decode(&body[4 + slen..]).map_err(|_| "request decode".to_string())?;
        seen.lock().unwrap().requests.push(req.clone());
        seen.lock().unwrap().scopes.push(scope.clone());
        if scope != expected_scope || mode == Mode::Forbidden {
            let reply = ServiceReply {
                request_id: req.request_id,
                status: ReplyStatus::Forbidden,
                current_term: 1,
                leader: None,
                leader_endpoint_index: None,
                payload: b"forbidden".to_vec(),
            };
            let mut body = vec![1u8];
            body.extend_from_slice(&reply.encode());
            conn.write_plain(&body)?;
            continue;
        }
        match mode {
            Mode::Malformed => {
                conn.write_plain(&[1u8, 0, 0, 0])?;
                continue;
            }
            Mode::WrongTag => {
                let reply = lease_reply(fix, &req);
                let mut body = vec![2u8];
                body.extend_from_slice(&reply.encode());
                conn.write_plain(&body)?;
                continue;
            }
            Mode::Trailing => {
                let reply = lease_reply(fix, &req);
                let mut body = vec![1u8];
                body.extend_from_slice(&reply.encode());
                body.push(0);
                conn.write_plain(&body)?;
                continue;
            }
            _ => {}
        }
        let reply = match mode {
            Mode::Redirect if idx == 0 => ServiceReply {
                request_id: req.request_id,
                status: ReplyStatus::NotLeader,
                current_term: 1,
                leader: Some(node_id_from_pubkey(&fix.node_pubs[1])),
                leader_endpoint_index: Some(1),
                payload: Vec::new(),
            },
            Mode::RedirectSelf => ServiceReply {
                request_id: req.request_id,
                status: ReplyStatus::NotLeader,
                current_term: 1,
                leader: Some(node_id_from_pubkey(&fix.node_pubs[idx])),
                leader_endpoint_index: Some(idx as u16),
                payload: Vec::new(),
            },
            Mode::NoQuorum => ServiceReply {
                request_id: req.request_id,
                status: ReplyStatus::NoQuorum,
                current_term: 1,
                leader: None,
                leader_endpoint_index: None,
                payload: b"no quorum".to_vec(),
            },
            _ => lease_reply(fix, &req),
        };
        let mut body = vec![1u8];
        body.extend_from_slice(&reply.encode());
        conn.write_plain(&body)?;
    }
}

fn spawn_listener(
    fix: Arc<Fixture>,
    idx: usize,
    mode: Mode,
    seen: Arc<Mutex<Seen>>,
) -> (u16, thread::JoinHandle<()>) {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind");
    let port = listener.local_addr().unwrap().port();
    let handle = thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(stream) = stream else { break };
            let _ = stream.set_read_timeout(Some(Duration::from_millis(3000)));
            let fix2 = Arc::clone(&fix);
            let seen2 = Arc::clone(&seen);
            let mode2 = mode;
            thread::spawn(move || {
                let _ = ServerConn::accept(stream, &fix2, idx)
                    .and_then(|conn| handle_connection(conn, &fix2, idx, mode2, seen2));
            });
        }
    });
    (port, handle)
}

struct TcpLink(TcpStream);
impl QuotaLink for TcpLink {
    fn write_all(&mut self, data: &[u8]) -> Result<(), &'static str> {
        self.0.write_all(data).map_err(|_| "write")
    }
    fn read_exact(&mut self, buf: &mut [u8], timeout_ms: u64) -> Result<(), &'static str> {
        let _ = self.0.set_read_timeout(Some(Duration::from_millis(timeout_ms.max(1))));
        self.0.read_exact(buf).map_err(|_| "read")
    }
}
struct TcpFactory;
impl QuotaLinkFactory for TcpFactory {
    type Link = TcpLink;
    fn connect(&mut self, address: &str, port: u16, timeout_ms: u64) -> Result<Self::Link, &'static str> {
        let stream = TcpStream::connect_timeout(
            &format!("{address}:{port}").parse().map_err(|_| "addr")?,
            Duration::from_millis(timeout_ms.max(1)),
        )
        .map_err(|_| "connect")?;
        Ok(TcpLink(stream))
    }
}

fn prepare_server(mode: Mode) -> (Arc<Fixture>, DomstateFixture, Arc<Mutex<Seen>>) {
    let fix = Arc::new(make_fixture());
    let seen = Arc::new(Mutex::new(Seen::default()));
    let mut ports = [0u16; 3];
    for idx in 0..3 {
        let m = match mode {
            Mode::Redirect if idx != 0 => Mode::Ok,
            other => other,
        };
        let (port, _handle) = spawn_listener(Arc::clone(&fix), idx, m, Arc::clone(&seen));
        ports[idx] = port;
    }
    let files = &fix.files;
    let mut dom = DomstateFixture::load(0, &mut |name, _limit| {
        files.get(name).cloned().ok_or("missing fixture")
    })
    .expect("fixture");
    for idx in 0..3 {
        dom.endpoints[idx] = DomstateEndpoint {
            family: 4,
            port: ports[idx],
            address: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 127, 0, 0, 1],
        };
    }
    (fix, dom, seen)
}

fn test_clock() -> u64 {
    1_800_000_000
}

fn request_for(dom: &DomstateFixture, req_id: Id, lease_id: Id, owner: Owner) -> ServiceRequest {
    ServiceRequest {
        request_id: req_id,
        now_unix_ms: 1_800_000_000_000,
        command: ServiceCommand::AllowanceAcquire {
            lease_id,
            owner,
            serving_node_id: dom.serving_node_id,
            node_incarnation: 1,
            policy_seq: 1,
            meter_generation: 1,
            byte_headroom_grant: 600,
            op_headroom_grant: 60,
            fid_headroom_grant: 2,
            issue_unix_ms: 1_800_000_000_000,
            expiry_unix_ms: 1_800_000_030_000,
            remaining_monotonic_budget_ns: 30_000_000_000,
        },
    }
}

fn owner() -> Owner {
    Owner { kind: 1, provider_slot: 0, uid: 1001 }
}

#[test]
fn transport_authenticates_exact_scope_and_redirects_to_leader() {
    let (_fix, dom, seen) = prepare_server(Mode::Redirect);
    let mut transport = DomstateTransport::new_with_clock(dom, TcpFactory, test_clock);
    let req = request_for(transport.fixture(), [0x51; 16], [0x81; 16], owner());
    let reply_raw = transport.call(None, &req.encode()).expect("redirected call");
    let reply = ServiceReply::decode(&reply_raw).unwrap();
    assert_eq!(reply.status, ReplyStatus::Ok);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.requests.len(), 2, "follower redirect then leader");
    assert_eq!(seen.scopes.len(), 2);
    assert!(seen.scopes.iter().all(|s| s == &transport.fixture().scope()));
    assert_eq!(seen.requests[0].request_id, seen.requests[1].request_id);
}

#[test]
fn transport_refuses_noquorum_malformed_and_wrong_frames_without_granting() {
    for mode in [Mode::NoQuorum, Mode::Malformed, Mode::WrongTag, Mode::Trailing] {
        let (_fix, dom, seen) = prepare_server(mode);
        let mut transport = DomstateTransport::new_with_clock(dom, TcpFactory, test_clock);
        let req = request_for(transport.fixture(), [0x52; 16], [0x82; 16], owner());
        let result = transport.call(None, &req.encode());
        match mode {
            Mode::NoQuorum => {
                let raw = result.expect("NoQuorum is a valid retryable reply");
                assert_eq!(ServiceReply::decode(&raw).unwrap().status, ReplyStatus::NoQuorum);
            }
            _ => assert!(result.is_err(), "mode {mode:?} must fail closed"),
        }
        assert!(seen.lock().unwrap().requests.len() >= 1);
    }
}

#[test]
fn transport_refuses_bad_credentials_and_forbidden_scope() {
    let mut fix = make_fixture();
    let groups = IdSet64::new();
    fix.files.insert(
        "serving0.cred".to_string(),
        signed_cred(
            &fix.pin,
            &fix.root_seed,
            200,
            &fix.serving_secrets[0],
            Subject::User(Uid::new(1001).unwrap()),
            &groups,
        ),
    );
    let files = &fix.files;
    assert!(DomstateFixture::load(0, &mut |name, _l| files.get(name).cloned().ok_or("missing")).is_err());

    let (_fix, dom, _seen) = prepare_server(Mode::Forbidden);
    let mut transport = DomstateTransport::new_with_clock(dom, TcpFactory, test_clock);
    let req = request_for(transport.fixture(), [0x53; 16], [0x83; 16], owner());
    let raw = transport.call(None, &req.encode()).expect("forbidden is a valid reply");
    assert_eq!(ServiceReply::decode(&raw).unwrap().status, ReplyStatus::Forbidden);
}

#[test]
fn transport_bounds_self_redirect_loop_and_honors_endpoint_hint() {
    let (_fix, dom, seen) = prepare_server(Mode::RedirectSelf);
    let mut transport = DomstateTransport::new_with_clock(dom, TcpFactory, test_clock);
    let req = request_for(transport.fixture(), [0x55; 16], [0x85; 16], owner());
    assert!(transport.call(None, &req.encode()).is_err());
    assert_eq!(seen.lock().unwrap().requests.len(), 4, "redirect loop bounded");

    let (_fix, dom, seen) = prepare_server(Mode::Redirect);
    let mut transport = DomstateTransport::new_with_clock(dom, TcpFactory, test_clock);
    let req = request_for(transport.fixture(), [0x56; 16], [0x86; 16], owner());
    let raw = transport.call(Some(1), &req.encode()).expect("hinted leader");
    assert_eq!(ServiceReply::decode(&raw).unwrap().status, ReplyStatus::Ok);
    assert_eq!(seen.lock().unwrap().requests.len(), 1, "endpoint hint skips follower");
}

#[test]
fn runtime_acquires_through_live_transport_and_local_charge_is_rpcfree() {
    let (_fix, dom, seen) = prepare_server(Mode::Ok);
    let fixture_domain = dom.domain;
    let node_id = dom.serving_node_id;
    let client = Arc::new(DomainQuotaClient::with_node(fixture_domain, node_id, 1));
    let transport = DomstateTransport::new_with_clock(dom, TcpFactory, test_clock);
    let mut runtime = QuotaRuntime::new(
        Arc::clone(&client),
        transport,
        QuotaGrant::new(600, 60, 2),
        Some(MemoryCheckpointStore::default()),
    );
    let owner = owner();
    assert!(client.charge(owner, 1, 1, 1_800_000_000_000).is_err());
    runtime.step(1_800_000_000_000);
    let view = client.lease_view(owner, 1_800_000_000_000).expect("lease");
    assert_eq!((view.byte_remaining, view.op_remaining, view.fid_headroom), (600, 60, 2));
    {
        let seen_guard = seen.lock().unwrap();
        let acquired = &seen_guard.requests[0];
        match &acquired.command {
            ServiceCommand::AllowanceAcquire {
                serving_node_id,
                node_incarnation,
                owner: req_owner,
                ..
            } => {
                assert_eq!(*serving_node_id, node_id, "actual credential node id on wire");
                assert_eq!(*node_incarnation, 1, "configured incarnation on wire");
                assert_eq!(*req_owner, owner);
            }
            other => panic!("unexpected command {other:?}"),
        }
    }
    let calls = seen.lock().unwrap().requests.len();
    client.charge(owner, 10, 1, 1_800_000_000_000).unwrap();
    assert_eq!(seen.lock().unwrap().requests.len(), calls);
    assert!(runtime.drain_events().iter().any(|e| e.contains("acquire")));
    let _ = ServiceReply::decode(&transport_reply_sentinel()).ok();
}

fn transport_reply_sentinel() -> Vec<u8> {
    ServiceReply {
        request_id: [0x51; 16],
        status: ReplyStatus::Ok,
        current_term: 1,
        leader: None,
        leader_endpoint_index: None,
        payload: Vec::new(),
    }
    .encode()
}

#[test]
fn transport_outage_refuses_new_data_but_keeps_existing_local_allowance() {
    let client = Arc::new(DomainQuotaClient::with_node([0x31; 16], [0xA1; 16], 1));
    let owner = owner();
    let lease = LeaseRecord {
        domain: [0x31; 16],
        issuer_id: [0x22; 16],
        owner,
        serving_node_id: [0xA1; 16],
        node_incarnation: 1,
        lease_id: [0x91; 16],
        commit_term: 1,
        commit_index: 1,
        policy_seq: 1,
        meter_generation: 1,
        gcra_cursor_rel_ns: 0,
        gcra_debt_rel_ns: 0,
        byte_headroom_grant: 10,
        op_headroom_grant: 2,
        fid_headroom_grant: 1,
        issue_unix_ms: 1_800_000_000_000,
        expiry_unix_ms: 1_800_000_030_000,
        remaining_monotonic_budget_ns: 30_000_000_000,
        state: LeaseState::Active,
        acquire_request_id: [1; 16],
        renew_request_id: ZERO_ID,
        return_request_id: ZERO_ID,
        digest: r9_domstate::record::ZERO_HASH,
    }
    .finish();
    client.install_lease(&lease).unwrap();
    let now = 1_800_000_001_000;
    client.charge(owner, 6, 1, now).unwrap();
    assert!(client.admit_allowance(owner, AllowanceRequest::Control, now).is_ok());
    assert!(client.charge(owner, 5, 0, now).is_err());
    // A fresh client with no lease has no local fallback.
    let isolated = DomainQuotaClient::with_node([0x31; 16], [0xA1; 16], 1);
    assert!(isolated.charge(owner, 1, 0, now).is_err());
    // A transport call to a closed port fails and never mints a lease.
    let fix = Arc::new(make_fixture());
    let files = &fix.files;
    let mut dom = DomstateFixture::load(0, &mut |name, _l| files.get(name).cloned().ok_or("missing")).unwrap();
    for idx in 0..3 {
        dom.endpoints[idx] = DomstateEndpoint {
            family: 4,
            port: 1,
            address: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0xff, 0xff, 127, 0, 0, 1],
        };
    }
    let mut transport = DomstateTransport::new_with_clock(dom, TcpFactory, test_clock);
    let req = request_for(transport.fixture(), [0x54; 16], [0x84; 16], owner);
    assert!(transport.call(None, &req.encode()).is_err());
    assert!(client.lease_runtime(owner, now).is_some());
}
