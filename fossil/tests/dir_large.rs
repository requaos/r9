//! STOR-12: one directory of 10,000 entries — created, listed, looked up
//! entry by entry, rewritten, renamed, removed and pruned to its header,
//! with no entry lost or duplicated and the directory spanning more than one
//! 64 KiB block and more than one pointer-block entry.

use std::collections::BTreeSet;
use std::time::Instant;

use ds::tpht::store::BoxedStore;
use fossil::FossilError;
use fossil::dir::{DIR_HEADER_SIZE, KIND_FILE};
use fossil::fs::{Fs, FsOptions};
use fossil::tree::{SCORES_PER_BLOCK, blocks_for, depth_for};
use venti::blockdev::SparseDevice;
use venti::index::WORDS;
use venti::tag::BLOCK_SIZE;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
const LARGE: usize = if cfg!(miri) { 64 } else { 10_000 };

type TestFs = Fs<SparseDevice, BoxedStore<WORDS>>;

fn options() -> FsOptions {
    FsOptions { budget_bytes: 32 * MIB, cache_bytes: 256 * 1024 }
}

fn names(suffix: u32) -> Vec<Vec<u8>> {
    (0..LARGE).map(|index| format!("f{index:05}-{suffix}").into_bytes()).collect()
}

#[test]
fn ten_thousand_entries_are_created_listed_looked_up_renamed_removed_and_pruned() {
    let start = Instant::now();
    let suffix = std::process::id();
    let all = names(suffix);
    let mut fs: TestFs =
        Fs::format(SparseDevice::new(8 * GIB), options()).expect("the filesystem formats");

    for name in &all {
        fs.create(name).expect("the entry creates");
    }
    let created = start.elapsed();

    let root = fs.lookup(b"/").expect("the root is there");
    let blocks = blocks_for(root.size);
    assert!(root.size > BLOCK_SIZE as u64, "the root spans {} bytes", root.size);
    assert!(blocks > 1, "the root directory occupies {blocks} blocks");
    assert_eq!(depth_for(blocks), 1, "one pointer level; depth is {}", depth_for(blocks));
    assert!(blocks <= SCORES_PER_BLOCK as u64, "one pointer block covers {blocks} entries");
    println!(
        "dir_large: {LARGE} creates in {created:?}; root {} bytes, {blocks} blocks, depth {}",
        root.size,
        depth_for(blocks)
    );

    let mut listed = Vec::new();
    let count = fs.list(b"/", |entry| listed.push(entry.name.clone())).expect("the root lists");
    assert_eq!(count, LARGE, "the listing count is exactly {LARGE}");
    let listed_set: BTreeSet<Vec<u8>> = listed.iter().cloned().collect();
    assert_eq!(listed_set.len(), LARGE, "no name is listed twice");
    assert_eq!(listed_set, all.iter().cloned().collect::<BTreeSet<_>>(), "the name set is exact");

    for (index, name) in all.iter().enumerate() {
        let entry = fs.lookup(name).expect("every name is found");
        assert_eq!(entry.name, *name, "entry {index} returns its own name");
        assert_eq!(entry.kind, KIND_FILE);
    }
    let looked_up = start.elapsed();
    println!("dir_large: {LARGE} lookups by {looked_up:?}");

    let payload = vec![0xA5u8; BLOCK_SIZE];
    for (index, name) in all.iter().enumerate() {
        if index % 100 == 0 {
            fs.write(name, 0, &payload).expect("one block stores into every hundredth file");
        }
    }
    for (index, name) in all.iter().enumerate() {
        let entry = fs.lookup(name).expect("the entry survives the rewrite");
        let expected = if index % 100 == 0 { BLOCK_SIZE as u64 } else { 0 };
        assert_eq!(entry.size, expected, "entry {index}'s size survives the rewrite");
        if index % 100 == 0 {
            let mut buf = [0u8; 16];
            assert_eq!(fs.read(name, 0, &mut buf).expect("the block reads"), 16);
            assert_eq!(buf, [0xA5u8; 16]);
        }
    }
    let mut after = Vec::new();
    let count = fs.list(b"/", |entry| after.push(entry.name.clone())).expect("the root lists");
    assert_eq!(count, LARGE, "a same-name rewrite leaves one live entry per name");
    assert_eq!(
        after.into_iter().collect::<BTreeSet<_>>().len(),
        LARGE,
        "no name is duplicated after the rewrites"
    );

    let renamed = 100.min(LARGE);
    for index in 0..renamed {
        let from = format!("f{index:05}-{suffix}").into_bytes();
        let to = format!("r{index:05}-{suffix}").into_bytes();
        fs.rename(&from, &to).expect("the entry renames");
    }
    for index in 0..renamed {
        let old = format!("f{index:05}-{suffix}").into_bytes();
        let new = format!("r{index:05}-{suffix}").into_bytes();
        assert_eq!(
            fs.lookup(&old).expect_err("the old name is gone"),
            FossilError::NotFound,
            "old name {index} is gone"
        );
        assert_eq!(fs.lookup(&new).expect("the new name is there").kind, KIND_FILE);
    }

    let mut remaining: Vec<Vec<u8>> = Vec::with_capacity(LARGE);
    for (index, name) in all.iter().enumerate() {
        if index < renamed {
            remaining.push(format!("r{index:05}-{suffix}").into_bytes());
        } else {
            remaining.push(name.clone());
        }
    }
    for name in &remaining {
        fs.remove(name).expect("the entry removes");
    }
    assert_eq!(fs.list(b"/", |_| {}).expect("the root lists"), 0, "no entry survives");
    let root = fs.lookup(b"/").expect("the root is still there");
    assert_eq!(
        root.size, DIR_HEADER_SIZE as u64,
        "the directory compacted to its header: {} bytes",
        root.size
    );
    let total = start.elapsed();
    println!(
        "dir_large: {LARGE} removes done; total {total:?}; final root {} bytes (header {})",
        root.size, DIR_HEADER_SIZE
    );

    let dev = fs.into_store().into_device();
    let mut reopened: TestFs = Fs::open(dev, options()).expect("the empty filesystem reopens");
    assert_eq!(reopened.list(b"/", |_| {}).expect("the root lists after reopen"), 0);
    assert_eq!(
        reopened.lookup(b"/").expect("the root is there after reopen").size,
        DIR_HEADER_SIZE as u64
    );
}
