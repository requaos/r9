//! Fossil over a disk-backed Venti score index.

#![forbid(unsafe_code)]

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use fossil::fs::{Fs, FsOptions};
use venti::blockdev::{BlockDevice, DevError, SparseDevice};
use venti::compress::CompressLevel;
use venti::gc::SweepMode;

const MIB: u64 = 1024 * 1024;
const DIRS: usize = 7;
const FILES_PER_DIR: usize = 100;
const FILE_COUNT: usize = DIRS * FILES_PER_DIR;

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

fn options() -> FsOptions {
    // 4 KiB of RAM index cache is the 64-entry floor; the block cache is
    // also explicitly bounded.
    FsOptions::new(4096, 4096)
}

const PAGE: usize = 4096;

/// A paginated device that does not materialize all-zero pages, so the
/// 64 KiB tree blocks stay cheap while the image stays exact.
struct SparsePages {
    size: u64,
    pages: BTreeMap<u64, Box<[u8; PAGE]>>,
}

impl SparsePages {
    fn new(size: u64) -> SparsePages {
        SparsePages { size, pages: BTreeMap::new() }
    }
}

impl BlockDevice for SparsePages {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        let end = offset.checked_add(buf.len() as u64).ok_or(DevError::OutOfRange)?;
        if end > self.size {
            return Err(DevError::OutOfRange);
        }
        let mut done = 0usize;
        while done < buf.len() {
            let addr = offset + done as u64;
            let page = addr / PAGE as u64;
            let within = (addr % PAGE as u64) as usize;
            let take = (PAGE - within).min(buf.len() - done);
            match self.pages.get(&page) {
                Some(bytes) => buf[done..done + take].copy_from_slice(&bytes[within..within + take]),
                None => buf[done..done + take].fill(0),
            }
            done += take;
        }
        Ok(())
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        let end = offset.checked_add(buf.len() as u64).ok_or(DevError::OutOfRange)?;
        if end > self.size {
            return Err(DevError::OutOfRange);
        }
        let mut done = 0usize;
        while done < buf.len() {
            let addr = offset + done as u64;
            let page = addr / PAGE as u64;
            let within = (addr % PAGE as u64) as usize;
            let take = (PAGE - within).min(buf.len() - done);
            let slice = &buf[done..done + take];
            if !self.pages.contains_key(&page) && slice.iter().all(|&byte| byte == 0) {
                done += take;
                continue;
            }
            let all_zero = {
                let bytes = self.pages.entry(page).or_insert_with(|| Box::new([0u8; PAGE]));
                bytes[within..within + take].copy_from_slice(slice);
                bytes.iter().all(|&byte| byte == 0)
            };
            if all_zero {
                self.pages.remove(&page);
            }
            done += take;
        }
        Ok(())
    }

    fn flush(&mut self) -> Result<(), DevError> {
        Ok(())
    }

    fn size(&self) -> u64 {
        self.size
    }
}

fn content(group: usize, file: usize) -> Vec<u8> {
    let mut bytes = format!("disk-index-file-{group}-{file}-").into_bytes();
    for i in 0..48u8 {
        bytes.push(i.wrapping_mul(31).wrapping_add(file as u8));
    }
    bytes
}

#[test]
fn fossil_with_disk_index_exceeds_ram_budget_and_persists() {
    let store_dev = Shared::new(SparsePages::new(2 * 1024 * MIB));
    let index_dev = Shared::new(SparseDevice::new(4 * MIB));
    let opts = options();
    let mut fs = Fs::format_with_disk_index(store_dev, index_dev.clone(), opts)
        .expect("the disk-index filesystem formats");

    for group in 0..DIRS {
        fs.mkdir(format!("/g{group}").as_bytes()).expect("the group directory creates");
        fs.mkdir(format!("/g{group}/sub").as_bytes()).expect("the nested directory creates");
        for file in 0..FILES_PER_DIR {
            let path = format!("/g{group}/sub/f{file}");
            fs.create(path.as_bytes()).expect("the file creates");
            fs.write(path.as_bytes(), 0, &content(group, file)).expect("the file writes");
        }
    }

    let stats = fs.disk_index_stats().expect("the filesystem reports a disk index");
    assert_eq!(fs.index_mode(), "disk");
    assert_eq!(stats.cache_capacity, 64, "the RAM index cache is the 64-entry floor");
    assert!(stats.cache_used <= 64, "the RAM index cache stays bounded");
    assert!(stats.cache_evictions > 0, "the unique files exceeded the RAM index cache");
    assert!(
        FILE_COUNT > 10 * stats.cache_capacity,
        "{FILE_COUNT} unique files must exceed 10x the RAM index cache"
    );

    fs.commit(b"base", 1_000, CompressLevel::Three).expect("the snapshot commits");
    let snapshot = fs.snapshots().expect("the snapshot table reads");
    assert_eq!(snapshot.len(), 1);
    assert_eq!(snapshot[0].name, b"base".to_vec());
    let snapshot_root = snapshot[0].root;

    for group in 0..DIRS {
        for file in (0..FILES_PER_DIR).filter(|file| (group * FILES_PER_DIR + file) % 2 == 1) {
            let path = format!("/g{group}/sub/f{file}");
            fs.remove(path.as_bytes()).expect("the removed file is deleted");
        }
    }

    let roots = fs.surviving_roots().expect("the roots read");
    let mut store = fs.into_store();
    let sweep = store
        .sweep(&roots, SweepMode::Apply, None, fossil::gc::mark)
        .expect("the sweep applies");
    assert!(sweep.purged_blocks > 0, "the sweep purges unreferenced super-blocks");
    let mut fs = Fs::from_store(store, opts).expect("the filesystem reopens after GC");
    assert_eq!(fs.index_mode(), "disk", "GC keeps the disk index");

    for group in 0..DIRS {
        for file in 0..FILES_PER_DIR {
            let path = format!("/g{group}/sub/f{file}");
            let live = (group * FILES_PER_DIR + file) % 2 == 0;
            if live {
                let mut buf = vec![0u8; content(group, file).len()];
                let read = fs.read(path.as_bytes(), 0, &mut buf).expect("the survivor reads");
                assert_eq!(read, buf.len());
                assert_eq!(buf, content(group, file), "{path} reads back bit-exact");
            } else {
                let gone = fs.lookup(path.as_bytes());
                assert!(gone.is_err(), "{path} was deleted");
            }
        }
    }

    fs.flush().expect("both devices flush");
    let store_dev = fs.into_store().into_device();
    let mut reopened =
        Fs::open_with_disk_index(store_dev, index_dev.clone(), opts).expect("the filesystem reopens");
    assert_eq!(reopened.index_mode(), "disk");
    assert_eq!(reopened.replay_blocks(), 0, "a clean flush leaves only an empty tail to replay");

    for group in 0..DIRS {
        for file in 0..FILES_PER_DIR {
            let path = format!("/g{group}/sub/f{file}");
            let live = (group * FILES_PER_DIR + file) % 2 == 0;
            if live {
                let mut buf = vec![0u8; content(group, file).len()];
                let read = reopened.read(path.as_bytes(), 0, &mut buf).expect("the survivor reads");
                assert_eq!(read, buf.len());
                assert_eq!(buf, content(group, file), "{path} reads back bit-exact after reopen");
            }
        }
    }

    let rows = reopened.snapshots().expect("the snapshot table persists");
    assert_eq!(rows.len(), 1, "the snapshot entry survives reopen");
    assert_eq!(rows[0].name, b"base".to_vec());
    assert_eq!(rows[0].epoch, 1_000);
    assert_eq!(rows[0].root, snapshot_root);
    let view = reopened.at(rows[0].root).expect("the snapshot view opens");
    for group in 0..DIRS {
        for file in 0..FILES_PER_DIR {
            let path = format!("/g{group}/sub/f{file}");
            let mut buf = vec![0u8; content(group, file).len()];
            let read = view.read(path.as_bytes(), 0, &mut buf).expect("the snapshot file reads");
            assert_eq!(read, buf.len());
            assert_eq!(buf, content(group, file), "{path} reads back bit-exact from the snapshot");
        }
    }
}
