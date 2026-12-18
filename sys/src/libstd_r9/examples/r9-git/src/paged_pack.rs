#![forbid(unsafe_code)]

use std::fs::File;
use std::io;
use std::path::Path;

/// Venti's 64 KiB super-block / page size.
pub const PAGE_SIZE: usize = 64 * 1024;
/// Default bounded LRU page cache: 16 MiB (256 pages).
pub const DEFAULT_CACHE_MIB: u64 = 16;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheStats {
    pub hits: u64,
    pub misses: u64,
    pub evictions: u64,
    pub pages_resident: usize,
    pub capacity_pages: usize,
    pub page_size: usize,
}

pub struct PagedFile {
    _file: File,
    _len: u64,
}

impl PagedFile {
    pub fn open(_path: impl AsRef<Path>) -> io::Result<Self> {
        todo!("PagedFile::open")
    }

    pub fn open_with_cache_mib(_path: impl AsRef<Path>, _cache_mib: u64) -> io::Result<Self> {
        todo!("PagedFile::open_with_cache_mib")
    }

    pub fn open_with_cache_bytes(_path: impl AsRef<Path>, _cache_bytes: usize) -> io::Result<Self> {
        todo!("PagedFile::open_with_cache_bytes")
    }

    pub fn read_exact_at(&mut self, _offset: u64, _dst: &mut [u8]) -> io::Result<()> {
        todo!("PagedFile::read_exact_at")
    }

    pub fn telemetry(&self) -> CacheStats {
        todo!("PagedFile::telemetry")
    }

    pub fn len(&self) -> u64 {
        self._len
    }

    pub fn is_empty(&self) -> bool {
        self._len == 0
    }
}
