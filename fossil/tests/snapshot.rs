//! STOR-05: Fossil's commits and GFS snapshots — a commit names the live
//! root, a snapshot reads the tree as of its commit while the live tree
//! moves on, the table survives reopen through `aux_root`, and a corrupt
//! row is refused by index.

use std::cell::RefCell;
use std::rc::Rc;

use ds::tpht::store::BoxedStore;
use fossil::FossilError;
use fossil::dir::KIND_DIR;
use fossil::fs::{Fs, FsOptions};
use fossil::snapshot::{
    DAY, Retention, SNAP_MAGIC, SNAP_VERSION, Snapshot, SnapshotTable, WEEK, plan_retention,
};
use venti::blockdev::{BlockDevice, DevError, SparseDevice};
use venti::compress::{CompressError, CompressLevel, Compressor};
use venti::index::WORDS;
use venti::score::{Score, score_of};
use venti::tag::{BLOCK_SIZE, BlockType, COMPRESS_NONE, CompressionAlgo, TAG_ENTRY_SIZE, TagEntry};

const MIB: u64 = 1024 * 1024;

type TestFs<D> = Fs<D, BoxedStore<WORDS>>;

fn options() -> FsOptions {
    FsOptions { budget_bytes: 64 * MIB, cache_bytes: 4 * BLOCK_SIZE }
}

fn new_fs(size: u64) -> TestFs<SparseDevice> {
    Fs::format(SparseDevice::new(size), options()).expect("the filesystem formats")
}

/// A raw table: the `R9SNAP1` header, a row count and the row bytes.
fn table_bytes(count: u64, rows: &[u8]) -> Vec<u8> {
    let mut bytes = Vec::new();
    bytes.extend_from_slice(&SNAP_MAGIC);
    bytes.push(SNAP_VERSION);
    bytes.extend_from_slice(&count.to_le_bytes());
    bytes.extend_from_slice(rows);
    bytes
}

/// One well-formed row: no name, epoch 0, level 3, a zero root.
fn good_row() -> Vec<u8> {
    let mut row = Vec::new();
    row.extend_from_slice(&45u16.to_le_bytes());
    row.extend_from_slice(&0u64.to_le_bytes());
    row.push(3);
    row.extend_from_slice(&0u16.to_le_bytes());
    row.extend_from_slice(&[0u8; 32]);
    row
}

/// The refusal a table with these bytes gets when `snapshots()` reads it.
fn corrupt_table_error(count: u64, rows: &[u8]) -> FossilError {
    let mut fs = new_fs(64 * MIB);
    fs.commit(b"s1", 100, CompressLevel::Three).expect("the live root commits");
    let mut store = fs.into_store();
    let outcome =
        store.put(BlockType::Meta, &table_bytes(count, rows)).expect("the corrupt table stores");
    store.set_aux_root(&outcome.score).expect("the table is named");
    let fs = Fs::from_store(store, options()).expect("the filesystem reopens");
    match fs.snapshots() {
        Ok(rows) => panic!("a corrupt table must not read as {} rows", rows.len()),
        Err(error) => error,
    }
}

#[test]
fn a_commit_names_the_live_root_and_the_empty_tree_reads() {
    let mut fs = new_fs(64 * MIB);
    let live = fs.root();
    let committed = fs.commit(b"s1", 100, CompressLevel::Three).expect("the empty tree commits");
    assert_eq!(committed, live, "the commit returns the live root");

    let rows: Vec<Snapshot> = fs.snapshots().expect("the table reads");
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].name, b"s1".to_vec());
    assert_eq!(rows[0].epoch, 100);
    assert_eq!(rows[0].level, 3, "the commit records level 3");
    assert_eq!(rows[0].root, live, "the row names the live root");

    let view = fs.at(committed).expect("the committed root is a directory");
    assert_eq!(view.lookup(b"/").expect("the root is there").kind, KIND_DIR);
    assert_eq!(view.list(b"/", |_| {}).expect("the empty root lists"), 0);
}

#[test]
fn a_snapshot_reads_the_tree_as_of_its_commit_while_the_live_tree_moves_on() {
    let mut fs = new_fs(64 * MIB);
    fs.create(b"/f").expect("f creates");
    fs.write(b"/f", 0, b"before").expect("f stores its first bytes");
    let committed_root = fs.commit(b"s1", 100, CompressLevel::Three).expect("the tree commits");

    fs.write(b"/f", 0, b"after!").expect("f stores its later bytes");
    let mut live = [0u8; 6];
    fs.read(b"/f", 0, &mut live).expect("the live tree reads");
    assert_eq!(&live, b"after!", "the live tree reads its newest bytes");

    let committed = fs.snapshots().expect("the table reads")[0].root;
    assert_eq!(committed, committed_root, "the row names the root the commit returned");
    let view = fs.at(committed).expect("the snapshot root loads");
    let mut at_commit = [0u8; 6];
    let read = view.read(b"/f", 0, &mut at_commit).expect("the snapshot reads");
    assert_eq!(read, 6);
    assert_eq!(&at_commit, b"before", "the snapshot reads the bytes as of its commit");
    assert_eq!(view.lookup(b"/f").expect("f is in the snapshot").size, 6);
}

#[test]
fn a_second_commit_appends_a_row_and_the_table_survives_reopen() {
    let mut fs = new_fs(64 * MIB);
    fs.create(b"/f").expect("f creates");
    fs.write(b"/f", 0, b"one").expect("bytes one store");
    let base = DAY * 100;
    let first = fs.commit(b"s1", base, CompressLevel::Three).expect("the first commit");
    fs.write(b"/f", 0, b"two").expect("bytes two store");
    let second = fs.commit(b"s2", base + DAY, CompressLevel::Three).expect("the second commit");
    assert_ne!(first, second, "the second commit names a new root");

    let rows = fs.snapshots().expect("the table reads");
    assert_eq!(rows.len(), 2, "the second commit appends");
    assert_eq!(rows[0].name, b"s1".to_vec());
    assert_eq!(rows[1].name, b"s2".to_vec());
    assert_eq!(rows[0].root, first);
    assert_eq!(rows[1].root, second);
    assert_eq!(
        fs.snapshot_table().expect("the table reads").lookup(b"s1").expect("s1 is there").root,
        first,
        "lookup finds the row by name"
    );

    let store = fs.into_store();
    let fs = Fs::open(store.into_device(), options()).expect("the filesystem reopens");
    assert_eq!(fs.snapshots().expect("the table reads through aux_root"), rows);
    let view = fs.at(first).expect("the first snapshot loads after reopen");
    let mut buf = [0u8; 3];
    view.read(b"/f", 0, &mut buf).expect("the first snapshot reads");
    assert_eq!(&buf, b"one");
}

#[test]
fn a_corrupt_table_row_is_refused_by_index() {
    let mut past_end = Vec::new();
    past_end.extend_from_slice(&200u16.to_le_bytes());
    assert_eq!(corrupt_table_error(1, &past_end), FossilError::CorruptSnapshot(0));

    let mut second_bad = good_row();
    second_bad.extend_from_slice(&200u16.to_le_bytes());
    assert_eq!(corrupt_table_error(2, &second_bad), FossilError::CorruptSnapshot(1));

    let mut name_past_record = Vec::new();
    name_past_record.extend_from_slice(&45u16.to_le_bytes());
    name_past_record.extend_from_slice(&0u64.to_le_bytes());
    name_past_record.push(3);
    name_past_record.extend_from_slice(&10u16.to_le_bytes());
    assert_eq!(corrupt_table_error(1, &name_past_record), FossilError::CorruptSnapshot(0));
}

/// One row with a distinct name and epoch and an all-zero root.
fn snapshot(name: &[u8], epoch: u64) -> Snapshot {
    Snapshot { name: name.to_vec(), epoch, level: 3, root: [0u8; 32] }
}

fn daily_series(days: u64, base: u64) -> Vec<Snapshot> {
    (0..days)
        .map(|day| {
            let name = format!("s{day}");
            snapshot(name.as_bytes(), base + day * DAY)
        })
        .collect()
}

#[test]
fn retention_keeps_the_latest_row_in_each_of_the_last_seven_daily_buckets() {
    let base = WEEK * 1_000;
    let rows = daily_series(10, base);
    let plan = plan_retention(&rows, Retention::default());
    assert_eq!(plan.keep, vec![3, 4, 5, 6, 7, 8, 9], "the last seven daily buckets");
    assert_eq!(plan.drop, vec![0, 1, 2], "the three older days are dropped");
}

#[test]
fn retention_keeps_the_latest_row_in_each_of_the_last_four_weekly_buckets() {
    let base = WEEK * 100;
    let rows: Vec<Snapshot> = (0..6u64)
        .map(|week| {
            let name = format!("w{week}");
            snapshot(name.as_bytes(), base + week * WEEK)
        })
        .collect();
    let plan = plan_retention(&rows, Retention::default());
    assert_eq!(plan.keep, vec![2, 3, 4, 5], "the last four weekly buckets");
    assert_eq!(plan.drop, vec![0, 1], "the two older weeks are dropped");
}

#[test]
fn retention_keeps_the_latest_row_when_two_share_a_bucket() {
    let base = DAY * 2_000;
    let rows =
        vec![snapshot(b"a", base), snapshot(b"b", base + DAY), snapshot(b"c", base + DAY + 3_600)];
    let plan = plan_retention(&rows, Retention::default());
    assert_eq!(plan.keep, vec![0, 2], "the later row of the shared day wins");
    assert_eq!(plan.drop, vec![1]);
}

#[test]
fn retention_keeps_a_row_that_is_both_daily_and_weekly_once() {
    let base = WEEK * 200;
    let rows: Vec<Snapshot> = (0..6u64)
        .map(|week| {
            let name = format!("w{week}");
            snapshot(name.as_bytes(), base + week * WEEK)
        })
        .chain(core::iter::once(snapshot(b"late", base + 5 * WEEK + 3_600)))
        .collect();
    let plan = plan_retention(&rows, Retention::default());
    assert_eq!(plan.keep.last(), Some(&6), "the newest row is the last keep");
    assert_eq!(plan.keep.iter().filter(|&&index| index == 6).count(), 1, "kept once");
    assert_eq!(plan.keep.len() + plan.drop.len(), rows.len(), "every row is decided");
    let mut union: Vec<usize> = plan.keep.iter().chain(plan.drop.iter()).copied().collect();
    union.sort_unstable();
    assert_eq!(union, (0..rows.len()).collect::<Vec<usize>>(), "keep and drop partition the rows");
}

#[test]
fn retention_keeps_the_last_commit_when_the_series_is_idle_for_a_year() {
    let base = DAY * 3_000;
    let mut rows = daily_series(10, base);
    rows.push(snapshot(b"idle", base + 365 * DAY));
    let plan = plan_retention(&rows, Retention::default());
    assert_eq!(plan.keep, vec![10], "only the last snapshot survives a year idle");
    assert_eq!(plan.drop, (0..10).collect::<Vec<usize>>());
}

#[test]
fn retention_keeps_the_last_committed_row_whatever_its_epoch() {
    let base = DAY * 4_000;
    let rows = vec![snapshot(b"max", base + 100 * DAY), snapshot(b"last", base)];
    let plan = plan_retention(&rows, Retention::default());
    assert!(plan.keep.contains(&1), "the row just committed is never dropped");
    assert!(!plan.drop.contains(&1));
    assert_eq!(plan.keep, vec![0, 1], "the max-epoch row is inside the window too");
}

#[test]
fn retention_is_a_pure_function_of_the_rows_and_the_policy() {
    let rows = daily_series(12, DAY * 5_000);
    let first = plan_retention(&rows, Retention::default());
    let second = plan_retention(&rows, Retention::default());
    assert_eq!(first, second, "two calls with the same inputs are equal");
    let narrow = plan_retention(&rows, Retention::new(2, 1));
    assert_ne!(first, narrow, "a narrower policy keeps fewer rows");
    assert_eq!(narrow.keep, vec![10, 11], "the last two daily buckets");
}

#[test]
fn retention_drops_a_snapshot_from_the_table_in_the_same_commit() {
    let mut fs = new_fs(64 * MIB);
    let base = DAY * 6_000;
    for day in 0..10u64 {
        let path = format!("/f{day}");
        fs.create(path.as_bytes()).expect("the day's file creates");
        let name = format!("s{day}");
        fs.commit(name.as_bytes(), base + day * DAY, CompressLevel::Three)
            .expect("the day commits");
    }
    let rows = fs.snapshots().expect("the table reads");
    assert_eq!(rows.len(), 7, "three daily rows left the table in the tenth commit");
    assert_eq!(
        rows.iter().map(|row| row.epoch).collect::<Vec<u64>>(),
        (3..10).map(|day| base + day * DAY).collect::<Vec<u64>>()
    );
    let table = fs.snapshot_table().expect("the table reads");
    assert!(table.lookup(b"s0").is_none(), "a dropped row leaves in the same commit");
    assert_eq!(
        table.lookup(b"s9").expect("the newest row stays").root,
        fs.root(),
        "the newest row is the live root"
    );
}

/// Every write a device saw, for finding the table's tag.
#[derive(Clone, Default)]
struct Writes(Rc<RefCell<Vec<(u64, Vec<u8>)>>>);

impl Writes {
    fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    /// The tag whose score is `score`, if one was written.
    fn tag_for(&self, score: &Score) -> Option<TagEntry> {
        for (_, bytes) in self.0.borrow().iter() {
            if bytes.len() != TAG_ENTRY_SIZE {
                continue;
            }
            let Ok(record) = <&[u8; TAG_ENTRY_SIZE]>::try_from(bytes.as_slice()) else {
                continue;
            };
            let Ok(tag) = TagEntry::decode(record) else {
                continue;
            };
            if tag.blake3_tag == *score {
                return Some(tag);
            }
        }
        None
    }
}

struct LogDevice<D> {
    inner: D,
    writes: Writes,
}

impl<D: BlockDevice> BlockDevice for LogDevice<D> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        self.writes.0.borrow_mut().push((offset, buf.to_vec()));
        self.inner.write_at(offset, buf)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.inner.flush()
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

fn new_logged_fs(size: u64) -> (TestFs<LogDevice<SparseDevice>>, Writes) {
    let writes = Writes::default();
    let dev = LogDevice { inner: SparseDevice::new(size), writes: writes.clone() };
    (Fs::format(dev, options()).expect("the filesystem formats"), writes)
}

/// A compressor that records the level it was asked for and stores raw bytes.
struct RecordingCompressor {
    levels: Rc<RefCell<Vec<CompressLevel>>>,
}

impl Compressor for RecordingCompressor {
    fn algo(&self) -> CompressionAlgo {
        CompressionAlgo::Zstd
    }

    fn compress(
        &self,
        input: &[u8],
        level: CompressLevel,
        out: &mut [u8],
    ) -> Result<usize, CompressError> {
        self.levels.borrow_mut().push(level);
        if out.len() < input.len() {
            return Err(CompressError::BufferTooSmall);
        }
        out[..input.len()].copy_from_slice(input);
        Ok(input.len())
    }

    fn decompress(
        &self,
        _input: &[u8],
        _original_size: usize,
        _out: &mut [u8],
    ) -> Result<usize, CompressError> {
        Err(CompressError::Unsupported)
    }
}

#[test]
fn a_snapshot_view_refuses_every_mutation_and_the_live_tree_is_unchanged() {
    let mut fs = new_fs(64 * MIB);
    fs.create(b"/f").expect("f creates");
    fs.write(b"/f", 0, b"live").expect("f stores its bytes");
    let committed = fs.commit(b"s1", DAY * 10, CompressLevel::Three).expect("the tree commits");
    fs.write(b"/f", 0, b"after").expect("the live tree moves on");

    let view = fs.at(committed).expect("the snapshot root loads");
    assert_eq!(view.write(b"/f", 0, b"nope"), Err(FossilError::ReadOnly));
    assert_eq!(view.create(b"/new"), Err(FossilError::ReadOnly));
    assert_eq!(view.mkdir(b"/new"), Err(FossilError::ReadOnly));
    assert_eq!(view.rename(b"/f", b"/g"), Err(FossilError::ReadOnly));
    assert_eq!(view.remove(b"/f"), Err(FossilError::ReadOnly));

    let mut at_commit = [0u8; 4];
    view.read(b"/f", 0, &mut at_commit).expect("the snapshot still reads");
    assert_eq!(&at_commit, b"live");
    drop(view);

    let mut live = [0u8; 5];
    fs.read(b"/f", 0, &mut live).expect("the live tree still reads");
    assert_eq!(&live, b"after", "no mutator wrote through to the live tree");
    assert!(fs.lookup(b"/g").is_err(), "the refused rename did nothing");
    assert!(fs.lookup(b"/new").is_err(), "the refused creates did nothing");
}

#[test]
fn surviving_roots_are_the_live_root_the_table_and_every_retained_snapshot() {
    let mut fs = new_fs(64 * MIB);
    fs.create(b"/a").expect("a creates");
    let first = fs.commit(b"s1", DAY * 10, CompressLevel::Three).expect("the first commit");
    fs.create(b"/b").expect("b creates");
    let second = fs.commit(b"s2", DAY * 11, CompressLevel::Three).expect("the second commit");
    let live = fs.root();

    let roots = fs.surviving_roots().expect("the roots read");
    let store = fs.into_store();
    let table = store.aux_root().expect("the commit named the table");
    assert_eq!(roots[0], live, "the live root comes first");
    assert_eq!(roots[1], table, "then the snapshot table's own block");
    assert_eq!(roots[2], first, "then the snapshots, newest first");
    assert_eq!(roots.len(), 3, "the live root, the table and one older snapshot");
    assert_eq!(second, live, "the newest snapshot shares the live root");
    assert_eq!(roots.iter().filter(|&&score| score == live).count(), 1, "deduplicated");
}

#[test]
fn surviving_roots_change_with_retention_and_never_include_a_dropped_root() {
    let mut fs = new_fs(64 * MIB);
    let base = WEEK * 1_000;
    let mut committed = Vec::new();
    for day in 0..10u64 {
        let path = format!("/f{day}");
        fs.create(path.as_bytes()).expect("the day's file creates");
        let name = format!("s{day}");
        committed.push(
            fs.commit(name.as_bytes(), base + day * DAY, CompressLevel::Three)
                .expect("the day commits"),
        );
    }
    let roots = fs.surviving_roots().expect("the roots read");
    assert_eq!(roots.len(), 8, "the live root, the table and six older snapshots");
    for dropped in &committed[0..3] {
        assert!(!roots.contains(dropped), "a dropped snapshot's root leaves the set");
    }
    for kept in &committed[3..] {
        assert!(roots.contains(kept), "a retained snapshot's root stays");
    }
    assert_eq!(roots[0], fs.root(), "the live root is always in the set");
}

#[test]
fn a_commit_requests_level_three_and_the_tag_says_no_compression() {
    let (mut fs, writes) = new_logged_fs(64 * MIB);
    fs.create(b"/f").expect("f creates");
    fs.write(b"/f", 0, b"hello").expect("f stores its bytes");
    let live = fs.root();
    let epoch = DAY * 10;
    let levels = Rc::new(RefCell::new(Vec::new()));

    let mut store = fs.into_store();
    store.set_compressor(Box::new(RecordingCompressor { levels: levels.clone() }));
    let mut fs = Fs::from_store(store, options()).expect("the filesystem reopens");
    writes.clear();
    let committed = fs.commit(b"s1", epoch, CompressLevel::Three).expect("the tree commits");
    assert_eq!(committed, live);
    assert_eq!(
        *levels.borrow(),
        vec![CompressLevel::Three],
        "the commit asks the store for level 3, for every block it puts"
    );

    let expected = SnapshotTable {
        rows: vec![Snapshot { name: b"s1".to_vec(), epoch, level: 3, root: live }],
    }
    .encode()
    .expect("the table encodes");
    let tag = writes.tag_for(&score_of(&expected)).expect("the table's tag was written");
    assert_eq!(tag.block_type, BlockType::Meta as u8, "the table is metadata");
    assert_eq!(tag.compression_algo, COMPRESS_NONE, "the codec stored the bytes raw");
    assert_eq!(tag.original_size, expected.len() as u64);
}

#[test]
fn decode_refuses_snapshot_name_longer_than_max_name() {
    let oversize_name_len = fossil::dir::MAX_NAME + 1;
    let rec_len = (45 + oversize_name_len) as u16;
    let mut raw = Vec::new();
    raw.extend_from_slice(&fossil::snapshot::SNAP_MAGIC);
    raw.push(fossil::snapshot::SNAP_VERSION);
    raw.extend_from_slice(&1u64.to_le_bytes());
    raw.extend_from_slice(&rec_len.to_le_bytes());
    raw.extend_from_slice(&100u64.to_le_bytes());
    raw.push(3);
    raw.extend_from_slice(&(oversize_name_len as u16).to_le_bytes());
    raw.resize(raw.len() + oversize_name_len, b'a');
    raw.extend_from_slice(&[0x11u8; 32]);
    assert_eq!(SnapshotTable::decode(&raw), Err(FossilError::CorruptSnapshot(0)));
}
