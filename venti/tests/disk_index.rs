use std::cell::RefCell;
use std::rc::Rc;

use ds::tpht::store::BoxedStore;
use venti::blockdev::{BlockDevice, DevError, MemDevice, SparseDevice};
use venti::disk_index::{DiskIndex, format_index};
use venti::format;
use venti::gc::{Referenced, SweepMode};
use venti::index::{Insert, ScoreIndex, WORDS};
use venti::plan::SizingPlan;
use venti::score::{Score, head_fold, score_of};
use venti::store::{OpenOptions, VentiStore};

const MIB: u64 = 1024 * 1024;
const TIB: u64 = 1u64 << 40;
const BUDGET: u64 = 64 * MIB;
const RAM_CACHE_BUDGET: u64 = 4096;

struct Shared<D> {
    inner: Rc<RefCell<D>>,
}

impl<D> Clone for Shared<D> {
    fn clone(&self) -> Shared<D> {
        Shared { inner: Rc::clone(&self.inner) }
    }
}

impl<D> Shared<D> {
    fn new(device: D) -> Shared<D> {
        Shared { inner: Rc::new(RefCell::new(device)) }
    }
}

impl<D: BlockDevice> BlockDevice for Shared<D> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        self.inner.borrow().read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        self.inner.borrow_mut().write_at(offset, buf)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.inner.borrow_mut().flush()
    }

    fn size(&self) -> u64 {
        self.inner.borrow().size()
    }

    fn trim(&mut self, offset: u64, len: u64) -> Result<(), DevError> {
        self.inner.borrow_mut().trim(offset, len)
    }
}

fn options() -> OpenOptions {
    OpenOptions { budget_bytes: BUDGET, sizing: None }
}

fn mined_block(counter: u32, len: usize) -> (Vec<u8>, Score) {
    let mut next = counter;
    loop {
        let mut data = vec![0xA5u8; len];
        data[..4].copy_from_slice(&next.to_le_bytes());
        data[4..8].copy_from_slice(&0x5A5A_5A5Au32.to_le_bytes());
        let score = score_of(&data);
        if head_fold(&score) & 1 == 0 {
            return (data, score);
        }
        next = next.wrapping_add(1);
    }
}

fn colliding_scores(count: usize, start: u32) -> Vec<Score> {
    let mut scores = Vec::with_capacity(count);
    let mut counter = start;
    while scores.len() < count {
        let bytes = counter.to_le_bytes();
        let score = score_of(&bytes);
        if head_fold(&score) & 1 == 0 {
            scores.push(score);
        }
        counter = counter.wrapping_add(1);
    }
    scores
}

#[test]
fn disk_index_exceeds_ram_cache_without_index_full() {
    let mut index_dev = MemDevice::new(512 * 1024);
    format_index(&mut index_dev, 2048).expect("the disk index formats");
    let mut index = DiskIndex::open(index_dev, RAM_CACHE_BUDGET).expect("the index opens");
    assert_eq!(index.cache_capacity(), 64, "budget / 64 with a 64-entry floor");
    assert_eq!(index.bucket_count(), 64, "75% of 128 buckets rounded down");

    let mut scores = Vec::with_capacity(2048);
    for i in 0u32..2048 {
        let mut key = [0u8; 8];
        key[..4].copy_from_slice(b"key\0");
        key[4..].copy_from_slice(&i.to_le_bytes());
        let score = score_of(&key);
        let offset = (i as u64 + 1) * 77;
        assert_eq!(index.insert(&score, offset).expect("insert"), Insert::Inserted);
        scores.push((score, offset));
    }
    assert!(index.cache_len() <= 64, "the hot cache stays bounded");
    assert_eq!(index.cache_len(), 64, "the cache is full after 2048 inserts");

    for (score, offset) in &scores {
        assert_eq!(
            index.insert(score, *offset).expect("re-insert"),
            Insert::AlreadyPresent(*offset)
        );
    }
    for (score, offset) in &scores {
        assert_eq!(index.lookup(score).expect("lookup"), Some(*offset));
    }
    assert!(index.cache_len() <= 64, "lookups never grow the cache past its cap");

    let store_dev = {
        let mut dev = MemDevice::new(16 * MIB as usize);
        format::format(&mut dev).expect("the store formats");
        dev
    };
    let geometry = format::open(&store_dev).expect("the store opens").0;
    let mut raw_index_dev = MemDevice::new(512 * 1024);
    format_index(&mut raw_index_dev, geometry.block_count).expect("index formats");
    let index = DiskIndex::open(raw_index_dev, RAM_CACHE_BUDGET).expect("disk index opens");
    let (mut store, _) =
        VentiStore::<MemDevice, BoxedStore<WORDS>>::open_with_index(store_dev, index, options())
            .expect("the store opens with the disk index");
    assert_eq!(store.report().store_blocks, geometry.block_count);

    let mut blocks = Vec::with_capacity(2048);
    for i in 0u32..2048 {
        let mut data = vec![0u8; 24];
        data[..4].copy_from_slice(b"blk\0");
        data[4..8].copy_from_slice(&i.to_le_bytes());
        let outcome = store.put(venti::tag::BlockType::Data, &data).expect("put");
        assert!(!outcome.already_present, "every block is unique");
        blocks.push((data, outcome.score, outcome.entry_offset));
    }
    for (data, score, offset) in &blocks {
        let outcome = store.put(venti::tag::BlockType::Data, data).expect("re-put");
        assert!(outcome.already_present, "the disk index deduplicates past the RAM cap");
        assert_eq!(outcome.entry_offset, *offset);
        assert_eq!(outcome.score, *score);
    }
    for (data, score, _) in &blocks {
        assert_eq!(&store.get(score).expect("get"), data, "payloads round-trip bit-exact");
    }
    store.flush().expect("flush");
}

#[test]
fn disk_index_overflow_chain_and_gc_reuse() {
    let mut index_dev = MemDevice::new(5 * 4096);
    let header = format_index(&mut index_dev, 300).expect("index formats");
    assert_eq!(header.bucket_count, 2, "a 5-bucket device gives a 2-bucket primary");
    assert_eq!(header.next_overflow_bucket, 3);
    let mut index = DiskIndex::open(index_dev, RAM_CACHE_BUDGET).expect("index opens");

    let first = colliding_scores(200, 0);
    for (i, score) in first.iter().enumerate() {
        let offset = (i as u64 + 1) * 4096;
        assert_eq!(index.insert(score, offset).expect("insert"), Insert::Inserted);
    }
    assert_eq!(index.overflow_allocated(), 2, "200 entries span primary + two overflow buckets");

    for (i, score) in first.iter().enumerate() {
        if i % 2 == 0 {
            assert!(index.remove(score).expect("remove"), "tombstones one");
        }
    }
    let second = colliding_scores(100, 10_000);
    for (i, score) in second.iter().enumerate() {
        let offset = (i as u64 + 1) * 8192;
        assert_eq!(index.insert(score, offset).expect("re-insert"), Insert::Inserted);
    }
    assert_eq!(index.overflow_allocated(), 2, "re-inserts reuse tombstones and allocate no bucket");
    for (i, score) in first.iter().enumerate() {
        let got = index.lookup(score).expect("lookup");
        if i % 2 == 0 {
            assert_eq!(got, None);
        } else {
            assert_eq!(got, Some((i as u64 + 1) * 4096));
        }
    }
    for (i, score) in second.iter().enumerate() {
        assert_eq!(index.lookup(score).expect("lookup"), Some((i as u64 + 1) * 8192));
    }
    assert!(index.cache_len() <= 64);
    drop(index);

    let mut store_dev = MemDevice::new(32 * MIB as usize);
    let geometry = format::format(&mut store_dev).expect("store formats");
    let mut store_index_dev = MemDevice::new(5 * 4096);
    format_index(&mut store_index_dev, geometry.block_count).expect("store index formats");
    let store_index =
        DiskIndex::open(store_index_dev, RAM_CACHE_BUDGET).expect("store index opens");
    let (mut store, _) = VentiStore::<MemDevice, BoxedStore<WORDS>>::open_with_index(
        store_dev,
        store_index,
        options(),
    )
    .expect("store opens with disk index");

    let mut kept: Vec<(Score, Vec<u8>)> = Vec::new();
    let mut removed = Vec::new();
    let mut counter = 0u32;
    for i in 0usize..200 {
        let (data, score) = mined_block(counter, 40 * 1024);
        counter = counter.wrapping_add(1) + 8;
        let outcome = store.put(venti::tag::BlockType::Data, &data).expect("put colliding block");
        assert!(!outcome.already_present);
        assert_eq!(outcome.score, score);
        if i % 2 == 0 {
            removed.push(score);
        } else {
            kept.push((score, data));
        }
    }
    let mut referenced = Referenced::new();
    for (score, _) in &kept {
        let entry = store.entry_of(score).expect("kept entry");
        let geometry = store.geometry();
        assert!(
            referenced.insert(geometry.arena_of(entry.block), geometry.local_block(entry.block))
        );
    }
    let sweep = store
        .sweep(&[], SweepMode::Apply, None, move |_, _| Ok(referenced.clone()))
        .expect("sweep applies");
    assert_eq!(sweep.purged_blocks, 100, "half the super-blocks are purged");
    assert_eq!(store.live_entries().expect("live"), 100);
    for score in &removed {
        assert!(store.get(score).is_err(), "purged scores are gone from the index");
    }
    for (score, data) in &kept {
        assert_eq!(&store.get(score).expect("kept block reads back"), data);
    }

    for _ in 0..100 {
        let (data, score) = mined_block(counter, 40 * 1024);
        counter = counter.wrapping_add(1) + 8;
        let outcome = store.put(venti::tag::BlockType::Data, &data).expect("reuse tombstones");
        assert!(!outcome.already_present);
        assert_eq!(outcome.score, score);
        assert_eq!(store.get(&score).expect("new block reads back"), data);
    }
    assert_eq!(store.live_entries().expect("live"), 200);
}

#[test]
fn disk_index_fast_tail_replay_after_crash() {
    let mut store_dev = MemDevice::new(8 * MIB as usize);
    let geometry = format::format(&mut store_dev).expect("store formats");

    let shared = Shared::new(MemDevice::new(128 * 1024));
    let mut shared_index = shared.clone();
    format_index(&mut shared_index, geometry.block_count).expect("index formats");
    let disk_index = DiskIndex::open(shared.clone(), RAM_CACHE_BUDGET).expect("index opens");
    let (mut store, report) = VentiStore::<MemDevice, BoxedStore<WORDS>>::open_with_index(
        store_dev,
        disk_index,
        options(),
    )
    .expect("store opens");
    assert_eq!(report.replay_blocks, 0);

    let mut blocks = Vec::new();
    for i in 0u32..20 {
        let mut data = vec![0x11u8; 40 * 1024];
        data[..4].copy_from_slice(&i.to_le_bytes());
        data[100] = i as u8;
        let outcome = store.put(venti::tag::BlockType::Data, &data).expect("put");
        blocks.push((data, outcome.score));
    }
    store.flush().expect("flush commits the watermark");
    assert_eq!(store.header().next_block, 20);

    for i in 20u32..25 {
        let mut data = vec![0x22u8; 40 * 1024];
        data[..4].copy_from_slice(&i.to_le_bytes());
        data[100] = i as u8;
        let outcome = store.put(venti::tag::BlockType::Data, &data).expect("put tail");
        blocks.push((data, outcome.score));
    }
    let next_block = store.header().next_block;
    assert_eq!(next_block, 25);
    let dev = store.into_device();

    let reopened_index = DiskIndex::open(shared.clone(), RAM_CACHE_BUDGET).expect("index reopens");
    assert_eq!(reopened_index.indexed_next_block(), Some(20));
    let (store, report) =
        VentiStore::<MemDevice, BoxedStore<WORDS>>::open_with_index(dev, reopened_index, options())
            .expect("store reopens");
    assert_eq!(report.replay_blocks, 5, "only the uncommitted tail is replayed");
    assert_eq!(store.report().replay_blocks, 5);
    for (data, score) in &blocks {
        assert_eq!(&store.get(score).expect("all 25 blocks read back"), data);
    }
}

#[test]
fn disk_index_64bit_entry_offsets() {
    let store_blocks = format::Geometry::new(300 * TIB, 24).expect("300 TiB geometry").block_count;
    assert!(store_blocks > u32::MAX as u64, "a 300 TiB store needs 64-bit block numbers");

    let shared = Shared::new(SparseDevice::new(300 * TIB));
    let mut format_dev = shared.clone();
    let header = format_index(&mut format_dev, store_blocks).expect("300 TiB index formats");
    assert_eq!(header.store_block_count, store_blocks);
    assert_eq!(header.total_buckets, (300 * TIB) / 4096);
    assert!(header.bucket_count.is_power_of_two());
    assert_eq!(header.overflow_start_bucket, 1 + header.bucket_count);
    assert_eq!(header.next_overflow_bucket, header.overflow_start_bucket);

    let score = score_of(b"a block far past 8 GiB");
    let far_offset = (1u64 << 33) + 12_345;
    {
        let mut index = DiskIndex::open(shared.clone(), RAM_CACHE_BUDGET).expect("index opens");
        assert_eq!(index.store_block_count(), store_blocks);
        assert_eq!(index.bucket_count(), header.bucket_count);
        assert_eq!(index.overflow_allocated(), 0);
        assert_eq!(index.plan().store_block_count, store_blocks);
        assert_eq!(index.plan().bucket_count, header.bucket_count);
        assert_eq!(index.insert(&score, far_offset).expect("insert far"), Insert::Inserted);
        assert_eq!(index.lookup(&score).expect("lookup far"), Some(far_offset));
        index.flush().expect("flush header");
    }

    let mut index = DiskIndex::open(shared.clone(), RAM_CACHE_BUDGET).expect("index reopens");
    assert_eq!(index.store_block_count(), store_blocks);
    assert_eq!(index.lookup(&score).expect("lookup persisted"), Some(far_offset));
    let plan = index.plan();
    assert_eq!(plan.store_block_count, store_blocks);
    let sizing = SizingPlan::for_store(300 * TIB, 24, 256 * MIB).expect("300 TiB sizing plan");
    let report = sizing.mount_report_with_disk_index(&plan);
    assert!(report.contains("disk index"), "the mount report names the disk index");
    assert!(report.contains("overflow"), "the report names overflow capacity");
    assert!(report.contains("RAM cache"), "the report names the bounded RAM cache");
}
