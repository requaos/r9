//! `#G` blobs: host-mappable staging and shareable render targets.
//!
//! `GpuBlob::alloc` asks the kernel for a page-aligned resource and
//! returns its kernel-assigned `gpu_res_id`.  `MappedBlob` attaches a
//! host-mappable blob into user VA through the five-argument
//! `segattach_fd` surface (class `gpu-blob-<ctx>-<slot>`, fd = the blob
//! node), and detaches on drop.

#![forbid(unsafe_code)]

use alloc::sync::Arc;

use crate::context::{GpuContext, GpuResId, VenusError};
use crate::mapped::MappedBlob;
use crate::transport::GpuTransport;

/// The largest blob the kernel accepts.
pub const MAX_BLOB_SIZE: usize = 256 * 1024 * 1024;
pub const BLOB_ALIGN: usize = 4096;

/// What a blob is for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlobUsage {
    /// Host-mappable coherent staging (`BLOBS_FLAG_USE_MAPPABLE`).
    HostMappableStaging,
    /// Shareable device-local render target (`BLOBS_FLAG_USE_SHAREABLE`).
    DeviceRenderTarget,
}

impl BlobUsage {
    pub(crate) const fn mode_name(self) -> &'static str {
        match self {
            BlobUsage::HostMappableStaging => "mappable",
            BlobUsage::DeviceRenderTarget => "shareable",
        }
    }
}

/// An RAII handle to a Venus blob resource.
pub struct GpuBlob<T: GpuTransport> {
    pub ctx: Arc<GpuContext<T>>,
    pub blob_slot_id: u32,
    pub gpu_res_id: GpuResId,
    pub size_bytes: usize,
    pub usage: BlobUsage,
}

impl<T: GpuTransport> GpuBlob<T> {
    /// Allocate a page-aligned blob and read back its resource id.
    pub fn alloc(
        ctx: &Arc<GpuContext<T>>,
        size_bytes: usize,
        usage: BlobUsage,
    ) -> Result<Self, VenusError> {
        if size_bytes == 0 {
            return Err(VenusError::OutOfBounds);
        }
        let aligned = align_up(size_bytes.max(BLOB_ALIGN))?;
        let slot = ctx.alloc_blob_slot_id();
        let (gpu_res_id, size) = ctx.alloc_blob_reply(slot, aligned, usage)?;
        if size < aligned {
            let _ = ctx.free_blob_reply(gpu_res_id);
            return Err(VenusError::BlobAllocFailed);
        }
        Ok(Self {
            ctx: Arc::clone(ctx),
            blob_slot_id: slot,
            gpu_res_id,
            size_bytes: aligned,
            usage,
        })
    }

    /// Map, write, unmap.  The persistent form is [`MappedBlob::attach`].
    pub fn write_at(&self, offset: usize, data: &[u8]) -> Result<(), VenusError> {
        if offset.checked_add(data.len()).is_none_or(|end| end > self.size_bytes) {
            return Err(VenusError::OutOfBounds);
        }
        let mut mapped = MappedBlob::attach_ref(self)?;
        mapped.as_mut_slice()[offset..offset + data.len()].copy_from_slice(data);
        Ok(())
    }

    pub fn segment_class(&self) -> alloc::string::String {
        alloc::format!("gpu-blob-{}-{}", self.ctx.ctx_id, self.blob_slot_id)
    }
}

impl<T: GpuTransport> Drop for GpuBlob<T> {
    fn drop(&mut self) {
        let _ = self.ctx.free_blob_reply(self.gpu_res_id);
    }
}

fn align_up(size: usize) -> Result<usize, VenusError> {
    if size == 0 || size > MAX_BLOB_SIZE {
        return Err(VenusError::OutOfBounds);
    }
    let aligned =
        size.checked_add(BLOB_ALIGN - 1).ok_or(VenusError::OutOfBounds)? & !(BLOB_ALIGN - 1);
    if aligned == 0 || aligned > MAX_BLOB_SIZE {
        return Err(VenusError::OutOfBounds);
    }
    Ok(aligned)
}
