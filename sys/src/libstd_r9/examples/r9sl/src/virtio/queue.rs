//! VirtIO split virtqueues over [`GuestMemory`].
//!
//! A [`VirtQueue`] is the modern MMIO layout: a descriptor table, an
//! available ring and a used ring, each named by a guest physical
//! address.  Descriptor chains are bounded by the queue size and a
//! visited set, so a cyclic or hostile chain is refused instead of
//! looping.

use crate::mem::GuestMemory;
use crate::virtio::VirtioError;

/// `VIRTQ_DESC_F_NEXT`.
pub const VIRTQ_DESC_F_NEXT: u16 = 1;
/// `VIRTQ_DESC_F_WRITE`.
pub const VIRTQ_DESC_F_WRITE: u16 = 2;
/// `VIRTQ_DESC_F_INDIRECT` (not negotiated by r9SL).
pub const VIRTQ_DESC_F_INDIRECT: u16 = 4;

/// The largest split queue r9SL models.
pub const QUEUE_MAX_SIZE: u16 = 256;
const DESC_SIZE: u64 = 16;
const AVAIL_HEADER: u64 = 4;
const USED_HEADER: u64 = 4;

/// One split-virtqueue descriptor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Descriptor {
    pub addr: u64,
    pub len: u32,
    pub flags: u16,
    pub next: u16,
}

impl Descriptor {
    pub fn is_writable(&self) -> bool {
        self.flags & VIRTQ_DESC_F_WRITE != 0
    }

    pub fn has_next(&self) -> bool {
        self.flags & VIRTQ_DESC_F_NEXT != 0
    }

    pub fn is_indirect(&self) -> bool {
        self.flags & VIRTQ_DESC_F_INDIRECT != 0
    }

    pub fn end(&self) -> u64 {
        self.addr.saturating_add(u64::from(self.len))
    }
}

/// A whole descriptor chain, head first.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Chain {
    pub head: u16,
    pub descriptors: Vec<Descriptor>,
}

impl Chain {
    pub fn readable_len(&self) -> u64 {
        self.descriptors.iter().filter(|d| !d.is_writable()).map(|d| u64::from(d.len)).sum()
    }

    pub fn writable_capacity(&self) -> u64 {
        self.descriptors.iter().filter(|d| d.is_writable()).map(|d| u64::from(d.len)).sum()
    }

    /// Copy every device-readable descriptor, refusing a chain over `max`.
    pub fn read_all(&self, mem: &dyn GuestMemory, max: usize) -> Result<Vec<u8>, VirtioError> {
        if self.readable_len() > max as u64 {
            return Err(VirtioError::TooLarge { len: self.readable_len(), max });
        }
        let mut out = Vec::with_capacity(self.readable_len() as usize);
        for descriptor in &self.descriptors {
            if descriptor.is_writable() {
                continue;
            }
            let len = descriptor.len as usize;
            let mut bytes = vec![0u8; len];
            mem.read_bytes(descriptor.addr, &mut bytes)?;
            out.extend_from_slice(&bytes);
        }
        Ok(out)
    }

    /// Scatter `data` into device-writable descriptors; answer how much fit.
    pub fn write_all(&self, mem: &mut dyn GuestMemory, data: &[u8]) -> Result<usize, VirtioError> {
        let mut done = 0;
        for descriptor in &self.descriptors {
            if done == data.len() {
                break;
            }
            if !descriptor.is_writable() {
                continue;
            }
            let room = (descriptor.len as usize).min(data.len() - done);
            if room > 0 {
                mem.write_bytes(descriptor.addr, &data[done..done + room])?;
                done += room;
            }
        }
        Ok(done)
    }

    pub fn writable_descriptors(&self) -> Vec<Descriptor> {
        self.descriptors.iter().copied().filter(Descriptor::is_writable).collect()
    }
}

/// Read one descriptor's bytes.
pub fn read_descriptor(
    mem: &dyn GuestMemory,
    descriptor: &Descriptor,
) -> Result<Vec<u8>, VirtioError> {
    let mut bytes = vec![0u8; descriptor.len as usize];
    mem.read_bytes(descriptor.addr, &mut bytes)?;
    Ok(bytes)
}

/// Write at most `data.len()` bytes into one descriptor.
pub fn write_descriptor(
    mem: &mut dyn GuestMemory,
    descriptor: &Descriptor,
    data: &[u8],
) -> Result<usize, VirtioError> {
    let room = (descriptor.len as usize).min(data.len());
    if room > 0 {
        mem.write_bytes(descriptor.addr, &data[..room])?;
    }
    Ok(room)
}

/// The queue state migration preserves: the ring geometry and both
/// indices.  The rings themselves live in guest RAM and move with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct QueueIndices {
    pub index: u16,
    pub size: u16,
    pub ready: bool,
    pub last_avail_idx: u16,
    pub used_idx: u16,
}

/// A modern split virtqueue.
#[derive(Clone, Debug)]
pub struct VirtQueue {
    max_size: u16,
    size: u16,
    ready: bool,
    desc: u64,
    driver: u64,
    device: u64,
    last_avail_idx: u16,
    used_idx: u16,
}

impl VirtQueue {
    pub fn new(max_size: u16) -> Self {
        let max_size = max_size.clamp(1, QUEUE_MAX_SIZE);
        Self {
            max_size,
            size: 0,
            ready: false,
            desc: 0,
            driver: 0,
            device: 0,
            last_avail_idx: 0,
            used_idx: 0,
        }
    }

    pub fn max_size(&self) -> u16 {
        self.max_size
    }

    pub fn size(&self) -> u16 {
        self.size
    }

    pub fn ready(&self) -> bool {
        self.ready
    }

    pub fn used_index(&self) -> u16 {
        self.used_idx
    }

    pub fn last_avail_index(&self) -> u16 {
        self.last_avail_idx
    }

    /// The indices a migration transfers for this queue.
    pub fn indices(&self, index: u16) -> QueueIndices {
        QueueIndices {
            index,
            size: self.size,
            ready: self.ready,
            last_avail_idx: self.last_avail_idx,
            used_idx: self.used_idx,
        }
    }

    /// Restore both ring indices onto a queue configured with the same
    /// geometry.  The rings already hold the migrated bytes.
    pub fn restore_indices(
        &mut self,
        last_avail_idx: u16,
        used_idx: u16,
    ) -> Result<(), VirtioError> {
        if !self.ready || self.size == 0 {
            return Err(VirtioError::MalformedQueue);
        }
        self.last_avail_idx = last_avail_idx;
        self.used_idx = used_idx;
        Ok(())
    }

    pub fn desc_addr(&self) -> u64 {
        self.desc
    }

    pub fn driver_addr(&self) -> u64 {
        self.driver
    }

    pub fn device_addr(&self) -> u64 {
        self.device
    }

    /// Set the queue size; a power of two no larger than the maximum.
    pub fn set_size(&mut self, size: u16) -> Result<(), VirtioError> {
        if size == 0 || size > self.max_size || !size.is_power_of_two() {
            return Err(VirtioError::MalformedQueue);
        }
        self.size = size;
        self.last_avail_idx = 0;
        self.used_idx = 0;
        Ok(())
    }

    pub fn set_desc_addr(&mut self, addr: u64) {
        self.desc = addr;
    }

    pub fn set_driver_addr(&mut self, addr: u64) {
        self.driver = addr;
    }

    pub fn set_device_addr(&mut self, addr: u64) {
        self.device = addr;
    }

    /// Mark the queue ready once its size and all three rings exist.
    pub fn set_ready(&mut self, ready: bool) -> Result<(), VirtioError> {
        if ready && (self.size == 0 || self.desc == 0 || self.driver == 0 || self.device == 0) {
            return Err(VirtioError::MalformedQueue);
        }
        if ready {
            self.last_avail_idx = 0;
            self.used_idx = 0;
        }
        self.ready = ready;
        Ok(())
    }

    pub fn reset(&mut self) {
        self.size = 0;
        self.ready = false;
        self.desc = 0;
        self.driver = 0;
        self.device = 0;
        self.last_avail_idx = 0;
        self.used_idx = 0;
    }

    /// Pop one available descriptor chain, or `None` when the guest has
    /// not published another.
    pub fn pop_avail(&mut self, mem: &dyn GuestMemory) -> Result<Option<Chain>, VirtioError> {
        if !self.ready {
            return Ok(None);
        }
        let avail_idx = mem.read_u16(self.driver + 2)?;
        if avail_idx == self.last_avail_idx {
            return Ok(None);
        }
        let pending = avail_idx.wrapping_sub(self.last_avail_idx);
        if pending > self.size {
            return Err(VirtioError::MalformedQueue);
        }
        let slot = self.last_avail_idx % self.size;
        let head = mem.read_u16(self.driver + AVAIL_HEADER + u64::from(slot) * 2)?;
        self.last_avail_idx = self.last_avail_idx.wrapping_add(1);
        self.read_chain(mem, head).map(Some)
    }

    fn read_chain(&self, mem: &dyn GuestMemory, head: u16) -> Result<Chain, VirtioError> {
        if head >= self.size {
            return Err(VirtioError::BadDescriptor);
        }
        let mut seen = [false; QUEUE_MAX_SIZE as usize];
        let mut descriptors = Vec::new();
        let mut index = head;
        loop {
            if index >= self.size || seen[index as usize] {
                return Err(VirtioError::BadDescriptor);
            }
            seen[index as usize] = true;
            let at = self.desc + u64::from(index) * DESC_SIZE;
            let addr = mem.read_u64(at)?;
            let len = mem.read_u32(at + 8)?;
            let flags = mem.read_u16(at + 12)?;
            let next = mem.read_u16(at + 14)?;
            let descriptor = Descriptor { addr, len, flags, next };
            if descriptor.is_indirect() {
                return Err(VirtioError::BadDescriptor);
            }
            descriptors.push(descriptor);
            if !descriptor.has_next() {
                break;
            }
            if descriptors.len() >= self.size as usize {
                return Err(VirtioError::BadDescriptor);
            }
            index = next;
        }
        Ok(Chain { head, descriptors })
    }

    /// Publish one used-ring entry and advance the used index.
    pub fn complete(
        &mut self,
        mem: &mut dyn GuestMemory,
        head: u16,
        len: u32,
    ) -> Result<(), VirtioError> {
        if !self.ready {
            return Err(VirtioError::MalformedQueue);
        }
        let slot = self.used_idx % self.size;
        let at = self.device + USED_HEADER + u64::from(slot) * 8;
        mem.write_u32(at, u32::from(head))?;
        mem.write_u32(at + 4, len)?;
        self.used_idx = self.used_idx.wrapping_add(1);
        mem.write_u16(self.device + 2, self.used_idx)?;
        Ok(())
    }
}
