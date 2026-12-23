//! P6A rank-private checkpoint sharding gates (locked spec §8, scope fences
//! §1; plan §12 P6A).
//!
//! Scope fences: this file proves rank-private sharding only.  It never
//! reconstructs a shared file, never interprets a byte-range manifest, never
//! merges same-name file contents across layers, and never claims P6B.

use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once};

use crypto::key::Key;
use crypto::lane::MeshLane;
use ds::tpht::store::BoxedStore;
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts, LeaseFence, QidVolatility};
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::chan::{NOTAG, VERSION_AEAD};
use port::dat::{Chan, Qid, DEV_ROOT, OREAD, OWRITE, QTDIR};
use port::devmnt::{
    ClientBootstrapDriver, CompoundCreate, Dialect, FactotumRpcChan, Mnt, MntAuthError, MntIo,
    Negotiated,
};
use port::exportfs::{
    COMPOUND_EINVAL, COMPOUND_OK, DialectDecision, ExportSession, ExportVfs, ServerBootstrapDriver,
    SimpleVfs,
};
use port::features::{
    FeatureMask, FeaturePolicy, ServerFeaturePolicy, FEAT_BURST_FENCED_WRITES,
};
use port::fid::VolatilityClass;
use port::lease::{
    set_lease_wait_hook, LeaseHub, LeaseTable, LEASE_MODE_WRITE,
};
use port::mcslock::{Lock, LockNode};
use port::pgrp::{
    Pgrp, UnionResolver, MAFTER, MCREATE, MNT_MESH_SOFT, MREPL,
};
use port::union::{
    checkpoint_layer_index, parse_checkpoint_mount_options, CheckpointMountConfig, UnionError,
    UnionLayer, UnionTable, CHECKPOINT_LAYER_DOMAIN,
};

type LeaseTableStore = LeaseTable<BoxedStore<8>>;
type LeaseHubStore = LeaseHub<BoxedStore<8>>;

const SECRET: [u8; 32] = [0x55; 32];

static SERIAL: Mutex<()> = Mutex::new(());
static TEST_CLOCK_MS: AtomicU64 = AtomicU64::new(1_000);

fn serial() -> MutexGuard<'static, ()> {
    let guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    set_lease_wait_hook(|| std::thread::yield_now());
    TEST_CLOCK_MS.store(1_000, Ordering::Relaxed);
    guard
}

fn test_clock() -> u64 {
    TEST_CLOCK_MS.load(Ordering::Relaxed)
}

fn install_union_hooks() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        port::pgrp::set_union_hooks(|layers| {
            let layers = layers
                .iter()
                .map(|(priority, soft)| UnionLayer::new(b"", *priority, false, *soft))
                .collect();
            UnionTable::<BoxedStore<4>>::new(layers, 32)
                .ok()
                .map(|table| Arc::new(table) as Arc<dyn UnionResolver>)
        });
    });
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
    msg::encode_body(message, &mut out).expect("message encodes");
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
            feature_mask: if offer == 0 { None } else { Some(offer) },
        }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) = server
        .on_plain_frame(&tversion, &mut factotum)
        .expect("server answers Tversion");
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

struct SealedReply {
    typ: u8,
    handle: [u8; 8],
    msg: Msg,
    volatility: Option<QidVolatility>,
}

fn sealed_rpc(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    typ: u8,
    tag: u16,
    handle: [u8; 8],
    exts: &Exts,
    message: &Msg,
    now: u64,
) -> SealedReply {
    let lane = match typ {
        wire::TSTREAM => MeshLane::BulkPage,
        wire::TCOMPOUND | wire::TSYNC => MeshLane::Metadata,
        _ => MeshLane::Control,
    };
    let mut packet = client
        .seal_lane(lane, typ, tag, handle, exts, &body(message), now)
        .expect("client seals");
    let replies = server
        .handle_packet(&mut packet, vfs, now, &mut MockFactotum)
        .expect("server handles");
    let mut reply = replies.into_iter().next().expect("server replies");
    let reply_lane = match mut reply[4] {
        wire::RSTREAM => MeshLane::BulkPage,
        wire::RCOMPOUND | wire::RSYNC => MeshLane::Metadata,
        _ => MeshLane::Control,
    };
    let verified = client
        .open_lane(
            reply_lane,
            Unverified::new(&mut reply, 8192).expect("reply frames"),
            now,
            true,
        )
        .expect("client opens reply");
    let header = verified.header();
    let volatility = if header.ext_mask != 0 {
        tlv::parse(header.ext_mask, verified.tlvs())
            .ok()
            .and_then(|exts| exts.qid_volatility)
    } else {
        None
    };
    let message = msg::decode_body(header.typ, verified.body()).expect("reply decodes");
    SealedReply { typ: header.typ, handle: header.fid_handle, msg, volatility }
}

fn attach_fid1(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    now: u64,
) {
    let reply = sealed_rpc(
        client,
        server,
        vfs,
        wire::TATTACH,
        1,
        [0u8; 8],
        &Exts::default(),
        &Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() },
        now,
    );
    assert!(matches!(reply.msg, Msg::Rattach { .. }));
}

fn decode_compound_results(stream: &[u8]) -> Vec<Msg> {
    let mut out = Vec::new();
    let mut rest = stream;
    while !rest.is_empty() {
        assert!(rest.len() >= 7, "compound result carries a frame header");
        let size = u32::from_le_bytes(rest[0..4].try_into().unwrap()) as usize;
        assert!(size >= 7 && size <= rest.len());
        let typ = rest[4];
        out.push(msg::decode_body(typ, &rest[7..size]).expect("result decodes"));
        rest = &rest[size..];
    }
    out
}

fn compound_ops_frame(ops: &[(u16, Msg)]) -> (u16, Vec<u8>) {
    let mut stream = Vec::new();
    for (tag, op) in ops {
        stream.extend_from_slice(&plain_frame(msg::opcode(op), *tag, &body(op)));
    }
    (ops.len() as u16, stream)
}

struct CountingVfs {
    inner: SimpleVfs,
    creates: usize,
    writes: usize,
}

impl CountingVfs {
    fn new() -> CountingVfs {
        CountingVfs { inner: SimpleVfs::new(), creates: 0, writes: 0 }
    }
}

impl ExportVfs for CountingVfs {
    fn root_qid(&self) -> Qid {
        self.inner.root_qid()
    }
    fn walk(&mut self, from: &Qid, name: &[u8]) -> core::result::Result<Qid, &'static str> {
        self.inner.walk(from, name)
    }
    fn open(
        &mut self,
        qid: &Qid,
        mode: u8,
        format: port::ras::OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        self.inner.open(qid, mode, format)
    }
    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.inner.read(qid, offset, count)
    }
    fn write(
        &mut self,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        self.writes += 1;
        self.inner.write(qid, offset, data)
    }
    fn create(
        &mut self,
        from: &Qid,
        name: &[u8],
        mode: u8,
    ) -> core::result::Result<Qid, &'static str> {
        self.creates += 1;
        self.inner.create(from, name, mode)
    }
    fn remove(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.inner.remove(qid)
    }
    fn clunk(&mut self, qid: &Qid) {
        self.inner.clunk(qid)
    }
    fn volatility(&self, qid: &Qid) -> VolatilityClass {
        self.inner.volatility(qid)
    }
    fn sync(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.inner.sync(qid)
    }
}

// ---------------------------------------------------------------------------
// A small in-process LocalExt target peer (the same envelope Mnt::LocalExt
// speaks) so the devmnt/namec/union checkpoint path runs end to end without a
// real QEMU venue.
// ---------------------------------------------------------------------------

#[derive(Default)]
struct TargetCounters {
    creates: usize,
    writes: usize,
    compound_calls: usize,
    compound_mutators: usize,
    compound_writes_inside: usize,
}

struct PeerStream {
    fid: u32,
    readable: bool,
    writable: bool,
    credit: u32,
    committed: u64,
}

struct TargetState {
    next_path: u64,
    files: BTreeMap<Vec<u8>, (u64, Vec<u8>)>,
    fids: BTreeMap<u32, (Qid, Option<Vec<u8>>)>,
    streams: BTreeMap<u32, PeerStream>,
    outq: VecDeque<u8>,
    extended: bool,
    fail_deadline: bool,
    counters: TargetCounters,
}

impl TargetState {
    fn new() -> TargetState {
        TargetState {
            next_path: 2,
            files: BTreeMap::new(),
            fids: BTreeMap::new(),
            streams: BTreeMap::new(),
            outq: VecDeque::new(),
            extended: false,
            fail_deadline: false,
            counters: TargetCounters::default(),
        }
    }

    fn root_qid() -> Qid {
        Qid { path: 1, vers: 0, typ: QTDIR }
    }

    fn add_file(&mut self, name: &[u8], data: &[u8]) -> Qid {
        let path = self.next_path;
        self.next_path += 1;
        self.files.insert(name.to_vec(), (path, data.to_vec()));
        Qid { path, vers: 0, typ: 0 }
    }

    fn file_qid(&self, name: &[u8]) -> Option<Qid> {
        self.files.get(name).map(|(path, _)| Qid { path: *path, vers: 0, typ: 0 })
    }

    fn file_name_for_qid(&self, qid: Qid) -> Option<Vec<u8>> {
        self.files
            .iter()
            .find(|(_, (path, _))| *path == qid.path)
            .map(|(name, _)| name.clone())
    }

    fn node_for_fid(&self, fid: u32) -> Option<(Qid, Option<Vec<u8>>)> {
        self.fids.get(&fid).cloned()
    }

    fn read_file(&self, node: &(Qid, Option<Vec<u8>>), offset: u64, count: u32) -> Vec<u8> {
        let Some(name) = &node.1 else { return Vec::new() };
        let Some((_, bytes)) = self.files.get(name) else { return Vec::new() };
        let start = (offset as usize).min(bytes.len());
        let end = (start + count as usize).min(bytes.len());
        bytes[start..end].to_vec()
    }

    fn write_file(&mut self, node: &(Qid, Option<Vec<u8>>), offset: u64, data: &[u8]) -> usize {
        let Some(name) = &node.1 else { return 0 };
        let Some((_, bytes)) = self.files.get_mut(name) else { return 0 };
        let start = offset as usize;
        if start + data.len() > bytes.len() {
            bytes.resize(start + data.len(), 0);
        }
        bytes[start..start + data.len()].copy_from_slice(data);
        data.len()
    }

    fn handle_for(fid: u32) -> [u8; 8] {
        (0x1000_0000u64 | fid as u64).to_le_bytes()
    }
}

fn target_write_response(state: &mut TargetState, typ: u8, tag: u16, message: &Msg) {
    let handle = [0u8; 8];
    let reply = match message {
        Msg::Tattach { fid, .. } => {
            state.fids.insert(*fid, (TargetState::root_qid(), None));
            Some((wire::RATTACH, Msg::Rattach { qid: TargetState::root_qid() }, TargetState::handle_for(*fid), Exts::default()))
        }
        Msg::Twalk { fid, newfid, wname } => {
            let Some((from, name)) = state.node_for_fid(*fid) else {
                let b = body(&Msg::Rerror { ename: b"no such file".to_vec() });
                state.outq.extend(plain_frame(wire::RERROR, tag, &b));
                return;
            };
            let mut cur = from;
            let mut cur_name = name;
            let mut wqid = Vec::new();
            let mut ok = true;
            for comp in wname {
                if cur.typ & QTDIR == 0 {
                    ok = false;
                    break;
                }
                if comp == b"." {
                    // keep current
                } else if let Some(qid) = state.file_qid(comp) {
                    cur = qid;
                    cur_name = Some(comp.clone());
                    wqid.push(qid);
                } else {
                    ok = false;
                    break;
                }
            }
            if !ok {
                let b = body(&Msg::Rerror { ename: b"no such file".to_vec() });
                state.outq.extend(plain_frame(wire::RERROR, tag, &b));
                return;
            }
            state.fids.insert(*newfid, (cur, cur_name));
            Some((wire::RWALK, Msg::Rwalk { wqid }, TargetState::handle_for(*newfid), Exts::default()))
        }
        Msg::Tcreate { fid, name, .. } => {
            if name.is_empty() || name.contains(&b'/') {
                let b = body(&Msg::Rerror { ename: b"bad create name".to_vec() });
                state.outq.extend(plain_frame(wire::RERROR, tag, &b));
                return;
            }
            let Some((from, from_name)) = state.node_for_fid(*fid) else {
                let b = body(&Msg::Rerror { ename: b"bad fid".to_vec() });
                state.outq.extend(plain_frame(wire::RERROR, tag, &b));
                return;
            };
            if from.typ & QTDIR == 0 || from_name.is_some() {
                let b = body(&Msg::Rerror { ename: b"not a directory".to_vec() });
                state.outq.extend(plain_frame(wire::RERROR, tag, &b));
                return;
            }
            if state.files.contains_key(name) {
                let b = body(&Msg::Rerror { ename: b"file exists".to_vec() });
                state.outq.extend(plain_frame(wire::RERROR, tag, &b));
                return;
            }
            let qid = state.add_file(name, b"");
            state.counters.creates += 1;
            state.fids.insert(*fid, (qid, Some(name.clone())));
            Some((wire::RCREATE, Msg::Rcreate { qid, iounit: 8192 }, TargetState::handle_for(*fid), Exts::default()))
        }
        Msg::Topen { fid, .. } => {
            let Some(node) = state.node_for_fid(*fid) else {
                let b = body(&Msg::Rerror { ename: b"bad fid".to_vec() });
                state.outq.extend(plain_frame(wire::RERROR, tag, &b));
                return;
            };
            Some((wire::ROPEN, Msg::Ropen { qid: node.0, iounit: 8192 }, TargetState::handle_for(*fid), Exts::default()))
        }
        Msg::Tread { fid, offset, count } => {
            let Some(node) = state.node_for_fid(*fid) else {
                let b = body(&Msg::Rerror { ename: b"bad fid".to_vec() });
                state.outq.extend(plain_frame(wire::RERROR, tag, &b));
                return;
            };
            let data = state.read_file(&node, *offset, *count);
            Some((wire::RREAD, Msg::Rread { data }, TargetState::handle_for(*fid), Exts::default()))
        }
        Msg::Twrite { fid, offset, data } => {
            let Some(node) = state.node_for_fid(*fid) else {
                let b = body(&Msg::Rerror { ename: b"bad fid".to_vec() });
                state.outq.extend(plain_frame(wire::RERROR, tag, &b));
                return;
            };
            let count = state.write_file(&node, *offset, data) as u32;
            state.counters.writes += 1;
            Some((wire::RWRITE, Msg::Rwrite { count }, TargetState::handle_for(*fid), Exts::default()))
        }
        Msg::Tclunk { fid } => {
            state.fids.remove(fid);
            Some((wire::RCLUNK, Msg::Rclunk, handle, Exts::default()))
        }
        Msg::Tsync { .. } => Some((wire::RSYNC, Msg::Rsync, handle, Exts::default())),
        _ => {
            let b = body(&Msg::Rerror { ename: b"unsupported".to_vec() });
            state.outq.extend(plain_frame(wire::RERROR, tag, &b));
            return;
        }
    };
    if let Some((rtype, reply, reply_handle, exts)) = reply {
        let b = body(&reply);
        state.outq.extend(ext_frame(rtype, tag, reply_handle, &exts, &b));
    }
}

fn target_compound(state: &mut TargetState, tag: u16, num_ops: u16, op_stream: &[u8]) {
    let mut ops = Vec::new();
    let mut rest = op_stream;
    while !rest.is_empty() {
        if rest.len() < 7 {
            let b = body(&Msg::Rcompound {
                num_completed: 0,
                status: COMPOUND_EINVAL,
                result_stream: Vec::new(),
            });
            state.outq.extend(ext_frame(wire::RCOMPOUND, tag, [0u8; 8], &Exts::default(), &b));
            return;
        }
        let size = u32::from_le_bytes(rest[0..4].try_into().unwrap()) as usize;
        if size < 7 || size > rest.len() {
            let b = body(&Msg::Rcompound {
                num_completed: 0,
                status: COMPOUND_EINVAL,
                result_stream: Vec::new(),
            });
            state.outq.extend(ext_frame(wire::RCOMPOUND, tag, [0u8; 8], &Exts::default(), &b));
            return;
        }
        let typ = rest[4];
        let inner_tag = u16::from_le_bytes([rest[5], rest[6]]);
        let Ok(message) = msg::decode_body(typ, &rest[7..size]) else {
            let b = body(&Msg::Rcompound {
                num_completed: 0,
                status: COMPOUND_EINVAL,
                result_stream: Vec::new(),
            });
            state.outq.extend(ext_frame(wire::RCOMPOUND, tag, [0u8; 8], &Exts::default(), &b));
            return;
        };
        ops.push((inner_tag, message));
        rest = &rest[size..];
    }
    if ops.len() != num_ops as usize {
        let b = body(&Msg::Rcompound {
            num_completed: 0,
            status: COMPOUND_EINVAL,
            result_stream: Vec::new(),
        });
        state.outq.extend(ext_frame(wire::RCOMPOUND, tag, [0u8; 8], &Exts::default(), &b));
        return;
    }
    state.counters.compound_calls += 1;
    let mut leading_done = 0u16;
    for (_, op) in &ops {
        let mutating = matches!(
            op,
            Msg::Topen { .. } | Msg::Tcreate { .. } | Msg::Twrite { .. } | Msg::Tremove { .. } | Msg::Twstat { .. }
        );
        if mutating {
            state.counters.compound_mutators += 1;
        }
        if matches!(op, Msg::Twrite { .. }) {
            state.counters.compound_writes_inside += 1;
        }
        if leading_done > 1 {
            // handled after shape check below
        }
        leading_done += 1;
    }
    let mut mutators = 0usize;
    let mut seen_mutator = false;
    let mut trailing = false;
    let mut shape_ok = true;
    for (_, op) in &ops {
        let prefix = matches!(op, Msg::Twalk { .. } | Msg::Tstat { .. });
        let mutator = matches!(
            op,
            Msg::Topen { .. } | Msg::Tcreate { .. } | Msg::Twrite { .. } | Msg::Tremove { .. } | Msg::Twstat { .. }
        );
        let trailing_op = matches!(op, Msg::Tread { .. } | Msg::Tclunk { .. });
        if mutator {
            mutators += 1;
            if seen_mutator {
                shape_ok = false;
            }
            seen_mutator = true;
        } else if prefix {
            if seen_mutator {
                shape_ok = false;
            }
        } else if trailing_op {
            trailing = true;
        } else {
            shape_ok = false;
        }
        if trailing && (prefix || mutator) {
            shape_ok = false;
        }
    }
    if !shape_ok || mutators > 1 {
        let b = body(&Msg::Rcompound {
            num_completed: 0,
            status: COMPOUND_EINVAL,
            result_stream: Vec::new(),
        });
        state.outq.extend(ext_frame(wire::RCOMPOUND, tag, [0u8; 8], &Exts::default(), &b));
        return;
    }
    let results = Arc::new(Mutex::new(Vec::new()));
    let _ = results;
    let mut result_stream = Vec::new();
    let mut completed = 0u16;
    let mut reply_fid = None;
    for (inner_tag, op) in ops {
        let mut sub = VecDeque::new();
        std::mem::swap(&mut state.outq, &mut sub);
        target_write_response(state, msg::opcode(&op), inner_tag, &op);
        let frames: Vec<u8> = sub.into_iter().collect();
        // Parse the reply frame target_write_response appended.
        if frames.len() < 7 {
            let b = body(&Msg::Rcompound {
                num_completed: completed,
                status: 5,
                result_stream,
            });
            state.outq.extend(ext_frame(wire::RCOMPOUND, tag, [0u8; 8], &Exts::default(), &b));
            return;
        }
        let size = u32::from_le_bytes(frames[0..4].try_into().unwrap()) as usize;
        let typ = frames[4];
        if typ == wire::RERROR {
            let err_msg: Msg = msg::decode_body(typ, &frames[7..size]).unwrap();
            let _ = err_msg;
            // target_write_response used plain RERROR for errors.
            let b = body(&Msg::Rcompound {
                num_completed: completed,
                status: 5,
                result_stream,
            });
            state.outq.extend(ext_frame(wire::RCOMPOUND, tag, [0u8; 8], &Exts::default(), &b));
            return;
        }
        // The response helper emitted an extended frame for success.
        let header = wire::Header::decode(frames[0..28].try_into().unwrap());
        let tlv_end = 28 + header.ext_len as usize;
        let body_bytes = &frames[tlv_end..header.size as usize];
        result_stream.extend_from_slice(&plain_frame(header.typ, inner_tag, body_bytes));
        match &op {
            Msg::Twalk { newfid, .. } => reply_fid = Some(*newfid),
            Msg::Tattach { fid, .. } => reply_fid = Some(*fid),
            Msg::Topen { fid, .. } | Msg::Tcreate { fid, .. } => reply_fid = Some(*fid),
            Msg::Tclunk { fid } => {
                if reply_fid == Some(*fid) {
                    reply_fid = None;
                }
            }
            _ => {}
        }
        completed += 1;
    }
    let reply_handle = reply_fid.map(TargetState::handle_for).unwrap_or([0u8; 8]);
    let b = body(&Msg::Rcompound { num_completed: completed, status: COMPOUND_OK, result_stream });
    state.outq.extend(ext_frame(wire::RCOMPOUND, tag, reply_handle, &Exts::default(), &b));
}

fn target_stream(state: &mut TargetState, tag: u16, message: &Msg) {
    let Msg::Tstream { fid_handle, stream_id, flags, offset, count, data } = message else {
        let b = body(&Msg::Rerror { ename: b"bad stream".to_vec() });
        state.outq.extend(plain_frame(wire::RERROR, tag, &b));
        return;
    };
    let fid = u32::from_le_bytes(fid_handle[0..4].try_into().unwrap());
    let ceiling = 8192u32;
    let reply = |state: &mut TargetState, chunk_seq: u64, data: Vec<u8>, credit: u32, handle: [u8; 8]| {
        let exts = Exts { stream_prio: Some((2u32 << 30) | credit), ..Exts::default() };
        let b = body(&Msg::Rstream { stream_id: *stream_id, chunk_seq, data });
        state.outq.extend(ext_frame(wire::RSTREAM, tag, handle, &exts, &b));
    };
    let open = flags & (msg::STREAM_OPEN_READ | msg::STREAM_OPEN_WRITE);
    if open != 0 && flags & (msg::STREAM_DATA | msg::STREAM_CREDIT) == 0 {
        state.streams.insert(
            *stream_id,
            PeerStream {
                fid,
                readable: flags & msg::STREAM_OPEN_READ != 0,
                writable: flags & msg::STREAM_OPEN_WRITE != 0,
                credit: ceiling,
                committed: *offset,
            },
        );
        reply(state, *offset, Vec::new(), ceiling, *fid_handle);
        return;
    }
    let Some(stream) = state.streams.get(stream_id).cloned() else {
        let b = body(&Msg::Rerror { ename: b"stream is not open".to_vec() });
        state.outq.extend(plain_frame(wire::RERROR, tag, &b));
        return;
    };
    if flags & msg::STREAM_FIN != 0 {
        state.streams.remove(stream_id);
        reply(state, stream.committed, Vec::new(), 0, *fid_handle);
        return;
    }
    if flags & msg::STREAM_CREDIT != 0 {
        if let Some(s) = state.streams.get_mut(stream_id) {
            s.credit = ceiling;
        }
        reply(
            state,
            stream.committed,
            Vec::new(),
            state.streams.get(stream_id).map_or(ceiling, |s| s.credit),
            *fid_handle,
        );
        return;
    }
    if !data.is_empty() {
        if !stream.writable {
            let b = body(&Msg::Rerror { ename: b"stream not writable".to_vec() });
            state.outq.extend(plain_frame(wire::RERROR, tag, &b));
            return;
        }
        let Some(node) = state.node_for_fid(fid) else {
            let b = body(&Msg::Rerror { ename: b"bad stream fid".to_vec() });
            state.outq.extend(plain_frame(wire::RERROR, tag, &b));
            return;
        };
        let written = state.write_file(&node, *offset, data) as u64;
        state.counters.writes += 1;
        if let Some(s) = state.streams.get_mut(stream_id) {
            s.committed += written;
            s.credit = ceiling;
        }
        let committed = state.streams.get(stream_id).map_or(*offset + written, |s| s.committed);
        reply(state, committed, Vec::new(), ceiling, *fid_handle);
    } else {
        if !stream.readable {
            let b = body(&Msg::Rerror { ename: b"stream not readable".to_vec() });
            state.outq.extend(plain_frame(wire::RERROR, tag, &b));
            return;
        }
        let Some(node) = state.node_for_fid(fid) else {
            let b = body(&Msg::Rerror { ename: b"bad stream fid".to_vec() });
            state.outq.extend(plain_frame(wire::RERROR, tag, &b));
            return;
        };
        let chunk = state.read_file(&node, *offset, (*count).min(ceiling));
        let committed = if stream.writable {
            stream.committed
        } else {
            *offset + chunk.len() as u64
        };
        if let Some(s) = state.streams.get_mut(stream_id) {
            s.committed = committed;
            s.credit = ceiling;
        }
        reply(state, committed, chunk, ceiling, *fid_handle);
    }
}

fn serve_extended(state: &mut TargetState, buf: &[u8]) -> port::Result<u64> {
    if buf.len() < 28 {
        return Err("target: runt extended request");
    }
    let header = wire::Header::decode(buf[0..28].try_into().unwrap());
    let size = header.size as usize;
    if size < 28 || size > buf.len() {
        return Err("target: bad size");
    }
    let tlv_end = 28 + header.ext_len as usize;
    if tlv_end > size {
        return Err("target: bad tlv length");
    }
    let _exts = if header.ext_mask != 0 {
        tlv::parse(header.ext_mask, &buf[28..tlv_end]).unwrap_or_default()
    } else {
        Exts::default()
    };
    let message = msg::decode_body(header.typ, &buf[tlv_end..size])?;
    match header.typ {
        wire::TCOMPOUND => {
            if let Msg::Tcompound { num_ops, op_stream } = message {
                target_compound(state, header.tag, num_ops, &op_stream);
            } else {
                return Err("target: bad compound");
            }
        }
        wire::TSTREAM => {
            if let Msg::Tstream { .. } = message {
                target_stream(state, header.tag, &message);
            } else {
                return Err("target: bad stream");
            }
        }
        _ => {
            // Convert the extended request body into the shared response path.
            // target_write_response writes extended success frames and plain
            // RERROR frames; normalize errors here only on the success path.
            if let Some((rtype, reply, reply_handle, reply_exts)) = target_dispatch(state, &message) {
                let b = body(&reply);
                state.outq.extend(ext_frame(rtype, header.tag, reply_handle, &reply_exts, &b));
            }
        }
    }
    Ok(buf.len() as u64)
}

/// Dispatch one ordinary base op without touching outq (errors become the
/// standard Rerror frame via `target_write_response`).
fn target_dispatch(_state: &mut TargetState, _message: &Msg) -> Option<(u8, Msg, [u8; 8], Exts)> {
    None
}

struct TargetWrite(Arc<Mutex<TargetState>>);

impl MntIo for TargetWrite {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        let mut state = self.0.lock().unwrap();
        if !state.extended {
            if buf.len() < 7 || buf[4] != wire::TVERSION {
                return Err("target: expected Tversion");
            }
            let tag = u16::from_le_bytes([buf[5], buf[6]]);
            let Msg::Tversion { msize, .. } =
                msg::decode_body(wire::TVERSION, &buf[7..]).expect("Tversion decodes")
            else {
                return Err("target: malformed Tversion");
            };
            state.extended = true;
            let reply = body(&Msg::Rversion {
                msize: msize.min(8192),
                version: port::devmnt::VERSION_AEAD_LOCAL.to_vec(),
                epoch: Some(1),
                feature_mask: Some(0),
            });
            state.outq.extend(plain_frame(wire::RVERSION, tag, &reply));
            return Ok(buf.len() as u64);
        }
        // Reuse the ordinary base path for these opcodes; compound/stream have
        // their own handlers.
        if buf.len() >= 28 && matches!(buf[4], wire::TCOMPOUND | wire::TSTREAM) {
            let _ = serve_extended(&mut state, buf)?;
            return Ok(buf.len() as u64);
        }
        let header = wire::Header::decode(buf[0..28].try_into().unwrap());
        let size = header.size as usize;
        if size < 28 || size > buf.len() {
            return Err("target: bad size");
        }
        let tlv_end = 28 + header.ext_len as usize;
        if tlv_end > size {
            return Err("target: bad tlv length");
        }
        let message = msg::decode_body(header.typ, &buf[tlv_end..size])?;
        target_write_response(&mut state, header.typ, header.tag, &message);
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, _buf: &mut [u8]) -> port::Result<u64> {
        Err("target: write half cannot read")
    }

    fn close_chan(&mut self) {}
}

struct TargetRead(Arc<Mutex<TargetState>>);

impl MntIo for TargetRead {
    fn write_msg(&mut self, _buf: &[u8]) -> port::Result<u64> {
        Err("target: read half cannot write")
    }

    fn read_some(&mut self, buf: &mut [u8]) -> port::Result<u64> {
        self.read_deadline(buf, 0)
    }

    fn read_deadline(&mut self, buf: &mut [u8], timeout_ms: u64) -> port::Result<u64> {
        let mut state = self.0.lock().unwrap();
        if state.fail_deadline && timeout_ms > 0 {
            return Err("devmnt: read deadline expired");
        }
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

fn make_target() -> (Arc<Mutex<TargetState>>, Arc<Mnt>) {
    let state = Arc::new(Mutex::new(TargetState::new()));
    let r = Box::new(TargetRead(Arc::clone(&state)));
    let w = Box::new(TargetWrite(Arc::clone(&state)));
    let Negotiated::Extended(mnt) = Mnt::negotiate_dialect_with_policy(
        r,
        w,
        8192,
        Dialect::LocalExt,
        FeaturePolicy::legacy(),
    )
    .expect("local extended target negotiation")
    else {
        panic!("expected extended mount");
    };
    (state, Arc::new(mnt))
}

fn target_request_fixups() {}

// ---------------------------------------------------------------------------
// Helper mount builders.
// ---------------------------------------------------------------------------

fn mount_point(path: &[u8], id: u64) -> Chan {
    let mut c = Chan::new(DEV_ROOT, Qid { path: 1000 + id, vers: 0, typ: QTDIR }, 0);
    c.path = path.to_vec();
    c
}

fn bind_checkpoint_layers(
    pg: &Lock<Pgrp>,
    mp: &Chan,
    sources: &[Chan],
    options: &[u8],
    soft: &[bool],
) {
    let node = LockNode::new();
    let mut guard = pg.lock(&node);
    for (i, src) in sources.iter().enumerate() {
        let mut flags = MAFTER | MCREATE;
        if soft.get(i).copied().unwrap_or(false) {
            flags |= MNT_MESH_SOFT;
        }
        if i == 0 {
            guard
                .bind_with_options(src.dup(), mp, flags, options)
                .expect("first checkpoint layer binds with options");
        } else {
            guard.bind(src.dup(), mp, flags).expect("checkpoint layer binds");
        }
    }
}

fn segment_file_name(state: &TargetState, name: &[u8]) -> Option<Vec<u8>> {
    state.files.keys().find(|candidate| candidate.as_slice() == name).cloned()
}

// ---------------------------------------------------------------------------
// Gate 1: deterministic rank-private shard mapping + mount options.
// ---------------------------------------------------------------------------

#[test]
fn aead_checkpoint_rank_private_shard_mapping() {
    let _serial = serial();

    // Domain-separated BLAKE3 selection is deterministic and parameter-bound.
    assert!(!CHECKPOINT_LAYER_DOMAIN.is_empty());
    let a = checkpoint_layer_index(42, 3, 4).expect("valid mapping");
    assert!(a < 4);
    assert_eq!(checkpoint_layer_index(42, 3, 4), Ok(a));
    let domain = CheckpointMountConfig::new(42, 3, 4).expect("valid config");
    assert_eq!(domain.selected_layer(), Ok(a));
    assert_eq!(domain.run_id, 42);
    assert_eq!(domain.rank, 3);
    assert_eq!(domain.layer_count, 4);

    // Changing run, rank, layer_count, or the domain changes selection input.
    assert_ne!(checkpoint_layer_index(43, 3, 4), checkpoint_layer_index(42, 3, 4));
    assert_ne!(checkpoint_layer_index(42, 4, 4), checkpoint_layer_index(42, 3, 4));
    assert_ne!(checkpoint_layer_index(42, 3, 5), checkpoint_layer_index(42, 3, 4));
    let mut input = Vec::new();
    input.extend_from_slice(CHECKPOINT_LAYER_DOMAIN);
    input.push(0);
    input.extend_from_slice(&42u64.to_le_bytes());
    input.extend_from_slice(&3u32.to_le_bytes());
    input.extend_from_slice(&4u32.to_le_bytes());
    let expected = u64::from_le_bytes_prefix(&crypto::mac::blake3_hash(&input)) % 4;
    assert_eq!(a, expected, "selection is domain-separated BLAKE3 over the values");

    // Invalid configurations are refused cleanly.
    assert_eq_invalid(CheckpointMountConfig::new(1, 0, 0));
    assert_eq!(checkpoint_layer_index(1, 4, 4), Err(UnionError::InvalidCheckpoint));
    assert_eq!(checkpoint_layer_index(1, 0, 256), Ok(checkpoint_layer_index(1, 0, 256).unwrap()));
    assert_eq_invalid(checkpoint_layer_index(1, 0, 257));
    assert_eq!(checkpoint_layer_index(1, 5, 4), Err(UnionError::InvalidCheckpoint));

    // Deterministic distribution reaches every layer over a rank range.
    let mut seen = [false; 4];
    for rank in 0..64u32 {
        seen[checkpoint_layer_index(7, rank, 4).expect("rank < layers")] = true;
    }
    assert!(seen.iter().all(|hit| *hit), "rank mapping distributes across layers: {seen:?}");

    // Segment names carry run_id and rank and reject unsafe names.
    let r0 = CheckpointMountConfig::new(9, 0, 2).expect("rank 0");
    let r1 = CheckpointMountConfig::new(9, 1, 2).expect("rank 1");
    let n0 = r0.segment_name(b"tensor.bin").expect("segment name");
    let n1 = r1.segment_name(b"tensor.bin").expect("segment name");
    assert_ne!(n0, n1, "rank segment names never collide");
    assert!(n0.windows(b"run-9".len()).any(|w| w == b"run-9"));
    assert!(n0.windows(b"rank-0".len()).any(|w| w == b"rank-0"));
    assert!(n1.windows(b"rank-1".len()).any(|w| w == b"rank-1"));
    assert!(r0.segment_name(b"").is_err());
    assert!(r0.segment_name(b"a/b").is_err());
    assert!(r0.segment_name(b"a\0b").is_err());

    // Mount option parsing: legacy empty options stay None; canonical and
    // alias attribute names parse; malformed/duplicate/unknown are refused.
    assert_eq!(parse_checkpoint_mount_options(b""), Ok(None));
    assert_eq!(parse_checkpoint_mount_options(b"   "), Ok(None));
    let parsed = parse_checkpoint_mount_options(b"checkpoint run_id=9 rank=1 layer_count=2")
        .expect("canonical options parse")
        .expect("checkpoint mode");
    assert_eq!(parsed, r1);
    let aliased = parse_checkpoint_mount_options(b"run=9 rank=1 layers=2")
        .expect("aliases parse")
        .expect("checkpoint mode");
    assert_eq!(aliased, r1);
    assert!(parse_checkpoint_mount_options(b"checkpoint run=9 rank=1").is_err());
    assert!(parse_checkpoint_mount_options(b"run=9 rank=1 layers=0").is_err());
    assert!(parse_checkpoint_mount_options(b"run=9 rank=2 layers=2").is_err());
    assert!(parse_checkpoint_mount_options(b"run=9 rank=1 layers=2 bogus=1").is_err());
    assert!(parse_checkpoint_mount_options(b"run=9 run=9 rank=1 layers=2").is_err());
    assert!(parse_checkpoint_mount_options(b"run=x rank=1 layers=2").is_err());

    // Legacy union behavior unchanged when not checkpoint mode: creates still
    // select the first eligible MCREATE member and are not renamed.
    let (t0, mnt0) = make_target();
    let (t1, mnt1) = make_target();
    let root0 = port::devmnt::attach(&mnt0, b"").expect("attach target 0");
    let root1 = port::devmnt::attach(&mnt1, b"").expect("attach target 1");
    let pg_legacy = Lock::new("p6a-legacy", Pgrp::new());
    let mp_legacy = mount_point(b"/legacy", 1);
    {
        let n = LockNode::new();
        let mut g = pg_legacy.lock(&n);
        g.bind(root0.dup(), &mp_legacy, MAFTER | MCREATE).expect("bind legacy head");
        g.bind(root1.dup(), &mp_legacy, MAFTER | MCREATE).expect("bind legacy tail");
    }
    let created = port::namec::create_chan_union(&mp_legacy, b"plain", OWRITE, 0o644, &pg_legacy, false)
        .expect("legacy union create");
    assert_eq!(created.dev, port::dat::DEV_MNT);
    assert!(t0.lock().unwrap().files.contains_key(b"plain"), "legacy create stays on first MCREATE");
    assert!(!t1.lock().unwrap().files.contains_key(b"plain"), "legacy tail untouched");
    assert!(port::pgrp::Pgrp::checkpoint_config(&*pg_legacy.lock(&LockNode::new()), &mp_legacy).is_none());

    // Mount option path attaches checkpoint config; invalid options refused.
    let pg = Lock::new("p6a-opts", Pgrp::new());
    let mp = mount_point(b"/ckpt", 2);
    bind_checkpoint_layers(&pg, &mp, &[root0.dup(), root1.dup()], b"checkpoint run=9 rank=1 layer_count=2", &[false, false]);
    {
        let n = LockNode::new();
        let g = pg.lock(&n);
        assert_eq!(g.checkpoint_config(&mp), Some(r1));
        assert_eq!(g.deep_copy().checkpoint_config(&mp), Some(r1), "deep copy keeps mount config");
    }
    // A checkpoint mount with a mismatched layer_count refuses cleanly.
    let pg_bad = Lock::new("p6a-bad", Pgrp::new());
    let mp_bad = mount_point(b"/ckpt-bad", 3);
    let n = LockNode::new();
    let mut g = pg_bad.lock(&n);
    let err = g
        .bind_with_options(root0.dup(), &mp_bad, MAFTER | MCREATE, b"run=9 rank=1 layers=3")
        .err()
        .expect("bad layer_count options rejected cleanly").0;
    assert!(err.contains("checkpoint"), "clean option error: {err}");
    drop(g);

    // Selected layer must be a rank-private target layer, not the implicit
    // underlying directory; a mismatch between chain targets and layer_count
    // is refused.
    let pg_mismatch = Lock::new("p6a-mismatch", Pgrp::new());
    let mp_mismatch = mount_point(b"/ckpt-mm", 4);
    bind_checkpoint_layers(&pg_mismatch, &mp_mismatch, &[root0, root1], b"run=9 rank=1 layers=3", &[false, false]);
    let err = port::namec::create_chan_union(&mp_mismatch, b"x", OWRITE, 0o644, &pg_mismatch, false)
        .err()
        .expect("mismatched layer_count refused");
    assert!(format!("{err}").contains("checkpoint"), "clean target mismatch error: {err}");
}

fn assert_eq_invalid<T: core::fmt::Debug>(value: Result<T, UnionError>) {
    assert_eq!(value.err(), Some(UnionError::InvalidCheckpoint));
}

trait LeBytesPrefix {
    fn from_le_bytes_prefix(bytes: &[u8; 32]) -> u64;
}

impl LeBytesPrefix for u64 {
    fn from_le_bytes_prefix(bytes: &[u8; 32]) -> u64 {
        u64::from_le_bytes(bytes[0..8].try_into().unwrap())
    }
}

// Keep unused import warnings honest.
#[allow(dead_code)]
const _LEASE_WRITE: u8 = LEASE_MODE_WRITE;

// ---------------------------------------------------------------------------
// Gate 2: compound Walk -> Create + separate Tstream/Twrite contract.
// ---------------------------------------------------------------------------

#[test]
fn aead_checkpoint_create_then_stream_preserves_compound_contract() {
    let _serial = serial();
    let (mut server, mut client) =
        feature_exchange(ServerFeaturePolicy { supported: 0 }, 0, 8192);
    let mut vfs = CountingVfs::new();
    attach_fid1(&mut client, &mut server, &mut vfs, 0);

    // Walk (clone parent into explicit newfid) -> Create: one mutator only.
    let (num_ops, op_stream) = compound_ops_frame(&[
        (10, Msg::Twalk { fid: 1, newfid: 2, wname: Vec::new() }),
        (11, Msg::Tcreate { fid: 2, name: b"seg-a".to_vec(), perm: 0o644, mode: OWRITE as u8 }),
    ]);
    let reply = sealed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TCOMPOUND,
        20,
        [0u8; 8],
        &Exts::default(),
        &Msg::Tcompound { num_ops, op_stream },
        0,
    );
    let (completed, status, results, created_handle) = match reply.msg {
        Msg::Rcompound { num_completed, status, result_stream } => {
            let results = decode_compound_results(&result_stream);
            (num_completed, status, results, reply.handle)
        }
        other => panic!("expected Rcompound, got {other:?}"),
    };
    assert_eq!(completed, 2, "Walk and Create both completed");
    assert_eq!(status, COMPOUND_OK);
    assert_eq!(results.len(), 2);
    assert!(matches!(results[0], Msg::Rwalk { .. }));
    assert!(matches!(results[1], Msg::Rcreate { .. }));
    assert_ne!(created_handle, [0u8; 8], "Rcompound returns the created handle");
    assert_eq!(vfs.creates, 1, "compound had exactly one create mutation");
    assert_eq!(vfs.writes, 0, "Create and Write were not combined");

    // Two-step: separate Tstream on the returned handle.
    let open = sealed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TSTREAM,
        21,
        created_handle,
        &Exts::default(),
        &Msg::Tstream {
            fid_handle: created_handle,
            stream_id: 7,
            flags: msg::STREAM_OPEN_WRITE,
            offset: 0,
            count: 0,
            data: Vec::new(),
        },
        0,
    );
    assert_eq!(open.typ, wire::RSTREAM);
    let data_reply = sealed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TSTREAM,
        22,
        created_handle,
        &Exts::default(),
        &Msg::Tstream {
            fid_handle: created_handle,
            stream_id: 7,
            flags: msg::STREAM_DATA,
            offset: 0,
            count: 5,
            data: b"hello".to_vec(),
        },
        0,
    );
    assert!(matches!(data_reply.msg, Msg::Rstream { chunk_seq, .. } if chunk_seq == 5));
    let fin = sealed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TSTREAM,
        23,
        created_handle,
        &Exts::default(),
        &Msg::Tstream {
            fid_handle: created_handle,
            stream_id: 7,
            flags: msg::STREAM_FIN,
            offset: 0,
            count: 0,
            data: Vec::new(),
        },
        0,
    );
    assert!(matches!(fin.msg, Msg::Rstream { .. }));
    assert_eq!(vfs.creates, 1);
    assert_eq!(vfs.writes, 1, "stream data wrote on the separate Tstream");

    // Read-back of the created segment.
    let read = sealed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        24,
        [0u8; 8],
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 5 },
        0,
    );
    assert!(matches!(read.msg, Msg::Rread { data } if data == b"hello"));

    // Two-step: separate Twrite on the returned handle path (Twrite targets
    // the created fid, not the create compound).
    let (num_ops, op_stream) = compound_ops_frame(&[
        (30, Msg::Twalk { fid: 1, newfid: 3, wname: Vec::new() }),
        (31, Msg::Tcreate { fid: 3, name: b"seg-b".to_vec(), perm: 0o644, mode: OWRITE as u8 }),
    ]);
    let reply = sealed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TCOMPOUND,
        25,
        [0u8; 8],
        &Exts::default(),
        &Msg::Tcompound { num_ops, op_stream },
        0,
    );
    let created_handle_b = reply.handle;
    match reply.msg {
        Msg::Rcompound { num_completed, status, .. } => {
            assert_eq!((num_completed, status), (2, COMPOUND_OK));
        }
        other => panic!("expected Rcompound, got {other:?}"),
    }
    assert_eq!(vfs.creates, 2);
    assert_eq!(vfs.writes, 1);
    let write = sealed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TWRITE,
        26,
        created_handle_b,
        &Exts::default(),
        &Msg::Twrite { fid: 3, offset: 0, data: b"world".to_vec() },
        0,
    );
    assert!(matches!(write.msg, Msg::Rwrite { count: 5 }));
    assert_eq!(vfs.writes, 2, "separate Twrite performed the write mutation");
    let read = sealed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TREAD,
        27,
        [0u8; 8],
        &Exts::default(),
        &Msg::Tread { fid: 3, offset: 0, count: 5 },
        0,
    );
    assert!(matches!(read.msg, Msg::Rread { data } if data == b"world"));

    // Create + Write in one compound is rejected before any side effect.
    let creates_before = vfs.creates;
    let writes_before = vfs.writes;
    let (num_ops, op_stream) = compound_ops_frame(&[
        (40, Msg::Twalk { fid: 1, newfid: 4, wname: Vec::new() }),
        (41, Msg::Tcreate { fid: 4, name: b"seg-c".to_vec(), perm: 0o644, mode: OWRITE as u8 }),
        (42, Msg::Twrite { fid: 4, offset: 0, data: b"bad".to_vec() }),
    ]);
    let reply = sealed_rpc(
        &mut client,
        &mut server,
        &mut vfs,
        wire::TCOMPOUND,
        28,
        [0u8; 8],
        &Exts::default(),
        &Msg::Tcompound { num_ops, op_stream },
        0,
    );
    match reply.msg {
        Msg::Rcompound { num_completed, status, result_stream } => {
            assert_eq!(num_completed, 0);
            assert_eq!(status, COMPOUND_EINVAL);
            assert!(result_stream.is_empty());
        }
        other => panic!("expected Rcompound rejection, got {other:?}"),
    }
    assert_eq!(vfs.creates, creates_before, "combined Create+Write rejected before create");
    assert_eq!(vfs.writes, writes_before, "combined Create+Write rejected before write");

    // Lease acquisition is preserved for compound create and fenced stream
    // writes on the returned handle.
    let table = Arc::new(LeaseTableStore::new(64).expect("lease table"));
    let hub = Arc::new(LeaseHubStore::new(table));
    let (mut lserver, mut lclient) = feature_exchange(
        ServerFeaturePolicy { supported: FEAT_BURST_FENCED_WRITES },
        FEAT_BURST_FENCED_WRITES,
        8192,
    );
    lserver.set_lease(hub, 1, test_clock);
    let mut lvfs = CountingVfs::new();
    attach_fid1(&mut lclient, &mut lserver, &mut lvfs, 1_000);
    let (num_ops, op_stream) = compound_ops_frame(&[
        (50, Msg::Twalk { fid: 1, newfid: 5, wname: Vec::new() }),
        (51, Msg::Tcreate { fid: 5, name: b"leased-seg".to_vec(), perm: 0o644, mode: OWRITE as u8 }),
    ]);
    let reply = sealed_rpc(
        &mut lclient,
        &mut lserver,
        &mut lvfs,
        wire::TCOMPOUND,
        30,
        [0u8; 8],
        &Exts::default(),
        &Msg::Tcompound { num_ops, op_stream },
        1_000,
    );
    let lease = reply.volatility.expect("Rcompound carries EXT_QID_VOLATILITY for create");
    assert_ne_lease(lease.lease_gen);
    assert_eq!(lease.granted_mode, LEASE_MODE_WRITE);
    assert_eq!(lserver.fid_lease_info(5), Some((lease.lease_gen, LEASE_MODE_WRITE, 1)));
    let leased_handle = reply.handle;
    let fence = Exts {
        lease_fence: None,
        ..Exts::default()
    };
    assert!(fence.lease_fence.is_none());
    let fence = Exts {
        lease_fence: Some(LeaseFence { client_id: 1, lease_generation: lease.lease_gen }),
        ..Exts::default()
    };
    let open = sealed_rpc(
        &mut lclient,
        &mut lserver,
        &mut lvfs,
        wire::TSTREAM,
        31,
        leased_handle,
        &Exts::default(),
        &Msg::Tstream {
            fid_handle: leased_handle,
            stream_id: 8,
            flags: msg::STREAM_OPEN_WRITE,
            offset: 0,
            count: 0,
            data: Vec::new(),
        },
        1_000,
    );
    assert_eq!(open.typ, wire::RSTREAM);
    let write = sealed_rpc(
        &mut lclient,
        &mut lserver,
        &mut lvfs,
        wire::TSTREAM,
        32,
        leased_handle,
        &fence,
        &Msg::Tstream {
            fid_handle: leased_handle,
            stream_id: 8,
            flags: msg::STREAM_DATA,
            offset: 0,
            count: 6,
            data: b"leased".to_vec(),
        },
        1_000,
    );
    assert!(matches!(write.msg, Msg::Rstream { chunk_seq, .. } if chunk_seq == 6));
    // Stale generation fence is rejected on the separate stream write.
    let stale = sealed_rpc(
        &mut lclient,
        &mut lserver,
        &mut lvfs,
        wire::TSTREAM,
        33,
        leased_handle,
        &Exts {
            lease_fence: Some(LeaseFence { client_id: 1, lease_generation: lease.lease_gen + 1 }),
            ..Exts::default()
        },
        &Msg::Tstream {
            fid_handle: leased_handle,
            stream_id: 8,
            flags: msg::STREAM_DATA,
            offset: 6,
            count: 1,
            data: b"x".to_vec(),
        },
        1_000,
    );
    assert_eq!(stale.typ, wire::RERROR);

    // Client helper path: compound Walk -> Create, then separate Tstream or
    // Twrite on the returned fid/handle through the real devmnt engine.
    let (tstate, mnt) = make_target();
    let root = port::devmnt::attach(&mnt, b"").expect("attach helper target");
    let root_fid = root.mnt_fid_value().expect("root fid");
    let created: CompoundCreate = mnt
        .compound_walk_create(root_fid, &[], b"helper-seg", 0o644, OWRITE as u8)
        .expect("client compound walk-create");
    assert_eq!(created.handle, target_handle(created.fid));
    {
        let state = tstate.lock().unwrap();
        assert_eq!(state.counters.creates, 1);
        assert_eq!(state.counters.compound_calls, 1);
        assert_eq!(state.counters.compound_mutators, 1, "only Create mutates in the compound");
        assert_eq!(state.counters.compound_writes_inside, 0);
        assert_eq!(state.counters.writes, 0);
    }
    let streamed = mnt
        .create_then_stream(root_fid, &[], b"helper-stream", 0o644, OWRITE as u8, 0x71, b"stream-body")
        .expect("client compound create then stream");
    assert_eq!(mnt.read(streamed.fid, 0, 11).expect("read streamed"), b"stream-body");
    let written = mnt
        .create_then_write(root_fid, &[], b"helper-write", 0o644, OWRITE as u8, 0, b"write-body")
        .expect("client compound create then write");
    assert_eq!(mnt.read(written.fid, 0, 10).expect("read written"), b"write-body");
    {
        let state = tstate.lock().unwrap();
        assert_eq!(state.counters.creates, 3);
        assert_eq!(state.counters.compound_calls, 3);
        assert_eq!(state.counters.compound_mutators, 3);
        assert_eq!(state.counters.compound_writes_inside, 0);
        assert_eq!(state.counters.writes, 2, "stream data + separate Twrite");
    }

    // Soft deadline on compound create reaches the devmnt session.
    let (dtstate, dmnt) = make_target();
    let droot = port::devmnt::attach(&dmnt, b"").expect("attach deadline target");
    let droot_fid = droot.mnt_fid_value().expect("root fid");
    dtstate.lock().unwrap().fail_deadline = true;
    let err = dmnt
        .compound_walk_create_with_deadline(droot_fid, &[], b"deadline-seg", 0o644, OWRITE as u8, 50)
        .expect_err("deadline expires compound create");
    assert!(format!("{err}").contains("deadline"), "deadline error surfaces: {err}");
    dtstate.lock().unwrap().fail_deadline = false;
    assert_eq_deadline_cleanup(&dtstate);
}

fn assert_ne_lease(gen: u64) {
    assert_ne!(gen, 0, "lease generation is nonzero");
}

fn target_handle(fid: u32) -> [u8; 8] {
    (0x1000_0000u64 | fid as u64).to_le_bytes()
}

fn assert_eq_deadline_cleanup(state: &Arc<Mutex<TargetState>>) {
    let state = state.lock().unwrap();
    assert_eq!(state.counters.creates, 0, "timed-out create never landed");
    assert_eq!(state.counters.writes, 0);
}

// ---------------------------------------------------------------------------
// Gate 3: independent rank segments on two targets; no same-name content
// merging.  Also the vertical tracer.
// ---------------------------------------------------------------------------

#[test]
fn aead_checkpoint_never_merges_same_name_file_contents() {
    let _serial = serial();
    install_union_hooks();
    let (t0, mnt0) = make_target();
    let (t1, mnt1) = make_target();
    // Same logical file name in both layers, different contents.
    t0.lock().unwrap().add_file(b"shared", b"layer-zero");
    t1.lock().unwrap().add_file(b"shared", b"layer-one-charlie");

    // The shared physical name exists in both layers; each rank mount reads
    // only its selected layer, never a concatenation or reconstruction.
    for rank in 0..4u32 {
        let cfg = CheckpointMountConfig::new(77, rank, 2).expect("valid config");
        let selected = cfg.selected_layer().expect("selection");
        let pg = Lock::new("p6a-merge", Pgrp::new());
        let mp = mount_point(b"/merge", 10 + rank as u64);
        let src0 = port::devmnt::attach(&mnt0, b"").expect("attach target0");
        let src1 = port::devmnt::attach(&mnt1, b"").expect("attach target1");
        bind_checkpoint_layers(&pg, &mp, &[src0, src1], b"run=77 rank=0 layers=2", &[false, false]);
        {
            let n = LockNode::new();
            pg.lock(&n).set_checkpoint_config(&mp, Some(cfg)).expect("set rank config");
        }
        let walked = port::namec::walk_one_union(&mp, b"shared", &pg, false)
            .expect("checkpoint walk finds selected layer file");
        let mut opened = port::namec::open_chan(&walked, OREAD).expect("open selected file");
        let mut buf = [0u8; 64];
        let n = port::devmnt::read(&mut opened, &mut buf, 0).expect("read selected file") as usize;
        let got = &buf[..n];
        if selected == 0 {
            assert_eq!(got, b"layer-zero", "rank {rank} reads layer 0 only");
        } else {
            assert_eq!(got, b"layer-one-charlie", "rank {rank} reads layer 1 only");
        }
        assert!(
            !got.windows(b"layer-one".len()).any(|w| w == b"layer-one")
                || selected == 1,
            "contents are never merged across layers"
        );
        assert!(
            !(got.windows(b"layer-zero".len()).any(|w| w == b"layer-zero")
                && got.windows(b"layer-one".len()).any(|w| w == b"layer-one")),
            "no shared-file reconstruction"
        );
    }

    // Same logical segment name created through two rank mounts lands on the
    // selected layer with a run/rank-qualified name; independent read-back.
    let run = 77u64;
    let rank0 = (0..64u32).find(|r| checkpoint_layer_index(run, *r, 2) == Ok(0)).expect("rank for layer 0");
    let rank1 = (0..64u32).find(|r| checkpoint_layer_index(run, *r, 2) == Ok(1)).expect("rank for layer 1");
    let cfg0 = CheckpointMountConfig::new(run, rank0, 2).expect("config0");
    let cfg1 = CheckpointMountConfig::new(run, rank1, 2).expect("config1");
    let seg0 = cfg0.segment_name(b"weights.bin").expect("segment0");
    let seg1 = cfg1.segment_name(b"weights.bin").expect("segment1");
    assert_ne!(seg0, seg1);

    let pg0 = Lock::new("p6a-rank0", Pgrp::new());
    let mp0 = mount_point(b"/r0", 20);
    let pg1 = Lock::new("p6a-rank1", Pgrp::new());
    let mp1 = mount_point(b"/r1", 21);
    bind_checkpoint_layers(
        &pg0,
        &mp0,
        &[
            port::devmnt::attach(&mnt0, b"").expect("attach r0 t0"),
            port::devmnt::attach(&mnt1, b"").expect("attach r0 t1"),
        ],
        b"run=77 rank=0 layers=2",
        &[false, false],
    );
    bind_checkpoint_layers(
        &pg1,
        &mp1,
        &[
            port::devmnt::attach(&mnt0, b"").expect("attach r1 t0"),
            port::devmnt::attach(&mnt1, b"").expect("attach r1 t1"),
        ],
        b"run=77 rank=0 layers=2",
        &[false, false],
    );
    {
        let n = LockNode::new();
        pg0.lock(&n).set_checkpoint_config(&mp0, Some(cfg0)).expect("rank0 config");
        pg1.lock(&n).set_checkpoint_config(&mp1, Some(cfg1)).expect("rank1 config");
    }

    // Vertical tracer: two ranks create independent segments on two targets
    // using Tcompound(Walk -> Create) then a separate Tstream, then read back
    // via Tstream on the walked handle.
    let created0 = port::namec::create_chan_union(&mp0, b"weights.bin", OWRITE, 0o644, &pg0, false)
        .expect("rank0 checkpoint create");
    let created1 = port::namec::create_chan_union(&mp1, b"weights.bin", OWRITE, 0o644, &pg1, false)
        .expect("rank1 checkpoint create");
    assert_eq!(created0.dev, port::dat::DEV_MNT);
    assert_eq!(created1.dev, port::dat::DEV_MNT);
    let mnt_created0 = created0.mnt_session().expect("rank0 created mnt");
    let fid0 = created0.mnt_fid_value().expect("rank0 created fid");
    mnt_created0.stream_open(fid0, 0x101, msg::STREAM_OPEN_WRITE).expect("rank0 stream open");
    mnt_created0.stream_write(fid0, 0x101, 0, b"rank-zero-segment-data").expect("rank0 stream write");
    mnt_created0.stream_fin(fid0, 0x101).expect("rank0 stream fin");

    let mnt_created1 = created1.mnt_session().expect("rank1 created mnt");
    let fid1 = created1.mnt_fid_value().expect("rank1 created fid");
    mnt_created1.stream_open(fid1, 0x102, msg::STREAM_OPEN_WRITE).expect("rank1 stream open");
    mnt_created1.stream_write(fid1, 0x102, 0, b"rank-one-segment-payload!").expect("rank1 stream write");
    mnt_created1.stream_fin(fid1, 0x102).expect("rank1 stream fin");

    {
        let s0 = t0.lock().unwrap();
        let s1 = t1.lock().unwrap();
        let has0 = segment_file_name(&s0, &seg0).is_some();
        let has1 = segment_file_name(&s1, &seg1).is_some();
        assert!(has0, "rank0 segment landed on selected target 0: {:?}", s0.files.keys().collect::<Vec<_>>());
        assert!(has1, "rank1 segment landed on selected target 1: {:?}", s1.files.keys().collect::<Vec<_>>());
        assert!(segment_file_name(&s0, &seg1).is_none(), "rank1 segment not on target 0");
        assert!(segment_file_name(&s1, &seg0).is_none(), "rank0 segment not on target 1");
        assert_eq!(s0.counters.compound_writes_inside, 0);
        assert_eq!(s1.counters.compound_writes_inside, 0);
    }

    // Read back every rank segment through the union walker on its rank mount.
    for (pg, mp, seg, want) in [
        (&pg0, &mp0, &seg0, b"rank-zero-segment-data".as_slice()),
        (&pg1, &mp1, &seg1, b"rank-one-segment-payload!".as_slice()),
    ] {
        let walked = port::namec::walk_one_union(mp, seg, pg, false).expect("walk rank segment");
        let mnt = walked.mnt_session().expect("walked mnt");
        let fid = walked.mnt_fid_value().expect("walked fid");
        mnt.stream_open(fid, 0x201, msg::STREAM_OPEN_READ).expect("stream open read");
        let got = mnt.stream_read(fid, 0x201, 0, want.len() as u32).expect("stream read segment");
        mnt.stream_fin(fid, 0x201).expect("stream fin read");
        assert_eq!(got.as_slice(), want, "rank segment reads back independently");
    }

    // Also verify same-name file contents never merge when each layer holds
    // a different body under the same segment name (no shared-file claim).
    t0.lock().unwrap().files.insert(b"identical-name".to_vec(), (900, b"AAAA".to_vec()));
    t1.lock().unwrap().files.insert(b"identical-name".to_vec(), (901, b"BBBB".to_vec()));
    for (pg, mp, want) in [(&pg0, &mp0, b"AAAA".as_slice()), (&pg1, &mp1, b"BBBB".as_slice())] {
        let walked = port::namec::walk_one_union(mp, b"identical-name", pg, false)
            .expect("walk identical name on selected layer");
        let mut opened = port::namec::open_chan(&walked, OREAD).expect("open identical name");
        let mut buf = [0u8; 16];
        let n = port::devmnt::read(&mut opened, &mut buf, 0).expect("read selected content") as usize;
        assert_eq!(&buf[..n], want, "selected layer only; never concatenates layers");
        assert_eq!(n, 4, "no same-name content merge");
    }
}

// ---------------------------------------------------------------------------
// Gate 4: degraded selected layer fails cleanly; never relocates output.
// ---------------------------------------------------------------------------

#[test]
fn aead_checkpoint_degraded_selected_layer_fails_cleanly() {
    let _serial = serial();
    install_union_hooks();
    let (t0, mnt0) = make_target();
    let (t1, mnt1) = make_target();
    t0.lock().unwrap().add_file(b"active", b"active-zero");
    t1.lock().unwrap().add_file(b"active", b"active-one");

    let run = 5u64;
    let rank0 = (0..64u32).find(|r| checkpoint_layer_index(run, *r, 2) == Ok(0)).expect("rank selects layer0");
    let cfg0 = CheckpointMountConfig::new(run, rank0, 2).expect("config");
    let seg0 = cfg0.segment_name(b"out.bin").expect("segment");

    let pg = Lock::new("p6a-degraded", Pgrp::new());
    let mp = mount_point(b"/degraded", 30);
    bind_checkpoint_layers(
        &pg,
        &mp,
        &[
            port::devmnt::attach(&mnt0, b"").expect("attach degraded t0"),
            port::devmnt::attach(&mnt1, b"").expect("attach degraded t1"),
        ],
        b"run=5 rank=0 layers=2",
        &[true, true],
    );
    {
        let n = LockNode::new();
        pg.lock(&n).set_checkpoint_config(&mp, Some(cfg0)).expect("config");
    }
    // Chain order: [underlying, target0, target1]; selected target 0 is
    // chain index 1.
    let cache = {
        let snap = {
            let n = LockNode::new();
            pg.lock(&n).union_snapshot(&mp).expect("union cache installed")
        };
        snap.1
    };
    cache.mark_degraded_and_invalidate(1);
    assert!(cache.is_layer_degraded(1), "selected layer is degraded");

    let err = port::namec::create_chan_union(&mp, b"out.bin", OWRITE, 0o644, &pg, false)
        .err()
        .expect("degraded selected layer refuses create");
    assert!(format!("{err}").contains("degraded"), "clean degraded error: {err}");
    assert_eq!(t0.lock().unwrap().counters.creates, 0, "no output moved to another target");
    assert_eq!(t1.lock().unwrap().counters.creates, 0, "selected active layer never relocates");

    let err = port::namec::walk_one_union(&mp, b"active", &pg, false)
        .err()
        .expect("degraded selected layer refuses walk");
    assert!(format!("{err}").contains("degraded"), "clean degraded walk error: {err}");

    cache.mark_layer_healthy(1);
    assert!(!cache.is_layer_degraded(1));
    let created = port::namec::create_chan_union(&mp, b"out.bin", OWRITE, 0o644, &pg, false)
        .expect("healthy selected layer creates again");
    let mnt = created.mnt_session().expect("created mnt");
    let fid = created.mnt_fid_value().expect("created fid");
    mnt.stream_open(fid, 0x301, msg::STREAM_OPEN_WRITE).expect("open");
    mnt.stream_write(fid, 0x301, 0, b"recovered").expect("write");
    mnt.stream_fin(fid, 0x301).expect("fin");
    assert!(t0.lock().unwrap().files.contains_key(&seg0));

    // Soft-mount deadline on the selected active layer marks it degraded and
    // returns a clean error, without falling through to the other member.
    let (dt0, dmnt0) = make_target();
    let (dt1, dmnt1) = make_target();
    dt0.lock().unwrap().add_file(b"active", b"timeout-zero");
    dt1.lock().unwrap().add_file(b"active", b"timeout-one");
    let pg2 = Lock::new("p6a-deadline", Pgrp::new());
    let mp2 = mount_point(b"/deadline", 31);
    bind_checkpoint_layers(
        &pg2,
        &mp2,
        &[
            port::devmnt::attach(&dmnt0, b"").expect("attach deadline t0"),
            port::devmnt::attach(&dmnt1, b"").expect("attach deadline t1"),
        ],
        b"run=5 rank=0 layers=2",
        &[true, true],
    );
    {
        let n = LockNode::new();
        pg2.lock(&n).set_checkpoint_config(&mp2, Some(cfg0)).expect("config2");
    }
    let cache2 = {
        let n = LockNode::new();
        pg2.lock(&n).union_snapshot(&mp2).expect("cache2").1
    };
    dt0.lock().unwrap().fail_deadline = true;
    let err = port::namec::walk_one_union(&mp2, b"active", &pg2, false)
        .err()
        .expect("soft deadline fails closed");
    assert!(format!("{err}").contains("degraded") || format!("{err}").contains("deadline"), "clean timeout error: {err}");
    assert!(cache2.is_layer_degraded(1), "timed-out selected soft layer marked degraded");
    assert_eq!(dt0.lock().unwrap().counters.creates, 0);
    assert_eq!(dt1.lock().unwrap().counters.creates, 0);
    let err = port::namec::create_chan_union(&mp2, b"out.bin", OWRITE, 0o644, &pg2, false)
        .err()
        .expect("degraded selected layer refuses create after timeout");
    assert!(format!("{err}").contains("degraded"));
    assert_eq!(dt1.lock().unwrap().counters.creates, 0, "never relocates after timeout");
}
