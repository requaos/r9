//! Bounded 64 KiB-paged LRU `pread` reader for pack data and indices.
//!
//! Every base pack access goes through [`PagedFile::read_exact_at`], which
//! positions the descriptor explicitly and reads whole 64 KiB pages into a
//! bounded LRU cache. No memory mapping is used and no pack is slurped into memory.

#![forbid(unsafe_code)]

use std::fs::File;
use std::io;
#[cfg(not(unix))]
use std::io::{Read, Seek, SeekFrom};
use std::path::Path;
#[cfg(unix)]
use std::os::unix::fs::FileExt;

/// Venti's 64 KiB super-block / page size.
pub const PAGE_SIZE: usize = 64 * 1024;
/// Default bounded LRU page cache: 16 MiB (256 pages).
pub const DEFAULT_CACHE_MIB: u64 = 16;

/// Cache telemetry exposed for tests and `r9-git gc --stats`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub pages_resident: usize,
    pub capacity_pages: usize,
    pub page_size: usize,
}

struct Page {
    index: u64,
    last_used: u64,
    data: Vec<u8>,
}

pub struct PagedFile {
    file: File,
    len: u64,
    capacity_pages: usize,
    pages: Vec<Page>,
    tick: u64,
    hits: u64,
    misses: u64,
    evictions: u64,
}

impl PagedFile {
    /// Open with the default 16 MiB (256 page) cache.
    pub fn open(path: impl AsRef<Path>) -> io::Result<Self> {
        Self::open_with_cache_mib(path, DEFAULT_CACHE_MIB)
    }

    /// Alias for [`open_with_cache_mib`](Self::open_with_cache_mib).
    pub fn new(path: impl AsRef<Path>, cache_mib: u64) -> io::Result<Self> {
        Self::open_with_cache_mib(path, cache_mib)
    }

    /// Alias for [`open_with_cache_mib`](Self::open_with_cache_mib).
    pub fn with_cache_mib(path: impl AsRef<Path>, cache_mib: u64) -> io::Result<Self> {
        Self::open_with_cache_mib(path, cache_mib)
    }

    /// Alias for [`open_with_cache_bytes`](Self::open_with_cache_bytes).
    pub fn with_cache_bytes(path: impl AsRef<Path>, cache_bytes: usize) -> io::Result<Self> {
        Self::open_with_cache_bytes(path, cache_bytes)
    }

    /// Open with a cache bounded to `cache_mib` MiB (at least one 64 KiB page).
    pub fn open_with_cache_mib(path: impl AsRef<Path>, cache_mib: u64) -> io::Result<Self> {
        let bytes = cache_mib.saturating_mul(1024 * 1024);
        Self::open_with_cache_bytes(path, usize::try_from(bytes).unwrap_or(usize::MAX))
    }

    /// Open with a cache bounded to `cache_bytes` (rounded down to whole pages,
    /// never fewer than one page).
    pub fn open_with_cache_bytes(path: impl AsRef<Path>, cache_bytes: usize) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        let capacity_pages = (cache_bytes / PAGE_SIZE).max(1);
        Ok(Self {
            file,
            len,
            capacity_pages,
            pages: Vec::new(),
            tick: 0,
            hits: 0,
            misses: 0,
            evictions: 0,
        })
    }

    pub fn len(&self) -> u64 {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn page_size(&self) -> usize {
        PAGE_SIZE
    }

    pub fn capacity_pages(&self) -> usize {
        self.capacity_pages
    }

    pub fn hits(&self) -> u64 {
        self.hits
    }

    pub fn misses(&self) -> u64 {
        self.misses
    }

    pub fn evictions(&self) -> u64 {
        self.evictions
    }

    pub fn pages_resident(&self) -> usize {
        self.pages.len()
    }

    pub fn telemetry(&self) -> CacheStats {
        CacheStats {
            hits: self.hits,
            misses: self.misses,
            evictions: self.evictions,
            pages_resident: self.pages.len(),
            capacity_pages: self.capacity_pages,
            page_size: PAGE_SIZE,
        }
    }

    /// Read exactly `dst.len()` bytes at `offset`, crossing 64 KiB page
    /// boundaries as needed through the bounded LRU cache.
    pub fn read_exact_at(&mut self, offset: u64, dst: &mut [u8]) -> io::Result<()> {
        if dst.is_empty() {
            if offset > self.len {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "read offset past end of file",
                ));
            }
            return Ok(());
        }
        let end = offset.checked_add(dst.len() as u64).ok_or_else(|| {
            io::Error::new(io::ErrorKind::InvalidInput, "read offset overflow")
        })?;
        if end > self.len {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                format!("read [{offset}, {end}) past file length {}", self.len),
            ));
        }
        let mut done = 0usize;
        while done < dst.len() {
            let pos = offset + done as u64;
            let page_index = pos / PAGE_SIZE as u64;
            let in_page = (pos % PAGE_SIZE as u64) as usize;
            let page_len = self.load_page(page_index)?;
            let avail = page_len - in_page;
            let take = avail.min(dst.len() - done);
            let page = self
                .pages
                .iter()
                .find(|p| p.index == page_index)
                .expect("page resident after load");
            dst[done..done + take].copy_from_slice(&page.data[in_page..in_page + take]);
            done += take;
        }
        Ok(())
    }

    fn load_page(&mut self, page_index: u64) -> io::Result<usize> {
        self.tick = self.tick.wrapping_add(1);
        let tick = self.tick;
        if let Some(page) = self.pages.iter_mut().find(|p| p.index == page_index) {
            page.last_used = tick;
            self.hits += 1;
            return Ok(page.data.len());
        }
        self.misses += 1;
        let page_offset = page_index * PAGE_SIZE as u64;
        let remaining = self.len.saturating_sub(page_offset);
        let want = remaining.min(PAGE_SIZE as u64) as usize;
        let mut data = vec![0u8; want];
        #[cfg(unix)]
        {
            self.file.read_at(&mut data, page_offset)?;
        }
        #[cfg(not(unix))]
        {
            let _ = SeekFrom::Start(0);
            self.file.seek(SeekFrom::Start(page_offset))?;
            self.file.read_exact(&mut data)?;
        }
        if self.pages.len() >= self.capacity_pages {
            let (victim, _) = self
                .pages
                .iter()
                .enumerate()
                .min_by_key(|(_, p)| p.last_used)
                .expect("non-empty cache has a victim");
            self.pages.swap_remove(victim);
            self.evictions += 1;
        }
        let page_len = data.len();
        self.pages.push(Page {
            index: page_index,
            last_used: tick,
            data,
        });
        Ok(page_len)
    }
}
