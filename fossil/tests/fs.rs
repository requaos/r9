//! Path and name limits, rename and remove ordering, and directory compaction.

use std::cell::RefCell;
use std::rc::Rc;

use ds::tpht::store::BoxedStore;
use fossil::dir::{self, Dir, DirEntry, KIND_DIR, KIND_FILE, MAX_NAME};
use fossil::fs::{Fs, FsOptions, PATHMAX};
use fossil::{FossilError, tree};
use venti::blockdev::{BlockDevice, DevError, SparseDevice};
use venti::index::WORDS;
use venti::tag::BLOCK_SIZE;

const MIB: u64 = 1024 * 1024;

type TestFs<D> = Fs<D, BoxedStore<WORDS>>;

type Writes = Rc<RefCell<Vec<(u64, Vec<u8>)>>>;

#[derive(Clone, Default)]
struct Log {
    writes: Writes,
}

impl Log {
    fn clear(&self) {
        self.writes.borrow_mut().clear();
    }

    fn writes(&self) -> Vec<(u64, Vec<u8>)> {
        self.writes.borrow().clone()
    }
}

struct RecordingDevice<D> {
    inner: D,
    log: Log,
}

impl<D> RecordingDevice<D> {
    fn new(inner: D) -> (RecordingDevice<D>, Log) {
        let log = Log::default();
        (RecordingDevice { inner, log: log.clone() }, log)
    }
}

impl<D: BlockDevice> BlockDevice for RecordingDevice<D> {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        self.log.writes.borrow_mut().push((offset, buf.to_vec()));
        self.inner.write_at(offset, buf)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        self.inner.flush()
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

fn options() -> FsOptions {
    FsOptions { budget_bytes: 64 * MIB, cache_bytes: 4 * BLOCK_SIZE }
}

fn new_fs(size: u64) -> (TestFs<RecordingDevice<SparseDevice>>, Log) {
    let (dev, log) = RecordingDevice::new(SparseDevice::new(size));
    let fs = Fs::format(dev, options()).expect("the filesystem formats");
    (fs, log)
}

fn name(text: &[u8]) -> Vec<u8> {
    text.to_vec()
}

#[test]
fn format_and_open_find_the_root_and_an_unformatted_store_is_refused() {
    let (mut fs, _log) = new_fs(64 * MIB);
    let root = fs.lookup(b"/").expect("the root is there");
    assert_eq!(root.kind, KIND_DIR);
    assert_eq!(root.name, Vec::<u8>::new(), "the root's name is empty");
    assert_eq!(root.size, dir::DIR_HEADER_SIZE as u64, "an empty directory is its header");
    assert_eq!(root.score, fs.root());

    let (dev, _log) = RecordingDevice::new(SparseDevice::new(64 * MIB));
    let mut dev = dev;
    venti::format::format(&mut dev).expect("the store formats");
    let refused = match Fs::open(dev, options()) {
        Ok(_) => panic!("a store with no user root must not open as a filesystem"),
        Err(error) => error,
    };
    assert_eq!(refused, FossilError::Unformatted);
    assert_eq!(refused.to_string(), "filesystem is not formatted");
}

#[test]
fn nested_paths_create_find_write_read_list_rename_and_remove() {
    let (mut fs, _log) = new_fs(64 * MIB);
    fs.mkdir(b"/a").expect("a mkdirs");
    fs.mkdir(b"/a/b").expect("b mkdirs under a");
    fs.create(b"/a/b/f").expect("f creates");
    fs.write(b"/a/b/f", 0, b"hello").expect("f stores its bytes");

    let entry = fs.lookup(b"//a///b//f").expect("the doubled separators are skipped");
    assert_eq!(entry.kind, KIND_FILE);
    assert_eq!(entry.name, name(b"f"));
    assert_eq!(entry.size, 5);

    let mut buf = [0u8; 8];
    let read = fs.read(b"/a/b/f", 0, &mut buf).expect("f reads");
    assert_eq!(read, 5);
    assert_eq!(&buf[..5], b"hello");

    assert_eq!(fs.list(b"/a/b", |_| {}).expect("b lists"), 1);
    assert_eq!(fs.list(b"/a", |_| {}).expect("a lists"), 1);
    assert_eq!(fs.list(b"/", |_| {}).expect("the root lists"), 1);

    fs.rename(b"/a/b/f", b"/a/b/g").expect("f renames to g");
    assert_eq!(fs.lookup(b"/a/b/f").expect_err("the old name is gone"), FossilError::NotFound);
    assert_eq!(fs.lookup(b"/a/b/g").expect("the new name is there").size, 5);

    fs.remove(b"/a/b/g").expect("g removes");
    assert_eq!(fs.lookup(b"/a/b/g").expect_err("g is gone"), FossilError::NotFound);

    let missing = fs.lookup(b"/a/b/nope").expect_err("a missing path is NotFound");
    assert_eq!(missing, FossilError::NotFound);
    assert_eq!(missing.to_string(), "file does not exist");

    fs.create(b"/a/b/f").expect("f creates again");
    assert_eq!(fs.create(b"/a/b/f").expect_err("a second create is Exists"), FossilError::Exists);
}

#[test]
fn a_16384_byte_name_is_created_found_written_renamed_and_removed() {
    let (mut fs, _log) = new_fs(64 * MIB);
    let first = vec![b'a'; MAX_NAME];
    let second = vec![b'b'; MAX_NAME];
    assert_eq!(first.len(), PATHMAX, "a max name is exactly the path bound");

    fs.create(&first).expect("a 16,384-byte name creates");
    fs.write(&first, 0, b"long").expect("the long-named file stores");
    let entry = fs.lookup(&first).expect("the long name is found");
    assert_eq!(entry.size, 4);
    assert_eq!(entry.name.len(), MAX_NAME);

    fs.rename(&first, &second).expect("the long name renames");
    assert_eq!(fs.lookup(&first).expect_err("the old long name is gone"), FossilError::NotFound);
    assert_eq!(fs.lookup(&second).expect("the new long name is there").size, 4);
    fs.remove(&second).expect("the long name removes");

    let too_long = vec![b'x'; MAX_NAME + 1];
    assert_eq!(
        fs.create(&too_long).expect_err("a longer name is refused"),
        FossilError::NameTooLong
    );
    assert_eq!(FossilError::NameTooLong.to_string(), "file name too long");
    let oversized = DirEntry::file(too_long, tree::ZERO_SCORE, 0, 0);
    let mut encoded = Vec::new();
    assert_eq!(
        dir::encode_entry(&oversized, &mut encoded),
        Err(FossilError::NameTooLong),
        "the codec refuses a name past MAX_NAME"
    );
    assert!(encoded.is_empty(), "a refused record writes no byte");
}

#[test]
fn a_2100_byte_path_and_a_non_utf8_name_work() {
    let (mut fs, _log) = new_fs(64 * MIB);
    let long = vec![b'p'; 2_100];
    let renamed = vec![b'q'; 2_100];
    fs.create(&long).expect("a 2,100-byte path creates");
    fs.write(&long, 0, b"x").expect("the long path stores");
    assert_eq!(fs.lookup(&long).expect("the long path is found").size, 1);
    fs.rename(&long, &renamed).expect("the long path renames");
    assert_eq!(fs.lookup(&renamed).expect("the renamed long path is found").size, 1);
    fs.remove(&renamed).expect("the long path removes");

    let bytes = vec![0xFF, 0xFE, b'z', 0x80];
    fs.create(&bytes).expect("a non-UTF-8 name creates");
    let entry = fs.lookup(&bytes).expect("the non-UTF-8 name is found byte for byte");
    assert_eq!(entry.name, bytes);
    fs.rename(&bytes, &[0xFE, 0xFF, b'z']).expect("the non-UTF-8 name renames");
    assert_eq!(
        fs.lookup(&bytes).expect_err("the old non-UTF-8 name is gone"),
        FossilError::NotFound
    );

    // Lossy UTF-8 would replace both leading bytes with the same rune.
    let first = vec![0xFF, b'a'];
    let second = vec![0xFE, b'a'];
    fs.create(&first).expect("the first invalid byte name creates");
    fs.create(&second).expect("the second invalid byte name creates");
    assert_eq!(fs.lookup(&first).expect("the first is found").name, first);
    assert_eq!(fs.lookup(&second).expect("the second is found").name, second);
}

#[test]
fn a_rename_writes_the_new_record_before_it_tombstones_the_old() {
    let (mut fs, log) = new_fs(64 * MIB);
    fs.set_mtime(7);
    fs.create(b"/keep").expect("a filler keeps the directory from compacting");
    fs.create(b"/old").expect("old creates");
    let old = DirEntry::file(name(b"old"), tree::ZERO_SCORE, 0, 7);
    let mut old_record = Vec::new();
    dir::encode_entry(&old, &mut old_record).expect("the old record encodes");
    let mut tombstone = old_record.clone();
    tombstone[2] = 0;
    tombstone[3] = 0;
    tombstone[4] = 0;
    tombstone[5..].fill(0);
    let fresh = DirEntry::file(name(b"new"), tree::ZERO_SCORE, 0, 7);
    let mut new_record = Vec::new();
    dir::encode_entry(&fresh, &mut new_record).expect("the new record encodes");

    log.clear();
    fs.rename(b"/old", b"/new").expect("old renames to new");
    let writes = log.writes();
    let first = |needle: &[u8]| {
        writes
            .iter()
            .position(|(_, bytes)| bytes.windows(needle.len()).any(|window| window == needle))
    };
    let new_at = first(&new_record).expect("the new record is written");
    let tombstone_at = first(&tombstone).expect("the old record is tombstoned");
    assert!(new_at < tombstone_at, "the new record's write precedes the tombstone's write");
}

#[test]
fn a_non_empty_directory_refuses_removal() {
    let (mut fs, _log) = new_fs(64 * MIB);
    fs.mkdir(b"/d").expect("d mkdirs");
    fs.create(b"/d/f").expect("f creates");
    let refused = fs.remove(b"/d").expect_err("a non-empty directory must refuse removal");
    assert_eq!(refused, FossilError::NotEmpty);
    assert_eq!(refused.to_string(), "directory not empty");
    fs.remove(b"/d/f").expect("f removes");
    fs.remove(b"/d").expect("the empty directory removes");
}

/// A removed file is gone from the directory's bytes, not only from its
/// map.  A written file has two records — the create's empty one and the
/// flush's — and in a directory too large to compact, the tombstone of the
/// newer one left the older alive: read again, as every later operation
/// reads a directory, the file was back as its previous version.
#[test]
fn a_removed_file_stays_removed_when_its_directory_is_read_again() {
    let (mut fs, _log) = new_fs(64 * MIB);
    fs.mkdir(b"/d").expect("d mkdirs");
    // Live records only, so that x's tombstones stay under the compaction
    // line: compaction drops the superseded record and hides the fault.
    for index in 0..12u8 {
        fs.create(format!("/d/filler{index:02}").as_bytes()).expect("a filler creates");
    }
    fs.create(b"/d/x").expect("x creates");
    fs.write(b"/d/x", 0, b"one\n").expect("x writes once");
    fs.write(b"/d/x", 0, b"one and two\n").expect("x writes again");
    let size_before_remove = fs.lookup(b"/d").expect("d is there").size;
    fs.remove(b"/d/x").expect("x removes");
    let size_after_remove = fs.lookup(b"/d").expect("d is there").size;
    assert_eq!(
        size_after_remove, size_before_remove,
        "the directory did not compact: the tombstones stayed under its line"
    );

    // This filesystem, /d loaded from the store as the next operation loads it.
    let listed = fs.list(b"/d", |entry| assert_ne!(entry.name, b"x")).expect("d lists");
    assert_eq!(listed, 12, "x is in no listing");
    assert_eq!(fs.lookup(b"/d/x").expect_err("x is gone"), FossilError::NotFound);
    assert_eq!(fs.lookup(b"/d").expect("d is there").size, size_after_remove);

    // A filesystem opened over the store.
    let dev = fs.into_store().into_device();
    let mut reopened: TestFs<_> = Fs::open(dev, options()).expect("the filesystem reopens");
    assert_eq!(
        reopened.lookup(b"/d/x").expect_err("x is gone after a reopen"),
        FossilError::NotFound
    );
    assert_eq!(reopened.list(b"/d", |entry| assert_ne!(entry.name, b"x")).expect("d lists"), 12);
    reopened.create(b"/d/x").expect("the name is free again");
    assert_eq!(reopened.lookup(b"/d/x").expect("x is back").size, 0);
}

/// The directories an earlier build wrote: a superseded record left alive
/// in the bytes.  A tombstone of its name is a tombstone of every live
/// record of that name, whatever the bytes carry — and with no compaction
/// to hide it.
#[test]
fn a_tombstone_takes_every_live_record_of_the_name() {
    let record = |entry: &DirEntry| {
        let mut out = Vec::new();
        dir::encode_entry(entry, &mut out).expect("the record encodes");
        out
    };
    let mut bytes = vec![0u8; dir::DIR_HEADER_SIZE];
    bytes[..6].copy_from_slice(&dir::DIR_MAGIC);
    bytes[6] = dir::DIR_VERSION;
    for index in 0..12u8 {
        let entry =
            DirEntry::file(name(format!("keep{index:02}").as_bytes()), tree::ZERO_SCORE, 1, 0);
        bytes.extend(record(&entry));
    }
    // As `push` wrote before 2026-12-19: two live records of one name.
    bytes.extend(record(&DirEntry::file(name(b"x"), tree::ZERO_SCORE, 0, 0)));
    bytes.extend(record(&DirEntry::file(name(b"x"), [7; 32], 9, 0)));
    let length = bytes.len() as u64;
    bytes[8..16].copy_from_slice(&length.to_le_bytes());
    let mut dir = Dir::from_bytes(bytes).expect("the directory reads");
    assert_eq!(dir.lookup(b"x").expect("the newest x is live").size, 9);
    let length = dir.len();

    assert!(dir.tombstone(b"x"), "x tombstones");
    assert!(dir.lookup(b"x").is_none(), "and is gone from the map");
    assert_eq!(dir.len(), length, "the directory did not compact");
    let reread = Dir::from_bytes(dir.bytes().to_vec()).expect("the directory reads again");
    assert!(reread.lookup(b"x").is_none(), "and stays gone when the bytes are read again");
    assert_eq!(reread.entries().len(), 12);
}

#[test]
fn compaction_keeps_the_newest_live_entry_and_drops_the_rest() {
    let mut dir = Dir::new();
    for version in 0..200u64 {
        dir.push(&DirEntry::file(name(b"f"), tree::ZERO_SCORE, version, version))
            .expect("the record appends");
    }
    let entry = dir.lookup(b"f").expect("the newest entry is live");
    assert_eq!(entry.size, 199, "compaction keeps the newest record's size");
    assert!(dir.len() < 200 * 56, "compaction shrank the log: {} bytes", dir.len());
    assert_eq!(dir.entries().len(), 1, "one live name survives");

    let (mut fs, _log) = new_fs(64 * MIB);
    fs.create(b"/f").expect("f creates");
    let mut size_before = 0;
    for version in 0..200u64 {
        fs.write(b"/f", 0, &version.to_le_bytes()).expect("the file rewrites");
        if version == 10 {
            size_before = fs.lookup(b"/").expect("the root is there").size;
        }
    }
    let size_after = fs.lookup(b"/").expect("the root is there").size;
    assert!(size_after < size_before * 2, "the directory compacted: {size_before} -> {size_after}");
    let entry = fs.lookup(b"/f").expect("f survives compaction");
    assert_eq!(entry.size, 8);
    assert_eq!(fs.list(b"/", |_| {}).expect("the root lists"), 1);
}

#[test]
fn mtime_is_the_callers_and_a_directory_is_not_a_file() {
    let (mut fs, _log) = new_fs(64 * MIB);
    fs.set_mtime(42);
    fs.create(b"/f").expect("f creates");
    assert_eq!(fs.lookup(b"/f").expect("f is there").mtime, 42);
    fs.set_mtime(43);
    fs.write(b"/f", 0, b"x").expect("f rewrites");
    assert_eq!(fs.lookup(b"/f").expect("f is there").mtime, 43);

    fs.mkdir(b"/d").expect("d mkdirs");
    assert_eq!(
        fs.read(b"/d", 0, &mut [0u8; 1]).expect_err("a directory is not a file"),
        FossilError::IsDir
    );
    assert_eq!(
        fs.write(b"/d", 0, b"x").expect_err("a directory is not a file"),
        FossilError::IsDir
    );
    assert_eq!(fs.list(b"/f", |_| {}).expect_err("a file is not a directory"), FossilError::NotDir);
}

#[test]
fn a_reopened_filesystem_finds_a_multi_block_root_directory() {
    let (mut fs, _log) = new_fs(512 * MIB);
    for index in 0..1_200u64 {
        let filename = format!("/f{index:04}");
        fs.create(filename.as_bytes()).expect("the entry creates");
    }
    let root = fs.lookup(b"/").expect("the root is there");
    assert!(root.size > BLOCK_SIZE as u64, "the root directory spans more than one block");
    assert_eq!(tree::depth_for(tree::blocks_for(root.size)), 1, "one pointer level");

    let dev = fs.into_store().into_device();
    let mut reopened: TestFs<_> = Fs::open(dev, options()).expect("the filesystem reopens");
    assert_eq!(reopened.lookup(b"/").expect("the root reopens").size, root.size);
    assert_eq!(reopened.list(b"/", |_| {}).expect("the root lists"), 1_200);
    assert_eq!(reopened.lookup(b"/f1199").expect("the last entry is there").kind, KIND_FILE);
}

#[test]
fn corrupt_root_header_claiming_multi_block_size_on_single_data_block_is_corrupt() {
    let (fs, _log) = new_fs(64 * MIB);
    let mut store = fs.into_store();
    let mut bogus = vec![0u8; BLOCK_SIZE];
    bogus[..6].copy_from_slice(&fossil::dir::DIR_MAGIC);
    bogus[6] = fossil::dir::DIR_VERSION;
    // Claim 10 GiB inside a depth-0 single data block; must fail with Corrupt, never OOM/TooLarge.
    let fake_size: u64 = 10 * 1024 * MIB;
    bogus[8..16].copy_from_slice(&fake_size.to_le_bytes());
    let score = store.put(venti::tag::BlockType::Data, &bogus).unwrap().score;
    store.set_user_root(&score).unwrap();

    match Fs::from_store(store, options()) {
        Err(FossilError::Corrupt(_)) => {}
        Err(other) => panic!("expected Corrupt on mismatched root size/depth, got Err({other:?})"),
        Ok(_) => panic!("expected Corrupt on mismatched root size/depth, got Ok"),
    }
}

struct ToggleDev {
    inner: SparseDevice,
    fail_writes: std::rc::Rc<std::cell::Cell<bool>>,
}

impl BlockDevice for ToggleDev {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        self.inner.read_at(offset, buf)
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        if self.fail_writes.get() {
            return Err(DevError::Io);
        }
        self.inner.write_at(offset, buf)
    }

    fn flush(&mut self) -> Result<(), DevError> {
        if self.fail_writes.get() {
            return Err(DevError::Io);
        }
        self.inner.flush()
    }

    fn size(&self) -> u64 {
        self.inner.size()
    }
}

#[test]
fn a_zero_byte_file_does_not_poison_the_next_created_file() {
    let (mut fs, _log) = new_fs(64 * MIB);
    fs.mkdir(b"/env").expect("env mkdirs");
    fs.mkdir(b"/tmp").expect("tmp mkdirs");

    // rc's `$status`, as a shell started before init binds `#e` on /env
    // writes it into a Fossil root: the empty list's one NUL byte.
    fs.create(b"/env/status").expect("status creates");
    fs.write(b"/env/status", 0, &[0u8]).expect("the one byte stores");
    assert_eq!(fs.lookup(b"/env/status").expect("status is there").size, 1);

    fs.create(b"/tmp/file").expect("file creates");
    let data: Vec<u8> = (0..66048u32).map(|value| (value % 251 + 1) as u8).collect();
    fs.write(b"/tmp/file", 0, &data).expect("a created file past one block stores");
    assert_eq!(fs.lookup(b"/tmp/file").expect("file is there").size, 66048);
    let mut buf = vec![0u8; 66048];
    assert_eq!(fs.read(b"/tmp/file", 0, &mut buf).expect("file reads"), 66048);
    assert_eq!(buf, data, "every byte reads back");

    let mut byte = [0xFFu8; 2];
    assert_eq!(fs.read(b"/env/status", 0, &mut byte).expect("status reads"), 1);
    assert_eq!(byte, [0u8, 0xFF], "the zero byte reads back and no more");
}

#[test]
fn cloning_files_shares_content_and_rejects_existing_or_missing_paths() {
    let (mut fs, _log) = new_fs(64 * MIB);
    fs.mkdir(b"/bin").expect("bin mkdirs");
    fs.mkdir(b"/bin/sub").expect("sub mkdirs");
    fs.create(b"/source").expect("source creates");
    fs.write(b"/source", 0, b"shared bytes").expect("source writes");
    fs.set_mtime(99);

    let pairs = vec![
        (b"/source".to_vec(), b"/bin/one".to_vec()),
        (b"/source".to_vec(), b"/bin/sub/two".to_vec()),
    ];
    fs.clone_files(&pairs).expect("the batch clones");
    let source = fs.lookup(b"/source").expect("source remains");
    for (path, name) in [(b"/bin/one".as_slice(), b"one".as_slice()), (b"/bin/sub/two", b"two")] {
        let entry = fs.lookup(path).expect("clone is listed");
        assert_eq!(entry.kind, KIND_FILE);
        assert_eq!(entry.name, name);
        assert_eq!(entry.score, source.score, "clone shares the source's content tree");
        assert_eq!(entry.size, source.size);
        assert_eq!(entry.mtime, 99);
        let mut buf = [0u8; 32];
        let n = fs.read(path, 0, &mut buf).expect("clone reads");
        assert_eq!(&buf[..n], b"shared bytes");
    }
    assert_eq!(
        fs.clone_files(&[(b"/source".to_vec(), b"/bin/one".to_vec())]),
        Err(FossilError::Exists)
    );
    assert_eq!(
        fs.clone_files(&[(b"/missing".to_vec(), b"/bin/missing".to_vec())]),
        Err(FossilError::NotFound)
    );
    assert_eq!(
        fs.clone_files(&[(b"/source".to_vec(), b"/absent/child".to_vec())]),
        Err(FossilError::NotFound)
    );

    let dev = fs.into_store().into_device();
    let mut reopened: TestFs<_> = Fs::open(dev, options()).expect("the filesystem reopens");
    let mut buf = [0u8; 32];
    let n = reopened.read(b"/bin/sub/two", 0, &mut buf).expect("clone survives reopen");
    assert_eq!(&buf[..n], b"shared bytes");
}

#[test]
fn failed_store_write_rolls_back_in_memory_directory_state() {
    let fail_writes = std::rc::Rc::new(std::cell::Cell::new(false));
    let dev = ToggleDev { inner: SparseDevice::new(64 * MIB), fail_writes: fail_writes.clone() };
    let mut fs: TestFs<_> = Fs::format(dev, options()).expect("formats");
    fs.create(b"/keep").unwrap();
    fs.write(b"/keep", 0, b"intact").unwrap();

    fail_writes.set(true);
    assert!(fs.create(b"/ghost").is_err(), "create fails when device refuses writes");
    assert!(fs.remove(b"/keep").is_err(), "remove fails when device refuses writes");
    fail_writes.set(false);

    assert_eq!(
        fs.lookup(b"/ghost"),
        Err(FossilError::NotFound),
        "failed create must not leave a phantom in-memory entry"
    );
    let mut buf = [0u8; 6];
    assert_eq!(fs.read(b"/keep", 0, &mut buf).unwrap(), 6);
    assert_eq!(&buf, b"intact", "failed remove must not tombstone the live in-memory entry");

    fs.mkdir(b"/dir").unwrap();
    assert_eq!(fs.truncate_to_zero(b"/dir"), Err(FossilError::IsDir));
    fs.truncate_to_zero(b"/keep").unwrap();
    assert_eq!(fs.lookup(b"/keep").unwrap().size, 0);
}
