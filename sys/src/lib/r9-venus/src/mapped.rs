//! Slice access to host-mappable staging blobs.
//!
//! `map` checks the address range, but only the transport can guarantee
//! that the backing memory remains valid and exclusive until `segdetach`.
//! This also applies to `attach_ref`, which retains the context but does
//! not take ownership of the blob.

use alloc::format;
use alloc::sync::Arc;

use crate::blob::{BlobUsage, GpuBlob};
use crate::context::{GpuContext, GpuResId, VenusError};
use crate::transport::GpuTransport;

/// A host-mappable blob's userland mapping.
pub struct MappedBlob<T: GpuTransport> {
    ctx: Arc<GpuContext<T>>,
    blob: Option<GpuBlob<T>>,
    base: usize,
    len: usize,
}

impl<T: GpuTransport> MappedBlob<T> {
    /// Consume a staging blob and map its backing pages.
    pub fn attach(blob: GpuBlob<T>) -> Result<Self, VenusError> {
        if blob.usage != BlobUsage::HostMappableStaging {
            return Err(VenusError::SegmentMapFailed);
        }
        let (ctx, slot, len) = (Arc::clone(&blob.ctx), blob.blob_slot_id, blob.size_bytes);
        Self::map(ctx, Some(blob), slot, len)
    }

    /// Map without retaining the blob. `GpuBlob::write_at` uses this for a temporary mapping.
    pub fn attach_ref(blob: &GpuBlob<T>) -> Result<Self, VenusError> {
        if blob.usage != BlobUsage::HostMappableStaging {
            return Err(VenusError::SegmentMapFailed);
        }
        Self::map(Arc::clone(&blob.ctx), None, blob.blob_slot_id, blob.size_bytes)
    }

    fn map(
        ctx: Arc<GpuContext<T>>,
        blob: Option<GpuBlob<T>>,
        slot: u32,
        len: usize,
    ) -> Result<Self, VenusError> {
        if len == 0 || len > crate::blob::MAX_BLOB_SIZE || len > isize::MAX as usize {
            return Err(VenusError::OutOfBounds);
        }
        let class = format!("gpu-blob-{}-{}", ctx.ctx_id, slot);
        let base = {
            let mut transport = ctx.transport().borrow_mut();
            transport.segattach(0, class.as_bytes(), 0, len, ctx.blob_fd())?
        };
        if base == 0 {
            return Err(VenusError::SegmentMapFailed);
        }
        if base.checked_add(len).is_none() {
            let mut transport = ctx.transport().borrow_mut();
            let _ = transport.segdetach(base);
            return Err(VenusError::SegmentMapFailed);
        }
        Ok(Self { ctx, blob, base, len })
    }

    pub fn gpu_res_id(&self) -> Option<GpuResId> {
        self.blob.as_ref().map(|blob| blob.gpu_res_id)
    }

    pub fn len(&self) -> usize {
        self.len
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `map` checks the non-null range and size. This relies on
        // the transport keeping those bytes initialized and stable until detach.
        unsafe { core::slice::from_raw_parts(self.base as *const u8, self.len) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: `&mut self` excludes other borrows through this wrapper.
        // The transport must provide exclusive writable access to the mapped range.
        unsafe { core::slice::from_raw_parts_mut(self.base as *mut u8, self.len) }
    }

    pub fn write_at(&mut self, offset: usize, data: &[u8]) -> Result<(), VenusError> {
        let end = offset.checked_add(data.len()).ok_or(VenusError::OutOfBounds)?;
        if end > self.len {
            return Err(VenusError::OutOfBounds);
        }
        self.as_mut_slice()[offset..end].copy_from_slice(data);
        Ok(())
    }
}

impl<T: GpuTransport> Drop for MappedBlob<T> {
    fn drop(&mut self) {
        let mut transport = self.ctx.transport().borrow_mut();
        let _ = transport.segdetach(self.base);
        drop(transport);
        // An owned blob drops after the detach attempt.
    }
}
