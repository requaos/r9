//! Portable present queue/swapchain core: GPU completion fences into atomic
//! full-frame page flips, double/triple buffering, scheduling/diagnostic
//! damage helpers, software cursor helpers and CPU-rendered recovery.
//!
//! The VOP2 integration adapter note lives on [`FlipTarget`]: this core keeps
//! the existing `Vop2Display` scanout path unchanged and only consumes the
//! translated VOP2 display-address mapping, never a Mali GPU virtual address.
//!
//! Hardware-pending: host mocks prove FIFO GPU-fence gating, atomic-flip
//! ordering, release-fence reuse blocking, triple-buffer rotation, resize,
//! CPU recovery and cache-sync call accounting.  Real 1080p60 vblank IRQ
//! timing, VOP2 register programming, HDMI link stability, Mali completion
//! fences, CPU-readback cache correctness under memory pressure and physical
//! recovery behavior still require Orange Pi 5 Pro evidence.

#![forbid(unsafe_code)]

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use port::devdraw::{Framebuffer2D, Rect};
use port::Result;

use super::dmabuf::*;

pub const MIN_SWAPCHAIN_BUFFERS: usize = 2;
pub const MAX_SWAPCHAIN_BUFFERS: usize = 3;
pub const MAX_DAMAGE_RECTS: usize = 16;
pub const DEFAULT_GPU_TIMEOUT_NS: u64 = 100_000_000;
pub const MAX_DISPLAY_WIDTH: u32 = 4096;
pub const MAX_DISPLAY_HEIGHT: u32 = 2304;

pub const ERR_PRESENT_MODE: &str = "present: invalid display mode";
pub const ERR_PRESENT_BUFFERING: &str = "present: buffering must be double (2) or triple (3)";
pub const ERR_PRESENT_NO_BUFFER: &str =
    "present: no free buffer (still displayed or release pending)";
pub const ERR_PRESENT_UNKNOWN_BUFFER: &str = "present: buffer is not part of this swapchain";
pub const ERR_PRESENT_NOT_ACQUIRED: &str = "present: buffer was not acquired before submit";
pub const ERR_PRESENT_BUFFER_BUSY: &str = "present: buffer reuse rejected before release";
pub const ERR_PRESENT_GPU_RECOVERY: &str = "present: GPU path disabled during CPU recovery";
pub const ERR_PRESENT_GPU_TIMEOUT: &str = "present: GPU completion fence timeout";
pub const ERR_PRESENT_RESIZE_BUSY: &str = "present: resize requires a quiescent present queue";
pub const ERR_PRESENT_VBLANK_ORDER: &str = "present: non-monotonic vblank timestamp or sequence";
pub const ERR_PRESENT_CURSOR: &str = "present: invalid software cursor image";
pub const ERR_PRESENT_QUEUE_FULL: &str = "present: queue depth exceeds swapchain slots";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DisplayMode {
    pub width: u32,
    pub height: u32,
    pub refresh_hz: u32,
}

impl DisplayMode {
    pub const fn new(width: u32, height: u32, refresh_hz: u32) -> Self {
        Self { width, height, refresh_hz }
    }

    pub fn validate(&self) -> Result<()> {
        if self.width == 0
            || self.height == 0
            || self.width > MAX_DISPLAY_WIDTH
            || self.height > MAX_DISPLAY_HEIGHT
            || self.refresh_hz == 0
        {
            return Err(ERR_PRESENT_MODE);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Buffering {
    Double,
    Triple,
}

impl Buffering {
    pub const fn buffers(self) -> usize {
        match self {
            Self::Double => 2,
            Self::Triple => 3,
        }
    }

    pub fn from_count(count: usize) -> Result<Self> {
        match count {
            2 => Ok(Self::Double),
            3 => Ok(Self::Triple),
            _ => Err(ERR_PRESENT_BUFFERING),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentPath {
    Gpu,
    CpuRecovery,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryReason {
    GpuInitFailed,
    GpuReset,
    FenceTimeout,
    Explicit,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SubmitOutcome {
    PendingGpu,
    Ready,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SlotState {
    Free,
    Acquired,
    Submitted,
    Ready,
    Queued,
    Front,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SlotInfo {
    pub index: usize,
    pub handle: DmaBufHandle,
    pub state: SlotState,
    pub display_addr: u64,
    pub release_fence: Option<FenceId>,
}

#[derive(Clone, Debug)]
pub struct FrameSubmission {
    pub buffer: DmaBufHandle,
    pub gpu_fence: Option<FenceId>,
    pub out_fence: Option<FenceId>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FlipSurface {
    pub handle: DmaBufHandle,
    pub mapping: MappingToken,
    pub display_addr: u64,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TargetVblank {
    pub sequence: u32,
    pub timestamp_ns: u64,
    pub displayed: Option<FlipSurface>,
    pub released: Option<FlipSurface>,
    pub out_fence: Option<FenceId>,
}

/// Atomic display target seam.
///
/// Every `queue_flip` presents the complete surface described by
/// [`FlipSurface`] as a full frame; no partial damage rectangles are passed or
/// consumed.
///
/// VOP2 integration note: `Vop2Display::queue_flip(target_phys, fb, mem,
/// out_fence, now_ns)` maps to `queue_flip` with `surface.display_addr`
/// set from the VOP2 display device mapping (never a Mali GPU VA), and
/// `Vop2Display::handle_vblank`'s `displayed_phys`/`released_phys`/`out_fence`
/// map to [`TargetVblank`]. `release` corresponds to cancelling a pending flip
/// or disabling the target during mode set/recovery. The platform adapter owns
/// that translation so the existing VOP2 path semantics stay intact.
pub trait FlipTarget {
    fn set_mode(&mut self, mode: DisplayMode) -> Result<()>;
    fn queue_flip(&mut self, surface: FlipSurface, out_fence: Option<FenceId>) -> Result<()>;
    fn vblank(&mut self, timestamp_ns: u64) -> Result<Option<TargetVblank>>;
    fn release(&mut self) -> Result<()>;
    fn has_pending_flip(&self) -> bool;
}

pub trait GpuFenceSource {
    fn poll(&mut self, fence: FenceId) -> Result<bool>;
    fn wait(&mut self, fence: FenceId) -> Result<()>;
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentEvent {
    pub sequence: u32,
    pub timestamp_ns: u64,
    pub displayed: Option<DmaBufHandle>,
    pub released: Option<DmaBufHandle>,
    pub out_fence: Option<FenceId>,
    pub flipped: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PumpReport {
    pub gpu_polls: u32,
    pub gpu_completed: u32,
    pub flips_queued: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PresentStats {
    pub submitted: u64,
    pub gpu_frames: u64,
    pub cpu_frames: u64,
    pub flips_queued: u64,
    pub vblanks: u64,
    pub frames_displayed: u64,
    pub buffers_released: u64,
    pub gpu_polls: u64,
    pub gpu_waits: u64,
    pub gpu_completed: u64,
    pub recoveries: u64,
    pub dropped_on_recovery: u64,
    pub resizes: u64,
    pub reuse_rejected: u64,
    pub out_fences_completed: u64,
    pub max_queued_gpu: usize,
    pub max_ready: usize,
    pub max_outstanding: usize,
}

#[derive(Clone, Copy, Debug)]
struct SwapSlot {
    handle: DmaBufHandle,
    gpu_mapping: MappingToken,
    display_mapping: MappingToken,
    display_addr: u64,
    release_fence: Option<FenceId>,
    state: SlotState,
}

#[derive(Clone, Copy, Debug)]
struct InFlightFlip {
    slot: usize,
}

#[derive(Clone, Debug)]
struct PendingGpuFrame {
    slot: usize,
    handle: DmaBufHandle,
    seq: u64,
    fence: FenceId,
    out_fence: Option<FenceId>,
    submitted_at_ns: u64,
}

#[derive(Clone, Debug)]
struct ReadyFrame {
    slot: usize,
    handle: DmaBufHandle,
    seq: u64,
    out_fence: Option<FenceId>,
}

pub struct PresentQueue {
    owner: ContextId,
    registry: DmaBufRegistry,
    gpu_device: DeviceId,
    display_device: DeviceId,
    mode: DisplayMode,
    buffering: Buffering,
    slots: Vec<SwapSlot>,
    front_slot: Option<usize>,
    flip_in_flight: Option<InFlightFlip>,
    pending_gpu: VecDeque<PendingGpuFrame>,
    ready: VecDeque<ReadyFrame>,
    path: PresentPath,
    last_recovery_reason: Option<RecoveryReason>,
    gpu_timeout_ns: u64,
    vblank_seq: u32,
    last_vblank_ns: u64,
    next_submit_seq: u64,
    next_release_fence: u64,
    last_out_fence: Option<FenceId>,
    stats: PresentStats,
}

fn stride_for_width(width: u32) -> Result<u32> {
    let row = width.checked_mul(4).ok_or(ERR_PRESENT_MODE)?;
    let aligned = row.checked_add(63).ok_or(ERR_PRESENT_MODE)? & !63;
    Ok(aligned)
}

fn teardown_slots(
    registry: &mut DmaBufRegistry,
    owner: ContextId,
    gpu_device: DeviceId,
    display_device: DeviceId,
    slots: Vec<SwapSlot>,
) {
    for slot in slots.into_iter().rev() {
        let _ = registry.unmap(owner, display_device, slot.display_mapping);
        let _ = registry.unmap(owner, gpu_device, slot.gpu_mapping);
        let _ = registry.close(owner, slot.handle);
    }
}

fn allocate_slots(
    registry: &mut DmaBufRegistry,
    owner: ContextId,
    gpu_device: DeviceId,
    display_device: DeviceId,
    mode: DisplayMode,
    buffering: Buffering,
) -> Result<Vec<SwapSlot>> {
    mode.validate()?;
    let stride = stride_for_width(mode.width)?;
    let spec = DmaBufSpec::linear_xrgb8888_with_stride(mode.width, mode.height, stride);
    let mut slots = Vec::new();
    for _ in 0..buffering.buffers() {
        let handle = match registry.allocate(owner, spec) {
            Ok(h) => h,
            Err(e) => {
                teardown_slots(registry, owner, gpu_device, display_device, slots);
                return Err(e);
            }
        };
        let gpu_mapping = match registry.map(owner, gpu_device, handle, MappingAccess::ReadWrite) {
            Ok(t) => t,
            Err(e) => {
                let _ = registry.close(owner, handle);
                teardown_slots(registry, owner, gpu_device, display_device, slots);
                return Err(e);
            }
        };
        let display_mapping =
            match registry.map(owner, display_device, handle, MappingAccess::ReadOnly) {
                Ok(t) => t,
                Err(e) => {
                    let _ = registry.unmap(owner, gpu_device, gpu_mapping);
                    let _ = registry.close(owner, handle);
                    teardown_slots(registry, owner, gpu_device, display_device, slots);
                    return Err(e);
                }
            };
        let mapped = match registry.translate(owner, display_device, display_mapping) {
            Ok(m) => m,
            Err(e) => {
                let _ = registry.unmap(owner, display_device, display_mapping);
                let _ = registry.unmap(owner, gpu_device, gpu_mapping);
                let _ = registry.close(owner, handle);
                teardown_slots(registry, owner, gpu_device, display_device, slots);
                return Err(e);
            }
        };
        slots.push(SwapSlot {
            handle,
            gpu_mapping,
            display_mapping,
            display_addr: mapped.device_addr,
            release_fence: None,
            state: SlotState::Free,
        });
    }
    Ok(slots)
}

impl PresentQueue {
    pub fn new(owner: ContextId, mode: DisplayMode, buffering: Buffering) -> Result<Self> {
        Self::with_registry(owner, mode, buffering, DmaBufRegistry::new())
    }

    pub fn with_cache_sync(
        owner: ContextId,
        mode: DisplayMode,
        buffering: Buffering,
        cache: Box<dyn CacheSync>,
    ) -> Result<Self> {
        Self::with_registry(owner, mode, buffering, DmaBufRegistry::with_cache_sync(cache))
    }

    fn with_registry(
        owner: ContextId,
        mode: DisplayMode,
        buffering: Buffering,
        mut registry: DmaBufRegistry,
    ) -> Result<Self> {
        mode.validate()?;
        let gpu_device = registry.register_device(DeviceKind::MaliGpu, owner)?;
        let display_device = registry.register_device(DeviceKind::Vop2Display, owner)?;
        let slots =
            allocate_slots(&mut registry, owner, gpu_device, display_device, mode, buffering)?;
        Ok(Self {
            owner,
            registry,
            gpu_device,
            display_device,
            mode,
            buffering,
            slots,
            front_slot: None,
            flip_in_flight: None,
            pending_gpu: VecDeque::new(),
            ready: VecDeque::new(),
            path: PresentPath::Gpu,
            last_recovery_reason: None,
            gpu_timeout_ns: DEFAULT_GPU_TIMEOUT_NS,
            vblank_seq: 0,
            last_vblank_ns: 0,
            next_submit_seq: 1,
            next_release_fence: 1,
            last_out_fence: None,
            stats: PresentStats::default(),
        })
    }

    pub fn registry(&self) -> &DmaBufRegistry {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut DmaBufRegistry {
        &mut self.registry
    }

    pub fn owner_context(&self) -> ContextId {
        self.owner
    }

    pub fn gpu_device(&self) -> DeviceId {
        self.gpu_device
    }

    pub fn display_device(&self) -> DeviceId {
        self.display_device
    }

    pub fn mode(&self) -> DisplayMode {
        self.mode
    }

    pub fn buffering(&self) -> Buffering {
        self.buffering
    }

    pub fn path(&self) -> PresentPath {
        self.path
    }

    pub fn last_recovery_reason(&self) -> Option<RecoveryReason> {
        self.last_recovery_reason
    }

    pub fn vblank_sequence(&self) -> u32 {
        self.vblank_seq
    }

    pub fn last_vblank_ns(&self) -> u64 {
        self.last_vblank_ns
    }

    pub fn last_out_fence(&self) -> Option<FenceId> {
        self.last_out_fence
    }

    pub fn stats(&self) -> PresentStats {
        self.stats
    }

    pub fn front_handle(&self) -> Option<DmaBufHandle> {
        self.front_slot.and_then(|idx| self.slots.get(idx).map(|s| s.handle))
    }

    pub fn queued_handle(&self) -> Option<DmaBufHandle> {
        self.flip_in_flight.and_then(|f| self.slots.get(f.slot).map(|s| s.handle))
    }

    pub fn slot_info(&self, index: usize) -> Option<SlotInfo> {
        self.slots.get(index).map(|s| SlotInfo {
            index,
            handle: s.handle,
            state: s.state,
            display_addr: s.display_addr,
            release_fence: s.release_fence,
        })
    }

    pub fn pending_gpu_len(&self) -> usize {
        self.pending_gpu.len()
    }

    pub fn ready_len(&self) -> usize {
        self.ready.len()
    }

    /// Frames awaiting GPU completion or a display slot (bounded by slots).
    pub fn outstanding_len(&self) -> usize {
        self.pending_gpu.len() + self.ready.len()
    }

    /// Maximum outstanding frames the swapchain can hold (2 or 3 slots).
    pub fn queue_capacity(&self) -> usize {
        self.slots.len()
    }

    pub fn flip_pending(&self) -> bool {
        self.flip_in_flight.is_some()
    }

    pub fn set_gpu_timeout_ns(&mut self, timeout_ns: u64) -> Result<()> {
        if timeout_ns == 0 {
            return Err(ERR_PRESENT_GPU_TIMEOUT);
        }
        self.gpu_timeout_ns = timeout_ns;
        Ok(())
    }

    fn slot_index_for_handle(&self, handle: DmaBufHandle) -> Option<usize> {
        self.slots.iter().position(|s| s.handle == handle)
    }

    fn record_outstanding(&mut self) {
        let outstanding = self.pending_gpu.len() + self.ready.len();
        if outstanding > self.stats.max_outstanding {
            self.stats.max_outstanding = outstanding;
        }
    }

    fn push_ready(&mut self, frame: ReadyFrame) {
        debug_assert!(
            self.pending_gpu.len() + self.ready.len() < self.slots.len(),
            "present: ready queue would exceed swapchain slot bound"
        );
        let pos = self
            .ready
            .iter()
            .position(|r| r.seq > frame.seq)
            .unwrap_or(self.ready.len());
        self.ready.insert(pos, frame);
        if self.ready.len() > self.stats.max_ready {
            self.stats.max_ready = self.ready.len();
        }
        self.record_outstanding();
    }

    pub fn acquire_buffer(&mut self) -> Result<DmaBufHandle> {
        let mut chosen = None;
        for (i, slot) in self.slots.iter().enumerate() {
            if slot.state != SlotState::Free {
                continue;
            }
            if self.registry.is_reusable(self.owner, slot.handle)? {
                chosen = Some(i);
                break;
            }
        }
        let Some(idx) = chosen else {
            self.stats.reuse_rejected += 1;
            return Err(ERR_PRESENT_NO_BUFFER);
        };
        let slot = self.slots.get_mut(idx).ok_or(ERR_PRESENT_NO_BUFFER)?;
        slot.state = SlotState::Acquired;
        slot.release_fence = None;
        Ok(slot.handle)
    }

    pub fn submit_frame(
        &mut self,
        frame: FrameSubmission,
        now_ns: u64,
    ) -> Result<SubmitOutcome> {
        let Some(idx) = self.slot_index_for_handle(frame.buffer) else {
            return Err(ERR_PRESENT_UNKNOWN_BUFFER);
        };
        match self.slots[idx].state {
            SlotState::Acquired => {}
            SlotState::Free => return Err(ERR_PRESENT_NOT_ACQUIRED),
            SlotState::Submitted | SlotState::Ready | SlotState::Queued | SlotState::Front => {
                self.stats.reuse_rejected += 1;
                return Err(ERR_PRESENT_BUFFER_BUSY);
            }
        }
        if self.outstanding_len() >= self.slots.len() {
            self.stats.reuse_rejected += 1;
            return Err(ERR_PRESENT_QUEUE_FULL);
        }
        let seq = self.next_submit_seq;
        self.next_submit_seq = self.next_submit_seq.saturating_add(1);
        if let Some(fence) = frame.gpu_fence {
            if self.path == PresentPath::CpuRecovery {
                return Err(ERR_PRESENT_GPU_RECOVERY);
            }
            self.registry.mark_gpu_write(self.owner, frame.buffer, fence)?;
            self.slots[idx].state = SlotState::Submitted;
            self.pending_gpu.push_back(PendingGpuFrame {
                slot: idx,
                handle: frame.buffer,
                seq,
                fence,
                out_fence: frame.out_fence,
                submitted_at_ns: now_ns,
            });
            self.stats.submitted += 1;
            self.stats.gpu_frames += 1;
            if self.pending_gpu.len() > self.stats.max_queued_gpu {
                self.stats.max_queued_gpu = self.pending_gpu.len();
            }
            self.record_outstanding();
            Ok(SubmitOutcome::PendingGpu)
        } else {
            let size = self.registry.info(self.owner, frame.buffer)?.size;
            self.registry.sync_for_device(self.owner, frame.buffer, 0, size)?;
            self.slots[idx].state = SlotState::Ready;
            self.push_ready(ReadyFrame {
                slot: idx,
                handle: frame.buffer,
                seq,
                out_fence: frame.out_fence,
            });
            self.stats.submitted += 1;
            self.stats.cpu_frames += 1;
            Ok(SubmitOutcome::Ready)
        }
    }

    fn queue_ready_internal(
        &mut self,
        target: &mut impl FlipTarget,
        report: &mut PumpReport,
    ) -> Result<()> {
        while self.flip_in_flight.is_none() && !target.has_pending_flip() {
            let Some(front) = self.ready.front() else { break };
            if self.pending_gpu.front().is_some_and(|p| p.seq < front.seq) {
                break;
            }
            let frame = self.ready.pop_front().ok_or(ERR_PRESENT_NO_BUFFER)?;
            let idx = frame.slot;
            let valid = self
                .slots
                .get(idx)
                .is_some_and(|s| s.handle == frame.handle && s.state == SlotState::Ready);
            if !valid {
                return Err(ERR_PRESENT_UNKNOWN_BUFFER);
            }
            if self.next_release_fence == u64::MAX {
                self.ready.push_front(frame);
                return Err(ERR_PRESENT_BUFFER_BUSY);
            }
            let release_fence = FenceId(self.next_release_fence);
            self.next_release_fence += 1;
            if let Err(e) = self.registry.acquire_scanout(self.owner, frame.handle, release_fence) {
                self.ready.push_front(frame);
                return Err(e);
            }
            let mapping_token = self.slots[idx].display_mapping;
            let mapped =
                match self.registry.translate(self.owner, self.display_device, mapping_token) {
                    Ok(m) => m,
                    Err(e) => {
                        let _ = self.registry.cancel_scanout(self.owner, frame.handle);
                        self.ready.push_front(frame);
                        return Err(e);
                    }
                };
            let surface = FlipSurface {
                handle: frame.handle,
                mapping: mapping_token,
                display_addr: mapped.device_addr,
                width: self.mode.width,
                height: self.mode.height,
                stride: mapped.stride,
            };
            match target.queue_flip(surface, frame.out_fence) {
                Ok(()) => {
                    self.slots[idx].state = SlotState::Queued;
                    self.slots[idx].release_fence = Some(release_fence);
                    self.flip_in_flight = Some(InFlightFlip { slot: idx });
                    self.stats.flips_queued += 1;
                    report.flips_queued += 1;
                }
                Err(e) => {
                    let _ = self.registry.cancel_scanout(self.owner, frame.handle);
                    self.ready.push_front(frame);
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    pub fn pump(
        &mut self,
        source: &mut impl GpuFenceSource,
        target: &mut impl FlipTarget,
        now_ns: u64,
    ) -> Result<PumpReport> {
        let mut report = PumpReport::default();
        while let Some(&PendingGpuFrame { fence, submitted_at_ns, .. }) =
            self.pending_gpu.front()
        {
            if now_ns.saturating_sub(submitted_at_ns) >= self.gpu_timeout_ns {
                self.recover_cpu(RecoveryReason::FenceTimeout)?;
                return Err(ERR_PRESENT_GPU_TIMEOUT);
            }
            self.stats.gpu_polls += 1;
            report.gpu_polls += 1;
            match source.poll(fence) {
                Ok(false) => break,
                Ok(true) => {
                    let p = self.pending_gpu.pop_front().ok_or(ERR_PRESENT_GPU_TIMEOUT)?;
                    self.registry.signal_gpu_complete(self.owner, p.handle, p.fence)?;
                    if let Some(slot) = self.slots.get_mut(p.slot)
                        && slot.state == SlotState::Submitted
                    {
                        slot.state = SlotState::Ready;
                    }
                    self.push_ready(ReadyFrame {
                        slot: p.slot,
                        handle: p.handle,
                        seq: p.seq,
                        out_fence: p.out_fence,
                    });
                    self.stats.gpu_completed += 1;
                    report.gpu_completed += 1;
                }
                Err(e) => {
                    self.recover_cpu(RecoveryReason::GpuReset)?;
                    return Err(e);
                }
            }
        }
        self.queue_ready_internal(target, &mut report)?;
        Ok(report)
    }

    pub fn wait_pending_gpu(
        &mut self,
        source: &mut impl GpuFenceSource,
        now_ns: u64,
    ) -> Result<u32> {
        let mut completed = 0u32;
        while let Some(&PendingGpuFrame { fence, submitted_at_ns, .. }) =
            self.pending_gpu.front()
        {
            if now_ns.saturating_sub(submitted_at_ns) >= self.gpu_timeout_ns {
                self.recover_cpu(RecoveryReason::FenceTimeout)?;
                return Err(ERR_PRESENT_GPU_TIMEOUT);
            }
            self.stats.gpu_waits += 1;
            match source.wait(fence) {
                Ok(()) => {
                    let p = self.pending_gpu.pop_front().ok_or(ERR_PRESENT_GPU_TIMEOUT)?;
                    self.registry.signal_gpu_complete(self.owner, p.handle, p.fence)?;
                    if let Some(slot) = self.slots.get_mut(p.slot)
                        && slot.state == SlotState::Submitted
                    {
                        slot.state = SlotState::Ready;
                    }
                    self.push_ready(ReadyFrame {
                        slot: p.slot,
                        handle: p.handle,
                        seq: p.seq,
                        out_fence: p.out_fence,
                    });
                    self.stats.gpu_completed += 1;
                    completed += 1;
                }
                Err(e) => {
                    let reason = if e == ERR_PRESENT_GPU_TIMEOUT {
                        RecoveryReason::FenceTimeout
                    } else {
                        RecoveryReason::GpuReset
                    };
                    self.recover_cpu(reason)?;
                    return Err(e);
                }
            }
        }
        Ok(completed)
    }

    pub fn wait_and_pump(
        &mut self,
        source: &mut impl GpuFenceSource,
        target: &mut impl FlipTarget,
        now_ns: u64,
    ) -> Result<PumpReport> {
        let _ = self.wait_pending_gpu(source, now_ns)?;
        self.pump(source, target, now_ns)
    }

    pub fn handle_vblank(
        &mut self,
        target: &mut impl FlipTarget,
        timestamp_ns: u64,
    ) -> Result<Option<PresentEvent>> {
        if timestamp_ns < self.last_vblank_ns {
            return Err(ERR_PRESENT_VBLANK_ORDER);
        }
        let Some(target_event) = target.vblank(timestamp_ns)? else {
            return Ok(None);
        };
        if target_event.sequence == 0 || target_event.sequence <= self.vblank_seq {
            return Err(ERR_PRESENT_VBLANK_ORDER);
        }
        if target_event.timestamp_ns < self.last_vblank_ns {
            return Err(ERR_PRESENT_VBLANK_ORDER);
        }
        self.vblank_seq = target_event.sequence;
        self.last_vblank_ns = target_event.timestamp_ns;
        self.stats.vblanks += 1;
        let mut presented = PresentEvent {
            sequence: target_event.sequence,
            timestamp_ns: target_event.timestamp_ns,
            displayed: None,
            released: None,
            out_fence: target_event.out_fence,
            flipped: false,
        };
        if let Some(released_surface) = target_event.released {
            let idx =
                self.slot_index_for_handle(released_surface.handle).ok_or(ERR_PRESENT_UNKNOWN_BUFFER)?;
            let handle = self.slots[idx].handle;
            if let Some(fence) = self.slots[idx].release_fence {
                self.registry.signal_scanout_release(self.owner, handle, fence)?;
            }
            self.slots[idx].release_fence = None;
            if self.slots[idx].state == SlotState::Front {
                self.slots[idx].state = SlotState::Free;
            }
            self.stats.buffers_released += 1;
            presented.released = Some(handle);
        }
        if let Some(displayed_surface) = target_event.displayed {
            let idx = self
                .slot_index_for_handle(displayed_surface.handle)
                .ok_or(ERR_PRESENT_UNKNOWN_BUFFER)?;
            let handle = self.slots[idx].handle;
            self.slots[idx].state = SlotState::Front;
            self.front_slot = Some(idx);
            if self.flip_in_flight.is_some_and(|f| f.slot == idx) {
                self.flip_in_flight = None;
            }
            self.stats.frames_displayed += 1;
            presented.displayed = Some(handle);
            presented.flipped = true;
        }
        if let Some(fence) = target_event.out_fence {
            self.last_out_fence = Some(fence);
            self.stats.out_fences_completed += 1;
        }
        let mut report = PumpReport::default();
        self.queue_ready_internal(target, &mut report)?;
        Ok(Some(presented))
    }

    pub fn recover_cpu(&mut self, reason: RecoveryReason) -> Result<()> {
        if self.path == PresentPath::CpuRecovery {
            return Ok(());
        }
        while let Some(p) = self.pending_gpu.pop_front() {
            self.registry.abort_gpu_write(self.owner, p.handle)?;
            if let Some(slot) = self.slots.get_mut(p.slot) {
                if slot.state == SlotState::Submitted {
                    slot.state = SlotState::Free;
                }
                slot.release_fence = None;
            }
            self.stats.dropped_on_recovery += 1;
        }
        while let Some(r) = self.ready.pop_front() {
            if let Some(slot) = self.slots.get_mut(r.slot) {
                if slot.state == SlotState::Ready {
                    slot.state = SlotState::Free;
                }
                slot.release_fence = None;
            }
            self.stats.dropped_on_recovery += 1;
        }
        self.path = PresentPath::CpuRecovery;
        self.last_recovery_reason = Some(reason);
        self.stats.recoveries += 1;
        Ok(())
    }

    pub fn resume_gpu(&mut self) -> Result<()> {
        if !self.pending_gpu.is_empty() || !self.ready.is_empty() {
            return Err(ERR_PRESENT_BUFFER_BUSY);
        }
        self.path = PresentPath::Gpu;
        Ok(())
    }

    pub fn resize(&mut self, target: &mut impl FlipTarget, mode: DisplayMode) -> Result<()> {
        mode.validate()?;
        if mode == self.mode {
            return Ok(());
        }
        if !self.pending_gpu.is_empty()
            || !self.ready.is_empty()
            || self.flip_in_flight.is_some()
            || target.has_pending_flip()
        {
            return Err(ERR_PRESENT_RESIZE_BUSY);
        }
        if let Some(idx) = self.front_slot {
            let handle = self.slots[idx].handle;
            if let Some(fence) = self.slots[idx].release_fence {
                self.registry.signal_scanout_release(self.owner, handle, fence)?;
                self.slots[idx].release_fence = None;
                self.stats.buffers_released += 1;
            }
            self.slots[idx].state = SlotState::Free;
            self.front_slot = None;
        }
        target.release()?;
        target.set_mode(mode)?;
        let old_slots = core::mem::take(&mut self.slots);
        teardown_slots(
            &mut self.registry,
            self.owner,
            self.gpu_device,
            self.display_device,
            old_slots,
        );
        let slots = allocate_slots(
            &mut self.registry,
            self.owner,
            self.gpu_device,
            self.display_device,
            mode,
            self.buffering,
        )?;
        self.slots = slots;
        self.mode = mode;
        self.front_slot = None;
        self.flip_in_flight = None;
        self.last_out_fence = None;
        self.stats.resizes += 1;
        Ok(())
    }

    pub fn cpu_write_sync(
        &mut self,
        handle: DmaBufHandle,
        offset: u64,
        len: u64,
    ) -> Result<()> {
        self.registry.sync_for_device(self.owner, handle, offset, len)
    }

    pub fn cpu_readback_sync(
        &mut self,
        handle: DmaBufHandle,
        offset: u64,
        len: u64,
    ) -> Result<()> {
        self.registry.sync_for_cpu(self.owner, handle, offset, len)
    }
}

fn clip_damage(rects: &[Rect], bounds: Rect) -> Vec<Rect> {
    let mut out = Vec::new();
    for rect in rects {
        let Some(clipped) = rect.intersect(bounds) else { continue };
        if clipped.is_empty() {
            continue;
        }
        if !out.contains(&clipped) {
            out.push(clipped);
        }
    }
    out
}

fn union_pair(a: Rect, b: Rect) -> Rect {
    Rect::from_coords(
        a.min.x.min(b.min.x),
        a.min.y.min(b.min.y),
        a.max.x.max(b.max.x),
        a.max.y.max(b.max.y),
    )
}

fn rects_touch(a: Rect, b: Rect) -> bool {
    a.min.x <= b.max.x && b.min.x <= a.max.x && a.min.y <= b.max.y && b.min.y <= a.max.y
}

fn sort_key(r: &Rect) -> (i32, i32, i32, i32) {
    (r.min.y, r.min.x, r.max.y, r.max.x)
}

pub fn normalize_damage(rects: &[Rect], bounds: Rect) -> Vec<Rect> {
    clip_damage(rects, bounds)
}

pub fn coalesce_damage(rects: &[Rect], bounds: Rect, max_rects: usize) -> Vec<Rect> {
    if max_rects == 0 {
        return Vec::new();
    }
    let mut merged = clip_damage(rects, bounds);
    if merged.is_empty() {
        return merged;
    }
    merged.sort_by_key(sort_key);
    loop {
        let mut did_merge = false;
        'outer: for i in 0..merged.len() {
            for j in (i + 1)..merged.len() {
                if rects_touch(merged[i], merged[j]) {
                    let union = union_pair(merged[i], merged[j]);
                    merged[i] = union;
                    merged.remove(j);
                    did_merge = true;
                    break 'outer;
                }
            }
        }
        if !did_merge {
            break;
        }
    }
    merged.sort_by_key(sort_key);
    if merged.len() > max_rects {
        let union = merged.iter().skip(1).fold(merged[0], |acc, &r| union_pair(acc, r));
        merged.clear();
        merged.push(union);
    }
    merged
}

fn subtract_rect(rect: Rect, cover: Rect) -> Vec<Rect> {
    let Some(inter) = rect.intersect(cover) else {
        return vec![rect];
    };
    let mut out = Vec::new();
    if inter.min.y > rect.min.y {
        out.push(Rect::from_coords(rect.min.x, rect.min.y, rect.max.x, inter.min.y));
    }
    if inter.max.y < rect.max.y {
        out.push(Rect::from_coords(rect.min.x, inter.max.y, rect.max.x, rect.max.y));
    }
    if inter.min.x > rect.min.x {
        out.push(Rect::from_coords(rect.min.x, inter.min.y, inter.min.x, inter.max.y));
    }
    if inter.max.x < rect.max.x {
        out.push(Rect::from_coords(inter.max.x, inter.min.y, rect.max.x, inter.max.y));
    }
    out
}

pub fn subtract_damage(rects: &[Rect], cover: Rect) -> Vec<Rect> {
    let mut out = Vec::new();
    for &rect in rects {
        if rect.is_empty() {
            continue;
        }
        for strip in subtract_rect(rect, cover) {
            if !strip.is_empty() {
                out.push(strip);
            }
        }
    }
    out
}

pub fn damage_union(rects: &[Rect]) -> Option<Rect> {
    let mut iter = rects.iter().copied().filter(|r| !r.is_empty());
    let first = iter.next()?;
    Some(iter.fold(first, union_pair))
}

pub struct DamageAccumulator {
    bounds: Rect,
    max_rects: usize,
    rects: Vec<Rect>,
}

impl DamageAccumulator {
    pub fn new(width: u32, height: u32, max_rects: usize) -> Self {
        Self {
            bounds: Rect::from_coords(0, 0, width as i32, height as i32),
            max_rects,
            rects: Vec::new(),
        }
    }

    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    pub fn max_rects(&self) -> usize {
        self.max_rects
    }

    pub fn add(&mut self, rect: Rect) {
        let _ = self.add_excluding(rect, None);
    }

    pub fn add_excluding(&mut self, rect: Rect, cover: Option<Rect>) -> bool {
        let Some(clipped) = rect.intersect(self.bounds) else {
            return false;
        };
        if clipped.is_empty() {
            return false;
        }
        if let Some(cover) = cover {
            let strips = subtract_rect(clipped, cover);
            if strips.is_empty() {
                return false;
            }
            for strip in strips {
                if !strip.is_empty() {
                    self.rects.push(strip);
                }
            }
            true
        } else {
            self.rects.push(clipped);
            true
        }
    }

    pub fn is_empty(&self) -> bool {
        self.rects.is_empty()
    }

    pub fn peek(&self) -> Vec<Rect> {
        coalesce_damage(&self.rects, self.bounds, self.max_rects)
    }

    pub fn take(&mut self) -> Vec<Rect> {
        let out = coalesce_damage(&self.rects, self.bounds, self.max_rects);
        self.rects.clear();
        out
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CursorDamage {
    pub old_rect: Option<Rect>,
    pub new_rect: Option<Rect>,
    pub rects: Vec<Rect>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SoftwareCursor {
    width: u32,
    height: u32,
    pixels: Vec<u32>,
    x: i32,
    y: i32,
    visible: bool,
}

fn blend_channel(src: u32, dst: u32, alpha: u32) -> u32 {
    ((src * alpha + dst * (255 - alpha) + 127) / 255) & 0xFF
}

impl SoftwareCursor {
    pub fn new(width: u32, height: u32, pixels: Vec<u32>) -> Result<Self> {
        if width == 0 || height == 0 || width > 256 || height > 256 {
            return Err(ERR_PRESENT_CURSOR);
        }
        let expected = (width as usize).checked_mul(height as usize).ok_or(ERR_PRESENT_CURSOR)?;
        if pixels.len() != expected {
            return Err(ERR_PRESENT_CURSOR);
        }
        Ok(Self { width, height, pixels, x: 0, y: 0, visible: false })
    }

    pub fn x(&self) -> i32 {
        self.x
    }

    pub fn y(&self) -> i32 {
        self.y
    }

    pub fn width(&self) -> u32 {
        self.width
    }

    pub fn height(&self) -> u32 {
        self.height
    }

    pub fn visible(&self) -> bool {
        self.visible
    }

    pub fn pixels(&self) -> &[u32] {
        &self.pixels
    }

    fn raw_rect(&self) -> Rect {
        let x1 = self.x.saturating_add(self.width as i32);
        let y1 = self.y.saturating_add(self.height as i32);
        Rect::from_coords(self.x, self.y, x1, y1)
    }

    pub fn rect(&self, bounds: Rect) -> Option<Rect> {
        if !self.visible {
            return None;
        }
        let r = self.raw_rect().intersect(bounds)?;
        if r.is_empty() { None } else { Some(r) }
    }

    pub fn update(
        &mut self,
        x: i32,
        y: i32,
        visible: bool,
        bounds: Rect,
    ) -> CursorDamage {
        let old_rect = self.rect(bounds);
        self.x = x;
        self.y = y;
        self.visible = visible;
        let new_rect = self.rect(bounds);
        let mut raw = Vec::new();
        if let Some(r) = old_rect {
            raw.push(r);
        }
        if let Some(r) = new_rect {
            raw.push(r);
        }
        let rects = coalesce_damage(&raw, bounds, MAX_DAMAGE_RECTS);
        CursorDamage { old_rect, new_rect, rects }
    }

    pub fn move_to(&mut self, x: i32, y: i32, bounds: Rect) -> CursorDamage {
        let visible = self.visible;
        self.update(x, y, visible, bounds)
    }

    pub fn set_visible(&mut self, visible: bool, bounds: Rect) -> CursorDamage {
        let (x, y) = (self.x, self.y);
        self.update(x, y, visible, bounds)
    }

    pub fn draw(&self, fb: &mut Framebuffer2D) {
        if !self.visible {
            return;
        }
        for cy in 0..self.height {
            for cx in 0..self.width {
                let dst_x = self.x.saturating_add(cx as i32);
                let dst_y = self.y.saturating_add(cy as i32);
                let Some(dst) = fb.pixel(dst_x, dst_y) else { continue };
                let src = self.pixels[(cy * self.width + cx) as usize];
                let alpha = src & 0xFF;
                if alpha == 0 {
                    continue;
                }
                let out = if alpha == 255 {
                    src
                } else {
                    let sr = (src >> 24) & 0xFF;
                    let sg = (src >> 16) & 0xFF;
                    let sb = (src >> 8) & 0xFF;
                    let dr = (dst >> 24) & 0xFF;
                    let dg = (dst >> 16) & 0xFF;
                    let db = (dst >> 8) & 0xFF;
                    (blend_channel(sr, dr, alpha) << 24)
                        | (blend_channel(sg, dg, alpha) << 16)
                        | (blend_channel(sb, db, alpha) << 8)
                        | 0xFF
                };
                fb.put_pixel(dst_x, dst_y, out);
            }
        }
    }
}
