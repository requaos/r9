//! Byte-addressed storage for Venti.
//!
//! [`BlockDevice`] uses `u64` byte offsets and sizes independently of the
//! host's address space and filesystem.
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
    /// reports rather than treating as a failure.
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

/// The durability guarantee a device can actually make for a completed write.
///
/// [`DurabilityCapability::WriteThrough`] and [`DurabilityCapability::FlushFua`]
/// are the only capabilities that may back a durable-open path.  A volatile
/// memory fixture and a backend that cannot complete a barrier are refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DurabilityCapability {
    /// Data exists only in volatile storage; no durable claim is possible.
    Volatile,
    /// Completed writes are already on the medium (for example negotiated
    /// write-through cache).
    WriteThrough,
    /// Explicit flush or write-then-flush/FUA provides the barrier.
    FlushFua,
    /// The device cannot provide a durability barrier.
    Unsupported,
}

/// The explicit durability extension over [`BlockDevice`].
///
/// `flush` makes every earlier completed write durable.  The default
/// `write_fua` is strictly one [`BlockDevice::write_at`] followed by a
/// [`DurableBlockDevice::flush`]; it has no fallback to a weaker barrier.
pub trait DurableBlockDevice: BlockDevice {
    /// The strongest durability guarantee this device can offer.
    fn capability(&self) -> DurabilityCapability;

    /// Complete a durability barrier for every earlier completed write.
    fn flush(&mut self) -> Result<(), DevError>;

    /// Write `buf` at `offset` with an FUA-style barrier.
    fn write_fua(&mut self, offset: u64, buf: &[u8]) -> Result<(), DevError> {
        BlockDevice::write_at(self, offset, buf)?;
        DurableBlockDevice::flush(self)
    }
}

/// Refuse a device whose durability capability is not a real barrier.
///
/// Production durable-open paths call this and reject [`DevError::Unsupported`]
/// rather than accepting a volatile test fixture or an unknown backend.
pub fn require_durable<D: DurableBlockDevice + ?Sized>(
    dev: &D,
) -> Result<DurabilityCapability, DevError> {
    match dev.capability() {
        capability @ (DurabilityCapability::WriteThrough | DurabilityCapability::FlushFua) => {
            Ok(capability)
        }
        DurabilityCapability::Volatile | DurabilityCapability::Unsupported => {
            Err(DevError::Unsupported)
        }
    }
}

/// Check that `offset .. offset + len` lies inside `size`.
fn check_range(size: u64, offset: u64, len: usize) -> Result<(), DevError> {
    let end = offset.checked_add(len as u64).ok_or(DevError::OutOfRange)?;
    if end > size { Err(DevError::OutOfRange) } else { Ok(()) }
}

/// A flat in-memory device: every byte in one `Vec`.
///
/// This is an explicitly volatile test/crash-model fixture, not a production
/// durable backend.  [`BlockDevice::flush`] stays a no-op for existing
/// fixtures, while [`DurableBlockDevice::flush`] refuses with
/// [`DevError::Unsupported`].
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

impl DurableBlockDevice for MemDevice {
    fn capability(&self) -> DurabilityCapability {
        DurabilityCapability::Volatile
    }

    fn flush(&mut self) -> Result<(), DevError> {
        Err(DevError::Unsupported)
    }
}

/// The page a [`SparseDevice`] materialises.
pub const SPARSE_PAGE: usize = 4096;

/// A device of an arbitrary reported size whose pages exist only once written.
/// A read of a page never written returns zeros.
///
/// Like [`MemDevice`], this is an explicitly volatile test/crash-model fixture:
/// [`BlockDevice::flush`] remains a no-op for existing fixtures and
/// [`DurableBlockDevice::flush`] refuses with [`DevError::Unsupported`].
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

impl DurableBlockDevice for SparseDevice {
    fn capability(&self) -> DurabilityCapability {
        DurabilityCapability::Volatile
    }

    fn flush(&mut self) -> Result<(), DevError> {
        Err(DevError::Unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    enum Event {
        Write(u64, usize),
        Flush,
    }

    struct TestDevice {
        capability: DurabilityCapability,
        data: Vec<u8>,
        events: Vec<Event>,
        flush_result: Result<(), DevError>,
    }

    impl TestDevice {
        fn new(capability: DurabilityCapability, flush_result: Result<(), DevError>) -> TestDevice {
            TestDevice { capability, data: alloc::vec![0u8; 64], events: Vec::new(), flush_result }
        }
    }

    impl BlockDevice for TestDevice {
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
            self.events.push(Event::Write(offset, buf.len()));
            Ok(())
        }

        fn flush(&mut self) -> Result<(), DevError> {
            self.flush_result
        }

        fn size(&self) -> u64 {
            self.data.len() as u64
        }
    }

    impl DurableBlockDevice for TestDevice {
        fn capability(&self) -> DurabilityCapability {
            self.capability
        }

        fn flush(&mut self) -> Result<(), DevError> {
            self.events.push(Event::Flush);
            self.flush_result
        }
    }

    #[test]
    fn memory_devices_are_volatile_and_durable_flush_refuses() {
        let mut mem = MemDevice::new(16);
        assert_eq!(mem.capability(), DurabilityCapability::Volatile);
        assert_eq!(BlockDevice::flush(&mut mem), Ok(()));
        assert_eq!(DurableBlockDevice::flush(&mut mem), Err(DevError::Unsupported));
        assert_eq!(require_durable(&mem), Err(DevError::Unsupported));

        let mut sparse = SparseDevice::new(16);
        assert_eq!(sparse.capability(), DurabilityCapability::Volatile);
        assert_eq!(BlockDevice::flush(&mut sparse), Ok(()));
        assert_eq!(DurableBlockDevice::flush(&mut sparse), Err(DevError::Unsupported));
        assert_eq!(require_durable(&sparse), Err(DevError::Unsupported));
    }

    #[test]
    fn volatile_write_fua_writes_then_returns_unsupported_without_fallback() {
        let mut mem = MemDevice::new(8);
        assert_eq!(DurableBlockDevice::write_fua(&mut mem, 2, b"abc"), Err(DevError::Unsupported));
        assert_eq!(&mem.bytes()[2..5], b"abc");

        let mut sparse = SparseDevice::new(8192);
        assert_eq!(
            DurableBlockDevice::write_fua(&mut sparse, 4094, b"xyz"),
            Err(DevError::Unsupported)
        );
        let mut read = [0u8; 3];
        sparse.read_at(4094, &mut read).unwrap();
        assert_eq!(&read, b"xyz");
    }

    #[test]
    fn require_durable_accepts_only_real_barriers() {
        let write_through =
            TestDevice::new(DurabilityCapability::WriteThrough, Ok(()));
        assert_eq!(require_durable(&write_through), Ok(DurabilityCapability::WriteThrough));

        let flush_fua = TestDevice::new(DurabilityCapability::FlushFua, Ok(()));
        assert_eq!(require_durable(&flush_fua), Ok(DurabilityCapability::FlushFua));

        let volatile = TestDevice::new(DurabilityCapability::Volatile, Ok(()));
        assert_eq!(require_durable(&volatile), Err(DevError::Unsupported));

        let unsupported = TestDevice::new(DurabilityCapability::Unsupported, Ok(()));
        assert_eq!(require_durable(&unsupported), Err(DevError::Unsupported));
    }

    #[test]
    fn write_fua_orders_write_then_flush_for_real_barriers() {
        for capability in [DurabilityCapability::WriteThrough, DurabilityCapability::FlushFua] {
            let mut dev = TestDevice::new(capability, Ok(()));
            dev.write_fua(4, b"durable").unwrap();
            assert_eq!(
                dev.events,
                alloc::vec![Event::Write(4, 7), Event::Flush],
                "write_fua must write before the barrier for {capability:?}"
            );
            assert_eq!(&dev.data[4..11], b"durable");
        }
    }

    #[test]
    fn write_fua_propagates_flush_errors_after_writing() {
        let mut io = TestDevice::new(DurabilityCapability::FlushFua, Err(DevError::Io));
        assert_eq!(DurableBlockDevice::write_fua(&mut io, 4, b"data"), Err(DevError::Io));
        assert_eq!(io.events, alloc::vec![Event::Write(4, 4), Event::Flush]);
        assert_eq!(&io.data[4..8], b"data");

        let mut unsupported =
            TestDevice::new(DurabilityCapability::WriteThrough, Err(DevError::Unsupported));
        assert_eq!(
            DurableBlockDevice::write_fua(&mut unsupported, 0, b"x"),
            Err(DevError::Unsupported)
        );
        assert_eq!(unsupported.events, alloc::vec![Event::Write(0, 1), Event::Flush]);
    }
}
