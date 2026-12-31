//! P5A lease correctness and durable sync gates (locked spec §§7.1–7.3,
//! 6.3.3, 10; plan §10 P5A).

use std::collections::VecDeque;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

use crypto::key::Key;
use crypto::lane::MeshLane;
use ds::tpht::store::BoxedStore;
use port::callback::CallbackKind;
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts, LeaseFence, QidVolatility};
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::{NOTAG, VERSION_AEAD};
use port::dat::Qid;
use port::devmnt::{
    ClientBootstrapDriver, Dialect, FactotumRpcChan, Mnt, MntAuthError, MntIo, Negotiated,
};
use port::exportfs::{
    DialectDecision, ExportSession, ExportVfs, ServerBootstrapDriver, SessionControl, SimpleVfs,
    COMPOUND_EACCES, COMPOUND_EINVAL, COMPOUND_OK,
};
use port::features::{
    FeatureMask, FeaturePolicy, ServerFeaturePolicy, FEAT_BURST_FENCED_WRITES, FEAT_RAS_CALLBACKS,
};
use port::fid::VolatilityClass;
use port::lease::{
    set_lease_wait_hook, DirtyRange, LeaseBroker, LeaseCache, LeaseError, LeaseHub, LeaseState,
    LeaseTable, LeaseWait, LEASE_ACK_ACCEPTED, LEASE_ACK_TIMEOUT_MS, LEASE_MODE_READ,
    LEASE_MODE_WRITE,
};
use port::mcslock::{Lock, LockNode};
use port::ras::{self, RasEvent, RasEventKind, RasSeverity, RasSink};

type Table = LeaseTable<BoxedStore<8>>;
type Hub = LeaseHub<BoxedStore<8>>;

const SECRET: [u8; 32] = [0x55; 32];
const FILE_PATH: u64 = 2;

static TEST_LOCK: Mutex<()> = Mutex::new(());
static TEST_NOW_MS: AtomicU64 = AtomicU64::new(1_000);

fn serial() -> MutexGuard<'static, ()> {
    let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_lease_wait_hook(|| std::thread::yield_now());
    TEST_NOW_MS.store(1_000, Ordering::Relaxed);
    guard
}

fn test_clock() -> u64 {
    TEST_NOW_MS.load(Ordering::Relaxed)
}

struct MockFactotum;

impl FactotumRpcChan for MockFactotum {
    fn rpc(&mut self, _request: &[u8]) -> core::result::Result<Vec<u8>, MntAuthError> {
        Ok(b"server exchange bytes".to_vec())
    }
    fn session_secret(&mut self) -> core::result::Result<Key, MntAuthError> {
        Ok(Key::from_bytes(SECRET))
    }
}

fn body(message: &Msg) -> Vec<u8> {
    let mut out = Vec::new();
    msg::encode_body(message, &mut out).expect("the message encodes");
    out
}

fn plain_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn ext_frame(typ: u8, tag: u16, handle: [u8; 8], exts: &Exts, body: &[u8]) -> Vec<u8> {
    let mut tlvs = Vec::new();
    if exts.mask() != 0 {
        tlv::encode(exts, &mut tlvs);
    }
    let header = wire::Header {
        size: (28 + tlvs.len() + body.len()) as u32,
        typ,
        tag,
        flags: if body.is_empty() { 0 } else { wire::FrameFlags::HAS_PAYLOAD },
        fid_handle: handle,
        seq: 0,
        ext_mask: exts.mask(),
        ext_len: tlvs.len() as u16,
    };
    let mut hdr = [0u8; 28];
    header.encode(&mut hdr);
    let mut out = Vec::with_capacity(header.size as usize);
    out.extend_from_slice(&hdr);
    out.extend_from_slice(&tlvs);
    out.extend_from_slice(body);
    out
}

fn feature_exchange(
    server_policy: ServerFeaturePolicy,
    offer: FeatureMask,
    msize: u32,
) -> (ExportSession, Session) {
    let config = TransportConfig { msize, datagram_mesh: false, ..TransportConfig::default() };
    let mut server = ServerBootstrapDriver::with_feature_policy(7, config, server_policy);
    let mut factotum = MockFactotum;
    let mut client = ClientBootstrapDriver::new(Role::Client, config);

    let tversion = plain_frame(
        wire::TVERSION,
        NOTAG,
        &body(&Msg::Tversion {
            msize,
            version: VERSION_AEAD.to_vec(),
            feature_mask: Some(offer),
        }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) = server
        .on_plain_frame(&tversion, &mut factotum)
        .expect("the server answers Tversion");
    match decision {
        Some(DialectDecision::NativeAead { negotiated_msize }) => {
            assert_eq!(negotiated_msize, msize)
        }
        other => panic!("expected NativeAead, got {other:?}"),
    }
    client.absorb(&rversion);

    for step in [
        plain_frame(
            wire::TAUTH,
            1,
            &body(&Msg::Tauth { afid: 7, uname: b"glenda".to_vec(), aname: Vec::new() }),
        ),
        plain_frame(
            wire::TWRITE,
            2,
            &body(&Msg::Twrite { fid: 7, offset: 0, data: b"client exchange bytes".to_vec() }),
        ),
        plain_frame(wire::TREAD, 3, &body(&Msg::Tread { fid: 7, offset: 0, count: 512 })),
    ] {
        client.absorb(&step);
        let (reply, mut ready, _) = server.on_plain_frame(&step, &mut factotum).expect("plain step");
        client.absorb(&reply);
        if let Some(session) = ready.take() {
            let secret = factotum.session_secret().expect("secret");
            let client_session = client.finish(secret);
            return (*session, client_session);
        }
    }
    panic!("handshake did not finish");
}

struct Reply {
    typ: u8,
    tag: u16,
    handle: [u8; 8],
    msg: Msg,
    volatility: Option<QidVolatility>,
}

fn rpc_on(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    typ: u8,
    tag: u16,
    handle: [u8; 8],
    exts: &Exts,
    message: &Msg,
    now: u64,
) -> Reply {
    let lane = match typ {
        wire::TSYNC | wire::TCOMPOUND | wire::TACK | wire::RACK => MeshLane::Metadata,
        wire::TSTREAM => MeshLane::BulkPage,
        _ => MeshLane::Control,
    };
    let mut packet = client
        .seal_lane(lane, typ, tag, handle, exts, &body(message), now)
        .expect("the client seals");
    let mut factotum = MockFactotum;
    let replies = server
        .handle_packet(&mut packet, vfs, now, &mut factotum)
        .expect("the server handles");
    let mut_reply = replies.into_iter().next().expect("the server replies");
    let mut reply = mut_reply;
    let reply_lane = if matches!(reply.get(4), Some(&wire::RSYNC | &wire::RCOMPOUND)) {
        MeshLane::Metadata
    } else if reply.get(4) == Some(&wire::RSTREAM) {
        MeshLane::BulkPage
    } else {
        MeshLane::Control
    };
    let verified = client
        .open_lane(
            reply_lane,
            Unverified::new(&mut reply, 8192).expect("the reply frames"),
            now,
            true,
        )
        .expect("the client opens the reply");
    let rtyp = verified.header().typ;
    let rtag = verified.header().tag;
    let rhandle = verified.header().fid_handle;
    let message = msg::decode_body(rtyp, verified.body()).expect("the reply decodes");
    let parsed = if verified.header().ext_mask != 0 {
        tlv::parse(verified.header().ext_mask, verified.tlvs()).expect("reply TLVs parse")
    } else {
        Exts::default()
    };
    Reply {
        typ: rtyp,
        tag: rtag,
        handle: rhandle,
        msg: message,
        volatility: parsed.qid_volatility,
    }
}

fn rpc_locked(
    client: &mut Session,
    server: &Arc<Lock<ExportSession>>,
    vfs: &mut dyn ExportVfs,
    typ: u8,
    tag: u16,
    handle: [u8; 8],
    exts: &Exts,
    message: &Msg,
    now: u64,
) -> Reply {
    let node = LockNode::new();
    let mut session = server.lock(&node);
    rpc_on(client, &mut session, vfs, typ, tag, handle, exts, message, now)
}

fn attach(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    now: u64,
) -> [u8; 8] {
    let reply = rpc_on(
        client,
        server,
        vfs,
        wire::TATTACH,
        1,
        [0u8; 8],
        &Exts::default(),
        &Msg::Tattach {
            fid: 1,
            afid: 0,
            uname: b"glenda".to_vec(),
            aname: Vec::new(),
        },
        now,
    );
    assert!(matches!(reply.msg, Msg::Rattach { .. }));
    reply.handle
}

fn walk_file(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    root_handle: [u8; 8],
    newfid: u32,
    tag: u16,
    now: u64,
) -> [u8; 8] {
    let reply = rpc_on(
        client,
        server,
        vfs,
        wire::TWALK,
        tag,
        root_handle,
        &Exts::default(),
        &Msg::Twalk { fid: 1, newfid, wname: vec![b"file".to_vec()] },
        now,
    );
    assert!(matches!(reply.msg, Msg::Rwalk { .. }));
    reply.handle
}

fn open_file(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    fid: u32,
    handle: [u8; 8],
    mode: u8,
    tag: u16,
    now: u64,
) -> Reply {
    rpc_on(
        client,
        server,
        vfs,
        wire::TOPEN,
        tag,
        handle,
        &Exts::default(),
        &Msg::Topen { fid, mode },
        now,
    )
}

fn volatile_vfs() -> SimpleVfs {
    let mut vfs = SimpleVfs::new();
    let file = vfs.add_file(b"file", b"hello");
    assert_eq!(file.path, FILE_PATH);
    vfs.set_volatility(FILE_PATH, VolatilityClass::Volatile);
    vfs
}

#[test]
fn volatile_open_and_read_report_mode_zero_with_lease_attached() {
    let _serial = serial();
    let policy = ServerFeaturePolicy { supported: 0 };
    let (mut server, mut client) = feature_exchange(policy, 0, 8192);
    let hub = Arc::new(Hub::new(Table::new(64).expect("lease table")));
    server.set_lease(hub, 1, test_clock);
    let mut vfs = volatile_vfs();

    let root = attach(&mut client, &mut server, &mut vfs, 1_000);
    let handle = walk_file(&mut client, &mut server, &mut vfs, root, 2, 2, 1_000);
    let open = open_file(&mut client, &mut server, &mut vfs, 2, handle, 0, 3, 1_000);
    assert!(matches!(open.msg, Msg::Ropen { .. }));
    let open_vol = open.volatility.expect("Ropen carries volatility");
    assert_eq!(open_vol.class, 0x80);
    assert_eq!(open_vol.lease_gen, 0);
    assert_eq!(open_vol.granted_mode, 0);
    let read = rpc_on(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        4,
        handle,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 5 },
        1_000,
    );
    assert!(matches!(read.msg, Msg::Rread { .. }));
    let read_vol = read.volatility.expect("Rread carries volatility");
    assert_eq!((read_vol.class, read_vol.lease_gen, read_vol.granted_mode), (0x80, 0, 0));
    assert_eq!(server.fid_lease_info(2), Some((0, 0, 1)));
}

fn leased_vfs() -> SimpleVfs {
    let mut vfs = SimpleVfs::new();
    let file = vfs.add_file(b"file", b"hello");
    assert_eq!(file.path, FILE_PATH);
    vfs.set_volatility(FILE_PATH, VolatilityClass::Leased);
    vfs
}

struct CaptureIo(Arc<Mutex<Vec<Vec<u8>>>>);

impl MntIo for CaptureIo {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        self.0.lock().unwrap().push(buf.to_vec());
        Ok(buf.len() as u64)
    }
    fn read_some(&mut self, _buf: &mut [u8]) -> port::Result<u64> {
        Ok(0)
    }
}

#[derive(Default)]
struct PeerState {
    extended: bool,
    outq: VecDeque<u8>,
    requests: Vec<RecordedRequest>,
    fail_sync: bool,
    clunks: Vec<u32>,
}

#[derive(Clone, Debug)]
struct RecordedRequest {
    typ: u8,
    tag: u16,
    message: Option<Msg>,
    fence: Option<LeaseFence>,
}

struct LocalPeer(Arc<Mutex<PeerState>>);

impl LocalPeer {
    fn new() -> (Arc<Mutex<PeerState>>, LocalPeer) {
        let state = Arc::new(Mutex::new(PeerState::default()));
        (Arc::clone(&state), LocalPeer(state))
    }
}

impl MntIo for LocalPeer {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        let mut state = self.0.lock().unwrap();
        if !state.extended {
            assert_eq!(buf[4], wire::TVERSION);
            let tag = u16::from_le_bytes([buf[5], buf[6]]);
            let Msg::Tversion { msize, .. } =
                msg::decode_body(wire::TVERSION, &buf[7..]).expect("Tversion decodes")
            else {
                panic!("expected Tversion");
            };
            state.extended = true;
            let reply_body = body(&Msg::Rversion {
                msize: msize.min(8192),
                version: port::devmnt::VERSION_AEAD_LOCAL.to_vec(),
                epoch: Some(1),
                feature_mask: Some(FEAT_BURST_FENCED_WRITES),
            });
            state.outq.extend(plain_frame(wire::RVERSION, tag, &reply_body));
            return Ok(buf.len() as u64);
        }
        let header = wire::Header::decode(buf[..28].try_into().expect("extended header"));
        let tlv_end = 28 + header.ext_len as usize;
        let parsed = if header.ext_mask != 0 {
            tlv::parse(header.ext_mask, &buf[28..tlv_end]).expect("request TLVs parse")
        } else {
            Exts::default()
        };
        let request_body = &buf[tlv_end..header.size as usize];
        let message = msg::decode_body(header.typ, request_body).ok();
        state.requests.push(RecordedRequest {
            typ: header.typ,
            tag: header.tag,
            message: message.clone(),
            fence: parsed.lease_fence,
        });
        match header.typ {
            wire::TATTACH => {
                let exts = Exts::default();
                let reply = body(&Msg::Rattach { qid: Qid { path: 1, vers: 0, typ: 0x80 } });
                state.outq.extend(ext_frame(wire::RATTACH, header.tag, [0u8; 8], &exts, &reply));
            }
            wire::TWALK => {
                let exts = Exts::default();
                let reply = body(&Msg::Rwalk {
                    wqid: vec![Qid { path: FILE_PATH, vers: 0, typ: 0 }],
                });
                state.outq.extend(ext_frame(wire::RWALK, header.tag, [0u8; 8], &exts, &reply));
            }
            wire::TOPEN => {
                let mode = match message {
                    Some(Msg::Topen { mode, .. }) => mode,
                    _ => 0,
                };
                let granted = if mode == 0 { LEASE_READ } else { LEASE_MODE_WRITE };
                let exts = Exts {
                    qid_volatility: Some(QidVolatility {
                        class: VolatilityClass::Leased.as_byte(),
                        lease_gen: 7,
                        granted_mode: granted,
                    }),
                    ..Exts::default()
                };
                let reply = body(&Msg::Ropen {
                    qid: Qid { path: FILE_PATH, vers: 0, typ: 0 },
                    iounit: 4096,
                });
                state.outq.extend(ext_frame(
                    wire::ROPEN,
                    header.tag,
                    header.fid_handle,
                    &exts,
                    &reply,
                ));
            }
            wire::TWRITE => {
                let count = match &message {
                    Some(Msg::Twrite { data, .. }) => data.len() as u32,
                    _ => 0,
                };
                let reply = body(&Msg::Rwrite { count });
                state.outq.extend(ext_frame(
                    wire::RWRITE,
                    header.tag,
                    header.fid_handle,
                    &Exts::default(),
                    &reply,
                ));
            }
            wire::TSYNC => {
                if state.fail_sync {
                    let reply = body(&Msg::Rerror { ename: b"i/o error".to_vec() });
                    state.outq.extend(ext_frame(
                        wire::RERROR,
                        header.tag,
                        header.fid_handle,
                        &Exts::default(),
                        &reply,
                    ));
                } else {
                    let reply = body(&Msg::Rsync);
                    state.outq.extend(ext_frame(
                        wire::RSYNC,
                        header.tag,
                        header.fid_handle,
                        &Exts::default(),
                        &reply,
                    ));
                }
            }
            wire::TCLUNK => {
                let fid = match message {
                    Some(Msg::Tclunk { fid }) => fid,
                    _ => 0,
                };
                state.clunks.push(fid);
                let reply = body(&Msg::Rclunk);
                state.outq.extend(ext_frame(
                    wire::RCLUNK,
                    header.tag,
                    header.fid_handle,
                    &Exts::default(),
                    &reply,
                ));
            }
            wire::RLEASE_ACK => {}
            _ => {}
        }
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, buf: &mut [u8]) -> port::Result<u64> {
        self.read_deadline(buf, 0)
    }

    fn read_deadline(&mut self, buf: &mut [u8], _timeout_ms: u64) -> port::Result<u64> {
        let mut state = self.0.lock().unwrap();
        let n = state.outq.len().min(buf.len());
        for slot in buf.iter_mut().take(n) {
            *slot = state.outq.pop_front().unwrap();
        }
        Ok(n as u64)
    }

    fn poll_idle(&mut self) -> port::Result<bool> {
        Ok(!self.0.lock().unwrap().outq.is_empty())
    }
}

const LEASE_READ: u8 = LEASE_MODE_READ;

fn local_mnt() -> (Arc<Mnt>, Arc<Mutex<PeerState>>) {
    let (state, peer) = LocalPeer::new();
    let r = Box::new(LocalPeer(Arc::clone(&state)));
    let w = Box::new(peer);
    let policy = FeaturePolicy {
        offer: FEAT_BURST_FENCED_WRITES,
        required: FEAT_BURST_FENCED_WRITES,
    };
    let Negotiated::Extended(mnt) = Mnt::negotiate_dialect_with_policy(
        r,
        w,
        8192,
        Dialect::LocalExt,
        policy,
    )
    .expect("local ext negotiation with P5A feature")
    else {
        panic!("expected extended mount");
    };
    let mnt = Arc::new(mnt);
    mnt.set_client_id(1);
    (mnt, state)
}

fn push_revoke(state: &Arc<Mutex<PeerState>>, tag: u16, qid_path: u64, lease_gen: u64) {
    let message = Msg::TleaseRevoke {
        qid_path,
        lease_gen,
        target_mode: LEASE_MODE_WRITE,
        num_blocks: 1,
        block_ranges: alloc_vec_range(0, 64),
    };
    let frame = ext_frame(
        wire::TLEASE_REVOKE,
        tag,
        [0u8; 8],
        &Exts::default(),
        &body(&message),
    );
    state.lock().unwrap().outq.extend(frame);
}

fn alloc_vec_range(start: u32, end: u32) -> Vec<u8> {
    let mut v = Vec::new();
    v.extend_from_slice(&start.to_le_bytes());
    v.extend_from_slice(&end.to_le_bytes());
    v
}

struct CaptureRas(Arc<Mutex<Vec<RasEvent>>>);

impl RasSink for CaptureRas {
    fn deliver_ras_event(&self, event: RasEvent) -> bool {
        self.0.lock().unwrap().push(event);
        true
    }
}

#[test]
fn aead_lease_exclusive_grant_and_revoke_roundtrip() {
    let _serial = serial();
    let policy = ServerFeaturePolicy { supported: FEAT_BURST_FENCED_WRITES };
    let (mut server1, mut client1) = feature_exchange(policy, FEAT_BURST_FENCED_WRITES, 8192);
    let (mut server2, mut client2) = feature_exchange(policy, FEAT_BURST_FENCED_WRITES, 8192);
    let hub = Arc::new(Hub::new(Table::new(64).expect("lease table")));
    server1.set_lease(hub.clone(), 1, test_clock);
    server2.set_lease(hub.clone(), 2, test_clock);
    let mut vfs1 = leased_vfs();
    let mut vfs2 = leased_vfs();

    let root1 = attach(&mut client1, &mut server1, &mut vfs1, 1_000);
    let handle1 = walk_file(&mut client1, &mut server1, &mut vfs1, root1, 2, 2, 1_000);
    let open1 = open_file(&mut client1, &mut server1, &mut vfs1, 2, handle1, 1, 3, 1_000);
    assert!(matches!(open1.msg, Msg::Ropen { .. }), "the exclusive writer opens");
    let lease1 = open1.volatility.expect("Ropen carries EXT_QID_VOLATILITY");
    assert_ne!(lease1.lease_gen, 0, "P5A.1 propagates a nonzero lease generation");
    assert_eq!(lease1.granted_mode, LEASE_MODE_WRITE, "exclusive write grant");
    assert_eq!(
        server1.fid_lease_info(2),
        Some((lease1.lease_gen, LEASE_MODE_WRITE, 1)),
        "server tracks per-fid generation, mode and owner"
    );

    let root2 = attach(&mut client2, &mut server2, &mut vfs2, 1_000);
    let handle2 = walk_file(&mut client2, &mut server2, &mut vfs2, root2, 2, 2, 1_000);

    // A generation-fenced write from the exclusive owner succeeds.
    let fence = Exts {
        lease_fence: Some(LeaseFence { client_id: 1, lease_generation: lease1.lease_gen }),
        ..Exts::default()
    };
    let write = rpc_on(
        &mut client1,
        &mut server1,
        &mut vfs1,
        wire::TWRITE,
        4,
        handle1,
        &fence,
        &Msg::Twrite { fid: 2, offset: 0, data: b"P5A".to_vec() },
        1_000,
    );
    assert!(matches!(write.msg, Msg::Rwrite { count: 3 }), "the fenced write lands");
    assert_eq!(vfs1.read(&Qid { path: FILE_PATH, vers: 0, typ: 0 }, 0, 8).unwrap(), b"P5Alo");

    // The reader's write open requests an exclusive downgrade/revoke of the
    // current exclusive owner.
    let server1 = Arc::new(Lock::new("test-p5a-server1", server1));
    let server2 = Arc::new(Lock::new("test-p5a-server2", server2));
    let captured = Arc::new(Mutex::new(Vec::new()));
    let control = Arc::new(SessionControl::new(
        Arc::clone(&server1),
        Arc::new(Lock::new(
            "test-p5a-capture",
            Box::new(CaptureIo(Arc::clone(&captured))) as Box<dyn MntIo + Send>,
        )),
        test_clock,
    ));
    hub.register(1, control);

    let writer_server = Arc::clone(&server2);
    let mut writer_vfs = vfs2;
    let writer = std::thread::spawn(move || {
        rpc_locked(
            &mut client2,
            &writer_server,
            &mut writer_vfs,
            wire::TOPEN,
            5,
            handle2,
            &Exts::default(),
            &Msg::Topen { fid: 2, mode: 1 },
            1_000,
        )
    });
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    loop {
        if !captured.lock().unwrap().is_empty() {
            break;
        }
        assert!(std::time::Instant::now() < deadline, "revoke never reached the owner");
        std::thread::yield_now();
    }
    let mut packet = captured.lock().unwrap().remove(0);
    let verified = client1
        .open_lane(
            MeshLane::Control,
            Unverified::new(&mut packet, 8192).expect("captured revoke frames"),
            1_000,
            true,
        )
        .expect("owner opens Tlease_revoke");
    let revoke_tag = verified.header().tag;
    let Msg::TleaseRevoke { qid_path, lease_gen, target_mode, .. } =
        msg::decode_body(verified.header().typ, verified.body()).expect("revoke decodes")
    else {
        panic!("expected Tlease_revoke");
    };
    assert_eq!((qid_path, lease_gen, target_mode), (FILE_PATH, lease1.lease_gen, LEASE_MODE_WRITE));
    assert_eq!(hub.table().record(FILE_PATH).unwrap().state(), LeaseState::Revoking);

    // Drain + Tsync must complete durably before the acknowledgement.
    let sync_exts = Exts::default();
    let sync = rpc_locked(
        &mut client1,
        &server1,
        &mut vfs1,
        wire::TSYNC,
        50,
        handle1,
        &sync_exts,
        &Msg::Tsync { lease_generation: lease1.lease_gen },
        1_000,
    );
    assert_eq!(sync.typ, wire::RSYNC, "Tsync returns Rsync");
    assert_eq!(sync.tag, 50, "matching ordinary response tag");
    assert!(sync.msg == Msg::Rsync);
    assert_eq!(vfs1.sync_count(), 1, "ExportVfs::sync ran before Rlease_ack");
    assert_eq!(vfs1.synced_qids(), vec![FILE_PATH]);

    let ack = Msg::RleaseAck {
        qid_path: FILE_PATH,
        lease_gen: lease1.lease_gen,
        client_status: LEASE_ACK_ACCEPTED,
    };
    let node = LockNode::new();
    let mut s1 = server1.lock(&node);
    let mut ack_packet = client1
        .seal(wire::RLEASE_ACK, revoke_tag, [0u8; 8], &Exts::default(), &body(&ack), 1_000)
        .expect("owner seals Rlease_ack");
    let mut factotum = MockFactotum;
    let replies = s1
        .handle_packet(&mut ack_packet, &mut vfs1, 1_000, &mut factotum)
        .expect("server handles ack");
    assert!(replies.is_empty());
    drop(s1);

    let granted = writer.join().expect("writer returns");
    assert!(matches!(granted.msg, Msg::Ropen { .. }), "the conflicting writer opens");
    let granted_lease = granted.volatility.expect("grant reply carries volatility");
    assert_eq!(granted_lease.granted_mode, LEASE_MODE_WRITE);
    assert!(granted_lease.lease_gen > lease1.lease_gen, "grant bumps the generation");
    let record = hub.table().record(FILE_PATH).expect("record");
    assert_eq!(record.state(), LeaseState::Exclusive);
    assert_eq!(record.lease_gen(), granted_lease.lease_gen);
    let readers = hub.table().readers(FILE_PATH).expect("readers");
    assert!(readers.contains(2), "the new writer owns the lease");
    assert!(!readers.contains(1), "the old exclusive owner lost it");

}

#[test]
fn aead_lease_ack_validates_tag_kind_qid_generation_and_status() {
    let _serial = serial();
    let table = Table::new(64).expect("lease table");
    hub_targets_only(table);

    // A shared read request against an exclusive owner performs a real
    // downgrade revoke; the validated owner ack converts to shared.
    let downgrade = Table::new(64).expect("lease table");
    assert!(downgrade.upgrade_write(FILE_PATH, 1, 1_000).expect("fresh write").is_none());
    match downgrade.request_read(FILE_PATH, 2, 1_000).expect("downgrade request") {
        port::lease::ReadRequest::Revoke(plan) => {
            assert_eq!(plan.clients, vec![1]);
            assert_eq!(plan.target_mode, LEASE_MODE_READ);
            assert_eq!(downgrade.validate_revoke_ack(FILE_PATH, 1, plan.lease_gen, LEASE_ACK_ACCEPTED), Ok(true));
        }
        other => panic!("expected a downgrade revoke plan, got {other:?}"),
    }
    let record = downgrade.record(FILE_PATH).expect("record");
    assert_eq!(record.state(), LeaseState::Shared);
    assert!(record.lease_gen() > 1, "downgrade bumps the generation");
    let readers = downgrade.readers(FILE_PATH).expect("readers");
    assert!(readers.contains(1) && readers.contains(2));
}

fn hub_targets_only(table: Table) {
    for client in [10u32, 20, 30] {
        table.acquire_read(FILE_PATH, client, 1_000).expect("reader");
    }
    let plan = table
        .upgrade_write(FILE_PATH, 10, 1_000)
        .expect("upgrade")
        .expect("revoke plan");
    assert_eq!(plan.clients, vec![20, 30]);
    assert_eq!(table.validate_revoke_ack(FILE_PATH, 20, plan.lease_gen + 1, LEASE_ACK_ACCEPTED), Err(LeaseError::Stale));
    assert_eq!(table.validate_revoke_ack(FILE_PATH, 20, plan.lease_gen, 1), Err(LeaseError::Invalid));
    assert_eq!(table.validate_revoke_ack(FILE_PATH, 99, plan.lease_gen, LEASE_ACK_ACCEPTED), Err(LeaseError::Conflict));
    assert_eq!(
        table.validate_revoke_ack(FILE_PATH, 20, plan.lease_gen, LEASE_ACK_ACCEPTED),
        Ok(false),
        "the first valid ack removes only target 20"
    );
    assert_eq!(
        table.validate_revoke_ack(FILE_PATH, 20, plan.lease_gen, LEASE_ACK_ACCEPTED),
        Err(LeaseError::Conflict),
        "a duplicate ack from a removed target cannot grant"
    );
    assert_eq!(table.record(FILE_PATH).unwrap().state(), LeaseState::Revoking);
    assert_eq!(
        table.validate_revoke_ack(FILE_PATH, 30, plan.lease_gen, LEASE_ACK_ACCEPTED),
        Ok(true),
        "the final target ack grants"
    );
    assert_eq!(table.record(FILE_PATH).unwrap().state(), LeaseState::Exclusive);
    let readers = table.readers(FILE_PATH).expect("readers");
    assert!(readers.contains(10));
    assert!(!readers.contains(20));
    assert!(!readers.contains(30));

    // ExportSession layer: tag, kind, QID, generation and status validation.
    struct CountingLease {
        acks: AtomicU64,
    }
    impl LeaseBroker for CountingLease {
        fn acquire_read(&self, _qid: u64, _client: u32, _now: u64) -> Result<u64, LeaseError> {
            Ok(1)
        }
        fn request_write(
            &self,
            qid: u64,
            writer: u32,
            now: u64,
        ) -> Result<Option<LeaseWait>, LeaseError> {
            Ok(Some(LeaseWait {
                qid_path: qid,
                writer,
                lease_gen: 1,
                deadline_ms: now + LEASE_ACK_TIMEOUT_MS,
            }))
        }
        fn wait(&self, _wait: &LeaseWait, _now: &dyn Fn() -> u64) -> Result<u64, LeaseError> {
            Ok(2)
        }
        fn on_revoke_ack(&self, _qid: u64, _client: u32) -> Result<bool, LeaseError> {
            self.acks.fetch_add(1, Ordering::Relaxed);
            Ok(true)
        }
        fn release(&self, _qid: u64, _client: u32) -> Result<(), LeaseError> {
            Ok(())
        }
        fn is_client_fenced(&self, _client: u32) -> bool {
            false
        }
        fn register(&self, _client: u32, _control: Arc<dyn port::lease::LeaseControl>) {}
        fn deregister(&self, _client: u32) {}
    }
    let policy = ServerFeaturePolicy { supported: FEAT_RAS_CALLBACKS };
    let (mut server, mut client) = feature_exchange(policy, FEAT_RAS_CALLBACKS, 8192);
    let lease_broker = Arc::new(CountingLease { acks: AtomicU64::new(0) });
    server.set_lease(lease_broker.clone(), 7, test_clock);
    let mut vfs = leased_vfs();
    let revoke = |qid_path, lease_gen| Msg::TleaseRevoke {
        qid_path,
        lease_gen,
        target_mode: LEASE_MODE_WRITE,
        num_blocks: 1,
        block_ranges: alloc_vec_range(0, 1),
    };
    let lease_tag = 0x8100u16;
    server
        .seal_callback_kind(CallbackKind::LeaseRevoke, lease_tag, &revoke(9, 4), 1_000)
        .expect("lease callback seals");
    let ras_event = RasEvent {
        event_kind: RasEventKind::LinkDegraded,
        severity: RasSeverity::Warning,
        affected_id: 3,
        source_node_id: [0x11; 16],
        event_seq: 1,
        timestamp_ns: 0,
        eta_ns: u64::MAX,
        pid: u32::MAX,
        proc_gen: 0,
    };
    let (ras_tag, _) = server
        .alloc_ras_callback(ras_event, 1_000)
        .expect("RAS callback seals");
    let mut send_ack =
        |server: &mut ExportSession, tag: u16, qid: u64, generation: u64, status: u8| {
        let mut packet = client
            .seal(
                wire::RLEASE_ACK,
                tag,
                [0u8; 8],
                &Exts::default(),
                &body(&Msg::RleaseAck {
                    qid_path: qid,
                    lease_gen: generation,
                    client_status: status,
                }),
                1_000,
            )
            .expect("ack seals");
        let mut factotum = MockFactotum;
        let replies = server
            .handle_packet(&mut packet, &mut vfs, 1_000, &mut factotum)
            .expect("server handles ack");
        assert!(replies.is_empty());
    };
    send_ack(&mut server, 0x810F, 9, 4, LEASE_ACK_ACCEPTED);
    assert_eq!(server.pending_callbacks_len(), 2, "unknown tag does not retire anything");
    send_ack(&mut server, ras_tag, 9, 4, LEASE_ACK_ACCEPTED);
    assert_eq!(server.pending_callback_kind(ras_tag), Some(CallbackKind::RasEvent), "kind mismatch keeps RAS pending");
    assert_eq!(server.pending_callback_kind(lease_tag), Some(CallbackKind::LeaseRevoke), "kind mismatch keeps lease pending");
    send_ack(&mut server, lease_tag, 8, 4, LEASE_ACK_ACCEPTED);
    assert_eq!(server.pending_callback_kind(lease_tag), Some(CallbackKind::LeaseRevoke), "QID mismatch keeps pending");
    send_ack(&mut server, lease_tag, 9, 5, LEASE_ACK_ACCEPTED);
    assert_eq!(server.pending_callback_kind(lease_tag), Some(CallbackKind::LeaseRevoke), "generation mismatch keeps pending");
    send_ack(&mut server, lease_tag, 9, 4, 0x7f);
    assert_eq!(server.pending_callback_kind(lease_tag), Some(CallbackKind::LeaseRevoke), "invalid status keeps pending");
    assert_eq!(lease_broker.acks.load(Ordering::Relaxed), 0, "invalid status never grants");
    send_ack(&mut server, lease_tag, 9, 4, LEASE_ACK_ACCEPTED);
    assert_eq!(server.pending_callback_kind(lease_tag), None, "valid ack retires the lease callback");
    assert_eq!(lease_broker.acks.load(Ordering::Relaxed), 1, "valid ack reaches the broker");
    assert_eq!(server.pending_callback_kind(ras_tag), Some(CallbackKind::RasEvent), "lease ack never retires RAS");
}

#[test]
fn aead_lease_fenced_write_rejects_stale_client_or_generation() {
    let _serial = serial();
    // Typed TLV and capacity accounting pins.
    let fence = LeaseFence { client_id: 0x0102_0304, lease_generation: 0x1112_1314_1516_1718 };
    assert_eq!(fence.to_bytes().len(), 12);
    assert_eq!(LeaseFence::from_bytes(&fence.to_bytes()), fence);
    assert_eq!(tlv::RECORD_LEASE_FENCE, 16, "12-byte value pads to a 16-byte record");
    assert_eq_lens();
    let exts = Exts { lease_fence: Some(fence), ..Exts::default() };
    let mut area = Vec::new();
    tlv::encode(&exts, &mut area);
    assert_eq!(area.len(), 16);
    let parsed = tlv::parse(exts.mask(), &area).expect("fence TLV parses");
    assert_eq!(parsed.lease_fence, Some(fence));
    let mut short = area.clone();
    short.truncate(8);
    assert!(tlv::parse(exts.mask(), &short).is_err(), "short fence record rejected");
    let with_fence = wire::data_capacity_with(8192, wire::TWRITE, &exts);
    let without = wire::data_capacity_with(8192, wire::TWRITE, &Exts::default());
    assert_eq!(without - with_fence, 16, "fence record counts against msize/data capacity");
    let hdr = |mask: u16, len: u16| wire::Header {
        size: 28 + len as u32 + 16,
        typ: wire::TWRITE,
        tag: 7,
        flags: 0,
        fid_handle: [0u8; 8],
        seq: 0,
        ext_mask: mask,
        ext_len: len,
    };
    assert!(
        wire::check_header_with_features(&hdr(port::chan::EXT_LEASE_FENCE, 16), 60, 0).is_err(),
        "legacy peers fail closed on mandatory bit 7"
    );
    assert!(
        wire::check_header_with_features(
            &hdr(port::chan::EXT_LEASE_FENCE, 16),
            60,
            FEAT_BURST_FENCED_WRITES
        )
        .is_ok(),
        "feature-negotiated peers accept bit 7"
    );
    assert_eq!(wire::opcode_name(wire::TSYNC), Some("Tsync"));
    assert_eq!(wire::opcode_name(wire::RSYNC), Some("Rsync"));
    let tsync_body = body(&Msg::Tsync { lease_generation: 9 });
    assert_eq!(tsync_body, 9u64.to_le_bytes());
    assert_eq!(msg::decode_body(wire::TSYNC, &tsync_body).unwrap(), Msg::Tsync { lease_generation: 9 });
    assert_eq!(body(&Msg::Rsync), Vec::<u8>::new());
    assert!(msg::decode_body(wire::RSYNC, &[]).unwrap() == Msg::Rsync);

    let policy = ServerFeaturePolicy { supported: FEAT_BURST_FENCED_WRITES };
    let (mut server, mut client) = feature_exchange(policy, FEAT_BURST_FENCED_WRITES, 8192);
    let hub = Arc::new(Hub::new(Table::new(64).expect("lease table")));
    server.set_lease(hub.clone(), 1, test_clock);
    let mut vfs = leased_vfs();
    let root = attach(&mut client, &mut server, &mut vfs, 1_000);
    let handle = walk_file(&mut client, &mut server, &mut vfs, root, 2, 2, 1_000);
    let open = open_file(&mut client, &mut server, &mut vfs, 2, handle, 1, 3, 1_000);
    let lease = open.volatility.expect("grant");
    assert_eq!(lease.granted_mode, LEASE_MODE_WRITE);

    let send_write = |server: &mut ExportSession,
                      client: &mut Session,
                      vfs: &mut SimpleVfs,
                      exts: &Exts,
                      offset: u64,
                      tag: u16|
     -> Reply {
        rpc_on(
            client,
            server,
            vfs,
            wire::TWRITE,
            tag,
            handle,
            exts,
            &Msg::Twrite { fid: 2, offset, data: b"bad".to_vec() },
            1_000,
        )
    };
    let expect_error = |reply: &Reply, words: &[u8]| {
        match &reply.msg {
            Msg::Rerror { ename } => assert_eq!(ename, words),
            other => panic!("expected Rerror {:?}, got {other:?}", core::str::from_utf8(words)),
        }
    };

    let missing = send_write(&mut server, &mut client, &mut vfs, &Exts::default(), 0, 10);
    expect_error(&missing, b"lease fence required");

    let stale = Exts {
        lease_fence: Some(LeaseFence { client_id: 1, lease_generation: 0 }),
        ..Exts::default()
    };
    let reply = send_write(&mut server, &mut client, &mut vfs, &stale, 0, 11);
    expect_error(&reply, b"stale");

    let future = Exts {
        lease_fence: Some(LeaseFence { client_id: 1, lease_generation: lease.lease_gen + 1 }),
        ..Exts::default()
    };
    let reply = send_write(&mut server, &mut client, &mut vfs, &future, 0, 12);
    expect_error(&reply, b"invalid lease generation");

    let wrong_client = Exts {
        lease_fence: Some(LeaseFence { client_id: 99, lease_generation: lease.lease_gen }),
        ..Exts::default()
    };
    let reply = send_write(&mut server, &mut client, &mut vfs, &wrong_client, 0, 13);
    expect_error(&reply, b"permission denied");

    assert_eq!(
        hub.validate_fence(FILE_PATH, 99, lease.lease_gen, true),
        Err(LeaseError::Permission),
        "table rejects mismatched generation owner"
    );

    let valid = Exts {
        lease_fence: Some(LeaseFence { client_id: 1, lease_generation: lease.lease_gen }),
        ..Exts::default()
    };
    let reply = send_write(&mut server, &mut client, &mut vfs, &valid, 0, 14);
    assert!(matches!(reply.msg, Msg::Rwrite { count: 3 }), "valid fenced write lands");
    assert_eq!(vfs.read(&Qid { path: FILE_PATH, vers: 0, typ: 0 }, 0, 3).unwrap(), b"bad");

    // Legacy sessions negotiate no feature and keep plain synchronous writes.
    let (mut legacy_server, mut legacy_client) = feature_exchange(
        ServerFeaturePolicy { supported: 0 },
        0,
        8192,
    );
    let mut legacy_vfs = leased_vfs();
    let root = attach(&mut legacy_client, &mut legacy_server, &mut legacy_vfs, 1_000);
    let handle = walk_file(&mut legacy_client, &mut legacy_server, &mut legacy_vfs, root, 2, 2, 1_000);
    let reply = open_file(&mut legacy_client, &mut legacy_server, &mut legacy_vfs, 2, handle, 1, 3, 1_000);
    assert!(matches!(reply.msg, Msg::Ropen { .. }));
    let reply = rpc_on(
        &mut legacy_client,
        &mut legacy_server,
        &mut legacy_vfs,
        wire::TWRITE,
        4,
        handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"ok".to_vec() },
        1_000,
    );
    assert!(matches!(reply.msg, Msg::Rwrite { count: 2 }));
}

fn assert_eq_lens() {
    assert_eq!(wire::data_capacity_with(8192, wire::TWRITE, &Exts::default()), 8192 - 28 - 16 - 16 - 32);
}

#[test]
fn aead_tsync_success_means_exportvfs_durable_commit() {
    let _serial = serial();
    let policy = ServerFeaturePolicy { supported: FEAT_BURST_FENCED_WRITES };
    let (mut server, mut client) = feature_exchange(policy, FEAT_BURST_FENCED_WRITES, 8192);
    let hub = Arc::new(Hub::new(Table::new(64).expect("lease table")));
    server.set_lease(hub.clone(), 1, test_clock);
    let mut vfs = leased_vfs();
    let root = attach(&mut client, &mut server, &mut vfs, 1_000);
    let handle = walk_file(&mut client, &mut server, &mut vfs, root, 2, 2, 1_000);
    let open = open_file(&mut client, &mut server, &mut vfs, 2, handle, 1, 3, 1_000);
    let lease = open.volatility.expect("grant");
    let sync = |server: &mut ExportSession,
                client: &mut Session,
                vfs: &mut SimpleVfs,
                generation: u64,
                tag: u16|
     -> Reply {
        rpc_on(
            client,
            server,
            vfs,
            wire::TSYNC,
            tag,
            handle,
            &Exts::default(),
            &Msg::Tsync { lease_generation: generation },
            1_000,
        )
    };

    let reply = sync(&mut server, &mut client, &mut vfs, lease.lease_gen + 1, 40);
    match &reply.msg {
        Msg::Rerror { ename } => assert_eq!(ename, b"invalid lease generation"),
        other => panic!("expected Rerror, got {other:?}"),
    }
    assert_eq!(vfs.sync_count(), 0, "a rejected sync never reaches ExportVfs::sync");

    let reply = sync(&mut server, &mut client, &mut vfs, lease.lease_gen, 41);
    assert_eq!(reply.typ, wire::RSYNC);
    assert_eq!(reply.tag, 41, "Rsync matches the client request tag");
    assert!(reply.msg == Msg::Rsync, "empty Rsync body");
    assert_eq!(vfs.sync_count(), 1);
    assert_eq!(vfs.synced_qids(), vec![FILE_PATH]);

    vfs.set_sync_failure(true);
    let reply = sync(&mut server, &mut client, &mut vfs, lease.lease_gen, 42);
    match &reply.msg {
        Msg::Rerror { ename } => assert_eq!(ename, b"durable sync failed"),
        other => panic!("expected Rerror from failed durable hook, got {other:?}"),
    }
    assert_eq!(vfs.sync_count(), 2, "the hook ran and failed; no Rsync was emitted");
    vfs.set_sync_failure(false);

    // Unsupported VFS default is an honest Rerror.
    struct UnsupportedVfs(SimpleVfs);
    impl ExportVfs for UnsupportedVfs {
        fn root_qid(&self) -> Qid { self.0.root_qid() }
        fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
            self.0.walk(from, name)
        }
        fn read(&mut self, qid: &Qid, offset: u64, count: u32) -> core::result::Result<Vec<u8>, &'static str> {
            self.0.read(qid, offset, count)
        }
        fn write(&mut self, qid: &Qid, offset: u64, data: &[u8]) -> core::result::Result<u32, &'static str> {
            self.0.write(qid, offset, data)
        }
    }
    let (mut server2, mut client2) = feature_exchange(policy, FEAT_BURST_FENCED_WRITES, 8192);
    let hub2 = Arc::new(Hub::new(Table::new(64).expect("lease table")));
    server2.set_lease(hub2, 1, test_clock);
    let mut vfs2 = UnsupportedVfs(leased_vfs());
    let root = attach(&mut client2, &mut server2, &mut vfs2, 1_000);
    let h2 = walk_file(&mut client2, &mut server2, &mut vfs2, root, 2, 2, 1_000);
    let open = open_file(&mut client2, &mut server2, &mut vfs2, 2, h2, 1, 3, 1_000);
    let gen2 = open.volatility.unwrap().lease_gen;
    let reply = rpc_on(
        &mut client2,
        &mut server2,
        &mut vfs2,
        wire::TSYNC,
        43,
        h2,
        &Exts::default(),
        &Msg::Tsync { lease_generation: gen2 },
        1_000,
    );
    match reply.msg {
        Msg::Rerror { ename } => assert_eq!(ename, b"exportfs: sync unsupported"),
        other => panic!("expected unsupported Rerror, got {other:?}"),
    }

    // Client-side sticky error, dirty close retention, fenced TLV, quiescing
    // and RAS kind-5 telemetry through a real Devmnt LocalExt session.
    let mut cache = LeaseCache::new();
    cache.set_class(77, VolatilityClass::Leased, 1);
    assert!(cache.mark_dirty_range(77, 4096, 8192));
    assert!(cache.mark_dirty_range(77, 8192, 1024), "overlapping range merges");
    assert_eq!(cache.dirty_ranges(77), vec![DirtyRange::new(4096, 8192)]);
    assert!(cache.quiesce_writes(77));
    assert!(!cache.mark_dirty_range(77, 20000, 10), "writes stop while quiesced");
    let snap = cache.snapshot_dirty(77, 0, 64);
    assert_eq!(snap, vec![DirtyRange::new(4096, 8192)]);
    assert!(cache.resume_writes(77));
    assert!(cache.mark_dirty_range(77, 20000, 10), "writes resume after snapshot");

    let captured = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::new(CaptureRas(Arc::clone(&captured)));
    assert!(ras::register_ras_sink(sink.clone()));

    let (mnt, peer_state) = local_mnt();
    let (fid1, _) = mnt.attach(b"", b"").expect("attach");
    let (fid2, qid) = mnt.walk(fid1, b"file").expect("walk");
    assert_eq!(qid.path, FILE_PATH);
    mnt.open(fid2, 1).expect("open write");
    let info = mnt.fid_lease_info(fid2).expect("client tracks fid lease");
    assert_eq!(info.lease_generation, 7);
    assert_eq!(info.granted_mode, LEASE_MODE_WRITE);
    mnt.write(fid2, 0, b"abc").expect("fenced write");
    {
        let st = peer_state.lock().unwrap();
        let write = st.requests.iter().rev().find(|r| r.typ == wire::TWRITE).expect("Twrite sent");
        assert_eq!(write.fence, Some(LeaseFence { client_id: 1, lease_generation: 7 }));
    }
    assert!(!mnt.dirty_ranges(fid2).is_empty(), "write marks dirty byte ranges");

    peer_state.lock().unwrap().fail_sync = true;
    assert!(mnt.clunk(fid2).is_err(), "failed dirty close barrier reports error");
    {
        let st = peer_state.lock().unwrap();
        assert!(st.requests.iter().any(|r| r.typ == wire::TSYNC), "close barrier attempted Tsync");
        assert!(!st.requests.iter().any(|r| r.typ == wire::TCLUNK), "no Tclunk on barrier failure");
        assert!(st.clunks.is_empty());
    }
    assert!(mnt.sticky_writeback_error(fid2).is_some(), "sticky writeback error set");
    assert!(!mnt.dirty_ranges(fid2).is_empty(), "local dirty journal retained");
    {
        let events = captured.lock().unwrap();
        let event = events
            .iter()
            .find(|e| e.event_kind == RasEventKind::WritebackError)
            .expect("kind-5 writeback error published");
        assert_eq!(event.pid, u32::MAX, "non-process-specific RAS semantics");
        assert_eq!(event.proc_gen, 0);
        assert!(event.severity == RasSeverity::Critical || event.severity == RasSeverity::Warning);
    }
    // The local handle survives the failed close barrier.
    assert_eq!(mnt.open_format(fid2), port::ras::OpenFormat::Ascii);

    peer_state.lock().unwrap().fail_sync = false;
    mnt.sync(fid2).expect("Tsync succeeds after durable hook recovers");
    assert!(mnt.sticky_writeback_error(fid2).is_none(), "successful sync clears sticky");
    assert!(mnt.dirty_ranges(fid2).is_empty(), "successful sync clears dirty ranges");
    {
        let st = peer_state.lock().unwrap();
        let sync_req = st.requests.iter().rev().find(|r| r.typ == wire::TSYNC).expect("Tsync sent");
        assert_eq!(
            sync_req.message,
            Some(Msg::Tsync { lease_generation: 7 }),
            "Tsync carries the fid lease generation"
        );
    }
    mnt.clunk(fid2).expect("clean close emits Tclunk");
    {
        let st = peer_state.lock().unwrap();
        assert!(st.requests.iter().any(|r| r.typ == wire::TCLUNK), "Tclunk after clean close");
    }

    // Dirty close success path orders Tsync before Tclunk.
    let (fid3, _) = mnt.walk(fid1, b"file").expect("walk again");
    mnt.open(fid3, 1).expect("open write again");
    mnt.write(fid3, 4, b"zz").expect("dirty write");
    let before = peer_state.lock().unwrap().requests.len();
    mnt.clunk(fid3).expect("dirty close drains and closes");
    {
        let st = peer_state.lock().unwrap();
        let tail = &st.requests[before..];
        let sync_at = tail.iter().position(|r| r.typ == wire::TSYNC).expect("dirty close Tsync");
        let clunk_at = tail.iter().position(|r| r.typ == wire::TCLUNK).expect("dirty close Tclunk");
        assert!(sync_at < clunk_at, "Tsync must complete before Tclunk");
    }
}

#[test]
fn aead_lease_revoke_timeout_never_emits_false_success() {
    let _serial = serial();
    assert_eq!(LEASE_ACK_TIMEOUT_MS, 5_000);
    let table = Table::new(64).expect("lease table");
    for client in [20u32, 30] {
        table.acquire_read(FILE_PATH, client, 1_000).expect("reader");
    }
    let plan = table
        .upgrade_write(FILE_PATH, 10, 1_000)
        .expect("upgrade")
        .expect("revoke plan");
    let old_gen = plan.lease_gen;
    assert_eq!(
        table.poll_timeouts(1_000 + LEASE_ACK_TIMEOUT_MS - 1).len(),
        0,
        "the five-second revoke window is still open"
    );
    assert_eq!(
        table.validate_revoke_ack(FILE_PATH, 20, old_gen, LEASE_ACK_ACCEPTED),
        Ok(false),
        "one responsive ack removes only its target"
    );
    let fences = table.poll_timeouts(1_000 + LEASE_ACK_TIMEOUT_MS);
    assert_eq!(fences.len(), 1);
    assert_eq!(fences[0].fenced, vec![30], "only the silent client is fenced");
    assert!(fences[0].lease_gen > old_gen, "timeout bumps the generation");
    assert!(table.is_client_fenced(30));
    assert!(!table.is_client_fenced(20));
    assert_eq!(table.record(FILE_PATH).unwrap().state(), LeaseState::Exclusive);
    assert_eq!(
        table.check_fence(FILE_PATH, 10, old_gen, true),
        Err(LeaseError::Stale),
        "a late write under the old generation is stale"
    );
    assert!(
        matches!(
            table.check_fence(FILE_PATH, 30, old_gen, true),
            Err(LeaseError::Fenced | LeaseError::Stale | LeaseError::Permission)
        ),
        "the fenced client's late write is rejected"
    );
    assert_eq!(
        table.validate_revoke_ack(FILE_PATH, 30, old_gen, LEASE_ACK_ACCEPTED),
        Err(LeaseError::NotFound),
        "a late ack after the timeout cannot mutate the granted lease"
    );

    // Client revoke barrier failure: drain + Tsync fails, so the client must
    // never emit a success RleaseAck and must set the sticky writeback error.
    let captured = Arc::new(Mutex::new(Vec::new()));
    let sink = Arc::new(CaptureRas(Arc::clone(&captured)));
    assert!(ras::register_ras_sink(sink.clone()));
    let (mnt, peer_state) = local_mnt();
    let (fid1, _) = mnt.attach(b"", b"").expect("attach");
    let (fid2, _) = mnt.walk(fid1, b"file").expect("walk");
    mnt.open(fid2, 1).expect("open write");
    mnt.write(fid2, 0, b"data").expect("dirty write");
    peer_state.lock().unwrap().fail_sync = true;
    push_revoke(&peer_state, 0x8123, FILE_PATH, 7);
    let _ = mnt.poll_idle_callbacks();
    {
        let st = peer_state.lock().unwrap();
        assert!(st.requests.iter().any(|r| r.typ == wire::TSYNC), "revoke barrier drains via Tsync");
        assert!(
            !st.requests.iter().any(|r| r.typ == wire::RLEASE_ACK),
            "a failed revoke barrier never emits RleaseAck success"
        );
        let ack = st.requests.iter().find(|r| r.typ == wire::RLEASE_ACK);
        assert!(ack.is_none());
    }
    assert!(mnt.sticky_writeback_error(fid2).is_some());
    assert!(!mnt.dirty_ranges(fid2).is_empty());
    {
        let events = captured.lock().unwrap();
        assert!(events.iter().any(|e| e.event_kind == RasEventKind::WritebackError));
    }

    // A successful revoke barrier emits RleaseAck status 0 only after Tsync.
    let (mnt2, peer_state2) = local_mnt();
    let (f1, _) = mnt2.attach(b"", b"").expect("attach");
    let (f2, _) = mnt2.walk(f1, b"file").expect("walk");
    mnt2.open(f2, 1).expect("open write");
    mnt2.write(f2, 0, b"ok").expect("dirty write");
    push_revoke(&peer_state2, 0x8155, FILE_PATH, 7);
    let _ = mnt2.poll_idle_callbacks();
    {
        let st = peer_state2.lock().unwrap();
        let sync_at = st.requests.iter().position(|r| r.typ == wire::TSYNC).expect("Tsync");
        let ack_at = st
            .requests
            .iter()
            .position(|r| r.typ == wire::RLEASE_ACK)
            .expect("RleaseAck");
        assert!(sync_at < ack_at, "Tsync must precede the revoke acknowledgement");
        let Msg::RleaseAck { qid_path, lease_gen, client_status } =
            st.requests[ack_at].message.clone().expect("ack body")
        else {
            panic!("expected RleaseAck");
        };
        assert_eq!((qid_path, lease_gen), (FILE_PATH, 7));
        assert_eq!(client_status, LEASE_ACK_ACCEPTED);
        assert_eq!(st.requests[ack_at].tag, 0x8155);
    }
    assert_eq!(mnt2.dirty_ranges(f2).len(), 0, "successful revoke clears drained dirty ranges");
}

/// A compound's write meets the two lease checks its plain `Twrite` meets:
/// the fence rides on the compound's own frame (the inner frames are plain),
/// and a read or write on a lease the holder has released is refused.
#[test]
fn compound_twrite_requires_lease_fence() {
    let _serial = serial();
    let policy = ServerFeaturePolicy { supported: FEAT_BURST_FENCED_WRITES };
    let (mut server, mut client) = feature_exchange(policy, FEAT_BURST_FENCED_WRITES, 8192);
    let hub = Arc::new(Hub::new(Table::new(64).expect("lease table")));
    server.set_lease(hub.clone(), 1, test_clock);
    let mut vfs = leased_vfs();
    let root = attach(&mut client, &mut server, &mut vfs, 1_000);
    let handle = walk_file(&mut client, &mut server, &mut vfs, root, 2, 2, 1_000);
    let open = open_file(&mut client, &mut server, &mut vfs, 2, handle, 1, 3, 1_000);
    let lease = open.volatility.expect("grant");
    assert_eq!(lease.granted_mode, LEASE_MODE_WRITE);
    let content =
        |vfs: &mut SimpleVfs| vfs.read(&Qid { path: FILE_PATH, vers: 0, typ: 0 }, 0, 3).unwrap();
    let fenced = |lease_generation: u64, client_id: u32| Exts {
        lease_fence: Some(LeaseFence { client_id, lease_generation }),
        ..Exts::default()
    };
    let outcome = |reply: &Reply| match &reply.msg {
        Msg::Rcompound { num_completed, status, .. } => (*num_completed, *status),
        other => panic!("expected Rcompound, got {other:?}"),
    };

    // One script holding the write.
    let write = Msg::Twrite { fid: 2, offset: 0, data: b"bad".to_vec() };
    let compound =
        Msg::Tcompound { num_ops: 1, op_stream: plain_frame(wire::TWRITE, 1, &body(&write)) };
    let plain = rpc_on(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWRITE,
        10,
        handle,
        &Exts::default(),
        &write,
        1_000,
    );
    assert!(matches!(plain.msg, Msg::Rerror { .. }), "plain unfenced write must be refused");

    let unfenced = rpc_on(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TCOMPOUND,
        11,
        handle,
        &Exts::default(),
        &compound,
        1_000,
    );
    assert_eq!(outcome(&unfenced), (0, COMPOUND_EINVAL), "unfenced compound write accepted");
    let stale = rpc_on(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TCOMPOUND,
        12,
        handle,
        &fenced(0, 1),
        &compound,
        1_000,
    );
    assert_eq!(outcome(&stale), (0, COMPOUND_EACCES), "stale fence accepted");
    let foreign = rpc_on(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TCOMPOUND,
        13,
        handle,
        &fenced(lease.lease_gen, 99),
        &compound,
        1_000,
    );
    assert_eq!(outcome(&foreign), (0, COMPOUND_EACCES), "another client's fence accepted");
    assert_ne!(content(&mut vfs), b"bad", "file was modified without a valid fence");

    let valid = rpc_on(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TCOMPOUND,
        14,
        handle,
        &fenced(lease.lease_gen, 1),
        &compound,
        1_000,
    );
    assert_eq!(outcome(&valid), (1, COMPOUND_OK), "fenced compound write refused");
    assert_eq!(content(&mut vfs), b"bad");

    // The holder released its lease: plain reads and writes go stale, and a
    // compound's write does too, whatever fence it carries.  (A compound can
    // read only `FID_CURRENT`, which never holds a lease: its inner frames are
    // plain and cannot ask for one.)
    hub.release(FILE_PATH, 1).expect("release");
    let read = Msg::Tread { fid: 2, offset: 0, count: 3 };
    for (typ, tag, message) in [(wire::TWRITE, 20, &write), (wire::TREAD, 21, &read)] {
        let reply = rpc_on(
            &mut client,
            &mut server,
            &mut vfs,
            typ,
            tag,
            handle,
            &fenced(lease.lease_gen, 1),
            message,
            1_000,
        );
        assert!(
            matches!(reply.msg, Msg::Rerror { .. }),
            "plain {} on a released lease must be refused",
            wire::opcode_name(typ).unwrap_or("?")
        );
    }
    let released = rpc_on(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TCOMPOUND,
        22,
        handle,
        &fenced(lease.lease_gen, 1),
        &compound,
        1_000,
    );
    assert_eq!(
        outcome(&released),
        (0, COMPOUND_EACCES),
        "compound write on a released lease accepted"
    );
    assert_eq!(content(&mut vfs), b"bad", "the file moved after the lease was released");
}
