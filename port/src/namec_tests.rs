//! Host tests for union lookup, creation and device dispatch. Tests using
//! the process-global devenv group hook serialize on the fixture lock.

use std::sync::{Arc, Mutex, Once};

use crate::dat::{Chan, DEV_DRAW, DEV_ENV, DEV_PROC, DEV_ROOT, OREAD, ORDWR, OWRITE};
#[cfg(dev_gpu)]
use crate::dat::DEV_GPU;
use crate::devenv::{self, EnvGroup};
use crate::devroot;
use crate::mcslock::{Lock, LockNode};
use crate::namec::{self, NamecMode};
use crate::pgrp::{self, Pgrp};

// ---------------------------------------------------------------------------
// Synthetic paqfs image (the namespace_test.rs builder pattern, same
// spec) — tree: root → dev/ → cons (file), kmsg (file)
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

/// libflate adler32(0, buf, n): the seed-0 variant (see
/// namespace_test.rs / paqfs_test.rs).
fn adler32_seed0(buf: &[u8]) -> u32 {
    let mut s1: u32 = 0;
    let mut s2: u32 = 0;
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
        be16put(&mut img, 4, 1); // version
        be16put(&mut img, 6, BSIZE as u16);
        img[12..12 + label.len()].copy_from_slice(label.as_bytes());
        Self { img }
    }

    fn add_block(&mut self, typ: u8, payload: &[u8]) -> u32 {
        assert!(payload.len() <= BSIZE);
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

/// Encode a PaqDir entry (namespace_test.rs's put_dir_entry shape).
#[allow(clippy::too_many_arguments)]
fn put_dir_entry(
    payload: &mut [u8],
    p: usize,
    qid: u32,
    mode: u32,
    length: u32,
    offset: u32,
    name: &[u8],
    uid: &[u8],
    gid: &[u8],
) -> usize {
    let size = 28 + name.len() + uid.len() + gid.len();
    be16put(payload, p, size as u16);
    be32put(payload, p + 2, qid);
    be32put(payload, p + 6, mode);
    be32put(payload, p + 10, 0); // mtime
    be32put(payload, p + 14, length);
    be32put(payload, p + 18, offset);
    let mut q = p + 22;
    for s in [name, uid, gid] {
        be16put(payload, q, (s.len() + 2) as u16);
        payload[q + 2..q + 2 + s.len()].copy_from_slice(s);
        q += 2 + s.len();
    }
    assert_eq!(q - p, size);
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

/// Emit a node bottom-up; returns (qid, mode, length, ptr_offset, name).
fn emit(b: &mut ImageBuilder, node: &Node, qid: &mut u32) -> (u32, u32, u32, u32, &'static str) {
    *qid += 1;
    let my_qid = *qid;
    match node {
        Node::File(name, content) => {
            assert!(content.len() <= BSIZE);
            let data_off = b.add_block(TYPE_DATA, content);
            let mut ptr = vec![0u8; BSIZE];
            put_ptr_block(&mut ptr, &[data_off]);
            let ptr_off = b.add_block(TYPE_PTR, &ptr);
            (my_qid, 0o644, content.len() as u32, ptr_off, name)
        }
        Node::Dir(name, children) => {
            let mut ents = vec![0u8; BSIZE];
            let mut p = 0;
            for child in children.iter() {
                let (cqid, cmode, clen, coff, cname) = emit(b, child, qid);
                p += put_dir_entry(
                    &mut ents,
                    p,
                    cqid,
                    cmode,
                    clen,
                    coff,
                    cname.as_bytes(),
                    b"glenda",
                    b"glenda",
                );
            }
            let ents_off = b.add_block(TYPE_DIR, &ents);
            let mut ptr = vec![0u8; BSIZE];
            put_ptr_block(&mut ptr, &[ents_off]);
            let ptr_off = b.add_block(TYPE_PTR, &ptr);
            (my_qid, DMDIR | 0o755, 0, ptr_off, name)
        }
    }
}

const CONS_CONTENT: &[u8] = b"devroot's cons file\n";
const KMSG_CONTENT: &[u8] = b"devroot's kmsg file\n";

static TREE: &[Node] =
    &[Node::Dir("dev", &[Node::File("cons", CONS_CONTENT), Node::File("kmsg", KMSG_CONTENT)])];

static TEST_IMG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

fn image() -> &'static [u8] {
    TEST_IMG.get_or_init(|| {
        let mut b = ImageBuilder::new("namec45-test");
        let mut qid = 1u32; // root's own qid is 1 (children from 2)
        let root = Node::Dir("root", TREE);
        let (rqid, rmode, rlen, roff, rname) = emit(&mut b, &root, &mut qid);
        let mut rootblk = vec![0u8; BSIZE];
        put_dir_entry(
            &mut rootblk,
            0,
            rqid,
            rmode,
            rlen,
            roff,
            rname.as_bytes(),
            b"glenda",
            b"glenda",
        );
        let root_off = b.add_block(TYPE_DIR, &rootblk);
        b.finish(root_off)
    })
}

// ---------------------------------------------------------------------------
// Shared fixtures: the mounted devroot tree, a root slash chan, a fresh
// pgrp.  mount_initrd is idempotent over the one shared image slice.
// ---------------------------------------------------------------------------

fn slash() -> Chan {
    devroot::mount_initrd(image()).expect("mount_initrd (idempotent over the shared slice)");
    devroot::root().expect("root mounted").attach_root().expect("attach root")
}

fn resolve(
    pg: &Lock<Pgrp>,
    slash: &Chan,
    path: &str,
) -> core::result::Result<Chan, crate::errstr::Words> {
    namec::namec(path.as_bytes(), slash, slash, pg, NamecMode::Open)
}

/// The syscall layer's bind shape (namespace_test.rs's bind_locked):
/// resolve unlocked (namec snapshots per consult), lock for the table
/// insert only.
fn bind_locked(
    pg: &Lock<Pgrp>,
    slash: &Chan,
    src: &str,
    target: &str,
    flag: u32,
) -> core::result::Result<u64, crate::errstr::Words> {
    let s = namec::namec(src.as_bytes(), slash, slash, pg, NamecMode::BindSource)?;
    let t = namec::namec(target.as_bytes(), slash, slash, pg, NamecMode::MountTarget)?;
    let node = LockNode::new();
    pg.lock(&node).bind(s, &t, flag).map_err(crate::errstr::Words::from)
}

/// `#` paths bypass mounts. Even with consultation enabled, devenv and
/// the boot root have distinct device identities despite empty paths.
#[test]
fn create_chan_union_nomount_never_consults_the_root_key() {
    let _seam = seam_guard();
    install_group_hook_once();
    set_current_group(Arc::new(Lock::new("env", EnvGroup::new())));

    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();
    // The boot namespace's root mount: `bind -a /root /` over the slash
    // chan (the donor's Mhead.from — the devroot root DIR chan).
    bind_locked(&pg, &slash, "#p", "/", pgrp::MAFTER).expect("bind #p MAFTER /");

    // The #-rooted parent: devenv's registry attach chan, EMPTY path.
    let parent = namec::namec(b"#e", &slash, &slash, &pg, NamecMode::Open).expect("#e resolves");
    assert_eq!(parent.dev, DEV_ENV);
    assert!(parent.path.is_empty(), "the registry attach chan carries the empty path");

    // nomount=true: the create flows to devenv — the timezone cpenv's
    // exact shape.
    let mut created = namec::create_chan_union(&parent, b"timezone", OWRITE, 0o664, &pg, true)
        .expect("a #-rooted create never consults the root union");
    assert_eq!(created.dev, DEV_ENV);
    assert_eq!(devenv::write(&mut created, b"EST -18000", u64::MAX).expect("write"), 10);

    // The old path-key collision counterfactual, re-keyed to the
    // identity truth: WITHOUT the bit the consult now finds no mount
    // point at the devenv root's IDENTITY (dev mismatch — the root
    // point's from is the devroot root dir chan) and the create flows
    // to devenv directly.  If this arm ever errors again, path-shaped
    // keying has crept back into the consults.
    let mut probe = namec::create_chan_union(&parent, b"probe2", OWRITE, 0o664, &pg, false)
        .expect("identity keying: no root-union consult for a #-rooted parent");
    assert_eq!(probe.dev, DEV_ENV);
    assert_eq!(devenv::write(&mut probe, b"x", u64::MAX).expect("write"), 1);
}

/// The devno discriminator (the donor eqchanddq triple): two mount
/// points whose target chans share (dev, qid.path) but differ in devno
/// are TWO points — two mounted 9P trees with colliding server qids
/// never blur into one identity.  devmnt stamps each session's chans
/// (mntalloc.id++); this pin holds the table half of that contract.
#[test]
fn mount_points_with_equal_qids_but_distinct_devno_stay_distinct() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    // Two synthetic target chans: same device index, same qid path,
    // different devno (the shape two DEV_MNT sessions produce when
    // their servers hand out colliding qids).  File-shaped both sides —
    // an MREPL file bind (the profile's /dev/cons shape).
    let mk = |devno: u32| {
        let mut c = Chan::new(DEV_PROC, crate::dat::Qid { path: 0x42, vers: 0, typ: 0 }, 0);
        c.devno = devno;
        c
    };
    let src = || Chan::new(DEV_ROOT, crate::dat::Qid { path: 0x77, vers: 0, typ: 0 }, 0);
    let t1 = mk(1);
    let t2 = mk(2);
    {
        let node = LockNode::new();
        let mut g = pg.lock(&node);
        g.bind(src(), &t1, pgrp::MREPL).expect("bind at devno 1");
        g.bind(src(), &t2, pgrp::MREPL).expect("bind at devno 2");
    }
    let node = LockNode::new();
    let g = pg.lock(&node);
    assert!(g.chain_snapshot(&t1).is_some(), "devno 1's point is consultable");
    assert!(g.chain_snapshot(&t2).is_some(), "devno 2's point is consultable");
    let plain = mk(3);
    assert!(g.chain_snapshot(&plain).is_none(), "an unseen devno never matches either point");
}

// ---------------------------------------------------------------------------
// The devenv current-group hook (the devenv_test.rs idiom): registered
// ONCE per process; group-dependent tests serialize on the seam lock
// and swap the served group per test.
// ---------------------------------------------------------------------------

static SEAM_LOCK: Mutex<()> = Mutex::new(());
static TEST_CURRENT: Mutex<Option<Arc<Lock<EnvGroup>>>> = Mutex::new(None);

fn test_group_hook() -> Option<Arc<Lock<EnvGroup>>> {
    TEST_CURRENT.lock().unwrap().clone()
}

fn install_group_hook_once() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| devenv::set_group_hook(test_group_hook));
}

/// expect_err for Result<Chan, _> (Chan carries no Debug).
fn err_of(r: crate::Result<Chan>) -> &'static str {
    match r {
        Ok(_) => panic!("expected Err"),
        Err(msg) => msg,
    }
}

fn set_current_group(g: Arc<Lock<EnvGroup>>) {
    *TEST_CURRENT.lock().unwrap() = Some(g);
}

/// The seam guard: poison-immune (a RED assertion that panics while
/// holding the lock must not cascade a PoisonError into the sibling
/// test — each test fails or passes on its OWN assertion).
fn seam_guard() -> std::sync::MutexGuard<'static, ()> {
    SEAM_LOCK.lock().unwrap_or_else(|p| p.into_inner())
}

// ---------------------------------------------------------------------------
// #45: walk_one_union — the final-component probe consults the union
// ---------------------------------------------------------------------------

/// Without mounts the twin is the direct dispatch (the head-only
/// twin's behavior — nothing to consult).
#[test]
fn walk_one_union_without_mounts_keeps_direct_dispatch() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    let c = walk_one_union(&pg, &slash, b"dev").expect("dev resolves through devroot");
    assert_eq!(c.dev, DEV_ROOT);
    assert!(walk_one_union(&pg, &slash, b"nosuch").is_err());
}

fn walk_one_union(
    pg: &Lock<Pgrp>,
    slash: &Chan,
    name: &[u8],
) -> core::result::Result<Chan, crate::errstr::Words> {
    let parent = resolve(pg, slash, "/")?;
    namec::walk_one_union(&parent, name, pg, false)
}

/// The #45 repro shape: a name that lives ONLY in a non-head union
/// member resolves through the chain (the multi-component walker
/// already did this for intermediate components — the probe was the
/// blind spot).  MAFTER bind: chain order is [underlying devroot /dev,
/// devproc], so the head (the devroot dir the Open redirect lands on)
/// does NOT carry "123" — only the devproc member does.
#[test]
fn walk_one_union_finds_nonhead_member() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();
    bind_locked(&pg, &slash, "#p", "/dev", pgrp::MAFTER).expect("bind #p MAFTER /dev");

    // The parent the probe walks from: the union HEAD (the underlying
    // devroot /dev — MAFTER order).
    let parent = resolve(&pg, &slash, "/dev").expect("/dev resolves");
    assert_eq!(parent.dev, DEV_ROOT, "MAFTER: the head is the underlying dir");

    // The consult reaches the devproc member.
    let nc = namec::walk_one_union(&parent, b"123", &pg, false)
        .expect("the probe must consult the union chain (the #45 fix)");
    assert_eq!(nc.dev, DEV_PROC, "the name lives only in the MAFTER member");

    // The single-device walk does not consult the MAFTER member.
    assert!(namec::walk_one(&parent, b"123").is_err(), "the head-only twin must not consult");
}

// ---------------------------------------------------------------------------
// #45: create_chan_union — the create reaches the accepting member
// ---------------------------------------------------------------------------

/// Without mounts the twin is the head-only dispatch (today's
/// behavior — the no-create error included).
#[test]
fn create_chan_union_without_mounts_keeps_direct_dispatch() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    let parent = resolve(&pg, &slash, "/dev").expect("/dev resolves");
    let err = err_of(namec::create_chan_union(&parent, b"newfile", OWRITE, 0o644, &pg, false));
    assert_eq!(err, "namec: device has no create");
}

/// The #45 repro proper: a create through a union whose head device
/// cannot create reaches the first-accepting member (here a devenv
/// member bound MAFTER over /dev) — end-to-end: the created chan
/// writes, and the key reads back through a fresh `#e` resolution.
#[test]
fn create_chan_union_reaches_accepting_member() {
    let _seam = seam_guard();
    install_group_hook_once();
    set_current_group(Arc::new(Lock::new("env", EnvGroup::new())));

    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();
    bind_locked(&pg, &slash, "#e", "/dev", pgrp::MAFTER | pgrp::MCREATE)
        .expect("bind #e MAFTER|MCREATE /dev");

    // The parent: the union HEAD (the underlying devroot /dev) — the
    // device the head-only create_chan errored on (#45).
    let parent = resolve(&pg, &slash, "/dev").expect("/dev resolves");
    assert_eq!(parent.dev, DEV_ROOT);

    let mut created = namec::create_chan_union(&parent, b"unionkey", OWRITE, 0o644, &pg, false)
        .expect("the create must reach the accepting union member (the #45 fix)");
    assert_eq!(created.dev, DEV_ENV);
    assert_eq!(created.path.as_slice(), b"/dev/unionkey");

    // End-to-end: write through the created chan, read back through a
    // fresh `#e` resolution (a different chan into the same group).
    assert_eq!(devenv::write(&mut created, b"union-value", u64::MAX).expect("write"), 11);
    let key = resolve(&pg, &slash, "#e/unionkey").expect("#e/unionkey resolves after the create");
    let mut key = namec::open_chan(&key, OREAD).expect("open OREAD");
    let mut buf = [0u8; 32];
    let n = devenv::read(&mut key, &mut buf, u64::MAX).expect("read back");
    assert_eq!(&buf[..n as usize], b"union-value");
}

// ---------------------------------------------------------------------------
// Final redirects must preserve the window's console identity.
// ---------------------------------------------------------------------------

/// rio's winshell child mounts wsys at /mnt/wsys, `bind -b /mnt/wsys /dev`
/// (union HEAD), then opens /dev/cons — and the cpu profile's
/// `bind /mnt/term/dev/cons /dev/cons` REPL bind owns the FINAL path.
/// namec's final-component redirect re-consulted the mount table BY PATH
/// STRING at "/dev/cons" and replaced the correctly head-resolved wsys
/// cons chan with the session terminal cons — the window's rc ran with
/// fds 0/1/2 on the SESSION cons (prompt painted at the left over the
/// desktop, keystrokes alternating between rio's keyboard reader and the
/// hijacked rc).  The donor never re-crosses there: findmount keys mount
/// points by the mount-point CHAN's identity (eqchanddq: dc, devno,
/// qid.path — chan.c), and a file reached THROUGH a union member is a
/// different chan.  This pin is the stand-in shape: devenv as the union
/// head serving "cons", the kmsg file as the REPL-bind target.
#[test]
fn final_redirect_must_not_hijack_union_head_resolution() {
    let _seam = seam_guard();
    install_group_hook_once();
    set_current_group(Arc::new(Lock::new("env", EnvGroup::new())));

    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    // The session-cons stand-in: the profile's REPL bind at the FILE
    // (bind /mnt/term/dev/cons /dev/cons) — kmsg plays the terminal cons.
    bind_locked(&pg, &slash, "/dev/kmsg", "/dev/cons", pgrp::MREPL)
        .expect("bind kmsg MREPL /dev/cons");

    // The window-cons stand-in: an env var named cons under a devenv
    // union head (bind -b '#e' /dev), exactly the live probe's shape.
    let parent = namec::namec(b"#e", &slash, &slash, &pg, NamecMode::Open).expect("#e resolves");
    let mut var = namec::create_chan(&parent, b"cons", OWRITE, 0o664).expect("env cons created");
    assert_eq!(devenv::write(&mut var, b"HEAD-WINS", u64::MAX).expect("write"), 9);
    bind_locked(&pg, &slash, "#e", "/dev", pgrp::MBEFORE).expect("bind #e MBEFORE /dev");

    // The winshell open: /dev/cons through the union head.  The walk
    // resolves "cons" via the devenv head (first-accepting); the final
    // redirect must NOT re-cross the REPL bind at the same path.
    let c = namec::namec(b"/dev/cons", &slash, &slash, &pg, NamecMode::Open)
        .expect("/dev/cons resolves");
    let opened = namec::open_chan(&c, OREAD).expect("open /dev/cons OREAD");
    assert_eq!(opened.dev, DEV_ENV, "the union head's resolution must survive the final redirect");
    let mut op = opened;
    let mut buf = [0u8; 32];
    let n = devenv::read(&mut op, &mut buf, 0).expect("read the env cons");
    assert_eq!(&buf[..n as usize], b"HEAD-WINS");
}

/// The contrast shape (the session shell's own open): the REPL bind at
/// the file must STILL cross when the final component resolves through
/// the underlying directory — the identity match is the bind-time target
/// chan itself.  The crossing is load-bearing (the cpu session's shell
/// reads the terminal cons through exactly this redirect).
#[test]
fn repl_bind_final_cross_still_fires_without_union_head() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    // The bind-time target chan (the file the REPL bind shadows).
    let kmsg = resolve(&pg, &slash, "/dev/kmsg").expect("/dev/kmsg resolves");
    bind_locked(&pg, &slash, "/dev/kmsg", "/dev/cons", pgrp::MREPL)
        .expect("bind kmsg MREPL /dev/cons");

    let c = namec::namec(b"/dev/cons", &slash, &slash, &pg, NamecMode::Open)
        .expect("/dev/cons resolves");
    assert_eq!(c.dev, kmsg.dev, "the final redirect crosses into the REPL bind's head");
    assert_eq!(c.qid.path, kmsg.qid.path, "the crossed chan IS the REPL-bound file");
}

/// The refusal arm: a member whose create op runs and FAILS propagates
/// its error — the consult must NOT fall through to later members on a
/// server-level refusal. A duplicate key makes devenv's
/// create error "devenv: name exists"; the only other chain member is
/// the underlying devroot dir (no create) — a fall-through-on-refusal
/// implementation would surface "namec: device has no create" instead.
#[test]
fn create_chan_union_refusal_propagates_not_falls_through() {
    let _seam = seam_guard();
    install_group_hook_once();
    let group = Arc::new(Lock::new("env", EnvGroup::new()));
    set_current_group(group.clone());

    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();
    bind_locked(&pg, &slash, "#e", "/dev", pgrp::MAFTER | pgrp::MCREATE)
        .expect("bind #e MAFTER|MCREATE /dev");

    // Pre-create the key in the group (the head member IS devenv in
    // chain order? no — MAFTER puts the underlying dir first; the
    // devenv member is the tail that accepts).
    let parent = resolve(&pg, &slash, "/dev").expect("/dev resolves");
    let mut first = namec::create_chan_union(&parent, b"dupkey", OWRITE, 0o644, &pg, false)
        .expect("first create");
    assert_eq!(devenv::write(&mut first, b"v", u64::MAX).expect("write"), 1);

    // The duplicate create: devenv's own Eexist must propagate.
    let err = err_of(namec::create_chan_union(&parent, b"dupkey", OWRITE, 0o644, &pg, false));
    assert_eq!(err, "devenv: name exists", "a member refusal propagates, never falls through");
}

// ---------------------------------------------------------------------------
// OCEXEC recording on open.
// ---------------------------------------------------------------------------

/// OCEXEC is fd state recorded on the chan at the open funnel — never
/// passed to the device (the donor opens with omode&~OCEXEC) — so exec's
/// close_cexec_fds sweep can see it.  The live consumer is libthread
/// procexec's exec-status pipe (`open(PIPEMNT "/data1", OWRITE|OCEXEC)`):
/// the mark is what EOFs the parent's status read at the child's exec
/// (rio's new() recvul wedge — the post-sweep mouse death).
#[test]
fn open_chan_records_oceexec_as_fd_state() {
    let _seam = seam_guard();
    install_group_hook_once();
    set_current_group(Arc::new(Lock::new("env", EnvGroup::new())));

    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();
    bind_locked(&pg, &slash, "#e", "/dev", pgrp::MAFTER | pgrp::MCREATE)
        .expect("bind #e MAFTER|MCREATE /dev");
    let parent = resolve(&pg, &slash, "/dev").expect("/dev resolves");
    let _created = namec::create_chan_union(&parent, b"cexeckey", OWRITE, 0o644, &pg, false)
        .expect("create the env entry the opens target");
    let c = resolve(&pg, &slash, "/dev/cexeckey").expect("/dev/cexeckey resolves through the union");
    let marked = namec::open_chan(&c, OREAD | crate::dat::OCEXEC)
        .expect("open OREAD|OCEXEC");
    assert!(marked.cexec, "the OCEXEC bit must be recorded on the chan");
    // The device never saw the bit (open_chan masks to the access mode
    // before the device dispatch) — the companion assertion is the
    // donor's other arm: a plain open leaves the mark clear.
    let c2 = resolve(&pg, &slash, "/dev/cexeckey").expect("/dev/cexeckey resolves again");
    let plain = namec::open_chan(&c2, OREAD).expect("plain open");
    assert!(!plain.cexec, "a plain open leaves the mark clear");
}

// ---------------------------------------------------------------------------
// ORCLOSE (the donor CRCLOSE arm of srvclose/envclose): remove at the LAST
// close of the open
// ---------------------------------------------------------------------------

fn srv_exists(name: &[u8]) -> bool {
    crate::devsrv::walk(&crate::devsrv::attach(), name).is_ok()
}

/// A /srv post created ORCLOSE (lib9p postfd's shape) is removed when
/// its last reference closes — not when an rfork'd/dup'd copy closes
/// first.  A plain create's entry stays.
#[test]
fn orclose_srv_entry_goes_at_the_last_close_only() {
    let mut c = crate::devsrv::create(&crate::devsrv::attach(), b"rc-last", OWRITE, 0o600)
        .expect("devsrv create");
    namec::mark_fd_state(&mut c, OWRITE | crate::dat::ORCLOSE);
    let copy = c.dup();
    namec::close_chan(&copy);
    drop(copy);
    assert!(srv_exists(b"rc-last"), "a copy's close removes nothing");
    namec::close_chan(&c);
    assert!(!srv_exists(b"rc-last"), "the last close removes the entry");

    let plain = crate::devsrv::create(&crate::devsrv::attach(), b"rc-plain", OWRITE, 0o600)
        .expect("devsrv create");
    namec::close_chan(&plain);
    assert!(srv_exists(b"rc-plain"), "no ORCLOSE, no remove");
}

/// The close-raced-mid-op corner: the slot's close saw an op-ref's
/// share, so the remove lands at drop_op_ref.
#[test]
fn orclose_remove_waits_for_an_in_flight_op_ref() {
    let mut c = crate::devsrv::create(&crate::devsrv::attach(), b"rc-opref", OWRITE, 0o600)
        .expect("devsrv create");
    namec::mark_fd_state(&mut c, OWRITE | crate::dat::ORCLOSE);
    let op = c.op_clone();
    namec::close_chan(&c);
    drop(c);
    assert!(srv_exists(b"rc-opref"), "an in-flight op still holds the open");
    op.drop_op_ref();
    assert!(!srv_exists(b"rc-opref"), "the op-ref's release is the last close");
}

/// devenv: an ORCLOSE open of a key removes it from the operating
/// group at the last close; the group vers moves.
#[test]
fn orclose_env_key_goes_at_the_last_close() {
    let _seam = seam_guard();
    install_group_hook_once();
    let group = Arc::new(Lock::new("env", EnvGroup::new()));
    set_current_group(group.clone());
    let root = devenv::attach(b"").expect("#e attach");
    let created = devenv::create(&root, b"rckey", OWRITE, 0o666).expect("create");
    drop(created);
    let key = devenv::walk(&root, b"rckey").expect("walk");
    let opened = namec::open_chan(&key, OWRITE | crate::dat::ORCLOSE).expect("open ORCLOSE");
    let vers = { let n = LockNode::new(); group.lock(&n).vers() };
    namec::close_chan(&opened);
    let n = LockNode::new();
    let g = group.lock(&n);
    assert!(g.get(b"rckey").is_none(), "the key is removed at the last close");
    assert!(g.vers() > vers, "the remove bumps the group vers");
}

// ---------------------------------------------------------------------------
// `#i` (unconditional) and `#G` (dev_gpu) attach,
// walk, open, read and close through the ONE dispatch the syscalls use.
// ---------------------------------------------------------------------------

#[test]
fn draw_attaches_walks_opens_reads_and_closes_through_namec() {
    let _draw = crate::devdraw::GLOBAL_DRAW_TESTS.lock().unwrap_or_else(|e| e.into_inner());
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();
    let root = resolve(&pg, &slash, "#i").expect("#i attach");
    assert_eq!(root.dev, DEV_DRAW);
    let new = namec::walk_one(&root, b"new").expect("walk new");
    let mut opened = namec::open_chan(&new, ORDWR).expect("open new");
    let mut buf = [0u8; 144];
    let n = namec::pread(&mut opened, &mut buf, u64::MAX).expect("read new");
    assert_eq!(n, 144);
    assert_eq!(&buf[24..36], b"   r8g8b8a8 ");
    namec::close_chan(&opened);
}

/// A 2D-only backend for the `#G` dispatch test: no Venus features, and
/// a display-info reply so the ctl read answers.
struct MockGpu;

/// Publish `MockGpu` as the live `#G` once per test process.
pub(crate) fn publish_mock_gpu() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        crate::devgpu::publish_live(alloc::boxed::Box::new(MockGpu)).expect("publish the mock");
    });
}

impl crate::devgpu::GpuBackend for MockGpu {
    fn features(&self) -> u64 {
        0
    }
    fn capset_info(
        &mut self,
        _index: u32,
    ) -> crate::Result<Option<crate::devgpu::CapsetInfo>> {
        Ok(None)
    }
    fn submit_control(&mut self, _packet: &[u8]) -> crate::Result<alloc::vec::Vec<u8>> {
        let mut reply = alloc::vec![0u8; 24 + 16 * 24];
        reply[0..4].copy_from_slice(&crate::devgpu::VIRTIO_GPU_RESP_OK_DISPLAY_INFO.to_le_bytes());
        reply[24 + 8..24 + 12].copy_from_slice(&256u32.to_le_bytes());
        reply[24 + 12..24 + 16].copy_from_slice(&256u32.to_le_bytes());
        reply[24 + 16..24 + 20].copy_from_slice(&1u32.to_le_bytes());
        Ok(reply)
    }
    fn fence_completed(&mut self, _ctx_id: u32, _fence_id: u64) -> crate::Result<bool> {
        Ok(true)
    }
}

#[cfg(dev_gpu)]
#[test]
fn gpu_attaches_walks_opens_reads_and_closes_through_namec() {
    publish_mock_gpu();
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();
    let root = resolve(&pg, &slash, "#G").expect("#G attach");
    assert_eq!(root.dev, DEV_GPU);
    let clone = namec::walk_one(&root, b"clone").expect("walk clone");
    let mut opened = namec::open_chan(&clone, OREAD).expect("open clone");
    let mut buf = [0u8; 16];
    let n = namec::pread(&mut opened, &mut buf, 0).expect("read clone");
    assert_eq!(n, 2, "the first clone's context id and its newline");
    namec::close_chan(&opened);
}

#[test]
fn audit_t2a_mount_snapshots_balance_open_chan_refs_across_walks_and_redirects() {
    let _seam = seam_guard();
    install_group_hook_once();
    set_current_group(Arc::new(Lock::new("env", EnvGroup::new())));

    // 1. File MREPL mount (`bind("#|/data", "/dev/cons", MREPL)`):
    //    exercising final-component mount crossing in `namec_walk`.
    let pipe_dir = crate::devpipe::attach();
    let w0 = crate::devpipe::walk(&pipe_dir, b"data").expect("walk data");
    let w1 = crate::devpipe::walk(&pipe_dir, b"data1").expect("walk data1");
    let e0 = namec::open_chan(&w0, ORDWR).expect("open data");
    let mut e1 = namec::open_chan(&w1, ORDWR).expect("open data1");

    let pg = Lock::new("pgrp-audit", Pgrp::new());
    let s = slash();
    let cons_tgt =
        namec::namec(b"/dev/cons", &s, &s, &pg, NamecMode::MountTarget).expect("target /dev/cons");
    {
        let n = LockNode::new();
        pg.lock(&n).bind(e0.dup(), &cons_tgt, pgrp::MREPL).expect("bind pipe over /dev/cons");
    }

    for mode in [NamecMode::Open, NamecMode::BindSource] {
        let resolved = namec::namec(b"/dev/cons", &s, &s, &pg, mode).expect("resolve /dev/cons");
        assert_eq!(resolved.dev, crate::dat::DEV_PIPE);
        namec::close_chan(&resolved);
    }

    let evicted = {
        let n = LockNode::new();
        pg.lock(&n).unmount(&cons_tgt, None, None).expect("unmount /dev/cons")
    };
    for c in evicted {
        namec::close_chan(&c);
    }
    namec::close_chan(&e0);

    assert_eq!(
        crate::devpipe::write(&mut e1, b"x", u64::MAX),
        Err("devpipe: write on closed pipe"),
        "file MREPL mount crossings in namec must not leak Chan::dup() open refs"
    );
    namec::close_chan(&e1);

    // 2. Directory union mount (`MBEFORE` + `MAFTER` on `/dev`) with a refcounted
    //    open member: exercises `namec_walk` intermediate union steps (`union_snapshot`
    //    + `.` step + failing walk), `walk_one_union`, and `create_chan_union`.
    let pipe_dir2 = crate::devpipe::attach();
    let u0 = crate::devpipe::walk(&pipe_dir2, b"data").expect("walk data");
    let u1 = crate::devpipe::walk(&pipe_dir2, b"data1").expect("walk data1");
    let mut dir_pipe = namec::open_chan(&u0, ORDWR).expect("open data");
    let mut peer = namec::open_chan(&u1, ORDWR).expect("open data1");
    // Mark `dir_pipe` as QTDIR while preserving QDATA0 path (1) so `Pgrp::bind`
    // accepts it in a directory union, `Chan::dup()` bumps `qref[0]`, and
    // `devpipe::walk` errors cleanly to fall through to later union members!
    dir_pipe.qid.typ = crate::dat::QTDIR;

    let dev_tgt =
        namec::namec(b"/dev", &s, &s, &pg, NamecMode::MountTarget).expect("target /dev");
    let env_root = devenv::attach(b"").expect("#e attach");
    {
        let n = LockNode::new();
        let mut g = pg.lock(&n);
        g.bind(dir_pipe.dup(), &dev_tgt, pgrp::MBEFORE).expect("bind dir_pipe MBEFORE /dev");
        g.bind(env_root, &dev_tgt, pgrp::MAFTER | pgrp::MCREATE)
            .expect("bind #e MAFTER|MCREATE /dev");
    }

    // (a) Intermediate union walk that resolves in member 1 (`/dev/cons`)
    let c_cons = namec::namec(b"/dev/cons", &s, &s, &pg, NamecMode::Open).expect("walk /dev/cons");
    namec::close_chan(&c_cons);

    // (b) Intermediate `.` step on union (`/dev/.`) -> redirects to union head (`dir_pipe`)
    let c_dot =
        namec::namec(b"/dev/.", &s, &s, &pg, NamecMode::BindSource).expect("walk /dev/.");
    namec::close_chan(&c_dot);

    // (c) Failing walk through all union members (`/dev/nonexistent_audit_file`)
    assert!(namec::namec(b"/dev/nonexistent_audit_file", &s, &s, &pg, NamecMode::Open).is_err());

    // (d) `walk_one_union` (hit + miss)
    let walked_hit =
        namec::walk_one_union(&dev_tgt, b"cons", &pg, false).expect("walk_one_union hit");
    namec::close_chan(&walked_hit);
    assert!(namec::walk_one_union(&dev_tgt, b"nonexistent_audit_file", &pg, false).is_err());

    // (e) `create_chan_union` (skips `DEV_PIPE` head, lands in `#e` tail)
    let created = namec::create_chan_union(&dev_tgt, b"audit_key", OWRITE, 0o644, &pg, false)
        .expect("create_chan_union");
    namec::close_chan(&created);

    // Drain mount table and close original `dir_pipe`.
    let drained = {
        let n = LockNode::new();
        pg.lock(&n).take_mount_chans()
    };
    for c in drained {
        namec::close_chan(&c);
    }
    namec::close_chan(&dir_pipe);

    assert_eq!(
        crate::devpipe::write(&mut peer, b"x", u64::MAX),
        Err("devpipe: write on closed pipe"),
        "union snapshots in namec/walk_one_union/create_chan_union must not leak Chan::dup() refs"
    );
    namec::close_chan(&peer);
}

/// RFNOMNT (the donor's `pg->noattach`): `#` attaches other than
/// `| d e c p` are refused with Enoattach, and the bit survives the
/// RFNAMEG copy and the RFCNAMEG wipe.
#[test]
fn noattach_refuses_sharp_attaches_but_the_sandbox_set_and_is_inherited() {
    let slash = slash();
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let open = |path: &[u8]| namec::namec(path, &slash, &slash, &pg, NamecMode::Open);
    let srv = open(b"#s").expect("#s attaches before RFNOMNT");
    namec::close_chan(&srv);
    {
        let node = LockNode::new();
        pg.lock(&node).set_noattach();
    }
    let refused = open(b"#s").err().expect("#s refused under RFNOMNT");
    assert_eq!(refused.as_bytes(), namec::ENOATTACH.as_bytes());
    for allowed in [b"#p".as_slice(), b"#e", b"#c"] {
        let c = open(allowed).expect("the sandbox set still attaches");
        namec::close_chan(&c);
    }
    let node = LockNode::new();
    let g = pg.lock(&node);
    assert!(g.deep_copy().noattach(), "RFNAMEG keeps it");
    assert!(g.new_inheriting().noattach(), "RFCNAMEG keeps it");
    assert!(!Pgrp::new().noattach());
}

/// `#p/N/ns` order and flags: a replaced point's member has none, later
/// MBEFORE/MAFTER members are -b/-a, MCREATE is c, lines go in mount-id
/// order and the dot closes it.
#[test]
fn ns_text_is_the_donors_lines_in_mount_order() {
    let dir = |dev, path: u64, name: &[u8]| {
        let mut c = Chan::new(dev, crate::dat::Qid { path, vers: 0, typ: 0x80 }, 0);
        c.path = name.to_vec();
        c
    };
    let mut pg = Pgrp::new();
    let n = dir(DEV_ROOT, 9, b"/n");
    pg.bind(dir(DEV_ROOT, 1, b"/a"), &n, pgrp::MREPL).unwrap();
    pg.bind(dir(DEV_ENV, 0, b""), &n, pgrp::MBEFORE | pgrp::MCREATE).unwrap();
    pg.bind(dir(DEV_PROC, 0, b""), &n, pgrp::MAFTER).unwrap();
    let text = String::from_utf8(pg.ns_text(b"")).unwrap();
    assert_eq!(text, "bind  /a /n\nbind -bc #e /n\nbind -a #p /n\ncd /\n");
}

/// A mount's `ns` label lives on its mount entry: the newest entry with the
/// mounted root's identity takes it, an RFNAMEG copy shares it, and it goes
/// with the entry on unmount or an MREPL over the point.
#[test]
fn mount_labels_live_and_die_with_their_entries() {
    let chan = |dev, devno: u32, path: u64, name: &[u8]| {
        let mut c = Chan::new(dev, crate::dat::Qid { path, vers: 0, typ: 0x80 }, 0);
        c.devno = devno;
        c.path = name.to_vec();
        c
    };
    let mut pg = Pgrp::new();
    let n = chan(DEV_ROOT, 0, 9, b"/n");
    let m = chan(DEV_ROOT, 0, 10, b"/m");
    assert!(!pg.label_mount(7, 1, b"/srv/x", b""), "no entry, no label");
    pg.bind(chan(DEV_ROOT, 7, 1, b""), &n, pgrp::MREPL).unwrap();
    pg.bind(chan(DEV_ROOT, 7, 1, b""), &m, pgrp::MREPL).unwrap();
    assert!(pg.label_mount(7, 1, b"/srv/x", b"spec"), "the newest entry (/m) takes it");
    let text = String::from_utf8(pg.ns_text(b"/")).unwrap();
    assert_eq!(text, "bind  #/ /n\nmount  /srv/x /m spec\ncd /\n");

    let copy = pg.deep_copy();
    assert_eq!(copy.ns_text(b"/"), pg.ns_text(b"/"), "RFNAMEG shares the label");
    assert!(!pg.new_inheriting().ns_text(b"/").starts_with(b"mount"));

    // Latest mount wins: a later mount of the same root at /m is labelled anew.
    pg.bind(chan(DEV_ROOT, 7, 1, b""), &m, pgrp::MREPL).unwrap();
    assert!(pg.label_mount(7, 1, b"/srv/y", b""));
    assert_eq!(String::from_utf8(pg.ns_text(b"/")).unwrap(), "bind  #/ /n\nmount  /srv/y /m \ncd /\n");

    // An MREPL bind over /m evicts the entry, and its label with it.
    pg.bind(chan(DEV_ENV, 0, 0, b""), &m, pgrp::MREPL).unwrap();
    assert_eq!(String::from_utf8(pg.ns_text(b"/")).unwrap(), "bind  #/ /n\nbind  #e /m\ncd /\n");
    // Unmounting /n leaves nothing behind for a later root of that identity.
    pg.unmount(&n, None, None).unwrap();
    pg.bind(chan(DEV_ROOT, 7, 1, b""), &n, pgrp::MREPL).unwrap();
    assert_eq!(String::from_utf8(pg.ns_text(b"/")).unwrap(), "bind  #e /m\nbind  #/ /n\ncd /\n");
    // The copy still names its own mount: the label is not shared state.
    assert!(String::from_utf8(copy.ns_text(b"/")).unwrap().contains("mount  /srv/x /m spec"));
}

/// The exact records say which entries `mount` labelled and which a `bind` made:
/// only a labelled one can name a service for the exporter to attach again.
#[test]
fn detailed_records_tell_a_labelled_mount_from_a_bind() {
    let chan = |dev, devno: u32, path: u64, name: &[u8]| {
        let mut c = Chan::new(dev, crate::dat::Qid { path, vers: 0, typ: 0x80 }, 0);
        c.devno = devno;
        c.path = name.to_vec();
        c
    };
    let mut pg = Pgrp::new();
    let n = chan(DEV_ROOT, 0, 9, b"/n");
    let m = chan(DEV_ROOT, 0, 10, b"/m");
    pg.bind(chan(DEV_ROOT, 0, 1, b"/a"), &n, pgrp::MREPL).unwrap();
    pg.bind(chan(DEV_ROOT, 0, 2, b"/b"), &m, pgrp::MAFTER).unwrap();
    let records = pg.detailed_mount_snapshot();
    let outline = |records: &[pgrp::DetailedMountRecord]| {
        records
            .iter()
            .map(|r| (r.mount_point.clone(), r.kind, r.labeled))
            .collect::<Vec<_>>()
    };
    assert_eq!(
        outline(&records),
        vec![
            (b"/n".to_vec(), pgrp::MountRecordKind::LocalBind, false),
            (b"/m".to_vec(), pgrp::MountRecordKind::LocalBind, false),
        ]
    );
    assert_eq!((records[0].spec.as_slice(), records[1].flags), (b"/a".as_slice(), pgrp::MAFTER as u16));

    // `mount` labels the newest entry with the mounted root's identity.
    assert!(pg.label_mount(0, 2, b"#s/x", b""));
    let records = pg.detailed_mount_snapshot();
    assert_eq!(
        outline(&records),
        vec![
            (b"/n".to_vec(), pgrp::MountRecordKind::LocalBind, false),
            (b"/m".to_vec(), pgrp::MountRecordKind::Remote9p, true),
        ]
    );
    assert_eq!((records[1].spec.clone(), records[1].aname.clone()), (b"#s/x".to_vec(), b"".to_vec()));
}

// ---------------------------------------------------------------------------
// MCREATE enforcement on union mounts (chain.len() > 1)
// ---------------------------------------------------------------------------

thread_local! {
    static TEST_NO_LEGACY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn test_no_legacy_hook() -> bool {
    TEST_NO_LEGACY.with(|f| f.get())
}

fn as_no_legacy<T>(f: impl FnOnce() -> T) -> T {
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            TEST_NO_LEGACY.with(|c| c.set(false));
        }
    }
    namec::set_no_legacy_hook(test_no_legacy_hook);
    TEST_NO_LEGACY.with(|c| c.set(true));
    let _reset = Reset;
    f()
}

/// Union with a writable member 0 lacking MCREATE and member 1 carrying MCREATE
/// skips member 0 and creates in member 1 (writeprobe's `bind -ac /n/wp /lib/tier1`
/// over a writable Fossil root).
#[test]
fn create_chan_union_skips_create_capable_member_without_mcreate() {
    let _seam = seam_guard();
    install_group_hook_once();
    set_current_group(Arc::new(Lock::new("env", EnvGroup::new())));

    let pg = Lock::new("pgrp-mcreate-skip", Pgrp::new());
    let srv_tgt = crate::devsrv::attach();
    let env_root = devenv::attach(b"").expect("#e attach");
    {
        let n = LockNode::new();
        // Chain: [underlying DEV_SRV (mflag=0), DEV_ENV (mflag=MCREATE)]
        pg.lock(&n)
            .bind(env_root, &srv_tgt, pgrp::MAFTER | pgrp::MCREATE)
            .expect("bind #e MAFTER|MCREATE #s");
    }

    let mut created =
        namec::create_chan_union(&srv_tgt, b"mcreate-skip-key", OWRITE, 0o644, &pg, false)
            .expect("union create must reach the MCREATE member");
    assert_eq!(created.dev, DEV_ENV, "must skip non-MCREATE DEV_SRV head and create in DEV_ENV");
    assert!(!srv_exists(b"mcreate-skip-key"), "non-MCREATE head must remain untouched");
    assert_eq!(devenv::write(&mut created, b"ok", u64::MAX).expect("write"), 2);
}

/// A union where no member carries MCREATE refuses creation cleanly.
#[test]
fn create_chan_union_without_any_mcreate_member_errors() {
    let _seam = seam_guard();
    install_group_hook_once();
    set_current_group(Arc::new(Lock::new("env", EnvGroup::new())));

    let pg = Lock::new("pgrp-no-mcreate", Pgrp::new());
    let slash = slash();
    bind_locked(&pg, &slash, "#e", "/dev", pgrp::MAFTER).expect("bind #e MAFTER /dev");
    let parent = resolve(&pg, &slash, "/dev").expect("/dev resolves");

    let err = err_of(namec::create_chan_union(&parent, b"forbidden", OWRITE, 0o644, &pg, false));
    assert_eq!(err, "mounted directory forbids creation");

    // Also when both union members are create-capable without MCREATE.
    let pg2 = Lock::new("pgrp-no-mcreate-2", Pgrp::new());
    let srv_tgt = crate::devsrv::attach();
    let env_root = devenv::attach(b"").expect("#e attach");
    {
        let n = LockNode::new();
        pg2.lock(&n).bind(env_root, &srv_tgt, pgrp::MAFTER).expect("bind #e MAFTER #s");
    }
    let err2 =
        err_of(namec::create_chan_union(&srv_tgt, b"forbidden2", OWRITE, 0o644, &pg2, false));
    assert_eq!(err2, "mounted directory forbids creation");
    assert!(!srv_exists(b"forbidden2"));
}

/// Single-member MREPL mount (`chain.len() == 1`, `mflag == 0`) still allows creation.
#[test]
fn create_chan_union_single_member_mrepl_without_mcreate_still_creates() {
    let _seam = seam_guard();
    install_group_hook_once();
    set_current_group(Arc::new(Lock::new("env", EnvGroup::new())));

    let pg = Lock::new("pgrp-mrepl", Pgrp::new());
    let slash = slash();
    bind_locked(&pg, &slash, "#e", "/dev", pgrp::MREPL).expect("bind #e MREPL /dev");
    let dev_tgt =
        namec::namec(b"/dev", &slash, &slash, &pg, NamecMode::MountTarget).expect("target /dev");

    let mut created =
        namec::create_chan_union(&dev_tgt, b"mrepl-key", OWRITE, 0o644, &pg, false)
            .expect("single-member MREPL mount without MCREATE must still create");
    assert_eq!(created.dev, DEV_ENV);
    assert_eq!(devenv::write(&mut created, b"mrepl-ok", u64::MAX).expect("write"), 8);
    let key = resolve(&pg, &slash, "#e/mrepl-key").expect("#e/mrepl-key resolves");
    let mut key = namec::open_chan(&key, OREAD).expect("open OREAD");
    let mut buf = [0u8; 16];
    let n = devenv::read(&mut key, &mut buf, u64::MAX).expect("read");
    assert_eq!(&buf[..n as usize], b"mrepl-ok");
}

/// When an MCREATE-eligible member runs and fails, its server error propagates
/// instead of falling through to a shadowed MCREATE member.
#[test]
fn create_chan_union_mcreate_preserves_server_error_over_shadowed_member() {
    let _seam = seam_guard();
    install_group_hook_once();
    set_current_group(Arc::new(Lock::new("env", EnvGroup::new())));

    let pg = Lock::new("pgrp-err-prop", Pgrp::new());
    let slash = slash();
    let dev_tgt =
        namec::namec(b"/dev", &slash, &slash, &pg, NamecMode::MountTarget).expect("target /dev");
    let env_root = devenv::attach(b"").expect("#e attach");
    let srv_root = crate::devsrv::attach();
    {
        let n = LockNode::new();
        let mut g = pg.lock(&n);
        // Chain: [#e (MCREATE), devroot /dev (0), #s (MCREATE)]
        g.bind(env_root, &dev_tgt, pgrp::MBEFORE | pgrp::MCREATE).expect("bind #e MBEFORE|MCREATE");
        g.bind(srv_root, &dev_tgt, pgrp::MAFTER | pgrp::MCREATE).expect("bind #s MAFTER|MCREATE");
    }

    let first = namec::create_chan_union(&dev_tgt, b"shadowed-dup", OWRITE, 0o644, &pg, false)
        .expect("first create lands in #e");
    assert_eq!(first.dev, DEV_ENV);

    let err = err_of(namec::create_chan_union(
        &dev_tgt,
        b"shadowed-dup",
        OWRITE,
        0o644,
        &pg,
        false,
    ));
    assert_eq!(err, "devenv: name exists");
    assert!(!srv_exists(b"shadowed-dup"), "refusal must not fall through to shadowed #s member");
}

/// RFNOLEGACY handling interacts cleanly with MCREATE filtering.
#[test]
fn create_chan_union_mcreate_preserves_rfnolegacy() {
    let _seam = seam_guard();
    install_group_hook_once();
    set_current_group(Arc::new(Lock::new("env", EnvGroup::new())));

    let slash = slash();

    // Case A: only MCREATE-eligible member is legacy-refused -> RFNOLEGACY.
    let pg_a = Lock::new("pgrp-leg-a", Pgrp::new());
    let dev_a =
        namec::namec(b"/dev", &slash, &slash, &pg_a, NamecMode::MountTarget).expect("target /dev");
    let mut leg_env = devenv::attach(b"").expect("#e attach");
    leg_env.untrusted_wire = true;
    {
        let n = LockNode::new();
        pg_a.lock(&n)
            .bind(leg_env, &dev_a, pgrp::MAFTER | pgrp::MCREATE)
            .expect("bind legacy #e while unflagged");
    }
    let err_a = as_no_legacy(|| {
        err_of(namec::create_chan_union(&dev_a, b"leg-a", OWRITE, 0o644, &pg_a, false))
    });
    assert_eq!(err_a, "create: permission denied: RFNOLEGACY");

    // Case B: legacy MCREATE head skipped in favor of trusted MCREATE tail.
    let pg_b = Lock::new("pgrp-leg-b", Pgrp::new());
    let dev_b =
        namec::namec(b"/dev", &slash, &slash, &pg_b, NamecMode::MountTarget).expect("target /dev");
    let mut leg_srv = crate::devsrv::attach();
    leg_srv.untrusted_wire = true;
    let trusted_env = devenv::attach(b"").expect("#e attach");
    {
        let n = LockNode::new();
        let mut g = pg_b.lock(&n);
        g.bind(leg_srv, &dev_b, pgrp::MBEFORE | pgrp::MCREATE).expect("bind legacy #s");
        g.bind(trusted_env, &dev_b, pgrp::MAFTER | pgrp::MCREATE).expect("bind trusted #e");
    }
    let created_b = as_no_legacy(|| {
        namec::create_chan_union(&dev_b, b"leg-b", OWRITE, 0o644, &pg_b, false)
            .expect("trusted MCREATE tail accepts when legacy head is refused")
    });
    assert_eq!(created_b.dev, DEV_ENV);
    assert!(!srv_exists(b"leg-b"));

    // Case C: legacy member without MCREATE does not mask Enocreate.
    let pg_c = Lock::new("pgrp-leg-c", Pgrp::new());
    let dev_c =
        namec::namec(b"/dev", &slash, &slash, &pg_c, NamecMode::MountTarget).expect("target /dev");
    let mut leg_nomcreate = devenv::attach(b"").expect("#e attach");
    leg_nomcreate.untrusted_wire = true;
    {
        let n = LockNode::new();
        pg_c.lock(&n).bind(leg_nomcreate, &dev_c, pgrp::MAFTER).expect("bind legacy #e no MCREATE");
    }
    let err_c = as_no_legacy(|| {
        err_of(namec::create_chan_union(&dev_c, b"leg-c", OWRITE, 0o644, &pg_c, false))
    });
    assert_eq!(err_c, "mounted directory forbids creation");

    // Case D: single-member MREPL mount with legacy member -> RFNOLEGACY.
    let pg_d = Lock::new("pgrp-leg-d", Pgrp::new());
    let dev_d =
        namec::namec(b"/dev", &slash, &slash, &pg_d, NamecMode::MountTarget).expect("target /dev");
    let mut leg_mrepl = devenv::attach(b"").expect("#e attach");
    leg_mrepl.untrusted_wire = true;
    {
        let n = LockNode::new();
        pg_d.lock(&n).bind(leg_mrepl, &dev_d, pgrp::MREPL).expect("bind legacy #e MREPL");
    }
    let err_d = as_no_legacy(|| {
        err_of(namec::create_chan_union(&dev_d, b"leg-d", OWRITE, 0o644, &pg_d, false))
    });
    assert_eq!(err_d, "create: permission denied: RFNOLEGACY");
}

/// `nomount = true` still bypasses a union mount that lacks MCREATE.
#[test]
fn create_chan_union_nomount_bypasses_union_without_mcreate() {
    let _seam = seam_guard();
    install_group_hook_once();
    set_current_group(Arc::new(Lock::new("env", EnvGroup::new())));

    let pg = Lock::new("pgrp-nomount-bypass", Pgrp::new());
    let env_tgt = devenv::attach(b"").expect("#e attach");
    let srv_root = crate::devsrv::attach();
    {
        let n = LockNode::new();
        // Union at #e with NO MCREATE on either member.
        pg.lock(&n).bind(srv_root, &env_tgt, pgrp::MAFTER).expect("bind #s MAFTER #e");
    }

    let err = err_of(namec::create_chan_union(&env_tgt, b"nm-key", OWRITE, 0o644, &pg, false));
    assert_eq!(err, "mounted directory forbids creation");

    let created = namec::create_chan_union(&env_tgt, b"nm-key", OWRITE, 0o644, &pg, true)
        .expect("nomount=true bypasses the union mount table");
    assert_eq!(created.dev, DEV_ENV);
    assert!(!srv_exists(b"nm-key"));
}
