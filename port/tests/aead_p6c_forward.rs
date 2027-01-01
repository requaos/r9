//! P6C I/O forwarding aggregation gates (locked spec §§1, 7.1, 7.3, 8;
//! plan §14 P6C).
//!
//! GATE-VENUE (outstanding): these host gates drive the real `ExportSession`
//! and sealed `Session` boundaries in-process over an `ExportVfs` fixture.
//! A real multi-node forwarding venue (two hosts, upstream ownership change
//! and proxy process restart on the wire) remains a venue gate.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};

use crypto::identity::Uid;
use crypto::key::Key;
use crypto::lane::MeshLane;
use ds::tpht::store::BoxedStore;
use port::burst::LeaseIdentity;
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts, LeaseFence, QidVolatility};
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::{NOTAG, VERSION_AEAD};
use port::dat::Qid;
use port::devmnt::{ClientBootstrapDriver, FactotumRpcChan, MntAuthError};
use port::exportfs::{DialectDecision, ExportSession, ExportVfs, ServerBootstrapDriver};
use port::features::{ServerFeaturePolicy, FEAT_BURST_FENCED_WRITES};
use port::fid::VolatilityClass;
use port::forward::{
    CompletionTier, ForwardConfig, ForwardIdentity, ForwardVfs, UpstreamExportClient,
    UpstreamLink, ERR_FOREIGN_PRINCIPAL, ERR_QUEUE_FULL, ERR_UNAUTHENTICATED,
};
use port::lease::{
    set_lease_wait_hook, LeaseBroker, LeaseHub, LeaseTable, LEASE_ACK_TIMEOUT_MS,
};
use port::ras::OpenFormat;

type Table = LeaseTable<BoxedStore<8>>;
type Hub = LeaseHub<BoxedStore<8>>;

const FILE_PATH: u64 = 2;
const SECRET: [u8; 32] = [0x55; 32];

static TEST_LOCK: Mutex<()> = Mutex::new(());
static TEST_NOW_BASE: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1_000);
static RELAY_CLOCK_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1_000);
static CHAIN_RELAY1_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1_000);
static CHAIN_RELAY2_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1_000);

fn relay_clock() -> u64 {
    RELAY_CLOCK_MS.load(std::sync::atomic::Ordering::Relaxed)
}

fn chain_relay1_clock() -> u64 {
    CHAIN_RELAY1_MS.load(std::sync::atomic::Ordering::Relaxed)
}

fn chain_relay2_clock() -> u64 {
    CHAIN_RELAY2_MS.load(std::sync::atomic::Ordering::Relaxed)
}

fn serial() -> MutexGuard<'static, ()> {
    let guard = TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_lease_wait_hook(|| std::thread::yield_now());
    TEST_NOW_BASE.store(1_000, std::sync::atomic::Ordering::Relaxed);
    guard
}

fn test_clock() -> u64 {
    TEST_NOW_BASE.load(std::sync::atomic::Ordering::Relaxed)
}

fn identity(uid: u32, node: u8, cap: u8, client_id: u32) -> ForwardIdentity {
    ForwardIdentity {
        principal_uid: Uid::new(u64::from(uid)).ok(),
        peer_node: [node; 16],
        cap_token: [cap; 32],
        client_id,
    }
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

fn feature_exchange(
    server_policy: ServerFeaturePolicy,
    offer: u32,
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
        let (reply, mut ready, _) =
            server.on_plain_frame(&step, &mut factotum).expect("plain step");
        client.absorb(&reply);
        if let Some(session) = ready.take() {
            let secret = factotum.session_secret().expect("secret");
            let client_session = client.finish(secret);
            return (*session, client_session);
        }
    }
    panic!("handshake did not finish");
}

struct FixtureVfs {
    root: Qid,
    files: BTreeMap<Vec<u8>, (Qid, Vec<u8>)>,
    volatility: BTreeMap<u64, VolatilityClass>,
    next_path: u64,
    fail_write: bool,
    fail_sync: bool,
    write_log: Vec<(u64, u64, Vec<u8>)>,
    deadlines: Vec<Option<u64>>,
    sync_count: u64,
}

impl FixtureVfs {
    fn new() -> FixtureVfs {
        FixtureVfs {
            root: Qid { path: 1, vers: 0, typ: 0x80 },
            files: BTreeMap::new(),
            volatility: BTreeMap::new(),
            next_path: 2,
            fail_write: false,
            fail_sync: false,
            write_log: Vec::new(),
            deadlines: Vec::new(),
            sync_count: 0,
        }
    }

    fn add_file(&mut self, name: &[u8], bytes: &[u8]) -> Qid {
        let qid = Qid { path: self.next_path, vers: 0, typ: 0 };
        self.next_path += 1;
        self.files.insert(name.to_vec(), (qid, bytes.to_vec()));
        qid
    }

    fn set_volatility(&mut self, path: u64, class: VolatilityClass) {
        self.volatility.insert(path, class);
    }

    fn set_fail_write(&mut self, fail: bool) {
        self.fail_write = fail;
    }

    fn set_fail_sync(&mut self, fail: bool) {
        self.fail_sync = fail;
    }

    fn file(&self, path: u64) -> Vec<u8> {
        self.files
            .values()
            .find(|(qid, _)| qid.path == path)
            .map(|(_, data)| data.clone())
            .expect("file exists")
    }

    fn set_file(&mut self, path: u64, bytes: &[u8]) {
        let (_, data) = self
            .files
            .values_mut()
            .find(|(qid, _)| qid.path == path)
            .expect("file exists");
        *data = bytes.to_vec();
    }

    fn writes(&self) -> Vec<(u64, u64, Vec<u8>)> {
        self.write_log.clone()
    }

    fn sync_count(&self) -> u64 {
        self.sync_count
    }
}

impl ExportVfs for FixtureVfs {
    fn root_qid(&self) -> Qid {
        self.root
    }

    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        if from.path != self.root.path {
            return Err("no such file");
        }
        self.files
            .get(name)
            .map(|(qid, _)| *qid)
            .ok_or("no such file")
    }

    fn open(
        &mut self,
        _qid: &Qid,
        _mode: u8,
        _format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        Ok(())
    }

    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        let (_, bytes) = self
            .files
            .values()
            .find(|(q, _)| q.path == qid.path)
            .ok_or("no such file")?;
        let start = usize::try_from(offset).map_err(|_| "i/o error")?;
        if start >= bytes.len() {
            return Ok(Vec::new());
        }
        let end = start.saturating_add(count as usize).min(bytes.len());
        Ok(bytes[start..end].to_vec())
    }

    fn write(
        &mut self,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        if self.fail_write {
            return Err("i/o error");
        }
        let (q, bytes) = self
            .files
            .values_mut()
            .find(|(q, _)| q.path == qid.path)
            .ok_or("no such file")?;
        let start = usize::try_from(offset).map_err(|_| "i/o error")?;
        let end = start.checked_add(data.len()).ok_or("i/o error")?;
        if end > 64 * 1024 * 1024 {
            return Err("i/o error");
        }
        if end > bytes.len() {
            bytes.resize(end, 0);
        }
        bytes[start..end].copy_from_slice(data);
        self.write_log.push((q.path, offset, data.to_vec()));
        Ok(data.len() as u32)
    }

    fn create(
        &mut self,
        from: &Qid,
        name: &[u8],
        _mode: u8,
    ) -> core::result::Result<Qid, &'static str> {
        if from.path != self.root.path {
            return Err("not a directory");
        }
        if self.files.contains_key(name) {
            return Err("file exists");
        }
        Ok(self.add_file(name, b""))
    }

    fn remove(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        let before = self.files.len();
        self.files.retain(|_, (q, _)| q.path != qid.path);
        if self.files.len() == before {
            return Err("no such file");
        }
        Ok(())
    }

    fn clunk(&mut self, _qid: &Qid) {}

    fn volatility(&self, qid: &Qid) -> VolatilityClass {
        self.volatility
            .get(&qid.path)
            .copied()
            .unwrap_or(VolatilityClass::Immutable)
    }

    fn sync(&mut self, _qid: &Qid) -> core::result::Result<(), &'static str> {
        self.sync_count = self.sync_count.saturating_add(1);
        if self.fail_sync {
            return Err("durable sync failed");
        }
        Ok(())
    }

    fn set_request_deadline(&mut self, deadline_ns: Option<u64>, _arrived_ms: u64) {
        self.deadlines.push(deadline_ns);
    }
}

struct UpstreamState {
    server: ExportSession,
    vfs: FixtureVfs,
    closed: bool,
}

struct SharedLink {
    state: Arc<Mutex<UpstreamState>>,
}

impl UpstreamLink for SharedLink {
    fn exchange(&mut self, packet: &mut [u8]) -> core::result::Result<Vec<Vec<u8>>, &'static str> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err("forwarding: upstream session closed");
        }
        let mut factotum = MockFactotum;
        let UpstreamState { server, vfs, .. } = &mut *state;
        server
            .handle_packet(packet, vfs, 1_000, &mut factotum)
            .map_err(|_| "forwarding: upstream protocol error")
    }

    fn server_identity(&self) -> Option<ForwardIdentity> {
        let state = self.state.lock().unwrap();
        if !state.server.is_transport_authenticated() {
            return None;
        }
        Some(ForwardIdentity {
            principal_uid: state.server.principal_uid(),
            peer_node: state.server.peer_node()?,
            cap_token: state.server.cap_token(),
            client_id: state.server.client_id(),
        })
    }
}

fn fixture_parts(
    id: ForwardIdentity,
    initial: &[u8],
) -> (Arc<Mutex<UpstreamState>>, Session, Arc<Hub>) {
    let hub = Arc::new(Hub::new(Table::new(64).expect("lease table")));
    let (mut server, client_session) = feature_exchange(
        ServerFeaturePolicy { supported: FEAT_BURST_FENCED_WRITES },
        FEAT_BURST_FENCED_WRITES,
        8192,
    );
    server.set_lease(hub.clone(), id.client_id, test_clock);
    server.set_peer(Some(id.peer_node), Some(id.cap_token));
    server.set_principal_uid(id.principal_uid);
    let mut vfs = FixtureVfs::new();
    let file = vfs.add_file(b"file", initial);
    assert_eq!(file.path, FILE_PATH);
    vfs.set_volatility(file.path, VolatilityClass::Leased);
    let state = Arc::new(Mutex::new(UpstreamState { server, vfs, closed: false }));
    (state, client_session, hub)
}

fn make_upstream(
    state: Arc<Mutex<UpstreamState>>,
    session: Session,
    id: ForwardIdentity,
) -> UpstreamExportClient {
    let link = Box::new(SharedLink { state });
    UpstreamExportClient::new(session, 8192, id, link).expect("upstream adapter")
}

struct ProxySetup {
    state: Arc<Mutex<UpstreamState>>,
    hub: Arc<Hub>,
    proxy: ForwardVfs,
    file: Qid,
    lease: LeaseIdentity,
}

fn setup_proxy_config(id: ForwardIdentity, initial: &[u8], config: ForwardConfig) -> ProxySetup {
    let (state, session, hub) = fixture_parts(id, initial);
    let upstream = make_upstream(Arc::clone(&state), session, id);
    let mut proxy = ForwardVfs::new(id, upstream, config).expect("forwarding proxy");
    let broker: Arc<dyn LeaseBroker> = hub.clone();
    proxy.set_lease_broker(Some(broker));
    let root = proxy.root_qid();
    let file = proxy.walk(&root, b"file").expect("walk upstream file");
    proxy.open(&file, 1, OpenFormat::Ascii).expect("open upstream file");
    let lease = LeaseIdentity { client_id: id.client_id, lease_generation: 1 };
    proxy.bind_lease(file.path, lease).expect("bind forwarding lease");
    assert_eq!(hub.lease_generation(FILE_PATH), Some(1));
    ProxySetup { state, hub, proxy, file, lease }
}

fn setup_proxy(id: ForwardIdentity, initial: &[u8]) -> ProxySetup {
    setup_proxy_config(id, initial, ForwardConfig::new())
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
    let mut reply = replies.into_iter().next().expect("the server replies");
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
    Reply { typ: rtyp, tag: rtag, handle: rhandle, msg: message, volatility: parsed.qid_volatility }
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

// ---------------------------------------------------------------------------
// Vertical tracer: one forwarded write whose Tsync completes only after the
// upstream ExportVfs::sync Durable Commit succeeds.
// ---------------------------------------------------------------------------

#[test]
fn aead_forwarding_vertical_tracer_write_tsync_upstream_durable_commit() {
    let _serial = serial();
    let id = identity(1001, 0x11, 0x22, 1);
    let (state, session, hub) = fixture_parts(id, b"hello");
    let upstream = make_upstream(Arc::clone(&state), session, id);
    let mut proxy = ForwardVfs::new(id, upstream, ForwardConfig::new()).expect("proxy");
    let broker: Arc<dyn LeaseBroker> = hub.clone();
    proxy.set_lease_broker(Some(broker));

    let root = proxy.root_qid();
    let file = proxy.walk(&root, b"file").expect("walk");
    proxy.open(&file, 1, OpenFormat::Ascii).expect("open");

    let (mut front_server, mut front_client) = feature_exchange(
        ServerFeaturePolicy { supported: FEAT_BURST_FENCED_WRITES },
        FEAT_BURST_FENCED_WRITES,
        8192,
    );
    front_server.set_lease(hub.clone(), id.client_id, test_clock);
    front_server.set_peer(Some(id.peer_node), Some(id.cap_token));
    front_server.set_principal_uid(id.principal_uid);

    let root_handle = attach(&mut front_client, &mut front_server, &mut proxy, 1_000);
    let file_handle =
        walk_file(&mut front_client, &mut front_server, &mut proxy, root_handle, 2, 2, 1_000);
    let open = open_file(&mut front_client, &mut front_server, &mut proxy, 2, file_handle, 1, 3, 1_000);
    let granted = open.volatility.expect("front lease grant");
    assert_eq!(granted.lease_gen, 1);
    assert_eq!(granted.granted_mode, 2);

    let fence = LeaseFence { client_id: id.client_id, lease_generation: granted.lease_gen };
    let write_exts = Exts { lease_fence: Some(fence), ..Exts::default() };
    let write_reply = rpc_on(
        &mut front_client,
        &mut front_server,
        &mut proxy,
        wire::TWRITE,
        4,
        file_handle,
        &write_exts,
        &Msg::Twrite { fid: 2, offset: 0, data: b"vertical".to_vec() },
        1_000,
    );
    assert!(matches!(write_reply.msg, Msg::Rwrite { count: 8 }));
    assert_eq!(
        proxy.write_response_tier(),
        CompletionTier::TransportAck,
        "proxy Rwrite while queued represents transport/queue acceptance only"
    );
    assert!(matches!(proxy.last_sync_tier(), None));
    {
        let st = state.lock().unwrap();
        assert_eq!(st.vfs.file(FILE_PATH), b"hello", "not forwarded before the queue drains");
        assert_eq!(st.vfs.sync_count(), 0);
        assert!(st.vfs.writes().is_empty());
    }

    let sync_reply = rpc_on(
        &mut front_client,
        &mut front_server,
        &mut proxy,
        wire::TSYNC,
        5,
        file_handle,
        &Exts::default(),
        &Msg::Tsync { lease_generation: granted.lease_gen },
        1_000,
    );
    assert_eq!(sync_reply.typ, wire::RSYNC);
    assert_eq!(sync_reply.tag, 5);
    assert!(matches!(sync_reply.msg, Msg::Rsync));
    {
        let st = state.lock().unwrap();
        assert_eq!(st.vfs.file(FILE_PATH), b"vertical");
        assert_eq!(st.vfs.sync_count(), 1, "Rsync followed upstream ExportVfs::sync");
        let writes = st.vfs.writes();
        assert_eq!(writes.len(), 1);
        assert_eq!((writes[0].0, writes[0].1), (FILE_PATH, 0));
        assert_eq!(writes[0].2, b"vertical");
    }
    assert_eq!(proxy.last_sync_tier(), Some(CompletionTier::DurableCommit));
    assert_eq!(proxy.sticky_error(), None);
    assert_eq!(proxy.queue_stats().retained_records, 0);

    // A failed upstream durable hook must produce Rerror, never Rsync, and
    // must not claim a durable tier.
    let second = rpc_on(
        &mut front_client,
        &mut front_server,
        &mut proxy,
        wire::TWRITE,
        6,
        file_handle,
        &write_exts,
        &Msg::Twrite { fid: 2, offset: 8, data: b"FAIL".to_vec() },
        1_000,
    );
    assert!(matches!(second.msg, Msg::Rwrite { count: 4 }));
    state.lock().unwrap().vfs.set_fail_sync(true);
    let failed_sync = rpc_on(
        &mut front_client,
        &mut front_server,
        &mut proxy,
        wire::TSYNC,
        7,
        file_handle,
        &Exts::default(),
        &Msg::Tsync { lease_generation: granted.lease_gen },
        1_000,
    );
    match &failed_sync.msg {
        Msg::Rerror { ename } => assert_eq!(ename, b"durable sync failed"),
        other => panic!("expected Rerror, got {other:?}"),
    }
    assert_eq!(failed_sync.typ, wire::RERROR);
    assert!(proxy.last_sync_tier().is_none());
    assert_eq_sticky(&proxy, "durable sync failed");
    assert_eq!(proxy.queue_stats().retained_records, 1, "unconfirmed write retained");

    state.lock().unwrap().vfs.set_fail_sync(false);
    let recovered = rpc_on(
        &mut front_client,
        &mut front_server,
        &mut proxy,
        wire::TSYNC,
        8,
        file_handle,
        &Exts::default(),
        &Msg::Tsync { lease_generation: granted.lease_gen },
        1_000,
    );
    assert_eq!(recovered.typ, wire::RSYNC);
    assert!(matches!(recovered.msg, Msg::Rsync));
    assert_eq!(proxy.last_sync_tier(), Some(CompletionTier::DurableCommit));
    assert_eq!(proxy.sticky_error(), None);
    assert_eq!(proxy.queue_stats().retained_records, 0);
    assert!(state.lock().unwrap().vfs.sync_count() >= 3);
}

fn assert_eq_sticky(proxy: &ForwardVfs, expected: &str) {
    assert_eq!(proxy.sticky_error(), Some(expected));
}

// ---------------------------------------------------------------------------
// Gate: principal/capability isolation and overlapping-write order.
// ---------------------------------------------------------------------------

#[test]
fn aead_forwarding_preserves_principal_and_overlap_order() {
    let _serial = serial();
    let id_a = identity(1001, 0x11, 0x22, 1);
    let id_b = identity(1002, 0x33, 0x44, 2);
    let mut a = setup_proxy(id_a, &[b'.'; 16]);
    let mut b = setup_proxy(id_b, &[b'-'; 16]);

    assert_eq!(a.proxy.write(&a.file, 0, b"AAA").expect("A queue"), 3);
    assert!(a.proxy.step().is_ok());
    assert_eq!(b.proxy.write(&b.file, 0, b"BBB").expect("B queue"), 3);
    assert!(b.proxy.step().is_ok());
    assert!(a.proxy.sync(&a.file).is_ok());
    assert!(b.proxy.sync(&b.file).is_ok());
    assert_eq!(&a.state.lock().unwrap().vfs.file(FILE_PATH)[..3], b"AAA");
    assert_eq!(&b.state.lock().unwrap().vfs.file(FILE_PATH)[..3], b"BBB");
    assert_eq!(b.state.lock().unwrap().vfs.file(FILE_PATH)[3], b'-');

    // A foreign lease client cannot enqueue into A's principal queue.
    let foreign_lease = LeaseIdentity { client_id: 2, lease_generation: 1 };
    let before = a.proxy.queue_stats();
    assert!(a.proxy.write_with_lease(a.file.path, 0, b"X", foreign_lease).is_err());
    assert_eq!(a.proxy.queue_stats(), before);

    // Unauthenticated identity and foreign principal/capability pairs are
    // refused before any upstream access.
    let unauth = ForwardIdentity { principal_uid: None, ..id_a };
    let (state_u, session_u, _hub_u) = fixture_parts(id_a, b"u");
    let link_u = Box::new(SharedLink { state: Arc::clone(&state_u) });
    match UpstreamExportClient::new(session_u, 8192, unauth, link_u) {
        Err(err) => assert!(err == ERR_UNAUTHENTICATED || err == ERR_FOREIGN_PRINCIPAL),
        Ok(_) => panic!("unauthenticated upstream identity must be refused"),
    }
    let (state_f, session_f, _hub_f) = fixture_parts(id_b, b"f");
    let upstream_f = make_upstream(Arc::clone(&state_f), session_f, id_b);
    match ForwardVfs::new(id_a, upstream_f, ForwardConfig::new()) {
        Err(err) => assert!(err == ERR_FOREIGN_PRINCIPAL || err == ERR_UNAUTHENTICATED),
        Ok(_) => panic!("foreign principal upstream must be refused"),
    }
    let (state_z, session_z, _hub_z) = fixture_parts(id_a, b"z");
    let zero = ForwardIdentity { cap_token: [0u8; 32], ..id_a };
    let link_z = Box::new(SharedLink { state: Arc::clone(&state_z) });
    assert!(UpstreamExportClient::new(session_z, 8192, zero, link_z).is_err());

    // A tampered upstream capability token is caught on the sealed reply.
    let (state_c, session_c, _hub_c) = fixture_parts(id_a, b"cap");
    let mut upstream_c = make_upstream(Arc::clone(&state_c), session_c, id_a);
    state_c.lock().unwrap().server.set_peer(Some(id_a.peer_node), Some([0x99; 32]));
    let root_c = upstream_c.root();
    assert!(
        upstream_c.walk(&root_c, b"file").is_err(),
        "reply capability token must match the authenticated upstream binding"
    );

    // Overlapping writes keep strict queue order; only adjacent, exact
    // non-overlapping ranges coalesce.
    let id_o = identity(2001, 0x55, 0x66, 3);
    let mut order = setup_proxy(id_o, &[0u8; 16]);
    assert_eq!(order.proxy.write(&order.file, 0, b"AAAA").expect("w1"), 4);
    assert_eq!(order.proxy.write(&order.file, 2, b"BBBB").expect("w2"), 4);
    assert_eq!(order.proxy.write(&order.file, 0, b"CC").expect("w3"), 2);
    assert_eq!(order.proxy.write(&order.file, 8, b"xx").expect("w4"), 2);
    assert_eq!(order.proxy.write(&order.file, 10, b"yy").expect("w5"), 2);
    let step = order.proxy.step().expect("forward batch");
    assert_eq!(step.records_forwarded, 5);
    assert_eq!(step.ops, 4, "the two adjacent writes coalesce; overlaps never do");
    assert_eq!(step.coalesced, 1);
    assert_eq!(step.completion_tier, Some(CompletionTier::RemoteWriteCompletion));
    let writes = order.state.lock().unwrap().vfs.writes();
    assert_eq!(writes.len(), 4);
    assert_eq!((writes[0].1, writes[0].2.clone()), (0, b"AAAA".to_vec()));
    assert_eq!((writes[1].1, writes[1].2.clone()), (2, b"BBBB".to_vec()));
    assert_eq!((writes[2].1, writes[2].2.clone()), (0, b"CC".to_vec()));
    assert_eq!((writes[3].1, writes[3].2.clone()), (8, b"xxyy".to_vec()));
    let file = order.state.lock().unwrap().vfs.file(FILE_PATH);
    assert_eq!(&file[..8], b"CCBBBB\0\0");
    assert_eq!(&file[8..12], b"xxyy");
    order.proxy.sync(&order.file).expect("sync overlap writes");
    assert_eq!(order.proxy.last_sync_tier(), Some(CompletionTier::DurableCommit));
}

// ---------------------------------------------------------------------------
// Gate: bounded forwarding queues, batches, and backpressure.
// ---------------------------------------------------------------------------

#[test]
fn aead_forwarding_queue_and_backpressure_are_bounded() {
    let _serial = serial();
    let id = identity(3001, 0x21, 0x31, 4);
    let config = ForwardConfig {
        max_records: 2,
        max_bytes: 100,
        batch_records: 2,
        batch_bytes: 100,
        max_revokes: 1,
    };
    let mut bounded = setup_proxy_config(id, b"01234567", config);
    assert_eq!(bounded.proxy.write(&bounded.file, 0, b"A").expect("q1"), 1);
    assert_eq!(bounded.proxy.write(&bounded.file, 1, b"B").expect("q2"), 1);
    assert_eq!(bounded.proxy.write(&bounded.file, 2, b"C"), Err(ERR_QUEUE_FULL));
    let stats = bounded.proxy.queue_stats();
    assert_eq!(stats.retained_records, 2);
    assert_eq!(stats.pending_records, 2);
    assert_eq!(stats.retained_bytes, 2);
    assert_eq!(stats.max_records, 2);
    assert_eq!(stats.max_bytes, 100);

    let step = bounded.proxy.step().expect("bounded batch");
    assert!(step.records_forwarded <= 2);
    assert!(step.bytes_forwarded <= 100);
    assert!(step.ops <= step.records_forwarded);
    let stats = bounded.proxy.queue_stats();
    assert_eq!(stats.retained_records, 2, "retained until Durable Commit");
    assert_eq!(stats.pending_records, 0);
    assert_eq!(stats.forwarded_records, 2);
    // Capacity still counts unconfirmed writes until durable sync reclaims.
    assert_eq!(bounded.proxy.write(&bounded.file, 2, b"C"), Err(ERR_QUEUE_FULL));
    bounded.proxy.sync(&bounded.file).expect("durable reclaim");
    assert_eq!(bounded.proxy.queue_stats().retained_records, 0);
    assert_eq!(bounded.proxy.write(&bounded.file, 2, b"C").expect("space after reclaim"), 1);
    assert!(bounded.proxy.step().is_ok());
    assert!(bounded.proxy.sync(&bounded.file).is_ok());

    // Byte bound independently rejects an oversized queue append.
    let id_bytes = identity(3002, 0x21, 0x31, 4);
    let byte_config = ForwardConfig {
        max_records: 10,
        max_bytes: 3,
        batch_records: 10,
        batch_bytes: 3,
        max_revokes: 1,
    };
    let mut byte_bounded = setup_proxy_config(id_bytes, b"01234567", byte_config);
    assert_eq!(byte_bounded.proxy.write(&byte_bounded.file, 0, b"abc").expect("bytes"), 3);
    assert_eq!(byte_bounded.proxy.write(&byte_bounded.file, 3, b"d"), Err(ERR_QUEUE_FULL));
    assert_eq!(byte_bounded.proxy.queue_stats().retained_bytes, 3);

    // Batch bounds hold across batches and byte bounds reject a second op.
    let id_batch = identity(3003, 0x21, 0x31, 4);
    let batch_config = ForwardConfig {
        max_records: 10,
        max_bytes: 100,
        batch_records: 10,
        batch_bytes: 3,
        max_revokes: 1,
    };
    let mut batch = setup_proxy_config(id_batch, &[0u8; 32], batch_config);
    for offset in [0u64, 10, 20] {
        assert_eq!(batch.proxy.write(&batch.file, offset, b"zz").expect("batch queue"), 2);
    }
    let mut total = 0;
    while batch.proxy.queue_stats().pending_records > 0 {
        let out = batch.proxy.step().expect("bounded step");
        assert!(out.records_forwarded >= 1);
        assert!(out.records_forwarded <= 10);
        assert!(out.bytes_forwarded <= 3);
        total += out.records_forwarded;
    }
    assert_eq!(total, 3);
    assert!(batch.proxy.sync(&batch.file).is_ok());

}

// ---------------------------------------------------------------------------
// Gate: Tsync drains the proxy queue and reports Durable Commit only after
// upstream ExportVfs::sync succeeds.
// ---------------------------------------------------------------------------

#[test]
fn aead_forwarding_tsync_waits_for_upstream_durable_commit() {
    let _serial = serial();
    let id = identity(4001, 0x41, 0x51, 5);
    let mut setup = setup_proxy(id, b"hello");
    assert_eq!(setup.proxy.write(&setup.file, 0, b"SYNC!").expect("queue"), 5);
    assert_eq!(setup.proxy.queue_stats().pending_records, 1);
    assert_eq!(setup.state.lock().unwrap().vfs.sync_count(), 0);
    assert_eq!(setup.state.lock().unwrap().vfs.file(FILE_PATH), b"hello");

    // Transport/queue acceptance never implies durable commit.
    assert!(!CompletionTier::TransportAck.implies(CompletionTier::DurableCommit));
    assert!(!CompletionTier::RemoteWriteCompletion.implies(CompletionTier::DurableCommit));
    assert!(CompletionTier::DurableCommit.implies(CompletionTier::TransportAck));

    setup.proxy.sync(&setup.file).expect("Tsync drains and commits");
    {
        let st = setup.state.lock().unwrap();
        assert_eq!(st.vfs.file(FILE_PATH), b"SYNC!");
        assert_eq!(st.vfs.sync_count(), 1);
        let writes = st.vfs.writes();
        assert_eq!(writes.len(), 1);
        assert_eq!(writes[0].2, b"SYNC!");
    }
    assert_eq!(setup.proxy.last_sync_tier(), Some(CompletionTier::DurableCommit));
    assert_eq!(setup.proxy.sticky_error(), None);
    assert_eq!(setup.proxy.queue_stats().retained_records, 0);

    // Upstream sync failure: drain happened, but Tsync fails and retains the
    // unconfirmed records for retry; no durable tier is reported.
    assert_eq!(setup.proxy.write(&setup.file, 0, b"FAIL!").expect("queue2"), 5);
    setup.state.lock().unwrap().vfs.set_fail_sync(true);
    let err = setup.proxy.sync(&setup.file).expect_err("upstream sync failed");
    assert_eq!(err, "durable sync failed");
    assert_eq!(setup.state.lock().unwrap().vfs.sync_count(), 2);
    assert_eq!(setup.state.lock().unwrap().vfs.file(FILE_PATH), b"FAIL!");
    assert_eq_sticky(&setup.proxy, "durable sync failed");
    assert!(setup.proxy.last_sync_tier().is_none());
    assert_eq!(setup.proxy.queue_stats().retained_records, 1);
    assert_eq!(setup.proxy.queue_stats().forwarded_records, 1);
    assert!(setup.proxy.write(&setup.file, 0, b"x").is_err(), "sticky rejects new forwards");

    setup.state.lock().unwrap().vfs.set_fail_sync(false);
    setup.proxy.sync(&setup.file).expect("retry durable sync");
    assert_eq!(setup.proxy.last_sync_tier(), Some(CompletionTier::DurableCommit));
    assert_eq!(setup.proxy.sticky_error(), None);
    assert_eq!(setup.proxy.queue_stats().retained_records, 0);
    assert_eq!(setup.state.lock().unwrap().vfs.sync_count(), 3);
}

// ---------------------------------------------------------------------------
// Gate: stale client/generation is rejected and never forwarded after an
// upstream ownership change.
// ---------------------------------------------------------------------------

#[test]
fn aead_forwarding_stale_generation_is_rejected() {
    let _serial = serial();
    let id = identity(5001, 0x61, 0x71, 6);
    let mut setup = setup_proxy(id, b"hello");
    assert_eq!(setup.proxy.write_with_lease(
        setup.file.path,
        0,
        b"x",
        LeaseIdentity { client_id: id.client_id, lease_generation: 2 },
    ), Err("invalid lease generation"));
    assert_eq!(setup.proxy.write_with_lease(
        setup.file.path,
        0,
        b"x",
        LeaseIdentity { client_id: 99, lease_generation: 1 },
    ), Err("permission denied"));
    assert_eq!(setup.proxy.write(&setup.file, 0, b"old").expect("queue old"), 3);

    // Ownership change at the upstream lease table: revoke timeout fences
    // client 6 and bumps the generation to a new owner.
    let wait = setup.hub.request_write(FILE_PATH, 2, 1_000).expect("upgrade").expect("revoke wait");
    assert_eq!(wait.lease_gen, 1);
    let fences = setup.hub.table().poll_timeouts(1_000 + LEASE_ACK_TIMEOUT_MS);
    assert_eq!(fences.len(), 1);
    assert_eq!(setup.hub.lease_generation(FILE_PATH), Some(2));
    assert!(setup.hub.is_client_fenced(id.client_id));
    setup.state.lock().unwrap().vfs.set_file(FILE_PATH, b"new-owner");

    let err = setup.proxy.step().expect_err("stale generation must be rejected");
    assert!(
        err.contains("stale") || err.contains("permission") || err.contains("fenced"),
        "unexpected stale error {err}"
    );
    assert!(setup.proxy.sticky_error().is_some());
    assert!(setup.proxy.sync(&setup.file).is_err(), "sticky stale failure fails Tsync");
    {
        let st = setup.state.lock().unwrap();
        assert_eq!(st.vfs.file(FILE_PATH), b"new-owner");
        assert!(st.vfs.writes().is_empty(), "stale write never reached upstream");
        assert_eq!(st.vfs.sync_count(), 0);
    }

    // Even if the proxy has no local broker view, the upstream fence rejects
    // the stale generation and the proxy records a sticky failure.
    let id2 = identity(5002, 0x62, 0x72, 7);
    let mut upstream_only = setup_proxy(id2, b"hello");
    upstream_only.proxy.set_lease_broker(None);
    assert_eq!(upstream_only.proxy.write(&upstream_only.file, 0, b"old2").expect("queue"), 4);
    let wait2 = upstream_only.hub.request_write(FILE_PATH, 8, 1_000).expect("upgrade").expect("wait");
    assert_eq!(wait2.lease_gen, 1);
    let fences2 = upstream_only.hub.table().poll_timeouts(1_000 + LEASE_ACK_TIMEOUT_MS);
    assert_eq!(fences2.len(), 1);
    upstream_only.state.lock().unwrap().vfs.set_file(FILE_PATH, b"new-owner-2");
    let err2 = upstream_only.proxy_step_expect_err();
    assert!(
        err2.contains("stale") || err2.contains("permission") || err2.contains("fenced"),
        "unexpected upstream stale error {err2}"
    );
    assert!(upstream_only.proxy.sticky_error().is_some());
    {
        let st = upstream_only.state.lock().unwrap();
        assert_eq!(st.vfs.file(FILE_PATH), b"new-owner-2");
        assert!(st.vfs.writes().is_empty());
    }
}

impl ProxySetup {
    fn proxy_step_expect_err(&mut self) -> &'static str {
        self.proxy.step().expect_err("stale upstream fence must fail")
    }
}

// ---------------------------------------------------------------------------
// Gate: upstream failures are sticky and never produce false success.
// ---------------------------------------------------------------------------

#[test]
fn aead_forwarding_failure_never_returns_false_success() {
    let _serial = serial();
    let id = identity(6001, 0x81, 0x91, 8);
    let mut setup = setup_proxy(id, b"hello");
    assert_eq!(setup.proxy.write(&setup.file, 0, b"data").expect("queue"), 4);

    setup.state.lock().unwrap().vfs.set_fail_write(true);
    let err = setup.proxy.step().expect_err("upstream write failure");
    assert_eq!(err, "i/o error");
    assert_eq!(setup.proxy.sticky_error(), Some("i/o error"));
    assert_eq!(setup.proxy.queue_stats().pending_records, 1);
    assert_eq!(setup.proxy.queue_stats().retained_records, 1);
    assert!(setup.proxy.write(&setup.file, 0, b"new").is_err(), "sticky blocks new forwards");
    assert!(setup.proxy.step().is_err(), "sticky still surfaced");
    assert!(setup.proxy.sync(&setup.file).is_err(), "Tsync propagates sticky");
    assert!(setup.proxy.last_sync_tier().is_none());
    assert_eq!(setup.state.lock().unwrap().vfs.sync_count(), 0);
    assert_eq!(setup.state.lock().unwrap().vfs.file(FILE_PATH), b"hello");

    // The write retry succeeds, then the upstream durable hook fails: the
    // data may be present, but no durable success is reported.
    setup.state.lock().unwrap().vfs.set_fail_write(false);
    setup.state.lock().unwrap().vfs.set_fail_sync(true);
    let err = setup.proxy.sync(&setup.file).expect_err("upstream durable failure");
    assert_eq!(err, "durable sync failed");
    assert_eq!(setup.proxy.sticky_error(), Some("durable sync failed"));
    assert!(setup.proxy.last_sync_tier().is_none());
    assert_eq!(setup.state.lock().unwrap().vfs.sync_count(), 1);
    assert_eq!(&setup.state.lock().unwrap().vfs.file(FILE_PATH)[..4], b"data");
    assert_eq!(setup.proxy.queue_stats().retained_records, 1);
    assert_eq!(setup.proxy.queue_stats().forwarded_records, 1);
    assert!(setup.proxy.write(&setup.file, 0, b"new").is_err());

    // Only a successful upstream Durable Commit clears the sticky failure.
    setup.state.lock().unwrap().vfs.set_fail_sync(false);
    setup.proxy.sync(&setup.file).expect("recover durable commit");
    assert_eq!(setup.proxy.sticky_error(), None);
    assert_eq!(setup.proxy.last_sync_tier(), Some(CompletionTier::DurableCommit));
    assert_eq!(setup.proxy.queue_stats().retained_records, 0);
    assert_eq!(setup.proxy.write(&setup.file, 0, b"ok").expect("post recovery"), 2);
    assert!(setup.proxy.sync(&setup.file).is_ok());
}

// ---------------------------------------------------------------------------
// Supporting gates: revoke barrier priority and proxy restart/reconnect.
// ---------------------------------------------------------------------------

#[test]
fn aead_forwarding_revoke_barrier_drains_and_syncs_before_ack() {
    let _serial = serial();
    let id = identity(7001, 0xa1, 0xb1, 9);
    let config = ForwardConfig {
        max_records: 10,
        max_bytes: 100,
        batch_records: 1,
        batch_bytes: 100,
        max_revokes: 2,
    };
    let mut setup = setup_proxy_config(id, &[0u8; 16], config);
    assert_eq!(setup.proxy.write(&setup.file, 0, b"abcd").expect("q1"), 4);
    assert_eq!(setup.proxy.write(&setup.file, 4, b"efgh").expect("q2"), 4);
    setup.proxy.note_revoke(setup.file.path, setup.lease).expect("revoke barrier");
    assert_eq!(setup.proxy.pending_revokes(), 1);
    assert!(setup.proxy.write(&setup.file, 8, b"i").is_err(), "writes quiesced during revoke");

    let first = setup.proxy.step().expect("barrier first batch");
    assert!(!first.revoke_acked);
    assert_eq!(first.records_forwarded, 1);
    assert_eq!(setup.state.lock().unwrap().vfs.sync_count(), 0);
    assert_eq!(setup.proxy.pending_revokes(), 1);

    let second = setup.proxy.step().expect("barrier drain+sync");
    assert_eq!(second.records_forwarded, 1);
    assert!(second.revoke_acked);
    assert_eq!(second.syncs, 1);
    assert_eq!(second.completion_tier, Some(CompletionTier::DurableCommit));
    assert_eq!(setup.state.lock().unwrap().vfs.sync_count(), 1);
    assert_eq!(&setup.state.lock().unwrap().vfs.file(FILE_PATH)[..8], b"abcdefgh");
    assert_eq!(setup.proxy.pending_revokes(), 0);
    assert_eq!(setup.proxy.queue_stats().retained_records, 0);
    assert!(setup.proxy.write(&setup.file, 8, b"i").is_err(), "revoked generation stays closed");

    // A failed barrier sync never emits an acknowledgement; retry after
    // recovery does.
    let id_fail = identity(7002, 0xa1, 0xb1, 9);
    let mut failing = setup_proxy_config(id_fail, &[0u8; 16], config);
    assert_eq!(failing.proxy.write(&failing.file, 0, b"wxyz").expect("q"), 4);
    failing.proxy.note_revoke(failing.file.path, failing.lease).expect("barrier");
    failing.state.lock().unwrap().vfs.set_fail_sync(true);
    assert!(failing.proxy.step().is_err());
    assert_eq!(failing.proxy.pending_revokes(), 1);
    assert_eq!(failing.state.lock().unwrap().vfs.sync_count(), 1);
    assert!(failing.proxy.sticky_error().is_some());
    failing.state.lock().unwrap().vfs.set_fail_sync(false);
    let retried = failing.proxy.step().expect("barrier retry");
    assert!(retried.revoke_acked);
    assert_eq!(retried.syncs, 1);
    assert_eq!(failing.proxy.pending_revokes(), 0);
    assert_eq!(failing.proxy.sticky_error(), None);
    assert_eq!(failing.state.lock().unwrap().vfs.sync_count(), 2);
}

#[test]
fn aead_forwarding_proxy_restart_preserves_identity_and_ordering() {
    let _serial = serial();
    let id = identity(8001, 0xc1, 0xd1, 10);
    let mut setup = setup_proxy(id, &[0u8; 16]);
    assert_eq!(setup.proxy.write(&setup.file, 0, b"AAAA").expect("w1"), 4);
    assert_eq!(setup.proxy.write(&setup.file, 5, b"BB").expect("w2"), 2);
    let saved = setup.proxy.export_state();
    assert_eq!(saved.identity, id);
    assert_eq!(saved.entries.len(), 2);

    // Proxy restart against a fresh upstream session with the same persisted
    // identity/tree: unconfirmed writes survive and remain ordered.
    let (state2, session2, hub2) = fixture_parts(id, &[0u8; 16]);
    let upstream2 = make_upstream(Arc::clone(&state2), session2, id);
    let mut restarted = ForwardVfs::restore(upstream2, saved.clone()).expect("restore");
    let broker2: Arc<dyn LeaseBroker> = hub2;
    restarted.set_lease_broker(Some(broker2));
    assert!(restarted.sticky_error().is_some(), "restart uncertainty is sticky");
    assert!(restarted.write(&setup.file, 0, b"nope").is_err());
    assert!(restarted.step().is_err(), "sticky propagates until durable commit");
    assert!(state2.lock().unwrap().vfs.writes().is_empty());

    restarted.sync_lease(&setup.file, setup.lease).expect("replay+durable");
    assert_eq!(restarted.sticky_error(), None);
    assert_eq!(restarted.last_sync_tier(), Some(CompletionTier::DurableCommit));
    {
        let st = state2.lock().unwrap();
        let writes = st.vfs.writes();
        assert_eq!(writes.len(), 2);
        assert_eq!((writes[0].1, writes[0].2.clone()), (0, b"AAAA".to_vec()));
        assert_eq!((writes[1].1, writes[1].2.clone()), (5, b"BB".to_vec()));
        assert_eq!(&st.vfs.file(FILE_PATH)[..4], b"AAAA");
        assert_eq!(&st.vfs.file(FILE_PATH)[5..7], b"BB");
    }

    // A restored state cannot be bound to a foreign principal's upstream.
    let foreign = identity(8002, 0xc2, 0xd2, 11);
    let (fstate, fsession, _fhub) = fixture_parts(foreign, &[0u8; 16]);
    let fupstream = make_upstream(Arc::clone(&fstate), fsession, foreign);
    assert!(ForwardVfs::restore(fupstream, saved.clone()).is_err());

    // Reconnect after an uncertain upstream session preserves ordering and
    // requires a fresh Durable Commit before clearing the sticky error.
    let id_r = identity(8003, 0xc3, 0xd3, 12);
    let mut live = setup_proxy(id_r, &[0u8; 16]);
    assert_eq!(live.proxy.write(&live.file, 0, b"old").expect("queue"), 3);
    live.proxy.step().expect("forward before failure");
    live.state.lock().unwrap().vfs.set_fail_sync(true);
    assert!(live.proxy.sync(&live.file).is_err());
    assert_eq!(&live.state.lock().unwrap().vfs.file(FILE_PATH)[..3], b"old");
    let (new_state, new_session, new_hub) = fixture_parts(id_r, &[0u8; 16]);
    let new_upstream = make_upstream(Arc::clone(&new_state), new_session, id_r);
    live.proxy.reconnect(new_upstream).expect("reconnect same identity");
    let broker: Arc<dyn LeaseBroker> = new_hub;
    live.proxy.set_lease_broker(Some(broker));
    assert!(live.proxy.sticky_error().is_some(), "uncertain reconnect stays sticky");
    assert!(live.proxy.write(&live.file, 0, b"x").is_err());
    live.proxy.sync(&live.file).expect("reconnect durable replay");
    assert_eq!(live.proxy.sticky_error(), None);
    assert_eq!(&new_state.lock().unwrap().vfs.file(FILE_PATH)[..3], b"old");
    assert_eq!(live.proxy.last_sync_tier(), Some(CompletionTier::DurableCommit));
}


#[test]
fn relay_forwards_deducted_deadline_and_drops_expired_requests() {
    let _serial = serial();
    RELAY_CLOCK_MS.store(1_000, std::sync::atomic::Ordering::Relaxed);
    let id = identity(8101, 0xe1, 0xf1, 13);
    let mut setup = setup_proxy(id, b"data");
    setup.state.lock().unwrap().vfs.deadlines.clear();
    setup.proxy.set_relay_clock(relay_clock);

    // Arrived at 1000 ms with a 1 s budget; forwarded at 1250 ms leaves
    // 750 ms of relative deadline on the upstream request TLV.
    RELAY_CLOCK_MS.store(1_250, std::sync::atomic::Ordering::Relaxed);
    setup.proxy.set_request_deadline(Some(1_000_000_000), 1_000);
    assert_eq!(setup.proxy.read(&setup.file, 0, 4).expect("live read"), b"data");
    assert_eq!(
        setup.state.lock().unwrap().vfs.deadlines.last().copied(),
        Some(Some(750_000_000)),
        "the relay deducted its 250 ms residence time"
    );

    // A request arriving before the deadline but forwarded after it expires
    // is dropped locally before any upstream exchange.
    let before = setup.state.lock().unwrap().vfs.deadlines.len();
    RELAY_CLOCK_MS.store(2_500, std::sync::atomic::Ordering::Relaxed);
    setup.proxy.set_request_deadline(Some(1_000_000_000), 1_000);
    assert_eq!(
        setup.proxy.read(&setup.file, 0, 4),
        Err(port::forward::ERR_DEADLINE_EXPIRED)
    );
    assert_eq!(
        setup.state.lock().unwrap().vfs.deadlines.len(),
        before,
        "an expired forwarded request never reaches upstream"
    );

    // Clearing the deadline restores an ordinary forwarded request.
    setup.proxy.set_request_deadline(None, 0);
    assert_eq!(setup.proxy.read(&setup.file, 0, 4).expect("no deadline"), b"data");
    assert_eq!(
        setup.state.lock().unwrap().vfs.deadlines.last().copied(),
        Some(None)
    );
}


struct ChainState {
    server: ExportSession,
    relay: ForwardVfs,
    now_ms: u64,
    closed: bool,
}

struct ChainLink {
    state: Arc<Mutex<ChainState>>,
}

impl UpstreamLink for ChainLink {
    fn exchange(&mut self, packet: &mut [u8]) -> core::result::Result<Vec<Vec<u8>>, &'static str> {
        let mut state = self.state.lock().unwrap();
        if state.closed {
            return Err("forwarding: chain session closed");
        }
        let now = state.now_ms;
        let mut factotum = MockFactotum;
        let ChainState { server, relay, .. } = &mut *state;
        server
            .handle_packet(packet, relay, now, &mut factotum)
            .map_err(|_| "forwarding: chain protocol error")
    }

    fn server_identity(&self) -> Option<ForwardIdentity> {
        let state = self.state.lock().unwrap();
        if !state.server.is_transport_authenticated() {
            return None;
        }
        Some(ForwardIdentity {
            principal_uid: state.server.principal_uid(),
            peer_node: state.server.peer_node()?,
            cap_token: state.server.cap_token(),
            client_id: state.server.client_id(),
        })
    }
}

#[test]
fn relay_chain_deducts_each_hop_and_drops_expired_before_origin() {
    let _serial = serial();
    CHAIN_RELAY1_MS.store(1_000, std::sync::atomic::Ordering::Relaxed);
    CHAIN_RELAY2_MS.store(1_000, std::sync::atomic::Ordering::Relaxed);
    let id = identity(8110, 0xe2, 0xf2, 14);
    let (origin_state, origin_session, _origin_hub) = fixture_parts(id, b"data");
    let origin_upstream = make_upstream(Arc::clone(&origin_state), origin_session, id);
    let mut relay2 =
        ForwardVfs::new(id, origin_upstream, ForwardConfig::new()).expect("second relay");
    relay2.set_relay_clock(chain_relay2_clock);
    let hub2 = Arc::new(Hub::new(Table::new(64).expect("chain lease table")));
    let (mut server2, session2_client) = feature_exchange(
        ServerFeaturePolicy { supported: FEAT_BURST_FENCED_WRITES },
        FEAT_BURST_FENCED_WRITES,
        8192,
    );
    server2.set_lease(hub2, id.client_id, test_clock);
    server2.set_peer(Some(id.peer_node), Some(id.cap_token));
    server2.set_principal_uid(id.principal_uid);
    let chain_state = Arc::new(Mutex::new(ChainState {
        server: server2,
        relay: relay2,
        now_ms: 1_200,
        closed: false,
    }));
    let upstream1 = UpstreamExportClient::new(
        session2_client,
        8192,
        id,
        Box::new(ChainLink { state: Arc::clone(&chain_state) }),
    )
    .expect("first relay upstream");
    let mut relay1 =
        ForwardVfs::new(id, upstream1, ForwardConfig::new()).expect("first relay");
    relay1.set_relay_clock(chain_relay1_clock);
    let root = relay1.root_qid();
    let file = relay1.walk(&root, b"file").expect("chain walk");
    relay1.open(&file, 1, OpenFormat::Ascii).expect("chain open");
    origin_state.lock().unwrap().vfs.deadlines.clear();

    // 1000 ms budget arrives at relay1@1000; relay1 forwards at 1200 (200 ms
    // residence), relay2 arrives at 1200 and forwards at 1500 (300 ms more):
    // the origin sees 500 ms remaining after two live relay hops.
    CHAIN_RELAY1_MS.store(1_200, std::sync::atomic::Ordering::Relaxed);
    CHAIN_RELAY2_MS.store(1_500, std::sync::atomic::Ordering::Relaxed);
    relay1.set_request_deadline(Some(1_000_000_000), 1_000);
    assert_eq!(relay1.read(&file, 0, 4).expect("chain read"), b"data");
    assert_eq!(
        origin_state.lock().unwrap().vfs.deadlines.last().copied(),
        Some(Some(500_000_000)),
        "both relays deducted their residence before the origin exchange"
    );

    // 800 ms budget: relay1 leaves 600 ms, relay2 expires before origin.
    origin_state.lock().unwrap().vfs.deadlines.clear();
    CHAIN_RELAY1_MS.store(1_200, std::sync::atomic::Ordering::Relaxed);
    CHAIN_RELAY2_MS.store(1_900, std::sync::atomic::Ordering::Relaxed);
    relay1.set_request_deadline(Some(800_000_000), 1_000);
    assert!(relay1.read(&file, 0, 4).is_err(), "second hop drops expired request");
    assert!(
        origin_state.lock().unwrap().vfs.deadlines.is_empty(),
        "expired multi-hop request never reaches the origin VFS"
    );
}


#[test]
fn aead_forwarding_operation_identity_versioned_and_legacy_quarantine() {
    let _serial = serial();
    let id = identity(8010, 0xc5, 0xd5, 15);
    let mut setup = setup_proxy(id, &[0u8; 16]);
    let lease = setup.lease;
    let key1 = port::operation::OperationKey {
        export_id: [0xe1; 16],
        logical_session_id: [0xe2; 16],
        operation_id: [0x11; 16],
    };
    let key2 = port::operation::OperationKey {
        export_id: [0xe1; 16],
        logical_session_id: [0xe2; 16],
        operation_id: [0x22; 16],
    };
    let fp1 = [0xb1; 32];
    let fp2 = [0xb2; 32];
    assert_eq!(
        setup
            .proxy
            .write_with_lease_operation(setup.file.path, 0, b"AAAA", lease, key1, fp1)
            .expect("op write1"),
        4
    );
    assert_eq!(
        setup
            .proxy
            .write_with_lease_operation(setup.file.path, 4, b"BB", lease, key2, fp2)
            .expect("op write2"),
        2
    );
    let saved = setup.proxy.export_state();
    assert_eq!(saved.version, port::forward::FORWARD_RECOVERY_VERSION);
    assert_eq!(saved.entries.len(), 2);
    assert_eq!(saved.entries[0].write.operation_key, Some(key1));
    assert_eq!(saved.entries[0].write.operation_fingerprint, Some(fp1));
    assert_eq!(saved.entries[1].write.operation_key, Some(key2));
    assert_eq!(saved.entries[1].write.operation_fingerprint, Some(fp2));
    // Adjacent operation-tagged writes stay separate operations and retain
    // their exact IDs/fingerprints through batching.
    let batch = setup.proxy.preview_batch().expect("batch");
    assert_eq!(batch.ops.len(), 2, "distinct operation IDs must not coalesce");
    assert_eq!(batch.ops[0].operation_key, Some(key1));
    assert_eq!(batch.ops[0].operation_fingerprint, Some(fp1));
    assert_eq!(batch.ops[1].operation_key, Some(key2));
    assert_eq!(batch.ops[1].operation_fingerprint, Some(fp2));

    // Version-1 recovery records lacking operation identity quarantine on
    // restore and are never replayed under a fresh ID.
    let mut legacy = saved.clone();
    legacy.version = 1;
    for entry in &mut legacy.entries {
        entry.write.operation_key = None;
        entry.write.operation_fingerprint = None;
    }
    let (state2, session2, _hub2) = fixture_parts(id, &[0u8; 16]);
    let upstream2 = make_upstream(Arc::clone(&state2), session2, id);
    let restarted = ForwardVfs::restore(upstream2, legacy).expect("restore legacy");
    assert_eq!(restarted.quarantined().len(), 2);
    assert!(restarted.quarantined().iter().all(|q| q.reason.contains("legacy")));
    assert!(restarted.preview_batch().is_none());
    assert!(restarted.sticky_error().is_none(), "quarantined legacy writes need no replay");
}
