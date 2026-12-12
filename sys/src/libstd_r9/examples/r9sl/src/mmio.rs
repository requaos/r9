//! The VirtIO-MMIO v2 transport and its address-space dispatcher.
//!
//! A [`VirtioMmio`] owns one device model, its register bank and its
//! split queues.  [`MmioBus`] maps a guest physical base to each
//! transport, validates access size and alignment, and collects the
//! level-triggered interrupt lines back to the VMM.

use std::fmt;

use crate::mem::GuestMemory;
use crate::virtio::queue::{QUEUE_MAX_SIZE, VirtQueue};
use crate::virtio::{HostInput, QueueIndices, VirtioDevice, VirtioError};

pub const VIRTIO_MMIO_MAGIC: u32 = 0x7472_6976;
pub const VIRTIO_MMIO_VERSION: u32 = 2;
pub const VIRTIO_MMIO_VENDOR_ID: u32 = 0x7239_736c;
pub const VIRTIO_MMIO_SIZE: u64 = 0x200;
pub const VIRTIO_MMIO_CONFIG: u64 = 0x100;

pub const MAGIC_VALUE: u64 = 0x000;
pub const VERSION: u64 = 0x004;
pub const DEVICE_ID: u64 = 0x008;
pub const VENDOR_ID: u64 = 0x00c;
pub const DEVICE_FEATURES: u64 = 0x010;
pub const DEVICE_FEATURES_SEL: u64 = 0x014;
pub const DRIVER_FEATURES: u64 = 0x018;
pub const DRIVER_FEATURES_SEL: u64 = 0x01c;
pub const QUEUE_SEL: u64 = 0x020;
pub const QUEUE_NUM_MAX: u64 = 0x024;
pub const QUEUE_NUM: u64 = 0x028;
pub const QUEUE_ALIGN: u64 = 0x02c;
pub const QUEUE_PFN: u64 = 0x030;
pub const QUEUE_READY: u64 = 0x034;
pub const QUEUE_NOTIFY: u64 = 0x038;
pub const INTERRUPT_STATUS: u64 = 0x03c;
pub const INTERRUPT_ACK: u64 = 0x040;
pub const STATUS: u64 = 0x044;
pub const QUEUE_DESC_LOW: u64 = 0x048;
pub const QUEUE_DESC_HIGH: u64 = 0x04c;
pub const QUEUE_DRIVER_LOW: u64 = 0x050;
pub const QUEUE_DRIVER_HIGH: u64 = 0x054;
pub const QUEUE_DEVICE_LOW: u64 = 0x058;
pub const QUEUE_DEVICE_HIGH: u64 = 0x05c;
pub const CONFIG_GENERATION: u64 = 0x0fc;

pub const STATUS_ACKNOWLEDGE: u8 = 1;
pub const STATUS_DRIVER: u8 = 2;
pub const STATUS_DRIVER_OK: u8 = 4;
pub const STATUS_FEATURES_OK: u8 = 8;
pub const STATUS_NEEDS_RESET: u8 = 64;
pub const STATUS_FAILED: u8 = 128;
pub const INTERRUPT_USED_RING: u8 = 1;
pub const INTERRUPT_CONFIG_CHANGE: u8 = 2;

fn check_size(size: u8) -> Result<u64, VirtioError> {
    match size {
        1 | 2 | 4 | 8 => Ok(u64::from(size)),
        _ => Err(VirtioError::BadAccess { gpa: 0, size }),
    }
}

/// A VirtIO device model plus its MMIO register bank and queues.
pub struct VirtioMmio<D: VirtioDevice> {
    device: D,
    irq: u32,
    queues: Vec<VirtQueue>,
    device_features_sel: u32,
    driver_features: u64,
    driver_features_sel: u32,
    queue_sel: u16,
    status: u8,
    interrupt_status: u8,
    irq_asserted: bool,
}

impl<D: VirtioDevice> VirtioMmio<D> {
    pub fn new(device: D, irq: u32) -> Self {
        let count = device.num_queues().max(1);
        let queues = (0..count)
            .map(|i| VirtQueue::new(device.queue_max(i).clamp(1, QUEUE_MAX_SIZE)))
            .collect();
        Self {
            device,
            irq,
            queues,
            device_features_sel: 0,
            driver_features: 0,
            driver_features_sel: 0,
            queue_sel: 0,
            status: 0,
            interrupt_status: 0,
            irq_asserted: false,
        }
    }

    pub fn device(&self) -> &D {
        &self.device
    }

    pub fn device_mut(&mut self) -> &mut D {
        &mut self.device
    }

    pub fn status(&self) -> u8 {
        self.status
    }

    pub fn interrupt_status(&self) -> u8 {
        self.interrupt_status
    }

    pub fn driver_features(&self) -> u64 {
        self.driver_features
    }

    pub fn queue(&self, index: usize) -> Option<&VirtQueue> {
        self.queues.get(index)
    }

    /// Every queue's migration-preserved indices.
    pub fn queue_indices(&self) -> Vec<QueueIndices> {
        self.queues.iter().enumerate().map(|(index, queue)| queue.indices(index as u16)).collect()
    }

    /// Restore indices onto queues whose geometry matches the snapshot.
    pub fn restore_queue_indices(&mut self, states: &[QueueIndices]) -> Result<(), VirtioError> {
        for state in states {
            let queue =
                self.queues.get_mut(usize::from(state.index)).ok_or(VirtioError::MalformedQueue)?;
            if queue.size() != state.size || queue.ready() != state.ready {
                return Err(VirtioError::MalformedQueue);
            }
            if state.ready {
                queue.restore_indices(state.last_avail_idx, state.used_idx)?;
            }
        }
        Ok(())
    }

    fn selected_queue(&self) -> Result<usize, VirtioError> {
        let index = usize::from(self.queue_sel);
        if index >= self.queues.len() {
            return Err(VirtioError::MalformedQueue);
        }
        Ok(index)
    }

    fn set_status(&mut self, value: u8) {
        if value == 0 {
            for queue in &mut self.queues {
                queue.reset();
            }
            self.status = 0;
            self.driver_features = 0;
            self.device_features_sel = 0;
            self.driver_features_sel = 0;
            self.queue_sel = 0;
            self.interrupt_status = 0;
            self.irq_asserted = false;
            self.device.reset();
            return;
        }
        let known = STATUS_ACKNOWLEDGE
            | STATUS_DRIVER
            | STATUS_DRIVER_OK
            | STATUS_FEATURES_OK
            | STATUS_NEEDS_RESET
            | STATUS_FAILED;
        let mut next = value & known;
        let invalid = value & !known != 0
            || next & STATUS_ACKNOWLEDGE == 0
            || (next & STATUS_FEATURES_OK != 0 && next & STATUS_DRIVER == 0)
            || (next & STATUS_DRIVER_OK != 0 && next & STATUS_FEATURES_OK == 0);
        if invalid {
            next |= STATUS_FAILED;
        }
        if next & STATUS_FEATURES_OK != 0 && self.driver_features & !self.device.features() != 0 {
            next |= STATUS_FAILED;
        }
        self.status = next;
    }

    fn kick(&mut self, index: usize, mem: &mut dyn GuestMemory) -> Result<(), VirtioError> {
        if index >= self.queues.len() {
            return Err(VirtioError::MalformedQueue);
        }
        if !self.queues[index].ready() {
            return Err(VirtioError::MalformedQueue);
        }
        let used_before = self.queues[index].used_index();
        self.device.handle_queue(index as u16, &mut self.queues[index], mem)?;
        if self.queues[index].used_index() != used_before {
            self.interrupt_status |= INTERRUPT_USED_RING;
        }
        Ok(())
    }

    fn kick_rx(&mut self, mem: &mut dyn GuestMemory) -> Result<(), VirtioError> {
        let Some(queue) = self.device.rx_queue() else {
            return Ok(());
        };
        let index = usize::from(queue);
        if self.status & STATUS_DRIVER_OK != 0
            && self.queues.get(index).is_some_and(VirtQueue::ready)
        {
            self.kick(index, mem)?;
        }
        Ok(())
    }

    fn read_register(&self, offset: u64) -> u32 {
        match offset {
            MAGIC_VALUE => VIRTIO_MMIO_MAGIC,
            VERSION => VIRTIO_MMIO_VERSION,
            DEVICE_ID => self.device.device_id(),
            VENDOR_ID => VIRTIO_MMIO_VENDOR_ID,
            DEVICE_FEATURES => match self.device_features_sel {
                0 => self.device.features() as u32,
                1 => (self.device.features() >> 32) as u32,
                _ => 0,
            },
            DRIVER_FEATURES => match self.driver_features_sel {
                0 => self.driver_features as u32,
                1 => (self.driver_features >> 32) as u32,
                _ => 0,
            },
            QUEUE_SEL => u32::from(self.queue_sel),
            QUEUE_NUM_MAX => {
                self.queues.get(usize::from(self.queue_sel)).map_or(0, |q| u32::from(q.max_size()))
            }
            QUEUE_NUM => {
                self.queues.get(usize::from(self.queue_sel)).map_or(0, |q| u32::from(q.size()))
            }
            QUEUE_ALIGN | QUEUE_PFN => 0,
            QUEUE_READY => {
                self.queues.get(usize::from(self.queue_sel)).map_or(0, |q| u32::from(q.ready()))
            }
            INTERRUPT_STATUS => u32::from(self.interrupt_status),
            STATUS => u32::from(self.status),
            CONFIG_GENERATION => 0,
            _ => 0,
        }
    }

    fn write_register(
        &mut self,
        offset: u64,
        value: u32,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError> {
        match offset {
            DEVICE_FEATURES_SEL => {
                if value > 1 {
                    return Err(VirtioError::BadAccess { gpa: offset, size: 4 });
                }
                self.device_features_sel = value;
            }
            DRIVER_FEATURES_SEL => {
                if value > 1 {
                    return Err(VirtioError::BadAccess { gpa: offset, size: 4 });
                }
                self.driver_features_sel = value;
            }
            DRIVER_FEATURES => {
                let shift = self.driver_features_sel * 32;
                let word = u64::from(value) << shift;
                self.driver_features = (self.driver_features & !(0xffff_ffffu64 << shift)) | word;
            }
            QUEUE_SEL => {
                let index = usize::try_from(value).map_err(|_| VirtioError::MalformedQueue)?;
                if index >= self.queues.len() {
                    return Err(VirtioError::MalformedQueue);
                }
                self.queue_sel = value as u16;
            }
            QUEUE_NUM => {
                let index = self.selected_queue()?;
                self.queues[index]
                    .set_size(u16::try_from(value).map_err(|_| VirtioError::MalformedQueue)?)?;
            }
            QUEUE_ALIGN => {
                if value != 0 {
                    return Err(VirtioError::BadAccess { gpa: offset, size: 4 });
                }
            }
            QUEUE_PFN => {
                if value != 0 {
                    return Err(VirtioError::BadAccess { gpa: offset, size: 4 });
                }
            }
            QUEUE_READY => {
                let index = self.selected_queue()?;
                if value != 0 {
                    let q = &self.queues[index];
                    if !q.desc_addr().is_multiple_of(16)
                        || !q.driver_addr().is_multiple_of(2)
                        || !q.device_addr().is_multiple_of(4)
                    {
                        return Err(VirtioError::BadAccess { gpa: offset, size: 4 });
                    }
                    self.queues[index].set_ready(true)?;
                } else {
                    self.queues[index].reset();
                }
            }
            QUEUE_NOTIFY => {
                if self.status & STATUS_DRIVER_OK == 0 {
                    return Err(VirtioError::MalformedQueue);
                }
                let index = usize::try_from(value).map_err(|_| VirtioError::MalformedQueue)?;
                self.kick(index, mem)?;
            }
            INTERRUPT_ACK => {
                self.interrupt_status &= !(value as u8);
                if self.interrupt_status == 0 {
                    self.irq_asserted = false;
                }
            }
            STATUS => self.set_status(value as u8),
            QUEUE_DESC_LOW => {
                let index = self.selected_queue()?;
                let q = &mut self.queues[index];
                q.set_desc_addr((q.desc_addr() & !0xffff_ffff) | u64::from(value));
            }
            QUEUE_DESC_HIGH => {
                let index = self.selected_queue()?;
                let q = &mut self.queues[index];
                q.set_desc_addr((q.desc_addr() & 0xffff_ffff) | (u64::from(value) << 32));
            }
            QUEUE_DRIVER_LOW => {
                let index = self.selected_queue()?;
                let q = &mut self.queues[index];
                q.set_driver_addr((q.driver_addr() & !0xffff_ffff) | u64::from(value));
            }
            QUEUE_DRIVER_HIGH => {
                let index = self.selected_queue()?;
                let q = &mut self.queues[index];
                q.set_driver_addr((q.driver_addr() & 0xffff_ffff) | (u64::from(value) << 32));
            }
            QUEUE_DEVICE_LOW => {
                let index = self.selected_queue()?;
                let q = &mut self.queues[index];
                q.set_device_addr((q.device_addr() & !0xffff_ffff) | u64::from(value));
            }
            QUEUE_DEVICE_HIGH => {
                let index = self.selected_queue()?;
                let q = &mut self.queues[index];
                q.set_device_addr((q.device_addr() & 0xffff_ffff) | (u64::from(value) << 32));
            }
            MAGIC_VALUE | VERSION | DEVICE_ID | VENDOR_ID | DEVICE_FEATURES | QUEUE_NUM_MAX
            | CONFIG_GENERATION => {
                return Err(VirtioError::BadAccess { gpa: offset, size: 4 });
            }
            _ => return Err(VirtioError::BadAccess { gpa: offset, size: 4 }),
        }
        Ok(())
    }
}

impl<D: VirtioDevice> VirtioMmio<D> {
    fn read_access(
        &mut self,
        offset: u64,
        size: u8,
        _mem: &mut dyn GuestMemory,
    ) -> Result<u64, VirtioError> {
        let size = check_size(size)?;
        if offset >= VIRTIO_MMIO_CONFIG {
            let config_offset = usize::try_from(offset - VIRTIO_MMIO_CONFIG)
                .map_err(|_| VirtioError::BadAccess { gpa: offset, size: size as u8 })?;
            let mut bytes = vec![0u8; size as usize];
            self.device.read_config(config_offset, &mut bytes)?;
            return Ok(little_endian(&bytes));
        }
        if size != 4 || !offset.is_multiple_of(4) {
            return Err(VirtioError::BadAccess { gpa: offset, size: size as u8 });
        }
        Ok(u64::from(self.read_register(offset)))
    }

    fn write_access(
        &mut self,
        offset: u64,
        size: u8,
        value: u64,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError> {
        let size = check_size(size)?;
        if offset >= VIRTIO_MMIO_CONFIG {
            let config_offset = usize::try_from(offset - VIRTIO_MMIO_CONFIG)
                .map_err(|_| VirtioError::BadAccess { gpa: offset, size: size as u8 })?;
            let bytes = value.to_le_bytes();
            return self.device.write_config(config_offset, &bytes[..size as usize]);
        }
        if size != 4 || !offset.is_multiple_of(4) {
            return Err(VirtioError::BadAccess { gpa: offset, size: size as u8 });
        }
        self.write_register(offset, value as u32, mem)
    }
}

fn little_endian(bytes: &[u8]) -> u64 {
    let mut value = 0u64;
    for (i, byte) in bytes.iter().enumerate().take(8) {
        value |= u64::from(*byte) << (i * 8);
    }
    value
}

/// The object-safe face of one MMIO transport.
pub trait MmioDevice {
    fn base(&self) -> u64;
    fn size(&self) -> u64;
    fn device_id(&self) -> u32;
    fn device_name(&self) -> &'static str;
    fn read(
        &mut self,
        offset: u64,
        size: u8,
        mem: &mut dyn GuestMemory,
    ) -> Result<u64, VirtioError>;
    fn write(
        &mut self,
        offset: u64,
        size: u8,
        value: u64,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError>;
    fn poll_irq(&mut self) -> Option<u32>;
    fn inject(&mut self, data: &[u8], mem: &mut dyn GuestMemory) -> Result<(), VirtioError>;
    fn inject_host(
        &mut self,
        input: &HostInput,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError>;
    fn status(&self) -> u8;
    fn queue_ready(&self, queue: u16) -> bool;
    fn queue_indices(&self) -> Vec<QueueIndices>;
    fn restore_queue_indices(&mut self, states: &[QueueIndices]) -> Result<(), VirtioError>;
}

impl<D: VirtioDevice> MmioDevice for VirtioMmio<D> {
    fn base(&self) -> u64 {
        0
    }

    fn size(&self) -> u64 {
        VIRTIO_MMIO_SIZE
    }

    fn device_id(&self) -> u32 {
        self.device.device_id()
    }

    fn device_name(&self) -> &'static str {
        self.device.device_name()
    }

    fn read(
        &mut self,
        offset: u64,
        size: u8,
        mem: &mut dyn GuestMemory,
    ) -> Result<u64, VirtioError> {
        self.read_access(offset, size, mem)
    }

    fn write(
        &mut self,
        offset: u64,
        size: u8,
        value: u64,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError> {
        self.write_access(offset, size, value, mem)
    }

    fn poll_irq(&mut self) -> Option<u32> {
        if self.interrupt_status == 0 {
            self.irq_asserted = false;
            return None;
        }
        if self.irq_asserted {
            return None;
        }
        self.irq_asserted = true;
        Some(self.irq)
    }

    fn inject(&mut self, data: &[u8], mem: &mut dyn GuestMemory) -> Result<(), VirtioError> {
        self.device.inject(data)?;
        self.kick_rx(mem)
    }

    fn inject_host(
        &mut self,
        input: &HostInput,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError> {
        self.device.host_input(input)?;
        self.kick_rx(mem)
    }

    fn status(&self) -> u8 {
        self.status
    }

    fn queue_ready(&self, queue: u16) -> bool {
        self.queues.get(usize::from(queue)).is_some_and(VirtQueue::ready)
    }

    fn queue_indices(&self) -> Vec<QueueIndices> {
        VirtioMmio::queue_indices(self)
    }

    fn restore_queue_indices(&mut self, states: &[QueueIndices]) -> Result<(), VirtioError> {
        VirtioMmio::restore_queue_indices(self, states)
    }
}

/// One queue's state inside a whole-bus migration snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MmioQueueState {
    pub base: u64,
    pub queue: QueueIndices,
}

/// One mapped transport, as the CLI and device tree describe it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MmioRegion {
    pub base: u64,
    pub size: u64,
    pub irq: u32,
    pub device_id: u32,
    pub name: &'static str,
}

struct Entry {
    base: u64,
    irq: u32,
    device: Box<dyn MmioDevice>,
}

/// The guest's MMIO bus: base address to transport.
pub struct MmioBus {
    entries: Vec<Entry>,
}

impl Default for MmioBus {
    fn default() -> Self {
        Self::new()
    }
}

impl MmioBus {
    pub fn new() -> Self {
        Self { entries: Vec::new() }
    }

    pub fn add<D: VirtioDevice + 'static>(
        &mut self,
        base: u64,
        device: D,
        irq: u32,
    ) -> Result<usize, VirtioError> {
        if !base.is_multiple_of(4) {
            return Err(VirtioError::Unaligned { gpa: base, size: 4 });
        }
        let end = base
            .checked_add(VIRTIO_MMIO_SIZE)
            .ok_or(VirtioError::Unaligned { gpa: base, size: 8 })?;
        if self.entries.iter().any(|e| base < e.base + VIRTIO_MMIO_SIZE && e.base < end) {
            return Err(VirtioError::Unaligned { gpa: base, size: 0 });
        }
        let index = self.entries.len();
        self.entries.push(Entry { base, irq, device: Box::new(VirtioMmio::new(device, irq)) });
        Ok(index)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    fn locate(&self, gpa: u64, size: u8) -> Result<usize, VirtioError> {
        let size64 = check_size(size)?;
        if !gpa.is_multiple_of(size64) {
            return Err(VirtioError::Unaligned { gpa, size });
        }
        let access_end = gpa.checked_add(size64).ok_or(VirtioError::Unmapped { gpa, size })?;
        for (index, entry) in self.entries.iter().enumerate() {
            let end = entry.base + VIRTIO_MMIO_SIZE;
            if gpa >= entry.base && access_end <= end {
                return Ok(index);
            }
        }
        Err(VirtioError::Unmapped { gpa, size })
    }

    pub fn read(
        &mut self,
        gpa: u64,
        size: u8,
        mem: &mut dyn GuestMemory,
    ) -> Result<u64, VirtioError> {
        let index = self.locate(gpa, size)?;
        let base = self.entries[index].base;
        self.entries[index].device.read(gpa - base, size, mem)
    }

    pub fn write(
        &mut self,
        gpa: u64,
        size: u8,
        value: u64,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError> {
        let index = self.locate(gpa, size)?;
        let base = self.entries[index].base;
        self.entries[index].device.write(gpa - base, size, value, mem)
    }

    /// Drain the level-triggered interrupt lines that rose since the
    /// previous drain.
    pub fn take_irqs(&mut self) -> Vec<u32> {
        let mut irqs = Vec::new();
        for entry in &mut self.entries {
            if let Some(irq) = entry.device.poll_irq() {
                irqs.push(irq);
            }
        }
        irqs
    }

    pub fn inject(
        &mut self,
        index: usize,
        data: &[u8],
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError> {
        let entry = self.entries.get_mut(index).ok_or(VirtioError::Unmapped { gpa: 0, size: 0 })?;
        entry.device.inject(data, mem)
    }

    pub fn inject_host(
        &mut self,
        index: usize,
        input: &HostInput,
        mem: &mut dyn GuestMemory,
    ) -> Result<(), VirtioError> {
        let entry = self.entries.get_mut(index).ok_or(VirtioError::Unmapped { gpa: 0, size: 0 })?;
        entry.device.inject_host(input, mem)
    }

    pub fn status(&self, index: usize) -> Option<u8> {
        self.entries.get(index).map(|e| e.device.status())
    }

    pub fn queue_ready(&self, index: usize, queue: u16) -> Option<bool> {
        self.entries.get(index).map(|e| e.device.queue_ready(queue))
    }

    /// Snapshot every transport's queue indices for migration.
    pub fn queue_snapshot(&self) -> Vec<MmioQueueState> {
        let mut out = Vec::new();
        for entry in &self.entries {
            for queue in entry.device.queue_indices() {
                out.push(MmioQueueState { base: entry.base, queue });
            }
        }
        out
    }

    /// Restore a [`queue_snapshot`](Self::queue_snapshot) onto transports
    /// with the same bases and queue geometry.
    pub fn restore_queue_snapshot(&mut self, states: &[MmioQueueState]) -> Result<(), VirtioError> {
        for state in states {
            let entry = self
                .entries
                .iter_mut()
                .find(|entry| entry.base == state.base)
                .ok_or(VirtioError::Unmapped { gpa: state.base, size: 0 })?;
            entry.device.restore_queue_indices(std::slice::from_ref(&state.queue))?;
        }
        Ok(())
    }

    pub fn regions(&self) -> Vec<MmioRegion> {
        self.entries
            .iter()
            .map(|e| MmioRegion {
                base: e.base,
                size: VIRTIO_MMIO_SIZE,
                irq: e.irq,
                device_id: e.device.device_id(),
                name: e.device.device_name(),
            })
            .collect()
    }
}

impl fmt::Debug for MmioBus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("MmioBus").field("regions", &self.regions()).finish()
    }
}
