//! File trees over Venti's 64 KiB blocks.
//! Holes read zeros, a write past 4 GiB touches only its path, the depth
//! grows by one root level at 2,049 blocks, and the cache is byte-bounded.

use std::cell::Cell;
use std::rc::Rc;

use ds::tpht::store::BoxedStore;
use fossil::cache::BlockCache;
use fossil::tree::{self, MAX_DEPTH, SCORES_PER_BLOCK, Tree, ZERO_SCORE};
use venti::blockdev::{BlockDevice, DevError, SparseDevice};
use venti::format;
use venti::score::score_of;
use venti::store::{OpenOptions, VentiStore};
use venti::tag::BLOCK_SIZE;

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * MIB;
const _: () = assert!(MAX_DEPTH >= 5);

type Store<D> = VentiStore<D, BoxedStore<5>>;

#[derive(Clone, Default)]
struct Counters {
    reads: Rc<Cell<usize>>,
    puts: Rc<Cell<usize>>,
}

struct CountingDevice<D> {
    inner: D,
    counters: Counters,
}

impl<D> CountingDevice<D> {
    fn new(inner: D) -> (CountingDevice<D>, Counters) {
        let counters = Counters::default();
        (CountingDevice { inner, counters: counters.clone() }, counters)
    }
}

impl<D: BlockDevice> BlockDevice for CountingDevice<D> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        self.counters.reads.set(self.counters.reads.get() + 1);
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        if buf.len() == BLOCK_SIZE {
            self.counters.puts.set(self.counters.puts.get() + 1);
        }
        self.inner.write_at(offset, buf)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.inner.flush()
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

fn open<D: BlockDevice>(dev: D) -> Store<D> {
    let mut dev = dev;
    format::format(&mut dev).expect("the device formats");
    VentiStore::open_heap(dev, OpenOptions { budget_bytes: 64 * MIB, sizing: None })
        .expect("the store opens")
        .0
}

fn block_of(value: u64) -> [u8; 8] {
    value.to_le_bytes()
}

#[test]
fn depth_follows_the_block_count() {
    assert_eq!(tree::depth_for(0), 0, "an empty file has no pointer level");
    assert_eq!(tree::depth_for(1), 0, "one data block is depth 0");
    assert_eq!(tree::depth_for(SCORES_PER_BLOCK as u64), 1, "2,048 blocks fit one root");
    assert_eq!(tree::depth_for(SCORES_PER_BLOCK as u64 + 1), 2, "2,049 needs two levels");
    assert_eq!(
        tree::depth_for(SCORES_PER_BLOCK as u64 * SCORES_PER_BLOCK as u64),
        2,
        "2,048^2 blocks still fit two levels"
    );
    assert_eq!(
        tree::depth_for(SCORES_PER_BLOCK as u64 * SCORES_PER_BLOCK as u64 + 1),
        3,
        "one block past 2,048^2 needs three levels"
    );
    assert_eq!(tree::depth_for(u64::MAX / BLOCK_SIZE as u64 + 1), 5, "a u64 file is depth 5");
}

#[test]
fn path_of_addresses_each_level() {
    let empty = tree::path_of(0, 0).expect("block zero is a path at depth zero");
    assert_eq!(empty, [0; MAX_DEPTH], "a depth-zero path carries no index");
    assert!(tree::path_of(1, 0).is_none(), "depth zero reaches only block zero");

    let one = tree::path_of(7, 1).expect("block seven is a path at depth one");
    assert_eq!(one[0], 7, "the root's entry is the block index");
    assert!(tree::path_of(SCORES_PER_BLOCK as u64, 1).is_none(), "depth one reaches 2,048 blocks");

    let two = tree::path_of(SCORES_PER_BLOCK as u64 + 3, 2).expect("block 2,051 is depth two");
    assert_eq!(two[0], 1, "the root selects the second mid pointer");
    assert_eq!(two[1], 3, "the mid pointer selects the fourth leaf");
    assert!(tree::path_of(SCORES_PER_BLOCK as u64 * SCORES_PER_BLOCK as u64, 2).is_none());
    assert!(tree::path_of(0, MAX_DEPTH as u8 + 1).is_none(), "past the maximum depth is refused");
}

#[test]
fn write_in_top_64kib_of_u64_space_does_not_overflow_block_boundary() {
    let (dev, _counters) = CountingDevice::new(SparseDevice::new(32 * MIB));
    let mut store = open(dev);
    let mut cache = BlockCache::new(4 * BLOCK_SIZE);
    let mut tree = Tree::empty();

    let offset = u64::MAX - 10;
    tree.write(&mut store, offset, b"edge!").expect("write near u64::MAX succeeds");
    let mut out = [0u8; 5];
    assert_eq!(tree.read(&store, &mut cache, offset, &mut out).expect("read near u64::MAX"), 5);
    assert_eq!(&out, b"edge!");
}

#[test]
fn holes_read_zeros_and_a_short_read_stops_at_eof() {
    let (dev, _counters) = CountingDevice::new(SparseDevice::new(16 * MIB));
    let mut store = open(dev);
    let mut cache = BlockCache::new(4 * BLOCK_SIZE);
    let mut tree = Tree::empty();

    tree.write(&mut store, 0, b"abc").expect("the first bytes store");
    assert_eq!(tree.size, 3, "the size is the bytes written");
    assert_ne!(tree.root, ZERO_SCORE, "a small file's root is its data block");

    let mut buf = [0xFFu8; 16];
    let read = tree.read(&store, &mut cache, 0, &mut buf).expect("the file reads");
    assert_eq!(read, 3, "a read stops at the file's end");
    assert_eq!(&buf[..3], b"abc");
    assert_eq!(&buf[3..], &[0xFFu8; 13], "the rest of the buffer is untouched");

    tree.write(&mut store, BLOCK_SIZE as u64 + 5, b"xyz").expect("the far write stores");
    assert_eq!(tree.size, BLOCK_SIZE as u64 + 8, "the size extends to the far write");

    let mut gap = [0xFFu8; 8];
    let read = tree.read(&store, &mut cache, BLOCK_SIZE as u64, &mut gap).expect("the gap reads");
    assert_eq!(read, 8, "eight bytes are inside the file");
    assert_eq!(&gap[..5], &[0u8; 5], "the hole's tail reads zeros");
    assert_eq!(&gap[5..8], b"xyz", "the far bytes read back");

    tree.write(&mut store, 3 * BLOCK_SIZE as u64 + 5, b"xyz")
        .expect("a write past an untouched block stores");
    let mut absent = [0xFFu8; 16];
    let read = tree
        .read(&store, &mut cache, 2 * BLOCK_SIZE as u64 + 10, &mut absent)
        .expect("the hole reads");
    assert_eq!(read, 16, "a hole is still inside the file");
    assert_eq!(absent, [0u8; 16], "a block with a zero score reads as zeros");

    let mut past = [0xFFu8; 4];
    assert_eq!(tree.read(&store, &mut cache, tree.size, &mut past).expect("EOF reads"), 0);
    assert_eq!(past, [0xFFu8; 4], "a read at EOF touches no byte");
}

#[test]
fn a_block_of_zeros_is_a_hole_and_is_never_stored() {
    let (dev, _counters) = CountingDevice::new(SparseDevice::new(16 * MIB));
    let mut store = open(dev);
    let mut cache = BlockCache::new(4 * BLOCK_SIZE);

    // rc's `$status` after a command that worked: the empty list's one NUL byte.
    let mut status = Tree::empty();
    status.write(&mut store, 0, &[0u8]).expect("a byte of zero stores");
    assert_eq!(status.size, 1);
    assert_eq!(status.root, ZERO_SCORE, "a file of zeros is a hole");
    let mut byte = [0xFFu8; 1];
    assert_eq!(status.read(&store, &mut cache, 0, &mut byte).expect("it reads"), 1);
    assert_eq!(byte, [0u8; 1], "a hole reads zeros");

    let zeros = [0u8; BLOCK_SIZE];
    assert!(
        store.entry_of(&score_of(&zeros)).is_none(),
        "the all-zero block is never stored: the store dedups by score and keeps the first type"
    );

    // The file such a system goes on to write: fresh, past one block, so its
    // root is a new pointer block whose first entry is the old, zero root.
    let mut file = Tree::empty();
    let data: Vec<u8> =
        (0..2 * BLOCK_SIZE as u64 + 8).map(|value| (value % 251 + 1) as u8).collect();
    file.write(&mut store, 0, &data).expect("a fresh file past one block stores");
    assert_ne!(file.root, ZERO_SCORE, "its root is a pointer block");
    let mut out = vec![0u8; 2 * BLOCK_SIZE + 8];
    assert_eq!(file.read(&store, &mut cache, 0, &mut out).expect("it reads"), out.len());
    assert_eq!(out, data, "every byte reads back");

    // Zeros into a store whose all-zero block a pointer root would have claimed.
    let mut hole = Tree::empty();
    let wide = vec![0u8; BLOCK_SIZE + 5];
    hole.write(&mut store, 0, &wide).expect("a wide file of zeros stores");
    assert_eq!(hole.size, wide.len() as u64);
    assert_eq!(hole.root, ZERO_SCORE, "every block of it is a hole");
    let mut out = vec![0xFFu8; wide.len()];
    assert_eq!(hole.read(&store, &mut cache, 0, &mut out).expect("it reads"), out.len());
    assert_eq!(out, wide, "a file of zeros reads zeros");

    // A block overwritten to zeros becomes a hole.
    let mut faded = Tree::empty();
    faded.write(&mut store, 0, b"abc").expect("three bytes store");
    assert_ne!(faded.root, ZERO_SCORE);
    faded.write(&mut store, 0, &[0u8; 3]).expect("the overwrite stores");
    assert_eq!(faded.size, 3, "overwriting does not shrink a file");
    assert_eq!(faded.root, ZERO_SCORE, "a block that became zeros is a hole");

    // A hole before data: the root holds the far leaf and holes before it.
    let mut far = Tree::empty();
    far.write(&mut store, 5 * BLOCK_SIZE as u64, b"far").expect("the far write stores");
    assert_ne!(far.root, ZERO_SCORE, "a file with data has a root");
    let root = store.get(&far.root).expect("the root reads");
    assert_eq!(root.len(), BLOCK_SIZE, "the root is a pointer block");
    assert_eq!(&root[..5 * 32], &[0u8; 5 * 32], "the blocks before the leaf are holes");
    let mut head = [0xFFu8; 4];
    assert_eq!(far.read(&store, &mut cache, 0, &mut head).expect("the head reads"), 4);
    assert_eq!(head, [0u8; 4], "the head reads zeros");
}

#[test]
fn a_write_past_4_gib_touches_only_its_path() {
    let (dev, counters) = CountingDevice::new(SparseDevice::new(16 * MIB));
    let mut store = open(dev);
    let mut cache = BlockCache::new(4 * BLOCK_SIZE);
    let mut tree = Tree::empty();

    let offset = 4 * GIB + BLOCK_SIZE as u64 + 7;
    tree.write(&mut store, offset, b"far").expect("a write past 4 GiB stores");
    assert_eq!(tree.size, offset + 3, "the size is the far end");
    assert_eq!(
        counters.puts.get(),
        3,
        "three puts: the leaf and the two pointer blocks on its path; the all-zero \
         root levels the write grows through are holes and are never stored"
    );

    let mut buf = [0xFFu8; 3];
    assert_eq!(tree.read(&store, &mut cache, offset, &mut buf).expect("the far bytes read"), 3);
    assert_eq!(&buf, b"far");

    let mut hole = [0xFFu8; 32];
    assert_eq!(
        tree.read(&store, &mut cache, 4 * GIB + 100, &mut hole).expect("the hole reads"),
        32
    );
    assert_eq!(hole, [0u8; 32], "every byte between the old end and the leaf is a hole");
}

#[test]
fn a_file_crossing_2048_blocks_gains_one_root_level() {
    let (dev, _counters) = CountingDevice::new(SparseDevice::new(384 * MIB));
    let mut store = open(dev);
    let mut cache = BlockCache::new(8 * BLOCK_SIZE);
    let mut tree = Tree::empty();

    for block in 0..SCORES_PER_BLOCK as u64 {
        tree.write(&mut store, block * BLOCK_SIZE as u64, &block_of(block))
            .expect("each block's first bytes store");
    }
    assert_eq!(tree.size, 2047 * BLOCK_SIZE as u64 + 8);
    assert_eq!(tree::depth_for(tree::blocks_for(tree.size)), 1);
    let old_root = tree.root;

    tree.write(&mut store, SCORES_PER_BLOCK as u64 * BLOCK_SIZE as u64, &block_of(2048))
        .expect("the 2,049th block stores");
    assert_eq!(tree::depth_for(SCORES_PER_BLOCK as u64 + 1), 2);
    assert_ne!(tree.root, old_root, "the root is a new pointer block");

    let root_block = store.get(&tree.root).expect("the new root reads");
    assert_eq!(root_block.len(), BLOCK_SIZE, "a pointer block is one 64 KiB block");
    assert_eq!(&root_block[..32], &old_root, "the old root is the new root's first entry");

    for block in [0u64, 1, 2047, 2048] {
        let mut buf = [0u8; 8];
        let read = tree
            .read(&store, &mut cache, block * BLOCK_SIZE as u64, &mut buf)
            .expect("a block reads after the transition");
        assert_eq!(read, 8);
        assert_eq!(buf, block_of(block), "block {block} reads back after the root grew");
    }
}

#[test]
fn a_partial_overwrite_preserves_the_untouched_bytes() {
    let (dev, _counters) = CountingDevice::new(SparseDevice::new(16 * MIB));
    let mut store = open(dev);
    let mut cache = BlockCache::new(4 * BLOCK_SIZE);
    let mut tree = Tree::empty();

    let original = [0xAAu8; BLOCK_SIZE];
    tree.write(&mut store, 0, &original).expect("the full block stores");
    tree.write(&mut store, 100, &[0xBBu8; 1024]).expect("the partial overwrite stores");
    assert_eq!(
        tree.size, BLOCK_SIZE as u64,
        "a partial write inside the block does not grow the file"
    );

    let mut out = [0u8; BLOCK_SIZE];
    assert_eq!(tree.read(&store, &mut cache, 0, &mut out).expect("the block reads"), BLOCK_SIZE);
    assert_eq!(&out[..100], &[0xAAu8; 100], "the bytes before the write are untouched");
    assert_eq!(&out[100..1124], &[0xBBu8; 1024], "the written bytes replace the block");
    assert_eq!(&out[1124..], &[0xAAu8; BLOCK_SIZE - 1124], "the bytes after are untouched");

    tree.write(&mut store, 0, &[0xCCu8; BLOCK_SIZE]).expect("the full overwrite stores");
    assert_eq!(tree.read(&store, &mut cache, 0, &mut out).expect("the block reads"), BLOCK_SIZE);
    assert_eq!(out, [0xCCu8; BLOCK_SIZE], "a full-block write replaces every byte");
}

#[test]
fn a_bad_offset_is_refused() {
    let (dev, _counters) = CountingDevice::new(SparseDevice::new(16 * MIB));
    let mut store = open(dev);
    let mut cache = BlockCache::new(BLOCK_SIZE);
    let mut tree = Tree::empty();

    assert_eq!(
        tree.write(&mut store, u64::MAX, b"x"),
        Err(fossil::FossilError::BadOffset),
        "offset + len above u64::MAX is BadOffset"
    );
    assert_eq!(
        tree.read(&store, &mut cache, u64::MAX, &mut [0u8; 2]),
        Err(fossil::FossilError::BadOffset)
    );
    assert_eq!(tree.root, ZERO_SCORE, "a refused write stores nothing");
}

#[test]
fn the_cache_is_bounded_and_evicts_in_fifo_order() {
    let mut cache = BlockCache::new(250);
    assert_eq!(cache.capacity(), 250);
    assert_eq!(cache.used(), 0);

    cache.put([1; 32], vec![1u8; 100]);
    cache.put([2; 32], vec![2u8; 120]);
    assert_eq!(cache.len(), 2);
    assert_eq!(cache.used(), 220);
    assert_eq!(cache.get(&[1; 32]).expect("the first block is cached"), vec![1u8; 100]);

    cache.put([3; 32], vec![3u8; 100]);
    assert_eq!(cache.len(), 2, "the oldest block is evicted to stay under capacity");
    assert_eq!(cache.used(), 220);
    assert!(cache.get(&[1; 32]).is_none(), "the first block was the oldest");
    assert!(cache.get(&[2; 32]).is_some());
    assert!(cache.get(&[3; 32]).is_some());

    let mut disabled = BlockCache::new(0);
    disabled.put([4; 32], vec![4u8; 1]);
    assert_eq!(disabled.len(), 0, "capacity zero caches nothing");
    assert_eq!(disabled.used(), 0);

    let mut too_big = BlockCache::new(10);
    too_big.put([5; 32], vec![5u8; 11]);
    assert_eq!(too_big.len(), 0, "a block larger than the cache is not cached");
}

#[test]
fn the_second_read_is_served_from_the_cache() {
    let (dev, counters) = CountingDevice::new(SparseDevice::new(16 * MIB));
    let mut store = open(dev);
    let mut cache = BlockCache::new(8 * BLOCK_SIZE);
    let mut tree = Tree::empty();
    tree.write(&mut store, 0, &block_of(1)).expect("block zero stores");
    tree.write(&mut store, BLOCK_SIZE as u64, &block_of(2)).expect("block one stores");

    let mut buf = [0u8; 8];
    tree.read(&store, &mut cache, 0, &mut buf).expect("the first read");
    let after_first = counters.reads.get();
    assert!(after_first > 0, "the first read reaches the device");

    tree.read(&store, &mut cache, 0, &mut buf).expect("the second read");
    assert_eq!(counters.reads.get(), after_first, "the second read is served from the cache");
    assert_eq!(buf, block_of(1));

    tree.read(&store, &mut cache, BLOCK_SIZE as u64, &mut buf).expect("the third read");
    tree.read(&store, &mut cache, 0, &mut buf).expect("the fourth read");
    assert_eq!(buf, block_of(1), "the cache does not change what a block holds");
}
