//! Canonical writable export parity tests: control grammar, namespace
//! blueprint reconstruction, FID-aware ChanVfs, optional telemetry, exact
//! ExportSession RBAC/lease/fence mappings, and certified authority checks.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, Once};

use crypto::identity::{
    AuthorityKey, BundledCertificate, CertificateFields, CertificateRef, CrlFields, CrlState,
    Domain, GROUP_LIMITS, IssuerId, KeyId, ParsedCredential, Principal, RootPin, Serial, Subject,
    Uid, VerifiedCrl, directory,
};
use crypto::key::{DalekEd25519, Ed25519Signer, Key};
use crypto::lane::MeshLane;
use crypto::mac::Blake3;
use ds::idset64::IdSet64;
use port::chan::NOTAG;
use port::chan::msg::{self, Msg};
use port::chan::tlv::{self, Exts, LeaseFence};
use port::chan::transport::{Role, Session, TransportConfig};
use port::chan::wire::{self, Unverified};
use port::dat::{
    Chan, MAFTER, MBEFORE, MCREATE, MREPL, OEXEC, OMASK, ORCLOSE, ORDWR, OREAD, OTRUNC, OWRITE,
    QTDIR, QTFILE, Qid,
};
use port::devcons;
use port::devmnt::{
    self, ClientBootstrapDriver, FactotumRpcChan, Mnt, MntAuthError, MntIo, VERSION9P,
};
use port::devroot;
use port::devsrv;
use port::exportfs::{
    CertifiedExport, DialectDecision, ExportAuthority, ExportObjectId, ExportSession, ExportVfs,
    PageManifestCapability, RbacPolicyHandle, ServerBootstrapDriver, SimpleVfs,
};
use port::features::{FEAT_BURST_FENCED_WRITES, FeatureMask, ServerFeaturePolicy};
use port::fid::VolatilityClass;
use port::lease::{
    LEASE_MODE_READ, LEASE_MODE_WRITE, LeaseBroker, LeaseControl, LeaseError, LeaseReadGrant,
    LeaseWait,
};
use port::mcslock::{Lock, LockNode};
use port::quota_enforcer::PrincipalMeterTable;
use port::mesh::certified::{
    ExportConfig, ExportMode, NamespaceBlueprint, NamespaceMount, TelemetryMode,
    parse_export_control, validate_export_root,
};
use port::mesh::chan_vfs::{
    ChanVfs, MAX_CHAN_VFS_READ, MeshNamespaceVfs, reconstruct_chan_vfs,
    reconstruct_mapped_export_vfs_with, validate_blueprint,
};
use port::mesh::{MeshStatsCaller, MeshStatsRegistration};
use port::mesh_stats::{OwnerKind, R9MS_LEN, decode_r9ms};
use port::namec::{self, NamecMode};
use port::pgrp::{MountRecordKind, Pgrp};
use port::quota_enforcer::VerifiedIdentity;
use port::ras::OpenFormat;
use r9_rbac::membership::{
    PolicyLimits,
    writer::{Mapping, Policy as MemberPolicy, Provider as MemberProvider, VerifiedLabels},
};
use r9_rbac::wire::scope_path_hash64;
use r9_rbac::{
    DecodedPolicy, DecodedRbacHeader, DirectoryLabels, PermMask, PrincipalRecord, ProviderRecord,
    QuotaPolicy, ScopeMode, ScopeRecord, ScopeRuleEntry,
};

const SEED: [u8; 32] = [3; 32];
const WIDE: u64 = 4294967297;
const SECRET: [u8; 32] = [0x55; 32];

static TEST_LOCK: Mutex<()> = Mutex::new(());
static TEST_USER: Mutex<Vec<u8>> = Mutex::new(Vec::new());
static TEST_NOW: Mutex<u64> = Mutex::new(1_000);
static NS_CAPTURE_CALLS: AtomicUsize = AtomicUsize::new(0);

fn stub_current_user() -> Vec<u8> {
    TEST_USER.lock().unwrap_or_else(|p| p.into_inner()).clone()
}

fn stub_set_user(user: Vec<u8>) {
    *TEST_USER.lock().unwrap_or_else(|p| p.into_inner()) = user;
}

fn set_user(user: &[u8]) {
    stub_set_user(user.to_vec());
}

thread_local! {
    static PENDING_FD: RefCell<Option<Chan>> = const { RefCell::new(None) };
}

fn resolve_test_fd(_fd: u64) -> Option<Chan> {
    PENDING_FD.with(|slot| slot.borrow_mut().take())
}

fn test_clock() -> u64 {
    *TEST_NOW.lock().unwrap_or_else(|p| p.into_inner())
}

fn serial() -> MutexGuard<'static, ()> {
    let guard = TEST_LOCK.lock().unwrap_or_else(|p| p.into_inner());
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        devcons::set_pid_hook(|| 42);
        devcons::set_user_hooks(devcons::UserHooks {
            current: stub_current_user,
            set: stub_set_user,
        });
        devsrv::set_resolve_hook(resolve_test_fd);
        port::lease::set_lease_wait_hook(|| std::thread::yield_now());
    });
    set_user(b"glenda");
    *TEST_NOW.lock().unwrap_or_else(|p| p.into_inner()) = 1_000;
    NS_CAPTURE_CALLS.store(0, Ordering::SeqCst);
    guard
}

fn uid(value: u64) -> Uid {
    Uid::new(value).unwrap()
}

fn export_config(
    user: &str,
    root: &str,
    mode: ExportMode,
    telemetry: TelemetryMode,
) -> ExportConfig {
    ExportConfig {
        port: 564,
        profile: "profile".to_string(),
        rpc_path: "/mnt/factotum/rpc".to_string(),
        user: user.to_string(),
        uid: uid(1001),
        epoch_floor: 7,
        publication_dir: "/var/lib/mesh/pub".to_string(),
        receipt: "/var/lib/mesh/receipt".to_string(),
        witness_pubkey_file: "/var/lib/mesh/witness".to_string(),
        root: root.to_string(),
        mode,
        telemetry,
        quota: None,
    }
}

fn empty_blueprint() -> NamespaceBlueprint {
    NamespaceBlueprint { slash: b"/".to_vec(), dot: b"/".to_vec(), mounts: Vec::new() }
}

// ---------------------------------------------------------------------------
// Synthetic devroot image
// ---------------------------------------------------------------------------

const BSIZE: usize = 512;
const HEADER_SIZE: usize = 44;
const TRAILER_SIZE: usize = 28;
const BLOCK_HDR: usize = 12;
const HEADER_MAGIC: u32 = 0x529AB12B;
const BLOCK_MAGIC: u32 = 0x198A1CBF;
const TRAILER_MAGIC: u32 = 0x6B46E688;
const TYPE_DIR: u8 = 0;
const TYPE_DATA: u8 = 1;
const TYPE_PTR: u8 = 2;
const ENC_NO: u8 = 0;
const DMDIR: u32 = 0x8000_0000;

const CONS_CONTENT: &[u8] = b"devroot-cons-content\n";
const KMSG_CONTENT: &[u8] = b"devroot-kmsg-content\n";
const NESTED_FILE_CONTENT: &[u8] = b"nested-file-content\n";
const NESTED_KEEP_CONTENT: &[u8] = b"nested-keep-content\n";
const REAL_MESH_MARKER: &[u8] = b"real-net-mesh-marker";

fn adler32_seed0(buf: &[u8]) -> u32 {
    let mut s1 = 0u32;
    let mut s2 = 0u32;
    for &b in buf {
        s1 = (s1 + u32::from(b)) % 65521;
        s2 = (s2 + s1) % 65521;
    }
    (s2 << 16) | s1
}

fn be16put(buf: &mut [u8], off: usize, v: u16) {
    buf[off..off + 2].copy_from_slice(&v.to_be_bytes());
}

fn be32put(buf: &mut [u8], off: usize, v: u32) {
    buf[off..off + 4].copy_from_slice(&v.to_be_bytes());
}

struct ImageBuilder {
    img: Vec<u8>,
}

impl ImageBuilder {
    fn new(label: &str) -> Self {
        let mut img = vec![0u8; HEADER_SIZE];
        be32put(&mut img, 0, HEADER_MAGIC);
        be16put(&mut img, 4, 1);
        be16put(&mut img, 6, BSIZE as u16);
        img[12..12 + label.len()].copy_from_slice(label.as_bytes());
        Self { img }
    }

    fn add_block(&mut self, typ: u8, payload: &[u8]) -> u32 {
        let off = self.img.len() as u32;
        let mut full = vec![0u8; BSIZE];
        full[..payload.len()].copy_from_slice(payload);
        let mut hdr = [0u8; BLOCK_HDR];
        be32put(&mut hdr, 0, BLOCK_MAGIC);
        be16put(&mut hdr, 4, BSIZE as u16);
        hdr[6] = typ;
        hdr[7] = ENC_NO;
        be32put(&mut hdr, 8, adler32_seed0(&full));
        self.img.extend_from_slice(&hdr);
        self.img.extend_from_slice(&full);
        off
    }

    fn finish(mut self, root_off: u32) -> Vec<u8> {
        let mut t = [0u8; TRAILER_SIZE];
        be32put(&mut t, 0, TRAILER_MAGIC);
        be32put(&mut t, 4, root_off);
        self.img.extend_from_slice(&t);
        self.img
    }
}

fn put_dir_entry(
    payload: &mut [u8],
    p: usize,
    qid: u32,
    mode: u32,
    length: u32,
    offset: u32,
    name: &[u8],
) -> usize {
    let uid = b"alice";
    let gid = b"alice";
    let size = 28 + name.len() + uid.len() + gid.len();
    be16put(payload, p, size as u16);
    be32put(payload, p + 2, qid);
    be32put(payload, p + 6, mode);
    be32put(payload, p + 10, 0);
    be32put(payload, p + 14, length);
    be32put(payload, p + 18, offset);
    let mut q = p + 22;
    for s in [name, uid.as_slice(), gid.as_slice()] {
        be16put(payload, q, (s.len() + 2) as u16);
        payload[q + 2..q + 2 + s.len()].copy_from_slice(s);
        q += 2 + s.len();
    }
    size
}

fn put_ptr_block(payload: &mut [u8], offs: &[u32]) {
    for (i, &o) in offs.iter().enumerate() {
        be32put(payload, i * 4, o);
    }
}

enum Node {
    File(&'static str, &'static [u8]),
    Dir(&'static str, &'static [Node]),
}

fn emit(b: &mut ImageBuilder, node: &Node, qid: &mut u32) -> (u32, u32, u32, u32, &'static str) {
    *qid += 1;
    let my_qid = *qid;
    match node {
        Node::File(name, content) => {
            let data_off = b.add_block(TYPE_DATA, content);
            let mut ptr = vec![0u8; BSIZE];
            put_ptr_block(&mut ptr, &[data_off]);
            let ptr_off = b.add_block(TYPE_PTR, &ptr);
            (my_qid, 0o644, content.len() as u32, ptr_off, *name)
        }
        Node::Dir(name, children) => {
            let mut ents = vec![0u8; BSIZE];
            let mut p = 0;
            for child in children.iter() {
                let (cqid, cmode, clen, coff, cname) = emit(b, child, qid);
                p += put_dir_entry(&mut ents, p, cqid, cmode, clen, coff, cname.as_bytes());
            }
            let ents_off = b.add_block(TYPE_DIR, &ents);
            let mut ptr = vec![0u8; BSIZE];
            put_ptr_block(&mut ptr, &[ents_off]);
            let ptr_off = b.add_block(TYPE_PTR, &ptr);
            (my_qid, DMDIR | 0o755, 0, ptr_off, *name)
        }
    }
}

static TREE: &[Node] = &[
    Node::Dir("dev", &[Node::File("cons", CONS_CONTENT), Node::File("kmsg", KMSG_CONTENT)]),
    Node::Dir("net", &[Node::Dir("mesh", &[Node::File("marker", REAL_MESH_MARKER)])]),
    Node::Dir(
        "home",
        &[Node::Dir(
            "nested",
            &[
                Node::File("file", NESTED_FILE_CONTENT),
                Node::Dir("dir", &[Node::File("keep", NESTED_KEEP_CONTENT)]),
            ],
        )],
    ),
    Node::Dir("mnt", &[]),
    Node::Dir("srv", &[]),
    Node::Dir("empty", &[]),
];

static TEST_IMG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

fn image() -> &'static [u8] {
    TEST_IMG.get_or_init(|| {
        let mut b = ImageBuilder::new("canonical-export-parity");
        let mut qid = 1u32;
        let root = Node::Dir("root", TREE);
        let (rqid, rmode, rlen, roff, rname) = emit(&mut b, &root, &mut qid);
        let mut rootblk = vec![0u8; BSIZE];
        put_dir_entry(&mut rootblk, 0, rqid, rmode, rlen, roff, rname.as_bytes());
        let root_off = b.add_block(TYPE_DIR, &rootblk);
        b.finish(root_off)
    })
}

fn devroot_slash() -> Chan {
    devroot::mount_initrd(image()).expect("mount_initrd");
    devroot::root().expect("devroot mounted").attach_root().expect("attach root")
}

fn blueprint_from(pg: &Lock<Pgrp>, slash: &[u8], dot: &[u8]) -> NamespaceBlueprint {
    let node = LockNode::new();
    let guard = pg.lock(&node);
    NamespaceBlueprint {
        slash: slash.to_vec(),
        dot: dot.to_vec(),
        mounts: guard
            .detailed_mount_snapshot()
            .into_iter()
            .map(|record| NamespaceMount {
                mount_id: record.mount_id,
                mount_point: record.mount_point,
                flags: record.flags,
                kind: record.kind,
                spec: record.spec,
                aname: record.aname,
            })
            .collect(),
    }
}

fn bind_source(
    pg: &Lock<Pgrp>,
    slash: &Chan,
    src: &[u8],
    target: &[u8],
    flag: u32,
) -> port::Result<()> {
    let s = namec::namec(src, slash, slash, pg, NamecMode::BindSource)
        .map_err(|_| "bind: source resolution failed")?;
    let t = namec::namec(target, slash, slash, pg, NamecMode::MountTarget)
        .map_err(|_| "bind: target resolution failed")?;
    let result = {
        let node = LockNode::new();
        let mut guard = pg.lock(&node);
        guard.bind_reclaim(s, &t, flag)
    };
    namec::close_chan(&t);
    match result {
        Ok((_, evicted)) => {
            for c in evicted {
                namec::close_chan(&c);
            }
            Ok(())
        }
        Err((err, failed)) => {
            namec::close_chan(&failed);
            Err(err)
        }
    }
}

fn cleanup_pgrp(pg: &Lock<Pgrp>) {
    let chans = {
        let node = LockNode::new();
        let mut guard = pg.lock(&node);
        guard.take_mount_chans()
    };
    for c in chans {
        namec::close_chan(&c);
    }
}

// ---------------------------------------------------------------------------
// Stat/wstat record helpers
// ---------------------------------------------------------------------------

fn stat_record_with(
    name: &[u8],
    qid: Qid,
    mode: u32,
    length: u64,
    owner: &[u8],
    gid: &[u8],
) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(qid.typ);
    out.extend_from_slice(&qid.vers.to_le_bytes());
    out.extend_from_slice(&qid.path.to_le_bytes());
    out.extend_from_slice(&mode.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    for s in [name, owner, gid, owner] {
        out.extend_from_slice(&(s.len() as u16).to_le_bytes());
        out.extend_from_slice(s);
    }
    let inner = (out.len() - 2) as u16;
    out[0..2].copy_from_slice(&inner.to_le_bytes());
    out
}

fn wstat_record(
    name: &[u8],
    mode: u32,
    length: u64,
    owner: &[u8],
    gid: &[u8],
    muid: &[u8],
) -> Vec<u8> {
    let qid = Qid { path: 0, vers: 0, typ: 0 };
    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.push(qid.typ);
    out.extend_from_slice(&qid.vers.to_le_bytes());
    out.extend_from_slice(&qid.path.to_le_bytes());
    out.extend_from_slice(&mode.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&length.to_le_bytes());
    for s in [name, owner, gid, muid] {
        out.extend_from_slice(&(s.len() as u16).to_le_bytes());
        out.extend_from_slice(s);
    }
    let inner = (out.len() - 2) as u16;
    out[0..2].copy_from_slice(&inner.to_le_bytes());
    out
}

fn parse_stat_name(stat: &[u8]) -> Option<Vec<u8>> {
    if stat.len() < 43 {
        return None;
    }
    let inner = u16::from_le_bytes([stat[0], stat[1]]) as usize;
    if inner + 2 != stat.len() {
        return None;
    }
    let len = u16::from_le_bytes([stat[41], stat[42]]) as usize;
    stat.get(43..43 + len).map(|s| s.to_vec())
}

fn stat_names(buf: &[u8]) -> Vec<Vec<u8>> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos + 43 <= buf.len() {
        let inner = u16::from_le_bytes([buf[pos], buf[pos + 1]]) as usize;
        let total = 2 + inner;
        if pos + total > buf.len() {
            break;
        }
        if let Some(name) = parse_stat_name(&buf[pos..pos + total]) {
            out.push(name);
        }
        pos += total;
    }
    out
}

// ---------------------------------------------------------------------------
// Stateful mock 9P server over a real devmnt session
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct MockNode {
    qid: Qid,
    dir: bool,
    data: Vec<u8>,
    mode: u32,
    owner: Vec<u8>,
}

struct MockFid {
    path: Vec<Vec<u8>>,
    qid: Qid,
    opened: bool,
    mode: u8,
    remove_on_close: bool,
}

struct MockState {
    nodes: BTreeMap<Vec<Vec<u8>>, MockNode>,
    fids: BTreeMap<u32, MockFid>,
    next_qid: u64,
    mutations: usize,
    removes: usize,
    orclose_removes: usize,
    creates: usize,
    opens: usize,
    reads: usize,
    writes: usize,
    wstats: usize,
    syncs: usize,
    short_write: Option<usize>,
    walk_collision_name: Option<Vec<u8>>,
    walk_collision_qid: Option<Qid>,
}

impl MockState {
    fn new() -> MockState {
        let dmdir = 0x8000_0000u32;
        let mut nodes = BTreeMap::new();
        nodes.insert(
            Vec::new(),
            MockNode {
                qid: Qid { path: 1, vers: 0, typ: QTDIR },
                dir: true,
                data: Vec::new(),
                mode: dmdir | 0o755,
                owner: b"alice".to_vec(),
            },
        );
        nodes.insert(
            vec![b"file".to_vec()],
            MockNode {
                qid: Qid { path: 2, vers: 0, typ: QTFILE },
                dir: false,
                data: b"initial-content".to_vec(),
                mode: 0o644,
                owner: b"alice".to_vec(),
            },
        );
        nodes.insert(
            vec![b"dir".to_vec()],
            MockNode {
                qid: Qid { path: 3, vers: 0, typ: QTDIR },
                dir: true,
                data: Vec::new(),
                mode: dmdir | 0o755,
                owner: b"alice".to_vec(),
            },
        );
        nodes.insert(
            vec![b"dir".to_vec(), b"child".to_vec()],
            MockNode {
                qid: Qid { path: 4, vers: 0, typ: QTFILE },
                dir: false,
                data: b"child".to_vec(),
                mode: 0o644,
                owner: b"alice".to_vec(),
            },
        );
        MockState {
            nodes,
            fids: BTreeMap::new(),
            next_qid: 5,
            mutations: 0,
            removes: 0,
            orclose_removes: 0,
            creates: 0,
            opens: 0,
            reads: 0,
            writes: 0,
            wstats: 0,
            syncs: 0,
            short_write: None,
            walk_collision_name: None,
            walk_collision_qid: None,
        }
    }

    fn node(&self, path: &[Vec<u8>]) -> Option<&MockNode> {
        self.nodes.get(path)
    }

    fn node_mut(&mut self, path: &[Vec<u8>]) -> Option<&mut MockNode> {
        self.nodes.get_mut(path)
    }

    fn stat_for(&self, path: &[Vec<u8>]) -> Option<Vec<u8>> {
        let node = self.node(path)?;
        let name = path.last().map(|v| v.as_slice()).unwrap_or(b"/");
        let length = if node.dir { 0 } else { node.data.len() as u64 };
        Some(stat_record_with(name, node.qid, node.mode, length, &node.owner, b"glenda"))
    }

    fn directory_listing(&self, path: &[Vec<u8>]) -> Vec<u8> {
        let mut out = Vec::new();
        for (key, node) in &self.nodes {
            if key.len() == path.len() + 1 && key.starts_with(path) {
                let name = key.last().map(|v| v.as_slice()).unwrap_or(b"");
                let length = if node.dir { 0 } else { node.data.len() as u64 };
                out.extend_from_slice(&stat_record_with(
                    name,
                    node.qid,
                    node.mode,
                    length,
                    &node.owner,
                    b"glenda",
                ));
            }
        }
        out
    }

    fn remove_tree(&mut self, path: &[Vec<u8>]) {
        self.nodes.retain(|k, _| !(k.as_slice() == path || k.starts_with(path)));
    }

    fn rename_tree(&mut self, old: &[Vec<u8>], new: &[Vec<u8>]) {
        let mut moved = Vec::new();
        let keys: Vec<Vec<Vec<u8>>> = self
            .nodes
            .keys()
            .filter(|k| k.as_slice() == old || k.starts_with(old))
            .cloned()
            .collect();
        for key in keys {
            let node = self.nodes.remove(&key).unwrap();
            let mut next = new.to_vec();
            next.extend_from_slice(&key[old.len()..]);
            moved.push((next, node));
        }
        for (key, node) in moved {
            self.nodes.insert(key, node);
        }
        for fid in self.fids.values_mut() {
            if fid.path.as_slice() == old || fid.path.starts_with(old) {
                let mut next = new.to_vec();
                next.extend_from_slice(&fid.path[old.len()..]);
                fid.path = next;
            }
        }
    }

    fn parse_wstat(stat: &[u8]) -> Option<(u32, u64, Vec<u8>, Vec<u8>, Vec<u8>, Vec<u8>)> {
        if stat.len() < 43 {
            return None;
        }
        let inner = u16::from_le_bytes([stat[0], stat[1]]) as usize;
        if inner + 2 != stat.len() {
            return None;
        }
        let mode = u32::from_le_bytes(stat[21..25].try_into().ok()?);
        let length = u64::from_le_bytes(stat[33..41].try_into().ok()?);
        let mut pos = 41usize;
        let mut strings = [Vec::new(), Vec::new(), Vec::new(), Vec::new()];
        for slot in &mut strings {
            let end = pos.checked_add(2)?;
            let len = u16::from_le_bytes(stat.get(pos..end)?.try_into().ok()?) as usize;
            let start = end;
            let stop = start.checked_add(len)?;
            *slot = stat.get(start..stop)?.to_vec();
            pos = stop;
        }
        if pos != stat.len() {
            return None;
        }
        Some((
            mode,
            length,
            strings[0].clone(),
            strings[1].clone(),
            strings[2].clone(),
            strings[3].clone(),
        ))
    }
}

struct MockShared {
    state: Mutex<MockState>,
    out: Mutex<VecDeque<u8>>,
}

struct MockIo(Arc<MockShared>);

fn plain_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn msg_frame(typ: u8, tag: u16, message: &Msg) -> Vec<u8> {
    let mut body = Vec::new();
    msg::encode_body(message, &mut body).expect("encode message");
    plain_frame(typ, tag, &body)
}

fn error_frame(tag: u16, ename: &str) -> Vec<u8> {
    msg_frame(wire::RERROR, tag, &Msg::Rerror { ename: ename.as_bytes().to_vec() })
}

fn mock_process(state: &mut MockState, req: &[u8]) -> Vec<u8> {
    if req.len() < 7 {
        return error_frame(0, "mock: short request");
    }
    let typ = req[4];
    let tag = u16::from_le_bytes([req[5], req[6]]);
    let body = &req[7..];
    let message = match msg::decode_body(typ, body) {
        Ok(m) => m,
        Err(_) => return error_frame(tag, "mock: bad message"),
    };
    match message {
        Msg::Tversion { msize, .. } => msg_frame(
            wire::RVERSION,
            tag,
            &Msg::Rversion {
                msize: msize.min(8192),
                version: VERSION9P.to_vec(),
                epoch: None,
                feature_mask: None,
            },
        ),
        Msg::Tattach { fid, aname, .. } => {
            if !aname.is_empty() {
                return error_frame(tag, "mock: nonempty aname");
            }
            let root = state.node(&[]).unwrap();
            let qid = root.qid;
            state.fids.insert(
                fid,
                MockFid { path: Vec::new(), qid, opened: false, mode: 0, remove_on_close: false },
            );
            msg_frame(wire::RATTACH, tag, &Msg::Rattach { qid })
        }
        Msg::Twalk { fid, newfid, wname } => {
            let Some(base) = state.fids.get(&fid) else {
                return error_frame(tag, "mock: bad fid");
            };
            let mut path = base.path.clone();
            let mut qid = base.qid;
            if wname.is_empty() {
                state.fids.insert(
                    newfid,
                    MockFid { path, qid, opened: false, mode: 0, remove_on_close: false },
                );
                return msg_frame(wire::RWALK, tag, &Msg::Rwalk { wqid: Vec::new() });
            }
            let mut qids = Vec::new();
            for name in wname {
                if name.is_empty() || name.contains(&b'/') || name == b"." || name == b".." {
                    return error_frame(tag, "mock: bad walk name");
                }
                let Some(parent) = state.node(&path) else {
                    return error_frame(tag, "file does not exist");
                };
                if !parent.dir {
                    return error_frame(tag, "not a directory");
                }
                let mut next = path.clone();
                next.push(name.clone());
                let Some(node) = state.node(&next) else {
                    return error_frame(tag, "file does not exist");
                };
                let mut next_qid = node.qid;
                if state.walk_collision_name.as_deref() == Some(name.as_slice()) {
                    if let Some(override_qid) = state.walk_collision_qid {
                        next_qid = override_qid;
                    }
                }
                path = next;
                qid = next_qid;
                qids.push(qid);
            }
            state.fids.insert(
                newfid,
                MockFid { path, qid, opened: false, mode: 0, remove_on_close: false },
            );
            msg_frame(wire::RWALK, tag, &Msg::Rwalk { wqid: qids })
        }
        Msg::Topen { fid, mode } => {
            let Some(path) = state.fids.get(&fid).map(|f| f.path.clone()) else {
                return error_frame(tag, "mock: bad fid");
            };
            let Some(node) = state.node(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            let dir = node.dir;
            let qid = node.qid;
            let access = u32::from(mode) & OMASK;
            if dir && (access != OREAD || (u32::from(mode) & (OTRUNC | ORCLOSE)) != 0) {
                return error_frame(tag, "mock: directory open mode refused");
            }
            if !dir && u32::from(mode) & OTRUNC != 0 {
                if access == OREAD {
                    return error_frame(tag, "mock: truncate requires write");
                }
                if let Some(node) = state.node_mut(&path) {
                    node.data.clear();
                    node.qid.vers = node.qid.vers.wrapping_add(1);
                }
            }
            state.opens += 1;
            if let Some(fid_state) = state.fids.get_mut(&fid) {
                fid_state.opened = true;
                fid_state.mode = mode;
                fid_state.qid = qid;
                if u32::from(mode) & ORCLOSE != 0 {
                    fid_state.remove_on_close = true;
                }
            }
            msg_frame(wire::ROPEN, tag, &Msg::Ropen { qid, iounit: 4096 })
        }
        Msg::Tcreate { fid, name, perm, mode } => {
            if name.is_empty()
                || name.contains(&b'/')
                || name.contains(&0)
                || name == b"."
                || name == b".."
            {
                return error_frame(tag, "mock: bad create name");
            }
            let Some(parent) = state.fids.get(&fid).map(|f| f.path.clone()) else {
                return error_frame(tag, "mock: bad fid");
            };
            let Some(parent_node) = state.node(&parent) else {
                return error_frame(tag, "mock: no such parent");
            };
            if !parent_node.dir {
                return error_frame(tag, "mock: not a directory");
            }
            let mut path = parent.clone();
            path.push(name);
            if state.nodes.contains_key(&path) {
                return error_frame(tag, "mock: file exists");
            }
            let qid_path = state.next_qid;
            state.next_qid += 1;
            let dir = perm & DMDIR != 0;
            let qid = Qid { path: qid_path, vers: 0, typ: if dir { QTDIR } else { QTFILE } };
            state.nodes.insert(
                path.clone(),
                MockNode {
                    qid,
                    dir,
                    data: Vec::new(),
                    mode: if dir { DMDIR | (perm & 0o7777) } else { perm & 0o7777 },
                    owner: b"alice".to_vec(),
                },
            );
            state.creates += 1;
            state.mutations += 1;
            if let Some(fid_state) = state.fids.get_mut(&fid) {
                fid_state.path = path;
                fid_state.qid = qid;
                fid_state.opened = true;
                fid_state.mode = mode;
                if u32::from(mode) & ORCLOSE != 0 {
                    fid_state.remove_on_close = true;
                }
            }
            msg_frame(wire::RCREATE, tag, &Msg::Rcreate { qid, iounit: 4096 })
        }
        Msg::Tread { fid, offset, count } => {
            let Some(fid_state) = state.fids.get(&fid) else {
                return error_frame(tag, "mock: bad fid");
            };
            if !fid_state.opened {
                return error_frame(tag, "mock: file not open");
            }
            if fid_state.mode & (OMASK as u8) == OWRITE as u8 {
                return error_frame(tag, "mock: file not open for reading");
            }
            let path = fid_state.path.clone();
            let Some(node) = state.node(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            let all = if node.dir { state.directory_listing(&path) } else { node.data.clone() };
            let start = usize::try_from(offset).unwrap_or(usize::MAX).min(all.len());
            let end = start.saturating_add(count as usize).min(all.len());
            state.reads += 1;
            msg_frame(wire::RREAD, tag, &Msg::Rread { data: all[start..end].to_vec() })
        }
        Msg::Twrite { fid, offset, data } => {
            let Some(fid_state) = state.fids.get(&fid) else {
                return error_frame(tag, "mock: bad fid");
            };
            if !fid_state.opened {
                return error_frame(tag, "mock: file not open");
            }
            let access = fid_state.mode & (OMASK as u8);
            if access != OWRITE as u8 && access != ORDWR as u8 {
                return error_frame(tag, "mock: file not open for writing");
            }
            let path = fid_state.path.clone();
            let Some(node) = state.node(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            if node.dir {
                return error_frame(tag, "mock: is a directory");
            }
            let write_len = state.short_write.map(|n| n.min(data.len())).unwrap_or(data.len());
            let start = match usize::try_from(offset) {
                Ok(v) if v <= 64 * 1024 * 1024 => v,
                _ => return error_frame(tag, "mock: offset too large"),
            };
            let end = match start.checked_add(write_len) {
                Some(v) if v <= 64 * 1024 * 1024 => v,
                _ => return error_frame(tag, "mock: offset too large"),
            };
            let Some(node) = state.node_mut(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            if end > node.data.len() {
                node.data.resize(end, 0);
            }
            node.data[start..end].copy_from_slice(&data[..write_len]);
            node.qid.vers = node.qid.vers.wrapping_add(1);
            state.writes += 1;
            state.mutations += 1;
            msg_frame(wire::RWRITE, tag, &Msg::Rwrite { count: write_len as u32 })
        }
        Msg::Tstat { fid } => {
            let Some(path) = state.fids.get(&fid).map(|f| f.path.clone()) else {
                return error_frame(tag, "mock: bad fid");
            };
            let Some(stat) = state.stat_for(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            msg_frame(wire::RSTAT, tag, &Msg::Rstat { stat })
        }
        Msg::Twstat { fid, stat } => {
            let Some(path) = state.fids.get(&fid).map(|f| f.path.clone()) else {
                return error_frame(tag, "mock: bad fid");
            };
            let Some((mode, length, name, owner, gid, muid)) = MockState::parse_wstat(&stat) else {
                return error_frame(tag, "mock: malformed stat record");
            };
            let Some(node) = state.node(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            let is_root = path.is_empty();
            let node_dir = node.dir;
            let node_mode = node.mode;
            let node_owner = node.owner.clone();
            if !owner.is_empty() && owner != node_owner {
                return error_frame(tag, "permission denied");
            }
            if (!gid.is_empty() && gid != b"glenda") || (!muid.is_empty() && muid != node_owner) {
                return error_frame(tag, "permission denied");
            }
            if mode != u32::MAX {
                let want_dir = mode & DMDIR != 0;
                if want_dir != node_dir {
                    return error_frame(tag, "mock: cannot change file type");
                }
                if mode & !(DMDIR | 0o7777) != 0 {
                    return error_frame(tag, "mock: unsupported mode");
                }
            }
            if node_dir && length != u64::MAX {
                return error_frame(tag, "mock: cannot truncate a directory");
            }
            if is_root && !name.is_empty() {
                return error_frame(tag, "mock: cannot rename root");
            }
            if !name.is_empty()
                && (name.contains(&b'/') || name.contains(&0) || name == b"." || name == b"..")
            {
                return error_frame(tag, "mock: bad wstat name");
            }
            if !name.is_empty() && name != path.last().map(|v| v.as_slice()).unwrap_or(b"") {
                let mut new_path = path[..path.len() - 1].to_vec();
                new_path.push(name.clone());
                if state.nodes.contains_key(&new_path) {
                    return error_frame(tag, "mock: file exists");
                }
                state.rename_tree(&path, &new_path);
            }
            let new_path = if is_root || name.is_empty() {
                path.clone()
            } else {
                let mut p = path[..path.len() - 1].to_vec();
                p.push(name);
                p
            };
            let Some(node) = state.node_mut(&new_path) else {
                return error_frame(tag, "mock: no such file");
            };
            if mode != u32::MAX {
                let lower =
                    if node_mode & DMDIR != 0 { DMDIR | (mode & 0o7777) } else { mode & 0o7777 };
                node.mode = lower;
            }
            if length != u64::MAX {
                if length > 64 * 1024 * 1024 {
                    return error_frame(tag, "mock: length too large");
                }
                node.data.resize(length as usize, 0);
                node.qid.vers = node.qid.vers.wrapping_add(1);
            }
            state.wstats += 1;
            state.mutations += 1;
            msg_frame(wire::RWSTAT, tag, &Msg::Rwstat)
        }
        Msg::Tremove { fid } => {
            let Some(fid_state) = state.fids.remove(&fid) else {
                return error_frame(tag, "bad fid");
            };
            let path = fid_state.path;
            if path.is_empty() {
                return error_frame(tag, "mock: cannot remove root");
            }
            let Some(node) = state.node(&path) else {
                return error_frame(tag, "mock: no such file");
            };
            if node.dir
                && state
                    .nodes
                    .keys()
                    .any(|k| k.len() > path.len() && k.starts_with(path.as_slice()))
            {
                return error_frame(tag, "directory not empty");
            }
            state.remove_tree(&path);
            state.removes += 1;
            state.mutations += 1;
            msg_frame(wire::RREMOVE, tag, &Msg::Rremove)
        }
        Msg::Tclunk { fid } => {
            let Some(fid_state) = state.fids.remove(&fid) else {
                return error_frame(tag, "mock: bad fid");
            };
            if fid_state.remove_on_close && !fid_state.path.is_empty() {
                let path = fid_state.path;
                let removable = state.node(&path).is_some_and(|node| {
                    !node.dir
                        || !state
                            .nodes
                            .keys()
                            .any(|k| k.len() > path.len() && k.starts_with(path.as_slice()))
                });
                if removable {
                    state.remove_tree(&path);
                    state.orclose_removes += 1;
                    state.mutations += 1;
                }
            }
            msg_frame(wire::RCLUNK, tag, &Msg::Rclunk)
        }
        Msg::Tsync { .. } => {
            state.syncs += 1;
            msg_frame(wire::RSYNC, tag, &Msg::Rsync)
        }
        Msg::Tflush { .. } => msg_frame(wire::RFLUSH, tag, &Msg::Rflush),
        _ => error_frame(tag, "mock: unsupported request"),
    }
}

impl MntIo for MockIo {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        let reply = {
            let mut state = self.0.state.lock().unwrap_or_else(|p| p.into_inner());
            mock_process(&mut state, buf)
        };
        self.0.out.lock().unwrap_or_else(|p| p.into_inner()).extend(reply);
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, buf: &mut [u8]) -> port::Result<u64> {
        let mut out = self.0.out.lock().unwrap_or_else(|p| p.into_inner());
        if out.is_empty() {
            return Err("mock 9p: no reply");
        }
        let n = out.len().min(buf.len());
        for slot in buf.iter_mut().take(n) {
            *slot = out.pop_front().unwrap();
        }
        Ok(n as u64)
    }
}

struct MockBackend {
    shared: Arc<MockShared>,
}

impl MockBackend {
    fn with_state(state: MockState) -> MockBackend {
        MockBackend {
            shared: Arc::new(MockShared {
                state: Mutex::new(state),
                out: Mutex::new(VecDeque::new()),
            }),
        }
    }

    fn new() -> MockBackend {
        MockBackend::with_state(MockState::new())
    }

    fn with_root_qid(path: u64) -> MockBackend {
        let mut state = MockState::new();
        state.node_mut(&[]).unwrap().qid.path = path;
        MockBackend::with_state(state)
    }

    fn mnt(&self) -> Arc<Mnt> {
        Arc::new(
            Mnt::negotiate(
                Box::new(MockIo(Arc::clone(&self.shared))),
                Box::new(MockIo(Arc::clone(&self.shared))),
                8192,
            )
            .expect("mock mnt negotiate"),
        )
    }

    fn attach(&self) -> Chan {
        let mnt = self.mnt();
        let mut root = devmnt::attach(&mnt, b"").expect("mock attach");
        root.dev = port::dat::DEV_SD;
        root.path = b"#S/test-export".to_vec();
        root
    }

    fn state(&self) -> MutexGuard<'_, MockState> {
        self.shared.state.lock().unwrap_or_else(|p| p.into_inner())
    }
}

// ---------------------------------------------------------------------------
// RBAC policy + recording VFS + ExportSession helpers
// ---------------------------------------------------------------------------

fn build_policy(seq: u64, user_uid: u64, scopes: &[(&str, PermMask)]) -> RbacPolicyHandle {
    build_policy_domain(seq, user_uid, [0u8; 16], scopes)
}

fn build_policy_domain(
    seq: u64,
    user_uid: u64,
    domain_hash: [u8; 16],
    scopes: &[(&str, PermMask)],
) -> RbacPolicyHandle {
    let mut list = scopes.to_vec();
    if let Some(pos) = list.iter().position(|(p, _)| *p == "/") {
        if pos != 0 {
            let root = list.remove(pos);
            list.insert(0, root);
        }
    } else {
        list.insert(0, ("/", PermMask::WALK));
    }
    let paths: Vec<&str> = list.iter().map(|(p, _)| *p).collect();
    let mut scope_records = Vec::new();
    for (i, (path, _)) in list.iter().enumerate() {
        let parent_scope_id = if i == 0 {
            0
        } else {
            let parent_path = match path.rfind('/') {
                Some(0) | None => "/",
                Some(pos) => &path[..pos],
            };
            paths.iter().position(|p| *p == parent_path).map(|idx| idx as u16).unwrap_or(0)
        };
        scope_records.push(ScopeRecord {
            scope_id: i as u16,
            parent_scope_id,
            canon_path: (*path).to_string(),
            path_hash64: scope_path_hash64(&domain_hash, path),
            scope_mode: if i == 0 { ScopeMode::PosixGroupSet } else { ScopeMode::ExplicitAcl },
            stateless_epoch: 1,
            flags: 0,
        });
    }
    let rules: Vec<ScopeRuleEntry> = list
        .iter()
        .enumerate()
        .map(|(i, (_, allow))| ScopeRuleEntry {
            scope_id: i as u16,
            role_id: 1,
            allow: *allow,
            guard_deny: PermMask::EMPTY,
        })
        .collect();
    let principals = vec![PrincipalRecord {
        provider_slot: 0,
        flags: 1,
        uid: uid(user_uid),
        mapped_uid: uid(user_uid),
        projected_groups: IdSet64::new(),
        active_roles: vec![1],
        overrides: Vec::new(),
    }];
    let providers = vec![ProviderRecord {
        provider_slot: 0,
        enabled: true,
        crl_fail_closed: true,
        provider_domain_hash: domain_hash,
        group_ceiling: IdSet64::new(),
        allowed_perm_ceiling: PermMask::ALL_V1,
        default_roles: Vec::new(),
        max_crl_staleness_sec: 0,
    }];
    let quota = QuotaPolicy::default();
    let decoded = DecodedPolicy {
        header: DecodedRbacHeader {
            issuer_kid: 1,
            flags: 0,
            policy_seq: seq,
            issued_epoch: 1,
            min_valid_epoch: 0,
            anon_perm_ceiling: PermMask::WALK.union(PermMask::READ),
            anon_flags: 0,
            anon_role_id: None,
            domain_hash,
            provider_count: 1,
            claim_count: 0,
            scope_count: scope_records.len() as u32,
            rule_count: rules.len() as u32,
            principal_count: 1,
            projection_count: 0,
            quota_profile_count: quota.profiles.len() as u32,
            quota_binding_count: quota.bindings.len() as u32,
            arena_byte_len: 0,
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            body_blake3: [0u8; 32],
            ed25519_sig: [0u8; 64],
        },
        providers,
        claims: Vec::new(),
        scopes: scope_records,
        scope_role_rules: rules,
        principals,
        projections: Vec::new(),
        quota,
        directory: DirectoryLabels {
            sequence: 1,
            digest: [0u8; 32],
            user_labels: Vec::new(),
            group_labels: Vec::new(),
            block_len: 56,
        },
    };
    Arc::new(Lock::new("export-parity-policy", decoded))
}

fn policy_identity(value: u64, seq: u64) -> VerifiedIdentity {
    VerifiedIdentity::domain_member(0, uid(value), uid(value), seq)
}

fn replace_policy(policy: &RbacPolicyHandle, seq: u64, user_uid: u64, scopes: &[(&str, PermMask)]) {
    let fresh = build_policy(seq, user_uid, scopes);
    let node = LockNode::new();
    let decoded = fresh.lock(&node).clone();
    *policy.lock(&node) = decoded;
}

struct RecordingVfs<V> {
    inner: V,
    creates: usize,
    opens: usize,
    reads: usize,
    writes: usize,
    stats: usize,
    wstats: usize,
    removes: usize,
    syncs: usize,
    last_create: Option<(u32, Vec<u8>, u32, u8, OpenFormat)>,
    last_wstat: Option<(u32, Vec<u8>)>,
    force_class: Option<VolatilityClass>,
    patch_max_wstat_len: bool,
}

fn normalize_wstat_len(stat: &[u8], current_len: u64) -> Vec<u8> {
    let mut out = stat.to_vec();
    if out.len() >= 41 && u64::from_le_bytes(out[33..41].try_into().unwrap()) == u64::MAX {
        out[33..41].copy_from_slice(&current_len.to_le_bytes());
    }
    out
}

impl<V: ExportVfs> RecordingVfs<V> {
    fn inner_mut(&mut self) -> &mut V {
        &mut self.inner
    }

    fn new(inner: V) -> RecordingVfs<V> {
        RecordingVfs {
            inner,
            creates: 0,
            opens: 0,
            reads: 0,
            writes: 0,
            stats: 0,
            wstats: 0,
            removes: 0,
            syncs: 0,
            last_create: None,
            last_wstat: None,
            force_class: None,
            patch_max_wstat_len: false,
        }
    }
}

impl<V: ExportVfs> ExportVfs for RecordingVfs<V> {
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
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        self.opens += 1;
        self.inner.open(qid, mode, format)
    }
    fn read(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.reads += 1;
        self.inner.read(qid, offset, count)
    }
    fn read_with_format(
        &mut self,
        qid: &Qid,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.reads += 1;
        self.inner.read_with_format(qid, offset, count, format)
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
    fn stat(&self, qid: &Qid) -> core::result::Result<Vec<u8>, &'static str> {
        let _ = self.stats;
        self.inner.stat(qid)
    }
    fn wstat(&mut self, qid: &Qid, stat: &[u8]) -> core::result::Result<(), &'static str> {
        self.wstats += 1;
        let patched = if self.patch_max_wstat_len
            && stat.len() >= 41
            && u64::from_le_bytes(stat[33..41].try_into().unwrap()) == u64::MAX
        {
            let current = self
                .inner
                .stat(qid)
                .ok()
                .filter(|s| s.len() >= 41)
                .map(|s| u64::from_le_bytes(s[33..41].try_into().unwrap()))
                .unwrap_or(0);
            normalize_wstat_len(stat, current)
        } else {
            stat.to_vec()
        };
        self.inner.wstat(qid, &patched)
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
        self.removes += 1;
        self.inner.remove(qid)
    }
    fn clunk(&mut self, qid: &Qid) {
        self.inner.clunk(qid)
    }
    fn volatility(&self, qid: &Qid) -> VolatilityClass {
        self.force_class.unwrap_or_else(|| self.inner.volatility(qid))
    }
    fn page_manifest_capability(&self) -> Option<&dyn PageManifestCapability> {
        self.inner.page_manifest_capability()
    }
    fn sync(&mut self, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.syncs += 1;
        self.inner.sync(qid)
    }
    fn on_lease_fence(&mut self, qid: &Qid, fence: LeaseFence) {
        self.inner.on_lease_fence(qid, fence)
    }
    fn sync_fenced(
        &mut self,
        qid: &Qid,
        lease_generation: u64,
    ) -> core::result::Result<(), &'static str> {
        self.syncs += 1;
        self.inner.sync_fenced(qid, lease_generation)
    }
    fn attach_fid(&mut self, fid: u32, aname: &[u8]) -> core::result::Result<Qid, &'static str> {
        self.inner.attach_fid(fid, aname)
    }
    fn walk_fid(
        &mut self,
        fid: u32,
        from: &Qid,
        newfid: u32,
        name: &[u8],
    ) -> core::result::Result<Qid, &'static str> {
        self.inner.walk_fid(fid, from, newfid, name)
    }
    fn clone_fid(
        &mut self,
        from_fid: u32,
        newfid: u32,
        qid: &Qid,
    ) -> core::result::Result<Qid, &'static str> {
        self.inner.clone_fid(from_fid, newfid, qid)
    }
    fn open_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<(), &'static str> {
        self.opens += 1;
        self.inner.open_fid(fid, qid, mode, format)
    }
    fn read_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        offset: u64,
        count: u32,
        format: OpenFormat,
    ) -> core::result::Result<Vec<u8>, &'static str> {
        self.reads += 1;
        self.inner.read_fid(fid, qid, offset, count, format)
    }
    fn write_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        offset: u64,
        data: &[u8],
    ) -> core::result::Result<u32, &'static str> {
        self.writes += 1;
        self.inner.write_fid(fid, qid, offset, data)
    }
    fn stat_fid(&self, fid: u32, qid: &Qid) -> core::result::Result<Vec<u8>, &'static str> {
        self.inner.stat_fid(fid, qid)
    }
    fn wstat_fid(
        &mut self,
        fid: u32,
        qid: &Qid,
        stat: &[u8],
    ) -> core::result::Result<(), &'static str> {
        self.wstats += 1;
        let patched = if self.patch_max_wstat_len
            && stat.len() >= 41
            && u64::from_le_bytes(stat[33..41].try_into().unwrap()) == u64::MAX
        {
            let current = self
                .inner
                .stat_fid(fid, qid)
                .ok()
                .filter(|s| s.len() >= 41)
                .map(|s| u64::from_le_bytes(s[33..41].try_into().unwrap()))
                .unwrap_or(0);
            normalize_wstat_len(stat, current)
        } else {
            stat.to_vec()
        };
        self.last_wstat = Some((fid, patched.clone()));
        self.inner.wstat_fid(fid, qid, &patched)
    }
    fn create_fid(
        &mut self,
        fid: u32,
        from: &Qid,
        name: &[u8],
        perm: u32,
        mode: u8,
        format: OpenFormat,
    ) -> core::result::Result<Qid, &'static str> {
        self.creates += 1;
        self.last_create = Some((fid, name.to_vec(), perm, mode, format));
        self.inner.create_fid(fid, from, name, perm, mode, format)
    }
    fn rollback_create_fid(
        &mut self,
        fid: u32,
        parent: &Qid,
        name: &[u8],
        qid: &Qid,
    ) -> core::result::Result<(), &'static str> {
        self.inner.rollback_create_fid(fid, parent, name, qid)
    }
    fn remove_fid(&mut self, fid: u32, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.removes += 1;
        self.inner.remove_fid(fid, qid)
    }
    fn clunk_fid(&mut self, fid: u32, qid: &Qid) {
        self.inner.clunk_fid(fid, qid)
    }
    fn discard_fid(&mut self, fid: u32, qid: &Qid) {
        self.inner.discard_fid(fid, qid)
    }
    fn volatility_fid(&self, fid: u32, qid: &Qid) -> VolatilityClass {
        self.force_class.unwrap_or_else(|| self.inner.volatility_fid(fid, qid))
    }
    fn sync_fid(&mut self, fid: u32, qid: &Qid) -> core::result::Result<(), &'static str> {
        self.syncs += 1;
        self.inner.sync_fid(fid, qid)
    }
    fn sync_fid_fenced(
        &mut self,
        fid: u32,
        qid: &Qid,
        lease_generation: u64,
    ) -> core::result::Result<(), &'static str> {
        self.syncs += 1;
        self.inner.sync_fid_fenced(fid, qid, lease_generation)
    }
    fn object_identity(&self, fid: u32, qid: &Qid) -> ExportObjectId {
        self.inner.object_identity(fid, qid)
    }
    fn on_lease_fence_fid(&mut self, fid: u32, qid: &Qid, fence: LeaseFence) {
        self.inner.on_lease_fence_fid(fid, qid, fence)
    }
    fn reserve_create(
        &mut self,
        parent_fid: u32,
        parent: &Qid,
        name: &[u8],
    ) -> core::result::Result<(), &'static str> {
        self.inner.reserve_create(parent_fid, parent, name)
    }
    fn release_create_reservation(&mut self, parent_fid: u32, parent: &Qid, name: &[u8]) {
        self.inner.release_create_reservation(parent_fid, parent, name)
    }
    fn reserve_open(
        &mut self,
        fid: u32,
        qid: &Qid,
        write: bool,
    ) -> core::result::Result<(), &'static str> {
        self.inner.reserve_open(fid, qid, write)
    }
    fn release_open_reservation(&mut self, fid: u32, qid: &Qid) {
        self.inner.release_open_reservation(fid, qid)
    }
}

struct FakeLease {
    reads: AtomicUsize,
    writes: AtomicUsize,
    next: AtomicUsize,
    fail_write: AtomicBool,
    fail_read: AtomicBool,
    fenced: AtomicBool,
    acquired: Mutex<Vec<(u64, u32)>>,
    released: Mutex<Vec<(u64, u32)>>,
}

impl FakeLease {
    fn new() -> FakeLease {
        FakeLease {
            reads: AtomicUsize::new(0),
            writes: AtomicUsize::new(0),
            next: AtomicUsize::new(10),
            fail_write: AtomicBool::new(false),
            fail_read: AtomicBool::new(false),
            fenced: AtomicBool::new(false),
            acquired: Mutex::new(Vec::new()),
            released: Mutex::new(Vec::new()),
        }
    }

    fn next_generation(&self) -> u64 {
        let current = self.next.fetch_add(1, Ordering::SeqCst);
        current as u64
    }
}

impl LeaseBroker for FakeLease {
    fn acquire_read(&self, qid: u64, client_id: u32, _now_ms: u64) -> Result<u64, LeaseError> {
        self.reads.fetch_add(1, Ordering::SeqCst);
        if self.fail_read.load(Ordering::SeqCst) {
            return Err(LeaseError::Conflict);
        }
        self.acquired.lock().unwrap_or_else(|p| p.into_inner()).push((qid, client_id));
        Ok(self.next_generation())
    }
    fn request_read(
        &self,
        qid: u64,
        client_id: u32,
        now_ms: u64,
    ) -> Result<LeaseReadGrant, LeaseError> {
        Ok(LeaseReadGrant { lease_gen: self.acquire_read(qid, client_id, now_ms)?, wait: None })
    }
    fn request_write(
        &self,
        qid: u64,
        writer: u32,
        _now_ms: u64,
    ) -> Result<Option<LeaseWait>, LeaseError> {
        self.writes.fetch_add(1, Ordering::SeqCst);
        if self.fail_write.load(Ordering::SeqCst) {
            return Err(LeaseError::Conflict);
        }
        self.acquired.lock().unwrap_or_else(|p| p.into_inner()).push((qid, writer));
        Ok(None)
    }
    fn wait(&self, wait: &LeaseWait, _now: &dyn Fn() -> u64) -> Result<u64, LeaseError> {
        Ok(wait.lease_gen)
    }
    fn on_revoke_ack(&self, _qid: u64, _client_id: u32) -> Result<bool, LeaseError> {
        Ok(true)
    }
    fn release(&self, qid: u64, client_id: u32) -> Result<(), LeaseError> {
        self.released.lock().unwrap_or_else(|p| p.into_inner()).push((qid, client_id));
        Ok(())
    }
    fn is_client_fenced(&self, client_id: u32) -> bool {
        let _ = client_id;
        self.fenced.load(Ordering::SeqCst)
    }
    fn register(&self, _client_id: u32, _control: Arc<dyn LeaseControl>) {}
    fn deregister(&self, _client_id: u32) {}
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
            version: port::chan::VERSION_AEAD.to_vec(),
            feature_mask: Some(offer),
        }),
    );
    client.absorb(&tversion);
    let (rversion, _, decision) =
        server.on_plain_frame(&tversion, &mut factotum).expect("server Tversion");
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

fn new_session() -> (ExportSession, Session) {
    feature_exchange(ServerFeaturePolicy { supported: 0 }, 0, 8192)
}

fn new_feature_session(offer: FeatureMask) -> (ExportSession, Session) {
    feature_exchange(ServerFeaturePolicy { supported: offer }, offer, 8192)
}

#[derive(Debug)]
struct ReplyInfo {
    typ: u8,
    handle: [u8; 8],
    msg: Msg,
}

#[allow(clippy::too_many_arguments)]
fn rpc(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    typ: u8,
    tag: u16,
    handle: [u8; 8],
    exts: &Exts,
    message: &Msg,
    now: u64,
) -> ReplyInfo {
    let lane = match typ {
        wire::TSYNC | wire::TCOMPOUND | wire::TACK | wire::RACK => MeshLane::Metadata,
        wire::TSTREAM => MeshLane::BulkPage,
        _ => MeshLane::Control,
    };
    let mut packet =
        client.seal_lane(lane, typ, tag, handle, exts, &body(message), now).expect("client seals");
    let mut factotum = MockFactotum;
    let replies =
        server.handle_packet(&mut packet, vfs, now, &mut factotum).expect("server handles");
    let mut reply = replies.into_iter().next().expect("server replies");
    let reply_typ = reply.get(4).copied();
    let reply_lane = if matches!(reply_typ, Some(wire::RSYNC | wire::RCOMPOUND)) {
        MeshLane::Metadata
    } else if reply_typ == Some(wire::RSTREAM)
        || (lane == MeshLane::BulkPage && reply_typ == Some(wire::RERROR))
    {
        MeshLane::BulkPage
    } else {
        MeshLane::Control
    };
    let verified = client
        .open_lane(reply_lane, Unverified::new(&mut reply, 8192).expect("reply frames"), now, true)
        .expect("client opens reply");
    let rtyp = verified.header().typ;
    let rhandle = verified.header().fid_handle;
    if verified.header().ext_mask != 0 {
        tlv::parse(verified.header().ext_mask, verified.tlvs()).expect("reply TLVs parse");
    }
    let rmsg = msg::decode_body(rtyp, verified.body()).expect("reply decodes");
    ReplyInfo { typ: rtyp, handle: rhandle, msg: rmsg }
}

#[allow(clippy::too_many_arguments)]
fn stream_rpc(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    tag: u16,
    handle: [u8; 8],
    stream_id: u32,
    flags: u16,
    offset: u64,
    count: u32,
    data: Vec<u8>,
    now: u64,
) -> ReplyInfo {
    rpc(
        client,
        server,
        vfs,
        wire::TSTREAM,
        tag,
        handle,
        &Exts::default(),
        &Msg::Tstream { fid_handle: handle, stream_id, flags, offset, count, data },
        now,
    )
}

fn attach_vfs(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    uname: &[u8],
    exts: &Exts,
    now: u64,
) -> (Qid, [u8; 8]) {
    let reply = rpc(
        client,
        server,
        vfs,
        wire::TATTACH,
        1,
        [0u8; 8],
        exts,
        &Msg::Tattach { fid: 1, afid: 0, uname: uname.to_vec(), aname: Vec::new() },
        now,
    );
    match reply.msg {
        Msg::Rattach { qid } => (qid, reply.handle),
        other => panic!("attach failed: {other:?}"),
    }
}

fn walk_vfs(
    client: &mut Session,
    server: &mut ExportSession,
    vfs: &mut dyn ExportVfs,
    tag: u16,
    fid: u32,
    handle: [u8; 8],
    newfid: u32,
    names: &[&[u8]],
    now: u64,
) -> ReplyInfo {
    rpc(
        client,
        server,
        vfs,
        wire::TWALK,
        tag,
        handle,
        &Exts::default(),
        &Msg::Twalk { fid, newfid, wname: names.iter().map(|n| n.to_vec()).collect() },
        now,
    )
}

fn perf_err(reply: &ReplyInfo) -> Vec<u8> {
    match &reply.msg {
        Msg::Rerror { ename } => ename.clone(),
        other => panic!("expected Rerror, got {other:?}"),
    }
}

fn assert_error(reply: &ReplyInfo, want: &[u8]) {
    assert_eq!(perf_err(reply), want);
}

// ---------------------------------------------------------------------------
// Control grammar and root validation
// ---------------------------------------------------------------------------

const EXPORT_PREFIX: &str = "export 564 profile /mnt/factotum/rpc alice 1001 7 \
    /var/lib/mesh/pub /var/lib/mesh/receipt /var/lib/mesh/witness";

fn parse_extra(extra: &str) -> port::Result<ExportConfig> {
    parse_export_control(&format!("{EXPORT_PREFIX} {extra}"))
}

fn ns_count_pgrp() -> Option<Arc<Lock<Pgrp>>> {
    NS_CAPTURE_CALLS.fetch_add(1, Ordering::SeqCst);
    None
}

fn ns_count_chan() -> Option<Chan> {
    NS_CAPTURE_CALLS.fetch_add(1, Ordering::SeqCst);
    None
}

#[test]
fn export_control_requires_explicit_root_and_ordered_options() {
    let _serial = serial();
    let config = parse_extra("root=/").expect("root=/");
    assert_eq!(config.port, 564);
    assert_eq!(config.profile, "profile");
    assert_eq!(config.rpc_path, "/mnt/factotum/rpc");
    assert_eq!(config.user, "alice");
    assert_eq!(config.uid, uid(1001));
    assert_eq!(config.epoch_floor, 7);
    assert_eq!(config.root, "/");
    assert_eq!(config.mode, ExportMode::ReadOnly);
    assert_eq!(config.telemetry, TelemetryMode::None);
    assert!(!config.mode.is_writable());
    assert!(!config.telemetry.is_enabled());
    assert!(config.root_components().is_empty());

    let nested = parse_extra("root=/srv/export/tree mode=rw telemetry=mesh").expect("explicit");
    assert_eq!(nested.root, "/srv/export/tree");
    assert_eq!(nested.mode, ExportMode::ReadWrite);
    assert_eq!(nested.telemetry, TelemetryMode::Mesh);
    assert!(nested.mode.is_writable() && nested.telemetry.is_enabled());
    assert_eq!(nested.root_components(), vec!["srv", "export", "tree"]);

    assert_eq!(parse_extra("root=/srv/export mode=ro").unwrap().mode, ExportMode::ReadOnly);
    let telemetry = parse_extra("root=/srv/export telemetry=mesh").unwrap();
    assert_eq!(telemetry.mode, ExportMode::ReadOnly);
    assert_eq!(telemetry.telemetry, TelemetryMode::Mesh);

    let max = parse_export_control(
        "export 65535 profile /rpc alice 18446744073709551615 65535 /pub /receipt /witness root=/",
    )
    .expect("max bounds");
    assert_eq!(max.port, u16::MAX);
    assert_eq!(max.uid, uid(u64::MAX));
    assert_eq!(max.epoch_floor, u16::MAX);

    for root in ["/", "/a", "/home/nested/file/nonexistent", "/srv/export/tree", "/a.b/c-d/e_f"] {
        validate_export_root(root).expect(root);
        assert_eq!(parse_extra(&format!("root={root}")).expect(root).root, root);
    }
    for bad in [
        "", "relative", "./a", "../a", "//", "//a", "/a/", "/a//b", "/.", "/..", "/./a", "/../a",
        "/a/.", "/a/..", "/a/./b", "/a/../b", "root=/a", "/a\0b",
    ] {
        assert!(validate_export_root(bad).is_err(), "accepted root {bad:?}");
        assert!(parse_extra(&format!("root={bad}")).is_err(), "accepted control root {bad:?}");
    }
    assert!(parse_extra("root=").is_err());
}

#[test]
fn export_control_rejects_missing_duplicate_misplaced_unknown_extra_and_side_effects() {
    let _serial = serial();
    assert!(parse_export_control(EXPORT_PREFIX).is_err());
    assert!(parse_extra("mode=ro").is_err());
    assert!(parse_extra("telemetry=none").is_err());
    assert!(parse_extra("root=/a root=/b").is_err());
    assert!(parse_extra("root=/a root=/b mode=ro").is_err());

    let misplaced = "export 564 profile /mnt/factotum/rpc alice 1001 7 \
        /pub /receipt /witness mode=ro root=/a";
    assert!(parse_export_control(misplaced).is_err());
    let telemetry_before_mode = "export 564 profile /mnt/factotum/rpc alice 1001 7 \
        /pub /receipt /witness telemetry=mesh mode=rw root=/a";
    assert!(parse_export_control(telemetry_before_mode).is_err());

    for extra in [
        "root=/a mode=ro mode=ro",
        "root=/a mode=ro mode=rw",
        "root=/a telemetry=none telemetry=mesh",
        "root=/a telemetry=mesh telemetry=mesh",
        "root=/a telemetry=mesh mode=rw",
        "root=/a mode=rx",
        "root=/a telemetry=all",
        "root=/a mode=",
        "root=/a telemetry=",
        "root=/a mode=ro extra",
        "root=/a unknown=1",
        "root=/a -v2",
        "root=/a mode=rw telemetry=mesh mode=ro",
    ] {
        assert!(parse_extra(extra).is_err(), "accepted extra {extra:?}");
    }

    for verb in ["export-v2", "mount-v2", "mount"] {
        let line = format!(
            "{verb} 564 profile /mnt/factotum/rpc alice 1001 7 /pub /receipt /witness root=/a"
        );
        assert!(parse_export_control(&line).is_err(), "accepted verb {verb}");
    }
    for bad in [
        "export 0 profile /mnt/factotum/rpc alice 1001 7 /pub /receipt /witness root=/a",
        "export 564 bad!profile /mnt/factotum/rpc alice 1001 7 /pub /receipt /witness root=/a",
        "export 564 profile mnt/factotum/rpc alice 1001 7 /pub /receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc none 1001 7 /pub /receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc root 1001 7 /pub /receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc al/ice 1001 7 /pub /receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc .. 1001 7 /pub /receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc alice 0 7 /pub /receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc alice 18446744073709551616 7 /pub /receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc alice 01001 7 /pub /receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc alice -1 7 /pub /receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc alice 1001 0 /pub /receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc alice 1001 65536 /pub /receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc alice 1001 7 pub /receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc alice 1001 7 /pub receipt /witness root=/a",
        "export 564 profile /mnt/factotum/rpc alice 1001 7 /pub /receipt",
    ] {
        assert!(parse_export_control(bad).is_err(), "accepted {bad:?}");
    }

    port::mesh::set_ns_hooks(port::mesh::MeshNsHooks {
        pgrp: ns_count_pgrp,
        slash: ns_count_chan,
        dot: ns_count_chan,
    });
    NS_CAPTURE_CALLS.store(0, Ordering::SeqCst);
    let mut ctl = port::mesh::ctl_chan();
    for bad in [
        format!("{EXPORT_PREFIX}"),
        format!("{EXPORT_PREFIX} root=/../escape"),
        format!("{EXPORT_PREFIX} mode=ro"),
        "export-v2 564 profile /rpc alice 1001 7 /pub /receipt /witness root=/a".to_string(),
        "mount-v2 564 profile /rpc alice 1001 7 /pub /receipt /witness root=/a".to_string(),
    ] {
        assert!(port::mesh::write(&mut ctl, bad.as_bytes()).is_err(), "accepted {bad:?}");
    }
    assert_eq!(NS_CAPTURE_CALLS.load(Ordering::SeqCst), 0, "rejected control had side effects");
}

#[test]
fn export_root_slash_and_arbitrary_nested_tree_resolve_under_mapped_user() {
    let _serial = serial();
    let slash = devroot_slash();
    let bp = empty_blueprint();

    let cfg_root = export_config("alice", "/", ExportMode::ReadOnly, TelemetryMode::None);
    let mut vfs = reconstruct_chan_vfs(&cfg_root, &bp).expect("root=/");
    assert_eq!(devcons::current_user().unwrap(), b"alice");
    let root = vfs.attach_fid(1, b"").expect("attach root");
    assert_ne!(root.typ & QTDIR, 0);
    let home = vfs.walk_fid(1, &root, 2, b"home").expect("home");
    let nested = vfs.walk_fid(2, &home, 3, b"nested").expect("nested");
    let file = vfs.walk_fid(3, &nested, 4, b"file").expect("file");
    vfs.open_fid(4, &file, OREAD as u8, OpenFormat::Ascii).expect("open file");
    assert_eq!(
        vfs.read_fid(4, &file, 0, 128, OpenFormat::Ascii).expect("read"),
        NESTED_FILE_CONTENT
    );

    let cfg_nested =
        export_config("alice", "/home/nested/dir", ExportMode::ReadWrite, TelemetryMode::None);
    let mut vfs_nested = reconstruct_chan_vfs(&cfg_nested, &bp).expect("nested root");
    assert_eq!(
        vfs_nested.export_root_components(),
        &[b"home".to_vec(), b"nested".to_vec(), b"dir".to_vec()]
    );
    let nroot = vfs_nested.attach_fid(1, b"").expect("attach nested");
    let keep = vfs_nested.walk_fid(1, &nroot, 2, b"keep").expect("keep");
    vfs_nested.open_fid(2, &keep, OREAD as u8, OpenFormat::Ascii).expect("open keep");
    assert_eq!(
        vfs_nested.read_fid(2, &keep, 0, 128, OpenFormat::Ascii).expect("read keep"),
        NESTED_KEEP_CONTENT
    );

    let cfg_home =
        export_config("alice", "/home/nested/file", ExportMode::ReadOnly, TelemetryMode::None);
    assert!(reconstruct_chan_vfs(&cfg_home, &bp).is_err(), "file root refused");
    let cfg_missing =
        export_config("alice", "/home/nested/missing", ExportMode::ReadOnly, TelemetryMode::None);
    assert!(reconstruct_chan_vfs(&cfg_missing, &bp).is_err(), "missing root refused");
    assert!(reconstruct_chan_vfs(&cfg_root, &bp).is_ok(), "root=/ whole root");
    namec::close_chan(&slash);
}

#[test]
fn export_rejects_missing_nonexistent_file_and_escape_roots() {
    let _serial = serial();
    let slash = devroot_slash();
    let bp = empty_blueprint();
    for bad in ["/does/not/exist", "/home/nested/file", "/home/nested/dir/missing", "/../etc"] {
        let cfg = export_config("alice", bad, ExportMode::ReadOnly, TelemetryMode::None);
        assert!(reconstruct_chan_vfs(&cfg, &bp).is_err(), "accepted root {bad}");
    }
    let escaped = ExportConfig {
        root: "/srv/../home".to_string(),
        ..export_config("alice", "/", ExportMode::ReadOnly, TelemetryMode::None)
    };
    assert!(reconstruct_chan_vfs(&escaped, &bp).is_err());
    namec::close_chan(&slash);
}

// ---------------------------------------------------------------------------
// Namespace blueprint reconstruction
// ---------------------------------------------------------------------------

#[test]
fn namespace_blueprint_reconstructs_bind_device_and_union_under_mapped_user() {
    let _serial = serial();
    let slash = devroot_slash();

    let pg = Lock::new("bp-local", Pgrp::new());
    bind_source(&pg, &slash, b"/dev/cons", b"/dev/kmsg", MREPL).expect("local bind");
    let bp = blueprint_from(&pg, b"/", b"/");
    assert!(bp.mounts.iter().any(|m| m.kind == MountRecordKind::LocalBind));
    let cfg = export_config("alice", "/", ExportMode::ReadOnly, TelemetryMode::None);
    let mut vfs = reconstruct_chan_vfs(&cfg, &bp).expect("reconstruct local");
    assert_eq!(devcons::current_user().unwrap(), b"alice");
    let root = vfs.attach_fid(1, b"").expect("attach");
    let dev = vfs.walk_fid(1, &root, 2, b"dev").expect("dev");
    let kmsg = vfs.walk_fid(2, &dev, 3, b"kmsg").expect("kmsg");
    vfs.open_fid(3, &kmsg, OREAD as u8, OpenFormat::Ascii).expect("open kmsg");
    assert_eq!(vfs.read_fid(3, &kmsg, 0, 64, OpenFormat::Ascii).expect("read kmsg"), CONS_CONTENT);
    cleanup_pgrp(&pg);

    for (label, flag, cons_visible) in
        [("mbefore", MBEFORE, true), ("mafter", MAFTER, true), ("mrepl", MREPL, false)]
    {
        let pg = Lock::new("bp-union", Pgrp::new());
        bind_source(&pg, &slash, b"/home", b"/dev", flag | MCREATE).expect("directory union");
        let bp = blueprint_from(&pg, b"/", b"/");
        let mut vfs = reconstruct_chan_vfs(&cfg, &bp).expect("reconstruct local union");
        let r = vfs.attach_fid(1, b"").expect("root");
        let d = vfs.walk_fid(1, &r, 2, b"dev").expect("dev");
        let n = vfs.walk_fid(2, &d, 3, b"nested").expect("{label}: nested visible");
        let f = vfs.walk_fid(3, &n, 4, b"file").expect("nested file");
        vfs.open_fid(4, &f, OREAD as u8, OpenFormat::Ascii).expect("open nested file");
        assert_eq!(
            vfs.read_fid(4, &f, 0, 64, OpenFormat::Ascii).expect("read nested file"),
            NESTED_FILE_CONTENT,
            "{label}: union member visible"
        );
        if cons_visible {
            let cons = vfs.walk_fid(2, &d, 5, b"cons").expect("cons");
            vfs.open_fid(5, &cons, OREAD as u8, OpenFormat::Ascii).expect("open cons");
            assert_eq!(
                vfs.read_fid(5, &cons, 0, 64, OpenFormat::Ascii).expect("read cons"),
                CONS_CONTENT,
                "{label}: underlying cons visible"
            );
        } else {
            assert!(vfs.walk_fid(2, &d, 5, b"cons").is_err(), "{label}: MREPL hides underlying");
        }
        let rw = export_config("alice", "/dev", ExportMode::ReadWrite, TelemetryMode::None);
        let mut rw_vfs = reconstruct_chan_vfs(&rw, &bp).expect("rw local union");
        let rr = rw_vfs.attach_fid(1, b"").expect("srv root");
        assert!(rw_vfs
            .create_fid(1, &rr, b"forbidden-create", 0o600, OWRITE as u8, OpenFormat::Ascii)
            .is_err());
        let r2 = rw_vfs.attach_fid(2, b"").expect("srv root 2");
        assert!(rw_vfs.walk_fid(2, &r2, 3, b"forbidden-create").is_err());
        cleanup_pgrp(&pg);
    }
    namec::close_chan(&slash);
}

#[test]
fn union_mcreate_and_union_traversal_order() {
    let _serial = serial();
    let slash = devroot_slash();
    let cfg = export_config("alice", "/", ExportMode::ReadOnly, TelemetryMode::None);
    for (flag, cons_visible) in [(MBEFORE, true), (MAFTER, true), (MREPL, false)] {
        let pg = Lock::new("union-order-test", Pgrp::new());
        bind_source(&pg, &slash, b"/home", b"/dev", flag).expect("bind /home /dev");
        let bp = blueprint_from(&pg, b"/", b"/");
        let mut vfs = reconstruct_chan_vfs(&cfg, &bp).expect("union vfs");
        let root = vfs.attach_fid(1, b"").expect("root");
        let dev = vfs.walk_fid(1, &root, 2, b"dev").expect("dev");
        let nested = vfs.walk_fid(2, &dev, 3, b"nested").expect("union head visible");
        assert_ne!(nested.typ & QTDIR, 0);
        assert_eq!(
            vfs.walk_fid(2, &dev, 4, b"cons").is_ok(),
            cons_visible,
            "union underlying visibility flag {flag}"
        );
        cleanup_pgrp(&pg);
    }
    let pg = Lock::new("union-mcreate-test", Pgrp::new());
    bind_source(&pg, &slash, b"/home", b"/dev", MBEFORE | MCREATE).expect("bind union mcreate");
    let bp = blueprint_from(&pg, b"/", b"/");
    let rw = export_config("alice", "/dev", ExportMode::ReadWrite, TelemetryMode::None);
    let mut vfs = reconstruct_chan_vfs(&rw, &bp).expect("union mcreate vfs");
    let root = vfs.attach_fid(1, b"").expect("srv root");
    assert!(vfs
        .create_fid(1, &root, b"union-mcreate-svc", 0o600, OWRITE as u8, OpenFormat::Ascii)
        .is_err());
    let root2 = vfs.attach_fid(3, b"").expect("root2");
    assert!(vfs.walk_fid(3, &root2, 4, b"union-mcreate-svc").is_err());
    cleanup_pgrp(&pg);
    namec::close_chan(&slash);
}

#[test]
fn namespace_blueprint_isolated_from_live_bind_unmount() {
    let _serial = serial();
    let slash = devroot_slash();
    let pg = Lock::new("bp-live", Pgrp::new());
    bind_source(&pg, &slash, b"/dev/cons", b"/dev/kmsg", MREPL).expect("local bind");
    let bp1 = blueprint_from(&pg, b"/", b"/");

    let target =
        namec::namec(b"/dev", &slash, &slash, &pg, NamecMode::MountTarget).expect("target");
    bind_source(&pg, &slash, b"/home", b"/dev", MBEFORE).expect("live bind");
    let bp2 = blueprint_from(&pg, b"/", b"/");
    let evicted = {
        let node = LockNode::new();
        let mut guard = pg.lock(&node);
        guard.unmount(&target, None, None).expect("live unmount")
    };
    for c in evicted {
        namec::close_chan(&c);
    }
    namec::close_chan(&target);

    let cfg = export_config("alice", "/", ExportMode::ReadOnly, TelemetryMode::None);
    let mut snap1 = reconstruct_chan_vfs(&cfg, &bp1).expect("reconstruct snapshot 1");
    let r = snap1.attach_fid(1, b"").expect("root");
    let d = snap1.walk_fid(1, &r, 2, b"dev").expect("dev");
    let k = snap1.walk_fid(2, &d, 3, b"kmsg").expect("kmsg");
    snap1.open_fid(3, &k, OREAD as u8, OpenFormat::Ascii).expect("open kmsg");
    assert_eq!(snap1.read_fid(3, &k, 0, 64, OpenFormat::Ascii).expect("read"), CONS_CONTENT);
    assert!(snap1.walk_fid(2, &d, 4, b"nested").is_err(), "live bind did not expand snapshot");

    let mut snap2 = reconstruct_chan_vfs(&cfg, &bp2).expect("reconstruct snapshot 2");
    let r2 = snap2.attach_fid(1, b"").expect("root");
    let d2 = snap2.walk_fid(1, &r2, 2, b"dev").expect("dev");
    let n2 = snap2.walk_fid(2, &d2, 3, b"nested").expect("live-bound nested dir visible");
    let f2 = snap2.walk_fid(3, &n2, 4, b"file").expect("nested file");
    snap2.open_fid(4, &f2, OREAD as u8, OpenFormat::Ascii).expect("open nested file");
    assert_eq!(
        snap2.read_fid(4, &f2, 0, 64, OpenFormat::Ascii).expect("read"),
        NESTED_FILE_CONTENT
    );
    cleanup_pgrp(&pg);
    namec::close_chan(&slash);
}

#[test]
fn namespace_blueprint_rejects_unproven_devmnt_and_never_reuses_fids() {
    let _serial = serial();
    let slash = devroot_slash();
    let m = |id, point: &[u8], flags, kind, spec: &[u8]| NamespaceMount {
        mount_id: id,
        mount_point: point.to_vec(),
        flags,
        kind,
        spec: spec.to_vec(),
        aname: Vec::new(),
    };
    let remote = NamespaceBlueprint {
        slash: b"/".to_vec(),
        dot: b"/".to_vec(),
        mounts: vec![m(1, b"/srv", MREPL as u16, MountRecordKind::Remote9p, b"#I/tcp/0/data")],
    };
    assert_eq!(validate_blueprint(&remote).err(), Some("mesh: unproven devmnt mount"));
    assert!(
        reconstruct_chan_vfs(
            &export_config("alice", "/srv", ExportMode::ReadOnly, TelemetryMode::None),
            &remote
        )
        .is_err()
    );
    let unposted = NamespaceBlueprint {
        slash: b"/".to_vec(),
        dot: b"/".to_vec(),
        mounts: vec![m(1, b"/mnt", MREPL as u16, MountRecordKind::Remote9p, b"/srv/x")],
    };
    validate_blueprint(&unposted).expect("service path syntax");
    assert!(
        reconstruct_chan_vfs(
            &export_config("alice", "/mnt", ExportMode::ReadOnly, TelemetryMode::None),
            &unposted
        )
        .is_err(),
        "an unposted service cannot be reattached"
    );
    let user_before = devcons::current_user().expect("mapped user");
    for spec in [
        &b"#e"[..],
        b"#s",
        b"#c",
        b"#p",
        b"#|",
        b"#I",
        b"#m",
        b"#M",
        b"#d",
        b"#r",
        b"#D",
        b"#l",
        b"#G",
        b"#i",
        b"#A",
        b"#P",
        b"#V",
        b"#F",
        b"#X",
        b"#x",
        b"#z",
        b"#S/",
        b"#S//x",
        b"#S/../x",
        b"#S/./x",
        b"#SsdF0",
        b"#S/a//b",
        b"relative",
    ] {
        for flag in [MREPL, MBEFORE, MAFTER] {
            let direct = NamespaceBlueprint {
                slash: b"/".to_vec(),
                dot: b"/".to_vec(),
                mounts: vec![m(1, b"/dev", flag as u16, MountRecordKind::DevAttach, spec)],
            };
            assert_eq!(
                validate_blueprint(&direct).err(),
                Some("mesh: certified export refused"),
                "accepted device {spec:?} flag {flag}"
            );
            for mode in [ExportMode::ReadOnly, ExportMode::ReadWrite] {
                assert!(
                    reconstruct_chan_vfs(
                        &export_config("mallory", "/dev", mode, TelemetryMode::None),
                        &direct
                    )
                    .is_err(),
                    "reconstructed {spec:?} mode {mode:?}"
                );
            }
        }
        let indirect = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: vec![
                m(1, b"/srv", MREPL as u16, MountRecordKind::DevAttach, spec),
                m(2, b"/dev", MREPL as u16, MountRecordKind::LocalBind, b"/srv/child"),
            ],
        };
        assert!(validate_blueprint(&indirect).is_err(), "indirect accepted {spec:?}");
        let local_spec = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: vec![m(1, b"/dev", MREPL as u16, MountRecordKind::LocalBind, spec)],
        };
        assert!(validate_blueprint(&local_spec).is_err(), "local bind accepted {spec:?}");
    }
    assert_eq!(
        devcons::current_user().expect("mapped user"),
        user_before,
        "rejected blueprints must not enter mapped user"
    );
    for spec in [&b"#S"[..], b"#S/sdF0", b"#S/sdF0/data"] {
        let bp = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: vec![m(1, b"/dev", MREPL as u16, MountRecordKind::DevAttach, spec)],
        };
        validate_blueprint(&bp).expect("valid #S storage provenance");
    }

    let backend = MockBackend::new();
    let mnt = backend.mnt();
    let mounted = devmnt::attach(&mnt, b"").expect("mock attach");
    let pg = Lock::new("bp-remote", Pgrp::new());
    let target =
        namec::namec(b"/mnt", &slash, &slash, &pg, NamecMode::MountTarget).expect("target");
    {
        let node = LockNode::new();
        let mut guard = pg.lock(&node);
        guard.bind(mounted, &target, MREPL).expect("bind mock devmnt");
    }
    namec::close_chan(&target);
    let bp = blueprint_from(&pg, b"/", b"/");
    assert_eq!(bp.mounts.first().map(|m| m.kind), Some(MountRecordKind::Remote9p));
    assert!(validate_blueprint(&bp).is_err());
    assert!(
        reconstruct_chan_vfs(
            &export_config("alice", "/mnt", ExportMode::ReadOnly, TelemetryMode::None),
            &bp
        )
        .is_err()
    );
    cleanup_pgrp(&pg);
    namec::close_chan(&slash);
}

fn vfs_over(backend: &MockBackend, writable: bool) -> ChanVfs {
    ChanVfs::standalone(backend.attach(), writable).expect("standalone ChanVfs")
}

#[test]
fn same_qid_fids_keep_independent_modes_formats_offsets_and_leases() {
    let _serial = serial();
    let backend = MockBackend::new();
    let mut vfs = vfs_over(&backend, true);
    let root = vfs.attach_fid(1, b"").expect("root");
    let f2 = vfs.walk_fid(1, &root, 2, b"file").expect("file fid 2");
    let f3 = vfs.walk_fid(1, &root, 3, b"file").expect("file fid 3");
    assert_eq!(f2.path, f3.path);
    assert_eq!(vfs.object_id(2), vfs.object_id(3));

    vfs.open_fid(2, &f2, OREAD as u8, OpenFormat::Ascii).expect("open ascii read");
    vfs.open_fid(3, &f3, (ORDWR | ORCLOSE) as u8, OpenFormat::BINARY_V1).expect("open binary rw");
    assert_eq!(vfs.fid_format(2), Some(OpenFormat::Ascii));
    assert_eq!(vfs.fid_format(3), Some(OpenFormat::BINARY_V1));
    assert_eq!(vfs.fid_mode(2), Some(OREAD));
    assert_eq!(vfs.fid_mode(3), Some(ORDWR | ORCLOSE));
    vfs.open_fid(2, &f2, OREAD as u8, OpenFormat::Ascii).expect("idempotent open");
    assert!(vfs.open_fid(2, &f2, OWRITE as u8, OpenFormat::Ascii).is_err());
    assert!(vfs.read_fid(2, &f2, 0, 5, OpenFormat::BINARY_V1).is_err(), "format latched per fid");

    assert_eq!(vfs.write_fid(3, &f3, 0, b"HELLO").expect("write fid 3"), 5);
    assert_eq!(vfs.read_fid(2, &f2, 0, 5, OpenFormat::Ascii).expect("read fid 2"), b"HELLO");
    assert_eq!(vfs.read_fid(2, &f2, 2, 3, OpenFormat::Ascii).expect("offset 2"), b"LLO");
    assert_eq!(vfs.read_fid(2, &f2, 0, 3, OpenFormat::Ascii).expect("offset 0"), b"HEL");
    assert!(vfs.read_fid(2, &f2, u64::MAX, 1, OpenFormat::Ascii).is_err());

    vfs.clunk_fid(3, &f3);
    let root2 = vfs.attach_fid(4, b"").expect("root2");
    assert!(vfs.walk_fid(4, &root2, 5, b"file").is_err(), "ORCLOSE removed on clunk");
    assert_eq!(backend.state().orclose_removes, 1);

    // Same QID paths on a different mount/device keep distinct object ids.
    let other = MockBackend::new();
    let mut other_vfs = vfs_over(&other, true);
    let oroot = other_vfs.attach_fid(1, b"").expect("other root");
    let ofile = other_vfs.walk_fid(1, &oroot, 2, b"file").expect("other file");
    assert_eq!(ofile.path, f2.path);
    assert_ne!(vfs.object_id(2), other_vfs.object_id(2), "devno must distinguish devices");

    // Per-FID lease metadata independent on the same QID.
    let lease = Arc::new(FakeLease::new());
    let lease_backend = MockBackend::new();
    let recording = RecordingVfs {
        inner: vfs_over(&lease_backend, true),
        creates: 0,
        opens: 0,
        reads: 0,
        writes: 0,
        stats: 0,
        wstats: 0,
        removes: 0,
        syncs: 0,
        last_create: None,
        last_wstat: None,
        force_class: Some(VolatilityClass::Leased),
        patch_max_wstat_len: false,
    };
    let (mut srv, mut cli) = new_session();
    srv.set_lease(lease.clone(), 1, test_clock);
    let mut rec = recording;
    let _ = attach_vfs(&mut cli, &mut srv, &mut rec, b"glenda", &Exts::default(), 1000);
    let r = walk_vfs(&mut cli, &mut srv, &mut rec, 2, 1, [0; 8], 2, &[b"file"], 1000);
    assert!(matches!(r.msg, Msg::Rwalk { .. }));
    let f2h = r.handle;
    let r3 = walk_vfs(&mut cli, &mut srv, &mut rec, 3, 1, [0; 8], 3, &[b"file"], 1000);
    assert!(matches!(r3.msg, Msg::Rwalk { .. }));
    let f3h = r3.handle;
    let open2 = rpc(
        &mut cli,
        &mut srv,
        &mut rec,
        wire::TOPEN,
        4,
        f2h,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: OREAD as u8 },
        1000,
    );
    assert!(matches!(open2.msg, Msg::Ropen { .. }));
    let open3 = rpc(
        &mut cli,
        &mut srv,
        &mut rec,
        wire::TOPEN,
        5,
        f3h,
        &Exts::default(),
        &Msg::Topen { fid: 3, mode: OWRITE as u8 },
        1000,
    );
    assert!(matches!(open3.msg, Msg::Ropen { .. }));
    let i2 = srv.fid_lease_info(2).expect("fid2 lease");
    let i3 = srv.fid_lease_info(3).expect("fid3 lease");
    assert_eq!(i2.1, LEASE_MODE_READ);
    assert_eq!(i3.1, LEASE_MODE_WRITE);
    assert_ne!(i2.0, i3.0, "same-QID FIDs carry independent lease metadata");
    assert!(lease.reads.load(Ordering::SeqCst) >= 1);
    assert!(lease.writes.load(Ordering::SeqCst) >= 1);
}

#[test]
fn duplicate_fid_and_failed_walk_create_remove_cleanup() {
    let _serial = serial();
    let backend = MockBackend::new();
    let mut vfs = vfs_over(&backend, true);
    let root = vfs.attach_fid(1, b"").expect("root");
    assert!(vfs.attach_fid(1, b"").is_err(), "duplicate attach fid");
    let file = vfs.walk_fid(1, &root, 2, b"file").expect("file");
    assert!(vfs.walk_fid(1, &root, 2, b"file").is_err(), "duplicate newfid");
    assert!(vfs.walk_fid(1, &root, 3, b"..").is_err());
    assert!(vfs.walk_fid(1, &root, 3, b"a/b").is_err());
    assert!(vfs.walk_fid(1, &root, 3, b"missing").is_err());
    assert!(!vfs.contains_fid(3), "failed walk leaked fid");
    assert!(vfs.walk_fid(2, &file, 4, b"child").is_err(), "walk from non-directory");
    let q1 = vfs.fid_qid(1).expect("root fid qid");
    assert_eq!((q1.path, q1.typ), (root.path, root.typ));

    assert!(vfs.create_fid(1, &root, b"file", 0o644, OWRITE as u8, OpenFormat::Ascii).is_err());
    let q2 = vfs.fid_qid(1).expect("parent fid qid");
    assert_eq!(
        (q2.path, q2.typ),
        (root.path, root.typ),
        "failed duplicate create changed parent fid"
    );
    let made = vfs
        .create_fid(1, &root, b"made", 0o640, OWRITE as u8, OpenFormat::Ascii)
        .expect("create after failure");
    let q3 = vfs.fid_qid(1).expect("created fid qid");
    assert_eq!((q3.path, q3.typ), (made.path, made.typ));
    vfs.clunk_fid(1, &made);

    let root2 = vfs.attach_fid(5, b"").expect("root2");
    assert!(vfs.remove_fid(5, &root2).is_err(), "root removal refused");
    assert!(!vfs.contains_fid(5), "root removal still consumes fid");
    assert!(vfs.clunk_fid_state(5).is_err(), "clunk after remove");

    let root3 = vfs.attach_fid(6, b"").expect("root3");
    let dir2 = vfs.walk_fid(6, &root3, 8, b"dir").expect("dir2");
    let rm = vfs.remove_fid(8, &dir2);
    assert!(rm.is_err(), "nonempty directory removal failed");
    assert!(!vfs.contains_fid(8), "failed remove consumes fid");
    let verify = vfs.walk_fid(6, &root3, 9, b"dir").expect("dir persists after failed remove");

    let bogus = Qid { path: 999, vers: 0, typ: QTFILE };
    assert_eq!(vfs.walk_fid(99, &bogus, 20, b"x").err(), Some("mesh: bad fid"));
    assert_eq!(
        vfs.open_fid(99, &bogus, OREAD as u8, OpenFormat::Ascii).err(),
        Some("mesh: bad fid")
    );
    assert_eq!(vfs.read_fid(99, &bogus, 0, 1, OpenFormat::Ascii).err(), Some("mesh: bad fid"));
    assert_eq!(vfs.write_fid(99, &bogus, 0, b"x").err(), Some("mesh: bad fid"));
    assert_eq!(vfs.stat_fid(99, &bogus).err(), Some("mesh: bad fid"));
    assert_eq!(vfs.wstat_fid(99, &bogus, &[0u8; 41]).err(), Some("mesh: bad fid"));
    assert_eq!(vfs.remove_fid(99, &bogus).err(), Some("mesh: bad fid"));
    assert_eq!(
        vfs.create_fid(99, &bogus, b"x", 0o644, OWRITE as u8, OpenFormat::Ascii).err(),
        Some("mesh: bad fid")
    );
    assert_eq!(vfs.sync_fid(99, &bogus).err(), Some("mesh: bad fid"));

    // ExportSession failed multi-component walk cleans partial FID.
    let backend2 = MockBackend::new();
    let mut sess_vfs = vfs_over(&backend2, true);
    let (mut srv, mut cli) = new_session();
    let _ = attach_vfs(&mut cli, &mut srv, &mut sess_vfs, b"glenda", &Exts::default(), 1000);
    let bad =
        walk_vfs(&mut cli, &mut srv, &mut sess_vfs, 2, 1, [0; 8], 2, &[b"dir", b"missing"], 1000);
    assert!(matches!(bad.msg, Msg::Rerror { .. }));
    assert!(!sess_vfs.contains_fid(2), "failed walk leaked fid");
    assert_eq!(srv.open_fid_count(), 1, "failed walk leaked session fid");
    let ok = walk_vfs(&mut cli, &mut srv, &mut sess_vfs, 3, 1, [0; 8], 2, &[b"file"], 1000);
    assert!(matches!(ok.msg, Msg::Rwalk { .. }));
    let dup_attach = rpc(
        &mut cli,
        &mut srv,
        &mut sess_vfs,
        wire::TATTACH,
        4,
        [0; 8],
        &Exts::default(),
        &Msg::Tattach { fid: 1, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() },
        1000,
    );
    assert!(matches!(dup_attach.msg, Msg::Rerror { .. }));
    let dup_walk = walk_vfs(&mut cli, &mut srv, &mut sess_vfs, 5, 1, [0; 8], 2, &[b"file"], 1000);
    assert!(matches!(dup_walk.msg, Msg::Rerror { .. }));
    let _ = (verify, file);
}

#[test]
fn create_uses_full_perm_and_child_scope_permissions() {
    let _serial = serial();
    let scopes = [
        ("/", PermMask::WALK.union(PermMask::CREATE).union(PermMask::STAT)),
        ("/made", PermMask::WALK.union(PermMask::STAT)),
        ("/madedir", PermMask::WALK.union(PermMask::STAT)),
    ];
    let policy = build_policy(7, 1001, &scopes);
    let (mut srv, mut cli) = new_session();
    srv.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    srv.set_rbac_policy(policy);
    srv.set_verified_identity(policy_identity(1001, 7)).unwrap();
    let mut vfs = RecordingVfs::new(SimpleVfs::new());
    let (_, h) = attach_vfs(&mut cli, &mut srv, &mut vfs, b"glenda", &Exts::default(), 1000);
    let create = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TCREATE,
        2,
        h,
        &Exts::default(),
        &Msg::Tcreate { fid: 1, name: b"made".to_vec(), perm: 0o741, mode: OWRITE as u8 },
        1000,
    );
    assert!(matches!(create.msg, Msg::Rcreate { .. }), "create got {create:?}");
    assert_eq!(
        vfs.last_create,
        Some((1, b"made".to_vec(), 0o741, OWRITE as u8, OpenFormat::Ascii))
    );
    let child_handle: [u8; 8] = create.handle;

    let write = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWRITE,
        3,
        child_handle,
        &Exts::default(),
        &Msg::Twrite { fid: 1, offset: 0, data: b"x".to_vec() },
        1000,
    );
    assert_error(&write, b"permission denied");
    let before_writes = vfs.writes;
    assert_eq!(before_writes, 0, "denied child write reached VFS");
    let read = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TREAD,
        4,
        child_handle,
        &Exts::default(),
        &Msg::Tread { fid: 1, offset: 0, count: 4 },
        1000,
    );
    assert_error(&read, b"permission denied");
    let stat = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TSTAT,
        5,
        child_handle,
        &Exts::default(),
        &Msg::Tstat { fid: 1 },
        1000,
    );
    assert!(matches!(stat.msg, Msg::Rstat { .. }), "child STAT allowed: {stat:?}");

    // Full DMDIR permission word is carried through.
    let (mut srv2, mut cli2) = new_session();
    let scopes2 = [("/", PermMask::ALL_V1), ("/madedir", PermMask::ALL_V1)];
    srv2.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    srv2.set_rbac_policy(build_policy(8, 1001, &scopes2));
    srv2.set_verified_identity(policy_identity(1001, 8)).unwrap();
    let mut vfs2 = RecordingVfs::new(SimpleVfs::new());
    let (_, h2) = attach_vfs(&mut cli2, &mut srv2, &mut vfs2, b"glenda", &Exts::default(), 1000);
    let mkdir = rpc(
        &mut cli2,
        &mut srv2,
        &mut vfs2,
        wire::TCREATE,
        2,
        h2,
        &Exts::default(),
        &Msg::Tcreate { fid: 1, name: b"madedir".to_vec(), perm: DMDIR | 0o750, mode: OREAD as u8 },
        1000,
    );
    assert!(matches!(mkdir.msg, Msg::Rcreate { .. }));
    assert_eq!(
        vfs2.last_create,
        Some((1, b"madedir".to_vec(), DMDIR | 0o750, OREAD as u8, OpenFormat::Ascii))
    );

    // Parent CREATE denial stops before any backend create.
    let (mut srv3, mut cli3) = new_session();
    srv3.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    srv3.set_rbac_policy(build_policy(9, 1001, &[("/", PermMask::WALK)]));
    srv3.set_verified_identity(policy_identity(1001, 9)).unwrap();
    let mut vfs3 = RecordingVfs::new(SimpleVfs::new());
    let (_, h3) = attach_vfs(&mut cli3, &mut srv3, &mut vfs3, b"glenda", &Exts::default(), 1000);
    let denied = rpc(
        &mut cli3,
        &mut srv3,
        &mut vfs3,
        wire::TCREATE,
        2,
        h3,
        &Exts::default(),
        &Msg::Tcreate { fid: 1, name: b"no".to_vec(), perm: 0o644, mode: OWRITE as u8 },
        1000,
    );
    assert_error(&denied, b"permission denied");
    assert_eq!(vfs3.creates, 0, "denied create reached VFS");
}

#[test]
fn writable_file_create_write_append_truncate_rename_remove_and_sync_roundtrip() {
    let _serial = serial();
    let backend = MockBackend::new();
    let mut vfs = vfs_over(&backend, true);
    let root = vfs.attach_fid(1, b"").expect("root");
    let created = vfs
        .create_fid(1, &root, b"work", 0o644, OWRITE as u8, OpenFormat::Ascii)
        .expect("create file");
    assert_eq!(created.typ & QTDIR, 0);
    assert_eq!(vfs.write_fid(1, &created, 0, b"abc").expect("write"), 3);
    let stat = vfs.stat_fid(1, &created).expect("stat");
    assert_eq!(u64::from_le_bytes(stat[33..41].try_into().unwrap()), 3);
    vfs.clunk_fid(1, &created);

    let r2 = vfs.attach_fid(2, b"").expect("root2");
    let rf = vfs.walk_fid(2, &r2, 3, b"work").expect("walk work");
    vfs.open_fid(3, &rf, OREAD as u8, OpenFormat::Ascii).expect("open read");
    assert_eq!(vfs.read_fid(3, &rf, 0, 16, OpenFormat::Ascii).expect("read"), b"abc");
    vfs.clunk_fid(3, &rf);

    let r3 = vfs.attach_fid(4, b"").expect("root3");
    let wf = vfs.walk_fid(4, &r3, 5, b"work").expect("walk work rw");
    vfs.open_fid(5, &wf, ORDWR as u8, OpenFormat::Ascii).expect("open rdwr");
    assert_eq!(vfs.write_fid(5, &wf, 3, b"def").expect("append at eof"), 3);
    vfs.wstat_fid(5, &wf, &wstat_record(b"", u32::MAX, 2, b"", b"", b"")).expect("truncate");
    assert_eq!(vfs.read_fid(5, &wf, 0, 16, OpenFormat::Ascii).expect("read truncated"), b"ab");
    vfs.wstat_fid(5, &wf, &wstat_record(b"", 0o600, u64::MAX, b"", b"", b"")).expect("chmod");
    let stat2 = vfs.stat_fid(5, &wf).expect("stat chmod");
    assert_eq!(u32::from_le_bytes(stat2[21..25].try_into().unwrap()), 0o600);
    vfs.wstat_fid(5, &wf, &wstat_record(b"moved", u32::MAX, u64::MAX, b"", b"", b""))
        .expect("rename");
    let stat3 = vfs.stat_fid(5, &wf).expect("stat renamed");
    assert_eq!(parse_stat_name(&stat3).as_deref(), Some(b"moved".as_slice()));
    vfs.remove_fid(5, &wf).expect("remove renamed");
    let r4 = vfs.attach_fid(7, b"").expect("root4");
    assert!(vfs.walk_fid(7, &r4, 8, b"moved").is_err());
    assert!(vfs.walk_fid(7, &r4, 8, b"work").is_err());

    // ExportSession + SimpleVfs durable create/write/sync/reopen roundtrip.
    let (mut srv, mut cli) = new_feature_session(FEAT_BURST_FENCED_WRITES);
    let lease = Arc::new(FakeLease::new());
    srv.set_lease(lease.clone(), 1, test_clock);
    let mut svfs = RecordingVfs::new(SimpleVfs::new());
    svfs.force_class = Some(VolatilityClass::Leased);
    let (_, rh) = attach_vfs(&mut cli, &mut srv, &mut svfs, b"glenda", &Exts::default(), 1000);
    let create = rpc(
        &mut cli,
        &mut srv,
        &mut svfs,
        wire::TCREATE,
        2,
        rh,
        &Exts::default(),
        &Msg::Tcreate { fid: 1, name: b"synced".to_vec(), perm: 0o644, mode: ORDWR as u8 },
        1000,
    );
    assert!(matches!(create.msg, Msg::Rcreate { .. }), "create sync file: {create:?}");
    let generation = srv.fid_lease_info(1).expect("create lease").0;
    let fence = Exts {
        lease_fence: Some(LeaseFence { client_id: 1, lease_generation: generation }),
        ..Exts::default()
    };
    let write = rpc(
        &mut cli,
        &mut srv,
        &mut svfs,
        wire::TWRITE,
        3,
        create.handle,
        &fence,
        &Msg::Twrite { fid: 1, offset: 0, data: b"new-data".to_vec() },
        1000,
    );
    assert!(matches!(write.msg, Msg::Rwrite { count: 8 }));
    let sync = rpc(
        &mut cli,
        &mut srv,
        &mut svfs,
        wire::TSYNC,
        4,
        create.handle,
        &Exts::default(),
        &Msg::Tsync { lease_generation: generation },
        1000,
    );
    assert_eq!(sync.typ, wire::RSYNC);
    assert_eq!(svfs.syncs, 1);
    let clunk = rpc(
        &mut cli,
        &mut srv,
        &mut svfs,
        wire::TCLUNK,
        5,
        create.handle,
        &Exts::default(),
        &Msg::Tclunk { fid: 1 },
        1000,
    );
    assert!(matches!(clunk.msg, Msg::Rclunk));
    let reattach = rpc(
        &mut cli,
        &mut srv,
        &mut svfs,
        wire::TATTACH,
        6,
        [0; 8],
        &Exts::default(),
        &Msg::Tattach { fid: 10, afid: 0, uname: b"glenda".to_vec(), aname: Vec::new() },
        1000,
    );
    assert!(matches!(reattach.msg, Msg::Rattach { .. }));
    let walk =
        walk_vfs(&mut cli, &mut srv, &mut svfs, 7, 10, reattach.handle, 2, &[b"synced"], 1000);
    assert!(matches!(walk.msg, Msg::Rwalk { .. }));
    let open = rpc(
        &mut cli,
        &mut srv,
        &mut svfs,
        wire::TOPEN,
        8,
        walk.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: OREAD as u8 },
        1000,
    );
    assert!(matches!(open.msg, Msg::Ropen { .. }));
    let read = rpc(
        &mut cli,
        &mut srv,
        &mut svfs,
        wire::TREAD,
        9,
        open.handle,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 32 },
        1000,
    );
    match read.msg {
        Msg::Rread { data } => assert_eq!(data, b"new-data"),
        other => panic!("expected Rread, got {other:?}"),
    }
}

#[test]
fn write_checks_offset_length_overflow_short_write_and_directory_refusal() {
    let _serial = serial();
    let backend = MockBackend::new();
    backend.state().short_write = Some(3);
    let mut vfs = vfs_over(&backend, true);
    let root = vfs.attach_fid(1, b"").expect("root");
    let created = vfs
        .create_fid(1, &root, b"short", 0o644, OWRITE as u8, OpenFormat::Ascii)
        .expect("create short");
    assert_eq!(vfs.write_fid(1, &created, 0, b"abcdefgh").expect("short write"), 3);
    assert_eq!(
        vfs.write_fid(1, &created, u64::MAX - 1, b"xx").err(),
        Some("mesh: offset overflow")
    );
    assert!(vfs.read_fid(1, &created, 0, 4, OpenFormat::Ascii).is_err(), "write-only fid read");
    vfs.clunk_fid(1, &created);

    let r2 = vfs.attach_fid(2, b"").expect("root2");
    let f = vfs.walk_fid(2, &r2, 3, b"short").expect("walk short");
    vfs.open_fid(3, &f, OREAD as u8, OpenFormat::Ascii).expect("open read");
    assert_eq!(vfs.read_fid(3, &f, 0, 8, OpenFormat::Ascii).expect("read short"), b"abc");
    assert_eq!(vfs.read_fid(3, &f, 0, u32::MAX, OpenFormat::Ascii).expect("count capped").len(), 3);
    assert_eq!(vfs.read_fid(3, &f, 100, 8, OpenFormat::Ascii).expect("past eof"), b"");
    assert_eq!(
        vfs.read_fid(3, &f, u64::MAX, 1, OpenFormat::Ascii).err(),
        Some("mesh: offset overflow")
    );

    let before = backend.state().mutations;
    let root2 = vfs.attach_fid(4, b"").expect("root3");
    vfs.open_fid(4, &root2, OREAD as u8, OpenFormat::Ascii).expect("open dir");
    assert_eq!(vfs.write_fid(4, &root2, 0, b"x").err(), Some("mesh: file not open for writing"));
    assert!(vfs.open_fid(4, &root2, OWRITE as u8, OpenFormat::Ascii).is_err());
    assert_eq!(backend.state().mutations, before, "directory write reached backend");

    let ro_backend = MockBackend::new();
    let mut ro = vfs_over(&ro_backend, false);
    let rr = ro.attach_fid(1, b"").expect("ro root");
    let rf = ro.walk_fid(1, &rr, 2, b"file").expect("ro file");
    assert_eq!(ro.write_fid(2, &rf, 0, b"x").err(), Some("mesh: export is read-only"));
    assert!(ro.open_fid(2, &rf, (OREAD | OTRUNC) as u8, OpenFormat::Ascii).is_err());
    assert!(ro.create_fid(1, &rr, b"x", 0o644, OWRITE as u8, OpenFormat::Ascii).is_err());
    assert!(ro.remove_fid(2, &rf).is_err());
    assert_eq!(ro_backend.state().mutations, 0);
    assert!(MAX_CHAN_VFS_READ >= 64 * 1024);
}

#[test]
fn wstat_parses_record_and_rejects_escape_root_rename_and_owner_denial() {
    let _serial = serial();
    let backend = MockBackend::new();
    let mut vfs = vfs_over(&backend, true);
    let root = vfs.attach_fid(1, b"").expect("root");
    assert_eq!(vfs.wstat_fid(1, &root, &[0u8; 41]).err(), Some("mesh: malformed stat record"));
    let mut extra = wstat_record(b"", u32::MAX, u64::MAX, b"", b"", b"");
    extra.push(0);
    assert_eq!(vfs.wstat_fid(1, &root, &extra).err(), Some("mesh: malformed stat record"));
    assert_eq!(
        vfs.wstat_fid(1, &root, &wstat_record(b"newname", u32::MAX, u64::MAX, b"", b"", b"")).err(),
        Some("mesh: cannot rename root")
    );
    assert_eq!(
        vfs.wstat_fid(1, &root, &wstat_record(b"", u32::MAX, 0, b"", b"", b"")).err(),
        Some("mesh: cannot truncate root")
    );

    let f = vfs.walk_fid(1, &root, 2, b"file").expect("file");
    for name in [b"..".as_slice(), b"a/b", b"a\0b"] {
        assert_eq!(
            vfs.wstat_fid(2, &f, &wstat_record(name, u32::MAX, u64::MAX, b"", b"", b"")).err(),
            Some("mesh: bad wstat name")
        );
    }
    assert_eq!(
        vfs.wstat_fid(2, &f, &wstat_record(b"", DMDIR | 0o644, u64::MAX, b"", b"", b"")).err(),
        Some("mesh: cannot change file type")
    );
    assert_eq!(
        vfs.wstat_fid(2, &f, &wstat_record(b"", 0o10000, u64::MAX, b"", b"", b"")).err(),
        Some("mesh: unsupported wstat mode")
    );
    assert_eq!(
        vfs.wstat_fid(2, &f, &wstat_record(b"", u32::MAX, u64::MAX, b"a\0b", b"", b"")).err(),
        Some("mesh: malformed stat record")
    );
    let dir = vfs.walk_fid(1, &root, 3, b"dir").expect("dir");
    assert_eq!(
        vfs.wstat_fid(3, &dir, &wstat_record(b"", u32::MAX, 0, b"", b"", b"")).err(),
        Some("mesh: cannot truncate a directory")
    );

    let before = backend.state().mutations;
    assert_eq!(
        vfs.wstat_fid(2, &f, &wstat_record(b"hijack", 0o600, u64::MAX, b"bob", b"", b"")).err(),
        Some("permission denied")
    );
    assert_eq!(backend.state().mutations, before, "denied owner/mode reached backend mutation");
    let stat = vfs.stat_fid(2, &f).expect("stat unchanged");
    assert_eq!(parse_stat_name(&stat).as_deref(), Some(b"file".as_slice()));
    assert_eq!(u32::from_le_bytes(stat[21..25].try_into().unwrap()), 0o644);

    // Read-only export refuses wstat before record parsing.
    let ro_backend = MockBackend::new();
    let mut ro = vfs_over(&ro_backend, false);
    let rr = ro.attach_fid(1, b"").expect("ro root");
    assert_eq!(ro.wstat_fid(1, &rr, &[0u8; 41]).err(), Some("mesh: export is read-only"));
    assert_eq!(ro_backend.state().wstats, 0);
}

#[test]
fn directory_reads_offsets_and_mutations() {
    let _serial = serial();
    let backend = MockBackend::new();
    let mut vfs = vfs_over(&backend, true);
    let root = vfs.attach_fid(1, b"").expect("root");
    let dir = vfs.walk_fid(1, &root, 2, b"dir").expect("dir");
    vfs.open_fid(2, &dir, OREAD as u8, OpenFormat::Ascii).expect("open dir");
    let full = vfs.read_fid(2, &dir, 0, 4096, OpenFormat::Ascii).expect("read dir");
    let names = stat_names(&full);
    assert_eq!(names, vec![b"child".to_vec()]);
    let first = vfs.read_fid(2, &dir, 0, 60, OpenFormat::Ascii).expect("read page 1");
    let second = vfs.read_fid(2, &dir, 60, 4096, OpenFormat::Ascii).expect("read page 2");
    let mut joined = first;
    joined.extend_from_slice(&second);
    assert_eq!(joined, full);
    assert!(vfs.open_fid(2, &dir, (OREAD | OTRUNC) as u8, OpenFormat::Ascii).is_err());
    assert!(vfs.write_fid(2, &dir, 0, b"x").is_err());

    let created = vfs
        .create_fid(1, &root, b"newdir", DMDIR | 0o755, OREAD as u8, OpenFormat::Ascii)
        .expect("mkdir");
    assert_ne!(created.typ & QTDIR, 0);
    vfs.clunk_fid(1, &created);

    let r2 = vfs.attach_fid(3, b"").expect("root2");
    let nd = vfs.walk_fid(3, &r2, 4, b"newdir").expect("walk newdir");
    let child = vfs
        .create_fid(4, &nd, b"inside", 0o644, OWRITE as u8, OpenFormat::Ascii)
        .expect("create inside");
    assert_eq!(child.typ & QTDIR, 0);
    vfs.clunk_fid(4, &child);

    let r3 = vfs.attach_fid(5, b"").expect("root3");
    let nd2 = vfs.walk_fid(5, &r3, 6, b"newdir").expect("walk newdir again");
    assert!(vfs.remove_fid(6, &nd2).is_err(), "nonempty directory removal");
    assert!(!vfs.contains_fid(6));

    let r4 = vfs.attach_fid(7, b"").expect("root4");
    let nd3 = vfs.walk_fid(7, &r4, 8, b"newdir").expect("newdir 3");
    vfs.open_fid(8, &nd3, OREAD as u8, OpenFormat::Ascii).expect("open newdir");
    let listing = vfs.read_fid(8, &nd3, 0, 4096, OpenFormat::Ascii).expect("list newdir");
    assert_eq!(stat_names(&listing), vec![b"inside".to_vec()]);

    let r5 = vfs.attach_fid(9, b"").expect("root5");
    let nd4 = vfs.walk_fid(9, &r5, 10, b"newdir").expect("newdir 4");
    let file = vfs.walk_fid(10, &nd4, 11, b"inside").expect("inside");
    vfs.remove_fid(11, &file).expect("remove inside");
    let r6 = vfs.attach_fid(12, b"").expect("root6");
    let nd5 = vfs.walk_fid(12, &r6, 13, b"newdir").expect("newdir 5");
    vfs.remove_fid(13, &nd5).expect("remove empty dir");
    let r7 = vfs.attach_fid(14, b"").expect("root7");
    assert!(vfs.walk_fid(14, &r7, 15, b"newdir").is_err());
}

#[test]
fn remove_orclose_never_double_removes() {
    let _serial = serial();
    let backend = MockBackend::new();
    let mut vfs = vfs_over(&backend, true);
    let root = vfs.attach_fid(1, b"").expect("root");
    let f = vfs
        .create_fid(1, &root, b"orc", 0o600, (OWRITE | ORCLOSE) as u8, OpenFormat::Ascii)
        .expect("create orclose");
    vfs.clunk_fid(1, &f);
    assert_eq!(backend.state().orclose_removes, 1);
    assert_eq!(backend.state().removes, 0, "ORCLOSE clunk must not issue Tremove");
    let r2 = vfs.attach_fid(2, b"").expect("root2");
    assert!(vfs.walk_fid(2, &r2, 3, b"orc").is_err());

    let r3 = vfs.attach_fid(4, b"").expect("root3");
    let f2 = vfs
        .create_fid(4, &r3, b"orc2", 0o600, (OWRITE | ORCLOSE) as u8, OpenFormat::Ascii)
        .expect("create orclose2");
    vfs.remove_fid(4, &f2).expect("remove orclose fid");
    assert_eq!(backend.state().removes, 1, "explicit remove ran exactly once");
    assert_eq!(backend.state().orclose_removes, 1, "clunk after remove double-removed");
    assert!(vfs.remove_fid(4, &f2).is_err(), "remove consumed fid");
    let r4 = vfs.attach_fid(5, b"").expect("root4");
    assert!(vfs.walk_fid(5, &r4, 6, b"orc2").is_err());

    // ExportSession remove consumes the fid and rejects a later clunk.
    let backend2 = MockBackend::new();
    let mut svfs = vfs_over(&backend2, true);
    let (mut srv, mut cli) = new_session();
    let (_, h) = attach_vfs(&mut cli, &mut srv, &mut svfs, b"glenda", &Exts::default(), 1000);
    let file = walk_vfs(&mut cli, &mut srv, &mut svfs, 2, 1, h, 2, &[b"file"], 1000);
    assert!(matches!(file.msg, Msg::Rwalk { .. }));
    let rm = rpc(
        &mut cli,
        &mut srv,
        &mut svfs,
        wire::TREMOVE,
        3,
        file.handle,
        &Exts::default(),
        &Msg::Tremove { fid: 2 },
        1000,
    );
    assert!(matches!(rm.msg, Msg::Rremove));
    assert_eq!(srv.open_fid_count(), 1);
    let clunk = rpc(
        &mut cli,
        &mut srv,
        &mut svfs,
        wire::TCLUNK,
        4,
        file.handle,
        &Exts::default(),
        &Msg::Tclunk { fid: 2 },
        1000,
    );
    assert!(matches!(clunk.msg, Msg::Rerror { .. }));
    let _ = (backend.state().syncs, backend2.state().removes);
}

#[test]
fn lease_conflicted_otrunc_leaves_bytes_unchanged() {
    let _serial = serial();
    let lease = Arc::new(FakeLease::new());
    lease.fail_write.store(true, Ordering::SeqCst);
    let (mut srv, mut cli) = new_session();
    srv.set_lease(lease.clone(), 1, test_clock);
    let mut inner = SimpleVfs::new();
    let file_qid = inner.add_file(b"precious", b"precious");
    let mut vfs = RecordingVfs::new(inner);
    vfs.force_class = Some(VolatilityClass::Leased);
    let (_, h) = attach_vfs(&mut cli, &mut srv, &mut vfs, b"glenda", &Exts::default(), 1000);
    let walk = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, h, 2, &[b"precious"], 1000);
    assert!(matches!(walk.msg, Msg::Rwalk { .. }));
    let denied = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        3,
        walk.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: (OWRITE | OTRUNC) as u8 },
        1000,
    );
    assert_error(&denied, b"lease conflict");
    assert_eq!(vfs.opens, 0, "denied OTRUNC reached VFS open");
    assert_eq!(vfs.inner.read(&file_qid, 0, 16).unwrap(), b"precious");

    lease.fail_write.store(false, Ordering::SeqCst);
    let allowed = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        4,
        walk.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: (OWRITE | OTRUNC) as u8 },
        1000,
    );
    assert!(matches!(allowed.msg, Msg::Ropen { .. }));
    assert_eq!(vfs.opens, 1);
    assert_eq!(vfs.inner.read(&file_qid, 0, 16).unwrap(), b"precious");
}

#[test]
fn tstat_requires_stat_exec_open_requires_exec_only() {
    let _serial = serial();
    let scopes = [
        ("/", PermMask::WALK),
        ("/statonly", PermMask::WALK.union(PermMask::STAT)),
        ("/exec", PermMask::WALK.union(PermMask::EXEC)),
        ("/execread", PermMask::WALK.union(PermMask::EXEC).union(PermMask::READ)),
        ("/readonly", PermMask::WALK.union(PermMask::READ)),
    ];
    let (mut srv, mut cli) = new_session();
    srv.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    srv.set_rbac_policy(build_policy(7, 1001, &scopes));
    srv.set_verified_identity(policy_identity(1001, 7)).unwrap();
    let mut svfs = SimpleVfs::new();
    svfs.add_file(b"statonly", b"stat");
    svfs.add_file(b"exec", b"exec");
    svfs.add_file(b"execread", b"page");
    svfs.add_file(b"readonly", b"read");
    let mut vfs = RecordingVfs::new(svfs);
    let (_, root_h) = attach_vfs(&mut cli, &mut srv, &mut vfs, b"glenda", &Exts::default(), 1000);

    let w1 = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"statonly"], 1000);
    assert!(matches!(w1.msg, Msg::Rwalk { .. }));
    let stat = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TSTAT,
        3,
        w1.handle,
        &Exts::default(),
        &Msg::Tstat { fid: 2 },
        1000,
    );
    assert!(matches!(stat.msg, Msg::Rstat { .. }), "Tstat required only STAT: {stat:?}");
    let open = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        4,
        w1.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: OREAD as u8 },
        1000,
    );
    assert_error(&open, b"permission denied");
    assert_eq!(vfs.opens, 0);

    let w2 = walk_vfs(&mut cli, &mut srv, &mut vfs, 5, 1, root_h, 3, &[b"exec"], 1000);
    assert!(matches!(w2.msg, Msg::Rwalk { .. }));
    let xopen = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        6,
        w2.handle,
        &Exts::default(),
        &Msg::Topen { fid: 3, mode: OEXEC as u8 },
        1000,
    );
    assert!(matches!(xopen.msg, Msg::Ropen { .. }), "execute open needs EXEC only: {xopen:?}");
    let xread = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TREAD,
        7,
        xopen.handle,
        &Exts::default(),
        &Msg::Tread { fid: 3, offset: 0, count: 4 },
        1000,
    );
    assert_error(&xread, b"permission denied");
    let xstat = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TSTAT,
        8,
        w2.handle,
        &Exts::default(),
        &Msg::Tstat { fid: 3 },
        1000,
    );
    assert_error(&xstat, b"permission denied");
    let rw2 = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        9,
        w2.handle,
        &Exts::default(),
        &Msg::Topen { fid: 3, mode: OREAD as u8 },
        1000,
    );
    assert_error(&rw2, b"permission denied");

    let w3 = walk_vfs(&mut cli, &mut srv, &mut vfs, 10, 1, root_h, 4, &[b"readonly"], 1000);
    assert!(matches!(w3.msg, Msg::Rwalk { .. }));
    let ro_stat = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TSTAT,
        11,
        w3.handle,
        &Exts::default(),
        &Msg::Tstat { fid: 4 },
        1000,
    );
    assert_error(&ro_stat, b"permission denied");
    let ro_exec = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        12,
        w3.handle,
        &Exts::default(),
        &Msg::Topen { fid: 4, mode: OEXEC as u8 },
        1000,
    );
    assert_error(&ro_exec, b"permission denied");
    let ro_read = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        13,
        w3.handle,
        &Exts::default(),
        &Msg::Topen { fid: 4, mode: OREAD as u8 },
        1000,
    );
    assert!(matches!(ro_read.msg, Msg::Ropen { .. }));
    assert_eq!(vfs.opens, 2);

    let w4 = walk_vfs(&mut cli, &mut srv, &mut vfs, 14, 1, root_h, 5, &[b"execread"], 1000);
    let execread = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        15,
        w4.handle,
        &Exts::default(),
        &Msg::Topen { fid: 5, mode: OEXEC as u8 },
        1000,
    );
    assert!(matches!(execread.msg, Msg::Ropen { .. }));
    let pagein = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TREAD,
        16,
        execread.handle,
        &Exts::default(),
        &Msg::Tread { fid: 5, offset: 0, count: 4 },
        1000,
    );
    assert!(matches!(pagein.msg, Msg::Rread { .. }), "EXEC+READ permits exec page-in: {pagein:?}");
}

#[test]
fn mutation_permissions_write_create_remove_wstat_and_denials() {
    let _serial = serial();

    // Write / append / truncate permission mapping.
    let scopes = [
        ("/", PermMask::WALK),
        ("/rw", PermMask::WALK.union(PermMask::READ).union(PermMask::WRITE)),
        ("/ro", PermMask::WALK.union(PermMask::READ)),
        ("/trunc", PermMask::WALK.union(PermMask::READ)),
    ];
    let (mut srv, mut cli) = new_session();
    srv.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    srv.set_rbac_policy(build_policy(7, 1001, &scopes));
    srv.set_verified_identity(policy_identity(1001, 7)).unwrap();
    let mut svfs = SimpleVfs::new();
    svfs.add_file(b"rw", b"0123456789");
    svfs.add_file(b"ro", b"ro");
    svfs.add_file(b"trunc", b"trunc");
    let mut vfs = RecordingVfs::new(svfs);
    let (_, root_h) = attach_vfs(&mut cli, &mut srv, &mut vfs, b"glenda", &Exts::default(), 1000);
    let w = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"rw"], 1000);
    let open = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        3,
        w.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: ORDWR as u8 },
        1000,
    );
    assert!(matches!(open.msg, Msg::Ropen { .. }));
    let wr = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWRITE,
        4,
        open.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"abc".to_vec() },
        1000,
    );
    assert!(matches!(wr.msg, Msg::Rwrite { count: 3 }));
    let ap = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWRITE,
        5,
        open.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 10, data: b"XYZ".to_vec() },
        1000,
    );
    assert!(matches!(ap.msg, Msg::Rwrite { count: 3 }));
    let rd = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TREAD,
        6,
        open.handle,
        &Exts::default(),
        &Msg::Tread { fid: 2, offset: 0, count: 16 },
        1000,
    );
    match rd.msg {
        Msg::Rread { data } => assert_eq!(data, b"abc3456789XYZ"),
        other => panic!("expected Rread, got {other:?}"),
    }

    let wro = walk_vfs(&mut cli, &mut srv, &mut vfs, 7, 1, root_h, 3, &[b"ro"], 1000);
    let deny_open = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        8,
        wro.handle,
        &Exts::default(),
        &Msg::Topen { fid: 3, mode: OWRITE as u8 },
        1000,
    );
    assert_error(&deny_open, b"permission denied");
    let opens_before = vfs.opens;
    let ro_open = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        9,
        wro.handle,
        &Exts::default(),
        &Msg::Topen { fid: 3, mode: OREAD as u8 },
        1000,
    );
    assert!(matches!(ro_open.msg, Msg::Ropen { .. }));
    let writes_before = vfs.writes;
    let deny_write = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWRITE,
        10,
        ro_open.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 3, offset: 0, data: b"x".to_vec() },
        1000,
    );
    assert_error(&deny_write, b"permission denied");
    assert_eq!(vfs.writes, writes_before, "denied write reached VFS");

    let wtr = walk_vfs(&mut cli, &mut srv, &mut vfs, 11, 1, root_h, 4, &[b"trunc"], 1000);
    let before_opens = vfs.opens;
    let deny_trunc = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        12,
        wtr.handle,
        &Exts::default(),
        &Msg::Topen { fid: 4, mode: (OREAD | OTRUNC) as u8 },
        1000,
    );
    assert_error(&deny_trunc, b"permission denied");
    assert_eq!(vfs.opens, before_opens, "denied OTRUNC reached VFS open");
    let _ = opens_before;

    // Remove require REMOVE on target and parent; denial leaves file.
    let scopes = [
        ("/", PermMask::WALK.union(PermMask::REMOVE)),
        ("/rmok", PermMask::WALK.union(PermMask::REMOVE)),
        ("/rmno", PermMask::WALK),
    ];
    let (mut srv, mut cli) = new_session();
    srv.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    srv.set_rbac_policy(build_policy(8, 1001, &scopes));
    srv.set_verified_identity(policy_identity(1001, 8)).unwrap();
    let mut svfs = SimpleVfs::new();
    svfs.add_file(b"rmok", b"ok");
    svfs.add_file(b"rmno", b"no");
    let mut vfs = RecordingVfs::new(svfs);
    let (_, root_h) = attach_vfs(&mut cli, &mut srv, &mut vfs, b"glenda", &Exts::default(), 1000);
    let w1 = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"rmok"], 1000);
    let rm1 = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TREMOVE,
        3,
        w1.handle,
        &Exts::default(),
        &Msg::Tremove { fid: 2 },
        1000,
    );
    assert!(matches!(rm1.msg, Msg::Rremove));
    let w2 = walk_vfs(&mut cli, &mut srv, &mut vfs, 4, 1, root_h, 3, &[b"rmno"], 1000);
    assert!(matches!(w2.msg, Msg::Rwalk { .. }));
    let rm2 = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TREMOVE,
        5,
        w2.handle,
        &Exts::default(),
        &Msg::Tremove { fid: 3 },
        1000,
    );
    assert_error(&rm2, b"permission denied");
    assert_eq!(vfs.removes, 1, "denied remove reached VFS");
    let still = walk_vfs(&mut cli, &mut srv, &mut vfs, 6, 1, root_h, 4, &[b"rmno"], 1000);
    assert!(matches!(still.msg, Msg::Rwalk { .. }), "denied remove removed file");

    // wstat source/destination scope and truncate WRITE rules.
    let scopes = [
        ("/", PermMask::WALK.union(PermMask::CREATE).union(PermMask::STAT).union(PermMask::WSTAT)),
        ("/src", PermMask::WALK.union(PermMask::WSTAT)),
        ("/renamed", PermMask::WALK.union(PermMask::WSTAT)),
        ("/mode", PermMask::WALK.union(PermMask::STAT)),
        ("/trunc2", PermMask::WALK.union(PermMask::WSTAT)),
    ];
    let (mut srv, mut cli) = new_session();
    srv.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    srv.set_rbac_policy(build_policy(9, 1001, &scopes));
    srv.set_verified_identity(policy_identity(1001, 9)).unwrap();
    let mut svfs = SimpleVfs::new();
    svfs.add_file(b"src", b"srcdata");
    svfs.add_file(b"mode", b"m");
    let trunc_qid = svfs.add_file(b"trunc2", b"trunc");
    let mut vfs = RecordingVfs::new(svfs);
    vfs.patch_max_wstat_len = true;
    let (_, root_h) = attach_vfs(&mut cli, &mut srv, &mut vfs, b"glenda", &Exts::default(), 1000);
    let ws = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"src"], 1000);
    let rename = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWSTAT,
        3,
        ws.handle,
        &Exts::default(),
        &Msg::Twstat { fid: 2, stat: wstat_record(b"renamed", u32::MAX, u64::MAX, b"", b"", b"") },
        1000,
    );
    assert!(matches!(rename.msg, Msg::Rwstat));
    assert_eq!(vfs.wstats, 1);
    let renamed = walk_vfs(&mut cli, &mut srv, &mut vfs, 4, 1, root_h, 3, &[b"renamed"], 1000);
    assert!(matches!(renamed.msg, Msg::Rwalk { .. }));
    let old = walk_vfs(&mut cli, &mut srv, &mut vfs, 5, 1, root_h, 4, &[b"src"], 1000);
    assert!(matches!(old.msg, Msg::Rerror { .. }));

    let wm = walk_vfs(&mut cli, &mut srv, &mut vfs, 6, 1, root_h, 5, &[b"mode"], 1000);
    let deny_mode = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWSTAT,
        7,
        wm.handle,
        &Exts::default(),
        &Msg::Twstat { fid: 5, stat: wstat_record(b"", 0o600, u64::MAX, b"", b"", b"") },
        1000,
    );
    assert_error(&deny_mode, b"permission denied");
    assert_eq!(vfs.wstats, 1, "denied mode wstat reached VFS");
    let mode_stat = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TSTAT,
        8,
        wm.handle,
        &Exts::default(),
        &Msg::Tstat { fid: 5 },
        1000,
    );
    match mode_stat.msg {
        Msg::Rstat { stat } => {
            assert_eq!(u32::from_le_bytes(stat[21..25].try_into().unwrap()), 0o644)
        }
        other => panic!("expected stat, got {other:?}"),
    }

    let wt = walk_vfs(&mut cli, &mut srv, &mut vfs, 9, 1, root_h, 6, &[b"trunc2"], 1000);
    let deny_trunc = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWSTAT,
        10,
        wt.handle,
        &Exts::default(),
        &Msg::Twstat { fid: 6, stat: wstat_record(b"", u32::MAX, 2, b"", b"", b"") },
        1000,
    );
    assert_error(&deny_trunc, b"permission denied");
    assert_eq!(vfs.wstats, 1, "denied truncate wstat reached VFS");
    assert_eq!(vfs.inner.read(&trunc_qid, 0, 16).unwrap(), b"trunc");
    let allow_mode = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWSTAT,
        11,
        wt.handle,
        &Exts::default(),
        &Msg::Twstat { fid: 6, stat: wstat_record(b"", 0o600, u64::MAX, b"", b"", b"") },
        1000,
    );
    assert!(matches!(allow_mode.msg, Msg::Rwstat));
    assert_eq!(vfs.wstats, 2);

    // Rename into destination without parent CREATE is refused before VFS.
    let scopes = [
        ("/", PermMask::WALK.union(PermMask::WSTAT)),
        ("/src2", PermMask::WALK.union(PermMask::WSTAT)),
        ("/dest2", PermMask::WALK.union(PermMask::WSTAT)),
    ];
    let (mut srv, mut cli) = new_session();
    srv.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    srv.set_rbac_policy(build_policy(10, 1001, &scopes));
    srv.set_verified_identity(policy_identity(1001, 10)).unwrap();
    let mut svfs = SimpleVfs::new();
    svfs.add_file(b"src2", b"x");
    let mut vfs = RecordingVfs::new(svfs);
    let (_, root_h) = attach_vfs(&mut cli, &mut srv, &mut vfs, b"glenda", &Exts::default(), 1000);
    let ws2 = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"src2"], 1000);
    let deny_rename = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWSTAT,
        3,
        ws2.handle,
        &Exts::default(),
        &Msg::Twstat { fid: 2, stat: wstat_record(b"dest2", u32::MAX, u64::MAX, b"", b"", b"") },
        1000,
    );
    assert_error(&deny_rename, b"permission denied");
    assert_eq!(vfs.wstats, 0, "denied rename reached VFS");
}

#[test]
fn leases_require_shared_and_exclusive_bits() {
    let _serial = serial();
    let (mut srv, mut cli) = new_session();
    let lease = Arc::new(FakeLease::new());
    srv.set_lease(lease.clone(), 1, test_clock);
    srv.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    srv.set_rbac_policy(build_policy(
        7,
        1001,
        &[("/", PermMask::WALK), ("/nolease", PermMask::WALK | PermMask::READ | PermMask::WRITE)],
    ));
    srv.set_verified_identity(policy_identity(1001, 7)).unwrap();
    let mut svfs = SimpleVfs::new();
    let qid = svfs.add_file(b"nolease", b"protected");
    let mut vfs = RecordingVfs::new(svfs);
    vfs.force_class = Some(VolatilityClass::Leased);
    let (_, root_h) = attach_vfs(&mut cli, &mut srv, &mut vfs, b"glenda", &Exts::default(), 1000);
    let w = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"nolease"], 1000);
    let r = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        3,
        w.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: OREAD as u8 },
        1000,
    );
    assert_error(&r, b"permission denied");
    let w2 = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        4,
        w.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: OWRITE as u8 },
        1000,
    );
    assert_error(&w2, b"permission denied");
    assert_eq!(vfs.opens, 0);
    assert_eq!(lease.reads.load(Ordering::SeqCst), 0);
    assert_eq!(lease.writes.load(Ordering::SeqCst), 0);
    assert_eq!(vfs.inner.read(&qid, 0, 16).unwrap(), b"protected");

    let scopes = [
        ("/", PermMask::WALK),
        (
            "/file",
            PermMask::WALK
                | PermMask::READ
                | PermMask::WRITE
                | PermMask::LEASE_READ
                | PermMask::LEASE_WRITE,
        ),
        ("/run", PermMask::WALK | PermMask::EXEC | PermMask::LEASE_READ),
    ];
    let (mut srv2, mut cli2) = new_session();
    let lease2 = Arc::new(FakeLease::new());
    srv2.set_lease(lease2.clone(), 1, test_clock);
    srv2.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    srv2.set_rbac_policy(build_policy(8, 1001, &scopes));
    srv2.set_verified_identity(policy_identity(1001, 8)).unwrap();
    let mut svfs2 = SimpleVfs::new();
    svfs2.add_file(b"file", b"abc");
    svfs2.add_file(b"run", b"bin");
    let mut vfs2 = RecordingVfs::new(svfs2);
    vfs2.force_class = Some(VolatilityClass::Leased);
    let (_, root2) = attach_vfs(&mut cli2, &mut srv2, &mut vfs2, b"glenda", &Exts::default(), 1000);
    let wf = walk_vfs(&mut cli2, &mut srv2, &mut vfs2, 2, 1, root2, 2, &[b"file"], 1000);
    let ro = rpc(
        &mut cli2,
        &mut srv2,
        &mut vfs2,
        wire::TOPEN,
        3,
        wf.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: OREAD as u8 },
        1000,
    );
    assert!(matches!(ro.msg, Msg::Ropen { .. }));
    let wf2 = walk_vfs(&mut cli2, &mut srv2, &mut vfs2, 4, 1, root2, 3, &[b"file"], 1000);
    let wo = rpc(
        &mut cli2,
        &mut srv2,
        &mut vfs2,
        wire::TOPEN,
        5,
        wf2.handle,
        &Exts::default(),
        &Msg::Topen { fid: 3, mode: OWRITE as u8 },
        1000,
    );
    assert!(matches!(wo.msg, Msg::Ropen { .. }));
    assert!(lease2.reads.load(Ordering::SeqCst) >= 1);
    assert!(lease2.writes.load(Ordering::SeqCst) >= 1);
    let wr = walk_vfs(&mut cli2, &mut srv2, &mut vfs2, 6, 1, root2, 4, &[b"run"], 1000);
    let xo = rpc(
        &mut cli2,
        &mut srv2,
        &mut vfs2,
        wire::TOPEN,
        7,
        wr.handle,
        &Exts::default(),
        &Msg::Topen { fid: 4, mode: OEXEC as u8 },
        1000,
    );
    assert!(matches!(xo.msg, Msg::Ropen { .. }), "execute open needs EXEC|LEASE_READ only");
}

#[test]
fn sync_requires_write_and_fenced_sync_requires_current_lease_write() {
    let _serial = serial();
    let (mut srv, mut cli) = new_feature_session(FEAT_BURST_FENCED_WRITES);
    let lease = Arc::new(FakeLease::new());
    srv.set_lease(lease.clone(), 1, test_clock);
    let policy = build_policy(
        7,
        1001,
        &[
            ("/", PermMask::WALK),
            ("/file", PermMask::WALK | PermMask::READ | PermMask::WRITE | PermMask::LEASE_WRITE),
        ],
    );
    srv.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    srv.set_rbac_policy(Arc::clone(&policy));
    srv.set_verified_identity(policy_identity(1001, 7)).unwrap();
    let mut svfs = SimpleVfs::new();
    svfs.add_file(b"file", b"sync-data");
    let mut vfs = RecordingVfs::new(svfs);
    vfs.force_class = Some(VolatilityClass::Leased);
    let (_, root_h) = attach_vfs(&mut cli, &mut srv, &mut vfs, b"glenda", &Exts::default(), 1000);
    let w = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"file"], 1000);
    let open = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        3,
        w.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: OWRITE as u8 },
        1000,
    );
    assert!(matches!(open.msg, Msg::Ropen { .. }));
    let (generation, mode, owner) = srv.fid_lease_info(2).expect("write lease");
    assert_eq!(mode, LEASE_MODE_WRITE);
    assert_eq!(owner, 1);
    let sync_call = |cli: &mut Session,
                     srv: &mut ExportSession,
                     vfs: &mut RecordingVfs<SimpleVfs>,
                     tag: u16,
                     generation: u64|
     -> ReplyInfo {
        rpc(
            cli,
            srv,
            vfs,
            wire::TSYNC,
            tag,
            open.handle,
            &Exts::default(),
            &Msg::Tsync { lease_generation: generation },
            1000,
        )
    };
    let ok = sync_call(&mut cli, &mut srv, &mut vfs, 4, generation);
    assert_eq!(ok.typ, wire::RSYNC);
    assert_eq!(vfs.syncs, 1);
    let stale = sync_call(&mut cli, &mut srv, &mut vfs, 5, generation.saturating_sub(1));
    assert_error(&stale, b"stale");
    assert_eq!(vfs.syncs, 1);
    let future = sync_call(&mut cli, &mut srv, &mut vfs, 6, generation + 1);
    assert_error(&future, b"invalid lease generation");
    assert_eq!(vfs.syncs, 1);
    vfs.inner_mut().set_sync_failure(true);
    let failed = sync_call(&mut cli, &mut srv, &mut vfs, 7, generation);
    assert_error(&failed, b"durable sync failed");
    assert_eq!(failed.typ, wire::RERROR);
    assert_eq!(vfs.syncs, 2);
    vfs.inner_mut().set_sync_failure(false);
    let ok2 = sync_call(&mut cli, &mut srv, &mut vfs, 8, generation);
    assert_eq!(ok2.typ, wire::RSYNC);
    assert_eq!(vfs.syncs, 3);

    replace_policy(
        &policy,
        8,
        1001,
        &[
            ("/", PermMask::WALK),
            ("/file", PermMask::WALK | PermMask::READ | PermMask::LEASE_WRITE),
        ],
    );
    let no_write = sync_call(&mut cli, &mut srv, &mut vfs, 9, generation);
    assert_error(&no_write, b"permission denied");
    assert_eq!(vfs.syncs, 3);
    replace_policy(
        &policy,
        9,
        1001,
        &[("/", PermMask::WALK), ("/file", PermMask::WALK | PermMask::READ | PermMask::WRITE)],
    );
    let no_lease = sync_call(&mut cli, &mut srv, &mut vfs, 10, generation);
    assert_error(&no_lease, b"permission denied");
    assert_eq!(vfs.syncs, 3);
    replace_policy(
        &policy,
        10,
        1001,
        &[
            ("/", PermMask::WALK),
            ("/file", PermMask::WALK | PermMask::READ | PermMask::WRITE | PermMask::LEASE_WRITE),
        ],
    );
    let ok3 = sync_call(&mut cli, &mut srv, &mut vfs, 11, generation);
    assert_eq!(ok3.typ, wire::RSYNC);
    assert_eq!(vfs.syncs, 4);

    // A read-lease fid cannot fenced-sync even when policy allows write.
    let (mut rsrv, mut rcli) = new_feature_session(FEAT_BURST_FENCED_WRITES);
    let rlease = Arc::new(FakeLease::new());
    rsrv.set_lease(rlease, 1, test_clock);
    rsrv.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    rsrv.set_rbac_policy(build_policy(
        11,
        1001,
        &[
            ("/", PermMask::WALK),
            (
                "/file",
                PermMask::WALK
                    | PermMask::READ
                    | PermMask::WRITE
                    | PermMask::LEASE_READ
                    | PermMask::LEASE_WRITE,
            ),
        ],
    ));
    rsrv.set_verified_identity(policy_identity(1001, 11)).unwrap();
    let mut rsvfs = SimpleVfs::new();
    rsvfs.add_file(b"file", b"data");
    let mut rvfs = RecordingVfs::new(rsvfs);
    rvfs.force_class = Some(VolatilityClass::Leased);
    let (_, rrh) = attach_vfs(&mut rcli, &mut rsrv, &mut rvfs, b"glenda", &Exts::default(), 1000);
    let rw = walk_vfs(&mut rcli, &mut rsrv, &mut rvfs, 2, 1, rrh, 2, &[b"file"], 1000);
    let ropen = rpc(
        &mut rcli,
        &mut rsrv,
        &mut rvfs,
        wire::TOPEN,
        3,
        rw.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: OREAD as u8 },
        1000,
    );
    assert!(matches!(ropen.msg, Msg::Ropen { .. }));
    let rgen = rsrv.fid_lease_info(2).unwrap().0;
    let rsync = rpc(
        &mut rcli,
        &mut rsrv,
        &mut rvfs,
        wire::TSYNC,
        4,
        ropen.handle,
        &Exts::default(),
        &Msg::Tsync { lease_generation: rgen },
        1000,
    );
    assert_error(&rsync, b"permission denied");
    assert_eq!(rvfs.syncs, 0);

    // Without the feature negotiation, Tsync is rejected by the transport
    // before dispatch and never reaches the VFS.
    let (mut lsrv, mut lcli) = new_session();
    let mut lsvfs = SimpleVfs::new();
    lsvfs.add_file(b"file", b"data");
    let mut lvfs = RecordingVfs::new(lsvfs);
    let (_, lh) = attach_vfs(&mut lcli, &mut lsrv, &mut lvfs, b"glenda", &Exts::default(), 1000);
    let lw = walk_vfs(&mut lcli, &mut lsrv, &mut lvfs, 2, 1, lh, 2, &[b"file"], 1000);
    let tsync = Msg::Tsync { lease_generation: 1 };
    let mut packet = lcli
        .seal_lane(
            MeshLane::Metadata,
            wire::TSYNC,
            3,
            lw.handle,
            &Exts::default(),
            &body(&tsync),
            1000,
        )
        .unwrap();
    let mut fact = MockFactotum;
    assert!(lsrv.handle_packet(&mut packet, &mut lvfs, 1000, &mut fact).is_err());
    assert_eq!(lvfs.syncs, 0);
}

#[test]
fn stream_requires_directional_permission_and_stream() {
    let _serial = serial();
    let check = |scopes: Vec<(&'static str, PermMask)>| -> (ExportSession, Session, RecordingVfs<SimpleVfs>, [u8; 8]) {
        let (mut srv, mut cli) = new_session();
        srv.set_quota_table(Arc::new(PrincipalMeterTable::new()));
        srv.set_rbac_policy(build_policy(7, 1001, &scopes));
        srv.set_verified_identity(policy_identity(1001, 7)).unwrap();
        let mut svfs = SimpleVfs::new();
        svfs.add_file(b"stream", b"abcdef");
        let mut vfs = RecordingVfs::new(svfs);
        let (_, root_h) = attach_vfs(&mut cli, &mut srv, &mut vfs, b"glenda", &Exts::default(), 1000);
        (srv, cli, vfs, root_h)
    };

    let (mut srv, mut cli, mut vfs, root_h) = check(vec![
        ("/", PermMask::WALK),
        ("/stream", PermMask::WALK | PermMask::READ | PermMask::WRITE),
    ]);
    let w = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"stream"], 1000);
    let deny = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        3,
        w.handle,
        1,
        msg::STREAM_OPEN_READ,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert_error(&deny, b"permission denied");
    assert_eq!(vfs.reads, 0);
    assert_eq!(vfs.writes, 0);

    let (mut srv, mut cli, mut vfs, root_h) = check(vec![
        ("/", PermMask::WALK),
        ("/stream", PermMask::WALK | PermMask::READ | PermMask::STREAM),
    ]);
    let w = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"stream"], 1000);
    let ropen = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        3,
        w.handle,
        1,
        msg::STREAM_OPEN_READ,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert!(matches!(ropen.msg, Msg::Rstream { .. }));
    let rdata = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        4,
        w.handle,
        1,
        msg::STREAM_DATA,
        0,
        3,
        Vec::new(),
        1000,
    );
    match rdata.msg {
        Msg::Rstream { data, .. } => assert_eq!(data, b"abc"),
        other => panic!("expected Rstream, got {other:?}"),
    }
    let wopen = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        5,
        w.handle,
        2,
        msg::STREAM_OPEN_WRITE,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert_error(&wopen, b"permission denied");
    assert_eq!(vfs.writes, 0);

    let (mut srv, mut cli, mut vfs, root_h) = check(vec![
        ("/", PermMask::WALK),
        ("/stream", PermMask::WALK | PermMask::WRITE | PermMask::STREAM),
    ]);
    let w = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"stream"], 1000);
    let ropen = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        3,
        w.handle,
        1,
        msg::STREAM_OPEN_READ,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert_error(&ropen, b"permission denied");
    let wopen = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        4,
        w.handle,
        2,
        msg::STREAM_OPEN_WRITE,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert!(matches!(wopen.msg, Msg::Rstream { .. }));
    let wdata = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        5,
        w.handle,
        2,
        msg::STREAM_DATA,
        0,
        3,
        b"XYZ".to_vec(),
        1000,
    );
    assert!(matches!(wdata.msg, Msg::Rstream { .. }));
    assert_eq!(vfs.reads, 0);

    let (mut srv, mut cli, mut vfs, root_h) =
        check(vec![("/", PermMask::WALK), ("/stream", PermMask::WALK | PermMask::STREAM)]);
    let w = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"stream"], 1000);
    let deny_r = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        3,
        w.handle,
        1,
        msg::STREAM_OPEN_READ,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert_error(&deny_r, b"permission denied");
    let deny_w = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        4,
        w.handle,
        2,
        msg::STREAM_OPEN_WRITE,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert_error(&deny_w, b"permission denied");
}

#[test]
fn stream_permissions_offsets_resume_and_volatility_classes() {
    let _serial = serial();
    let slash = devroot_slash();
    let mut dvfs = ChanVfs::standalone(slash, false).expect("devroot vfs");
    let droot = dvfs.attach_fid(1, b"").expect("root");
    let dev = dvfs.walk_fid(1, &droot, 2, b"dev").expect("dev");
    let cons = dvfs.walk_fid(2, &dev, 3, b"cons").expect("cons");
    assert_eq!(dvfs.volatility_fid_state(3), VolatilityClass::Immutable);
    assert_eq!(dvfs.volatility_fid_state(2), VolatilityClass::Volatile);
    assert_eq!(dvfs.volatility_fid_state(99), VolatilityClass::Volatile);
    let _ = cons;

    let backend = MockBackend::new();
    let mut mvfs = vfs_over(&backend, true);
    let mroot = mvfs.attach_fid(1, b"").expect("mroot");
    let mfile = mvfs.walk_fid(1, &mroot, 2, b"file").expect("mfile");
    let mdir = mvfs.walk_fid(1, &mroot, 3, b"dir").expect("mdir");
    assert_eq!(mvfs.volatility_fid_state(2), VolatilityClass::Volatile);
    assert_eq!(mvfs.volatility_fid_state(3), VolatilityClass::Volatile);
    assert_eq!(mvfs.volatility_fid_state(99), VolatilityClass::Volatile);
    let _ = (mfile, mdir);

    let (mut srv, mut cli) = new_session();
    let mut svfs = SimpleVfs::new();
    svfs.add_file(b"stream", b"abcdefgh");
    let mut vfs = RecordingVfs::new(svfs);
    let (_, root_h) = attach_vfs(&mut cli, &mut srv, &mut vfs, b"glenda", &Exts::default(), 1000);
    let w = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"stream"], 1000);
    let open = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        3,
        w.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: OREAD as u8 },
        1000,
    );
    assert!(matches!(open.msg, Msg::Ropen { .. }));
    let sopen = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        4,
        w.handle,
        1,
        msg::STREAM_OPEN_READ,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert!(matches!(sopen.msg, Msg::Rstream { .. }));
    let d1 = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        5,
        w.handle,
        1,
        msg::STREAM_DATA,
        0,
        4,
        Vec::new(),
        1000,
    );
    match d1.msg {
        Msg::Rstream { stream_id, data, .. } => {
            assert_eq!(stream_id, 1);
            assert_eq!(data, b"abcd");
        }
        other => panic!("expected Rstream, got {other:?}"),
    }
    let fin = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        6,
        w.handle,
        1,
        msg::STREAM_FIN,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert!(matches!(fin.msg, Msg::Rstream { .. }));
    let resume = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        7,
        w.handle,
        2,
        msg::STREAM_OPEN_READ,
        2,
        0,
        Vec::new(),
        1000,
    );
    assert!(matches!(resume.msg, Msg::Rstream { .. }));
    let d2 = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        8,
        w.handle,
        2,
        msg::STREAM_DATA,
        2,
        3,
        Vec::new(),
        1000,
    );
    match d2.msg {
        Msg::Rstream { data, .. } => assert_eq!(data, b"cde"),
        other => panic!("expected Rstream, got {other:?}"),
    }
    let fin2 = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        9,
        w.handle,
        2,
        msg::STREAM_FIN,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert!(matches!(fin2.msg, Msg::Rstream { .. }));

    let ww = walk_vfs(&mut cli, &mut srv, &mut vfs, 10, 1, root_h, 3, &[b"stream"], 1000);
    let wopen = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        11,
        ww.handle,
        &Exts::default(),
        &Msg::Topen { fid: 3, mode: OWRITE as u8 },
        1000,
    );
    assert!(matches!(wopen.msg, Msg::Ropen { .. }));
    let ws = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        12,
        ww.handle,
        3,
        msg::STREAM_OPEN_WRITE,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert!(matches!(ws.msg, Msg::Rstream { .. }));
    let wd1 = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        13,
        ww.handle,
        3,
        msg::STREAM_DATA,
        0,
        3,
        b"XYZ".to_vec(),
        1000,
    );
    assert!(matches!(wd1.msg, Msg::Rstream { .. }));
    let wd2 = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        14,
        ww.handle,
        3,
        msg::STREAM_DATA,
        3,
        2,
        b"12".to_vec(),
        1000,
    );
    assert!(matches!(wd2.msg, Msg::Rstream { .. }));
    let bad = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        15,
        ww.handle,
        3,
        msg::STREAM_DATA,
        10,
        1,
        b"Q".to_vec(),
        1000,
    );
    assert_error(&bad, b"stream write cursor mismatch");
    let wfin = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        16,
        ww.handle,
        3,
        msg::STREAM_FIN,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert!(matches!(wfin.msg, Msg::Rstream { .. }));

    let wr = walk_vfs(&mut cli, &mut srv, &mut vfs, 17, 1, root_h, 4, &[b"stream"], 1000);
    let ropen = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        18,
        wr.handle,
        &Exts::default(),
        &Msg::Topen { fid: 4, mode: OREAD as u8 },
        1000,
    );
    assert!(matches!(ropen.msg, Msg::Ropen { .. }));
    let rd = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TREAD,
        19,
        ropen.handle,
        &Exts::default(),
        &Msg::Tread { fid: 4, offset: 0, count: 16 },
        1000,
    );
    match rd.msg {
        Msg::Rread { data } => assert_eq!(data, b"XYZ12fgh"),
        other => panic!("expected Rread, got {other:?}"),
    }
}

// ---------------------------------------------------------------------------
// Certified authority checks and telemetry projection
// ---------------------------------------------------------------------------

struct CertifiedAuthority {
    alive: AtomicBool,
    allow_permits: AtomicBool,
    policy: Option<RbacPolicyHandle>,
    bases: Mutex<Vec<(String, Vec<u8>)>>,
}

impl CertifiedAuthority {
    fn clear_bases(&self) {
        self.bases.lock().unwrap_or_else(|p| p.into_inner()).clear();
    }

    fn bases(&self) -> Vec<(String, Vec<u8>)> {
        self.bases.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }
}

fn msg_kind(msg: &Msg) -> &'static str {
    match msg {
        Msg::Tattach { .. } => "attach",
        Msg::Twalk { .. } => "walk",
        Msg::Topen { .. } => "open",
        Msg::Tread { .. } => "read",
        Msg::Twrite { .. } => "write",
        Msg::Tstat { .. } => "stat",
        Msg::Twstat { .. } => "wstat",
        Msg::Tcreate { .. } => "create",
        Msg::Tremove { .. } => "remove",
        Msg::Tclunk { .. } => "clunk",
        Msg::Tflush { .. } => "flush",
        Msg::Tsync { .. } => "sync",
        Msg::Tstream { .. } => "stream",
        _ => "other",
    }
}

impl ExportAuthority for CertifiedAuthority {
    fn current(&self, binding: &CertifiedExport) -> bool {
        binding.origin == Principal::User(binding.leaf.domain, uid(WIDE))
            && binding.leaf.serial.get() == WIDE
            && binding.user == b"ada"
            && self.alive.load(Ordering::Acquire)
    }

    fn permits(&self, _binding: &CertifiedExport, base: &[u8], msg: &Msg) -> bool {
        self.bases
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push((msg_kind(msg).to_string(), base.to_vec()));
        self.allow_permits.load(Ordering::Acquire) && base.starts_with(b"/") && !base.contains(&0)
    }

    fn policy(&self) -> Option<RbacPolicyHandle> {
        self.policy.clone()
    }
}

fn certified_session(
    offer: FeatureMask,
) -> (ExportSession, Session, Arc<CertifiedAuthority>, [u8; 32]) {
    let seed = &SEED;
    let pin = RootPin {
        domain: Domain::from_name("test"),
        key: AuthorityKey {
            issuer_id: IssuerId::new([1; 16]).unwrap(),
            kid: KeyId::new(5).unwrap(),
            ed25519_pub: DalekEd25519.pubkey_from_seed(seed),
        },
    };
    let domain = pin.domain;
    let user_uid = uid(WIDE);
    let groups = IdSet64::from_sorted_unique(&[WIDE]).unwrap();
    let fields = CertificateFields {
        reference: CertificateRef {
            domain,
            issuer_id: pin.key.issuer_id,
            serial: Serial::new(WIDE).unwrap(),
        },
        issuer_kid: pin.key.kid,
        subject: Subject::User(user_uid),
        static_x25519_pub: [15; 32],
        beacon_signing_pub: DalekEd25519.pubkey_from_seed(&[9; 32]),
        valid_from: 1,
        expires: 9,
    };
    let parsed =
        ParsedCredential::new(BundledCertificate::sign(fields, &groups, seed).unwrap(), None)
            .unwrap();
    let list = CrlFields { seq: 1, min_valid_epoch: 1, current_epoch: 9 }
        .sign(&pin, &IdSet64::new(), &[], seed)
        .unwrap();
    let state = CrlState::restore(VerifiedCrl::verify(&list, &pin, 100).unwrap());
    let peer =
        parsed.verify(&pin, &fields.static_x25519_pub, 9, &state.fresh(100).unwrap()).unwrap();
    let users = b"4294967297:ada::\ng4294967297:import::\n";
    let sig = directory::sign(&pin, 1, users, seed).unwrap();
    let labels = VerifiedLabels::verify_users(&pin, "test", &sig, users, 1).unwrap();
    let limits = PolicyLimits { image_bytes: 4096, referenced_bytes: 4096, sets: GROUP_LIMITS };
    let image = MemberPolicy {
        domain,
        sequence: WIDE,
        issued_epoch: 1,
        min_valid_epoch: 1,
        providers: vec![MemberProvider {
            slot: 0,
            origin: domain,
            enabled: true,
            ceiling: groups.clone(),
        }],
        mappings: vec![Mapping {
            slot: 0,
            uid: user_uid,
            mapped_uid: user_uid,
            projected: groups.clone(),
        }],
        projections: vec![],
    }
    .sign(&labels, seed, limits)
    .unwrap();
    let verified_policy = labels.verify_policy(&image, 9, 1, limits).unwrap();
    let effective = verified_policy.resolve(0, &peer).unwrap();
    let token = [7; 32];
    let mut frame = vec![0; groups.encoded_len().unwrap()];
    groups.encode_into(&mut frame).unwrap();
    let mut grant = vec![0; 144];
    grant[..8].copy_from_slice(b"R9GRANT\0");
    grant[8..12].copy_from_slice(&(144 + frame.len() as u32).to_le_bytes());
    grant[12] = 3;
    grant[14] = 9;
    grant[16..32].copy_from_slice(&domain.0);
    grant[32..48].copy_from_slice(pin.key.issuer_id.as_bytes());
    grant[48..56].copy_from_slice(&WIDE.to_le_bytes());
    grant[56..64].copy_from_slice(&WIDE.to_le_bytes());
    grant[64..80].copy_from_slice(&domain.0);
    let mut h = Blake3::new();
    h.update(b"r9 mesh groups\0");
    h.update(&domain.0);
    h.update(&frame);
    grant[80..112].copy_from_slice(&h.finalize());
    grant[112..].copy_from_slice(&token);
    grant.extend_from_slice(&frame);
    let policy = build_policy_domain(7, WIDE, domain.0, &[("/", PermMask::ALL_V1)]);
    let (mut server, client) = if offer == 0 { new_session() } else { new_feature_session(offer) };
    server.set_quota_table(Arc::new(PrincipalMeterTable::new()));
    server.set_peer(Some(fields.node_id().0), Some(token));
    let authority = Arc::new(CertifiedAuthority {
        alive: AtomicBool::new(true),
        allow_permits: AtomicBool::new(true),
        policy: Some(Arc::clone(&policy)),
        bases: Mutex::new(Vec::new()),
    });
    server.bind_certified(&peer, &effective, &grant, authority.clone()).unwrap();
    (server, client, authority, token)
}

#[test]
fn special_paths_recheck_certified_before_effect() {
    let _serial = serial();
    let (mut srv, mut cli, authority, token) = certified_session(0);
    assert!(srv.is_certified_export());
    assert_eq!(srv.verified_identity().unwrap().policy_seq, 7);
    let mut svfs = SimpleVfs::new();
    svfs.add_file(b"file", b"contents");
    let mut vfs = RecordingVfs::new(svfs);
    let cap = Exts { cap_token: Some(&token), ..Exts::default() };
    let (_, root_h) = attach_vfs(&mut cli, &mut srv, &mut vfs, b"ada", &cap, 1000);
    let w = walk_vfs(&mut cli, &mut srv, &mut vfs, 2, 1, root_h, 2, &[b"file"], 1000);
    assert!(matches!(w.msg, Msg::Rwalk { .. }));
    let list = authority.bases();
    assert!(list.iter().any(|(kind, base)| kind == "attach" && base == b"/"));
    assert!(
        list.iter().all(|(_, base)| base.starts_with(b"/") && !base.contains(&0)),
        "authority saw non-export-relative base: {list:?}"
    );

    authority.clear_bases();
    let stat = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TSTAT,
        3,
        w.handle,
        &Exts::default(),
        &Msg::Tstat { fid: 2 },
        1000,
    );
    assert!(matches!(stat.msg, Msg::Rstat { .. }));
    assert!(authority.bases().iter().any(|(kind, base)| kind == "stat" && base == b"/file"));

    let open = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TOPEN,
        4,
        w.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: ORDWR as u8 },
        1000,
    );
    assert!(matches!(open.msg, Msg::Ropen { .. }));
    let write = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWRITE,
        5,
        open.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"new".to_vec() },
        1000,
    );
    assert!(matches!(write.msg, Msg::Rwrite { count: 3 }));
    assert!(authority.bases().iter().any(|(kind, base)| kind == "write" && base == b"/file"));

    let rename = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWSTAT,
        6,
        open.handle,
        &Exts::default(),
        &Msg::Twstat { fid: 2, stat: wstat_record(b"renamed", u32::MAX, 8, b"", b"", b"") },
        1000,
    );
    assert!(matches!(rename.msg, Msg::Rwstat));
    assert!(authority.bases().iter().any(|(kind, base)| kind == "wstat" && base == b"/file"));
    authority.clear_bases();
    let stat_renamed = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TSTAT,
        7,
        open.handle,
        &Exts::default(),
        &Msg::Tstat { fid: 2 },
        1000,
    );
    assert!(matches!(stat_renamed.msg, Msg::Rstat { .. }));
    assert!(
        authority.bases().iter().any(|(kind, base)| kind == "stat" && base == b"/renamed"),
        "renamed FID rechecked against new export-relative path: {:?}",
        authority.bases()
    );

    // Certified special paths recheck authority before effects.
    let stream = stream_rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        8,
        open.handle,
        1,
        msg::STREAM_OPEN_READ,
        0,
        0,
        Vec::new(),
        1000,
    );
    assert!(matches!(stream.msg, Msg::Rstream { .. }));
    assert!(authority.bases().iter().any(|(kind, base)| kind == "stream" && base == b"/renamed"));

    // Certified fenced sync rechecks authority before the durable hook.
    let (mut csrv, mut ccli, cauth, ctoken) = certified_session(FEAT_BURST_FENCED_WRITES);
    let clease = Arc::new(FakeLease::new());
    csrv.set_lease(clease, 1, test_clock);
    let mut csvfs = RecordingVfs::new(SimpleVfs::new());
    csvfs.force_class = Some(VolatilityClass::Leased);
    csvfs.inner_mut().add_file(b"file", b"data");
    let ccap = Exts { cap_token: Some(&ctoken), ..Exts::default() };
    let (_, croot_h) = attach_vfs(&mut ccli, &mut csrv, &mut csvfs, b"ada", &ccap, 1000);
    let cw = walk_vfs(&mut ccli, &mut csrv, &mut csvfs, 2, 1, croot_h, 2, &[b"file"], 1000);
    let copen = rpc(
        &mut ccli,
        &mut csrv,
        &mut csvfs,
        wire::TOPEN,
        3,
        cw.handle,
        &Exts::default(),
        &Msg::Topen { fid: 2, mode: OWRITE as u8 },
        1000,
    );
    assert!(matches!(copen.msg, Msg::Ropen { .. }));
    let cgen = csrv.fid_lease_info(2).expect("certified write lease").0;
    cauth.clear_bases();
    let csync = rpc(
        &mut ccli,
        &mut csrv,
        &mut csvfs,
        wire::TSYNC,
        4,
        copen.handle,
        &Exts::default(),
        &Msg::Tsync { lease_generation: cgen },
        1000,
    );
    assert_eq!(csync.typ, wire::RSYNC);
    assert_eq!(csvfs.syncs, 1);
    assert!(cauth.bases().iter().any(|(kind, base)| kind == "sync" && base == b"/file"));
    cauth.allow_permits.store(false, Ordering::SeqCst);
    let csync_denied = rpc(
        &mut ccli,
        &mut csrv,
        &mut csvfs,
        wire::TSYNC,
        5,
        copen.handle,
        &Exts::default(),
        &Msg::Tsync { lease_generation: cgen },
        1000,
    );
    assert_error(&csync_denied, b"certified scope refused");
    assert_eq!(csvfs.syncs, 1);

    // Deny at the authority: every special path fails without a backend effect.
    authority.allow_permits.store(false, Ordering::SeqCst);
    let writes = vfs.writes;
    let wstats = vfs.wstats;
    let removes = vfs.removes;
    let creates = vfs.creates;
    let reads = vfs.reads;
    let syncs = vfs.syncs;
    let deny_write = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWRITE,
        10,
        open.handle,
        &Exts::default(),
        &Msg::Twrite { fid: 2, offset: 0, data: b"x".to_vec() },
        1000,
    );
    assert_error(&deny_write, b"certified scope refused");
    let deny_wstat = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TWSTAT,
        11,
        open.handle,
        &Exts::default(),
        &Msg::Twstat { fid: 2, stat: wstat_record(b"", 0o600, 8, b"", b"", b"") },
        1000,
    );
    assert_error(&deny_wstat, b"certified scope refused");
    let deny_create = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TCREATE,
        14,
        root_h,
        &Exts::default(),
        &Msg::Tcreate { fid: 1, name: b"created".to_vec(), perm: 0o644, mode: OWRITE as u8 },
        1000,
    );
    assert_error(&deny_create, b"certified scope refused");
    assert_eq!(vfs.writes, writes);
    assert_eq!(vfs.wstats, wstats);
    assert_eq!(vfs.creates, creates);
    assert_eq!(vfs.reads, reads);
    assert_eq!(vfs.syncs, syncs);
    let deny_remove = rpc(
        &mut cli,
        &mut srv,
        &mut vfs,
        wire::TREMOVE,
        15,
        open.handle,
        &Exts::default(),
        &Msg::Tremove { fid: 2 },
        1000,
    );
    assert_error(&deny_remove, b"certified scope refused");
    assert_eq!(vfs.removes, removes);

    // Tstream certification failure is a protocol rejection before any read.
    let deny_stream_msg = Msg::Tstream {
        fid_handle: root_h,
        stream_id: 2,
        flags: msg::STREAM_OPEN_READ,
        offset: 0,
        count: 0,
        data: Vec::new(),
    };
    let mut deny_stream_packet = cli
        .seal_lane(
            MeshLane::BulkPage,
            wire::TSTREAM,
            16,
            root_h,
            &Exts::default(),
            &body(&deny_stream_msg),
            1000,
        )
        .unwrap();
    let mut fact = MockFactotum;
    assert!(srv.handle_packet(&mut deny_stream_packet, &mut vfs, 1000, &mut fact).is_err());
    assert_eq!(vfs.reads, reads);

    // Revoking current() fails the packet before dispatch.
    authority.alive.store(false, Ordering::SeqCst);
    let msg = Msg::Tstat { fid: 1 };
    let mut packet =
        cli.seal(wire::TSTAT, 17, root_h, &Exts::default(), &body(&msg), 1000).unwrap();
    let mut fact = MockFactotum;
    assert!(srv.handle_packet(&mut packet, &mut vfs, 1000, &mut fact).is_err());
}

struct StatsRowGuard(u32);

impl Drop for StatsRowGuard {
    fn drop(&mut self) {
        port::mesh::unregister_stats_connection(self.0);
    }
}

fn register_stats_row(conv: u32, owner: OwnerKind, principal: Option<Uid>) -> StatsRowGuard {
    let mut reg = MeshStatsRegistration::new(conv, [conv as u8; 16], owner, 0, principal);
    reg.active_lanes = 0x07;
    reg.hop_count_est = 1;
    port::mesh::register_stats_connection(reg).expect("register stats row");
    StatsRowGuard(conv)
}

fn telemetry_caller(uid_value: u64, seq: u64) -> MeshStatsCaller {
    MeshStatsCaller::verified(VerifiedIdentity::domain_member(
        0,
        uid(uid_value),
        uid(uid_value),
        seq,
    ))
}

fn telemetry_policy(uid_value: u64, seq: u64, extra: PermMask) -> RbacPolicyHandle {
    let base = PermMask::WALK.union(PermMask::READ).union(PermMask::STAT);
    build_policy(seq, uid_value, &[("/", base), ("/net/mesh", base.union(extra))])
}

fn telemetry_vfs(
    root: &str,
    caller: &MeshStatsCaller,
    policy: RbacPolicyHandle,
) -> MeshNamespaceVfs {
    let cfg = export_config("alice", root, ExportMode::ReadOnly, TelemetryMode::Mesh);
    let inner = reconstruct_chan_vfs(&cfg, &empty_blueprint()).expect("telemetry ChanVfs");
    MeshNamespaceVfs::new(inner, caller.clone(), Some(policy))
}

fn read_mesh_stats(vfs: &mut MeshNamespaceVfs, root: &str) -> Result<Vec<u8>, &'static str> {
    let r = vfs.attach_fid(1, b"")?;
    let mesh_fid = if root == "/" {
        let net = vfs.walk_fid(1, &r, 2, b"net")?;
        vfs.walk_fid(2, &net, 3, b"mesh")?
    } else {
        vfs.walk_fid(1, &r, 2, b"mesh")?
    };
    let parent = if root == "/" { 3 } else { 2 };
    let stats_fid = parent + 1;
    let stats = vfs.walk_fid(parent, &mesh_fid, stats_fid, b"stats")?;
    vfs.open_fid(stats_fid, &stats, OREAD as u8, OpenFormat::BINARY_V1)?;
    vfs.read_fid(stats_fid, &stats, 0, 4096, OpenFormat::BINARY_V1)
}

#[test]
fn telemetry_none_never_shadows_real_net_mesh() {
    let _serial = serial();
    let slash = devroot_slash();
    let cfg = export_config("alice", "/", ExportMode::ReadOnly, TelemetryMode::None);
    let mut vfs = reconstruct_mapped_export_vfs_with(&cfg, &empty_blueprint(), None, None)
        .expect("none factory");
    let root = vfs.attach_fid(1, b"").expect("root");
    let net = vfs.walk_fid(1, &root, 2, b"net").expect("real net");
    let mesh = vfs.walk_fid(2, &net, 3, b"mesh").expect("real mesh");
    assert!(mesh.path < (1u64 << 63), "telemetry=none inserted synthetic qid");
    let marker = vfs.walk_fid(3, &mesh, 4, b"marker").expect("real marker");
    vfs.open_fid(4, &marker, OREAD as u8, OpenFormat::Ascii).expect("open marker");
    assert_eq!(
        vfs.read_fid(4, &marker, 0, 64, OpenFormat::Ascii).expect("read marker"),
        REAL_MESH_MARKER
    );
    assert!(vfs.walk_fid(3, &mesh, 5, b"stats").is_err(), "real mesh has no stats");
    namec::close_chan(&slash);
}

#[test]
fn telemetry_mesh_registers_owner_and_is_read_only_under_export_policy() {
    let _serial = serial();
    devroot::mount_initrd(image()).expect("mount_initrd");
    let _rows = [
        register_stats_row(40, OwnerKind::DomainMemberUid { uid: uid(1001) }, Some(uid(1001))),
        register_stats_row(41, OwnerKind::DomainMemberUid { uid: uid(1002) }, Some(uid(1002))),
        register_stats_row(42, OwnerKind::DomainMemberUid { uid: uid(1003) }, Some(uid(1003))),
    ];
    for root in ["/", "/net"] {
        let owner_caller = telemetry_caller(1001, 21);
        let owner_policy = telemetry_policy(1001, 21, PermMask::EMPTY);
        let mut vfs = telemetry_vfs(root, &owner_caller, owner_policy);
        assert_eq!(vfs.caller(), &owner_caller);
        let bytes = read_mesh_stats(&mut vfs, root).expect("owner stats read");
        assert_eq!(bytes.len(), R9MS_LEN, "owner sees only own row ({root})");
        assert_eq!(decode_r9ms(&bytes).unwrap().conv_id, 40);

        let other_caller = telemetry_caller(1002, 21);
        let other_policy = telemetry_policy(1002, 21, PermMask::EMPTY);
        let mut other_vfs = telemetry_vfs(root, &other_caller, other_policy);
        let bytes = read_mesh_stats(&mut other_vfs, root).expect("other owner stats read");
        assert_eq!(decode_r9ms(&bytes).unwrap().conv_id, 41);

        let audit_caller = telemetry_caller(1003, 21);
        let audit_policy = telemetry_policy(1003, 21, PermMask::DELEGATE);
        let mut audit_vfs = telemetry_vfs(root, &audit_caller, audit_policy);
        let bytes = read_mesh_stats(&mut audit_vfs, root).expect("auditor stats read");
        assert_eq!(bytes.len(), 3 * R9MS_LEN, "auditor sees all rows ({root})");
        let ids: Vec<u32> =
            bytes.chunks_exact(R9MS_LEN).map(|c| decode_r9ms(c).unwrap().conv_id).collect();
        assert_eq!(ids, vec![40, 41, 42]);

        // Per-connection visibility obeys the same exporter caller policy.
        let mut owner_vfs =
            telemetry_vfs(root, &owner_caller, telemetry_policy(1001, 21, PermMask::EMPTY));
        let r = owner_vfs.attach_fid(1, b"").unwrap();
        let mesh_fid = if root == "/" {
            let net = owner_vfs.walk_fid(1, &r, 2, b"net").unwrap();
            owner_vfs.walk_fid(2, &net, 3, b"mesh").unwrap()
        } else {
            owner_vfs.walk_fid(1, &r, 2, b"mesh").unwrap()
        };
        let parent = if root == "/" { 3 } else { 2 };
        assert!(owner_vfs.walk_fid(parent, &mesh_fid, 6, b"40").is_ok());
        assert!(owner_vfs.walk_fid(parent, &mesh_fid, 7, b"41").is_err());
        assert!(owner_vfs.walk_fid(parent, &mesh_fid, 8, b"ctl").is_err());
        assert!(owner_vfs.walk_fid(parent, &mesh_fid, 9, b"marker").is_err());

        // Deny READ while keeping WALK/STAT.
        let deny_caller = telemetry_caller(1004, 21);
        let deny_policy = build_policy(
            21,
            1004,
            &[
                ("/", PermMask::WALK.union(PermMask::STAT)),
                ("/net/mesh", PermMask::WALK.union(PermMask::STAT)),
            ],
        );
        let mut deny_vfs = telemetry_vfs(root, &deny_caller, deny_policy);
        let r = deny_vfs.attach_fid(1, b"").unwrap();
        let mesh_fid = if root == "/" {
            let net = deny_vfs.walk_fid(1, &r, 2, b"net").unwrap();
            deny_vfs.walk_fid(2, &net, 3, b"mesh").unwrap()
        } else {
            deny_vfs.walk_fid(1, &r, 2, b"mesh").unwrap()
        };
        let parent = if root == "/" { 3 } else { 2 };
        let stats = deny_vfs.walk_fid(parent, &mesh_fid, 4, b"stats").unwrap();
        assert_eq!(
            deny_vfs.open_fid(4, &stats, OREAD as u8, OpenFormat::BINARY_V1),
            Err("permission denied")
        );
        let stat = deny_vfs.stat_fid(4, &stats).expect("Tstat uses STAT");
        assert_eq!(parse_stat_name(&stat).as_deref(), Some(b"stats".as_slice()));
        assert!(deny_vfs.write_fid(4, &stats, 0, b"x").is_err());

        // No WALK on /net/mesh hides the synthetic mesh.
        let nowalk_caller = telemetry_caller(1005, 21);
        let nowalk_policy = build_policy(
            21,
            1005,
            &[("/", PermMask::WALK), ("/net/mesh", PermMask::READ.union(PermMask::STAT))],
        );
        let mut nowalk_vfs = telemetry_vfs(root, &nowalk_caller, nowalk_policy);
        let r = nowalk_vfs.attach_fid(1, b"").unwrap();
        if root == "/" {
            let net = nowalk_vfs.walk_fid(1, &r, 2, b"net").unwrap();
            let err = nowalk_vfs.walk_fid(2, &net, 3, b"mesh").err();
            assert_eq!(err, Some("permission denied"));
        } else {
            assert_eq!(nowalk_vfs.walk_fid(1, &r, 2, b"mesh").err(), Some("permission denied"));
        }

        // No policy means the projection refuses closed.
        let cfg = export_config("alice", root, ExportMode::ReadOnly, TelemetryMode::Mesh);
        let inner = reconstruct_chan_vfs(&cfg, &empty_blueprint()).unwrap();
        let mut nopolicy = MeshNamespaceVfs::new(inner, owner_caller.clone(), None);
        let r = nopolicy.attach_fid(1, b"").unwrap();
        if root == "/" {
            let net = nopolicy.walk_fid(1, &r, 2, b"net").unwrap();
            assert!(nopolicy.walk_fid(2, &net, 3, b"mesh").is_err());
        } else {
            assert!(nopolicy.walk_fid(1, &r, 2, b"mesh").is_err());
        }
    }

    // Factory path for telemetry=mesh uses the supplied caller/policy.
    let caller = telemetry_caller(1001, 21);
    let policy = telemetry_policy(1001, 21, PermMask::EMPTY);
    let cfg = export_config("alice", "/", ExportMode::ReadOnly, TelemetryMode::Mesh);
    let mut vfs = reconstruct_mapped_export_vfs_with(
        &cfg,
        &empty_blueprint(),
        Some(caller.clone()),
        Some(policy),
    )
    .expect("mesh factory");
    let root = vfs.attach_fid(1, b"").unwrap();
    let net = vfs.walk_fid(1, &root, 2, b"net").unwrap();
    let mesh = vfs.walk_fid(2, &net, 3, b"mesh").unwrap();
    let stats = vfs.walk_fid(3, &mesh, 4, b"stats").unwrap();
    vfs.open_fid(4, &stats, OREAD as u8, OpenFormat::BINARY_V1).unwrap();
    let bytes = vfs.read_fid(4, &stats, 0, 4096, OpenFormat::BINARY_V1).unwrap();
    assert_eq!(decode_r9ms(&bytes).unwrap().conv_id, 40);
    assert!(vfs.walk_fid(3, &mesh, 5, b"marker").is_err());

    // register_connection uses the decorator caller basis and registers rows.
    let backend_policy = telemetry_policy(1001, 21, PermMask::EMPTY);
    let mut reg_vfs = telemetry_vfs("/", &caller, backend_policy);
    let reg = MeshStatsRegistration::new(
        43,
        [43; 16],
        OwnerKind::DomainMemberUid { uid: uid(1001) },
        0,
        Some(uid(1001)),
    );
    reg_vfs.register_connection(reg).expect("register connection through decorator");
    let _guard43 = StatsRowGuard(43);
    let bytes = read_mesh_stats(&mut reg_vfs, "/").expect("read after register");
    assert!(bytes.chunks_exact(R9MS_LEN).any(|c| decode_r9ms(c).unwrap().conv_id == 43));
}

#[test]
fn telemetry_mutation_paths_refuse_and_no_synthetic_ctl() {
    let _serial = serial();
    let caller = telemetry_caller(1001, 22);
    let policy_base = PermMask::ALL_V1;
    let policy = build_policy(22, 1001, &[("/", policy_base), ("/net/mesh", policy_base)]);
    let backend = MockBackend::new();
    let inner = ChanVfs::standalone(backend.attach(), true).expect("mock ChanVfs");
    let mut vfs = MeshNamespaceVfs::new(inner, caller, Some(policy));
    let r = vfs.attach_fid(1, b"").expect("root");
    let net = vfs.walk_fid(1, &r, 2, b"net").expect("synthetic net");
    assert!(vfs.is_synthetic_fid(2));
    let mesh = vfs.walk_fid(2, &net, 3, b"mesh").expect("synthetic mesh");
    assert!(vfs.is_synthetic_fid(3));
    assert!(vfs.walk_fid(3, &mesh, 4, b"ctl").is_err(), "synthetic #m/ctl must not exist");
    let stats = vfs.walk_fid(3, &mesh, 5, b"stats").expect("synthetic stats");
    assert!(vfs.is_synthetic_fid(5));
    assert!(!vfs.inner().contains_fid(5));

    let stats2 = vfs.walk_fid(3, &mesh, 6, b"stats").expect("stats 2");
    assert_eq!(
        vfs.open_fid(6, &stats2, (OWRITE | OTRUNC) as u8, OpenFormat::BINARY_V1),
        Err("mesh: synthetic mesh namespace is read-only")
    );
    vfs.open_fid(5, &stats, OREAD as u8, OpenFormat::BINARY_V1).expect("open stats read");
    assert_eq!(
        vfs.write_fid(5, &stats, 0, b"x"),
        Err("mesh: synthetic mesh namespace is read-only")
    );
    assert_eq!(
        vfs.wstat_fid(5, &stats, &wstat_record(b"", 0o600, u64::MAX, b"", b"", b"")),
        Err("mesh: synthetic mesh namespace is read-only")
    );
    assert_eq!(vfs.sync_fid(5, &stats), Err("mesh: sync unsupported"));
    assert_eq!(
        vfs.create_fid(3, &mesh, b"x", 0o644, OWRITE as u8, OpenFormat::Ascii).err(),
        Some("mesh: synthetic mesh namespace is read-only")
    );
    assert_eq!(
        vfs.create_fid(2, &net, b"mesh", 0o644, OWRITE as u8, OpenFormat::Ascii).err(),
        Some("mesh: synthetic mesh namespace is read-only")
    );
    let stats3 = vfs.walk_fid(3, &mesh, 7, b"stats").expect("stats 3");
    assert_eq!(vfs.remove_fid(7, &stats3), Err("mesh: synthetic mesh namespace is read-only"));
    assert!(!vfs.contains_fid(7));
    let gone = vfs.walk_fid(3, &mesh, 8, b"stats").expect("stats after remove");
    vfs.open_fid(8, &gone, OREAD as u8, OpenFormat::BINARY_V1)
        .expect("synthetic mesh survives clunk/remove refusal");
    assert_eq!(backend.state().mutations, 0);
    assert_eq!(backend.state().writes, 0);
    assert_eq!(backend.state().wstats, 0);
    assert_eq!(backend.state().removes, 0);
    assert_eq!(backend.state().syncs, 0);

    // Reserved synthetic qid collisions are rejected on attach and walk.
    const VNET_NET: u64 = 1 << 63;
    const VNET_MESH: u64 = VNET_NET | 1;
    const VNET_STATS: u64 = VNET_NET | 2;
    let collision_policy =
        build_policy(23, 1001, &[("/", PermMask::ALL_V1), ("/net/mesh", PermMask::ALL_V1)]);
    let backend_root = MockBackend::with_root_qid(VNET_MESH);
    let inner_root = ChanVfs::standalone(backend_root.attach(), true).expect("collision vfs root");
    let mut vfs_root = MeshNamespaceVfs::new(
        inner_root,
        telemetry_caller(1001, 23),
        Some(collision_policy.clone()),
    );
    assert_eq!(vfs_root.attach_fid(1, b"").err(), Some("mesh: reserved synthetic qid collision"));
    assert!(!vfs_root.contains_fid(1));
    assert!(!vfs_root.inner().contains_fid(1));

    let backend_walk = MockBackend::new();
    {
        let mut st = backend_walk.state();
        st.walk_collision_name = Some(b"file".to_vec());
        st.walk_collision_qid = Some(Qid { path: VNET_STATS, vers: 0, typ: QTFILE });
    }
    let inner_walk = ChanVfs::standalone(backend_walk.attach(), true).expect("collision vfs walk");
    let mut vfs_walk =
        MeshNamespaceVfs::new(inner_walk, telemetry_caller(1001, 23), Some(collision_policy));
    let root = vfs_walk.attach_fid(1, b"").expect("collision root attach");
    assert_eq!(
        vfs_walk.walk_fid(1, &root, 2, b"file").err(),
        Some("mesh: reserved synthetic qid collision")
    );
    assert!(!vfs_walk.contains_fid(2));
    assert!(!vfs_walk.inner().contains_fid(2));
}

#[test]
fn namespace_blueprint_blocks_synthetic_mesh_ctl_and_control_device_mutations() {
    let _serial = serial();
    let slash = devroot_slash();
    let pg = Lock::new("bp-device-control", Pgrp::new());
    bind_source(&pg, &slash, b"#c", b"/dev", MREPL).expect("bind #c /dev");
    let bp = blueprint_from(&pg, b"/", b"/dev");
    assert!(validate_blueprint(&bp).is_err(), "#c console device must be denied read and write");
    let rw = export_config("mallory", "/dev", ExportMode::ReadWrite, TelemetryMode::None);
    assert!(reconstruct_chan_vfs(&rw, &bp).is_err(), "console export must not reconstruct");
    assert_ne!(devcons::current_user().unwrap(), b"mallory", "validation failed before user/backend");
    for spec in [&b"#m"[..], b"#M"] {
        let denied = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: vec![NamespaceMount {
                mount_id: 1,
                mount_point: b"/dev".to_vec(),
                flags: MREPL as u16,
                kind: MountRecordKind::DevAttach,
                spec: spec.to_vec(),
                aname: Vec::new(),
            }],
        };
        assert!(validate_blueprint(&denied).is_err(), "accepted device {spec:?}");
        assert!(reconstruct_chan_vfs(&rw, &denied).is_err());
    }
    cleanup_pgrp(&pg);
    namec::close_chan(&slash);
}

#[test]
fn denied_runtime_unknown_and_reconstructed_chains_fail_closed_without_effects() {
    let _serial = serial();
    let slash = devroot_slash();
    let user_before = devcons::current_user().expect("mapped user");

    // #c console is denied for both read and mutation, including through a
    // reconstructed namespace; validation fails before user/backend entry.
    let c_bp = NamespaceBlueprint {
        slash: b"/".to_vec(),
        dot: b"/".to_vec(),
        mounts: vec![NamespaceMount {
            mount_id: 1,
            mount_point: b"/dev".to_vec(),
            flags: MREPL as u16,
            kind: MountRecordKind::DevAttach,
            spec: b"#c".to_vec(),
            aname: Vec::new(),
        }],
    };
    assert_eq!(validate_blueprint(&c_bp).err(), Some("mesh: certified export refused"));
    assert!(reconstruct_chan_vfs(
        &export_config("mallory", "/dev", ExportMode::ReadOnly, TelemetryMode::None),
        &c_bp
    )
    .is_err());
    assert!(reconstruct_chan_vfs(
        &export_config("mallory", "/dev", ExportMode::ReadWrite, TelemetryMode::None),
        &c_bp
    )
    .is_err());
    assert_eq!(devcons::current_user().expect("mapped user"), user_before);

    // #S raw block storage remains the only production device attach spec
    // accepted by validation; malformed #S paths stay rejected.
    for spec in [&b"#S"[..], b"#S/sdF0", b"#S/sdF0/data"] {
        let bp = NamespaceBlueprint {
            slash: b"/".to_vec(),
            dot: b"/".to_vec(),
            mounts: vec![NamespaceMount {
                mount_id: 1,
                mount_point: b"/dev".to_vec(),
                flags: MREPL as u16,
                kind: MountRecordKind::DevAttach,
                spec: spec.to_vec(),
                aname: Vec::new(),
            }],
        };
        validate_blueprint(&bp).expect("valid #S spec");
    }
    assert!(validate_blueprint(&c_bp).is_err());

    // A raw devmnt channel (#M) or preexisting console channel passed as a
    // root/FD to standalone or from_parts is rejected at operation time,
    // independent of mode=ro/rw.
    let backend = MockBackend::new();
    let mnt = backend.mnt();
    let raw_mnt = devmnt::attach(&mnt, b"").expect("raw #M attach");
    assert_eq!(raw_mnt.dev, port::dat::DEV_MNT);
    assert!(ChanVfs::standalone(raw_mnt, false).is_err());
    let raw_mnt = devmnt::attach(&mnt, b"").expect("raw #M attach 2");
    let slash_clone = raw_mnt.dup();
    let dot_clone = raw_mnt.dup();
    let pg = Arc::new(Lock::new("raw-mnt-pgrp", Pgrp::new()));
    let mut raw_vfs = ChanVfs::from_parts(
        raw_mnt,
        slash_clone,
        dot_clone,
        Arc::clone(&pg),
        Vec::new(),
        true,
    );
    assert!(raw_vfs.attach_fid(1, b"").is_err(), "raw #M root must not export");
    assert!(!raw_vfs.contains_fid(1));
    drop(raw_vfs);
    cleanup_pgrp(&pg);

    let raw_console = Chan::new(
        port::dat::DEV_CONS,
        Qid { path: 0, vers: 0, typ: QTDIR },
        0,
    );
    assert!(ChanVfs::standalone(raw_console, true).is_err());

    // A denied local-bind/union member in the live mount table rejects
    // before walking into that member or mutating any backend state.
    let pg = Arc::new(Lock::new("denied-chain", Pgrp::new()));
    let root = devroot::root().expect("devroot mounted").attach_root().expect("root");
    let target = namec::namec(b"/dev", &slash, &slash, &pg, NamecMode::MountTarget).expect("target");
    let denied = Chan::new(
        port::dat::DEV_ENV,
        Qid { path: 0, vers: 0, typ: QTDIR },
        0,
    );
    {
        let node = LockNode::new();
        let mut guard = pg.lock(&node);
        guard.bind(denied, &target, MREPL).expect("manual denied bind");
    }
    namec::close_chan(&target);
    let mut chain_vfs = ChanVfs::from_parts(
        root,
        slash.dup(),
        slash.dup(),
        Arc::clone(&pg),
        Vec::new(),
        true,
    );
    let fid_root = chain_vfs.attach_fid(1, b"").expect("root attach");
    assert_eq!(chain_vfs.walk_fid(1, &fid_root, 2, b"dev").err(), Some("mesh: environment device is not exportable"));
    assert!(!chain_vfs.contains_fid(2));
    drop(chain_vfs);
    cleanup_pgrp(&pg);
    namec::close_chan(&slash);
}

