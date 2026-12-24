//! Portable dma-buf-style shared buffer ownership for Mali -> VOP2 presentation.
//!
//! Buffers are owned by a context and only exposed through handles and opaque
//! per-device mapping tokens.  Mali GPU address space and the VOP2 display
//! aperture are independent device address spaces; a token is never valid on
//! another device.  Only linear XRGB8888 is accepted; AFBC/tiled modifiers are
//! rejected until producer and VOP2 plane modifier parity is proven on
//! hardware.
//!
//! Hardware-pending: host tests prove ownership, mapping isolation, fence
//! ordering and cache-sync accounting only.  Binding tokens to real Panthor BO
//! handles, VOP2 YRGB master register addresses, firmware-verified AFBC
//! modifiers and physical cache maintenance remains integration/platform work
//! on an Orange Pi 5 Pro.

#![forbid(unsafe_code)]

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use core::sync::atomic::{AtomicU32, Ordering};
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

static NEXT_REGISTRY_EPOCH: AtomicU32 = AtomicU32::new(1);

fn next_registry_epoch() -> u32 {
    let epoch = NEXT_REGISTRY_EPOCH.fetch_add(1, Ordering::Relaxed);
    if epoch == 0 { NEXT_REGISTRY_EPOCH.fetch_add(1, Ordering::Relaxed) } else { epoch }
}

fn align_up(value: u64, align: u64) -> Option<u64> {
    if align == 0 || !align.is_power_of_two() {
        return None;
    }
    let mask = align - 1;
    value.checked_add(mask).map(|v| v & !mask)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ContextId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DeviceId(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DmaBufId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct FenceId(pub u64);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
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
    registry_epoch: u32,
    device: DeviceId,
    buffer: DmaBufId,
    generation: u32,
    seq: u64,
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

#[derive(Clone, Copy, Debug)]
struct MappingRecord {
    token: MappingToken,
    device_addr: u64,
    len: u64,
    stride: u32,
    access: MappingAccess,
}

#[derive(Clone, Debug)]
struct BufferEntry {
    handle: DmaBufHandle,
    owner: ContextId,
    width: u32,
    height: u32,
    stride: u32,
    size: u64,
    format: DmaBufFormat,
    handle_refs: u32,
    mappings: BTreeMap<DeviceId, MappingRecord>,
    fences: BufferFenceState,
    cache: CacheSyncCounters,
}

#[derive(Clone, Copy, Debug)]
struct DeviceState {
    kind: DeviceKind,
    owner: ContextId,
    limit: u64,
    next_addr: u64,
}

fn validate_spec(spec: &DmaBufSpec) -> Result<u64> {
    if spec.format.fourcc != FOURCC_XRGB8888 {
        return Err(ERR_DMABUF_FORMAT);
    }
    if spec.format.modifier == MODIFIER_ARM_AFBC_16X16 {
        return Err(ERR_DMABUF_AFBC);
    }
    if spec.format.modifier != MODIFIER_LINEAR {
        return Err(ERR_DMABUF_MODIFIER);
    }
    if spec.width == 0
        || spec.height == 0
        || spec.width > MAX_DMABUF_DIMENSION
        || spec.height > MAX_DMABUF_DIMENSION
    {
        return Err(ERR_DMABUF_SIZE);
    }
    let row_bytes = u64::from(spec.width).checked_mul(4).ok_or(ERR_DMABUF_SIZE)?;
    if spec.stride == 0
        || !spec.stride.is_multiple_of(4)
        || u64::from(spec.stride) < row_bytes
    {
        return Err(ERR_DMABUF_SIZE);
    }
    let required = u64::from(spec.stride)
        .checked_mul(u64::from(spec.height))
        .ok_or(ERR_DMABUF_SIZE)?;
    if spec.size < required || spec.size > MAX_DMABUF_BYTES {
        return Err(ERR_DMABUF_SIZE);
    }
    let aligned = align_up(spec.size, DMABUF_PAGE_SIZE).ok_or(ERR_DMABUF_SIZE)?;
    if aligned > MAX_DMABUF_BYTES {
        return Err(ERR_DMABUF_SIZE);
    }
    Ok(aligned)
}

pub struct DmaBufRegistry {
    epoch: u32,
    entries: BTreeMap<DmaBufId, BufferEntry>,
    devices: BTreeMap<DeviceId, DeviceState>,
    next_buf_id: u64,
    next_device_id: u32,
    next_mapping_seq: u64,
    live_bytes: u64,
    stats: DmaBufStats,
    cache: Option<Box<dyn CacheSync>>,
}

impl DmaBufRegistry {
    pub fn new() -> Self {
        Self::with_optional_cache(None)
    }

    pub fn with_cache_sync(cache: Box<dyn CacheSync>) -> Self {
        Self::with_optional_cache(Some(cache))
    }

    fn with_optional_cache(cache: Option<Box<dyn CacheSync>>) -> Self {
        Self {
            epoch: next_registry_epoch(),
            entries: BTreeMap::new(),
            devices: BTreeMap::new(),
            next_buf_id: 1,
            next_device_id: 1,
            next_mapping_seq: 1,
            live_bytes: 0,
            stats: DmaBufStats::default(),
            cache,
        }
    }

    pub fn set_cache_sync(&mut self, cache: Box<dyn CacheSync>) {
        self.cache = Some(cache);
    }

    fn entry(&self, ctx: ContextId, handle: DmaBufHandle) -> Result<BufferEntry> {
        let entry = self.entries.get(&handle.id).ok_or(ERR_DMABUF_STALE)?;
        if entry.handle.generation != handle.generation {
            return Err(ERR_DMABUF_STALE);
        }
        if entry.owner != ctx {
            return Err(ERR_DMABUF_CTX);
        }
        Ok(entry.clone())
    }

    fn entry_mut(&mut self, ctx: ContextId, handle: DmaBufHandle) -> Result<&mut BufferEntry> {
        let entry = self.entries.get_mut(&handle.id).ok_or(ERR_DMABUF_STALE)?;
        if entry.handle.generation != handle.generation {
            return Err(ERR_DMABUF_STALE);
        }
        if entry.owner != ctx {
            return Err(ERR_DMABUF_CTX);
        }
        Ok(entry)
    }

    fn check_device(&self, ctx: ContextId, device: DeviceId) -> Result<DeviceState> {
        let dev = self.devices.get(&device).ok_or(ERR_DMABUF_DEVICE)?;
        if dev.owner != ctx {
            return Err(ERR_DMABUF_CTX);
        }
        Ok(*dev)
    }

    pub fn register_device(&mut self, kind: DeviceKind, owner: ContextId) -> Result<DeviceId> {
        if self.devices.len() >= MAX_DEVICES {
            return Err(ERR_DMABUF_LIMIT);
        }
        let of_kind = self.devices.values().filter(|d| d.kind == kind).count() as u64;
        let (base, limit) = match kind {
            DeviceKind::MaliGpu => {
                let spacing = 0x4000_0000u64;
                let base = MALI_GPU_VA_BASE
                    .checked_add(of_kind.checked_mul(spacing).ok_or(ERR_DMABUF_LIMIT)?)
                    .ok_or(ERR_DMABUF_LIMIT)?;
                let limit = base.checked_add(spacing).ok_or(ERR_DMABUF_LIMIT)?;
                if limit > MALI_GPU_VA_LIMIT {
                    return Err(ERR_DMABUF_LIMIT);
                }
                (base, limit)
            }
            DeviceKind::Vop2Display => {
                let spacing = 0x1000_0000u64;
                let base = VOP2_DISPLAY_BASE
                    .checked_add(of_kind.checked_mul(spacing).ok_or(ERR_DMABUF_LIMIT)?)
                    .ok_or(ERR_DMABUF_LIMIT)?;
                let limit = base.checked_add(spacing).ok_or(ERR_DMABUF_LIMIT)?;
                if limit > VOP2_DISPLAY_LIMIT {
                    return Err(ERR_DMABUF_LIMIT);
                }
                (base, limit)
            }
        };
        let id = self.next_device_id;
        if id == u32::MAX {
            return Err(ERR_DMABUF_LIMIT);
        }
        self.next_device_id += 1;
        let device = DeviceId(id);
        self.devices.insert(device, DeviceState { kind, owner, limit, next_addr: base });
        self.stats.devices = self.devices.len();
        Ok(device)
    }

    pub fn allocate(&mut self, owner: ContextId, spec: DmaBufSpec) -> Result<DmaBufHandle> {
        let size = validate_spec(&spec)?;
        if self.entries.len() >= MAX_DMABUF_COUNT {
            return Err(ERR_DMABUF_LIMIT);
        }
        let total = self.live_bytes.checked_add(size).ok_or(ERR_DMABUF_LIMIT)?;
        if total > MAX_DMABUF_TOTAL_BYTES {
            return Err(ERR_DMABUF_LIMIT);
        }
        if self.next_buf_id == u64::MAX {
            return Err(ERR_DMABUF_LIMIT);
        }
        let id = DmaBufId(self.next_buf_id);
        self.next_buf_id += 1;
        let handle = DmaBufHandle::new(id, 1);
        self.entries.insert(
            id,
            BufferEntry {
                handle,
                owner,
                width: spec.width,
                height: spec.height,
                stride: spec.stride,
                size,
                format: spec.format,
                handle_refs: 1,
                mappings: BTreeMap::new(),
                fences: BufferFenceState::default(),
                cache: CacheSyncCounters::default(),
            },
        );
        self.live_bytes = total;
        self.stats.live_buffers = self.entries.len();
        self.stats.live_bytes = self.live_bytes;
        self.stats.allocations += 1;
        Ok(handle)
    }

    fn bump_handle_refs(&mut self, ctx: ContextId, handle: DmaBufHandle) -> Result<DmaBufHandle> {
        let entry = self.entry_mut(ctx, handle)?;
        if entry.handle_refs >= MAX_HANDLE_REFS {
            return Err(ERR_DMABUF_LIMIT);
        }
        entry.handle_refs += 1;
        Ok(entry.handle)
    }

    pub fn export(&mut self, ctx: ContextId, handle: DmaBufHandle) -> Result<DmaBufHandle> {
        self.bump_handle_refs(ctx, handle)
    }

    pub fn import(&mut self, ctx: ContextId, handle: DmaBufHandle) -> Result<DmaBufHandle> {
        self.bump_handle_refs(ctx, handle)
    }

    fn remove_buffer(&mut self, id: DmaBufId, revoked: bool) -> Result<()> {
        let entry = self.entries.remove(&id).ok_or(ERR_DMABUF_STALE)?;
        self.live_bytes = self.live_bytes.saturating_sub(entry.size);
        self.stats.live_buffers = self.entries.len();
        self.stats.live_bytes = self.live_bytes;
        self.stats.mappings = self.stats.mappings.saturating_sub(entry.mappings.len());
        if revoked {
            self.stats.revokes += 1;
        } else {
            self.stats.frees += 1;
        }
        Ok(())
    }

    pub fn close(&mut self, ctx: ContextId, handle: DmaBufHandle) -> Result<()> {
        let last = {
            let entry = self.entry_mut(ctx, handle)?;
            if entry.handle_refs > 1 {
                entry.handle_refs -= 1;
                false
            } else {
                true
            }
        };
        if last {
            self.remove_buffer(handle.id, false)?;
        }
        Ok(())
    }

    pub fn revoke(&mut self, ctx: ContextId, handle: DmaBufHandle) -> Result<()> {
        let entry = self.entry(ctx, handle)?;
        self.remove_buffer(entry.handle.id, true)
    }

    pub fn map(
        &mut self,
        ctx: ContextId,
        device: DeviceId,
        handle: DmaBufHandle,
        access: MappingAccess,
    ) -> Result<MappingToken> {
        self.check_device(ctx, device)?;
        let (len, stride) = {
            let entry = self.entries.get(&handle.id).ok_or(ERR_DMABUF_STALE)?;
            if entry.handle.generation != handle.generation {
                return Err(ERR_DMABUF_STALE);
            }
            if entry.owner != ctx {
                return Err(ERR_DMABUF_CTX);
            }
            if entry.mappings.contains_key(&device) {
                return Err(ERR_DMABUF_MAPPED);
            }
            if entry.mappings.len() >= MAX_MAPPINGS_PER_BUFFER {
                return Err(ERR_DMABUF_LIMIT);
            }
            (entry.size, entry.stride)
        };
        let addr = {
            let dev = self.devices.get_mut(&device).ok_or(ERR_DMABUF_DEVICE)?;
            let addr = align_up(dev.next_addr, DMABUF_PAGE_SIZE).ok_or(ERR_DMABUF_LIMIT)?;
            let end = addr.checked_add(len).ok_or(ERR_DMABUF_LIMIT)?;
            if end > dev.limit {
                return Err(ERR_DMABUF_LIMIT);
            }
            dev.next_addr = end;
            addr
        };
        if self.next_mapping_seq == u64::MAX {
            return Err(ERR_DMABUF_LIMIT);
        }
        let token = MappingToken {
            registry_epoch: self.epoch,
            device,
            buffer: handle.id,
            generation: handle.generation,
            seq: self.next_mapping_seq,
        };
        self.next_mapping_seq += 1;
        let entry = self.entries.get_mut(&handle.id).ok_or(ERR_DMABUF_STALE)?;
        entry.mappings.insert(
            device,
            MappingRecord { token, device_addr: addr, len, stride, access },
        );
        self.stats.map_ops += 1;
        self.stats.mappings += 1;
        Ok(token)
    }

    pub fn unmap(
        &mut self,
        ctx: ContextId,
        device: DeviceId,
        token: MappingToken,
    ) -> Result<()> {
        self.check_device(ctx, device)?;
        if token.registry_epoch != self.epoch || token.device != device {
            return Err(ERR_DMABUF_MAPPING);
        }
        let entry = self.entries.get_mut(&token.buffer).ok_or(ERR_DMABUF_MAPPING)?;
        if entry.handle.generation != token.generation {
            return Err(ERR_DMABUF_MAPPING);
        }
        if entry.owner != ctx {
            return Err(ERR_DMABUF_CTX);
        }
        let Some(record) = entry.mappings.get(&device) else {
            return Err(ERR_DMABUF_MAPPING);
        };
        if record.token != token {
            return Err(ERR_DMABUF_MAPPING);
        }
        entry.mappings.remove(&device);
        self.stats.unmap_ops += 1;
        self.stats.mappings = self.stats.mappings.saturating_sub(1);
        Ok(())
    }

    pub fn translate(
        &mut self,
        ctx: ContextId,
        device: DeviceId,
        token: MappingToken,
    ) -> Result<DeviceMapping> {
        let dev = self.check_device(ctx, device)?;
        if token.registry_epoch != self.epoch || token.device != device {
            return Err(ERR_DMABUF_MAPPING);
        }
        let entry = self.entries.get(&token.buffer).ok_or(ERR_DMABUF_MAPPING)?;
        if entry.handle.generation != token.generation {
            return Err(ERR_DMABUF_MAPPING);
        }
        if entry.owner != ctx {
            return Err(ERR_DMABUF_CTX);
        }
        let record = entry.mappings.get(&device).ok_or(ERR_DMABUF_MAPPING)?;
        if record.token != token {
            return Err(ERR_DMABUF_MAPPING);
        }
        Ok(DeviceMapping {
            device,
            kind: dev.kind,
            device_addr: record.device_addr,
            len: record.len,
            stride: record.stride,
            access: record.access,
        })
    }

    fn sync_range(
        &mut self,
        ctx: ContextId,
        handle: DmaBufHandle,
        offset: u64,
        len: u64,
        for_device: bool,
    ) -> Result<()> {
        let size = {
            let entry = self.entries.get(&handle.id).ok_or(ERR_DMABUF_STALE)?;
            if entry.handle.generation != handle.generation {
                return Err(ERR_DMABUF_STALE);
            }
            if entry.owner != ctx {
                return Err(ERR_DMABUF_CTX);
            }
            entry.size
        };
        if len == 0 {
            return Err(ERR_DMABUF_RANGE);
        }
        let end = offset.checked_add(len).ok_or(ERR_DMABUF_RANGE)?;
        if end > size {
            return Err(ERR_DMABUF_RANGE);
        }
        if let Some(cache) = self.cache.as_deref_mut() {
            if for_device {
                cache.sync_for_device(handle, offset, len)?;
            } else {
                cache.sync_for_cpu(handle, offset, len)?;
            }
        }
        let entry = self.entries.get_mut(&handle.id).ok_or(ERR_DMABUF_STALE)?;
        if for_device {
            entry.cache.for_device += 1;
            self.stats.cache_for_device += 1;
        } else {
            entry.cache.for_cpu += 1;
            self.stats.cache_for_cpu += 1;
        }
        Ok(())
    }

    pub fn sync_for_device(
        &mut self,
        ctx: ContextId,
        handle: DmaBufHandle,
        offset: u64,
        len: u64,
    ) -> Result<()> {
        self.sync_range(ctx, handle, offset, len, true)
    }

    pub fn sync_for_cpu(
        &mut self,
        ctx: ContextId,
        handle: DmaBufHandle,
        offset: u64,
        len: u64,
    ) -> Result<()> {
        self.sync_range(ctx, handle, offset, len, false)
    }

    pub fn mark_gpu_write(
        &mut self,
        ctx: ContextId,
        handle: DmaBufHandle,
        fence: FenceId,
    ) -> Result<()> {
        let entry = self.entry_mut(ctx, handle)?;
        if entry.fences.display_release.is_some_and(|f| f.phase == FencePhase::Pending) {
            return Err(ERR_DMABUF_RELEASE_PENDING);
        }
        if entry.fences.gpu_completion.is_some_and(|f| f.phase == FencePhase::Pending) {
            return Err(ERR_DMABUF_OUT_PENDING);
        }
        entry.fences.gpu_completion = Some(FenceStatus { fence, phase: FencePhase::Pending });
        Ok(())
    }

    pub fn signal_gpu_complete(
        &mut self,
        ctx: ContextId,
        handle: DmaBufHandle,
        fence: FenceId,
    ) -> Result<()> {
        let entry = self.entry_mut(ctx, handle)?;
        match entry.fences.gpu_completion {
            Some(status) if status.fence == fence && status.phase == FencePhase::Pending => {
                entry.fences.gpu_completion =
                    Some(FenceStatus { fence, phase: FencePhase::Signaled });
                Ok(())
            }
            _ => Err(ERR_DMABUF_FENCE_ORDER),
        }
    }

    pub fn abort_gpu_write(&mut self, ctx: ContextId, handle: DmaBufHandle) -> Result<()> {
        let entry = self.entry_mut(ctx, handle)?;
        match entry.fences.gpu_completion {
            Some(status) if status.phase == FencePhase::Pending => {
                entry.fences.gpu_completion = None;
                Ok(())
            }
            _ => Err(ERR_DMABUF_FENCE_ORDER),
        }
    }

    pub fn acquire_scanout(
        &mut self,
        ctx: ContextId,
        handle: DmaBufHandle,
        release_fence: FenceId,
    ) -> Result<()> {
        let entry = self.entry_mut(ctx, handle)?;
        if entry.fences.gpu_completion.is_some_and(|f| f.phase == FencePhase::Pending) {
            return Err(ERR_DMABUF_OUT_PENDING);
        }
        if entry.fences.display_release.is_some_and(|f| f.phase == FencePhase::Pending) {
            return Err(ERR_DMABUF_RELEASE_PENDING);
        }
        entry.fences.display_release =
            Some(FenceStatus { fence: release_fence, phase: FencePhase::Pending });
        Ok(())
    }

    pub fn signal_scanout_release(
        &mut self,
        ctx: ContextId,
        handle: DmaBufHandle,
        fence: FenceId,
    ) -> Result<()> {
        let entry = self.entry_mut(ctx, handle)?;
        match entry.fences.display_release {
            Some(status) if status.fence == fence && status.phase == FencePhase::Pending => {
                entry.fences.display_release =
                    Some(FenceStatus { fence, phase: FencePhase::Signaled });
                Ok(())
            }
            _ => Err(ERR_DMABUF_FENCE_ORDER),
        }
    }

    pub fn cancel_scanout(&mut self, ctx: ContextId, handle: DmaBufHandle) -> Result<()> {
        let entry = self.entry_mut(ctx, handle)?;
        match entry.fences.display_release {
            Some(status) if status.phase == FencePhase::Pending => {
                entry.fences.display_release = None;
                Ok(())
            }
            _ => Err(ERR_DMABUF_FENCE_ORDER),
        }
    }

    pub fn is_reusable(&self, ctx: ContextId, handle: DmaBufHandle) -> Result<bool> {
        let entry = self.entry(ctx, handle)?;
        let gpu_pending =
            entry.fences.gpu_completion.is_some_and(|f| f.phase == FencePhase::Pending);
        let release_pending =
            entry.fences.display_release.is_some_and(|f| f.phase == FencePhase::Pending);
        Ok(!gpu_pending && !release_pending)
    }

    pub fn info(&self, ctx: ContextId, handle: DmaBufHandle) -> Result<DmaBufInfo> {
        let entry = self.entry(ctx, handle)?;
        Ok(DmaBufInfo {
            handle: entry.handle,
            owner: entry.owner,
            width: entry.width,
            height: entry.height,
            stride: entry.stride,
            size: entry.size,
            format: entry.format,
            handle_refs: entry.handle_refs,
            mapping_count: entry.mappings.len(),
            fences: entry.fences,
            cache: entry.cache,
        })
    }

    pub fn fence_state(&self, ctx: ContextId, handle: DmaBufHandle) -> Result<BufferFenceState> {
        Ok(self.entry(ctx, handle)?.fences)
    }

    pub fn cache_counters(
        &self,
        ctx: ContextId,
        handle: DmaBufHandle,
    ) -> Result<CacheSyncCounters> {
        Ok(self.entry(ctx, handle)?.cache)
    }

    pub fn stats(&self) -> DmaBufStats {
        let mut stats = self.stats;
        stats.live_buffers = self.entries.len();
        stats.live_bytes = self.live_bytes;
        stats.devices = self.devices.len();
        stats
    }

    pub fn buffer_count(&self) -> usize {
        self.entries.len()
    }

    pub fn total_bytes(&self) -> u64 {
        self.live_bytes
    }

    pub fn mapping_count(&self) -> usize {
        self.entries.values().map(|e| e.mappings.len()).sum()
    }

    pub fn device_count(&self) -> usize {
        self.devices.len()
    }
}

impl Default for DmaBufRegistry {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for DmaBufRegistry {
    fn drop(&mut self) {
        self.entries.clear();
        self.devices.clear();
        self.cache = None;
        self.live_bytes = 0;
    }
}
