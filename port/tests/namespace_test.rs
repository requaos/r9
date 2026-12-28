//! Host-side tests for the 05-04 namespace core (D-03): namec-style path
//! resolution with the hand-built device registry, the pgrp mount table,
//! union-directory resolution in 9k order, and the rfork group semantics.
//!
//! Semantics are pinned against the 9k donor (sys/src/9k/port/chan.c
//! namec/walk + cmount/cunmount, pgrp.c pgrpcpy) and the frozen flag
//! values (sys/include/libc.h:558-564 M*, :613-623 RF*).
//!
//! DEVIATION RECORDED (05-04 Task 2): the plan's <behavior> bullet says
//! "rfork(RFNAMEG) shares the same mount table; rfork(RFCNAMEG)
//! deep-copies" — that is INVERTED relative to fork(2) ("RFNAMEG: the new
//! process inherits a COPY of the parent's name space; otherwise the new
//! process SHARES the parent's name space.  RFCNAMEG: the new process
//! starts with a CLEAN name space"), 9k's sysproc.c sysrfork (RFNAMEG →
//! newpgrp+pgrpcpy; RFCNAMEG → newpgrp empty; neither → incref-share), and
//! the phase's own binding 05-03 finding ("newns's RFCNAMEG wipe discards
//! boot's mount table").  These tests pin the DONOR/fork(2) semantics:
//! neither-flag share, RFNAMEG copy, RFCNAMEG wipe.

use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

use port::dat::{Chan, DEV_CONS, DEV_MNT, DEV_PROC, DEV_ROOT, OREAD};
use port::devmnt::{self, Mnt, MntIo};
use port::devroot;
use port::mcslock::{Lock, LockNode};
use port::namec::{self, NamecMode};
use port::pgrp::{self, Pgrp};

/// The host test's union-table factory: the same coordinator the arch builds
/// on real frames, over the test-only boxed store.
fn install_union_factory() {
    use std::sync::Once;
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        port::pgrp::set_union_hooks(|layers| {
            let layers = layers
                .iter()
                .map(|(priority, soft)| {
                    port::union::UnionLayer::new(b"", *priority, false, *soft)
                })
                .collect();
            port::union::UnionTable::<ds::tpht::store::BoxedStore<4>>::new(layers, 32)
                .ok()
                .map(|table| {
                    Arc::new(table) as Arc<dyn port::union::UnionResolver>
                })
        });
    });
}

// ---------------------------------------------------------------------------
// Synthetic paqfs image (the paqfs_test.rs builder pattern, same spec:
// Harvey sys/src/cmd/paqfs/{paqfs.h,mkpaqfs.c}) — tree:
//   root
//   ├── boot/ → boot (file)
//   ├── dev/  → cons (file), kmsg (file)
//   └── proc/ (empty dir)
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

/// Harvey libflate adler32(0, buf, n): the seed-0 variant (see paqfs_test.rs).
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

/// Encode a PaqDir entry (paqfs_test.rs's put_dir_entry verbatim shape).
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

const BOOT_CONTENT: &[u8] = b"#!/boot/boot -- the real chain pid 1\n";
const CONS_CONTENT: &[u8] = b"devroot's cons file\n";
const KMSG_CONTENT: &[u8] = b"devroot's kmsg file\n";

static TREE: &[Node] = &[
    Node::Dir("boot", &[Node::File("boot", BOOT_CONTENT)]),
    Node::Dir(
        "dev",
        &[Node::File("cons", CONS_CONTENT), Node::File("kmsg", KMSG_CONTENT)],
    ),
    Node::Dir("proc", &[]),
];

static TEST_IMG: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

fn image() -> &'static [u8] {
    TEST_IMG.get_or_init(|| {
        let mut b = ImageBuilder::new("ns-test");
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
// Shared fixtures: the mounted devroot tree, a root slash chan, and a fresh
// pgrp.  mount_initrd is idempotent over the one shared image slice (every
// test publishes the SAME bytes).
// ---------------------------------------------------------------------------

fn slash() -> Chan {
    devroot::mount_initrd(image()).expect("mount_initrd");
    devroot::root().expect("root mounted").attach_root().expect("attach root")
}

fn resolve(
    pg: &Lock<Pgrp>,
    slash: &Chan,
    path: &str,
) -> core::result::Result<Chan, port::errstr::Words> {
    namec::namec(path.as_bytes(), slash, slash, pg, NamecMode::Open)
}

// ---------------------------------------------------------------------------
// namec: registry + devroot walk
// ---------------------------------------------------------------------------

#[test]
fn namec_resolves_device_path_through_registry() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    let c = resolve(&pg, &slash, "#c/cons").expect("#c/cons must resolve through the registry");
    assert_eq!(c.dev, DEV_CONS, "#c/cons must land on the devcons device");
    assert_eq!(c.qid.path, 1, "cons is qid path 1 (the preopen convention)");

    let p = resolve(&pg, &slash, "#p").expect("#p must resolve to the devproc root");
    assert_eq!(p.dev, DEV_PROC);

    assert!(resolve(&pg, &slash, "#z").is_err(), "unknown device char must error loudly");
}

#[test]
fn namec_devroot_multi_component_walk() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    let c = resolve(&pg, &slash, "/boot/boot").expect("/boot/boot must resolve");
    assert_eq!(c.dev, DEV_ROOT);
    assert_eq!(c.path.as_slice(), b"/boot/boot");
    let dir = devroot::root().unwrap().entry(&c).expect("devroot chan carries its paqfs entry");
    assert_eq!(dir.name.as_slice(), b"boot");
    assert_eq!(dir.length as usize, BOOT_CONTENT.len());

    // A relative path walks from dot (here dot == the root).
    let rel = namec::namec(b"boot/boot", &slash, &slash, &pg, NamecMode::Open)
        .expect("relative boot/boot must resolve from dot");
    assert_eq!(rel.qid.path, c.qid.path);

    assert!(resolve(&pg, &slash, "/boot/nosuch").is_err());
    assert!(resolve(&pg, &slash, "/boot/boot/cons").is_err(), "walk through a file must error");
}

// ---------------------------------------------------------------------------
// bind + union resolution (9k order: MBEFORE, underlying, MAFTER)
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
fn bind_locked(
    pg: &Lock<Pgrp>,
    slash: &Chan,
    src: &str,
    target: &str,
    flag: u32,
) -> core::result::Result<u64, port::errstr::Words> {
    // WR-04: resolution runs unlocked (namec snapshots per consult); the
    // lock covers the mount-table insert only (the syscall layer's shape).
    let s = namec::namec(src.as_bytes(), slash, slash, pg, NamecMode::BindSource)?;
    let t = namec::namec(target.as_bytes(), slash, slash, pg, NamecMode::MountTarget)?;
    let node = LockNode::new();
    pg.lock(&node).bind(s, &t, flag).map_err(port::errstr::Words::from)
}

#[test]
fn bind_mbefore_then_resolution_prefers_mounted() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    bind_locked(&pg, &slash, "#c", "/dev", pgrp::MBEFORE).expect("bind #c /dev MBEFORE");

    // The mounted tree wins over the underlying /dev's own cons file.
    let c = resolve(&pg, &slash, "/dev/cons").expect("/dev/cons through the union");
    assert_eq!(c.dev, DEV_CONS, "MBEFORE-mounted #c must shadow the underlying /dev/cons");

    // The underlying directory remains in the union: names only it has
    // still resolve through devroot.
    let k = resolve(&pg, &slash, "/dev/kmsg").expect("underlying /dev/kmsg still resolves");
    assert_eq!(k.dev, DEV_ROOT);
}

#[test]
fn bind_mrepl_replaces_union() {
    install_union_factory();
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    bind_locked(&pg, &slash, "#p", "/dev", pgrp::MREPL).expect("bind #p /dev MREPL");

    // MREPL removes the underlying directory from the union: devroot's
    // /dev/cons and /dev/kmsg are both unreachable now.
    assert!(resolve(&pg, &slash, "/dev/cons").is_err(), "MREPL must replace the underlying dir");
    assert!(resolve(&pg, &slash, "/dev/kmsg").is_err());

    let n = resolve(&pg, &slash, "/dev/123/note").expect("the MREPL mount serves its own names");
    assert_eq!(n.dev, DEV_PROC);
}

#[test]
fn bind_mafter_appends_after_underlying() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    bind_locked(&pg, &slash, "#p", "/dev", pgrp::MAFTER).expect("bind #p /dev MAFTER");

    // Underlying first: /dev/cons resolves through devroot, not the union tail.
    let c = resolve(&pg, &slash, "/dev/cons").expect("/dev/cons resolves");
    assert_eq!(c.dev, DEV_ROOT, "MAFTER entries resolve only after the underlying dir");

    // A name only the MAFTER entry serves still resolves (fallback order).
    let n = resolve(&pg, &slash, "/dev/123/note").expect("MAFTER tail fallback");
    assert_eq!(n.dev, DEV_PROC);
}

#[test]
fn union_walk_order_mbefore_underlying_mafter() {
    install_union_factory();
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    bind_locked(&pg, &slash, "#c", "/dev", pgrp::MBEFORE).expect("bind #c MBEFORE");
    bind_locked(&pg, &slash, "#p", "/dev", pgrp::MAFTER).expect("bind #p MAFTER");

    // 9k order: MBEFORE entries first, then the underlying dir, then MAFTER.
    assert_eq!(resolve(&pg, &slash, "/dev/cons").unwrap().dev, DEV_CONS, "MBEFORE head first");
    assert_eq!(resolve(&pg, &slash, "/dev/kmsg").unwrap().dev, DEV_ROOT, "underlying second");
    assert_eq!(resolve(&pg, &slash, "/dev/123/note").unwrap().dev, DEV_PROC, "MAFTER tail last");
}

// ---------------------------------------------------------------------------
// a union directory's LISTING (plan 13-01's deferred item 1 — the donor's
// unionread, 9/port/sysfile.c:323, over two devices: #c and the image)
// ---------------------------------------------------------------------------

/// `#c`'s files, its table's order.
const CONS_FILES: [&str; 17] = [
    "cons",
    "null",
    "user",
    "hostowner",
    "time",
    "consctl",
    "pid",
    "random",
    "urandom",
    "sysstat",
    "bintime",
    "swap",
    "sysname",
    "mnt",
    "principal",
    "platformseed",
    "reboot",
];

/// The image's own /dev.
const IMAGE_DEV: [&str; 2] = ["cons", "kmsg"];

/// The names a directory's stat(5) listing carries, in order: each record
/// is size[2] type[2] dev[4] qid[13] mode[4] atime[4] mtime[4] length[8],
/// then the length-prefixed strings (dat.rs's StatWriter).
fn listing_names(listing: &[u8]) -> Vec<String> {
    let mut at = 0;
    let mut names = Vec::new();
    while at + 2 <= listing.len() {
        let len = 2 + u16::from_le_bytes([listing[at], listing[at + 1]]) as usize;
        let record = &listing[at..at + len];
        let name_len = u16::from_le_bytes([record[41], record[42]]) as usize;
        names.push(String::from_utf8_lossy(&record[43..43 + name_len]).into_owned());
        at += len;
    }
    names
}

/// A directory's whole listing, read the way PREAD reads an fd: a first
/// read at `first`, then streaming pieces of `piece` bytes to their end.
fn read_listing(c: &mut Chan, first: u64, piece: usize) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = vec![0u8; piece];
    let mut offset = first;
    loop {
        let n = namec::pread(c, &mut buf, offset).expect("a directory read");
        if n == 0 {
            return out;
        }
        out.extend_from_slice(&buf[..n as usize]);
        offset = u64::MAX;
    }
}

#[test]
fn a_union_directory_lists_every_member_in_chain_order() {
    install_union_factory();
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();
    bind_locked(&pg, &slash, "#c", "/dev", pgrp::MBEFORE).expect("bind #c MBEFORE");

    // /dev is #c, then the image's own /dev: the listing runs through
    // both, each whole, in chain order — in one read or in bytes.  Until
    // 2026-12-08 it stopped at the head: thirteen names, the image's two
    // never seen, while a lookup of /dev/kmsg answered all along.
    let mut want: Vec<&str> = Vec::new();
    for name in CONS_FILES.iter().chain(IMAGE_DEV.iter()).copied() {
        if !want.contains(&name) {
            want.push(name);
        }
    }
    for piece in [4096usize, 256, 128] {
        let walked = resolve(&pg, &slash, "/dev").expect("/dev resolves");
        let mut dir = namec::open_chan(&walked, OREAD).expect("/dev opens");
        assert_eq!(
            listing_names(&read_listing(&mut dir, u64::MAX, piece)),
            want,
            "pieces of {piece}"
        );
    }

    // At its end the union stays ended; a read at offset 0 starts it over
    // (the donor's unionrewind); an offset in between is not the
    // devices': the donor passes none on, and the union reads on from
    // where it stands.
    let walked = resolve(&pg, &slash, "/dev").expect("/dev resolves");
    let mut dir = namec::open_chan(&walked, OREAD).expect("/dev opens");
    let whole = read_listing(&mut dir, u64::MAX, 512);
    let mut buf = [0u8; 64];
    assert_eq!(namec::pread(&mut dir, &mut buf, u64::MAX).unwrap(), 0);
    assert_eq!(namec::pread(&mut dir, &mut buf, 5).unwrap(), 0, "still at its end");
    assert_eq!(read_listing(&mut dir, 0, 512), whole, "offset 0 rewinds");

    // A directory's read advances the chan's offset whoever gave the
    // offset (the donor's `c->qid.type & QTDIR || offp == nil`): after a
    // read the caller placed at 0, a streaming one reads ON — the chan is
    // not at 0 — and the two are the whole listing.
    let walked = resolve(&pg, &slash, "/dev").expect("/dev resolves");
    let mut dir = namec::open_chan(&walked, OREAD).expect("/dev opens");
    let mut buf = [0u8; 100];
    let first = namec::pread(&mut dir, &mut buf, 0).unwrap();
    assert!(first > 0);
    let mut both = buf[..first as usize].to_vec();
    both.extend(read_listing(&mut dir, u64::MAX, 512));
    assert_eq!(both, whole, "a streaming read after one placed at 0 reads on");

    // A dup of the descriptor shares the union itself: made after a read,
    // it carries the offset that read left (a value copy — dat.rs's dup)
    // and reads on from where the union stands.  The union is not rewound
    // for it: only a read at 0 does that.
    let walked = resolve(&pg, &slash, "/dev").expect("/dev resolves");
    let mut dir = namec::open_chan(&walked, OREAD).expect("/dev opens");
    assert!(dir.is_union_dir(), "the opened directory knows its union");
    let mut buf = [0u8; 256];
    let head = namec::pread(&mut dir, &mut buf, u64::MAX).unwrap();
    let mut consumed = 0usize;
    let mut count = 0usize;
    while consumed + 2 <= head as usize {
        let record = 2 + u16::from_le_bytes([buf[consumed], buf[consumed + 1]]) as usize;
        assert!(consumed + record <= head as usize, "split stat record");
        consumed += record;
        count += 1;
    }
    assert_eq!(consumed, head as usize, "whole-record directory read");
    assert!(count >= 1 && head < whole.len() as u64, "head {head} of {}", whole.len());
    let mut twin = dir.dup();
    let mut rest = buf[..head as usize].to_vec();
    rest.extend(read_listing(&mut twin, u64::MAX, 128));
    assert_eq!(rest.len(), whole.len(), "the dup reads on from where the first stopped");
    assert_eq!(rest, whole);

    // A replaced point is one member: the listing is that member's alone,
    // and no union stands behind it.
    let pg = Lock::new("pgrp-test", Pgrp::new());
    bind_locked(&pg, &slash, "#c", "/dev", pgrp::MREPL).expect("bind #c MREPL");
    let walked = resolve(&pg, &slash, "/dev").expect("/dev resolves");
    let mut dir = namec::open_chan(&walked, OREAD).expect("/dev opens");
    assert!(!dir.is_union_dir());
    assert_eq!(listing_names(&read_listing(&mut dir, u64::MAX, 512)), CONS_FILES.to_vec());
}

#[test]
fn bind_to_nonexistent_target_errors() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    // Pitfall-8 contract: MCREATE permits later creation IN the mounted
    // directory; it does not conjure the mount target itself.
    assert!(bind_locked(&pg, &slash, "#c", "/nosuchdir", pgrp::MBEFORE).is_err());
    assert!(bind_locked(&pg, &slash, "#c", "/nosuchdir", pgrp::MBEFORE | pgrp::MCREATE).is_err());
    assert!(bind_locked(&pg, &slash, "#c", "/dev/kmsg", pgrp::MAFTER).is_err(),
        "a union bind (non-MREPL) onto a non-directory must error (9k cmount)");
}

// ---------------------------------------------------------------------------
// rfork group semantics (fork(2) + 9k sysrfork — see the header deviation
// note: the plan's behavior bullet inverted RFNAMEG/RFCNAMEG)
// ---------------------------------------------------------------------------

#[test]
fn rfork_group_semantics_share_copy_wipe() {
    let slash = slash();

    // neither RFNAMEG nor RFCNAMEG (with RFPROC): the child SHARES the
    // parent's group — one Arc, one table; a bind through the child's
    // handle is visible through the parent's.
    let parent = Arc::new(Lock::new("pgrp-test", Pgrp::new()));
    let child = parent.clone(); // the Arc-share (proc.rs wires the flags)
    bind_locked(&child, &slash, "#c", "/dev", pgrp::MBEFORE).expect("child bind");
    assert_eq!(
        resolve(&parent, &slash, "/dev/cons").unwrap().dev,
        DEV_CONS,
        "shared group: the child's bind is visible to the parent"
    );

    // RFNAMEG: the child inherits a COPY of the parent's group — the
    // child's later binds are invisible to the parent (9k pgrpcpy).
    let node = LockNode::new();
    let copied = Arc::new(Lock::new("pgrp-test", parent.lock(&node).deep_copy()));
    // the copy carries the parent's mounts...
    assert_eq!(resolve(&copied, &slash, "/dev/cons").unwrap().dev, DEV_CONS,
        "the copied group starts with the parent's mounts");
    bind_locked(&copied, &slash, "#p", "/proc", pgrp::MREPL).expect("copy bind");
    assert!(resolve(&parent, &slash, "/proc/1/note").is_err(),
        "RFCOPY (RFNAMEG): the child's bind is invisible to the parent");

    // RFCNAMEG: the child starts with a CLEAN (empty) group — the wipe
    // (9k sysrfork: newpgrp, no pgrpcpy; the 05-03 finding's mechanism).
    let wiped = Lock::new("pgrp-test", Pgrp::new());
    assert!(
        resolve(&wiped, &slash, "/dev/cons").unwrap().dev == DEV_ROOT,
        "a fresh group has no mounts: /dev/cons resolves to the underlying dir"
    );
}

// ---------------------------------------------------------------------------
// unmount
// ---------------------------------------------------------------------------

#[test]
fn unmount_removes_and_errors_on_never_mounted() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    // The syscall layer's target shape: resolve the MOUNT POINT chan
    // (Amount — no final redirect) BEFORE taking the table lock (namec
    // consults the table itself — resolving under the held lock would
    // re-enter the mcslock).
    let devpoint = || namec::namec(b"/dev", &slash, &slash, &pg, NamecMode::MountTarget).unwrap();
    let node = LockNode::new();
    let point = devpoint();
    assert!(
        pg.lock(&node).unmount(&point, None, None).is_err(),
        "unmount of a never-mounted point must error"
    );

    bind_locked(&pg, &slash, "#c", "/dev", pgrp::MBEFORE).expect("bind");
    assert_eq!(resolve(&pg, &slash, "/dev/cons").unwrap().dev, DEV_CONS);

    // Remove the named entry: the #c mount leaves the union; the
    // underlying /dev is all that remains.  The mount's chan comes back
    // for the caller's close (the donor's mountfree) — the #c root's
    // identity, and nothing else: the point stays.
    let cons_root = namec::namec(b"#c", &slash, &slash, &pg, NamecMode::BindSource).unwrap();
    let point = devpoint();
    let removed =
        pg.lock(&node).unmount(&point, Some(&cons_root), None).expect("unmount the #c entry");
    assert_eq!(removed.len(), 1, "the named entry's chan alone");
    assert_eq!(
        (removed[0].dev, removed[0].devno, removed[0].qid.path),
        (DEV_CONS, cons_root.devno, cons_root.qid.path),
        "it is the #c root that was bound"
    );
    for c in &removed {
        namec::close_chan(c);
    }
    assert_eq!(
        resolve(&pg, &slash, "/dev/cons").unwrap().dev,
        DEV_ROOT,
        "after unmount the underlying directory serves /dev again"
    );

    // The same unmount a second time errors (the entry is gone).
    let point = devpoint();
    assert!(
        pg.lock(&node).unmount(&point, Some(&cons_root), None).is_err(),
        "a removed entry errors on re-unmount"
    );

    // Whole-point unmount (nil name): everything at /dev goes.
    bind_locked(&pg, &slash, "#c", "/dev", pgrp::MBEFORE).expect("rebind");
    let point = devpoint();
    let removed = pg.lock(&node).unmount(&point, None, None).expect("whole-point unmount");
    // The point's own chan, then each member's: the #c entry and the
    // underlying directory's.
    let ident = |c: &Chan| (c.dev, c.devno, c.qid.path);
    assert_eq!(removed.len(), 3, "the point's chan and both members'");
    assert_eq!(ident(&removed[0]), ident(&point), "the point's own chan comes first");
    assert_eq!(ident(&removed[1]), ident(&cons_root), "then the #c entry's");
    assert_eq!(ident(&removed[2]), ident(&point), "then the underlying directory's");
    for c in &removed {
        namec::close_chan(c);
    }
    assert_eq!(resolve(&pg, &slash, "/dev/cons").unwrap().dev, DEV_ROOT);
}

// ---------------------------------------------------------------------------
// 19-10 Leg-1 cont 6: the donor closepgrp mount half (take_mount_chans)
// ---------------------------------------------------------------------------

/// At namespace-group death the mount table's chans must LEAVE the table
/// for close-dispatch — the donor's closepgrp -> Mhead/Mount free ->
/// cclose(m->to) chain.  Without it the mount ROOT fid (the attach fid —
/// rio's wsys attach carries a window ref in xfidattach's
/// `if(!newlymade) incref(w)`) never Tclunks: `exit` in a rio window
/// releases every cons fid but the attach ref leaks and the window never
/// deletes (the owner's live report at the pinned tree).
#[test]
fn take_mount_chans_empties_the_table_and_returns_every_chan() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();
    let node = LockNode::new();
    bind_locked(&pg, &slash, "#c", "/dev", pgrp::MREPL).expect("bind #c /dev MREPL");
    bind_locked(&pg, &slash, "#p", "/dev", pgrp::MBEFORE).expect("bind #p /dev MBEFORE");

    let chans = pg.lock(&node).take_mount_chans();
    // The table is now EMPTY (a second take returns nothing) — the
    // donor's closepgrp consumed the mount list.
    assert!(pg.lock(&node).take_mount_chans().is_empty(), "the table drains whole");
    // Every mount point contributed its `from` chan plus its chain
    // entries (the #c and #p mounts + each union's underlying member).
    // The precise count is layout-dependent; the invariant is that BOTH
    // bound devices' chans are present: at least one chan with dev
    // DEV_CONS (the #c mount's `to`) and one with DEV_PROC.
    let has = |d: usize| chans.iter().any(|c| c.dev == d);
    assert!(has(DEV_CONS), "the #c mount's chan is in the drain set");
    assert!(has(DEV_PROC), "the #p mount's chan is in the drain set");
    // The mount points' `from` chans (the /dev target) are in the set
    // too — the whole table, chans and chains both.  Both binds target
    // the SAME point, so the table holds ONE MountPoint whose chain
    // carries both mounts: from + [to_#c, to_#p, the underlying /dev
    // member] = 4 chans... or a merged 3-entry shape when the first
    // MREPL bind made the underlying member one with the point — the
    // invariant that matters is emptiness + both devices present.
    assert!(
        chans.len() >= 3,
        "the shared point's from + both mounts' tos minimum; got {}",
        chans.len()
    );
}

// ---------------------------------------------------------------------------
// Plan 13-01, deferred item 4 (fix D): namec's error words — the failing
// path prefix (namelenerror) and the device's own words, union chains trying
// every member and reporting the last member's words, non-directory walks
// stopping with the prefix up to the file itself.
// ---------------------------------------------------------------------------

#[test]
fn namec_reports_the_failing_path_and_the_devices_words() {
    let pg = Lock::new("pgrp-test", Pgrp::new());
    let slash = slash();

    let err_text = |path: &[u8]| -> String {
        namec::namec(path, &slash, &slash, &pg, NamecMode::Open)
            .err()
            .expect("the walk is refused")
            .to_string()
    };

    // Plain device miss carries the failing path and the device's own words.
    assert_eq!(err_text(b"#c/no-such"), "'#c/no-such' devcons: name not found");
    // A missing intermediate element reports only the prefix up to that element.
    assert_eq!(err_text(b"#c/no-such/deeper/still"), "'#c/no-such' devcons: name not found");
    // Device-specific refusals survive intact.
    assert_eq!(err_text(b"#p/notapid"), "'#p/notapid' devproc: not a numeric process name");
    assert_eq!(err_text(b"#p/1/bogus"), "'#p/1/bogus' devproc: unknown per-process name");
    assert_eq!(err_text(b"#d/bogus"), "'#d/bogus' devdup: not an fd number");
    // Walking through a non-directory stops before any device walk, with the
    // prefix up to the non-directory itself and Plan 9's Enotdir.
    assert_eq!(err_text(b"#c/null/foo"), "'#c/null' not a directory");
    assert_eq!(err_text(b"/boot/boot/child"), "'/boot/boot' not a directory");
    // Pre-walk errors remain bare (donor: e.nerror == 0).
    assert_eq!(err_text(b""), "namec: empty file name");
    assert_eq!(err_text(b"#?"), "namec: unknown # device");

    // Union chain: a member whose refusal is not "not found" (#p saying
    // "not a numeric process name") does NOT stop the walk — the next member
    // (#c) still answers /dev/null (the donor's ewalk loop).  When every
    // member fails, the LAST member's words are reported with the failing path.
    bind_locked(&pg, &slash, "#c", "/dev", pgrp::MREPL).expect("bind #c /dev MREPL");
    bind_locked(&pg, &slash, "#p", "/dev", pgrp::MBEFORE).expect("bind #p /dev MBEFORE");
    assert_eq!(
        resolve(&pg, &slash, "/dev/null").expect("#c answers behind #p").dev,
        DEV_CONS,
        "a non-numeric refusal in the head does not mask a later union member"
    );
    assert_eq!(err_text(b"/dev/missing"), "'/dev/missing' devcons: name not found");
    // Bind #p MAFTER #c (chain is [#p, #c, #p]): now #p is last, so its words
    // are the ones reported for a non-numeric name.
    bind_locked(&pg, &slash, "#p", "/dev", pgrp::MAFTER).expect("bind #p /dev MAFTER");
    assert_eq!(err_text(b"/dev/missing"), "'/dev/missing' devproc: not a numeric process name");

    // Single quotes in a failing path are rc-quoted (`''`), and long paths
    // elide to `...<suffix>` via namelenerror, staying under ERRMAX.
    assert_eq!(err_text(b"#c/it's"), "'#c/it''s' devcons: name not found");
    let mut long_path = b"#c/".to_vec();
    long_path.extend_from_slice(&[b'x'; 120]);
    let long_err = err_text(&long_path);
    assert!(long_err.starts_with("'..."), "long path elides with ...: {long_err}");
    assert!(long_err.ends_with("devcons: name not found"), "keeps device words: {long_err}");
    assert!(long_err.len() < port::errstr::ERRMAX, "bounded by ERRMAX: {}", long_err.len());
}

// ---------------------------------------------------------------------------
// Per-probe soft-mount deadlines (MNT_MESH_SOFT over DEV_MNT)
// ---------------------------------------------------------------------------

const FAKE_TVERSION: u8 = 100;
const FAKE_RVERSION: u8 = 101;
const FAKE_TATTACH: u8 = 104;
const FAKE_RATTACH: u8 = 105;
const FAKE_RERROR: u8 = 107;
const FAKE_TWALK: u8 = 110;
const FAKE_RWALK: u8 = 111;
const FAKE_TCLUNK: u8 = 120;
const FAKE_RCLUNK: u8 = 121;

const FAKE_ROOT_QID: u64 = 0x9001;
const SOFT_WALK_QID: u64 = 0x5001;
const FALLBACK_WALK_QID: u64 = 0x6001;
const QTDIR_BYTE: u8 = 0x80;

struct FakeMntState {
    pending: Option<Vec<u8>>,
    reply: VecDeque<u8>,
    silent: bool,
    walk_calls: usize,
    clunk_calls: usize,
    walk_qid: u64,
}

struct FakeMntIo {
    state: FakeState,
}

type FakeState = Arc<Mutex<FakeMntState>>;

impl FakeMntIo {
    fn read(&self, buf: &mut [u8], timeout_ms: u64) -> port::Result<u64> {
        let mut st = self.state.lock().unwrap();
        if st.reply.is_empty() {
            let req = st.pending.take().expect("fake devmnt: read without a request");
            match fake_reply(&mut st, &req, timeout_ms) {
                Ok(frame) => st.reply.extend(frame),
                Err(err) => return Err(err),
            }
        }
        let n = st.reply.len().min(buf.len());
        for slot in buf.iter_mut().take(n) {
            *slot = st.reply.pop_front().unwrap_or(0);
        }
        Ok(n as u64)
    }
}

impl MntIo for FakeMntIo {
    fn write_msg(&mut self, buf: &[u8]) -> port::Result<u64> {
        let mut st = self.state.lock().unwrap();
        assert!(st.pending.is_none(), "fake devmnt: two requests before a reply");
        st.pending = Some(buf.to_vec());
        Ok(buf.len() as u64)
    }

    fn read_some(&mut self, buf: &mut [u8]) -> port::Result<u64> {
        self.read(buf, 0)
    }

    fn read_deadline(&mut self, buf: &mut [u8], timeout_ms: u64) -> port::Result<u64> {
        self.read(buf, timeout_ms)
    }
}

fn fake_frame(typ: u8, tag: u16, body: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(7 + body.len());
    out.extend_from_slice(&((7 + body.len()) as u32).to_le_bytes());
    out.push(typ);
    out.extend_from_slice(&tag.to_le_bytes());
    out.extend_from_slice(body);
    out
}

fn fake_qid(typ: u8, path: u64) -> Vec<u8> {
    let mut out = Vec::with_capacity(13);
    out.push(typ);
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&path.to_le_bytes());
    out
}

fn fake_reply(st: &mut FakeMntState, req: &[u8], timeout_ms: u64) -> port::Result<Vec<u8>> {
    if req.len() < 7 {
        return Err("fake devmnt: runt request");
    }
    let typ = req[4];
    let tag = u16::from_le_bytes([req[5], req[6]]);
    match typ {
        FAKE_TVERSION => {
            let offer = u32::from_le_bytes(req[7..11].try_into().unwrap());
            let msize = offer.min(8192);
            let mut body = Vec::new();
            body.extend_from_slice(&msize.to_le_bytes());
            body.extend_from_slice(&(devmnt::VERSION9P.len() as u16).to_le_bytes());
            body.extend_from_slice(devmnt::VERSION9P);
            Ok(fake_frame(FAKE_RVERSION, tag, &body))
        }
        FAKE_TATTACH => Ok(fake_frame(FAKE_RATTACH, tag, &fake_qid(QTDIR_BYTE, FAKE_ROOT_QID))),
        FAKE_TWALK => {
            let nwname = u16::from_le_bytes([req[15], req[16]]);
            if nwname == 0 {
                return Ok(fake_frame(FAKE_RWALK, tag, &0u16.to_le_bytes()));
            }
            st.walk_calls += 1;
            if st.silent {
                assert!(timeout_ms > 0, "fake soft mount: an unbounded walk reached a silent peer");
                return Err("devmnt: read deadline expired");
            }
            let mut body = Vec::new();
            body.extend_from_slice(&1u16.to_le_bytes());
            body.extend_from_slice(&fake_qid(0, st.walk_qid));
            Ok(fake_frame(FAKE_RWALK, tag, &body))
        }
        FAKE_TCLUNK => {
            st.clunk_calls += 1;
            Ok(fake_frame(FAKE_RCLUNK, tag, &[]))
        }
        _ => {
            let ename = b"fake devmnt: unsupported request";
            let mut body = Vec::new();
            body.extend_from_slice(&(ename.len() as u16).to_le_bytes());
            body.extend_from_slice(ename);
            Ok(fake_frame(FAKE_RERROR, tag, &body))
        }
    }
}

fn fake_mnt(silent: bool, walk_qid: u64) -> (Arc<Mnt>, FakeState) {
    let state = Arc::new(Mutex::new(FakeMntState {
        pending: None,
        reply: VecDeque::new(),
        silent,
        walk_calls: 0,
        clunk_calls: 0,
        walk_qid,
    }));
    let read = FakeMntIo { state: Arc::clone(&state) };
    let write = FakeMntIo { state: Arc::clone(&state) };
    let mnt =
        Arc::new(Mnt::negotiate(Box::new(read), Box::new(write), 0).expect("fake 9P negotiation"));
    (mnt, state)
}

/// Fallback mounted MREPL at /dev, then a soft peer MBEFORE it: the chain is
/// [soft, fallback] and the soft layer wins while it answers.
fn soft_over_fallback(soft_silent: bool) -> (Lock<Pgrp>, Chan, FakeState, FakeState) {
    install_union_factory();
    let pg = Lock::new("pgrp-soft-deadline", Pgrp::new());
    let slash = slash();
    let (fallback, fallback_state) = fake_mnt(false, FALLBACK_WALK_QID);
    let (soft, soft_state) = fake_mnt(soft_silent, SOFT_WALK_QID);
    let fallback_root = devmnt::attach_as(&fallback, b"glenda", b"").expect("attach fallback");
    let soft_root = devmnt::attach_as(&soft, b"glenda", b"").expect("attach soft");
    let target = namec::namec(b"/dev", &slash, &slash, &pg, NamecMode::MountTarget)
        .expect("resolve the mount target");
    {
        let node = LockNode::new();
        let mut group = pg.lock(&node);
        group.bind(fallback_root, &target, pgrp::MREPL).expect("bind fallback");
        group.bind(soft_root, &target, pgrp::MBEFORE | pgrp::MNT_MESH_SOFT).expect("bind soft");
    }
    (pg, slash, soft_state, fallback_state)
}

#[test]
fn a_soft_probe_deadline_times_out_over_an_unbounded_session() {
    let (pg, slash, soft, fallback) = soft_over_fallback(true);
    let c = resolve(&pg, &slash, "/dev/softprobe").expect("the fallback answers");
    assert_eq!(c.dev, DEV_MNT, "the fallback is a mounted tree");
    assert_eq!(c.qid.path, FALLBACK_WALK_QID, "the healthy replica serves the file");
    assert_eq!(soft.lock().unwrap().walk_calls, 1, "the silent soft layer was probed once");
    assert_eq!(fallback.lock().unwrap().walk_calls, 1, "the fallback answered the probe");
}

#[test]
fn a_degraded_soft_layer_receives_no_further_probes() {
    let (pg, slash, soft, _fallback) = soft_over_fallback(true);
    let first = resolve(&pg, &slash, "/dev/softprobe").expect("the fallback answers");
    assert_eq!(first.qid.path, FALLBACK_WALK_QID);
    assert_eq!(soft.lock().unwrap().walk_calls, 1, "the timeout degraded the soft layer");

    let second = resolve(&pg, &slash, "/dev/another").expect("the fallback still answers");
    assert_eq!(second.qid.path, FALLBACK_WALK_QID);
    assert_eq!(
        soft.lock().unwrap().walk_calls,
        1,
        "a degraded soft layer is bypassed, not probed again"
    );
}

#[test]
fn a_cached_soft_route_fails_over_when_the_layer_goes_silent() {
    let (pg, slash, soft, fallback) = soft_over_fallback(false);
    let first = resolve(&pg, &slash, "/dev/cached").expect("the soft layer answers first");
    assert_eq!(first.qid.path, SOFT_WALK_QID, "the soft head wins and is cached");
    assert_eq!(soft.lock().unwrap().walk_calls, 1);

    soft.lock().unwrap().silent = true;
    let second = resolve(&pg, &slash, "/dev/cached").expect("the cached route fails over");
    assert_eq!(second.qid.path, FALLBACK_WALK_QID, "the fallback serves the same call");
    assert_eq!(soft.lock().unwrap().walk_calls, 2, "the cached fast path probed the stale layer");
    assert_eq!(fallback.lock().unwrap().walk_calls, 2, "the retry resolved the fallback");

    let third = resolve(&pg, &slash, "/dev/cached").expect("the fallback route is cached");
    assert_eq!(third.qid.path, FALLBACK_WALK_QID);
    assert_eq!(soft.lock().unwrap().walk_calls, 2, "the degraded soft layer stays bypassed");
}
