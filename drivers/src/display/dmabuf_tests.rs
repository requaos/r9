//! Host tests for the portable dma-buf ownership core.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::{Cell, RefCell};
use port::Result;
use std::rc::Rc;

use super::dmabuf::*;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncKind {
    ForDevice,
    ForCpu,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct SyncCall {
    kind: SyncKind,
    handle: DmaBufHandle,
    offset: u64,
    len: u64,
}

#[derive(Default)]
struct SyncShared {
    calls: RefCell<Vec<SyncCall>>,
    fail: Cell<bool>,
}

struct MockCacheSync {
    shared: Rc<SyncShared>,
    drops: Rc<Cell<u32>>,
}

impl MockCacheSync {
    fn new(shared: &Rc<SyncShared>, drops: &Rc<Cell<u32>>) -> Self {
        Self { shared: shared.clone(), drops: drops.clone() }
    }
}

impl Drop for MockCacheSync {
    fn drop(&mut self) {
        self.drops.set(self.drops.get() + 1);
    }
}

impl CacheSync for MockCacheSync {
    fn sync_for_device(
        &mut self,
        handle: DmaBufHandle,
        offset: u64,
        len: u64,
    ) -> Result<()> {
        if self.shared.fail.get() {
            return Err("cache-sync: injected failure");
        }
        self.shared.calls.borrow_mut().push(SyncCall {
            kind: SyncKind::ForDevice,
            handle,
            offset,
            len,
        });
        Ok(())
    }

    fn sync_for_cpu(
        &mut self,
        handle: DmaBufHandle,
        offset: u64,
        len: u64,
    ) -> Result<()> {
        if self.shared.fail.get() {
            return Err("cache-sync: injected failure");
        }
        self.shared.calls.borrow_mut().push(SyncCall {
            kind: SyncKind::ForCpu,
            handle,
            offset,
            len,
        });
        Ok(())
    }
}

fn err<T: core::fmt::Debug>(result: Result<T>) -> &'static str {
    match result {
        Ok(v) => panic!("expected error, got {v:?}"),
        Err(e) => e,
    }
}

fn ctx(n: u32) -> ContextId {
    ContextId(n)
}

fn small_spec() -> DmaBufSpec {
    DmaBufSpec::linear_xrgb8888(64, 32)
}

fn pending_fence(id: u64) -> Option<FenceStatus> {
    Some(FenceStatus { fence: FenceId(id), phase: FencePhase::Pending })
}

fn signaled_fence(id: u64) -> Option<FenceStatus> {
    Some(FenceStatus { fence: FenceId(id), phase: FencePhase::Signaled })
}

#[test]
fn linear_xrgb8888_only_layout_and_metadata() {
    let mut reg = DmaBufRegistry::new();
    let owner = ctx(1);
    let spec = small_spec();
    assert_eq!(spec.stride, 256);
    assert_eq!(spec.size, 8192);
    let handle = reg.allocate(owner, spec).expect("linear allocation");
    let info = reg.info(owner, handle).expect("info");
    assert_eq!(info.handle, handle);
    assert_eq!(info.owner, owner);
    assert_eq!(info.width, 64);
    assert_eq!(info.height, 32);
    assert_eq!(info.stride, 256);
    assert!(info.size >= 8192);
    assert_eq!(info.size % DMABUF_PAGE_SIZE, 0);
    assert_eq!(info.format, DmaBufFormat::LINEAR_XRGB8888);
    assert_eq!(info.handle_refs, 1);
    assert_eq!(info.mapping_count, 0);
    assert_eq!(info.fences, BufferFenceState::default());
    assert_eq!(reg.buffer_count(), 1);
    assert!(reg.total_bytes() >= 8192);
    assert_eq!(reg.stats().allocations, 1);
    assert!(reg.is_reusable(owner, handle).expect("reusable"));

    // Larger stride than active row is valid; aligned allocation is preserved.
    let padded = DmaBufSpec::linear_xrgb8888_with_stride(10, 10, 64);
    let padded_handle = reg.allocate(owner, padded).expect("padded stride");
    let padded_info = reg.info(owner, padded_handle).expect("padded info");
    assert_eq!(padded_info.stride, 64);
    assert!(padded_info.size >= 640);
    assert_eq!(padded_info.size % DMABUF_PAGE_SIZE, 0);

    // Zero dimensions and bad strides/sizes are rejected.
    let mut bad = DmaBufSpec::linear_xrgb8888(0, 32);
    assert_eq!(err(reg.allocate(owner, bad)), ERR_DMABUF_SIZE);
    bad = DmaBufSpec::linear_xrgb8888(64, 0);
    assert_eq!(err(reg.allocate(owner, bad)), ERR_DMABUF_SIZE);
    bad = DmaBufSpec::linear_xrgb8888_with_stride(64, 32, 128);
    assert_eq!(err(reg.allocate(owner, bad)), ERR_DMABUF_SIZE);
    bad = DmaBufSpec::linear_xrgb8888_with_stride(64, 32, 258);
    assert_eq!(err(reg.allocate(owner, bad)), ERR_DMABUF_SIZE);
    bad = DmaBufSpec::linear_xrgb8888(64, 32);
    bad.size = 8191;
    assert_eq!(err(reg.allocate(owner, bad)), ERR_DMABUF_SIZE);
    bad = DmaBufSpec::linear_xrgb8888(64, 32);
    bad.size = MAX_DMABUF_BYTES + 1;
    assert_eq!(err(reg.allocate(owner, bad)), ERR_DMABUF_SIZE);

    // Only linear XRGB8888 is accepted. AFBC and tiled modifiers are explicit
    // refusals until producer/plane modifier parity is proven.
    let mut other_format = small_spec();
    other_format.format.fourcc = 0x3432_4247; // BGRA8888 / unsupported here
    assert_eq!(err(reg.allocate(owner, other_format)), ERR_DMABUF_FORMAT);
    let mut afbc = small_spec();
    afbc.format.modifier = MODIFIER_ARM_AFBC_16X16;
    assert_eq!(err(reg.allocate(owner, afbc)), ERR_DMABUF_AFBC);
    let mut tiled = small_spec();
    tiled.format.modifier = MODIFIER_TILED_UNSUPPORTED;
    assert_eq!(err(reg.allocate(owner, tiled)), ERR_DMABUF_MODIFIER);
}

#[test]
fn bounded_counts_sizes_and_total_bytes() {
    let mut reg = DmaBufRegistry::new();
    let owner = ctx(1);

    // Per-buffer size ceiling.
    let mut huge = DmaBufSpec::linear_xrgb8888(4096, 4096);
    huge.size = MAX_DMABUF_BYTES + 1;
    assert_eq!(err(reg.allocate(owner, huge)), ERR_DMABUF_SIZE);

    // Total byte ceiling: four 128 MiB buffers exhaust 512 MiB.
    let full = DmaBufSpec::linear_xrgb8888_with_stride(4096, 8192, 16384);
    assert_eq!(full.size, MAX_DMABUF_BYTES);
    let mut handles = Vec::new();
    for _ in 0..4 {
        handles.push(reg.allocate(owner, full).expect("within total bytes"));
    }
    assert_eq!(reg.total_bytes(), MAX_DMABUF_TOTAL_BYTES);
    assert_eq!(err(reg.allocate(owner, full)), ERR_DMABUF_LIMIT);
    for h in handles {
        reg.close(owner, h).expect("close big buffer");
    }
    assert_eq!(reg.buffer_count(), 0);
    assert_eq!(reg.total_bytes(), 0);

    // Buffer count ceiling.
    for _ in 0..MAX_DMABUF_COUNT {
        reg.allocate(owner, small_spec()).expect("within count limit");
    }
    assert_eq!(reg.buffer_count(), MAX_DMABUF_COUNT);
    assert_eq!(err(reg.allocate(owner, small_spec())), ERR_DMABUF_LIMIT);

    // Device count and per-buffer mapping count ceilings.
    let mut dev_reg = DmaBufRegistry::new();
    let mut devices = Vec::new();
    for _ in 0..MAX_DEVICES {
        devices.push(dev_reg.register_device(DeviceKind::MaliGpu, owner).expect("device"));
    }
    assert_eq!(err(dev_reg.register_device(DeviceKind::MaliGpu, owner)), ERR_DMABUF_LIMIT);

    let buf = dev_reg.allocate(owner, small_spec()).expect("buffer");
    for &device in devices.iter().take(MAX_MAPPINGS_PER_BUFFER) {
        dev_reg.map(owner, device, buf, MappingAccess::ReadWrite).expect("mapping");
    }
    assert_eq!(
        err(dev_reg.map(
            owner,
            devices[MAX_MAPPINGS_PER_BUFFER],
            buf,
            MappingAccess::ReadWrite
        )),
        ERR_DMABUF_LIMIT
    );
}

#[test]
fn mapping_isolation_mali_vs_vop2_and_opaque_tokens() {
    let mut reg = DmaBufRegistry::new();
    let owner = ctx(1);
    let mali = reg.register_device(DeviceKind::MaliGpu, owner).expect("mali device");
    let vop2 = reg.register_device(DeviceKind::Vop2Display, owner).expect("vop2 device");
    assert_ne!(mali, vop2);
    assert_eq!(reg.device_count(), 2);
    let handle = reg.allocate(owner, small_spec()).expect("buffer");

    let mali_token =
        reg.map(owner, mali, handle, MappingAccess::ReadWrite).expect("mali mapping");
    let vop2_token =
        reg.map(owner, vop2, handle, MappingAccess::ReadOnly).expect("vop2 mapping");
    assert_ne!(mali_token, vop2_token);
    assert_eq!(reg.mapping_count(), 2);
    assert_eq!(reg.info(owner, handle).expect("info").mapping_count, 2);

    let mali_map = reg.translate(owner, mali, mali_token).expect("translate mali");
    assert_eq!(mali_map.device, mali);
    assert_eq!(mali_map.kind, DeviceKind::MaliGpu);
    assert_eq!(mali_map.access, MappingAccess::ReadWrite);
    assert_eq!(mali_map.stride, 256);
    assert!(mali_map.len >= 8192);
    assert!(mali_map.device_addr >= MALI_GPU_VA_BASE);
    assert!(mali_map.device_addr < MALI_GPU_VA_LIMIT);

    let vop2_map = reg.translate(owner, vop2, vop2_token).expect("translate vop2");
    assert_eq!(vop2_map.device, vop2);
    assert_eq!(vop2_map.kind, DeviceKind::Vop2Display);
    assert_eq!(vop2_map.access, MappingAccess::ReadOnly);
    assert!(vop2_map.device_addr >= VOP2_DISPLAY_BASE);
    assert!(vop2_map.device_addr < VOP2_DISPLAY_LIMIT);
    // Device address spaces are independent; a Mali GPU VA never leaks into
    // the VOP2 display aperture (and vice versa).
    assert_ne!(mali_map.device_addr, vop2_map.device_addr);
    assert!(vop2_map.device_addr <= u64::from(u32::MAX));

    // A mapping token is only valid for the device that created it.
    assert_eq!(err(reg.translate(owner, vop2, mali_token)), ERR_DMABUF_MAPPING);
    assert_eq!(err(reg.translate(owner, mali, vop2_token)), ERR_DMABUF_MAPPING);
    assert_eq!(err(reg.unmap(owner, mali, vop2_token)), ERR_DMABUF_MAPPING);
    assert_eq!(err(reg.map(owner, mali, handle, MappingAccess::ReadWrite)), ERR_DMABUF_MAPPED);
    assert_eq!(err(reg.map(owner, DeviceId(99), handle, MappingAccess::ReadOnly)), ERR_DMABUF_DEVICE);

    // Unmapping one device mapping leaves the other mapping live.
    reg.unmap(owner, mali, mali_token).expect("unmap mali");
    assert_eq!(err(reg.translate(owner, mali, mali_token)), ERR_DMABUF_MAPPING);
    assert_eq!(err(reg.unmap(owner, mali, mali_token)), ERR_DMABUF_MAPPING);
    let still_vop2 = reg.translate(owner, vop2, vop2_token).expect("vop2 still mapped");
    assert_eq!(still_vop2.device_addr, vop2_map.device_addr);
    assert_eq!(reg.mapping_count(), 1);
    reg.unmap(owner, vop2, vop2_token).expect("unmap vop2");
    assert_eq!(reg.mapping_count(), 0);
    assert_eq!(reg.stats().map_ops, 2);
    assert_eq!(reg.stats().unmap_ops, 2);
}

#[test]
fn cross_context_access_denied_for_handles_mappings_and_fences() {
    let mut reg = DmaBufRegistry::new();
    let owner = ctx(1);
    let intruder = ctx(2);
    let mali = reg.register_device(DeviceKind::MaliGpu, owner).expect("mali");
    let vop2 = reg.register_device(DeviceKind::Vop2Display, owner).expect("vop2");
    let foreign_device = reg.register_device(DeviceKind::Vop2Display, intruder).expect("foreign device");
    let handle = reg.allocate(owner, small_spec()).expect("buffer");
    let token = reg.map(owner, mali, handle, MappingAccess::ReadWrite).expect("mapping");

    assert_eq!(err(reg.info(intruder, handle)), ERR_DMABUF_CTX);
    assert_eq!(err(reg.export(intruder, handle)), ERR_DMABUF_CTX);
    assert_eq!(err(reg.import(intruder, handle)), ERR_DMABUF_CTX);
    assert_eq!(err(reg.close(intruder, handle)), ERR_DMABUF_CTX);
    assert_eq!(err(reg.revoke(intruder, handle)), ERR_DMABUF_CTX);
    assert_eq!(err(reg.map(intruder, vop2, handle, MappingAccess::ReadOnly)), ERR_DMABUF_CTX);
    assert_eq!(
        err(reg.map(owner, foreign_device, handle, MappingAccess::ReadOnly)),
        ERR_DMABUF_CTX
    );
    assert_eq!(err(reg.translate(intruder, mali, token)), ERR_DMABUF_CTX);
    assert_eq!(err(reg.unmap(intruder, mali, token)), ERR_DMABUF_CTX);
    assert_eq!(err(reg.sync_for_device(intruder, handle, 0, 64)), ERR_DMABUF_CTX);
    assert_eq!(err(reg.sync_for_cpu(intruder, handle, 0, 64)), ERR_DMABUF_CTX);
    assert_eq!(err(reg.mark_gpu_write(intruder, handle, FenceId(1))), ERR_DMABUF_CTX);
    assert_eq!(
        err(reg.acquire_scanout(intruder, handle, FenceId(2))),
        ERR_DMABUF_CTX
    );
    assert_eq!(err(reg.is_reusable(intruder, handle)), ERR_DMABUF_CTX);

    // Same-owner export/import still work and the foreign context remains
    // denied after legitimate reference changes.
    let exported = reg.export(owner, handle).expect("export");
    let imported = reg.import(owner, handle).expect("import");
    assert_eq!(exported, handle);
    assert_eq!(imported, handle);
    assert_eq!(reg.info(owner, handle).expect("info").handle_refs, 3);
    assert_eq!(err(reg.info(intruder, handle)), ERR_DMABUF_CTX);

    // A revoked buffer rejects all access as stale without leaking state.
    reg.revoke(owner, handle).expect("revoke");
    assert_eq!(err(reg.info(intruder, handle)), ERR_DMABUF_STALE);
    assert_eq!(err(reg.info(owner, handle)), ERR_DMABUF_STALE);
}

#[test]
fn refcounts_export_import_close_revoke_and_generation_checks() {
    let mut reg = DmaBufRegistry::new();
    let owner = ctx(1);
    let mali = reg.register_device(DeviceKind::MaliGpu, owner).expect("mali");
    let handle = reg.allocate(owner, small_spec()).expect("buffer");
    let token = reg.map(owner, mali, handle, MappingAccess::ReadOnly).expect("mapping");

    let h2 = reg.export(owner, handle).expect("export");
    let h3 = reg.import(owner, handle).expect("import");
    assert_eq!(reg.info(owner, handle).expect("info").handle_refs, 3);

    // Forged generation is rejected as stale/use-after-free.
    let forged = DmaBufHandle::new(handle.id, handle.generation.wrapping_add(1));
    assert_eq!(err(reg.info(owner, forged)), ERR_DMABUF_STALE);
    assert_eq!(err(reg.export(owner, forged)), ERR_DMABUF_STALE);
    assert_eq!(err(reg.map(owner, mali, forged, MappingAccess::ReadOnly)), ERR_DMABUF_STALE);

    reg.close(owner, h2).expect("close exported");
    assert_eq!(reg.info(owner, handle).expect("info").handle_refs, 2);
    assert_eq!(reg.buffer_count(), 1);
    reg.close(owner, handle).expect("close original");
    assert_eq!(reg.info(owner, handle).expect("info").handle_refs, 1);
    assert_eq!(reg.buffer_count(), 1);

    // Last close releases the buffer and invalidates all mappings.
    reg.close(owner, h3).expect("close last");
    assert_eq!(reg.buffer_count(), 0);
    assert_eq!(reg.mapping_count(), 0);
    assert_eq!(reg.stats().frees, 1);
    assert_eq!(err(reg.info(owner, h3)), ERR_DMABUF_STALE);
    assert_eq!(err(reg.translate(owner, mali, token)), ERR_DMABUF_MAPPING);
    assert_eq!(err(reg.unmap(owner, mali, token)), ERR_DMABUF_MAPPING);

    // Revoke tears down live refs and mappings immediately.
    let h4 = reg.allocate(owner, small_spec()).expect("buffer 2");
    let t4 = reg.map(owner, mali, h4, MappingAccess::ReadOnly).expect("mapping 2");
    let _ref = reg.export(owner, h4).expect("export 2");
    reg.revoke(owner, h4).expect("revoke");
    assert_eq!(reg.buffer_count(), 0);
    assert_eq!(reg.mapping_count(), 0);
    assert_eq!(reg.total_bytes(), 0);
    assert_eq!(reg.stats().revokes, 1);
    assert_eq!(err(reg.info(owner, h4)), ERR_DMABUF_STALE);
    assert_eq!(err(reg.translate(owner, mali, t4)), ERR_DMABUF_MAPPING);
    assert_eq!(err(reg.revoke(owner, h4)), ERR_DMABUF_STALE);

    // A new allocation gets a fresh id/generation; the revoked handle stays dead.
    let h5 = reg.allocate(owner, small_spec()).expect("buffer 3");
    assert_ne!(h5.id, h4.id);
    assert_eq!(err(reg.info(owner, h4)), ERR_DMABUF_STALE);
    assert!(reg.info(owner, h5).is_ok());
}

#[test]
fn fence_ordering_and_buffer_reuse_blocked_until_release() {
    let mut reg = DmaBufRegistry::new();
    let owner = ctx(1);
    let handle = reg.allocate(owner, small_spec()).expect("buffer");

    reg.mark_gpu_write(owner, handle, FenceId(1)).expect("mark gpu write");
    let st = reg.fence_state(owner, handle).expect("fence state");
    assert_eq!(st.gpu_completion, pending_fence(1));
    assert_eq!(st.display_release, None);
    assert!(!reg.is_reusable(owner, handle).expect("reusable false"));

    // Reuse while GPU work is pending and mismatched/duplicate completion fail.
    assert_eq!(err(reg.mark_gpu_write(owner, handle, FenceId(2))), ERR_DMABUF_OUT_PENDING);
    assert_eq!(err(reg.acquire_scanout(owner, handle, FenceId(10))), ERR_DMABUF_OUT_PENDING);
    assert_eq!(err(reg.signal_gpu_complete(owner, handle, FenceId(2))), ERR_DMABUF_FENCE_ORDER);
    reg.signal_gpu_complete(owner, handle, FenceId(1)).expect("gpu complete");
    assert_eq!(
        reg.fence_state(owner, handle).expect("state").gpu_completion,
        signaled_fence(1)
    );
    assert_eq!(err(reg.signal_gpu_complete(owner, handle, FenceId(1))), ERR_DMABUF_FENCE_ORDER);

    // Display acquire demands a release fence; reuse/overwrite is blocked until
    // the display signals release.
    reg.acquire_scanout(owner, handle, FenceId(10)).expect("scanout acquire");
    assert_eq!(reg.fence_state(owner, handle).expect("state").display_release, pending_fence(10));
    assert!(!reg.is_reusable(owner, handle).expect("busy display"));
    assert_eq!(err(reg.acquire_scanout(owner, handle, FenceId(11))), ERR_DMABUF_RELEASE_PENDING);
    assert_eq!(err(reg.mark_gpu_write(owner, handle, FenceId(2))), ERR_DMABUF_RELEASE_PENDING);
    assert_eq!(err(reg.signal_scanout_release(owner, handle, FenceId(11))), ERR_DMABUF_FENCE_ORDER);
    assert!(!reg.is_reusable(owner, handle).expect("still busy display"));
    reg.signal_scanout_release(owner, handle, FenceId(10)).expect("release 10");
    assert_eq!(
        reg.fence_state(owner, handle).expect("state").display_release,
        signaled_fence(10)
    );
    assert!(reg.is_reusable(owner, handle).expect("reusable after release"));
    assert_eq!(err(reg.signal_scanout_release(owner, handle, FenceId(10))), ERR_DMABUF_FENCE_ORDER);
}

#[test]
fn fence_release_then_reuse_cycle_and_abort_paths() {
    let mut reg = DmaBufRegistry::new();
    let owner = ctx(1);
    let handle = reg.allocate(owner, small_spec()).expect("buffer");

    reg.mark_gpu_write(owner, handle, FenceId(1)).expect("gpu write 1");
    reg.signal_gpu_complete(owner, handle, FenceId(1)).expect("gpu complete 1");
    reg.acquire_scanout(owner, handle, FenceId(10)).expect("scanout 10");
    assert_eq!(err(reg.mark_gpu_write(owner, handle, FenceId(2))), ERR_DMABUF_RELEASE_PENDING);
    reg.signal_scanout_release(owner, handle, FenceId(10)).expect("release 10");
    let state = reg.fence_state(owner, handle).expect("state");
    assert_eq!(state.display_release, signaled_fence(10));
    assert!(reg.is_reusable(owner, handle).expect("reusable after release"));

    // CPU-rendered buffer goes straight to scanout without a GPU fence.
    let cpu_buf = reg.allocate(owner, small_spec()).expect("cpu buffer");
    reg.acquire_scanout(owner, cpu_buf, FenceId(20)).expect("cpu scanout");
    assert_eq!(reg.fence_state(owner, cpu_buf).expect("state").gpu_completion, None);
    reg.signal_scanout_release(owner, cpu_buf, FenceId(20)).expect("cpu release");

    // GPU completion abort cancels pending work on reset without signaling it.
    reg.mark_gpu_write(owner, handle, FenceId(2)).expect("gpu write 2");
    reg.abort_gpu_write(owner, handle).expect("abort");
    assert_eq!(reg.fence_state(owner, handle).expect("state").gpu_completion, None);
    assert!(reg.is_reusable(owner, handle).expect("reusable after abort"));
    assert_eq!(err(reg.abort_gpu_write(owner, handle)), ERR_DMABUF_FENCE_ORDER);

    // Scanout cancel clears a queued-but-never-displayed release fence.
    reg.acquire_scanout(owner, cpu_buf, FenceId(21)).expect("cpu scanout 2");
    reg.cancel_scanout(owner, cpu_buf).expect("cancel scanout");
    assert_eq!(reg.fence_state(owner, cpu_buf).expect("state").display_release, None);
    assert!(reg.is_reusable(owner, cpu_buf).expect("reusable after cancel"));

    // A new GPU write replaces a previously signaled GPU completion fence.
    reg.mark_gpu_write(owner, handle, FenceId(3)).expect("gpu write 3");
    assert_eq!(
        reg.fence_state(owner, handle).expect("state").gpu_completion,
        pending_fence(3)
    );
}

#[test]
fn cache_sync_hooks_and_counters_per_range() {
    let shared = Rc::new(SyncShared::default());
    let drops = Rc::new(Cell::new(0));
    let mut reg = DmaBufRegistry::with_cache_sync(Box::new(MockCacheSync::new(&shared, &drops)));
    let owner = ctx(1);
    let handle = reg.allocate(owner, small_spec()).expect("buffer");

    reg.sync_for_device(owner, handle, 16, 64).expect("sync device");
    reg.sync_for_device(owner, handle, 0, 128).expect("sync device 2");
    reg.sync_for_cpu(owner, handle, 32, 256).expect("sync cpu");
    let calls = shared.calls.borrow().clone();
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0], SyncCall { kind: SyncKind::ForDevice, handle, offset: 16, len: 64 });
    assert_eq!(calls[1], SyncCall { kind: SyncKind::ForDevice, handle, offset: 0, len: 128 });
    assert_eq!(calls[2], SyncCall { kind: SyncKind::ForCpu, handle, offset: 32, len: 256 });

    let counters = reg.cache_counters(owner, handle).expect("counters");
    assert_eq!(counters, CacheSyncCounters { for_device: 2, for_cpu: 1 });
    let stats = reg.stats();
    assert_eq!(stats.cache_for_device, 2);
    assert_eq!(stats.cache_for_cpu, 1);

    // Ranges and handles are validated before invoking the hook.
    assert_eq!(err(reg.sync_for_device(owner, handle, 0, 0)), ERR_DMABUF_RANGE);
    assert_eq!(
        err(reg.sync_for_device(owner, handle, u64::MAX, 1)),
        ERR_DMABUF_RANGE
    );
    let info = reg.info(owner, handle).expect("info");
    assert_eq!(err(reg.sync_for_cpu(owner, handle, info.size - 4, 8)), ERR_DMABUF_RANGE);
    let forged = DmaBufHandle::new(handle.id, handle.generation + 1);
    assert_eq!(err(reg.sync_for_device(owner, forged, 0, 4)), ERR_DMABUF_STALE);
    assert_eq!(shared.calls.borrow().len(), 3);

    // Hook failure propagates and does not increment success counters.
    shared.fail.set(true);
    assert_eq!(err(reg.sync_for_device(owner, handle, 0, 4)), "cache-sync: injected failure");
    assert_eq!(reg.cache_counters(owner, handle).expect("counters").for_device, 2);
    shared.fail.set(false);
    assert_eq!(shared.calls.borrow().len(), 3);
}

#[test]
fn drop_and_revoke_cleanup_releases_mappings_and_cache_hook() {
    let drops = Rc::new(Cell::new(0));
    {
        let shared = Rc::new(SyncShared::default());
        let mut reg =
            DmaBufRegistry::with_cache_sync(Box::new(MockCacheSync::new(&shared, &drops)));
        let owner = ctx(1);
        let mali = reg.register_device(DeviceKind::MaliGpu, owner).expect("mali");
        let vop2 = reg.register_device(DeviceKind::Vop2Display, owner).expect("vop2");
        let handle = reg.allocate(owner, small_spec()).expect("buffer");
        let m = reg.map(owner, mali, handle, MappingAccess::ReadWrite).expect("m");
        let v = reg.map(owner, vop2, handle, MappingAccess::ReadOnly).expect("v");
        assert_eq!(reg.mapping_count(), 2);
        reg.sync_for_device(owner, handle, 0, 64).expect("sync");
        reg.revoke(owner, handle).expect("revoke");
        assert_eq!(reg.mapping_count(), 0);
        assert_eq!(reg.buffer_count(), 0);
        assert_eq!(reg.total_bytes(), 0);
        assert_eq!(err(reg.translate(owner, mali, m)), ERR_DMABUF_MAPPING);
        assert_eq!(err(reg.translate(owner, vop2, v)), ERR_DMABUF_MAPPING);
        // Registry drop must drop the cache hook and release all state.
    }
    assert_eq!(drops.get(), 1);
}
