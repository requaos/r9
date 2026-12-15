//! STOR-03, STOR-07, STOR-08: the store over `BlockDevice` — the 4 KiB
//! header, the 64 KiB data super-blocks with one 1 KiB tag slab each, dedup,
//! reopen and replay, corruption refused, and the write order.

mod support;

use support::{CountingDevice, Op, RecordingDevice};

use venti::VentiError;
use venti::blockdev::{BlockDevice, MemDevice, SparseDevice};
use venti::format::{self, Geometry, Header};
use venti::score::score_of;
use venti::store::{OpenOptions, VentiStore};
use venti::tag::{BLOCK_SIZE, BlockType, TagEntry, tag_addr};

type Store = VentiStore<MemDevice, ds::tpht::store::BoxedStore<5>>;

const MIB: usize = 1024 * 1024;

fn options() -> OpenOptions {
    OpenOptions { budget_bytes: 64 * MIB as u64, sizing: None }
}

fn open_mem(size: usize) -> (Store, venti::store::OpenReport) {
    let mut dev = MemDevice::new(size);
    format::format(&mut dev).expect("the device formats");
    VentiStore::open_heap(dev, options()).expect("a formatted device opens")
}

#[test]
fn a_block_round_trips_through_the_real_super_block_and_slab() {
    let (mut store, report) = open_mem(16 * MIB);
    assert_eq!(report.store_blocks, 192, "a 16 MiB device holds 192 super-blocks");
    assert_eq!(report.replay_blocks, 0, "a fresh store replays nothing");
    assert_eq!(report.next_block, 0, "a fresh store opens no super-block");

    let first = store.put(BlockType::Data, b"hello venti").expect("the block stores");
    assert!(!first.already_present, "the first put is new");
    assert_eq!(first.score, score_of(b"hello venti"), "the outcome carries the score");
    assert_eq!(store.get(&first.score).expect("the block reads").as_slice(), b"hello venti");

    let mut block = [0u8; BLOCK_SIZE];
    for (i, byte) in block.iter_mut().enumerate() {
        *byte = (i % 251) as u8;
    }
    let big = store.put(BlockType::Pointer, &block).expect("a 64 KiB block stores");
    assert_eq!(store.get(&big.score).expect("the 64 KiB block reads").as_slice(), &block[..]);
}

#[test]
fn identical_plaintext_stores_once_and_the_second_put_writes_no_payload() {
    let mut mem = MemDevice::new(16 * MIB);
    let geometry = format::format(&mut mem).expect("the device formats");
    let counting = CountingDevice::new(mem, geometry.arena_start);
    let payload_writes = counting.payload_writes.clone();
    let payload_bytes = counting.payload_bytes.clone();
    let (mut store, _) = VentiStore::open_heap(counting, options()).expect("the store opens");

    let bytes = [0x5Au8; 1000];
    let first = store.put(BlockType::Data, &bytes).expect("the first put stores");
    assert_eq!(payload_bytes.get(), 1000, "the first put writes the plaintext once");
    let writes_after_first = payload_writes.get();

    let second = store.put(BlockType::Data, &bytes).expect("the second put dedups");
    assert!(second.already_present, "the second put reports already_present");
    assert_eq!(second.entry_offset, first.entry_offset, "both puts name the same tag entry");
    assert_eq!(second.score, first.score, "both puts name the same score");
    assert_eq!(payload_writes.get(), writes_after_first, "the second put writes no payload");
    assert_eq!(payload_bytes.get(), 1000, "no payload byte is written twice");
}

#[test]
fn reopening_replays_the_tag_slabs_and_still_dedups() {
    let (mut store, _) = open_mem(16 * MIB);
    let mut blocks = Vec::new();
    for i in 0..3u8 {
        let body = vec![i + 1; 40 + i as usize];
        let outcome = store.put(BlockType::Data, &body).expect("the block stores");
        blocks.push((outcome.score, outcome.entry_offset, body));
    }
    let next_block = store.report().next_block;
    assert!(next_block >= 1, "at least one super-block was opened");

    let dev = store.into_device();
    let (mut reopened, report) = VentiStore::open_heap(dev, options()).expect("the store reopens");
    assert_eq!(report.replay_blocks, next_block, "every super-block below next_block replays");
    assert_eq!(report.next_block, next_block, "replay does not move next_block");
    for (score, _, body) in &blocks {
        assert_eq!(
            reopened.get(score).expect("the block reads after reopen").as_slice(),
            &body[..]
        );
    }

    let dup = reopened.put(BlockType::Data, &blocks[0].2).expect("the duplicate put dedups");
    assert!(dup.already_present, "replay rebuilt the index, so the duplicate is still present");
    assert_eq!(
        dup.entry_offset, blocks[0].1,
        "the duplicate names the entry written before reopen"
    );
    assert_eq!(
        reopened.get(&blocks[0].0).expect("the first block still reads").as_slice(),
        &blocks[0].2[..]
    );
}

#[test]
fn a_corrupt_payload_is_refused_not_returned() {
    let (mut store, _) = open_mem(16 * MIB);
    let geometry = *store.geometry();
    let outcome = store.put(BlockType::Data, b"corrupt me").expect("the block stores");
    let mut dev = store.into_device();

    let mut payload = [0u8; 10];
    dev.read_at(geometry.arena_start, &mut payload).expect("the payload reads");
    payload[0] ^= 0xFF;
    dev.write_at(geometry.arena_start, &payload).expect("the payload is corrupted");

    let (store, _) = VentiStore::open_heap(dev, options()).expect("the store still opens");
    match store.get(&outcome.score) {
        Err(VentiError::Corrupt(_)) => {}
        other => panic!("a payload that does not hash to its score must be Corrupt, got {other:?}"),
    }
}

#[test]
fn a_tag_out_of_bounds_is_refused_before_any_allocation() {
    let (mut store, _) = open_mem(16 * MIB);
    let outcome = store.put(BlockType::Data, b"bad tag").expect("the block stores");
    let mut dev = store.into_device();

    let mut bytes = [0u8; 64];
    TagEntry {
        blake3_tag: outcome.score,
        offset: 65_536,
        compressed_size: 64,
        original_size: 3,
        block_type: BlockType::Data as u8,
        compression_algo: 0,
        _reserved: [0; 6],
    }
    .encode(&mut bytes);
    dev.write_at(tag_addr(65_536, 0, 0).unwrap(), &bytes).expect("the bad tag is written");

    match VentiStore::open_heap(dev, options()) {
        Err(VentiError::Corrupt(_)) => {}
        Ok(_) => panic!("a tag whose offset + size passes 65,536 must refuse the open"),
        Err(other) => panic!("expected Corrupt, got {other:?}"),
    }

    let (mut store, _) = open_mem(16 * MIB);
    let outcome = store.put(BlockType::Data, b"bad original").expect("the block stores");
    let mut dev = store.into_device();
    let mut bytes = [0u8; 64];
    TagEntry {
        blake3_tag: outcome.score,
        offset: 0,
        compressed_size: 3,
        original_size: 65_537,
        block_type: BlockType::Data as u8,
        compression_algo: 0,
        _reserved: [0; 6],
    }
    .encode(&mut bytes);
    dev.write_at(tag_addr(65_536, 0, 0).unwrap(), &bytes).expect("the bad tag is written");
    match VentiStore::open_heap(dev, options()) {
        Err(VentiError::Corrupt(_)) => {}
        Ok(_) => panic!("an original_size above 65,536 must refuse the open"),
        Err(other) => panic!("expected Corrupt, got {other:?}"),
    }
}

#[test]
fn payload_then_tag_then_header_and_only_a_new_super_block_moves_the_header() {
    let mut mem = MemDevice::new(16 * MIB);
    format::format(&mut mem).expect("the device formats");
    let recording = RecordingDevice::new(mem);
    let log = recording.log.clone();
    let (mut store, _) = VentiStore::open_heap(recording, options()).expect("the store opens");
    let geometry = *store.geometry();

    log.clear();
    store.put(BlockType::Data, &[1u8; 100]).expect("the first block stores");
    let ops = log.ops();
    let payload = Op::Write { offset: geometry.payload_addr(0, 0).unwrap(), len: 100 };
    let tag = Op::Write { offset: geometry.tag_addr(0, 0).unwrap(), len: 64 };
    let header = Op::Write { offset: 0, len: 4096 };
    let payload_at =
        ops.iter().position(|op| *op == payload).expect("the payload write is recorded");
    let tag_at = ops.iter().position(|op| *op == tag).expect("the tag write is recorded");
    let header_at = ops.iter().position(|op| *op == header).expect("the header write is recorded");
    assert!(payload_at < tag_at, "the payload is written before the tag that names it");
    assert!(tag_at < header_at, "the header is rewritten only after the tag");
    assert_eq!(ops[payload_at + 1], Op::Flush, "the payload write is flushed");
    assert_eq!(ops[tag_at + 1], Op::Flush, "the tag write is flushed");
    assert_eq!(ops[header_at + 1], Op::Flush, "the header write is flushed");

    log.clear();
    store
        .put(BlockType::Data, &[2u8; 100])
        .expect("the second block stores in the same super-block");
    let ops = log.ops();
    assert!(
        !ops.iter().any(|op| matches!(op, Op::Write { offset: 0, .. })),
        "an append does not rewrite the header: {ops:?}"
    );
    assert!(
        !ops.iter().any(|op| matches!(op, Op::Write { len: 1024, .. })),
        "an append does not zero a slab"
    );
}

#[test]
fn remove_clears_the_tag_and_makes_get_not_found() {
    let (mut store, _) = open_mem(16 * MIB);
    let outcome = store.put(BlockType::Data, b"remove me").expect("the block stores");
    assert!(store.remove(&outcome.score).expect("remove succeeds"));
    assert!(matches!(store.get(&outcome.score), Err(VentiError::NotFound)));
    assert!(
        !store.remove(&outcome.score).expect("a second remove succeeds"),
        "a second remove is false"
    );

    let dev = store.into_device();
    let (store, _) = VentiStore::open_heap(dev, options()).expect("the store reopens");
    assert!(
        matches!(store.get(&outcome.score), Err(VentiError::NotFound)),
        "the cleared tag does not replay"
    );
}

#[test]
fn the_300_tib_geometry_round_trips_and_a_block_stores_near_its_start() {
    let mut dev = SparseDevice::new(300 * (1u64 << 40));
    let geometry = format::format(&mut dev).expect("300 TiB formats");
    assert_eq!(geometry.block_count, 4_955_731_456, "300 TiB at 64 KiB + 1 KiB a block");
    assert!(geometry.block_count > u32::MAX as u64, "the block count is past 32 bits");
    assert_eq!(geometry.tag_start, 65_536, "the tag region starts after the 64 KiB header");
    assert_eq!(geometry.arena_start % 65_536, 0, "the arena is 64 KiB-aligned");
    assert_eq!(geometry.arena_of(1u64 << 33), (1u64 << 33) >> 24, "a block's arena is a shift");
    assert_eq!(geometry.local_block((1u64 << 24) + 7), 7, "an arena-local block is a mask");
    assert!(
        geometry.tag_addr(1u64 << 22, 15).unwrap() > u32::MAX as u64,
        "a tag address past 4 GiB"
    );

    let (mut store, report) =
        VentiStore::open_heap(dev, options()).expect("the sparse store opens");
    assert_eq!(report.store_blocks, 4_955_731_456, "the report names the 300 TiB geometry");
    assert!(report.index.rule.contains("floor 16 MiB"), "the report names the index rule");
    let outcome = store.put(BlockType::Data, b"near the start").expect("a block stores");
    assert_eq!(store.get(&outcome.score).expect("the block reads").as_slice(), b"near the start");

    let dev = store.into_device();
    let (geometry, header) = format::open(&dev).expect("the header reopens");
    assert_eq!(geometry.block_count, 4_955_731_456, "the header's block count round-trips");
    assert_eq!(header.next_block, 1, "the header's next_block round-trips");
}

#[test]
fn the_header_carries_next_block_and_the_roots_past_32_bits() {
    let geometry = Geometry::new(300 * (1u64 << 40), 24).expect("the 300 TiB geometry");
    let header = Header {
        geometry,
        next_block: (1u64 << 32) + 5,
        user_root: Some(score_of(b"the user root")),
        aux_root: Some(score_of(b"the auxiliary root")),
        checksum: [0; 32],
    };
    let mut bytes = [0u8; format::HEADER_SIZE];
    header.encode(&mut bytes);
    let back = Header::decode(&bytes).expect("the header decodes");
    assert_eq!(back.next_block, (1u64 << 32) + 5, "next_block keeps its 64-bit width");
    assert_eq!(back.user_root, header.user_root, "the user root round-trips");
    assert_eq!(back.aux_root, header.aux_root, "the aux root round-trips");
    assert_eq!(back.geometry, geometry, "the geometry round-trips");
    let mut again = [0u8; format::HEADER_SIZE];
    back.encode(&mut again);
    assert_eq!(again, bytes, "the decoded header re-encodes identically, checksum included");
}

#[test]
fn a_zeroed_checksum_is_refused_and_a_short_device_is_too_small() {
    let mut dev = SparseDevice::new(300 * (1u64 << 40));
    format::format(&mut dev).expect("300 TiB formats");
    dev.write_at(4064, &[0u8; 32]).expect("the checksum is zeroed");
    match format::open(&dev) {
        Err(VentiError::BadHeader(_)) => {}
        other => panic!("a zeroed checksum must refuse the open, got {other:?}"),
    }

    let mut tiny = MemDevice::new(MIB);
    match format::format(&mut tiny) {
        Err(VentiError::TooSmall { needed, device }) => {
            assert_eq!(device, MIB as u64, "the refused device's size is named");
            assert!(needed > device, "the shortfall is named");
        }
        other => panic!("a 1 MiB device must be refused, got {other:?}"),
    }
}

#[test]
fn the_named_roots_round_trip_across_a_reopen() {
    let (mut store, _) = open_mem(16 * MIB);
    assert_eq!(store.user_root(), None, "a fresh store has no user root");
    assert_eq!(store.aux_root(), None, "a fresh store has no aux root");
    let user = score_of(b"fossil's filesystem root");
    let aux = score_of(b"the snapshot table");
    store.set_user_root(&user).expect("the user root writes");
    store.set_aux_root(&aux).expect("the aux root writes");

    let dev = store.into_device();
    let (store, _) = VentiStore::open_heap(dev, options()).expect("the store reopens");
    assert_eq!(store.user_root(), Some(user), "the user root reads back");
    assert_eq!(store.aux_root(), Some(aux), "the aux root reads back");
}

#[test]
fn the_open_report_names_what_set_each_size() {
    let (_, report) = open_mem(16 * MIB);
    assert_eq!(report.store_blocks, 192);
    assert_eq!(report.index.head_bytes, 16 * MIB as u64, "the index sits on the head floor");
    assert!(
        report.index.rule.contains("floor 16 MiB"),
        "the rule names the floor: {}",
        report.index.rule
    );
    assert_eq!(report.index.capacity, report.index.banks as u64 * 255, "capacity is banks * 255");
}

#[test]
fn a_block_bigger_than_a_super_block_is_refused() {
    let (mut store, _) = open_mem(16 * MIB);
    match store.put(BlockType::Data, &vec![0u8; BLOCK_SIZE + 1]) {
        Err(VentiError::BlockTooLarge) => {}
        other => panic!("a block above 64 KiB must be refused, got {other:?}"),
    }
}

#[test]
fn the_geometry_tag_address_agrees_with_the_tag_module() {
    let geometry = Geometry::new(300 * (1u64 << 40), 24).expect("the 300 TiB geometry");
    assert_eq!(geometry.tag_addr(1u64 << 22, 15), tag_addr(geometry.tag_start, 1u64 << 22, 15));
    assert_eq!(geometry.tag_addr(0, 16), None, "no seventeenth tag slot");
    assert_eq!(
        geometry.block_slot_of_tag_addr(geometry.tag_addr(1u64 << 22, 3).unwrap()),
        Some((1u64 << 22, 3))
    );
}

#[test]
fn putting_an_empty_block_after_a_full_64_kib_block_opens_a_new_super_block() {
    let (mut store, _) = open_mem(16 * MIB);
    let full = vec![0x42u8; BLOCK_SIZE];
    let first = store.put(BlockType::Data, &full).expect("64 KiB block stores");
    let empty = store.put(BlockType::Data, &[]).expect("empty block after full block stores");
    assert_eq!(store.get(&first.score).unwrap(), full);
    assert_eq!(store.get(&empty.score).unwrap(), Vec::<u8>::new());
}

struct FailingDevice {
    inner: MemDevice,
    fail_writes: std::cell::Cell<bool>,
    fail_offset: std::cell::Cell<Option<u64>>,
}

impl FailingDevice {
    fn new(inner: MemDevice) -> Self {
        Self {
            inner,
            fail_writes: std::cell::Cell::new(false),
            fail_offset: std::cell::Cell::new(None),
        }
    }
}

impl BlockDevice for FailingDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), venti::blockdev::DevError> {
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), venti::blockdev::DevError> {
        if self.fail_writes.get() || self.fail_offset.get() == Some(offset) {
            return Err(venti::blockdev::DevError::Io);
        }
        self.inner.write_at(offset, buf)
    }

    fn flush(&mut self) -> Result<(), venti::blockdev::DevError> {
        if self.fail_writes.get() {
            return Err(venti::blockdev::DevError::Io);
        }
        self.inner.flush()
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

#[test]
fn failed_io_rolls_back_next_block_roots_and_remove() {
    let mut mem = MemDevice::new(16 * MIB);
    let geom = format::format(&mut mem).expect("formats");
    let dev = FailingDevice::new(mem);
    let (store, _) = VentiStore::open_heap(dev, options()).expect("opens");

    // 1. Failed payload write must not advance next_block.
    let first_payload = geom.payload_addr(0, 0).unwrap();
    let fail_dev = store.into_device();
    fail_dev.fail_offset.set(Some(first_payload));
    let (mut store, _) = VentiStore::open_heap(fail_dev, options()).expect("reopens");
    assert!(matches!(
        store.put(BlockType::Data, b"fails on payload"),
        Err(VentiError::Device(venti::blockdev::DevError::Io))
    ));
    assert_eq!(
        store.header().next_block,
        0,
        "next_block must stay 0 when payload write fails"
    );

    // 2. Failed set_user_root / set_aux_root must not mutate in-memory roots.
    let dev = store.into_device();
    dev.fail_offset.set(None);
    let (mut store, _) = VentiStore::open_heap(dev, options()).expect("reopens");
    let ok_block = store.put(BlockType::Data, b"persisted").expect("stores");

    let dev = store.into_device();
    dev.fail_writes.set(true);
    let (mut store, _) = VentiStore::open_heap(dev, options()).expect("reopens");
    let bad_root = score_of(b"uncommitted root");
    assert!(store.set_user_root(&bad_root).is_err());
    assert_eq!(store.user_root(), None, "failed set_user_root must not mutate memory");
    assert!(store.set_aux_root(&bad_root).is_err());
    assert_eq!(store.aux_root(), None, "failed set_aux_root must not mutate memory");

    // 3. Failed remove must keep the entry indexed since the on-disk tag was not cleared.
    assert!(store.remove(&ok_block.score).is_err());
    assert_eq!(
        store.get(&ok_block.score).expect("entry still readable after failed remove"),
        b"persisted"
    );
}
