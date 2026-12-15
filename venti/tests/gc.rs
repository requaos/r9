//! STOR-06: GC's sets — the per-arena presence over arena-local block
//! numbers, and the purge plan, the tag/index purge and the TRIM runs.

use std::cell::RefCell;
use std::rc::Rc;

use ds::tpht::store::{BoxedStore, TphtStore};
use venti::blockdev::{BlockDevice, DevError, MemDevice};
use venti::compress::{CompressError, CompressLevel, Compressor, ConsolidationPolicy, ZstdCodec};
use venti::format;
use venti::gc::{GcError, Referenced, Run, SweepMode, presence};
use venti::index::WORDS;
use venti::score::Score;
use venti::store::{Entry, OpenOptions, VentiStore};
use venti::tag::{BLOCK_SIZE, BlockType, CompressionAlgo, TAG_SLAB_SIZE};

const MIB: usize = 1024 * 1024;
const HEADER_REGION: usize = 65_536;
const PER_BLOCK: usize = BLOCK_SIZE + 1_024;
const ARENA_BLOCKS: usize = 256;
/// A device whose block count is exactly one test arena (arena shift 8).
const SMALL_DEVICE: usize = HEADER_REGION + ARENA_BLOCKS * PER_BLOCK;
/// Two test arenas: arena 0 is blocks 0..256, arena 1 is 256..448.
const TWO_ARENA_DEVICE: usize = HEADER_REGION + 448 * PER_BLOCK;

type Trims = Rc<RefCell<Vec<(u64, u64)>>>;
type Ops = Rc<RefCell<Vec<Op>>>;

fn options() -> OpenOptions {
    OpenOptions { budget_bytes: 64 * MIB as u64, sizing: None }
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

/// One device operation, as the purge tests need to order it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Op {
    Read { offset: u64, len: u64 },
    Write { offset: u64, len: u64 },
    Trim { offset: u64, len: u64 },
    Flush,
}

/// A `MemDevice` that records every TRIM and can answer one: the proof the
/// sweep issues the exact runs, and in the order the purge requires.
struct TrimDevice {
    inner: MemDevice,
    trims: Trims,
    log: Ops,
}

impl TrimDevice {
    fn new(inner: MemDevice) -> (TrimDevice, Trims, Ops) {
        let trims = Rc::new(RefCell::new(Vec::new()));
        let log = Rc::new(RefCell::new(Vec::new()));
        (TrimDevice { inner, trims: trims.clone(), log: log.clone() }, trims, log)
    }
}

impl BlockDevice for TrimDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        self.log.borrow_mut().push(Op::Read { offset, len: buf.len() as u64 });
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        self.log.borrow_mut().push(Op::Write { offset, len: buf.len() as u64 });
        self.inner.write_at(offset, buf)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.log.borrow_mut().push(Op::Flush);
        self.inner.flush()
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }

    fn trim(&mut self, offset: u64, len: u64) -> Result<(), DevError> {
        self.log.borrow_mut().push(Op::Trim { offset, len });
        self.trims.borrow_mut().push((offset, len));
        Ok(())
    }

    fn supports_trim(&self) -> bool {
        true
    }
}

fn open_trim(size: usize) -> (VentiStore<TrimDevice, BoxedStore<WORDS>>, Trims, Ops) {
    let mut dev = MemDevice::new(size);
    format::format_with_arena_shift(&mut dev, 8).expect("the device formats");
    let (device, trims, log) = TrimDevice::new(dev);
    let (store, _) = VentiStore::open_heap(device, options()).expect("the store opens");
    (store, trims, log)
}

fn referenced_at(arena: u64, locals: impl IntoIterator<Item = u32>) -> Referenced {
    let mut referenced = Referenced::new();
    for local in locals {
        referenced.insert(arena, local);
    }
    referenced
}

fn write_index(ops: &[Op], offset: u64) -> usize {
    ops.iter()
        .rposition(|op| matches!(op, Op::Write { offset: at, len } if *at == offset && *len == TAG_SLAB_SIZE as u64))
        .unwrap_or_else(|| panic!("no slab write at {offset}"))
}

fn trim_index(ops: &[Op], offset: u64) -> usize {
    ops.iter()
        .position(|op| matches!(op, Op::Trim { offset: at, .. } if *at == offset))
        .unwrap_or_else(|| panic!("no trim at {offset}"))
}

#[test]
fn the_purge_is_presence_minus_referenced() {
    let (mut store, trims, log) = open_trim(SMALL_DEVICE);
    let geometry = *store.geometry();
    let scores: Vec<Score> = (1..=4).map(|seed| put_block(&mut store, seed)).collect();
    let referenced = referenced_at(0, [1, 3]);

    let report = store
        .sweep(&[], SweepMode::Apply, None, move |_, _| Ok(referenced.clone()))
        .expect("the sweep runs");

    assert_eq!(report.presence_blocks, 4);
    assert_eq!(report.referenced_blocks, 2);
    assert_eq!(report.purged_blocks, 2, "exactly the two unreferenced blocks");
    let plan = &report.plans[0];
    assert_eq!(plan.arena, 0);
    assert_eq!(plan.blocks.iter().collect::<Vec<_>>(), vec![0, 2]);
    assert_eq!(plan.runs, vec![Run { first: 0, len: 1 }, Run { first: 2, len: 1 }]);

    let expected = vec![
        (geometry.arena_start, BLOCK_SIZE as u64),
        (geometry.arena_start + 2 * BLOCK_SIZE as u64, BLOCK_SIZE as u64),
    ];
    assert_eq!(*trims.borrow(), expected, "one trim per run, at its exact byte range");
    assert_eq!(report.trim_calls, 2);
    assert_eq!(report.trim_bytes, 2 * BLOCK_SIZE as u64);
    assert_eq!(report.trim_unsupported, 0);

    assert!(store.entry_of(&scores[0]).is_none(), "a purged score leaves the index");
    assert!(store.entry_of(&scores[2]).is_none());
    assert!(store.entry_of(&scores[1]).is_some(), "a referenced block is untouched");
    assert!(store.entry_of(&scores[3]).is_some());
    assert_eq!(store.get(&scores[0]), Err(venti::VentiError::NotFound), "a purged score is gone");
    assert!(store.tags_in_block(0).expect("the slab reads").is_empty());
    assert!(store.tags_in_block(2).expect("the slab reads").is_empty());
    assert_eq!(store.tags_in_block(1).expect("the slab reads").len(), 1);

    // Crash order: every purged block's slab is cleared before its run is trimmed.
    let ops = log.borrow().clone();
    for (block, offset) in
        [(0u64, geometry.arena_start), (2, geometry.arena_start + 2 * BLOCK_SIZE as u64)]
    {
        let slab = geometry.tag_addr(block, 0).expect("the tag address");
        assert!(
            write_index(&ops, slab) < trim_index(&ops, offset),
            "block {block} is cleared before its trim"
        );
    }
}

#[test]
fn contiguous_purged_blocks_merge_into_one_trim() {
    let (mut store, trims, _) = open_trim(SMALL_DEVICE);
    let geometry = *store.geometry();
    for seed in 1..=5 {
        put_block(&mut store, seed);
    }
    let referenced = referenced_at(0, [3]);
    let report = store
        .sweep(&[], SweepMode::Apply, None, move |_, _| Ok(referenced.clone()))
        .expect("the sweep runs");

    assert_eq!(report.purged_blocks, 4);
    assert_eq!(
        report.plans[0].runs,
        vec![Run { first: 0, len: 3 }, Run { first: 4, len: 1 }],
        "three contiguous blocks and one separate block are two runs"
    );
    assert_eq!(
        *trims.borrow(),
        vec![
            (geometry.arena_start, 3 * BLOCK_SIZE as u64),
            (geometry.arena_start + 4 * BLOCK_SIZE as u64, BLOCK_SIZE as u64),
        ]
    );
}

#[test]
fn a_run_never_crosses_an_arena_boundary() {
    let (mut store, trims, _) = open_trim(TWO_ARENA_DEVICE);
    let geometry = *store.geometry();
    for seed in 1..=260 {
        put_block(&mut store, seed);
    }
    let referenced = referenced_at(0, 0..250);
    let report = store
        .sweep(&[], SweepMode::Apply, None, move |_, _| Ok(referenced.clone()))
        .expect("the sweep runs");

    assert_eq!(report.arenas, 2, "blocks 0..260 touch both arenas");
    assert_eq!(report.purged_blocks, 10, "six at the end of arena 0 and four in arena 1");
    assert_eq!(report.plans[0].runs, vec![Run { first: 250, len: 6 }]);
    assert_eq!(report.plans[1].runs, vec![Run { first: 0, len: 4 }]);
    for plan in &report.plans {
        for run in &plan.runs {
            assert!(
                u64::from(run.first) + u64::from(run.len) <= 1 << geometry.arena_shift,
                "a run is bounded by its arena"
            );
        }
    }
    assert_eq!(
        *trims.borrow(),
        vec![
            (geometry.arena_start + 250 * BLOCK_SIZE as u64, 6 * BLOCK_SIZE as u64),
            (geometry.arena_start + 256 * BLOCK_SIZE as u64, 4 * BLOCK_SIZE as u64),
        ]
    );
}

#[test]
fn plan_only_writes_nothing_and_plans_the_same_sweep() {
    let mut dev = MemDevice::new(SMALL_DEVICE);
    format::format_with_arena_shift(&mut dev, 8).expect("the device formats");
    let before = dev.bytes().to_vec();
    let (device, trims, _) = TrimDevice::new(dev);
    let (mut store, _) = VentiStore::open_heap(device, options()).expect("the store opens");
    let scores: Vec<Score> = (1..=4).map(|seed| put_block(&mut store, seed)).collect();
    let planned_device = store.into_device().inner.bytes().to_vec();
    assert_ne!(planned_device, before, "the puts wrote");

    let (mut store, _, _) = {
        let (device, trims, log) = TrimDevice::new(MemDevice::from_bytes(&planned_device));
        let (store, _) = VentiStore::open_heap(device, options()).expect("the store reopens");
        (store, trims, log)
    };
    let referenced = referenced_at(0, [0]);
    let plan_report = store
        .sweep(&[], SweepMode::PlanOnly, None, |_, _| Ok(referenced.clone()))
        .expect("the plan completes");
    assert_eq!(plan_report.plans[0].blocks.iter().collect::<Vec<_>>(), vec![1, 2, 3]);
    assert_eq!(plan_report.purged_blocks, 3);
    assert_eq!(plan_report.trim_calls, 0, "PlanOnly issues no trim");
    assert_eq!(plan_report.trim_bytes, 0);
    assert!(trims.borrow().is_empty());
    assert_eq!(
        store.into_device().inner.bytes().to_vec(),
        planned_device,
        "PlanOnly writes nothing"
    );

    let (mut store, _, _) = {
        let (device, trims, log) = TrimDevice::new(MemDevice::from_bytes(&planned_device));
        let (store, _) = VentiStore::open_heap(device, options()).expect("the store reopens");
        (store, trims, log)
    };
    let applied = store
        .sweep(&[], SweepMode::Apply, None, |_, _| Ok(referenced.clone()))
        .expect("the sweep applies");
    assert_eq!(applied.plans, plan_report.plans, "the same plan, now applied");
    assert_eq!(applied.purged_blocks, plan_report.purged_blocks);
    assert_eq!(applied.trim_calls, 1, "blocks 1..4 are one contiguous run");
    for score in &scores[1..] {
        assert!(store.entry_of(score).is_none());
    }
}

#[test]
fn an_unsupported_trim_is_reported_not_fatal() {
    let mut dev = MemDevice::new(SMALL_DEVICE);
    format::format_with_arena_shift(&mut dev, 8).expect("the device formats");
    let (mut store, _) = VentiStore::open_heap(dev, options()).expect("the store opens");
    let scores: Vec<Score> = (1..=3).map(|seed| put_block(&mut store, seed)).collect();
    let referenced = Referenced::new();
    let report = store
        .sweep(&[], SweepMode::Apply, None, move |_, _| Ok(referenced.clone()))
        .expect("an unsupported trim does not fail the purge");

    assert_eq!(report.purged_blocks, 3);
    assert_eq!(report.runs, 1, "three contiguous blocks are one run");
    assert_eq!(report.trim_calls, 1);
    assert_eq!(report.trim_unsupported, 1, "the device's lack of TRIM is named");
    assert_eq!(report.trim_bytes, 0, "nothing was discarded");
    for score in &scores {
        assert!(store.entry_of(score).is_none(), "the purge happened anyway");
    }
}

#[test]
fn a_mark_abort_writes_nothing() {
    let mut dev = MemDevice::new(SMALL_DEVICE);
    format::format_with_arena_shift(&mut dev, 8).expect("the device formats");
    let (mut store, _) = VentiStore::open_heap(dev, options()).expect("the store opens");
    for seed in 1..=3 {
        put_block(&mut store, seed);
    }
    let before = store.into_device().bytes().to_vec();
    let (mut store, _) = VentiStore::open_heap(MemDevice::from_bytes(&before), options())
        .expect("the store reopens");
    let missing = [7u8; 32];
    let error = store
        .sweep(&[], SweepMode::Apply, None, |_, _| {
            Err(GcError::MarkIncomplete { score: missing, arena: None })
        })
        .expect_err("an incomplete mark refuses the sweep");
    assert_eq!(error, GcError::MarkIncomplete { score: missing, arena: None });
    assert_eq!(store.into_device().bytes().to_vec(), before, "not one byte moved");
}

/// The Zstd codec with a record of every level it was asked for: the proof
/// consolidation re-encodes at the 9-15 band's floor.
struct LevelRecorder {
    inner: ZstdCodec,
    levels: Rc<RefCell<Vec<CompressLevel>>>,
}

impl LevelRecorder {
    fn new() -> (LevelRecorder, Rc<RefCell<Vec<CompressLevel>>>) {
        let levels = Rc::new(RefCell::new(Vec::new()));
        (LevelRecorder { inner: ZstdCodec, levels: levels.clone() }, levels)
    }
}

impl Compressor for LevelRecorder {
    fn algo(&self) -> CompressionAlgo {
        self.inner.algo()
    }

    fn compress(
        &self,
        src: &[u8],
        level: CompressLevel,
        out: &mut [u8],
    ) -> Result<usize, CompressError> {
        self.levels.borrow_mut().push(level);
        self.inner.compress(src, level, out)
    }

    fn decompress(
        &self,
        src: &[u8],
        original_size: usize,
        out: &mut [u8],
    ) -> Result<usize, CompressError> {
        self.inner.decompress(src, original_size, out)
    }
}

/// Mark `scores` as they stand: the closure resolves each score's current
/// entry, so it is still exact after consolidation has moved them.
fn mark_scores<D: BlockDevice, S: TphtStore<WORDS>>(
    store: &VentiStore<D, S>,
    scores: &[Score],
) -> Result<Referenced, GcError> {
    let mut referenced = Referenced::new();
    for score in scores {
        let entry =
            store.entry_of(score).ok_or(GcError::MarkIncomplete { score: *score, arena: None })?;
        let geometry = store.geometry();
        referenced.insert(geometry.arena_of(entry.block), geometry.local_block(entry.block));
    }
    Ok(referenced)
}

#[test]
fn reencode_moves_the_entry_and_clears_the_old_tag() {
    let (mut store, _, _) = open_trim(SMALL_DEVICE);
    let score = put_block(&mut store, 7);
    let before = store.entry_of(&score).expect("the block is live");
    let (recorder, levels) = LevelRecorder::new();
    store.set_compressor(Box::new(recorder));

    let entry = store.reencode(&score, CompressLevel::Nine).expect("the re-encode runs");

    assert_eq!(entry.tag.blake3_tag, score, "the score does not change");
    assert_ne!(entry.block, before.block, "the entry moved to a new super-block");
    assert_eq!(store.entry_of(&score).expect("the index moved"), entry);
    assert_eq!(store.get(&score).expect("the block still reads"), payload(7));
    assert!(
        store.tags_in_block(before.block).expect("the old slab reads").is_empty(),
        "the old tag is cleared"
    );
    assert_eq!(store.tags_in_block(entry.block).expect("the new slab reads").len(), 1);
    assert_eq!(*levels.borrow(), vec![CompressLevel::Nine], "the level asked for is 9");
}

#[test]
fn a_below_forty_percent_arena_is_reencoded_at_level_nine() {
    let (mut store, trims, _) = open_trim(SMALL_DEVICE);
    let geometry = *store.geometry();
    let scores: Vec<Score> = (1..=77).map(|seed| put_block(&mut store, seed)).collect();
    let (recorder, levels) = LevelRecorder::new();
    store.set_compressor(Box::new(recorder));

    let report = store
        .sweep(&[], SweepMode::Apply, Some(ConsolidationPolicy::default()), |store, _| {
            mark_scores(store, &scores)
        })
        .expect("the sweep runs");

    assert_eq!(report.consolidation_planned, 77, "77/256 is 30%, below 40%");
    assert_eq!(report.reencoded_blocks, 77);
    assert_eq!(
        *levels.borrow(),
        vec![CompressLevel::Nine; 77],
        "every re-encode asks for the band's floor"
    );
    assert_eq!(report.purged_blocks, 77, "the old generation is unreferenced after the mark");
    for (seed, score) in (1..=77).zip(&scores) {
        assert_eq!(store.get(score).expect("every score still resolves"), payload(seed));
        let entry = store.entry_of(score).expect("the score is indexed");
        assert!(entry.block >= 77, "the entry points at the new generation");
    }
    for block in 0..77 {
        assert!(
            store.tags_in_block(block).expect("the old slab reads").is_empty(),
            "the old tag of block {block} is cleared"
        );
    }
    assert_eq!(
        *trims.borrow(),
        vec![(geometry.arena_start, 77 * BLOCK_SIZE as u64)],
        "the old generation is one contiguous run"
    );
}

#[test]
fn an_arena_at_fifty_percent_is_not_reencoded() {
    let (mut store, trims, _) = open_trim(SMALL_DEVICE);
    let scores: Vec<Score> = (1..=128).map(|seed| put_block(&mut store, seed)).collect();
    let entries: Vec<Entry> = scores.iter().map(|score| store.entry_of(score).unwrap()).collect();
    let (recorder, levels) = LevelRecorder::new();
    store.set_compressor(Box::new(recorder));

    let report = store
        .sweep(&[], SweepMode::Apply, Some(ConsolidationPolicy::default()), |store, _| {
            mark_scores(store, &scores)
        })
        .expect("the sweep runs");

    assert_eq!(report.consolidation_planned, 0, "128/256 is 50%, at or above 40%");
    assert!(levels.borrow().is_empty(), "the codec was never asked");
    assert_eq!(report.reencoded_blocks, 0);
    assert_eq!(report.purged_blocks, 0);
    for (score, entry) in scores.iter().zip(&entries) {
        assert_eq!(store.entry_of(score).expect("the entry is untouched"), *entry);
    }
    assert!(trims.borrow().is_empty());
}

#[test]
fn with_no_compressor_the_plan_is_recorded_and_nothing_moves() {
    let (mut store, _, _) = open_trim(SMALL_DEVICE);
    let scores: Vec<Score> = (1..=3).map(|seed| put_block(&mut store, seed)).collect();
    let entries: Vec<Entry> = scores.iter().map(|score| store.entry_of(score).unwrap()).collect();

    let report = store
        .sweep(&[], SweepMode::Apply, Some(ConsolidationPolicy::default()), |store, _| {
            mark_scores(store, &scores)
        })
        .expect("the sweep runs");

    assert_eq!(report.consolidation_planned, 3, "3/256 is below 40%: the plan is recorded");
    assert_eq!(report.reencoded_blocks, 0, "no codec moves no byte");
    assert_eq!(report.purged_blocks, 0);
    for (score, entry) in scores.iter().zip(&entries) {
        assert_eq!(store.entry_of(score).expect("the entry is untouched"), *entry);
    }
}

#[test]
fn overflowing_arena_id_never_aliases_arena_zero() {
    let mut store = open_small();
    put_block(&mut store, 1);
    let geometry = *store.geometry();
    // arena_shift is 8, so (1u64 << 56) << 8 wraps to 0 in checked_shl!
    let huge_arena = 1u64 << (64 - geometry.arena_shift as u32);
    assert_eq!(
        venti::gc::block_of(&geometry, huge_arena, 0),
        None,
        "overflowing arena_id must return None instead of aliasing block 0"
    );
    assert!(
        presence(&store, huge_arena).is_err(),
        "presence on overflowing arena_id must fail instead of scanning arena 0"
    );
}

#[test]
fn mark_abort_with_consolidation_policy_writes_nothing() {
    let mut dev = MemDevice::new(SMALL_DEVICE);
    format::format_with_arena_shift(&mut dev, 8).expect("the device formats");
    let (mut store, _) = VentiStore::open_heap(dev, options()).expect("the store opens");
    for seed in 1..=3 {
        put_block(&mut store, seed);
    }
    let before = store.into_device().bytes().to_vec();
    let (mut store, _) = VentiStore::open_heap(MemDevice::from_bytes(&before), options())
        .expect("the store reopens");
    store.set_compressor(Box::new(ZstdCodec));

    let missing = [9u8; 32];
    let err = store
        .sweep(&[], SweepMode::Apply, Some(ConsolidationPolicy::default()), |_, _| {
            Err(GcError::MarkIncomplete { score: missing, arena: None })
        })
        .expect_err("MarkIncomplete must abort sweep");
    assert_eq!(err, GcError::MarkIncomplete { score: missing, arena: None });
    assert_eq!(
        store.into_device().bytes().to_vec(),
        before,
        "MarkIncomplete with consolidation policy must not write a single byte"
    );
}

#[test]
fn sweeping_open_super_block_clears_open_super_before_next_put() {
    let (mut store, _, _) = open_trim(SMALL_DEVICE);
    let score = store.put(BlockType::Data, b"small block").expect("stores").score;
    assert_eq!(store.entry_of(&score).unwrap().block, 0);

    // Sweep everything away, including open super-block 0.
    let report = store
        .sweep(&[], SweepMode::Apply, None, |_, _| Ok(Referenced::new()))
        .expect("sweep runs");
    assert_eq!(report.purged_blocks, 1);

    // Next put should open a fresh super-block (block 1) instead of appending into trimmed block 0.
    let next = store.put(BlockType::Data, b"after purge").expect("stores");
    assert_eq!(store.entry_of(&next.score).unwrap().block, 1);
    assert_eq!(store.get(&next.score).unwrap(), b"after purge");
}
