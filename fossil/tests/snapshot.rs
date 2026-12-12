//! STOR-05: Fossil's commits and GFS snapshots — a commit names the live
//! root, a snapshot reads the tree as of its commit while the live tree
//! moves on, the table survives reopen through `aux_root`, and a corrupt
//! row is refused by index.

use ds::tpht::store::BoxedStore;
use fossil::FossilError;
use fossil::dir::KIND_DIR;
use fossil::fs::{Fs, FsOptions};
use fossil::snapshot::{SNAP_MAGIC, SNAP_VERSION, Snapshot};
use venti::blockdev::SparseDevice;
use venti::compress::CompressLevel;
use venti::index::WORDS;
use venti::tag::{BLOCK_SIZE, BlockType};

const MIB: u64 = 1024 * 1024;

type TestFs<D> = Fs<D, BoxedStore<WORDS>>;

fn options() -> FsOptions {
    FsOptions { budget_bytes: 32 * MIB, cache_bytes: 4 * BLOCK_SIZE }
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
    let outcome = store.put(BlockType::Meta, &table_bytes(count, rows)).expect("the corrupt table stores");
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
    let first = fs.commit(b"s1", 100, CompressLevel::Three).expect("the first commit");
    fs.write(b"/f", 0, b"two").expect("bytes two store");
    let second = fs.commit(b"s2", 200, CompressLevel::Three).expect("the second commit");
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
