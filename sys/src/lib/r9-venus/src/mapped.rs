//! The one audited pointer bridge: a `segattach_fd` mapping held as a
//! base address plus length and exposed as safe slices.
//!
//! The kernel returns a page-aligned user VA for exactly `len` bytes and
//! the mapping is uniquely owned by this value until `Drop` calls
//! `segdetach`.  Every raw-pointer projection carries a `// SAFETY:`
//! comment; `clippy::undocumented_unsafe_blocks = "deny"` holds the line.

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

    /// A borrowed mapping (used by `GpuBlob::write_at`).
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
        // SAFETY: `base` came from the five-argument segattach for exactly
        // `len` bytes; the mapping is owned by `self` and is not detached
        // until `Drop`, so the shared borrow is valid for its lifetime.
        unsafe { core::slice::from_raw_parts(self.base as *const u8, self.len) }
    }

    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: the mapping is exclusively owned by `self`; `&mut self`
        // excludes every other access until the returned borrow ends.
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
        // `self.blob` drops after the detach and frees the resource.
    }
}
