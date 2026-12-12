//! STOR-06: GC's sets — the per-arena presence over arena-local block
//! numbers, and the purge plan, the tag/index purge and the TRIM runs.

use ds::tpht::store::{BoxedStore, TphtStore};
use venti::blockdev::{BlockDevice, MemDevice};
use venti::format;
use venti::gc::presence;
use venti::index::WORDS;
use venti::score::Score;
use venti::store::{OpenOptions, VentiStore};
use venti::tag::{BLOCK_SIZE, BlockType};

const MIB: usize = 1024 * 1024;
const HEADER_REGION: usize = 65_536;
const PER_BLOCK: usize = BLOCK_SIZE + 1_024;
const ARENA_BLOCKS: usize = 256;
/// A device whose block count is exactly one test arena (arena shift 8).
const SMALL_DEVICE: usize = HEADER_REGION + ARENA_BLOCKS * PER_BLOCK;

fn options() -> OpenOptions {
    OpenOptions { budget_bytes: 32 * MIB as u64 }
}

fn open_small() -> VentiStore<MemDevice, BoxedStore<WORDS>> {
    let mut dev = MemDevice::new(SMALL_DEVICE);
    format::format_with_arena_shift(&mut dev, 8).expect("the device formats");
    VentiStore::open_heap(dev, options()).expect("the store opens").0
}

/// A deterministic, incompressible payload: one tag per super-block.
fn payload(seed: u64) -> Vec<u8> {
    let mut state = seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1;
    let mut bytes = vec![0u8; 40 * 1024];
    for byte in &mut bytes {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        *byte = (state >> 32) as u8;
    }
    bytes
}

fn put_block<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &mut VentiStore<D, S>,
    seed: u64,
) -> Score {
    store.put(BlockType::Data, &payload(seed)).expect("the block stores").score
}

#[test]
fn presence_names_exactly_the_live_blocks_of_a_small_arena() {
    let mut store = open_small();
    for seed in 1..=3 {
        put_block(&mut store, seed);
    }
    let arena = presence(&store, 0).expect("the presence reads");
    assert_eq!(arena.arena, 0);
    assert_eq!(arena.blocks, ARENA_BLOCKS as u64, "a test arena is 256 blocks");
    let live: Vec<u32> = arena.live.iter().collect();
    assert_eq!(live, vec![0, 1, 2], "exactly the blocks the three puts opened");

    let beyond = presence(&store, 1).expect("an arena past the device is empty");
    assert_eq!(beyond.blocks, 0);
    assert!(beyond.live.is_empty());
}

#[test]
fn an_empty_arena_holds_no_live_block() {
    let store = open_small();
    let arena = presence(&store, 0).expect("the presence reads");
    assert!(arena.live.is_empty(), "a fresh store has no live tag");
    assert_eq!(arena.blocks, ARENA_BLOCKS as u64, "the capacity is the occupancy denominator");
}
