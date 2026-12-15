//! STOR-06: Fossil's mark over the surviving roots — blocks shared by two
//! roots visited once, pointer children followed, data leaves, and a missing
//! root or child refused as `MarkIncomplete` before anything is purged.

use std::cell::RefCell;
use std::rc::Rc;

use ds::tpht::store::{BoxedStore, TphtStore};
use fossil::dir::Dir;
use fossil::fs::{Fs, FsOptions};
use fossil::gc::{GcError, mark};
use fossil::tree;
use venti::blockdev::{BlockDevice, DevError, MemDevice};
use venti::compress::{CompressLevel, ConsolidationPolicy};
use venti::format;
use venti::gc::{SweepMode, presence};
use venti::index::WORDS;
use venti::score::{Score, score_of};
use venti::store::{OpenOptions, VentiStore};
use venti::tag::{BLOCK_SIZE, BlockType};

const MIB: usize = 1024 * 1024;
const BUDGET: u64 = 64 * MIB as u64;
const CACHE_BYTES: usize = 1 << 20;
const DAY: u64 = 86_400;
const DEVICE: usize = 16 * MIB;
/// 64 blocks: the end-to-end store is small and its occupancy stays above 40%.
const E2E_DEVICE: usize = 65_536 + 64 * (BLOCK_SIZE + 1_024);

type TestFs<D> = Fs<D, BoxedStore<WORDS>>;
type Trims = Rc<RefCell<Vec<(u64, u64)>>>;

/// A `MemDevice` that records every TRIM and answers it, so the end-to-end
/// leg can assert the runs the sweep issued.
struct TrimDevice {
    inner: MemDevice,
    trims: Trims,
}

impl TrimDevice {
    fn new(inner: MemDevice) -> (TrimDevice, Trims) {
        let trims = Rc::new(RefCell::new(Vec::new()));
        (TrimDevice { inner, trims: trims.clone() }, trims)
    }
}

impl BlockDevice for TrimDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        self.inner.write_at(offset, buf)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.inner.flush()
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn trim(&mut self, offset: u64, len: u64) -> Result<(), DevError> {
        self.trims.borrow_mut().push((offset, len));
        Ok(())
    }

    fn supports_trim(&self) -> bool {
        true
    }
}

fn options() -> FsOptions {
    FsOptions::new(BUDGET, CACHE_BYTES)
}

/// Format a store with the tests' small arena and open a filesystem on it.
fn format_fs() -> TestFs<MemDevice> {
    let mut dev = MemDevice::new(DEVICE);
    format::format_with_arena_shift(&mut dev, 8).expect("the device formats");
    let (mut store, _) =
        VentiStore::open_heap(dev, OpenOptions { budget_bytes: BUDGET, sizing: None })
            .expect("the store opens");
    let dir = Dir::new();
    let (root, _) = tree::build(&mut store, dir.bytes()).expect("the root builds");
    store.set_user_root(&root).expect("the root is stored");
    Fs::from_store(store, options()).expect("the filesystem opens")
}

/// One data block's plaintext: the bytes and zero padding to 64 KiB.
fn padded(bytes: &[u8]) -> Vec<u8> {
    let mut block = vec![0u8; BLOCK_SIZE];
    block[..bytes.len()].copy_from_slice(bytes);
    block
}

fn referenced<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    referenced: &venti::gc::Referenced,
    score: &Score,
) -> bool {
    let entry = store.entry_of(score).expect("the block is live");
    let geometry = store.geometry();
    referenced.contains(geometry.arena_of(entry.block), geometry.local_block(entry.block))
}

#[test]
fn mark_visits_blocks_shared_by_two_roots_once() {
    let mut fs = format_fs();
    fs.create(b"shared").expect("the file is created");
    fs.write(b"shared", 0, b"shared bytes").expect("the file is written");
    fs.create(b"changing").expect("the file is created");
    fs.write(b"changing", 0, b"first").expect("the file is written");
    fs.commit(b"s1", 0, CompressLevel::Three).expect("the commit lands");
    fs.write(b"changing", 0, b"second").expect("the file is rewritten");
    fs.commit(b"s2", DAY, CompressLevel::Three).expect("the commit lands");

    let rows = fs.snapshots().expect("the table reads");
    assert_eq!(rows.len(), 2, "both snapshots are retained");
    let s1 = rows[0].root;
    let s2 = rows[1].root;
    let roots = fs.surviving_roots().expect("the roots read");
    let store = fs.into_store();

    let all = mark(&store, &roots).expect("the mark completes");
    let shared = score_of(&padded(b"shared bytes"));
    assert!(referenced(&store, &all, &shared), "the shared file is in both roots");

    let r1 = mark(&store, &[s1]).expect("s1 marks").blocks();
    let r2 = mark(&store, &[s2]).expect("s2 marks").blocks();
    let both = mark(&store, &[s1, s2]).expect("both mark").blocks();
    assert!(both < r1 + r2, "a block shared by both roots is visited once");
    assert!(both >= r1.max(r2), "the union covers each root");
}

#[test]
fn mark_follows_pointer_children_and_stops_at_data_leaves() {
    let mut fs = format_fs();
    fs.create(b"big").expect("the file is created");
    fs.write(b"big", 0, &vec![0x5Au8; 70_000]).expect("70 KiB is written");
    fs.create(b"leaf").expect("the file is created");
    fs.write(b"leaf", 0, &vec![0x01u8; BLOCK_SIZE]).expect("a full data block is written");

    let pointer_score = fs.lookup(b"big").expect("the file is found").score;
    let leaf_score = fs.lookup(b"leaf").expect("the file is found").score;
    let root = fs.root();
    let store = fs.into_store();
    let all = mark(&store, &[root]).expect("the mark completes");

    let pointer = store.entry_of(&pointer_score).expect("the pointer is live");
    assert_eq!(
        BlockType::from_u8(pointer.tag.block_type),
        Some(BlockType::Pointer),
        "70 KiB is a pointer root"
    );
    assert!(referenced(&store, &all, &pointer_score), "the pointer block is referenced");

    let bytes = store.get(&pointer_score).expect("the pointer block reads");
    assert_eq!(bytes.len(), BLOCK_SIZE);
    let mut children = 0;
    for chunk in bytes.chunks_exact(32) {
        let mut child = [0u8; 32];
        child.copy_from_slice(chunk);
        if child == [0u8; 32] {
            continue;
        }
        children += 1;
        assert!(referenced(&store, &all, &child), "a pointer child is followed");
    }
    assert_eq!(children, 2, "a 70 KiB file has two data children");
    assert!(referenced(&store, &all, &leaf_score), "a data block is a leaf and referenced");
}

#[test]
fn a_missing_root_is_mark_incomplete_and_nothing_moves() {
    let fs = format_fs();
    let store = fs.into_store();
    let missing = score_of(b"not in this store");
    let before = store.live_entries().expect("the tag count reads");
    let error = mark(&store, &[missing]).expect_err("the mark refuses");
    assert_eq!(error, GcError::MarkIncomplete { score: missing, arena: None });
    assert_eq!(store.live_entries().expect("the tag count reads"), before, "no tag moved");
}

#[test]
fn a_missing_pointer_child_is_mark_incomplete() {
    let fs = format_fs();
    let mut store = fs.into_store();
    let missing = score_of(b"missing child");
    let mut block = vec![0u8; BLOCK_SIZE];
    block[..32].copy_from_slice(&missing);
    let pointer = store.put(BlockType::Pointer, &block).expect("the pointer stores").score;
    let error = mark(&store, &[pointer]).expect_err("the mark refuses");
    assert_eq!(error, GcError::MarkIncomplete { score: missing, arena: Some(0) });
}

#[test]
fn a_dropped_snapshot_purges_only_its_unique_blocks_and_both_trees_read() {
    let (device, trims) = TrimDevice::new(MemDevice::new(E2E_DEVICE));
    let mut fs = Fs::format(device, options()).expect("the filesystem formats");
    let files = 11;
    let body = |i: usize| -> Vec<u8> { format!("file number {i}").into_bytes() };
    for i in 0..files {
        let name = format!("f{i}");
        fs.create(name.as_bytes()).expect("the file is created");
        fs.write(name.as_bytes(), 0, &body(i)).expect("the file is written");
    }
    fs.commit(b"s1", 0, CompressLevel::Three).expect("s1 lands");
    let s1_root = fs.snapshots().expect("the table reads")[0].root;
    let old_data = score_of(&padded(&body(0)));
    fs.write(b"f0", 0, b"second version").expect("f0 is rewritten");
    fs.commit(b"s2", 30 * DAY, CompressLevel::Three).expect("s2 lands");

    let rows = fs.snapshots().expect("the table reads");
    assert_eq!(rows.len(), 1, "retention dropped s1");
    assert_eq!(rows[0].root, fs.root(), "s2 names the live root");

    let roots = fs.surviving_roots().expect("the roots read");
    let mut store = fs.into_store();
    let geometry = *store.geometry();
    assert!(store.entry_of(&old_data).is_some(), "the dropped data is still stored");
    assert!(store.entry_of(&s1_root).is_some(), "the dropped root is still stored");
    let before = presence(&store, 0).expect("presence reads");
    let referenced = mark(&store, &roots).expect("the mark completes");
    let expected =
        before.live.difference(referenced.arena(0).expect("the live tree is in arena 0")).len();

    let report = store
        .sweep(&roots, SweepMode::Apply, Some(ConsolidationPolicy::default()), mark)
        .expect("the sweep runs");

    assert_eq!(report.reencoded_blocks, 0, "59/64 blocks is above 40%: no consolidation");
    assert_eq!(report.purged_blocks, expected, "exactly presence minus the mark");
    assert!(expected >= 3, "the dropped root, its data and the old table are garbage");
    assert!(store.entry_of(&old_data).is_none(), "the dropped snapshot's data block is purged");
    assert!(store.entry_of(&s1_root).is_none(), "the dropped snapshot's root is purged");

    let purged = before.live.difference(referenced.arena(0).expect("the live tree"));
    for local in purged.iter() {
        assert!(
            store.tags_in_block(u64::from(local)).expect("the slab reads").is_empty(),
            "a purged block's tags are cleared"
        );
    }
    for score in [old_data, s1_root] {
        assert!(store.entry_of(&score).is_none());
    }
    for i in 1..files {
        let live = score_of(&padded(&body(i)));
        assert!(store.entry_of(&live).is_some(), "a shared file's block is untouched");
    }

    assert_eq!(report.trim_calls, report.runs, "one TRIM per run");
    assert_eq!(report.trim_bytes, report.purged_blocks * BLOCK_SIZE as u64);
    assert!(!trims.borrow().is_empty());
    for &(offset, len) in trims.borrow().iter() {
        assert_eq!(offset % BLOCK_SIZE as u64, 0);
        assert_eq!(len % BLOCK_SIZE as u64, 0);
        assert!(offset >= geometry.arena_start);
        assert!(
            offset + len <= geometry.arena_start + 64 * BLOCK_SIZE as u64,
            "a run stays inside the one arena the store has"
        );
    }

    let mut fs = Fs::from_store(store, options()).expect("the filesystem reopens");
    for i in 0..files {
        let name = format!("f{i}");
        let expect = if i == 0 { b"second version".to_vec() } else { body(i) };
        let mut buf = vec![0u8; expect.len()];
        assert_eq!(
            fs.read(name.as_bytes(), 0, &mut buf).expect("the live file reads"),
            expect.len()
        );
        assert_eq!(buf, expect, "the live tree reads every byte");
    }
    let rows = fs.snapshots().expect("the table still reads after the sweep");
    assert_eq!(rows.len(), 1);
    let s2 = rows[0].root;
    {
        let view = fs.at(s2).expect("the retained snapshot opens");
        for i in 0..files {
            let name = format!("f{i}");
            let expect = if i == 0 { b"second version".to_vec() } else { body(i) };
            let mut buf = vec![0u8; expect.len()];
            assert_eq!(
                view.read(name.as_bytes(), 0, &mut buf).expect("the snapshot file reads"),
                expect.len()
            );
            assert_eq!(buf, expect, "the retained tree reads every byte");
        }
    }

    let roots = fs.surviving_roots().expect("the roots read");
    let mut store = fs.into_store();
    let again = store
        .sweep(&roots, SweepMode::Apply, Some(ConsolidationPolicy::default()), mark)
        .expect("the second sweep runs");
    assert_eq!(again.purged_blocks, 0, "a second sweep purges nothing");
    assert_eq!(again.reencoded_blocks, 0, "no codec: consolidation moves no byte");
}

#[test]
fn corrupt_excess_pointer_depth_and_zero_score_subdir_are_mark_incomplete() {
    let fs = format_fs();
    let mut store = fs.into_store();

    // 1. A pointer chain deeper than MAX_DEPTH (e.g. 7 pointer levels) must be refused.
    let leaf = store.put(BlockType::Data, &[0xABu8; 64]).unwrap().score;
    let mut cur = leaf;
    for level in 0..(fossil::tree::MAX_DEPTH + 2) {
        let mut blk = vec![0u8; BLOCK_SIZE];
        blk[..32].copy_from_slice(&cur);
        // Make each pointer block distinct so Venti dedup does not collapse the chain.
        blk[BLOCK_SIZE - 8..].copy_from_slice(&(level as u64).to_le_bytes());
        cur = store.put(BlockType::Pointer, &blk).unwrap().score;
    }
    // Wrap in a Meta root or directory entry so `mark` walks the over-deep pointer tree.
    let mut dir = fossil::dir::Dir::new();
    dir.push(&fossil::dir::DirEntry::file(b"deep".to_vec(), cur, 64, 0)).unwrap();
    let dir_root = store.put(BlockType::Data, dir.bytes()).unwrap().score;
    assert!(
        matches!(mark(&store, &[dir_root]), Err(GcError::MarkIncomplete { .. })),
        "pointer chain deeper than MAX_DEPTH must be refused as MarkIncomplete"
    );

    // 2. A directory entry with KIND_DIR and ZERO_SCORE is corrupt and must fail mark.
    let mut bad_dir = fossil::dir::Dir::new();
    bad_dir
        .push(&fossil::dir::DirEntry::dir(
            b"broken_sub".to_vec(),
            fossil::tree::ZERO_SCORE,
            16,
            0,
        ))
        .unwrap();
    let bad_dir_root = store.put(BlockType::Data, bad_dir.bytes()).unwrap().score;
    assert!(
        matches!(mark(&store, &[bad_dir_root]), Err(GcError::MarkIncomplete { .. })),
        "KIND_DIR with ZERO_SCORE must fail mark as MarkIncomplete"
    );
}
