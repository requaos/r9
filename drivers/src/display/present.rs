//! Portable present queue/swapchain core: GPU completion fences into atomic
//! page flips, double/triple buffering, damage coalescing, software cursor
//! helpers and CPU-rendered recovery.
//!
//! RED stub: API surface only; implementation lands in the following commit.

#![forbid(unsafe_code)]

use alloc::boxed::Box;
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

pub const ERR_PRESENT_NOT_IMPLEMENTED: &str = "present: not implemented";
pub const ERR_PRESENT_MODE: &str = "present: invalid display mode";
pub const ERR_PRESENT_BUFFERING: &str = "present: buffering must be double (2) or triple (3)";
pub const ERR_PRESENT_NO_BUFFER: &str =
    "present: no free buffer (still displayed or release pending)";
pub const ERR_PRESENT_UNKNOWN_BUFFER: &str = "present: buffer is not part of this swapchain";
pub const ERR_PRESENT_NOT_ACQUIRED: &str = "present: buffer was not acquired before submit";
pub const ERR_PRESENT_BUFFER_BUSY: &str = "present: buffer reuse rejected before release";
pub const ERR_PRESENT_GPU_RECOVERY: &str = "present: GPU path disabled during CPU recovery";
pub const ERR_PRESENT_EMPTY_DAMAGE: &str = "present: no-op frame cannot carry a GPU fence";
pub const ERR_PRESENT_GPU_TIMEOUT: &str = "present: GPU completion fence timeout";
pub const ERR_PRESENT_RESIZE_BUSY: &str = "present: resize requires a quiescent present queue";
pub const ERR_PRESENT_VBLANK_ORDER: &str = "present: non-monotonic vblank timestamp or sequence";
pub const ERR_PRESENT_CURSOR: &str = "present: invalid software cursor image";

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
    NoOp,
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
    pub damage: Vec<Rect>,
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

pub trait FlipTarget {
    fn set_mode(&mut self, mode: DisplayMode) -> Result<()>;
    fn queue_flip(
        &mut self,
        surface: FlipSurface,
        damage: &[Rect],
        out_fence: Option<FenceId>,
    ) -> Result<()>;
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
    pub recovered: bool,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct PresentStats {
    pub submitted: u64,
    pub gpu_frames: u64,
    pub cpu_frames: u64,
    pub noop_frames: u64,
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
    pub max_damage_rects: usize,
}

pub struct PresentQueue {
    registry: DmaBufRegistry,
}

impl PresentQueue {
    pub fn new(
        _owner: ContextId,
        _mode: DisplayMode,
        _buffering: Buffering,
    ) -> Result<Self> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn with_cache_sync(
        _owner: ContextId,
        _mode: DisplayMode,
        _buffering: Buffering,
        _cache: Box<dyn CacheSync>,
    ) -> Result<Self> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn registry(&self) -> &DmaBufRegistry {
        &self.registry
    }

    pub fn registry_mut(&mut self) -> &mut DmaBufRegistry {
        &mut self.registry
    }

    pub fn owner_context(&self) -> ContextId {
        ContextId(0)
    }

    pub fn gpu_device(&self) -> DeviceId {
        DeviceId(0)
    }

    pub fn display_device(&self) -> DeviceId {
        DeviceId(0)
    }

    pub fn mode(&self) -> DisplayMode {
        DisplayMode::new(0, 0, 0)
    }

    pub fn buffering(&self) -> Buffering {
        Buffering::Double
    }

    pub fn path(&self) -> PresentPath {
        PresentPath::Gpu
    }

    pub fn last_recovery_reason(&self) -> Option<RecoveryReason> {
        None
    }

    pub fn vblank_sequence(&self) -> u32 {
        0
    }

    pub fn last_vblank_ns(&self) -> u64 {
        0
    }

    pub fn last_out_fence(&self) -> Option<FenceId> {
        None
    }

    pub fn stats(&self) -> PresentStats {
        PresentStats::default()
    }

    pub fn front_handle(&self) -> Option<DmaBufHandle> {
        None
    }

    pub fn queued_handle(&self) -> Option<DmaBufHandle> {
        None
    }

    pub fn slot_info(&self, _index: usize) -> Option<SlotInfo> {
        None
    }

    pub fn pending_gpu_len(&self) -> usize {
        0
    }

    pub fn ready_len(&self) -> usize {
        0
    }

    pub fn flip_pending(&self) -> bool {
        false
    }

    pub fn set_gpu_timeout_ns(&mut self, _timeout_ns: u64) -> Result<()> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn acquire_buffer(&mut self) -> Result<DmaBufHandle> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn submit_frame(
        &mut self,
        _frame: FrameSubmission,
        _now_ns: u64,
    ) -> Result<SubmitOutcome> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn pump(
        &mut self,
        _source: &mut impl GpuFenceSource,
        _target: &mut impl FlipTarget,
        _now_ns: u64,
    ) -> Result<PumpReport> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn wait_pending_gpu(
        &mut self,
        _source: &mut impl GpuFenceSource,
        _now_ns: u64,
    ) -> Result<u32> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn wait_and_pump(
        &mut self,
        _source: &mut impl GpuFenceSource,
        _target: &mut impl FlipTarget,
        _now_ns: u64,
    ) -> Result<PumpReport> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn handle_vblank(
        &mut self,
        _target: &mut impl FlipTarget,
        _timestamp_ns: u64,
    ) -> Result<Option<PresentEvent>> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn recover_cpu(&mut self, _reason: RecoveryReason) -> Result<()> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn resume_gpu(&mut self) -> Result<()> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn resize(
        &mut self,
        _target: &mut impl FlipTarget,
        _mode: DisplayMode,
    ) -> Result<()> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn cpu_write_sync(
        &mut self,
        _handle: DmaBufHandle,
        _offset: u64,
        _len: u64,
    ) -> Result<()> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }

    pub fn cpu_readback_sync(
        &mut self,
        _handle: DmaBufHandle,
        _offset: u64,
        _len: u64,
    ) -> Result<()> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
    }
}

pub fn normalize_damage(_rects: &[Rect], _bounds: Rect) -> Vec<Rect> {
    Vec::new()
}

pub fn coalesce_damage(_rects: &[Rect], _bounds: Rect, _max_rects: usize) -> Vec<Rect> {
    Vec::new()
}

pub fn subtract_damage(_rects: &[Rect], _cover: Rect) -> Vec<Rect> {
    Vec::new()
}

pub fn damage_union(_rects: &[Rect]) -> Option<Rect> {
    None
}

pub struct DamageAccumulator {
    bounds: Rect,
    max_rects: usize,
}

impl DamageAccumulator {
    pub fn new(_width: u32, _height: u32, max_rects: usize) -> Self {
        Self { bounds: Rect::from_coords(0, 0, 0, 0), max_rects }
    }

    pub fn bounds(&self) -> Rect {
        self.bounds
    }

    pub fn max_rects(&self) -> usize {
        self.max_rects
    }

    pub fn add(&mut self, _rect: Rect) {}

    pub fn add_excluding(&mut self, _rect: Rect, _cover: Option<Rect>) -> bool {
        false
    }

    pub fn is_empty(&self) -> bool {
        true
    }

    pub fn peek(&self) -> Vec<Rect> {
        Vec::new()
    }

    pub fn take(&mut self) -> Vec<Rect> {
        Vec::new()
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

impl SoftwareCursor {
    pub fn new(_width: u32, _height: u32, _pixels: Vec<u32>) -> Result<Self> {
        Err(ERR_PRESENT_NOT_IMPLEMENTED)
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

    pub fn rect(&self, _bounds: Rect) -> Option<Rect> {
        None
    }

    pub fn update(
        &mut self,
        _x: i32,
        _y: i32,
        _visible: bool,
        _bounds: Rect,
    ) -> CursorDamage {
        CursorDamage { old_rect: None, new_rect: None, rects: Vec::new() }
    }

    pub fn move_to(&mut self, x: i32, y: i32, bounds: Rect) -> CursorDamage {
        let visible = self.visible;
        self.update(x, y, visible, bounds)
    }

    pub fn set_visible(&mut self, visible: bool, bounds: Rect) -> CursorDamage {
        let (x, y) = (self.x, self.y);
        self.update(x, y, visible, bounds)
    }

    pub fn draw(&self, _fb: &mut Framebuffer2D) {}
}
