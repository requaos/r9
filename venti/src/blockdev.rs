//! blockdev — the store's one device edge (D-13).
//!
//! Every byte the store reads or writes crosses this trait: `read_at`,
//! `write_at` and `flush` over `u64` byte offsets and a `u64` size.  The core
//! never reaches the host's file system; the guest later supplies a `#S`-backed device and
//! the host tests supply the two alloc-only devices below.
//!
//! `SparseDevice` reports an arbitrary `u64` size and materialises only the
//! 4 KiB pages that were written, so the 300 TiB geometry is host-testable
//! without 300 TiB of memory.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

/// A byte-addressed device: reads, writes and flushes over a fixed size.
pub trait BlockDevice {
    /// Read exactly `buf.len()` bytes at `offset`.
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError>;

    /// Write all of `buf` at `offset`.
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError>;

    /// Ask the device to make every completed write durable.
    fn flush(&mut self) -> Result<(), DevError>;

    /// The device's size in bytes.
    fn size(&self) -> u64;

    /// Ask the device to discard `len` bytes at `offset`; the region need not
    /// read as zeros afterwards (NVMe Dataset Management / TRIM).  A device
    /// without DISCARD answers [`DevError::Unsupported`], which a sweep
    /// reports rather than treating as a failure (13-06).
    fn trim(&mut self, _offset: u64, _len: u64) -> Result<(), DevError> {
        Err(DevError::Unsupported)
    }

    /// Whether [`BlockDevice::trim`] can discard; `false` by default.
    fn supports_trim(&self) -> bool {
        false
    }
}

/// What a device can refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DevError {
    /// The request reaches outside the device.
    OutOfRange,
    /// The device failed the request.
    Io,
    /// The device does not support the request.
    Unsupported,
}

/// Check that `offset .. offset + len` lies inside `size`.
fn check_range(size: u64, offset: u64, len: usize) -> Result<(), DevError> {
    let end = offset.checked_add(len as u64).ok_or(DevError::OutOfRange)?;
    if end > size { Err(DevError::OutOfRange) } else { Ok(()) }
}

/// A flat in-memory device: every byte in one `Vec`.
pub struct MemDevice {
    data: Vec<u8>,
}

impl MemDevice {
    /// A zeroed device of `size` bytes.
    pub fn new(size: usize) -> MemDevice {
        MemDevice { data: alloc::vec![0u8; size] }
    }

    /// A device holding a copy of `bytes`.
    pub fn from_bytes(bytes: &[u8]) -> MemDevice {
        MemDevice { data: bytes.to_vec() }
    }

    /// The device's bytes, for a test's inspection.
    pub fn bytes(&self) -> &[u8] {
        &self.data
    }

    /// The device's bytes, for a test's corruption.
    pub fn bytes_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }
}

impl BlockDevice for MemDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        check_range(self.size(), offset, buf.len())?;
        let start = offset as usize;
        buf.copy_from_slice(&self.data[start..start + buf.len()]);
        Ok(())
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        check_range(self.size(), offset, buf.len())?;
        let start = offset as usize;
        self.data[start..start + buf.len()].copy_from_slice(buf);
        Ok(())
    }

    fn flush(&mut self) -> Result<(), DevError> {
        Ok(())
    }

    fn size(&self) -> u64 {
        self.data.len() as u64
    }
}

/// The page a [`SparseDevice`] materialises.
pub const SPARSE_PAGE: usize = 4096;

/// A device of an arbitrary reported size whose pages exist only once written.
/// A read of a page never written returns zeros.
pub struct SparseDevice {
    size: u64,
    pages: BTreeMap<u64, Box<[u8; SPARSE_PAGE]>>,
}

impl SparseDevice {
    /// A device reporting `size` bytes, with no page materialised.
    pub fn new(size: u64) -> SparseDevice {
        SparseDevice { size, pages: BTreeMap::new() }
    }

    /// How many 4 KiB pages have been written.
    pub fn pages_written(&self) -> usize {
        self.pages.len()
    }
}

impl BlockDevice for SparseDevice {
    fn read_at(&self, offset: u64, buf: &mut [u8]) -> Result<(), DevError> {
        check_range(self.size, offset, buf.len())?;
        let mut done = 0;
        while done < buf.len() {
            let pos = offset + done as u64;
            let page = pos / SPARSE_PAGE as u64;
            let within = (pos % SPARSE_PAGE as u64) as usize;
            let take = (SPARSE_PAGE - within).min(buf.len() - done);
            match self.pages.get(&page) {
                Some(bytes) => {
                    buf[done..done + take].copy_from_slice(&bytes[within..within + take])
                }
                None => buf[done..done + take].fill(0),
            }
            done += take;
        }
        Ok(())
    }

    fn write_at(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        check_range(self.size, offset, buf.len())?;
        let mut done = 0;
        while done < buf.len() {
            let pos = offset + done as u64;
            let page = pos / SPARSE_PAGE as u64;
            let within = (pos % SPARSE_PAGE as u64) as usize;
            let take = (SPARSE_PAGE - within).min(buf.len() - done);
            let bytes = self.pages.entry(page).or_insert_with(|| Box::new([0u8; SPARSE_PAGE]));
            bytes[within..within + take].copy_from_slice(&buf[done..done + take]);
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
