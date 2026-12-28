//! The full in-process `r9cpu` reverse-mount: canonical raw bootstrap, sealed
//! `/mnt/cpu` clone, generation-1 role inversion and a live `/mnt/term`
//! device session driven through the `#|` bridge.

#![forbid(unsafe_code)]

use std::fs::File;
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use cpusrv::gen1_bridge::{
    ActiveCapEntry, Gen1TermBridge, StreamTermPipe, verify_active_cap_entry,
};
use cpusrv::sealed_session::{SealedCpuSession, SessionError};
use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CredentialError,
    CrlFields, CrlState, Domain, FreshCrl, IssuerId, KeyId, ParsedCredential, Principal, RootPin,
    Serial, Subject, Uid, VerifiedCrl,
};
use crypto::key::{DalekEd25519, Ed25519Signer};
use crypto::lane::{Direction, MeshLane};
use crypto::noise_ik::{self, Dh25519, Local, Policy, Secret, Trust, X25519};
use ds::idset64::IdSet64;
use meshsession::segmented::{Body, Exchange, Kind, user_result};
use meshsession::AuthenticatedClientIdentity;
use r9_9p::{Msg, NOFID, NOTAG, ORDWR, read_message, write_message};
use r9term_draw::Point;
use r9term_draw::chord::InlinePacketBatch;
use r9term_proto::handshake::{
    EnrolledCredentials, TerminalIdentity, complete_sealed_bootstrap_ctl, reverse_ctl,
    run_enrolled_phase1,
};
use r9term_proto::mux::{MuxError, SealedAeadMux, read_lane_frame, write_lane_frame};
use r9term_vfs::devs::{PlatformHost, SafEntryMeta, SensorSnapshot};
use r9term_vfs::server::Term9pServer;
use r9term_vfs::session::TermSession;
use zeroize::Zeroizing;

const ROOT_SEED: [u8; 32] = [0x11; 32];
const SUB_SEED: [u8; 32] = [0x12; 32];
const SUB_STATIC: [u8; 32] = [0x13; 32];
const CLIENT_STATIC: [u8; 32] = [0x01; 32];
const CLIENT_EPHEM: [u8; 32] = [0x02; 32];
const SERVER_STATIC: [u8; 32] = [0x03; 32];
const SERVER_EPHEM: [u8; 32] = [0x04; 32];
const TOKEN_KEY: [u8; 32] = [0x05; 32];
const PSK: [u8; 32] = [0x09; 32];
const DOMAIN: &str = "lab.r9";
const EPOCH: u16 = 4;
const NOW: u64 = 1_000_000;
const LEAF_SERIAL: u64 = 701;
const PARENT_SERIAL: u64 = 501;
const USER_UID: u64 = 1001;
const CAP_TOKEN: [u8; 32] = [0x33; 32];

fn root_key() -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new([0x11; 16]).unwrap(),
        kid: KeyId::new(1).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(&ROOT_SEED),
    }
}

fn sub_key() -> AuthorityKey {
    AuthorityKey {
        issuer_id: IssuerId::new([0x22; 16]).unwrap(),
        kid: KeyId::new(2).unwrap(),
        ed25519_pub: DalekEd25519.pubkey_from_seed(&SUB_SEED),
    }
}

fn pin() -> RootPin {
    RootPin { domain: Domain::from_name(DOMAIN), key: root_key() }
}

fn groups(ids: &[u64]) -> IdSet64 {
    IdSet64::from_sorted_unique(ids).unwrap()
}

const GRANTS: [u64; 4] = [0, 1, 63, u64::MAX];

#[derive(Clone)]
struct Fixtures {
    user_cred: Vec<u8>,
    gateway_cred: Vec<u8>,
    leaf: CertificateRef,
    parent: CertificateRef,
}

fn fixtures() -> Fixtures {
    let domain = pin().domain;
    let parent_key = sub_key();
    let parent_fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: root_key().issuer_id,
            serial: Serial::new(PARENT_SERIAL).unwrap(),
        },
        issuer_kid: root_key().kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: X25519.pubkey_from_secret(&SUB_STATIC),
        beacon_signing_pub: [0; 32],
        subject: Subject::Authority(parent_key),
    };
    let parent =
        BundledCertificate::sign(parent_fields, &groups(&GRANTS), &ROOT_SEED).unwrap();
    let parent_ref = parent.certificate().fields.reference;

    let leaf_fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: parent_key.issuer_id,
            serial: Serial::new(LEAF_SERIAL).unwrap(),
        },
        issuer_kid: parent_key.kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: X25519.pubkey_from_secret(&CLIENT_STATIC),
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[0x77; 32]),
        subject: Subject::User(Uid::new(USER_UID).unwrap()),
    };
    let leaf = BundledCertificate::sign(leaf_fields, &groups(&GRANTS), &SUB_SEED).expect("leaf");
    let leaf_ref = leaf.certificate().fields.reference;
    let user_cred =
        ParsedCredential::new(leaf, Some(parent)).unwrap().to_bytes().unwrap();

    let gateway_fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: root_key().issuer_id,
            serial: Serial::new(7).unwrap(),
        },
        issuer_kid: root_key().kid,
        valid_from: 1,
        expires: 100,
        static_x25519_pub: X25519.pubkey_from_secret(&SERVER_STATIC),
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[0x88; 32]),
        subject: Subject::Node,
    };
    let gateway = BundledCertificate::sign(gateway_fields, &groups(&[]), &ROOT_SEED).unwrap();
    let gateway_cred = ParsedCredential::new(gateway, None).unwrap().to_bytes().unwrap();
    Fixtures { user_cred, gateway_cred, leaf: leaf_ref, parent: parent_ref }
}

fn creds(fx: &Fixtures) -> EnrolledCredentials {
    EnrolledCredentials {
        domain: DOMAIN.to_string(),
        uname: USER_UID.to_string(),
        local_static_priv: CLIENT_STATIC,
        psk: PSK,
        ephemeral_secret: CLIENT_EPHEM,
        nonce_salt: [0x0A; 8],
        user_cred: fx.user_cred.clone(),
        gateway_cred: fx.gateway_cred.clone(),
        root: pin(),
        server_pub: X25519.pubkey_from_secret(&SERVER_STATIC),
        observed_epoch: EPOCH,
        requested_msize: 65_536,
    }
}

struct TestCrl {
    state: CrlState,
}

impl TestCrl {
    fn new(revoked: &[CertificateRef], uids: &[u64]) -> Self {
        let mut by_issuer = std::collections::BTreeMap::<IssuerId, Vec<u64>>::new();
        for reference in revoked {
            by_issuer.entry(reference.issuer_id).or_default().push(reference.serial.get());
        }
        let mut owners = Vec::new();
        let mut sets = Vec::new();
        for (issuer, mut serials) in by_issuer {
            serials.sort_unstable();
            serials.dedup();
            owners.push(issuer);
            sets.push(IdSet64::from_sorted_unique(&serials).unwrap());
        }
        let issuers: Vec<_> = owners.iter().copied().zip(sets.iter()).collect();
        let uid_set = IdSet64::from_sorted_unique(uids).unwrap();
        let raw = CrlFields { seq: 1, current_epoch: EPOCH, min_valid_epoch: 1 }
            .sign(&pin(), &uid_set, &issuers, &ROOT_SEED)
            .unwrap();
        let verified = VerifiedCrl::verify(&raw, &pin(), NOW).unwrap();
        Self { state: CrlState::restore(verified) }
    }

    fn fresh(&self) -> FreshCrl<'_> {
        self.state.fresh(NOW).unwrap()
    }
}

fn server_phase1(
    conn: &mut TcpStream,
    fx: &Fixtures,
    crl: &TestCrl,
) -> Result<(AuthenticatedClientIdentity, Zeroizing<[u8; 32]>, [u8; 32], String), String> {
    let stop = AtomicBool::new(false);
    let exchange = Exchange::new(conn, Instant::now() + Duration::from_secs(15), &stop);
    let (result, h0) = exchange.raw_server(|service, user, msg1| {
        if service != "/mnt/cpu" {
            return Err("wrong service".into());
        }
        let server = noise_ik::Server {
            local: Local {
                secret: &SERVER_STATIC,
                psk: &PSK,
                credential: &fx.gateway_cred,
                trust: Trust { pin: &pin(), crl: &crl.state, epoch_floor: 1 },
            },
            foreign: None,
            policy: Policy { domain: pin().domain, sequence: 1, provider_slot: 0 },
        };
        let (msg2, done) = server
            .respond(
                NOW,
                Secret::new(SERVER_EPHEM),
                Secret::new(TOKEN_KEY),
                msg1,
                |request| {
                    let peer = request.peer();
                    let origin = peer.principal();
                    let certs = (
                        peer.leaf().fields.reference,
                        peer.authority().map(|c| c.fields.reference),
                    );
                    let granted = peer.granted_groups();
                    let effective = granted.clone();
                    request.allow(origin, certs, 0, 1, (pin().domain, &effective))
                },
            )
            .map_err(|e| format!("noise: {e:?}"))?;
        let mut done_body = Vec::new();
        done_body.extend_from_slice(&*done.outcome.session_secret);
        done_body.extend_from_slice(done.outcome.token());
        done_body.extend_from_slice(&done.outcome.peer_node_id());
        done_body.extend_from_slice(done.outcome.grant());
        done_body.extend_from_slice(done.peer_credential());
        let done_body = Body::new(Kind::ServerDone, done_body)?;
        let parsed = user_result(&done_body)?;
        let identity = parsed.identity.clone();
        let secret = Zeroizing::new(*parsed.session_secret);
        Ok((Body::new(Kind::Msg2, msg2)?, (identity, secret, user.to_string())))
    })?;
    let (identity, secret, uname) = result;
    Ok((identity, secret, h0, uname))
}

struct FakeHost {
    clipboard: Arc<Mutex<String>>,
}

impl PlatformHost for FakeHost {
    fn get_clipboard(&self) -> Result<String, &'static str> {
        Ok(self.clipboard.lock().expect("clipboard").clone())
    }

    fn set_clipboard(&self, text: &str) -> Result<(), &'static str> {
        *self.clipboard.lock().expect("clipboard") = text.to_string();
        Ok(())
    }

    fn stat_saf_path(&self, rel_path: &str) -> Result<SafEntryMeta, &'static str> {
        Ok(SafEntryMeta {
            name: rel_path.rsplit('/').next().unwrap_or("").to_string(),
            is_dir: false,
            size: 0,
            mtime_sec: 0,
            qid_hash: 1,
        })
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
        File::open("/dev/null").map(Into::into).map_err(|_| "no /dev/null")
    }

    fn read_sensors(&self) -> SensorSnapshot {
        SensorSnapshot::default()
    }

    fn capture_jpeg(&self, _lens: &str) -> Result<Vec<u8>, &'static str> {
        Ok(Vec::new())
    }

    fn scan_qr_once(&self) -> Result<String, &'static str> {
        Ok(String::new())
    }

    fn post_notification(&self, _title: &str, _body: &str) -> Result<(), &'static str> {
        Ok(())
    }

    fn launch_intent_uri(&self, _uri_or_mime: &str) -> Result<(), &'static str> {
        Ok(())
    }
}

struct ServerReport {
    generation: u32,
    tx_direction: Direction,
    rx_direction: Direction,
    expected_term_cap: [u8; 32],
    parent_serial: u64,
    frames: (u64, u64),
}

struct TermReport {
    lanes: [u64; 3],
    image_one: [u8; 4],
    image_two: [u8; 4],
}

fn run_server(
    listener: TcpListener,
    pipe: UnixStream,
    fx: Fixtures,
) -> Result<ServerReport, String> {
    let (mut conn, _) = listener.accept().map_err(|e| format!("accept: {e}"))?;
    let crl = TestCrl::new(&[], &[]);
    let (identity, secret, h0, uname) = server_phase1(&mut conn, &fx, &crl)?;
    let session = SealedCpuSession::new(secret, h0, 65_536, uname, identity);
    let fresh = crl.fresh();
    let cutover =
        session.run_phase2(&mut conn, &fresh, NOW).map_err(|e| format!("phase2: {e:?}"))?;
    let report = ServerReport {
        generation: cutover.mux.generation(),
        tx_direction: cutover.mux.tx_direction(),
        rx_direction: cutover.mux.rx_direction(),
        expected_term_cap: cutover.expected_term_cap,
        parent_serial: cutover.cap.parent.map_or(0, |p| p.serial.get()),
        frames: (0, 0),
    };
    let mut bridge = Gen1TermBridge::new(
        cutover.mux,
        cutover.cap,
        cutover.expected_term_cap,
        StreamTermPipe::new(pipe),
        0,
    );
    bridge.serve_loop(&mut conn, &fresh).map_err(|e| format!("bridge: {e:?}"))?;
    Ok(ServerReport { frames: bridge.frames(), ..report })
}

fn rpc(pipe: &mut UnixStream, msg: Msg) -> Msg {
    let bytes = msg.to_vec().expect("encode");
    write_message(pipe, &bytes).expect("write local frame");
    let reply = read_message(pipe, 65_536).expect("read local frame").expect("eof");
    let (reply, _) = Msg::decode(&reply).expect("decode reply");
    if let Msg::Rerror { ename, .. } = &reply {
        panic!("Rerror: {}", String::from_utf8_lossy(ename));
    }
    reply
}

fn attach(pipe: &mut UnixStream) {
    let reply = rpc(
        pipe,
        Msg::Tattach { tag: 1, fid: 1, afid: NOFID, uname: b"alice".to_vec(), aname: b"".to_vec() },
    );
    assert!(matches!(reply, Msg::Rattach { .. }));
}

fn walk(pipe: &mut UnixStream, fid: u32, newfid: u32, name: &[u8]) {
    let reply = rpc(pipe, Msg::Twalk { tag: 2, fid, newfid, wname: vec![name.to_vec()] });
    assert!(matches!(reply, Msg::Rwalk { .. }), "walk {}", String::from_utf8_lossy(name));
}

fn open(pipe: &mut UnixStream, fid: u32, mode: u8) {
    let reply = rpc(pipe, Msg::Topen { tag: 3, fid, mode });
    assert!(matches!(reply, Msg::Ropen { .. }));
}

fn write(pipe: &mut UnixStream, fid: u32, data: &[u8]) {
    let reply = rpc(pipe, Msg::Twrite { tag: 4, fid, offset: 0, data: data.to_vec() });
    assert!(matches!(reply, Msg::Rwrite { count, .. } if count as usize == data.len()));
}

fn read(pipe: &mut UnixStream, fid: u32, count: u32) -> Vec<u8> {
    let reply = rpc(pipe, Msg::Tread { tag: 5, fid, offset: 0, count });
    let Msg::Rread { data, .. } = reply else { panic!("expected Rread") };
    data
}

fn alloc_packet(id: u32, color: u32) -> Vec<u8> {
    let mut packet = vec![0u8; 51];
    packet[0] = b'b';
    packet[1..5].copy_from_slice(&id.to_le_bytes());
    packet[10..14].copy_from_slice(&r9term_draw::devdraw_srv::RGBA32.to_le_bytes());
    for (i, v) in [0i32, 0, 16, 16, 0, 0, 16, 16].iter().enumerate() {
        packet[15 + 4 * i..19 + 4 * i].copy_from_slice(&v.to_le_bytes());
    }
    packet[47..51].copy_from_slice(&color.to_le_bytes());
    packet
}

fn load_packet(id: u32) -> Vec<u8> {
    let mut packet = vec![0u8; 21 + 16 * 16 * 4];
    packet[0] = b'y';
    packet[1..5].copy_from_slice(&id.to_le_bytes());
    packet[13..17].copy_from_slice(&16i32.to_le_bytes());
    packet[17..21].copy_from_slice(&16i32.to_le_bytes());
    for pixel in packet[21..].chunks_exact_mut(4) {
        pixel.copy_from_slice(&[0xFF, 0x30, 0x20, 0x10]);
    }
    packet
}

fn draw_packet(dst: u32, src: u32) -> Vec<u8> {
    let mut packet = vec![0u8; 45];
    packet[0] = b'd';
    packet[1..5].copy_from_slice(&dst.to_le_bytes());
    packet[5..9].copy_from_slice(&src.to_le_bytes());
    packet[13..17].copy_from_slice(&0i32.to_le_bytes());
    packet[17..21].copy_from_slice(&0i32.to_le_bytes());
    packet[21..25].copy_from_slice(&16i32.to_le_bytes());
    packet[25..29].copy_from_slice(&16i32.to_le_bytes());
    packet[29..33].copy_from_slice(&0i32.to_le_bytes());
    packet[33..37].copy_from_slice(&0i32.to_le_bytes());
    packet
}

#[test]
fn full_reverse_mount_rasterizes_draw_serves_mouse_cons_and_snarf() {
    let fx = fixtures();
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let addr = listener.local_addr().expect("addr");
    let (bridge_pipe, mut child_pipe) = UnixStream::pair().expect("pipe pair");
    let server_fx = fx.clone();
    let server = thread::spawn(move || run_server(listener, bridge_pipe, server_fx));

    let mut conn = TcpStream::connect(addr).expect("connect");
    let secrets = run_enrolled_phase1(&creds(&fx), &mut conn).expect("phase1");
    assert_eq!(secrets.server_epoch, EPOCH);
    assert_eq!(secrets.uid, USER_UID);
    assert_eq!(secrets.serial, LEAF_SERIAL);
    assert_eq!(secrets.effective_groups, GRANTS.to_vec());
    let ctl = reverse_ctl(secrets.negotiated_msize, "rio").expect("ctl");
    let session =
        complete_sealed_bootstrap_ctl(&secrets, &USER_UID.to_string(), &ctl, &mut conn)
            .expect("bootstrap");
    assert_eq!(session.mux.generation(), 1);
    assert_eq!(session.mux.tx_direction(), Direction::ClientToServer);
    assert_eq!(session.mux.rx_direction(), Direction::ServerToClient);
    assert_eq!(session.cpu_session_id, 1);
    assert_eq!(session.server_epoch, EPOCH);
    assert!(matches!(session.identity, TerminalIdentity::Certified));
    let expected_cap = session.expected_term_cap;

    let clipboard = Arc::new(Mutex::new(String::new()));
    let host = FakeHost { clipboard: Arc::clone(&clipboard) };
    let term = thread::spawn(move || -> Result<TermReport, String> {
        let vfs = Term9pServer::new(host);
        let mut batch = InlinePacketBatch::empty();
        batch.push(r9term_draw::chord::Plan9MouseRecord::motion(Point::new(5, 6), 1, 7));
        vfs.input.push_mouse_batch(&batch);
        let mut term = TermSession::new(session, vfs);
        term.serve(&mut conn).map_err(|e| format!("term: {e:?}"))?;
        let one = term.vfs().draw().image(1).expect("image one");
        let two = term.vfs().draw().image(2).expect("image two");
        Ok(TermReport {
            lanes: term.lanes_seen(),
            image_one: one.pixels[..4].try_into().expect("4"),
            image_two: two.pixels[..4].try_into().expect("4"),
        })
    });

    let reply = rpc(
        &mut child_pipe,
        Msg::Tversion { tag: NOTAG, msize: 65_536, version: b"9P2000".to_vec() },
    );
    assert!(matches!(reply, Msg::Rversion { .. }));
    attach(&mut child_pipe);

    let reply = rpc(
        &mut child_pipe,
        Msg::Twalk { tag: 2, fid: 1, newfid: 2, wname: vec![b"dev".to_vec()] },
    );
    assert!(matches!(reply, Msg::Rwalk { .. }));
    walk(&mut child_pipe, 2, 3, b"draw");
    walk(&mut child_pipe, 3, 4, b"new");
    open(&mut child_pipe, 4, ORDWR);
    write(&mut child_pipe, 4, &alloc_packet(1, 0x1122_3344));
    write(&mut child_pipe, 4, &alloc_packet(2, 0x00FF_0000));
    write(&mut child_pipe, 4, &load_packet(1));
    write(&mut child_pipe, 4, &draw_packet(2, 1));
    write(&mut child_pipe, 4, b"v");
    assert_eq!(rpc(&mut child_pipe, Msg::Tclunk { tag: 6, fid: 4 }), Msg::Rclunk { tag: 6 });

    walk(&mut child_pipe, 1, 5, b"dev");
    walk(&mut child_pipe, 5, 6, b"mouse");
    open(&mut child_pipe, 6, 0);
    let mouse = read(&mut child_pipe, 6, 49);
    assert_eq!(mouse.len(), 49);
    assert_eq!(mouse[0], b'm');
    assert_eq!(rpc(&mut child_pipe, Msg::Tclunk { tag: 7, fid: 6 }), Msg::Rclunk { tag: 7 });

    walk(&mut child_pipe, 1, 7, b"dev");
    walk(&mut child_pipe, 7, 8, b"snarf");
    open(&mut child_pipe, 8, ORDWR);
    let mut snarf = vec![b'x'; 4095];
    snarf.extend_from_slice(&[0, 0]);
    write(&mut child_pipe, 8, &snarf);
    assert_eq!(clipboard.lock().expect("clipboard").as_bytes(), snarf);
    assert_eq!(rpc(&mut child_pipe, Msg::Tclunk { tag: 8, fid: 8 }), Msg::Rclunk { tag: 8 });

    walk(&mut child_pipe, 1, 9, b"dev");
    walk(&mut child_pipe, 9, 10, b"snarf");
    open(&mut child_pipe, 10, 0);
    assert_eq!(read(&mut child_pipe, 10, 8192), snarf);
    assert_eq!(rpc(&mut child_pipe, Msg::Tclunk { tag: 9, fid: 10 }), Msg::Rclunk { tag: 9 });

    walk(&mut child_pipe, 1, 11, b"dev");
    walk(&mut child_pipe, 11, 12, b"cons");
    open(&mut child_pipe, 12, ORDWR);
    write(&mut child_pipe, 12, b"hi cons");
    assert_eq!(read(&mut child_pipe, 12, 16), b"hi cons");
    assert_eq!(rpc(&mut child_pipe, Msg::Tclunk { tag: 10, fid: 12 }), Msg::Rclunk { tag: 10 });

    drop(child_pipe);
    let server = server.join().expect("server thread").expect("server run");
    let term = term.join().expect("term thread").expect("term run");

    assert_eq!(server.generation, 1);
    assert_eq!(server.tx_direction, Direction::ServerToClient);
    assert_eq!(server.rx_direction, Direction::ClientToServer);
    assert_eq!(server.expected_term_cap, expected_cap);
    assert_eq!(server.parent_serial, PARENT_SERIAL);
    assert!(server.frames.0 >= 15, "bridge forwarded {} requests", server.frames.0);
    assert!(term.lanes[1] > 0, "metadata lane carried the interactive traffic");
    assert!(term.lanes[2] > 0, "the 1 KiB draw upload used the bulk lane");
    assert_eq!(term.image_one, [0x10, 0x20, 0x30, 0xFF]);
    assert_eq!(term.image_two, [0x10, 0x20, 0x30, 0xFF]);
}

#[test]
fn revoked_leaf_and_parent_are_refused_at_the_chain() {
    let fx = fixtures();
    let public = X25519.pubkey_from_secret(&CLIENT_STATIC);
    for revoked in [fx.leaf, fx.parent] {
        let crl = TestCrl::new(&[revoked], &[]);
        let fresh = crl.fresh();
        let credential = ParsedCredential::from_bytes(&fx.user_cred).unwrap();
        let error = credential
            .verify(&pin(), &public, EPOCH, &fresh)
            .err()
            .expect("revoked chain");
        assert_eq!(error, CredentialError::RevokedCertificate(revoked));
    }
    let crl = TestCrl::new(&[], &[USER_UID]);
    let fresh = crl.fresh();
    let credential = ParsedCredential::from_bytes(&fx.user_cred).unwrap();
    let error = credential.verify(&pin(), &public, EPOCH, &fresh).err().expect("revoked uid");
    assert_eq!(error, CredentialError::RevokedUser(pin().domain, Uid::new(USER_UID).unwrap()));
}

#[test]
fn revoking_the_parent_at_cutover_aborts_phase2() {
    let fx = fixtures();
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let addr = listener.local_addr().expect("addr");
    let server_fx = fx.clone();
    let server = thread::spawn(move || -> Result<(), String> {
        let (mut conn, _) = listener.accept().map_err(|e| format!("accept: {e}"))?;
        let initial = TestCrl::new(&[], &[]);
        let (identity, secret, h0, uname) = server_phase1(&mut conn, &server_fx, &initial)?;
        let revoked = TestCrl::new(&[server_fx.parent], &[]);
        let session = SealedCpuSession::new(secret, h0, 65_536, uname, identity);
        let fresh = revoked.fresh();
        match session.run_phase2(&mut conn, &fresh, NOW) {
            Err(SessionError::Revoked) => Ok(()),
            Ok(_) => Err("phase2 survived a revoked parent".to_string()),
            Err(other) => Err(format!("phase2 refused with {other:?}")),
        }
    });

    let mut conn = TcpStream::connect(addr).expect("connect");
    let secrets = run_enrolled_phase1(&creds(&fx), &mut conn).expect("phase1");
    let ctl = reverse_ctl(secrets.negotiated_msize, "rio").expect("ctl");
    let session =
        complete_sealed_bootstrap_ctl(&secrets, &USER_UID.to_string(), &ctl, &mut conn);
    assert!(session.is_ok(), "the client completes its own cutover before the server's check");
    drop(conn);
    drop(session);
    assert_eq!(server.join().expect("server thread"), Ok(()));
}

#[test]
fn active_capability_carries_the_delegated_ancestry() {
    let fx = fixtures();
    let domain = pin().domain;
    let uid = Uid::new(USER_UID).unwrap();
    let id = AuthenticatedClientIdentity {
        cap_token: CAP_TOKEN,
        domain,
        issuer_id: sub_key().issuer_id,
        issuer_kid: sub_key().kid,
        serial: Serial::new(LEAF_SERIAL).unwrap(),
        leaf_serial: LEAF_SERIAL,
        uid: Some(uid),
        principal_uid: USER_UID,
        node_id: crypto::identity::NodeId([2; 16]),
        peer_node_id: crypto::identity::NodeId([2; 16]),
        principal: Principal::User(domain, uid),
        parent: Some(fx.parent),
        delegated_parent_serial: PARENT_SERIAL,
        serving_domain: domain,
        server_epoch: EPOCH,
        effective: groups(&GRANTS),
        effective_frame: Vec::new(),
        credential: fx.user_cred,
        cert_flags: 3,
    };
    let cap = ActiveCapEntry::from(&id);
    assert_eq!(cap.parent, Some(fx.parent));
    let empty = TestCrl::new(&[], &[]);
    assert!(verify_active_cap_entry(&empty.fresh(), &cap).is_some());
    let revoked = TestCrl::new(&[fx.parent], &[]);
    assert!(verify_active_cap_entry(&revoked.fresh(), &cap).is_none());
}

const MUX_SECRET: [u8; 32] = [0x44; 32];
const MUX_H0: [u8; 32] = [0x55; 32];

fn mux_pair() -> (SealedAeadMux, SealedAeadMux) {
    (
        SealedAeadMux::bootstrap(
            &MUX_SECRET,
            &MUX_H0,
            Direction::ClientToServer,
            Direction::ServerToClient,
            65_536,
            false,
        ),
        SealedAeadMux::bootstrap(
            &MUX_SECRET,
            &MUX_H0,
            Direction::ServerToClient,
            Direction::ClientToServer,
            65_536,
            false,
        ),
    )
}

fn seal_frame(client: &mut SealedAeadMux, lane: MeshLane, typ: u8, body: &[u8]) -> Vec<u8> {
    let mut packet = vec![0u8; 65_536];
    let n = client.seal(lane, typ, 1, [0; 8], 0, &[], body, &mut packet).expect("seal");
    packet.truncate(n);
    packet
}

fn read_frame(stream: &mut UnixStream) -> (MeshLane, Vec<u8>) {
    let mut received = vec![0u8; 65_536];
    let (lane, n) = read_lane_frame(stream, &mut received, 65_536).expect("read").expect("frame");
    received.truncate(n);
    (lane, received)
}

fn expect_open_error(
    result: Result<r9term_proto::mux::VerifiedFrame<'_>, MuxError>,
    want: MuxError,
) {
    match result {
        Ok(_) => panic!("expected {want:?}, got a verified frame"),
        Err(error) => assert_eq!(error, want),
    }
}

#[test]
fn tampered_macs_and_replayed_nonces_fail_closed_over_a_stream() {
    let (mut client_side, mut server_side) = UnixStream::pair().expect("pair");

    let (mut client, mut server) = mux_pair();
    let mut packet = seal_frame(&mut client, MeshLane::Metadata, 116, &[1, 0, 0, 0]);
    packet[6] ^= 1;
    write_lane_frame(&mut client_side, MeshLane::Metadata, &packet).expect("write");
    let (lane, mut received) = read_frame(&mut server_side);
    expect_open_error(server.open(lane, &mut received), MuxError::HeaderMacMismatch);
    assert!(server.is_closed());

    let (mut client, mut server) = mux_pair();
    let mut body = [7; 64];
    body[12..16].copy_from_slice(&48u32.to_le_bytes());
    let mut packet = seal_frame(&mut client, MeshLane::BulkPage, 118, &body);
    *packet.last_mut().expect("payload") ^= 0x80;
    write_lane_frame(&mut client_side, MeshLane::BulkPage, &packet).expect("write");
    let (lane, mut received) = read_frame(&mut server_side);
    expect_open_error(server.open(lane, &mut received), MuxError::PayloadMacMismatch);
    assert!(server.is_closed());

    let (mut client, mut server) = mux_pair();
    let packet = seal_frame(&mut client, MeshLane::Control, 108, &[3, 0]);
    write_lane_frame(&mut client_side, MeshLane::Control, &packet).expect("write");
    let (lane, mut received) = read_frame(&mut server_side);
    let replay = received.clone();
    server.open(lane, &mut received).expect("first open");
    expect_open_error(server.open(lane, &mut received), MuxError::ReplayOrOutOfOrder(0));
    assert!(server.is_closed());
    assert_eq!(replay, packet);
}
