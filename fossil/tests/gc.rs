//! STOR-06: Fossil's mark over the surviving roots — blocks shared by two
//! roots visited once, pointer children followed, data leaves, and a missing
//! root or child refused as `MarkIncomplete` before anything is purged.

use ds::tpht::store::{BoxedStore, TphtStore};
use fossil::dir::Dir;
use fossil::fs::{Fs, FsOptions};
use fossil::gc::{GcError, mark};
use fossil::tree;
use venti::blockdev::{BlockDevice, MemDevice};
use venti::compress::CompressLevel;
use venti::format;
use venti::index::WORDS;
use venti::score::{Score, score_of};
use venti::store::{OpenOptions, VentiStore};
use venti::tag::{BLOCK_SIZE, BlockType};

const MIB: usize = 1024 * 1024;
const BUDGET: u64 = 32 * MIB as u64;
const CACHE_BYTES: usize = 1 << 20;
const DAY: u64 = 86_400;
const DEVICE: usize = 16 * MIB;

type TestFs = Fs<MemDevice, BoxedStore<WORDS>>;

fn options() -> FsOptions {
    FsOptions::new(BUDGET, CACHE_BYTES)
}

/// Format a store with the tests' small arena and open a filesystem on it.
fn format_fs() -> TestFs {
    let mut dev = MemDevice::new(DEVICE);
    format::format_with_arena_shift(&mut dev, 8).expect("the device formats");
    let (mut store, _) =
        VentiStore::open_heap(dev, OpenOptions { budget_bytes: BUDGET }).expect("the store opens");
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
