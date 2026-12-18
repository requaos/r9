//! The full in-process `r9cpu` reverse-mount: plain bootstrap, sealed
//! `/mnt/cpu` clone, generation-1 role inversion and a live `/mnt/term`
//! device session driven through the `#|` bridge.

#![forbid(unsafe_code)]

use std::fs::File;
use std::net::{TcpListener, TcpStream};
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};
use std::thread;

use cpusrv::bootstrap_srv::{
    AuthenticatedClientIdentity, FactotumPeer, FactotumRpc, run_responder_phase1,
};
use cpusrv::gen1_bridge::{ActiveCapEntry, Gen1TermBridge, StreamTermPipe};
use cpusrv::sealed_session::{SealedCpuSession, SessionError};
use crypto::cert::{
    CertError, CertFlags, CrlChecker, DalekEd25519, Ed25519Signer, InlineAuthorityDir,
    MESH_CERT_VERSION, MeshCert, NoRevocations, RoaringCrl, RoaringSet, authority_binding_id,
    hash_auth_domain,
};
use crypto::lane::{Direction, MeshLane};
use crypto::noise_ik::{
    AUTH_FLAG_HAS_CERT, CapGrant, ClientAuthPayload, Dh25519 as _, InitiatorHandshake, MSG1_LEN,
    ResponderHandshake, X25519, node_id_from_pubkey,
};
use r9_9p::{Msg, NOFID, NOTAG, ORDWR, read_message, write_message};
use r9term_draw::Point;
use r9term_draw::chord::InlinePacketBatch;
use r9term_proto::handshake::{
    NOISE_PROLOGUE, R9CpuBootstrapDriver, TerminalDialCredentials, verify_dial_credentials,
};
use r9term_proto::mux::{MuxError, SealedAeadMux, read_lane_frame, write_lane_frame};
use r9term_vfs::devs::{PlatformHost, SafEntryMeta, SensorSnapshot};
use r9term_vfs::server::Term9pServer;
use r9term_vfs::session::TermSession;

const ROOT_SEED: [u8; 32] = [0x11; 32];
const SUB_SEED: [u8; 32] = [0x12; 32];
const SUB_STATIC: [u8; 32] = [0x13; 32];
const CLIENT_STATIC: [u8; 32] = [0x01; 32];
const CLIENT_EPHEM: [u8; 32] = [0x02; 32];
const SERVER_STATIC: [u8; 32] = [0x03; 32];
const SERVER_EPHEM: [u8; 32] = [0x04; 32];
const PSK: [u8; 32] = [0x09; 32];
const DOMAIN: &str = "lab.r9";
const EPOCH: u16 = 4;
const LEAF_SERIAL: u32 = 701;
const PARENT_SERIAL: u32 = 501;
const PARENT_UID: u32 = 1006;
const USER_UID: u32 = 1001;
const CAP_TOKEN: [u8; 32] = [0x33; 32];

#[derive(Clone)]
struct Fixtures {
    dir: InlineAuthorityDir,
    user_cert: MeshCert,
    edge_cert: MeshCert,
}

#[allow(clippy::too_many_arguments)]
fn mint(
    issuer_seed: &[u8; 32],
    issuer_kid: u16,
    serial: u32,
    uid: u32,
    flags: u8,
    groups: u64,
    public: [u8; 32],
    binding: Option<&[u8; 32]>,
) -> MeshCert {
    let mut cert = MeshCert::empty();
    cert.version = MESH_CERT_VERSION;
    cert.cert_flags = flags;
    cert.valid_from_epoch_le = 1u16.to_le_bytes();
    cert.expires_epoch_le = 100u16.to_le_bytes();
    cert.issuer_key_id_le = issuer_kid.to_le_bytes();
    cert.serial_id_le = serial.to_le_bytes();
    cert.principal_uid_le = uid.to_le_bytes();
    cert.groups_mask_le = groups.to_le_bytes();
    cert.domain_hash = hash_auth_domain(DOMAIN);
    cert.node_id = match binding {
        Some(sign_pub) => authority_binding_id(&public, sign_pub),
        None => node_id_from_pubkey(&public),
    };
    cert.static_x25519_pub = public;
    cert.sign_in_place(&DalekEd25519, issuer_seed);
    cert
}

fn fixtures() -> Fixtures {
    let root_pub = DalekEd25519.pubkey_from_seed(&ROOT_SEED);
    let sub_ed_pub = DalekEd25519.pubkey_from_seed(&SUB_SEED);
    let sub_static_pub = X25519.pubkey_from_secret(&SUB_STATIC);
    let sub_cert = mint(
        &ROOT_SEED,
        1,
        PARENT_SERIAL,
        PARENT_UID,
        CertFlags::AUTHORITY,
        u64::MAX,
        sub_static_pub,
        Some(&sub_ed_pub),
    );
    let client_pub = X25519.pubkey_from_secret(&CLIENT_STATIC);
    let server_pub = X25519.pubkey_from_secret(&SERVER_STATIC);
    let user_cert = mint(
        &SUB_SEED,
        2,
        LEAF_SERIAL,
        USER_UID,
        CertFlags::NODE | CertFlags::USER,
        0x05,
        client_pub,
        None,
    );
    let edge_cert = mint(&ROOT_SEED, 1, 7, 0, CertFlags::NODE, 0, server_pub, None);
    Fixtures {
        dir: InlineAuthorityDir {
            root_kid: 1,
            root_ed25519_pub: root_pub,
            delegated: Some((2, sub_cert, sub_ed_pub)),
        },
        user_cert,
        edge_cert,
    }
}

fn creds(fx: &Fixtures) -> TerminalDialCredentials {
    TerminalDialCredentials {
        domain: DOMAIN.to_string(),
        uname: USER_UID.to_string(),
        remote_cmd: "rio".to_string(),
        local_static_priv: CLIENT_STATIC,
        psk: PSK,
        ephemeral_secret: CLIENT_EPHEM,
        nonce_salt: [0x0A; 8],
        user_cert: fx.user_cert,
        edge_cert: fx.edge_cert,
        trust_dir: fx.dir,
        observed_epoch: EPOCH,
        requested_msize: 65_536,
    }
}

#[derive(Clone, Default)]
struct CrlHandle {
    serials: Arc<Mutex<Vec<u32>>>,
    uids: Arc<Mutex<Vec<u32>>>,
    floor: u16,
}

impl CrlHandle {
    fn revoke_serial(&self, serial: u32) {
        self.serials.lock().expect("crl").push(serial);
    }
}

impl CrlChecker for CrlHandle {
    fn min_valid_epoch(&self) -> u16 {
        self.floor
    }

    fn is_serial_revoked(&self, serial_id: u32) -> bool {
        self.serials.lock().expect("crl").contains(&serial_id)
    }

    fn is_principal_revoked(&self, principal_uid: u32) -> bool {
        self.uids.lock().expect("crl").contains(&principal_uid)
    }
}

struct MockFactotum<C: CrlChecker> {
    responder: Option<ResponderHandshake>,
    dir: InlineAuthorityDir,
    crl: Arc<C>,
    done: Option<([u8; 32], AuthenticatedClientIdentity)>,
    uid: Option<u32>,
}

impl<C: CrlChecker> MockFactotum<C> {
    fn new(dir: InlineAuthorityDir, crl: Arc<C>) -> Self {
        Self { responder: None, dir, crl, done: None, uid: None }
    }
}

impl<C: CrlChecker> FactotumRpc for MockFactotum<C> {
    fn start_server(&mut self, domain: &str) -> Result<(), String> {
        if domain != DOMAIN {
            return Err("wrong domain".into());
        }
        self.responder = Some(ResponderHandshake::new(
            &X25519,
            NOISE_PROLOGUE,
            SERVER_STATIC,
            SERVER_EPHEM,
            PSK,
        ));
        Ok(())
    }

    fn write_msg1(&mut self, msg1: &[u8]) -> Result<[u8; 112], String> {
        let responder = self.responder.as_mut().ok_or("not started")?;
        let (peer, auth, _) =
            responder.read_msg1_chained(&X25519, msg1).map_err(|e| format!("{e:?}"))?;
        let user = auth
            .cert
            .verify_chain(
                &DalekEd25519,
                &*self.crl,
                &self.dir,
                &hash_auth_domain(DOMAIN),
                CertFlags::NODE | CertFlags::USER,
                EPOCH,
                Some(&peer),
            )
            .map_err(|e| format!("{e:?}"))?;
        let grant = CapGrant {
            cap_token: CAP_TOKEN,
            principal_uid_le: user.principal_uid.to_le_bytes(),
            cert_serial_le: user.leaf_serial.to_le_bytes(),
            groups_mask_le: user.effective_groups_mask.to_le_bytes(),
        };
        let mut msg2 = [0u8; 112];
        let responder = self.responder.take().expect("started");
        let outcome =
            responder.write_msg2(&X25519, &grant, &mut msg2).map_err(|e| format!("{e:?}"))?;
        self.done = Some((
            *outcome.session_secret,
            AuthenticatedClientIdentity {
                cap_token: grant.cap_token,
                peer_node_id: node_id_from_pubkey(&peer),
                principal_uid: user.principal_uid,
                leaf_serial: user.leaf_serial,
                delegated_parent_serial: user.delegated_parent_serial,
                delegated_parent_uid: user.delegated_parent_uid,
                groups_mask: user.effective_groups_mask,
                server_epoch: EPOCH,
                cert_flags: auth.cert.cert_flags,
            },
        ));
        Ok(msg2)
    }

    fn read_done(&mut self) -> Result<([u8; 32], AuthenticatedClientIdentity), String> {
        let done = self.done.take().ok_or_else(|| "no done grant".to_string())?;
        self.uid = Some(done.1.principal_uid);
        Ok(done)
    }

    fn peer(&mut self) -> Result<FactotumPeer, String> {
        let name = self.uid.map(|u| u.to_string());
        Ok(FactotumPeer { name, ..FactotumPeer::default() })
    }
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
    parent_serial: u32,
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
    crl: RoaringCrl,
) -> Result<ServerReport, String> {
    let (mut conn, _) = listener.accept().map_err(|e| format!("accept: {e}"))?;
    let mut factotum = MockFactotum::new(fx.dir, Arc::new(crl.clone()));
    let outcome = run_responder_phase1(&mut conn, &mut factotum, DOMAIN, 65_536, 0x05, EPOCH)
        .map_err(|e| format!("phase1: {e}"))?;
    let session = SealedCpuSession::new(outcome);
    let cutover =
        session.run_phase2(&mut conn, &crl, 1_000).map_err(|e| format!("phase2: {e:?}"))?;
    let report = ServerReport {
        generation: cutover.mux.generation(),
        tx_direction: cutover.mux.tx_direction(),
        rx_direction: cutover.mux.rx_direction(),
        expected_term_cap: cutover.expected_term_cap,
        parent_serial: cutover.cap.delegated_parent_serial,
        frames: (0, 0),
    };
    let mut bridge = Gen1TermBridge::new(
        cutover.mux,
        cutover.cap,
        cutover.expected_term_cap,
        StreamTermPipe::new(pipe),
        0,
    );
    bridge.serve_loop(&mut conn, &crl).map_err(|e| format!("bridge: {e:?}"))?;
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
        // r8g8b8a8 in Plan 9 memory order: A,B,G,R.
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
    let crl = RoaringCrl::default();
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let addr = listener.local_addr().expect("addr");
    let (bridge_pipe, mut child_pipe) = UnixStream::pair().expect("pipe pair");
    let server_fx = fx.clone();
    let server_crl = crl.clone();
    let server = thread::spawn(move || run_server(listener, bridge_pipe, server_fx, server_crl));

    let mut conn = TcpStream::connect(addr).expect("connect");
    let session = R9CpuBootstrapDriver::run(creds(&fx), &crl, &mut conn).expect("driver");
    assert_eq!(session.mux.generation(), 1);
    assert_eq!(session.mux.tx_direction(), Direction::ClientToServer);
    assert_eq!(session.mux.rx_direction(), Direction::ServerToClient);
    assert_eq!(session.cpu_session_id, 1);
    assert_eq!(session.server_epoch, EPOCH);
    assert!(matches!(
        session.identity,
        r9term_proto::handshake::TerminalIdentity::Legacy { uid: USER_UID, .. }
    ));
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
    for revoked in [LEAF_SERIAL, PARENT_SERIAL] {
        let fx = fixtures();
        let crl = RoaringCrl {
            serials: RoaringSet::from_values([revoked]),
            uids: RoaringSet::new(),
            min_valid_epoch: 1,
        };
        let mut initiator = InitiatorHandshake::new(
            &X25519,
            NOISE_PROLOGUE,
            CLIENT_STATIC,
            CLIENT_EPHEM,
            fx.edge_cert.static_x25519_pub,
            PSK,
        );
        let auth = ClientAuthPayload {
            auth_flags: AUTH_FLAG_HAS_CERT,
            reserved: [0; 3],
            client_epoch_le: EPOCH.to_le_bytes(),
            mount_flags_le: [0; 2],
            nonce_salt: [0x0A; 8],
            cert: fx.user_cert,
        };
        let mut msg1 = [0u8; MSG1_LEN];
        initiator.write_msg1(&X25519, &auth, &mut msg1).expect("msg1");
        let mut responder =
            ResponderHandshake::new(&X25519, NOISE_PROLOGUE, SERVER_STATIC, SERVER_EPHEM, PSK);
        let (peer, received) = responder.read_msg1(&X25519, &msg1).expect("read msg1");
        let error = received
            .cert
            .verify_chain(
                &DalekEd25519,
                &crl,
                &fx.dir,
                &hash_auth_domain(DOMAIN),
                CertFlags::NODE | CertFlags::USER,
                EPOCH,
                Some(&peer),
            )
            .expect_err("revoked chain");
        assert_eq!(error, CertError::RevokedSerial(revoked));
        assert!(verify_dial_credentials(&creds(&fx), &crl, EPOCH).is_err());
    }
}

#[test]
fn revoking_the_parent_at_cutover_aborts_phase2() {
    let fx = fixtures();
    let crl = Arc::new(CrlHandle::default());
    let listener = TcpListener::bind("127.0.0.1:0").expect("listener");
    let addr = listener.local_addr().expect("addr");
    let server_fx = fx.clone();
    let server_crl = Arc::clone(&crl);
    let server = thread::spawn(move || -> Result<(), String> {
        let (mut conn, _) = listener.accept().map_err(|e| format!("accept: {e}"))?;
        let mut factotum = MockFactotum::new(server_fx.dir, Arc::clone(&server_crl));
        let outcome = run_responder_phase1(&mut conn, &mut factotum, DOMAIN, 65_536, 0x05, EPOCH)
            .map_err(|e| format!("phase1: {e}"))?;
        server_crl.revoke_serial(PARENT_SERIAL);
        let session = SealedCpuSession::new(outcome);
        match session.run_phase2(&mut conn, &*server_crl, 1_000) {
            Err(SessionError::Revoked) => Ok(()),
            Ok(_) => Err("phase2 survived a revoked parent".to_string()),
            Err(other) => Err(format!("phase2 refused with {other:?}")),
        }
    });

    let mut conn = TcpStream::connect(addr).expect("connect");
    let session = R9CpuBootstrapDriver::run(creds(&fx), &*crl, &mut conn);
    assert!(session.is_ok(), "the client completes its own cutover before the server's check");
    drop(conn);
    drop(session);
    assert_eq!(server.join().expect("server thread"), Ok(()));
}

#[test]
fn active_capability_carries_the_delegated_ancestry() {
    let fx = fixtures();
    let cap = ActiveCapEntry {
        cap_token: CAP_TOKEN,
        principal_uid: USER_UID,
        cert_serial: LEAF_SERIAL,
        delegated_parent_serial: PARENT_SERIAL,
        delegated_parent_uid: PARENT_UID,
        groups_mask: 0x05,
    };
    assert!(cpusrv::gen1_bridge::verify_active_cap_entry(&NoRevocations, &cap).is_some());
    assert!(fx.dir.delegated.is_some());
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

    // A tampered Header MAC is refused.
    let (mut client, mut server) = mux_pair();
    let mut packet = seal_frame(&mut client, MeshLane::Metadata, 116, &[1, 0, 0, 0]);
    packet[6] ^= 1;
    write_lane_frame(&mut client_side, MeshLane::Metadata, &packet).expect("write");
    let (lane, mut received) = read_frame(&mut server_side);
    expect_open_error(server.open(lane, &mut received), MuxError::HeaderMacMismatch);
    assert!(server.is_closed());

    // A tampered Payload MAC is refused.
    let (mut client, mut server) = mux_pair();
    let mut body = [7; 64];
    body[12..16].copy_from_slice(&48u32.to_le_bytes());
    let mut packet = seal_frame(&mut client, MeshLane::BulkPage, 118, &body);
    *packet.last_mut().expect("payload") ^= 0x80;
    write_lane_frame(&mut client_side, MeshLane::BulkPage, &packet).expect("write");
    let (lane, mut received) = read_frame(&mut server_side);
    expect_open_error(server.open(lane, &mut received), MuxError::PayloadMacMismatch);
    assert!(server.is_closed());

    // A replayed sequence number is refused.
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
