//! Both ends of the handshake against the real factotum core, one factotum
//! per end, over a socket pair.

use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::thread;

use ::factotum::env::Env;
use ::factotum::keyring::KeyRing;
use ::factotum::rpc::{CoreCtx, FsState, LogBuf, ctl_write, rpc_read, rpc_write};
use ::factotum::wire::{TICKETLEN, TICKREQLEN};
use crypto::cert::{
    CertFlags, DalekEd25519, Ed25519Signer, MESH_CERT_VERSION, MeshCert, hash_auth_domain,
};
use crypto::noise_ik::{Dh25519, X25519, node_id_from_pubkey};

use super::*;

pub(crate) const DOM: &str = "example.dom";
pub(crate) const AUTHORITY_SEED: [u8; 32] = [0x11; 32];
const CLIENT_SEED: [u8; 32] = [0x21; 32];
const SERVER_SEED: [u8; 32] = [0x31; 32];
const PSK: [u8; 32] = [0x41; 32];

struct TestEnv(u32);

impl Env for TestEnv {
    fn fill_random(&mut self, dst: &mut [u8]) {
        for b in dst {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 17;
            self.0 ^= self.0 << 5;
            *b = self.0 as u8;
        }
    }
    fn register_caphash(&mut self, _hash: &[u8; 20]) -> bool {
        false
    }
    fn read_file(&mut self, path: &str) -> Result<Vec<u8>, String> {
        std::fs::read(path).map_err(|e| format!("{path}: {e}"))
    }
    fn get_as_tickets(
        &mut self,
        _d: &str,
        _t: &[u8; TICKREQLEN],
    ) -> Result<[u8; 2 * TICKETLEN], String> {
        Err("no auth server".into())
    }
}

/// A factotum: its key ring and one rpc conversation.
pub(crate) struct Core {
    ring: KeyRing,
    env: TestEnv,
    debug: bool,
    seq: u32,
    log: LogBuf,
    err: String,
    fss: FsState,
}

impl Core {
    fn new(seed: u32) -> Core {
        Core {
            ring: KeyRing::new(),
            env: TestEnv(seed),
            debug: false,
            seq: 0,
            log: LogBuf::new(),
            err: String::new(),
            fss: FsState::new("glenda".into()),
        }
    }

    fn ctl(&mut self, line: &str) {
        let mut vault = None;
        let mut ctx = CoreCtx {
            ring: &mut self.ring,
            owner: "glenda",
            askforkeys: false,
            sflag: false,
            legacy: false,
            debug: &mut self.debug,
            seqnum: &mut self.seq,
            log: &mut self.log,
            last_err: &mut self.err,
            env: &mut self.env,
            vault: &mut vault,
        };
        ctl_write(&mut ctx, line, false).expect("ctl");
    }
}

impl RpcLine for Core {
    fn rpc(&mut self, line: &[u8]) -> Result<Vec<u8>, String> {
        let mut vault = None;
        let mut ctx = CoreCtx {
            ring: &mut self.ring,
            owner: "glenda",
            askforkeys: false,
            sflag: false,
            legacy: false,
            debug: &mut self.debug,
            seqnum: &mut self.seq,
            log: &mut self.log,
            last_err: &mut self.err,
            env: &mut self.env,
            vault: &mut vault,
        };
        rpc_write(&mut self.fss, line)?;
        let mut out = vec![0u8; 4096];
        let n = rpc_read(&mut self.fss, &mut ctx, &mut out)?;
        out.truncate(n);
        Ok(out)
    }
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|b| format!("{b:02x}")).collect()
}

fn cert_hex(dom: &str, serial: u32, uid: u32, groups: u64, flags: u8) -> String {
    let pubkey = X25519.pubkey_from_secret(&CLIENT_SEED);
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = 100u16.to_le_bytes();
    cert.issuer_key_id_le = 1u16.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.groups_mask_le = groups.to_le_bytes();
    cert.domain_hash = hash_auth_domain(dom);
    cert.node_id = node_id_from_pubkey(&pubkey);
    cert.static_x25519_pub = pubkey;
    cert.sign_in_place(&DalekEd25519, &AUTHORITY_SEED);
    hex(&cert.to_bytes())
}

pub(crate) fn server_node() -> String {
    hex(&node_id_from_pubkey(&X25519.pubkey_from_secret(&SERVER_SEED)))
}

/// The server's factotum, revoking `revoked` serials.
pub(crate) fn server_core(revoked: Option<u32>) -> Core {
    server_core_users(revoked, None)
}

/// The directory these tests sign: uid 1001 is glenda, in group staff.
pub(crate) const USERS: &str = "1001:glenda::\ng0:staff::glenda\n";

/// The server's factotum with a signed user directory `users`.
pub(crate) fn server_core_users(revoked: Option<u32>, users: Option<&str>) -> Core {
    let mut c = Core::new(0x1234_5678);
    if let Some(body) = users {
        use crypto::userdir::SignedUsersHeader;
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let dir = std::env::temp_dir().join(format!(
            "meshsession-users-{}-{}",
            std::process::id(),
            N.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("users");
        let sig =
            SignedUsersHeader::sign(&DalekEd25519, &AUTHORITY_SEED, 1, 1, DOM, body.as_bytes());
        std::fs::write(&path, body).unwrap();
        std::fs::write(dir.join("users.sig"), sig.to_bytes()).unwrap();
        c.ctl(&format!("key proto=mesh_users dom={DOM} path={}", path.display()));
    }
    c.ctl(&format!(
        "key proto=mesh_ca dom={DOM} kid=1 epoch=1 pub={}",
        hex(&DalekEd25519.pubkey_from_seed(&AUTHORITY_SEED))
    ));
    c.ctl(&format!("key proto=mesh_id role=server dom={DOM} !priv={}", hex(&SERVER_SEED)));
    c.ctl(&format!("key proto=mesh_peer dom={DOM} !psk={}", hex(&PSK)));
    if let Some(serial) = revoked {
        c.ctl(&format!("key proto=mesh_crl dom={DOM} serials={serial}"));
    }
    c
}

/// The client's factotum in `dom`, its user cert carrying `groups`.
pub(crate) fn client_core(dom: &str, groups: u64) -> Core {
    client_core_flags(dom, groups, CertFlags::NODE | CertFlags::USER)
}

/// The client's factotum with a cert of `flags`.
pub(crate) fn client_core_flags(dom: &str, groups: u64, flags: u8) -> Core {
    let mut c = Core::new(0x8765_4321);
    c.ctl(&format!(
        "key proto=mesh_id role=client dom={dom} !priv={} cert={}",
        hex(&CLIENT_SEED),
        cert_hex(dom, 9, 1001, groups, flags)
    ));
    c.ctl(&format!(
        "key proto=mesh_peer dom={dom} node={} rs={} !psk={}",
        server_node(),
        hex(&X25519.pubkey_from_secret(&SERVER_SEED)),
        hex(&PSK)
    ));
    c
}

pub(crate) type Sides =
    (Result<MeshSession, String>, Result<MeshSession, String>, UnixStream, UnixStream);

fn run(
    framing: Framing,
    client: Core,
    client_dom: &str,
    server: Core,
    aname: &str,
    groups: u64,
) -> Sides {
    run_as(framing, client, client_dom, server, aname, groups, "", false)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_as(
    framing: Framing,
    client: Core,
    client_dom: &str,
    server: Core,
    aname: &str,
    groups: u64,
    uname: &str,
    interactive: bool,
) -> Sides {
    run_with_crl(framing, client, client_dom, server, aname, groups, uname, interactive, None)
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn run_with_crl(
    framing: Framing,
    client: Core,
    client_dom: &str,
    server: Core,
    aname: &str,
    groups: u64,
    uname: &str,
    interactive: bool,
    crl: Option<std::sync::Arc<LiveCrl>>,
) -> Sides {
    let (mut cs, mut ss) = UnixStream::pair().unwrap();
    let (cs2, ss2) = (cs.try_clone().unwrap(), ss.try_clone().unwrap());
    let dom = client_dom.to_string();
    let aname = aname.to_string();
    let srv = thread::spawn(move || {
        let mut p = Params::new(DOM, "rexexec");
        p.framing = framing;
        p.required_groups = groups;
        p.interactive = interactive;
        let live = crl.as_deref();
        p.crl = live;
        let out = handshake_with(&mut ss, server, Role::Server, &p);
        if out.is_err() {
            let _ = ss.shutdown(std::net::Shutdown::Both);
        }
        out
    });
    let keyspec = format!("node={}", server_node());
    let mut p = Params::new(&dom, &aname);
    p.uname = uname;
    p.keyspec = &keyspec;
    p.framing = framing;
    let c = handshake_with(&mut cs, client, Role::Client, &p);
    if c.is_err() {
        let _ = cs.shutdown(std::net::Shutdown::Both);
    }
    (c, srv.join().unwrap(), cs2, ss2)
}

pub(crate) fn good_pair() -> (MeshSession, MeshSession, UnixStream, UnixStream) {
    let (c, s, cs, ss) =
        run(Framing::Raw, client_core(DOM, 3), DOM, server_core(None), "rexexec", 1);
    (c.expect("client"), s.expect("server"), cs, ss)
}

pub(crate) fn sealed_pair_of(
    c: MeshSession,
    s: MeshSession,
    cs: UnixStream,
    ss: UnixStream,
) -> (SealedStream<UnixStream, UnixStream>, SealedStream<UnixStream, UnixStream>) {
    (c.sealed(cs.try_clone().unwrap(), cs), s.sealed(ss.try_clone().unwrap(), ss))
}

#[test]
fn both_framings_agree_and_carry_the_grant() {
    for framing in [Framing::Raw, Framing::Ninep] {
        let (c, s, _, _) = run(framing, client_core(DOM, 3), DOM, server_core(None), "rexexec", 1);
        let (c, s) = (c.expect("client"), s.expect("server"));
        assert_eq!(c.h0(), s.h0(), "{framing:?}: one transcript");
        assert_eq!(*c.secret, *s.secret, "{framing:?}: one session secret");
        assert_eq!(c.identity.cap_token, s.identity.cap_token);
        assert_eq!(s.identity.uname, "1001", "the certificate's user");
        assert_eq!((s.identity.principal_uid, s.identity.leaf_serial), (1001, 9));
        assert_eq!((s.identity.groups_mask, s.identity.server_epoch), (3, 1));
        assert_eq!(hex(&c.identity.peer_node_id), server_node());
        assert!(require_groups(&s.identity, 3).is_ok());
        assert!(require_groups(&s.identity, 4).is_err());
    }
}

#[test]
fn a_revoked_certificate_is_refused() {
    let (c, s, _, _) =
        run(Framing::Raw, client_core(DOM, 3), DOM, server_core(Some(9)), "rexexec", 0);
    let err = s.err().expect("the server refuses");
    assert!(err.contains("refused") || err.contains("revoked"), "{err}");
    assert!(c.err().expect("the client is told").contains("server refused"));
}

#[test]
fn another_domain_is_refused() {
    let (c, s, _, _) = run(
        Framing::Raw,
        client_core("other.dom", 3),
        "other.dom",
        server_core(None),
        "rexexec",
        0,
    );
    assert!(s.is_err());
    assert!(c.is_err());
}

#[test]
fn a_missing_group_is_refused_before_message_2() {
    let (c, s, _, _) = run(Framing::Raw, client_core(DOM, 3), DOM, server_core(None), "rexexec", 4);
    assert!(s.err().unwrap().contains("lacks required groups 0x4"));
    assert!(c.err().unwrap().contains("lacks required groups"));
    let (_, s, _, _) =
        run(Framing::Ninep, client_core(DOM, 3), DOM, server_core(None), "rexexec", 4);
    assert!(s.err().unwrap().contains("cpu_access"));
}

/// A client whose certificate delegate 502 issued, keeping the delegate.
fn delegated_client_core() -> Core {
    use crypto::cert::authority_binding_id;
    let sub_seed = [0x61; 32];
    let sub_sign = DalekEd25519.pubkey_from_seed(&sub_seed);
    let sub_x = X25519.pubkey_from_secret(&[0x62; 32]);
    let sub_hex = cert_hex(DOM, 502, 1006, u64::MAX, CertFlags::AUTHORITY);
    let mut sub = MeshCert::from_bytes(&unhex(&sub_hex)).unwrap();
    sub.node_id = authority_binding_id(&sub_x, &sub_sign);
    sub.static_x25519_pub = sub_x;
    sub.sign_in_place(&DalekEd25519, &AUTHORITY_SEED);
    let leaf_hex = cert_hex(DOM, 701, 1001, 3, CertFlags::NODE | CertFlags::USER);
    let mut leaf = MeshCert::from_bytes(&unhex(&leaf_hex)).unwrap();
    leaf.issuer_key_id_le = 502u16.to_le_bytes();
    leaf.sign_in_place(&DalekEd25519, &sub_seed);
    let mut c = Core::new(0x8765_4321);
    c.ctl(&format!(
        "key proto=mesh_id role=client dom={DOM} !priv={} cert={} subca={} subca_pub={}",
        hex(&CLIENT_SEED),
        hex(&leaf.to_bytes()),
        hex(&sub.to_bytes()),
        hex(&sub_sign)
    ));
    c.ctl(&format!(
        "key proto=mesh_peer dom={DOM} node={} rs={} !psk={}",
        server_node(),
        hex(&X25519.pubkey_from_secret(&SERVER_SEED)),
        hex(&PSK)
    ));
    c
}

fn unhex(s: &str) -> Vec<u8> {
    (0..s.len()).step_by(2).map(|i| u8::from_str_radix(&s[i..i + 2], 16).unwrap()).collect()
}

#[test]
fn a_delegated_certificate_is_served_over_both_framings() {
    for framing in [Framing::Raw, Framing::Ninep] {
        let (c, s, _, _) =
            run(framing, delegated_client_core(), DOM, server_core(None), "rexexec", 1);
        let (c, s) = (c.expect("client"), s.expect("server"));
        assert_eq!(c.h0(), s.h0(), "{framing:?}: one transcript");
        assert_eq!(*c.secret, *s.secret);
        let id = &s.identity;
        assert_eq!((id.principal_uid, id.leaf_serial), (1001, 701), "{framing:?}: the leaf");
        assert_eq!((id.delegated_parent_serial, id.delegated_parent_uid), (502, 1006));
        let live = crate::crl::revoked(
            &crypto::cert::RoaringCrl {
                serials: crypto::cert::RoaringSet::from_values([502]),
                ..Default::default()
            },
            id,
        );
        assert!(live, "a later CRL naming the delegate revokes the session");

        let (c, s, _, _) =
            run(framing, delegated_client_core(), DOM, server_core(Some(502)), "rexexec", 1);
        assert!(s.err().unwrap().contains("RevokedSerial(502)"), "{framing:?}");
        assert!(c.is_err());
    }
}

#[test]
fn another_service_is_refused() {
    let (c, s, _, _) = run(Framing::Raw, client_core(DOM, 3), DOM, server_core(None), "telnet", 0);
    assert!(s.err().unwrap().contains("no service telnet"));
    assert!(c.is_err());
}

fn sealed_pair() -> (SealedStream<UnixStream, UnixStream>, SealedStream<UnixStream, UnixStream>) {
    let (c, s, cs, ss) = good_pair();
    sealed_pair_of(c, s, cs, ss)
}

#[test]
fn the_sealed_stream_carries_both_ways_and_ends() {
    let (c, s) = sealed_pair();
    let (mut cr, mut cw) = c.split();
    let (mut sr, mut sw) = s.split();
    let big: Vec<u8> = (0..200_000u32).map(|i| i as u8).collect();
    let sent = big.clone();
    let writer = thread::spawn(move || {
        cw.write_all(&sent).unwrap();
        cw.close_write().unwrap();
        cw
    });
    let mut got = Vec::new();
    sr.read_to_end(&mut got).unwrap();
    assert_eq!(got, big);
    let _cw = writer.join().unwrap();
    sw.write_all(b"reply").unwrap();
    sw.close_write().unwrap();
    let mut back = Vec::new();
    cr.read_to_end(&mut back).unwrap();
    assert_eq!(back, b"reply");
}

#[test]
fn private_chunks_remain_raw_after_either_handshake_and_rekey() {
    use crypto::lane::{Direction, MeshLane};
    use r9term_proto::mux::{MuxError, SealedAeadMux, read_lane_frame};

    for framing in [Framing::Raw, Framing::Ninep] {
        let (c, s, cs, ss) =
            run(framing, client_core(DOM, 3), DOM, server_core(None), "rexexec", 1);
        let s = s.unwrap();
        let mut strict = SealedAeadMux::bootstrap(
            &s.secret,
            &s.h0,
            Direction::ServerToClient,
            Direction::ClientToServer,
            s.msize,
            false,
        );
        let mut wire = Vec::new();
        let mut writer = c.unwrap().sealed(cs, &mut wire).writer;
        writer.set_rekey_after(3);
        let mut expected = Vec::new();
        for n in [17, 1, 15, 16, 4095, 4096, 4097] {
            let mut chunk = vec![0xff; n];
            chunk[n - 1] = 0;
            writer.write_all(&chunk).unwrap();
            expected.extend_from_slice(&chunk);
        }
        writer.close_write().unwrap();
        drop(writer);
        let mut packet = vec![0; s.msize as usize];
        let (lane, size) = read_lane_frame(&mut &wire[..], &mut packet, s.msize).unwrap().unwrap();
        assert_eq!((lane, packet[4], size), (MeshLane::Metadata, 118, 76 + 17));
        assert!(matches!(strict.open(lane, &mut packet[..size]), Err(MuxError::SizeMismatch)));

        let mut reader = s.sealed(&wire[..], ss).reader;
        let mut received = Vec::new();
        reader.read_to_end(&mut received).unwrap();
        assert_eq!(received, expected);
        assert_eq!(reader.generation(), 2);
    }
}

#[test]
fn the_wire_is_not_the_plaintext() {
    let (c, s, cs, ss) = good_pair();
    let mut tap = Vec::new();
    let mut w = c.sealed(cs.try_clone().unwrap(), &mut tap).writer;
    w.write_all(b"secret words").unwrap();
    drop(w);
    assert!(!tap.windows(12).any(|win| win == b"secret words"));
    drop((s, ss));
}

/// Flips one bit of the `n`th byte written.
struct Flip<W> {
    inner: W,
    at: usize,
    n: usize,
}

impl<W: Write> Write for Flip<W> {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut b = buf.to_vec();
        if self.at <= self.n && self.n < self.at + b.len() {
            b[self.n - self.at] ^= 1;
        }
        self.at += b.len();
        self.inner.write_all(&b)?;
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.inner.flush()
    }
}

#[test]
fn a_tampered_packet_is_refused() {
    for n in [3, 40, 70] {
        let (c, s, cs, ss) = good_pair();
        let mut w = c.sealed(cs.try_clone().unwrap(), Flip { inner: cs, at: 0, n }).writer;
        let mut r = s.sealed(ss.try_clone().unwrap(), ss).reader;
        w.write_all(b"hello, sealed world").unwrap();
        let mut buf = [0u8; 64];
        assert!(r.read(&mut buf).is_err(), "byte {n} flipped must not open");
        assert!(r.read(&mut buf).is_err(), "the stream stays closed");
    }
}

#[test]
fn a_replayed_packet_is_refused() {
    let (c, s, cs, ss) = good_pair();
    let mut tap = Vec::new();
    let mut w = c.sealed(cs.try_clone().unwrap(), &mut tap).writer;
    w.write_all(b"once").unwrap();
    drop(w);
    let mut twice = tap.clone();
    twice.extend_from_slice(&tap);
    let mut r = s.sealed(&twice[..], ss).reader;
    let mut buf = [0u8; 8];
    assert_eq!(r.read(&mut buf).unwrap(), 4);
    assert!(r.read(&mut buf).is_err());
    drop(cs);
}

#[test]
fn each_direction_rekeys_at_its_boundary() {
    let (c, s) = sealed_pair();
    let (_cr, mut cw) = c.split();
    let (mut sr, _sw) = s.split();
    cw.set_rekey_after(2);
    for i in 0..5u8 {
        cw.write_all(&[i; 10]).unwrap();
    }
    cw.close_write().unwrap();
    let mut got = Vec::new();
    sr.read_to_end(&mut got).unwrap();
    assert_eq!(got.len(), 50);
    assert_eq!(cw.generation(), 2, "two boundaries crossed");
    assert_eq!(sr.generation(), 2, "the reader followed both");
}

#[test]
fn the_session_user_is_the_certificates() {
    for framing in [Framing::Raw, Framing::Ninep] {
        let run = |server: Core, uname: &str, interactive| {
            run_as(framing, client_core(DOM, 3), DOM, server, "rexexec", 0, uname, interactive)
        };
        let spoof = run(server_core(None), "glenda", false);
        let err = spoof.1.err().expect("a spoofed uname is refused");
        assert!(
            err.contains("uname glenda is not the certificate's user 1001"),
            "{framing:?}: {err}"
        );
        assert!(spoof.0.is_err() || framing == Framing::Ninep);

        let named = run(server_core(None), "1001", false);
        assert_eq!(named.1.expect("the matching name").identity.uname, "1001");
        let unnamed = run(server_core(None), "", false);
        assert_eq!(unnamed.1.expect("no name").identity.uname, "1001", "derived, not substituted");

        // With the signed directory, factotum names the principal.
        let listed = run(server_core_users(None, Some(USERS)), "glenda", true);
        let s = listed.1.expect("a listed user logs in");
        assert_eq!(s.identity.uname, "glenda", "{framing:?}");
        assert_eq!(s.identity.groups, "staff");
        let spoofed = run(server_core_users(None, Some(USERS)), "1001", true);
        assert!(spoofed.1.is_err(), "the directory's name, not the uid, is the user");

        // Interactive sessions need a directory entry (owner Q1).
        let unlisted = run(server_core_users(None, Some("1002:bob::\n")), "", true);
        let err = unlisted.1.err().expect("an unlisted user gets no interactive session");
        assert!(err.contains("no directory entry"), "{framing:?}: {err}");
        let nodir = run(server_core(None), "", true);
        assert!(nodir.1.err().unwrap().contains("no directory entry"), "{framing:?}");
        let mesh = run(server_core_users(None, Some("1002:bob::\n")), "", false);
        assert_eq!(mesh.1.expect("non-interactive").identity.uname, "1001", "the decimal uid");
    }
}

#[test]
fn a_node_certificate_opens_no_user_session() {
    for framing in [Framing::Raw, Framing::Ninep] {
        for interactive in [false, true] {
            let node = client_core_flags(DOM, 3, CertFlags::NODE);
            let server = server_core_users(None, Some(USERS));
            let (_, s, _, _) = run_as(framing, node, DOM, server, "rexexec", 0, "", interactive);
            assert!(s.err().unwrap().contains("node certificate"), "{framing:?} {interactive}");
        }
    }
    assert!(derive_user(1001, CertFlags::NODE, Some("glenda"), "", false).is_err());
    assert!(derive_user(1001, CertFlags::USER, None, "", false).is_err(), "no authinfo");
    assert_eq!(derive_user(1001, CertFlags::USER, Some("1001"), "", false), Ok("1001".into()));
    assert!(derive_user(1001, CertFlags::USER, Some("1001"), "", true).is_err());
    assert_eq!(derive_user(1001, CertFlags::USER, Some("glenda"), "", true), Ok("glenda".into()));
}

#[test]
fn expected_peer_node_is_enforced_and_parsed() {
    let server = super::parse_node_id_hex(&server_node()).expect("server node id");
    assert_eq!(super::node_id_hex(&server), server_node());
    assert!(super::parse_node_id_hex("nothex").is_err());
    assert!(super::check_expected_peer(&server, Some(server)).is_ok());
    let mut wrong = server;
    wrong[0] ^= 0x01;
    let err = super::check_expected_peer(&server, Some(wrong)).unwrap_err();
    assert!(err.contains("expected node"), "{err}");

    let (mut cs, mut ss) = UnixStream::pair().unwrap();
    let srv = thread::spawn(move || {
        let mut p = Params::new(DOM, "rexexec");
        p.framing = Framing::Ninep;
        p.expected_peer_node = Some([0x55; 16]);
        handshake_with(&mut ss, server_core(None), Role::Server, &p)
    });
    let keyspec = format!("node={}", server_node());
    let mut p = Params::new(DOM, "rexexec");
    p.framing = Framing::Ninep;
    p.keyspec = &keyspec;
    p.expected_peer_node = Some([0x55; 16]);
    let client = handshake_with(&mut cs, client_core(DOM, 3), Role::Client, &p);
    assert!(client.err().expect("client refuses wrong node").contains("expected node"));
    assert!(srv.join().unwrap().err().expect("server refuses wrong node").contains("expected node"));
}

struct SealedFs {
    data: Vec<u8>,
}

impl r9_9p::Handler for SealedFs {
    type Aux = u64;

    fn attach(
        &mut self,
        fid: &mut r9_9p::Fid<u64>,
        _uname: &[u8],
        _aname: &[u8],
    ) -> r9_9p::Result<r9_9p::Qid> {
        fid.aux = Some(1);
        Ok(r9_9p::Qid::new(r9_9p::Qid::QTDIR, 0, 1))
    }

    fn clone(&mut self, from: &r9_9p::Fid<u64>, to: &mut r9_9p::Fid<u64>) -> r9_9p::Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(
        &mut self,
        fid: &mut r9_9p::Fid<u64>,
        name: &[u8],
    ) -> r9_9p::Result<r9_9p::Qid> {
        if name == b"spec.txt" {
            fid.aux = Some(2);
            Ok(r9_9p::Qid::new(r9_9p::Qid::QTFILE, 0, 2))
        } else {
            Err("file does not exist".into())
        }
    }

    fn read(
        &mut self,
        fid: &mut r9_9p::Fid<u64>,
        offset: i64,
        buf: &mut [u8],
    ) -> r9_9p::Result<usize> {
        if fid.aux != Some(2) {
            return Ok(0);
        }
        let start = (offset.max(0) as usize).min(self.data.len());
        let n = (self.data.len() - start).min(buf.len());
        buf[..n].copy_from_slice(&self.data[start..start + n]);
        Ok(n)
    }

    fn write(
        &mut self,
        _fid: &mut r9_9p::Fid<u64>,
        _offset: i64,
        _data: &[u8],
    ) -> r9_9p::Result<u32> {
        Err("read only".into())
    }

    fn stat(&mut self, fid: &r9_9p::Fid<u64>) -> r9_9p::Result<r9_9p::Stat> {
        Ok(r9_9p::Stat {
            qid: r9_9p::Qid::new(r9_9p::Qid::QTFILE, 0, fid.aux.unwrap_or(1)),
            mode: 0o644,
            length: self.data.len() as i64,
            name: b"spec.txt".to_vec(),
            ..r9_9p::Stat::default()
        })
    }
}

#[test]
fn sealed_ninep_responder_serves_a_console_over_the_sealed_duplex() {
    let (c, s, cs, ss) =
        run(Framing::Ninep, client_core(DOM, 3), DOM, server_core(None), "rexexec", 0);
    let client = c.expect("client handshake");
    let server = s.expect("server handshake");
    let msize = client.msize;
    assert_eq!(client.identity.peer_node_id, super::parse_node_id_hex(&server_node()).unwrap());
    assert_ne!(server.identity.peer_node_id, super::parse_node_id_hex(&server_node()).unwrap());
    let client_duplex = client.sealed_duplex(cs.try_clone().unwrap(), cs);
    let server_duplex = server.sealed_duplex(ss.try_clone().unwrap(), ss);
    let join = thread::spawn(move || {
        let mut server_duplex = server_duplex;
        let mut fs = SealedFs { data: b"sealed-spec-body".to_vec() };
        r9_9p::serve_with_msize(&mut server_duplex, &mut fs, msize).expect("sealed serve");
    });
    let mut client = r9_9p::client::Client::from_session(client_duplex, msize);
    assert_eq!(client.session_msize(), msize);
    let qid = client.attach(1, "native:1001", "").expect("attach over sealed");
    assert!(qid.is_dir());
    client.walk(1, 2, &["spec.txt"]).expect("walk over sealed");
    client.open(2, r9_9p::OREAD).expect("open over sealed");
    assert_eq!(client.read(2, 0, 512).expect("read over sealed"), b"sealed-spec-body");
    let st = client.stat(2).expect("stat over sealed");
    assert_eq!(st.name, b"spec.txt");
    assert_eq!(st.length, 16);
    client.clunk(2).expect("clunk over sealed");
    drop(client);
    join.join().expect("server thread");
}

#[test]
fn the_ninep_responder_refuses_plain_9p2000_before_factotum() {
    use r9_9p::{Msg, NOTAG, read_message, write_message};
    let (mut client, mut server) = UnixStream::pair().unwrap();
    let join = thread::spawn(move || {
        let mut p = Params::new(DOM, "rexexec");
        p.framing = Framing::Ninep;
        handshake_with(&mut server, server_core(None), Role::Server, &p)
    });
    let plain = Msg::Tversion {
        tag: NOTAG,
        msize: 8192,
        version: b"9P2000".to_vec(),
    }
    .to_vec()
    .unwrap();
    write_message(&mut client, &plain).unwrap();
    let err = join.join().unwrap().err().expect("plain 9P2000 refused");
    assert!(err.contains("9P2000.aead"), "{err}");
    assert!(read_message(&mut client, 8192).unwrap().is_none(), "no plain reply");
}

#[test]
fn ninep_framing_refuses_other_domain_service_wrong_ca_and_revocation() {
    for framing in [Framing::Raw, Framing::Ninep] {
        let (c, s, _, _) = run(
            framing,
            client_core("other.dom", 3),
            "other.dom",
            server_core(None),
            "rexexec",
            0,
        );
        assert!(s.is_err(), "{framing:?}: other domain");
        assert!(c.is_err(), "{framing:?}: other domain client");

        let (c, s, _, _) =
            run(framing, client_core(DOM, 3), DOM, server_core(None), "telnet", 0);
        assert!(s.err().unwrap().contains("telnet"), "{framing:?}");
        assert!(c.is_err());

        let (c, s, _, _) =
            run(framing, client_core(DOM, 3), DOM, server_core(Some(9)), "rexexec", 0);
        assert!(s.err().is_some(), "{framing:?}: revoked");
        assert!(c.is_err(), "{framing:?}: revoked client");

        let (c, s, _, _) = run(
            framing,
            client_core_wrong_ca(DOM, 3),
            DOM,
            server_core(None),
            "rexexec",
            0,
        );
        assert!(s.is_err(), "{framing:?}: wrong CA");
        assert!(c.is_err(), "{framing:?}: wrong CA client");
    }
}

fn client_core_wrong_ca(dom: &str, groups: u64) -> Core {
    let pubkey = X25519.pubkey_from_secret(&CLIENT_SEED);
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = CertFlags::NODE | CertFlags::USER;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = 100u16.to_le_bytes();
    cert.issuer_key_id_le = 1u16.to_le_bytes();
    cert.serial_id_le = 9u32.to_le_bytes();
    cert.principal_uid_le = 1001u32.to_le_bytes();
    cert.groups_mask_le = groups.to_le_bytes();
    cert.domain_hash = hash_auth_domain(dom);
    cert.node_id = node_id_from_pubkey(&pubkey);
    cert.static_x25519_pub = pubkey;
    cert.sign_in_place(&DalekEd25519, &[0x99u8; 32]);
    let mut c = Core::new(0x8765_4321);
    c.ctl(&format!(
        "key proto=mesh_id role=client dom={dom} !priv={} cert={}",
        hex(&CLIENT_SEED),
        hex(&cert.to_bytes())
    ));
    c.ctl(&format!(
        "key proto=mesh_peer dom={dom} node={} rs={} !psk={}",
        server_node(),
        hex(&X25519.pubkey_from_secret(&SERVER_SEED)),
        hex(&PSK)
    ));
    c
}
