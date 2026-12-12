//! STOR-09's host half (D-29): a 300 TiB sparse file formats, writes and
//! reads blocks past 4 GiB, reopens with a block count past `u32::MAX`, and
//! leaves only a few allocated bytes behind.

#![cfg(unix)]

mod support;

use std::path::PathBuf;
use std::time::{Instant, SystemTime, UNIX_EPOCH};

use venti::format;
use venti::plan::{SizingPlan, store_blocks};
use venti::store::{OpenOptions, VentiStore};
use venti::tag::{BLOCK_SIZE, BlockType};

use support::file_device::FileDevice;

const TIB: u64 = 1 << 40;
const MIB: u64 = 1 << 20;
const BUDGET: u64 = 256 * MIB;
const STORE_BYTES: u64 = 300 * TIB;

/// A temp path no other run of this test uses.
fn temp_path() -> PathBuf {
    let stamp = SystemTime::now().duration_since(UNIX_EPOCH).expect("the clock").as_nanos();
    std::env::temp_dir().join(format!("r9-venti-13-07-{}-{stamp}", std::process::id()))
}

#[test]
fn a_300_tib_sparse_file_formats_round_trips_and_reopens() {
    let started = Instant::now();
    let path = temp_path();
    // ext4 caps a file at 16 TiB, so a CI runner cannot back this image;
    // the live leg is the owner's/manual venue, not CI (D-35).  Skip with a
    // named line rather than failing the suite on a filesystem limit.
    let mut dev = match FileDevice::new_sparse(&path, STORE_BYTES) {
        Ok(dev) => dev,
        Err(err) => {
            eprintln!(
                "scale: SKIP — this filesystem cannot back a 300 TiB sparse file ({err}); \
                 the live leg is manual-only (D-35)"
            );
            return;
        }
    };
    let geometry = format::format(&mut dev).expect("the 300 TiB store formats");
    let allocated_after_format = dev.allocated_bytes().expect("the file's allocated blocks");

    assert_eq!(geometry.block_count, 4_955_731_456, "300 TiB at 64 KiB + 1 KiB a block");
    assert!(geometry.block_count > u32::MAX as u64, "the block count is past 32 bits");
    assert_eq!(
        geometry.block_count,
        store_blocks(STORE_BYTES, geometry.arena_shift).expect("the geometry's count"),
        "the plan's arithmetic is the geometry's"
    );
    assert_eq!(geometry.tag_start, 65_536, "the tag region starts after the 64 KiB header");
    assert_eq!(geometry.arena_start % 65_536, 0, "the arena is 64 KiB-aligned");
    assert!(geometry.arena_start > u32::MAX as u64, "the arena starts past 4 GiB");

    let last_tag = geometry.tag_addr(geometry.block_count - 1, 15).expect("the last block's tag");
    assert!(last_tag > u32::MAX as u64, "the last block's tag is past 4 GiB");
    println!(
        "scale: block_count = {} (> u32::MAX); arena_start = {}; last tag = {}; allocated after \
         format = {}",
        geometry.block_count, geometry.arena_start, last_tag, allocated_after_format
    );

    let plan = SizingPlan::for_store(STORE_BYTES, geometry.arena_shift, BUDGET).expect("the plan");
    let (mut store, report) = VentiStore::open_heap(
        dev,
        OpenOptions { budget_bytes: BUDGET, sizing: Some(plan.clone()) },
    )
    .expect("the store opens");
    assert_eq!(report.store_blocks, geometry.block_count, "the report names the store");
    assert_eq!(report.sizing, plan, "the report names the plan");
    assert_eq!(report.replay_blocks, 0, "a fresh store replays nothing");

    let full_a = vec![0xA1u8; BLOCK_SIZE];
    let full_b = vec![0xB2u8; BLOCK_SIZE];
    let full_c = vec![0xC3u8; BLOCK_SIZE];
    let small_a = b"the first small block".to_vec();
    let small_b = vec![0x5Au8; 4096];

    // Interleaved so every put opens a super-block: five tags in five
    // blocks, and the reopen replays five slabs, not the store's billions.
    let mut blocks: Vec<(venti::score::Score, Vec<u8>)> = Vec::new();
    for payload in [&full_a, &small_a, &full_b, &small_b, &full_c] {
        let outcome = store.put(BlockType::Data, payload).expect("the block stores");
        assert!(!outcome.already_present, "a distinct block is new");
        blocks.push((outcome.score, payload.clone()));
    }
    for (score, payload) in &blocks {
        assert_eq!(&store.get(score).expect("the block reads"), payload, "the block round-trips");
    }

    let dev = store.into_device();
    let (store, report) =
        VentiStore::open_heap(dev, OpenOptions { budget_bytes: BUDGET, sizing: Some(plan) })
            .expect("the store reopens");
    assert_eq!(report.replay_blocks, blocks.len() as u64, "only the written blocks replay");
    assert!(
        report.replay_blocks < report.store_blocks,
        "the replay is the written blocks, not the store's block count"
    );
    for (score, payload) in &blocks {
        assert_eq!(
            &store.get(score).expect("the block reads after the reopen"),
            payload,
            "the block round-trips after the reopen"
        );
    }

    let dev = store.into_device();
    let allocated = dev.allocated_bytes().expect("the file's allocated blocks");
    println!(
        "scale: allocated = {} bytes after 5 blocks and a reopen; elapsed = {} ms",
        allocated,
        started.elapsed().as_millis()
    );
    assert!(allocated < 64 * MIB, "the sparse file allocates {allocated} bytes, not 300 TiB");
    drop(dev);
    assert!(!path.exists(), "the file is removed on drop");
}
