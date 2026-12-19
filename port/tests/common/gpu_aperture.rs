//! A simulated host memory aperture for the `#G` mock backends.
//!
//! The mock's device half of `RESOURCE_MAP_BLOB` / `RESOURCE_UNMAP_BLOB`:
//! a byte store the size of the aperture, the resource → range table the
//! device keeps, and the rule QEMU's fixed mapping enforces on this host
//! (a resource maps once; an unmap clears its range at once).  A
//! [`SimScanout`] beside it is the 2D scanout's backing.

// A shared fixture: each test binary uses a different subset of these helpers.
#![allow(dead_code)]

use std::collections::BTreeMap;

use port::Result;
use port::devgpu::{BlobMap, GpuRect};

/// The `map_info` the device answers a map of a staging blob with:
/// `VIRTIO_GPU_MAP_CACHE_CACHED` (virglrenderer 1.3.0's
/// `vkr_context_create_resource_from_shm`; measured on the live device
/// 2026-12-18).
pub const MAP_INFO: u32 = port::devgpu::VIRTIO_GPU_MAP_CACHE_CACHED;

#[derive(Debug, Default)]
pub struct SimAperture {
    pub mem: Vec<u8>,
    /// resource id → (offset in the aperture, bytes).
    pub maps: BTreeMap<u32, (u64, u64)>,
    /// What an unmapped blob last showed, to show again where it is
    /// mapped next: its storage is its own, the aperture only shows it.
    storage: BTreeMap<u32, Vec<u8>>,
    /// When set, every map is refused (a device that cannot map the blob).
    pub refuse_maps: bool,
}

impl SimAperture {
    pub fn new(len: usize) -> Self {
        Self {
            mem: vec![0u8; len],
            maps: BTreeMap::new(),
            storage: BTreeMap::new(),
            refuse_maps: false,
        }
    }

    /// `None` for an empty one: no aperture at all.
    pub fn size(&self) -> Option<u64> {
        (!self.mem.is_empty()).then_some(self.mem.len() as u64)
    }

    fn range(&self, resource_id: u32) -> Result<(u64, u64)> {
        self.maps.get(&resource_id).copied().ok_or("mock device: the blob is not mapped")
    }

    fn span(&self, resource_id: u32, at: u64, len: u64) -> Result<usize> {
        let (offset, blob_len) = self.range(resource_id)?;
        at.checked_add(len)
            .filter(|end| *end <= blob_len)
            .ok_or("mock device: the access is outside the blob")?;
        usize::try_from(offset + at).map_err(|_| "mock device: the access is outside the blob")
    }

    /// The device's `RESOURCE_MAP_BLOB`: the resource must exist and the
    /// range must be whole pages, inside the aperture and unshared.
    pub fn map(
        &mut self,
        resource_id: u32,
        offset: u64,
        len: u64,
        exists: bool,
    ) -> Result<BlobMap> {
        if self.refuse_maps {
            return Err("mock device: the map was refused");
        }
        if !exists {
            return Err("mock device: no such resource");
        }
        let end = offset.checked_add(len).ok_or("mock device: invalid offset")?;
        let aperture = self.size().ok_or("mock device: no host memory aperture")?;
        if !offset.is_multiple_of(4096) || end > aperture {
            return Err("mock device: invalid offset");
        }
        if self.maps.contains_key(&resource_id)
            || self.maps.values().any(|&(at, n)| at < end && offset < at + n)
        {
            return Err("mock device: the resource is already mapped");
        }
        self.maps.insert(resource_id, (offset, len));
        // A blob mapped again shows what it last held; a new one is clear.
        if let Some(held) = self.storage.remove(&resource_id) {
            let at = offset as usize;
            self.mem[at..at + held.len()].copy_from_slice(&held);
        }
        Ok(BlobMap { offset, len, cache: MAP_INFO })
    }

    /// The device's `RESOURCE_UNMAP_BLOB`: the range reads clear after it.
    pub fn unmap(&mut self, resource_id: u32) -> Result<()> {
        let (offset, len) =
            self.maps.remove(&resource_id).ok_or("mock device: the blob is not mapped")?;
        let at = offset as usize;
        // The blob keeps what was written through the aperture; the range
        // itself reads clear (the device's anonymous mapping over it).
        self.storage.insert(resource_id, self.mem[at..at + len as usize].to_vec());
        self.mem[at..at + len as usize].fill(0);
        Ok(())
    }

    pub fn write(&mut self, resource_id: u32, at: u64, bytes: &[u8]) -> Result<()> {
        let start = self.span(resource_id, at, bytes.len() as u64)?;
        self.mem[start..start + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }

    pub fn read(&mut self, resource_id: u32, at: u64, out: &mut [u8]) -> Result<()> {
        let start = self.span(resource_id, at, out.len() as u64)?;
        out.copy_from_slice(&self.mem[start..start + out.len()]);
        Ok(())
    }
}

/// A simulated 2D scanout for the same mocks: the backing the device
/// reads by DMA, and the rectangles the kernel handed to the display.
#[derive(Debug, Default)]
pub struct SimScanout {
    pub width: u32,
    pub height: u32,
    pub mem: Vec<u8>,
    /// The rectangles shown, in order.
    pub shows: Vec<GpuRect>,
}

impl SimScanout {
    pub fn new(width: u32, height: u32) -> Self {
        Self {
            width,
            height,
            mem: vec![0u8; width as usize * height as usize * 4],
            shows: Vec::new(),
        }
    }

    pub fn store(&mut self, x: u32, y: u32, bytes: &[u8]) -> Result<()> {
        let at = port::devgpu::scanout_row_offset(self.width, self.mem.len(), x, y, bytes.len())?;
        self.mem[at..at + bytes.len()].copy_from_slice(bytes);
        Ok(())
    }

    pub fn load(&self, x: u32, y: u32, out: &mut [u8]) -> Result<()> {
        let at = port::devgpu::scanout_row_offset(self.width, self.mem.len(), x, y, out.len())?;
        out.copy_from_slice(&self.mem[at..at + out.len()]);
        Ok(())
    }

    pub fn show(&mut self, rect: GpuRect) -> Result<()> {
        port::devgpu::scanout_rect_offset(self.width, self.height, self.mem.len(), rect)?;
        self.shows.push(rect);
        Ok(())
    }
}
