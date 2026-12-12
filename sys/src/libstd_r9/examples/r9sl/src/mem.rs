//! Guest physical memory: a safe, bounds-checked byte view for loaders,
//! virtqueues and device models.
//!
//! [`GuestMemory`] is the whole contract.  [`VecMemory`] backs host tests;
//! [`MemFile`] services a live `#V` guest through the `mem` node of
//! `/dev/vm/<id>/`, and [`MemoryMap`] validates a GPA against the slots
//! the VMM wrote with `memmap`.  A five-argument `segattach` mapping is
//! presented as another `GuestMemory` implementation at the Plan 9
//! syscall boundary; no caller here ever needs a raw pointer.

use std::cell::RefCell;
use std::fmt;
use std::io;

/// A mapping slot's default size: the four gigabytes `#V` gives slot 0.
pub const MEM_SLOT_DEFAULT_SIZE: u64 = 1 << 32;
/// The slot may be read.
pub const MEM_FLAG_READ: u32 = 1;
/// The slot may be written.
pub const MEM_FLAG_WRITE: u32 = 2;
/// The slot may execute.
pub const MEM_FLAG_EXEC: u32 = 4;
/// The flags a normal guest RAM slot carries.
pub const MEM_FLAG_RWX: u32 = MEM_FLAG_READ | MEM_FLAG_WRITE | MEM_FLAG_EXEC;

/// Every refusal guest memory reports.  None of them is a panic.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemError {
    /// The access is outside the memory, or its end calculation overflowed.
    OutOfBounds { gpa: u64, len: u64 },
    /// A slot descriptor is empty.
    EmptySlot,
    /// This slot overlaps one already mapped.
    OverlappingSlot { gpa: u64, len: u64 },
    /// The guest file returned fewer bytes than asked.
    ShortRead { gpa: u64, got: usize, want: usize },
    /// The guest file returned fewer bytes written than asked.
    ShortWrite { gpa: u64, got: usize, want: usize },
    /// The host memory file failed.
    Io(io::ErrorKind),
}

impl fmt::Display for MemError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            MemError::OutOfBounds { gpa, len } => {
                write!(f, "guest memory out of bounds: {gpa:#x}+{len:#x}")
            }
            MemError::EmptySlot => f.write_str("empty guest memory slot"),
            MemError::OverlappingSlot { gpa, len } => {
                write!(f, "guest memory slot overlaps at {gpa:#x}+{len:#x}")
            }
            MemError::ShortRead { gpa, got, want } => {
                write!(f, "guest memory short read at {gpa:#x}: {got}/{want} bytes")
            }
            MemError::ShortWrite { gpa, got, want } => {
                write!(f, "guest memory short write at {gpa:#x}: {got}/{want} bytes")
            }
            MemError::Io(kind) => write!(f, "guest memory I/O error: {kind}"),
        }
    }
}

impl std::error::Error for MemError {}

fn range(gpa: u64, len: usize, size: u64) -> Result<u64, MemError> {
    let len64 = u64::try_from(len).map_err(|_| MemError::OutOfBounds { gpa, len: u64::MAX })?;
    let end = gpa.checked_add(len64).ok_or(MemError::OutOfBounds { gpa, len: len64 })?;
    if end > size {
        return Err(MemError::OutOfBounds { gpa, len: len64 });
    }
    Ok(end)
}

/// A safe guest physical address space.
pub trait GuestMemory {
    /// The number of addressable guest bytes.
    fn size(&self) -> u64;

    /// Copy `out.len()` bytes from `gpa`, or refuse the whole access.
    fn read_bytes(&self, gpa: u64, out: &mut [u8]) -> Result<(), MemError>;

    /// Copy `data` to `gpa`, or refuse the whole access.
    fn write_bytes(&mut self, gpa: u64, data: &[u8]) -> Result<(), MemError>;

    fn read_u8(&self, gpa: u64) -> Result<u8, MemError> {
        let mut b = [0u8; 1];
        self.read_bytes(gpa, &mut b)?;
        Ok(b[0])
    }

    fn read_u16(&self, gpa: u64) -> Result<u16, MemError> {
        let mut b = [0u8; 2];
        self.read_bytes(gpa, &mut b)?;
        Ok(u16::from_le_bytes(b))
    }

    fn read_u32(&self, gpa: u64) -> Result<u32, MemError> {
        let mut b = [0u8; 4];
        self.read_bytes(gpa, &mut b)?;
        Ok(u32::from_le_bytes(b))
    }

    fn read_u64(&self, gpa: u64) -> Result<u64, MemError> {
        let mut b = [0u8; 8];
        self.read_bytes(gpa, &mut b)?;
        Ok(u64::from_le_bytes(b))
    }

    fn read_array<const N: usize>(&self, gpa: u64) -> Result<[u8; N], MemError>
    where
        Self: Sized,
    {
        let mut b = [0u8; N];
        self.read_bytes(gpa, &mut b)?;
        Ok(b)
    }

    fn write_u8(&mut self, gpa: u64, value: u8) -> Result<(), MemError> {
        self.write_bytes(gpa, &[value])
    }

    fn write_u16(&mut self, gpa: u64, value: u16) -> Result<(), MemError> {
        self.write_bytes(gpa, &value.to_le_bytes())
    }

    fn write_u32(&mut self, gpa: u64, value: u32) -> Result<(), MemError> {
        self.write_bytes(gpa, &value.to_le_bytes())
    }

    fn write_u64(&mut self, gpa: u64, value: u64) -> Result<(), MemError> {
        self.write_bytes(gpa, &value.to_le_bytes())
    }
}

impl<M: GuestMemory + ?Sized> GuestMemory for &mut M {
    fn size(&self) -> u64 {
        (**self).size()
    }

    fn read_bytes(&self, gpa: u64, out: &mut [u8]) -> Result<(), MemError> {
        (**self).read_bytes(gpa, out)
    }

    fn write_bytes(&mut self, gpa: u64, data: &[u8]) -> Result<(), MemError> {
        (**self).write_bytes(gpa, data)
    }
}

/// An in-memory guest address space for host tests.
#[derive(Clone)]
pub struct VecMemory {
    bytes: Vec<u8>,
}

impl VecMemory {
    /// A zero-filled memory of `size` bytes.
    pub fn new(size: u64) -> Result<Self, MemError> {
        let len = usize::try_from(size).map_err(|_| MemError::OutOfBounds { gpa: 0, len: size })?;
        Ok(Self { bytes: vec![0u8; len] })
    }

    /// A memory whose bytes are the given vector.
    pub fn from_bytes(bytes: Vec<u8>) -> Self {
        Self { bytes }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.bytes
    }
}

impl fmt::Debug for VecMemory {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("VecMemory").field("size", &self.bytes.len()).finish()
    }
}

impl GuestMemory for VecMemory {
    fn size(&self) -> u64 {
        self.bytes.len() as u64
    }

    fn read_bytes(&self, gpa: u64, out: &mut [u8]) -> Result<(), MemError> {
        range(gpa, out.len(), self.size())?;
        let start = gpa as usize;
        out.copy_from_slice(&self.bytes[start..start + out.len()]);
        Ok(())
    }

    fn write_bytes(&mut self, gpa: u64, data: &[u8]) -> Result<(), MemError> {
        range(gpa, data.len(), self.size())?;
        let start = gpa as usize;
        self.bytes[start..start + data.len()].copy_from_slice(data);
        Ok(())
    }
}

/// The file operations a live `#V` memory node provides.
pub trait MemFileOps {
    fn read_at(&mut self, offset: u64, buf: &mut [u8]) -> io::Result<usize>;
    fn write_at(&mut self, offset: u64, buf: &[u8]) -> io::Result<usize>;
}

/// A guest address space over `/dev/vm/<id>/mem`.
///
/// The file is opened read/write and seeked per access, so the same node
/// scales from a host-test `Vec<u8>` to the kernel's shared segment.  The
/// five-argument `segattach` form can implement [`GuestMemory`] in the
/// Plan 9 syscall shim with the same bounds contract.
pub struct MemFile<O: MemFileOps> {
    ops: RefCell<O>,
    size: u64,
}

impl<O: MemFileOps> MemFile<O> {
    pub fn new(ops: O, size: u64) -> Self {
        Self { ops: RefCell::new(ops), size }
    }

    pub fn into_inner(self) -> O {
        self.ops.into_inner()
    }
}

impl<O: MemFileOps> GuestMemory for MemFile<O> {
    fn size(&self) -> u64 {
        self.size
    }

    fn read_bytes(&self, gpa: u64, out: &mut [u8]) -> Result<(), MemError> {
        range(gpa, out.len(), self.size)?;
        if out.is_empty() {
            return Ok(());
        }
        let got = self.ops.borrow_mut().read_at(gpa, out).map_err(|e| MemError::Io(e.kind()))?;
        if got != out.len() {
            return Err(MemError::ShortRead { gpa, got, want: out.len() });
        }
        Ok(())
    }

    fn write_bytes(&mut self, gpa: u64, data: &[u8]) -> Result<(), MemError> {
        range(gpa, data.len(), self.size)?;
        if data.is_empty() {
            return Ok(());
        }
        let got = self.ops.borrow_mut().write_at(gpa, data).map_err(|e| MemError::Io(e.kind()))?;
        if got != data.len() {
            return Err(MemError::ShortWrite { gpa, got, want: data.len() });
        }
        Ok(())
    }
}

/// One `memmap` slot: a GPA base, a size and the access flags.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MemSlot {
    pub slot: u32,
    pub gpa: u64,
    pub size: u64,
    pub flags: u32,
}

impl MemSlot {
    pub fn end(&self) -> u64 {
        self.gpa.saturating_add(self.size)
    }

    pub fn contains(&self, gpa: u64) -> bool {
        gpa >= self.gpa && gpa < self.end()
    }

    fn overlaps(&self, gpa: u64, size: u64) -> bool {
        gpa < self.end() && self.gpa < gpa.saturating_add(size)
    }
}

/// The guest's `memmap` table, and the GPA-to-slot check every access
/// path can share.
#[derive(Clone, Debug, Default)]
pub struct MemoryMap {
    slots: Vec<MemSlot>,
}

impl MemoryMap {
    pub fn new() -> Self {
        Self::default()
    }

    /// Register a non-empty, non-overlapping slot.
    pub fn add(&mut self, slot: u32, gpa: u64, size: u64, flags: u32) -> Result<(), MemError> {
        if size == 0 {
            return Err(MemError::EmptySlot);
        }
        if gpa.checked_add(size).is_none() {
            return Err(MemError::OutOfBounds { gpa, len: size });
        }
        if self.slots.iter().any(|s| s.overlaps(gpa, size)) {
            return Err(MemError::OverlappingSlot { gpa, len: size });
        }
        self.slots.push(MemSlot { slot, gpa, size, flags });
        Ok(())
    }

    pub fn slots(&self) -> &[MemSlot] {
        &self.slots
    }

    pub fn slot_for(&self, gpa: u64) -> Option<&MemSlot> {
        self.slots.iter().find(|s| s.contains(gpa))
    }

    /// Validate a whole access against one slot.  A zero-length access is
    /// allowed at either end of a slot.
    pub fn validate(&self, gpa: u64, len: u64) -> Result<&MemSlot, MemError> {
        let end = gpa.checked_add(len).ok_or(MemError::OutOfBounds { gpa, len })?;
        for slot in &self.slots {
            let in_slot = if len == 0 {
                gpa >= slot.gpa && gpa <= slot.end()
            } else {
                gpa >= slot.gpa && end <= slot.end()
            };
            if in_slot {
                return Ok(slot);
            }
        }
        Err(MemError::OutOfBounds { gpa, len })
    }
}
