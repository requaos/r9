//! End to end on the host: the device's factotum, the gateway's factotum,
//! the real enrollsrv core over 9P, and invites from the real `domctl invite`,
//! every hop over a socket pair.

use std::collections::HashMap;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::thread;

use crypto::cert::{
    Ed25519Signer, MESH_CERT_VERSION, RoaringSet, authority_binding_id, hash_auth_domain,
};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};
use domctl::invite::{TicketParams, build_online_ticket_invite};
use enrollsrv::cert_signer::EnrollmentSigner;
use enrollsrv::namespace::EnrollHandler;
use enrollsrv::service::EnrollmentService;
use enrollsrv::ticket_store::TicketStore;
use factotum::env::Env;
use factotum::keyring::KeyRing;
use factotum::rpc::{CoreCtx, FsState, LogBuf, ctl_write, read_key_list, rpc_read, rpc_write};
use factotum::vault::KdfParams;
use factotum::wire::{TICKETLEN, TICKREQLEN};

use super::*;
use crate::pop::{NinepPop, serve};

const DOM: &str = "lab.r9";
const CA_SEED: [u8; 32] = [0x11; 32];
const EDGE_SEED: [u8; 32] = [0x31; 32];
const SUB_SEED: [u8; 32] = [0x55; 32];
const PSK: [u8; 32] = [0x41; 32];
const NOTIFY: [u8; 32] = [0x66; 32];

struct TestEnv {
    rng: u32,
    files: HashMap<String, Vec<u8>>,
}

impl Env for TestEnv {
    fn fill_random(&mut self, dst: &mut [u8]) {
        for b in dst {
            self.rng ^= self.rng << 13;
            self.rng ^= self.rng >> 17;
            self.rng ^= self.rng << 5;
            *b = self.rng as u8;
        }
    }
    fn register_caphash(&mut self, _hash: &[u8; 20]) -> bool {
        false
    }
    fn get_as_tickets(
        &mut self,
        _d: &str,
        _t: &[u8; TICKREQLEN],
    ) -> Result<[u8; 2 * TICKETLEN], String> {
        Err("no auth server".into())
    }
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        self.files.get(path).cloned().ok_or_else(|| format!("{path}: not found"))
    }
    fn write_file(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        self.files.insert(path.to_string(), data.to_vec());
        Ok(())
    }
    fn vault_kdf(&self) -> KdfParams {
        KdfParams { m_kib: 64, t: 1, p: 1 }
    }
}

/// One factotum, as `FactotumIo`, keeping every reply it gave.
struct Local {
    ring: KeyRing,
    env: TestEnv,
    debug: bool,
    seq: u32,
    log: LogBuf,
    err: String,
    convs: Vec<FsState>,
    said: Vec<Vec<u8>>,
    vault: Option<factotum::vault::VaultSession>,
}

impl Local {
    fn new(seed: u32) -> Local {
        Local {
            ring: KeyRing::new(),
            env: TestEnv { rng: seed, files: HashMap::new() },
            debug: false,
            seq: 0,
            log: LogBuf::new(),
            err: String::new(),
            convs: Vec::new(),
            said: Vec::new(),
            vault: None,
        }
    }

    fn secrets(&self) -> Vec<String> {
        self.ring
            .keys()
            .iter()
            .filter_map(|k| k.privattr.find_val("!priv").map(str::to_string))
            .collect()
    }

    fn mesh_ids(&self) -> usize {
        self.ring.keys().iter().filter(|k| k.proto == factotum::proto::ProtoKind::MeshId).count()
    }
}

macro_rules! ctx {
    ($s:ident) => {
        CoreCtx {
            ring: &mut $s.ring,
            owner: "glenda",
            askforkeys: false,
            sflag: false,
            legacy: false,
            debug: &mut $s.debug,
            seqnum: &mut $s.seq,
            log: &mut $s.log,
            last_err: &mut $s.err,
            env: &mut $s.env,
            vault: &mut $s.vault,
        }
    };
}

impl FactotumIo for Local {
    fn ctl_write(&mut self, line: &str) -> Result<(), String> {
        ctl_write(&mut ctx!(self), line, false)
    }
    fn ctl_read(&mut self) -> Result<String, String> {
        let mut fss = FsState::new("glenda".into());
        let mut out = vec![0u8; 16384];
        let n = read_key_list(&self.ring, "glenda", false, &mut fss, &mut out);
        out.truncate(n);
        self.said.push(out.clone());
        Ok(String::from_utf8_lossy(&out).into_owned())
    }
    fn rpc_open(&mut self) -> Result<usize, String> {
        self.convs.push(FsState::new("glenda".into()));
        Ok(self.convs.len() - 1)
    }
    fn rpc(&mut self, conv: usize, request: &[u8]) -> Result<Vec<u8>, String> {
        let fss = self.convs.get_mut(conv).ok_or("no conv")?;
        rpc_write(fss, request)?;
        let mut out = vec![0u8; 4096];
        let n = rpc_read(fss, &mut ctx!(self), &mut out)?;
        out.truncate(n);
        self.said.push(out.clone());
        Ok(out)
    }
}

fn hexs(b: &[u8]) -> String {
    hex(b)
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("r9-enroll-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("invites")).unwrap();
    dir
}

fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs()
}

fn signed(mut cert: MeshCert, seed: &[u8; 32]) -> MeshCert {
    cert.sign_in_place(&DalekEd25519, seed);
    cert
}

fn base_cert(public: [u8; 32], flags: u8, serial: u32, uid: u32, kid: u16) -> MeshCert {
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = 200u16.to_le_bytes();
    cert.issuer_key_id_le = kid.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.groups_mask_le = u64::MAX.to_le_bytes();
    cert.domain_hash = hash_auth_domain(DOM);
    cert.node_id = node_id_from_pubkey(&public);
    cert.static_x25519_pub = public;
    cert
}

fn ca_pub() -> [u8; 32] {
    DalekEd25519.pubkey_from_seed(&CA_SEED)
}

fn edge_cert() -> MeshCert {
    signed(base_cert(X25519.pubkey_from_secret(&EDGE_SEED), CertFlags::NODE, 7, 0, 1), &CA_SEED)
}

fn subca() -> (MeshCert, [u8; 32]) {
    let sign_pub = DalekEd25519.pubkey_from_seed(&SUB_SEED);
    let x = X25519.pubkey_from_secret(&[0x56; 32]);
    let mut cert = base_cert(x, CertFlags::NODE | CertFlags::AUTHORITY, 502, 502, 1);
    cert.node_id = authority_binding_id(&x, &sign_pub);
    (signed(cert, &CA_SEED), sign_pub)
}

/// The domain's enrollsrv: root-signed, or delegated to the sub-authority.
fn service(dir: &std::path::Path, delegated: bool, psk: bool) -> EnrollmentService {
    let (seed, kid, sub) =
        if delegated { (SUB_SEED, 502, Some(subca().0)) } else { (CA_SEED, 1, None) };
    let signer = EnrollmentSigner::new(
        DOM,
        1,
        ca_pub(),
        kid,
        seed,
        sub,
        edge_cert(),
        1,
        100,
        100_000,
        199_999,
        dir.join("serial"),
    )
    .expect("signer");
    let s =
        EnrollmentService::new(TicketStore::new(dir.join("invites")), signer, NOTIFY, 120, None);
    if psk { s.with_domain_psk(PSK) } else { s }
}

fn invite(dir: &std::path::Path, role: &str, uid: u32, now_unix: u64, token: [u8; 32]) -> String {
    let edge = edge_cert();
    let invites = dir.join("invites");
    let params = TicketParams {
        domain: DOM,
        user: "cpu01",
        principal_uid: uid,
        role,
        groups_mask: 0x05,
        issuer_allowed_groups: u64::MAX,
        ttl_secs: 300,
        now_unix,
        ca_kid: 1,
        ca_ed25519_pub: ca_pub(),
        edge_cert: edge,
        edge_dial: "tcp!10.0.0.1!564",
        enroll_endpoint: "tcp!10.0.0.2!5640",
        invites_dir: invites.to_str().unwrap(),
    };
    build_online_ticket_invite(&params, &token).expect("invite").qr_uri
}

fn gateway() -> Local {
    let mut g = Local::new(0x1357_9bdf);
    for line in [
        format!("key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}", hexs(&ca_pub())),
        format!(
            "key proto=mesh_id role=server dom={DOM} !priv={} cert={}",
            hexs(&EDGE_SEED),
            hexs(&edge_cert().to_bytes())
        ),
        format!("key proto=mesh_peer dom={DOM} !psk={}", hexs(&PSK)),
    ] {
        g.ctl_write(&line).expect("gateway key");
    }
    g
}

struct Run {
    result: Result<Report, String>,
    device: Local,
    handler: EnrollHandler,
    gateway_saw: Option<Result<crate::pop::Proved, String>>,
    claims: Vec<[u8; 80]>,
}

struct Logged<C>(C, Vec<[u8; 80]>);

impl<C: Claim> Claim for Logged<C> {
    fn claim(&mut self, request: &[u8; 80]) -> Result<Vec<u8>, String> {
        self.1.push(*request);
        self.0.claim(request)
    }
}

/// Enroll `device` from `uri` against `svc`, a gateway with its own factotum.
fn run(device: Local, svc: EnrollmentService, uri: &str, opts: Options) -> Run {
    let mut device = device;
    let (claim_c, claim_s) = UnixStream::pair().unwrap();
    let (pop_c, pop_s) = UnixStream::pair().unwrap();
    let (edge_c, mut edge_s) = UnixStream::pair().unwrap();
    let srv = thread::spawn(move || {
        let mut handler = EnrollHandler::new(svc);
        let (mut a, mut b) = (claim_s, pop_s);
        let _ = r9_9p::serve(&mut a, &mut handler);
        let _ = r9_9p::serve(&mut b, &mut handler);
        handler
    });
    let gw = thread::spawn(move || {
        let mut g = gateway();
        let conv = g.rpc_open().unwrap();
        let rpc = RpcConv { io: &mut g, conv };
        let mut sink = NinepPop(Some(pop_c));
        let out = serve(&mut edge_s, rpc, DOM, &NOTIFY, &mut sink);
        drop(sink);
        out
    });
    let mut claim = Logged(NinepClaim(Some(claim_c)), Vec::new());
    let mut edge = Some(edge_c);
    let mut dialed = false;
    let result = enroll(&mut device, uri, &opts, &mut claim, |d: &str| {
        assert_eq!(d, "tcp!10.0.0.1!564");
        dialed = true;
        edge.take().ok_or_else(|| "dialed twice".to_string())
    });
    let claims = claim.1;
    drop(claim.0);
    drop(edge);
    let gateway_saw = if dialed { Some(gw.join().unwrap()) } else { None };
    let handler = srv.join().unwrap();
    Run { result, device, handler, gateway_saw, claims }
}

fn opts(role: Role, vault: bool) -> Options {
    Options {
        role,
        name: Some("alice".into()),
        force: false,
        crl: None,
        epoch: None,
        vault: vault.then(|| VaultTarget { path: "/v/mesh.vault".into(), passphrase: "pw".into() }),
    }
}

#[test]
fn a_node_enrolls_proves_possession_and_seals_its_vault() {
    let dir = scratch("node");
    let uri = invite(&dir, "node", 0, now(), [0xA1; 32]);
    let r = run(Local::new(0x2468_ace1), service(&dir, false, true), &uri, opts(Role::Node, true));
    let report = r.result.expect("enrolled");
    assert_eq!((report.role, report.principal_uid, report.proved), (Role::Node, 0, true));
    assert!(report.directory_request.is_none(), "a machine needs no directory entry");
    assert!(r.handler.service().is_active(report.serial), "enrollsrv flipped it ACTIVE");
    let proved = r.gateway_saw.unwrap().expect("gateway proof");
    assert_eq!(proved.serial, report.serial);
    assert_eq!(proved.node_id, node_id_from_pubkey(&report.public));

    let listing = r.device.ring.keys().iter().map(|k| k.format_ctl_line()).collect::<String>();
    assert!(!listing.contains("role=enroll"), "{listing}");
    assert!(listing.contains("proto=mesh_ca"), "{listing}");

    let raw = r.device.env.files.get("/v/mesh.vault").expect("vault written").clone();
    let mut fresh = Local::new(9);
    fresh.env.files.insert("/v/mesh.vault".into(), raw);
    let unlocked = factotum::vault::unlock(&mut ctx!(fresh), "/v/mesh.vault", b"pw", None);
    assert!(unlocked.is_ok(), "{unlocked:?}");
    assert_eq!(fresh.secrets(), r.device.secrets(), "the vault carries the factotum-made key");
    let psks: Vec<_> =
        fresh.ring.keys().iter().filter_map(|k| k.privattr.find_val("!psk")).collect();
    assert!(psks.contains(&hexs(&PSK).as_str()), "the vault carries the domain PSK");
}

#[test]
fn a_user_enrollment_asks_for_a_directory_entry() {
    let dir = scratch("user");
    let uri = invite(&dir, "user", 1001, now(), [0xA2; 32]);
    let r = run(Local::new(0x2468_ace1), service(&dir, false, true), &uri, opts(Role::User, false));
    let report = r.result.expect("enrolled");
    assert_eq!((report.role, report.principal_uid), (Role::User, 1001));
    let req = report.directory_request.expect("a directory request");
    assert!(req.contains("domctl users add dom=lab.r9 name=alice uid=1001"), "{req}");
    assert!(r.device.env.files.is_empty(), "-n writes no vault");
}

#[test]
fn the_private_key_appears_only_in_the_sealed_vault() {
    let dir = scratch("secret");
    let uri = invite(&dir, "node", 0, now(), [0xA3; 32]);
    let r = run(Local::new(0x2468_ace1), service(&dir, false, true), &uri, opts(Role::Node, true));
    r.result.expect("enrolled");
    let secret = r.device.secrets().pop().unwrap();
    let raw_secret = unhex32(&secret).unwrap();
    let leaks = |bytes: &[u8]| {
        bytes.windows(secret.len()).any(|w| w == secret.as_bytes())
            || bytes.windows(32).any(|w| w == raw_secret)
    };
    for reply in &r.device.said {
        assert!(!leaks(reply), "an rpc or ctl reply carried the key");
    }
    for claim in &r.claims {
        assert!(!leaks(claim), "the claim carried the key");
    }
    for (path, bytes) in &r.device.env.files {
        assert!(!leaks(bytes), "{path} holds the key in the clear");
    }
    for entry in std::fs::read_dir(&dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_file() {
            assert!(!leaks(&std::fs::read(&path).unwrap()), "{path:?}");
        }
    }
}

#[test]
fn a_wrong_or_expired_invite_is_refused_and_leaves_no_identity() {
    let dir = scratch("refused");
    let good = invite(&dir, "node", 0, now(), [0xA4; 32]);
    let other = invite(&scratch("refused-other"), "node", 0, now(), [0xA5; 32]);
    let r = run(Local::new(1), service(&dir, false, true), &other, opts(Role::Node, true));
    let err = r.result.unwrap_err();
    assert!(err.contains("ticket unknown"), "{err}");
    assert!(r.gateway_saw.is_none(), "no gateway is dialed");
    assert_eq!(r.device.mesh_ids(), 1, "only the pending key");
    assert!(r.device.env.files.is_empty());

    let expired = invite(&dir, "node", 0, 1_000, [0xA6; 32]);
    let r = run(Local::new(2), service(&dir, false, true), &expired, opts(Role::Node, true));
    assert!(r.result.unwrap_err().contains("expired"));
    let _ = good;

    let r = run(
        Local::new(3),
        service(&dir, false, true),
        "r9enroll://v1/AAAA",
        opts(Role::Node, true),
    );
    assert!(r.result.unwrap_err().contains("invite refused"));
}

#[test]
fn the_wrong_role_and_a_missing_psk_are_refused() {
    let dir = scratch("role");
    let uri = invite(&dir, "user", 1001, now(), [0xA7; 32]);
    let r = run(Local::new(1), service(&dir, false, true), &uri, opts(Role::Node, true));
    let err = r.result.unwrap_err();
    assert!(err.contains("MissingRequiredRole") || err.contains("user certificate"), "{err}");

    let uri = invite(&dir, "node", 0, now(), [0xA8; 32]);
    let r = run(Local::new(1), service(&dir, false, false), &uri, opts(Role::Node, true));
    let err = r.result.unwrap_err();
    assert!(err.contains("no domain PSK"), "{err}");
    assert!(r.device.env.files.is_empty(), "no vault without the PSK");
}

struct Swapped(EnrollmentService, [u8; 32]);

impl Claim for Swapped {
    fn claim(&mut self, request: &[u8; 80]) -> Result<Vec<u8>, String> {
        let mut forged = *request;
        forged[16..48].copy_from_slice(&self.1);
        let token = [0xA9; 32];
        forged[48..80].copy_from_slice(&crypto::mac::blake3_keyed(&token, &self.1));
        self.0.claim(&forged, now())?;
        Ok(self.0.last_bundle().to_vec())
    }
}

#[test]
fn a_certificate_for_another_key_is_refused() {
    let dir = scratch("swap");
    let uri = invite(&dir, "node", 0, now(), [0xA9; 32]);
    let other = X25519.pubkey_from_secret(&[0x77; 32]);
    let mut claim = Swapped(service(&dir, false, true), other);
    let mut device = Local::new(4);
    let err = enroll(&mut device, &uri, &opts(Role::Node, true), &mut claim, |_: &str| {
        Err::<UnixStream, _>("never dialed".to_string())
    })
    .unwrap_err();
    assert!(err.contains("PublicKeyMismatch"), "{err}");
    assert!(device.ring.keys().iter().any(|k| k.attr.find_val("role") == Some("enroll")));
}

#[test]
fn a_revoked_issuer_is_refused() {
    let dir = scratch("revoked-issuer");
    let uri = invite(&dir, "node", 0, now(), [0xAA; 32]);
    let serials = RoaringSet::from_values([502u32]).to_bytes();
    let uids = RoaringSet::new().to_bytes();
    let header = SignedCrlHeader::sign(
        &DalekEd25519,
        &CA_SEED,
        1,
        2,
        0,
        &hash_auth_domain(DOM),
        &serials,
        &uids,
    );
    let mut crl = header.to_bytes().to_vec();
    crl.extend_from_slice(&serials);
    crl.extend_from_slice(&uids);
    let mut o = opts(Role::Node, true);
    o.crl = Some((crl, Some(format!("/n/dom/{DOM}/revoked.roar"))));
    let r = run(Local::new(5), service(&dir, true, true), &uri, o);
    let err = r.result.unwrap_err();
    assert!(err.contains("RevokedSerial(502)"), "{err}");

    let uri = invite(&dir, "node", 0, now(), [0xAB; 32]);
    let r = run(Local::new(6), service(&dir, true, true), &uri, opts(Role::Node, false));
    // The device presents the delegate in Message 1 and the gateway verifies
    // the chain, so a delegated enrollment proves possession.
    let report = r.result.expect("a delegated certificate proves possession");
    assert!(report.proved);
    let id = r.device.ring.keys().iter().find(|k| k.attr.find("cert").is_some()).cloned();
    assert!(id.is_some_and(|k| k.attr.find("subca").is_some()), "the delegate is kept");
}

#[test]
fn reenrolling_needs_force_and_replaces_the_identity() {
    let dir = scratch("force");
    let first = invite(&dir, "node", 0, now(), [0xB1; 32]);
    let r = run(Local::new(7), service(&dir, false, true), &first, opts(Role::Node, true));
    let one = r.result.expect("first");
    let old = r.device.secrets();

    let second = invite(&dir, "node", 0, now(), [0xB2; 32]);
    let r = run(r.device, service(&dir, false, true), &second, opts(Role::Node, true));
    let err = r.result.unwrap_err();
    assert!(err.contains("already has a certified mesh_id"), "{err}");
    assert_eq!(r.device.secrets(), old, "the identity is untouched");

    let third = invite(&dir, "node", 0, now(), [0xB3; 32]);
    let mut o = opts(Role::Node, true);
    o.force = true;
    let r = run(r.device, service(&dir, false, true), &third, o);
    let two = r.result.expect("forced");
    assert_ne!(one.public, two.public);
    assert_eq!(r.device.mesh_ids(), 1);
    assert_ne!(r.device.secrets(), old);
}
