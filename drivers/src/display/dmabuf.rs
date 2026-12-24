//! Portable dma-buf-style shared buffer ownership for Mali -> VOP2 presentation.
//!
//! RED stub: API surface only; implementation lands in the following commit.

#![forbid(unsafe_code)]

use alloc::boxed::Box;
use port::Result;

pub const FOURCC_XRGB8888: u32 = 0x3432_5258;
pub const MODIFIER_LINEAR: u64 = 0;
pub const MODIFIER_ARM_AFBC_16X16: u64 = 0x0800_0000_0000_0001;
pub const MODIFIER_TILED_UNSUPPORTED: u64 = 0x0000_0000_0000_0100;

pub const DMABUF_PAGE_SIZE: u64 = 4096;
pub const MAX_DMABUF_BYTES: u64 = 128 * 1024 * 1024;
pub const MAX_DMABUF_TOTAL_BYTES: u64 = 512 * 1024 * 1024;
pub const MAX_DMABUF_COUNT: usize = 64;
pub const MAX_DEVICES: usize = 8;
pub const MAX_MAPPINGS_PER_BUFFER: usize = 4;
pub const MAX_HANDLE_REFS: u32 = 64;
pub const MAX_DMABUF_DIMENSION: u32 = 8192;

pub const MALI_GPU_VA_BASE: u64 = 0x0000_0010_0000_0000;
pub const MALI_GPU_VA_LIMIT: u64 = 0x0000_0020_0000_0000;
pub const VOP2_DISPLAY_BASE: u64 = 0x1000_0000;
pub const VOP2_DISPLAY_LIMIT: u64 = 0xF000_0000;

pub const ERR_DMABUF_AFBC: &str =
    "dmabuf: AFBC modifier rejected until producer/plane modifier is proven";
pub const ERR_DMABUF_MODIFIER: &str = "dmabuf: unsupported non-linear modifier";
pub const ERR_DMABUF_FORMAT: &str = "dmabuf: unsupported format (linear XRGB8888 only)";
pub const ERR_DMABUF_SIZE: &str = "dmabuf: invalid dimensions, stride or size";
pub const ERR_DMABUF_LIMIT: &str = "dmabuf: buffer, device or mapping limit exceeded";
pub const ERR_DMABUF_STALE: &str = "dmabuf: stale or unknown buffer handle";
pub const ERR_DMABUF_CTX: &str = "dmabuf: cross-context access denied";
pub const ERR_DMABUF_MAPPING: &str = "dmabuf: invalid, stale or cross-device mapping token";
pub const ERR_DMABUF_MAPPED: &str = "dmabuf: buffer already mapped on device";
pub const ERR_DMABUF_DEVICE: &str = "dmabuf: unknown device";
pub const ERR_DMABUF_OUT_PENDING: &str = "dmabuf: GPU completion fence still pending";
pub const ERR_DMABUF_RELEASE_PENDING: &str =
    "dmabuf: display release fence pending; buffer still in use";
pub const ERR_DMABUF_FENCE_ORDER: &str = "dmabuf: fence ordering violation";
pub const ERR_DMABUF_RANGE: &str = "dmabuf: offset or length outside buffer";
pub const ERR_DMABUF_NOT_IMPLEMENTED: &str = "dmabuf: not implemented";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContextId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DmaBufId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FenceId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DmaBufHandle {
    pub id: DmaBufId,
    pub generation: u32,
}

impl DmaBufHandle {
    pub const fn new(id: DmaBufId, generation: u32) -> Self {
        Self { id, generation }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaBufFormat {
    pub fourcc: u32,
    pub modifier: u64,
}

impl DmaBufFormat {
    pub const LINEAR_XRGB8888: Self =
        Self { fourcc: FOURCC_XRGB8888, modifier: MODIFIER_LINEAR };

    pub const fn linear_xrgb8888() -> Self {
        Self::LINEAR_XRGB8888
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaBufSpec {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub size: u64,
    pub format: DmaBufFormat,
}

impl DmaBufSpec {
    pub fn linear_xrgb8888(width: u32, height: u32) -> Self {
        let stride = width.saturating_mul(4);
        let size = u64::from(stride).saturating_mul(u64::from(height));
        Self { width, height, stride, size, format: DmaBufFormat::LINEAR_XRGB8888 }
    }

    pub fn linear_xrgb8888_with_stride(width: u32, height: u32, stride: u32) -> Self {
        let size = u64::from(stride).saturating_mul(u64::from(height));
        Self { width, height, stride, size, format: DmaBufFormat::LINEAR_XRGB8888 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum DeviceKind {
    MaliGpu,
    Vop2Display,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MappingAccess {
    ReadOnly,
    ReadWrite,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct MappingToken {
    _private: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DeviceMapping {
    pub device: DeviceId,
    pub kind: DeviceKind,
    pub device_addr: u64,
    pub len: u64,
    pub stride: u32,
    pub access: MappingAccess,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FencePhase {
    Pending,
    Signaled,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FenceStatus {
    pub fence: FenceId,
    pub phase: FencePhase,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BufferFenceState {
    pub gpu_completion: Option<FenceStatus>,
    pub display_release: Option<FenceStatus>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CacheSyncCounters {
    pub for_device: u64,
    pub for_cpu: u64,
}

pub trait CacheSync {
    fn sync_for_device(
        &mut self,
        handle: DmaBufHandle,
        offset: u64,
        len: u64,
    ) -> Result<()>;
    fn sync_for_cpu(
        &mut self,
        handle: DmaBufHandle,
        offset: u64,
        len: u64,
    ) -> Result<()>;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct NoopCacheSync;

impl CacheSync for NoopCacheSync {
    fn sync_for_device(
        &mut self,
        _handle: DmaBufHandle,
        _offset: u64,
        _len: u64,
    ) -> Result<()> {
        Ok(())
    }

    fn sync_for_cpu(
        &mut self,
        _handle: DmaBufHandle,
        _offset: u64,
        _len: u64,
    ) -> Result<()> {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DmaBufInfo {
    pub handle: DmaBufHandle,
    pub owner: ContextId,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub size: u64,
    pub format: DmaBufFormat,
    pub handle_refs: u32,
    pub mapping_count: usize,
    pub fences: BufferFenceState,
    pub cache: CacheSyncCounters,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DmaBufStats {
    pub live_buffers: usize,
    pub live_bytes: u64,
    pub devices: usize,
    pub mappings: usize,
    pub allocations: u64,
    pub frees: u64,
    pub revokes: u64,
    pub map_ops: u64,
    pub unmap_ops: u64,
    pub cache_for_device: u64,
    pub cache_for_cpu: u64,
}

pub struct DmaBufRegistry {
    cache: Option<Box<dyn CacheSync>>,
}

impl DmaBufRegistry {
    pub fn new() -> Self {
        Self { cache: None }
    }

    pub fn with_cache_sync(cache: Box<dyn CacheSync>) -> Self {
        Self { cache: Some(cache) }
    }

    pub fn set_cache_sync(&mut self, cache: Box<dyn CacheSync>) {
        self.cache = Some(cache);
    }

    pub fn register_device(&mut self, _kind: DeviceKind, _owner: ContextId) -> Result<DeviceId> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn allocate(&mut self, _owner: ContextId, _spec: DmaBufSpec) -> Result<DmaBufHandle> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn export(&mut self, _ctx: ContextId, _handle: DmaBufHandle) -> Result<DmaBufHandle> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn import(&mut self, _ctx: ContextId, _handle: DmaBufHandle) -> Result<DmaBufHandle> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn close(&mut self, _ctx: ContextId, _handle: DmaBufHandle) -> Result<()> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn revoke(&mut self, _ctx: ContextId, _handle: DmaBufHandle) -> Result<()> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn map(
        &mut self,
        _ctx: ContextId,
        _device: DeviceId,
        _handle: DmaBufHandle,
        _access: MappingAccess,
    ) -> Result<MappingToken> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn unmap(
        &mut self,
        _ctx: ContextId,
        _device: DeviceId,
        _token: MappingToken,
    ) -> Result<()> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn translate(
        &mut self,
        _ctx: ContextId,
        _device: DeviceId,
        _token: MappingToken,
    ) -> Result<DeviceMapping> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn sync_for_device(
        &mut self,
        _ctx: ContextId,
        _handle: DmaBufHandle,
        _offset: u64,
        _len: u64,
    ) -> Result<()> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn sync_for_cpu(
        &mut self,
        _ctx: ContextId,
        _handle: DmaBufHandle,
        _offset: u64,
        _len: u64,
    ) -> Result<()> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn mark_gpu_write(
        &mut self,
        _ctx: ContextId,
        _handle: DmaBufHandle,
        _fence: FenceId,
    ) -> Result<()> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn signal_gpu_complete(
        &mut self,
        _ctx: ContextId,
        _handle: DmaBufHandle,
        _fence: FenceId,
    ) -> Result<()> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn abort_gpu_write(&mut self, _ctx: ContextId, _handle: DmaBufHandle) -> Result<()> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn acquire_scanout(
        &mut self,
        _ctx: ContextId,
        _handle: DmaBufHandle,
        _release_fence: FenceId,
    ) -> Result<()> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn signal_scanout_release(
        &mut self,
        _ctx: ContextId,
        _handle: DmaBufHandle,
        _fence: FenceId,
    ) -> Result<()> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn cancel_scanout(&mut self, _ctx: ContextId, _handle: DmaBufHandle) -> Result<()> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn is_reusable(&self, _ctx: ContextId, _handle: DmaBufHandle) -> Result<bool> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn info(&self, _ctx: ContextId, _handle: DmaBufHandle) -> Result<DmaBufInfo> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn fence_state(&self, _ctx: ContextId, _handle: DmaBufHandle) -> Result<BufferFenceState> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn cache_counters(
        &self,
        _ctx: ContextId,
        _handle: DmaBufHandle,
    ) -> Result<CacheSyncCounters> {
        Err(ERR_DMABUF_NOT_IMPLEMENTED)
    }

    pub fn stats(&self) -> DmaBufStats {
        DmaBufStats::default()
    }

    pub fn buffer_count(&self) -> usize {
        0
    }

    pub fn total_bytes(&self) -> u64 {
        0
    }

    pub fn mapping_count(&self) -> usize {
        0
    }

    pub fn device_count(&self) -> usize {
        0
    }
}

impl Default for DmaBufRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DmaBufRegistry {
    fn drop(&mut self) {
        self.cache = None;
    }
}
