//! The native Mali presenter and its safe device transport seam.

use std::cell::{RefCell, RefMut};
use std::io;
use std::rc::Rc;

use crate::atlas::{AtlasKind, AtlasUpload, GlyphAtlas, SharedGlyphAtlas};
use crate::composition::{FrameSwapchain, SwapchainError, SwapchainSlotState};
use crate::presenter::{
    GpuWindowFactory, Presentation, PresentedFrame, PresenterCapabilities, PresenterError,
    ScenePresenter,
};
use crate::scene::Scene;

use super::pipeline::{
    MALI_PIPELINES, MaliFrameSlots, MaliJob, compile_scene, pipeline_table_bytes,
};

const ATLAS_DIM: u32 = 1024;
const ATLAS_MONO_BYTES: u32 = ATLAS_DIM * ATLAS_DIM;
const ATLAS_POLY_BYTES: u32 = ATLAS_DIM * ATLAS_DIM * 4;
const PIPELINE_BO_SIZE: u32 = 4096;
const BO_ALIGN: u32 = 64;

/// One Mali blob (`slot` id and kernel-aligned size in bytes).
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MaliBo {
    pub id: u32,
    pub size: u32,
}

/// The live display geometry advertised by the Mali transport.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MaliDeviceInfo {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub refresh_hz: u32,
}

/// Kernel-side Mali counters exported by `#G/mali/<ctx>/stats`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct MaliStats {
    pub submitted: u64,
    pub completed: u64,
    pub failed: u64,
    pub resets: u32,
    pub faults: u32,
    pub drains: u32,
}

/// Cumulative userland presenter and atlas diagnostics.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct MaliPresenterStats {
    pub render_calls: u64,
    pub frames_rendered: u64,
    pub render_failures: u64,
    pub gpu_submits: u64,
    pub fences_waited: u64,
    pub display_releases_waited: u64,
    pub display_release_failures: u64,
    pub flips: u64,
    pub atlas_uploads: u64,
    pub atlas_bytes: u64,
    pub atlas_write_calls: u64,
    pub atlas_bo_allocations: u64,
    pub bo_allocations: u64,
    pub bo_frees: u64,
    pub target_reallocations: u64,
    pub atlas_inserts: u64,
    pub atlas_updates: u64,
    pub atlas_exhaustions: u64,
    pub atlas_evictions: u64,
    pub atlas_clears: u64,
    pub atlas_mono_clears: u64,
    pub atlas_poly_clears: u64,
    pub last_error: Option<String>,
}

impl MaliPresenterStats {
    /// Fold another presenter's cumulative counters into this snapshot.
    pub fn merge(&mut self, other: &Self) {
        self.render_calls += other.render_calls;
        self.frames_rendered += other.frames_rendered;
        self.render_failures += other.render_failures;
        self.gpu_submits += other.gpu_submits;
        self.fences_waited += other.fences_waited;
        self.display_releases_waited += other.display_releases_waited;
        self.display_release_failures += other.display_release_failures;
        self.flips += other.flips;
        self.atlas_uploads += other.atlas_uploads;
        self.atlas_bytes += other.atlas_bytes;
        self.atlas_write_calls += other.atlas_write_calls;
        self.atlas_bo_allocations += other.atlas_bo_allocations;
        self.bo_allocations += other.bo_allocations;
        self.bo_frees += other.bo_frees;
        self.target_reallocations += other.target_reallocations;
        self.atlas_inserts += other.atlas_inserts;
        self.atlas_updates += other.atlas_updates;
        self.atlas_exhaustions += other.atlas_exhaustions;
        self.atlas_evictions += other.atlas_evictions;
        self.atlas_clears += other.atlas_clears;
        self.atlas_mono_clears += other.atlas_mono_clears;
        self.atlas_poly_clears += other.atlas_poly_clears;
        if other.last_error.is_some() {
            self.last_error = other.last_error.clone();
        }
    }
}

/// Whether the presenter waits for a frame fence before flipping (the
/// default single-buffer contract) or defers the wait until the target
/// buffer is reused so multiple targets can pipeline.
///
/// Target reuse always requires display-release ownership: a GPU completion
/// fence only proves rendering finished, not that scanout stopped reading the
/// target. Before overwriting, resubmitting or freeing a presented target the
/// presenter waits its GPU fence (when still pending) and
/// [`MaliDevice::wait_display_release`]. Any target reuse or resize that
/// cannot obtain display release fails closed. Presentation timing is governed
/// by backend GPU fences and display release, not by a fixed polling interval
/// such as rio's `FRAME_MS = 16`.
///
/// Shared-atlas writes are also deferred: whenever a pending atlas upload
/// exists, all pending target fences are waited before any atlas BO write so
/// an earlier in-flight frame cannot still sample pixels being overwritten.
/// The production `MaliDisplayBackend` with release fences is not published
/// yet; the namespace path below remains fail-closed and host mocks are
/// contract evidence only.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MaliWaitMode {
    WaitBeforeFlip,
    Deferred,
}

/// Optional multi-buffer configuration for the Mali presenter.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MaliPresenterConfig {
    pub target_count: u8,
    pub wait_mode: MaliWaitMode,
}

impl Default for MaliPresenterConfig {
    fn default() -> Self {
        Self { target_count: 1, wait_mode: MaliWaitMode::WaitBeforeFlip }
    }
}

/// One submitted Mali frame job and the buffers it touches.
#[derive(Clone, Debug)]
pub struct MaliSubmit {
    /// Neutral job buffer words posted to the context command node.
    pub job: MaliJob,
    /// Blobs the CPU wrote for this submission (cache clean before use).
    pub write_bos: Vec<MaliBo>,
    /// Render target blob for this frame.
    pub target: MaliBo,
}

/// The safe transport seam between the presenter and the native Mali device.
pub trait MaliDevice {
    fn info(&mut self) -> Result<MaliDeviceInfo, PresenterError>;
    fn alloc_bo(&mut self, size: u32, align: u32) -> Result<MaliBo, PresenterError>;
    fn free_bo(&mut self, bo: &MaliBo) -> Result<(), PresenterError>;
    fn write_bo(&mut self, bo: &MaliBo, offset: u32, data: &[u8]) -> Result<(), PresenterError>;
    fn read_bo(&mut self, bo: &MaliBo, offset: u32, out: &mut [u8]) -> Result<(), PresenterError>;
    fn submit(&mut self, submit: &MaliSubmit) -> Result<u64, PresenterError>;
    fn wait_fence(&mut self, fence: u64) -> Result<(), PresenterError>;
    fn flip(&mut self, slot: u32, fence: u64) -> Result<(), PresenterError>;

    /// Wait until the display no longer scans out the target presented at
    /// `fence`.
    ///
    /// Fail-closed by default: a GPU completion fence alone does not prove
    /// scanout release, so devices without a real display-release protocol
    /// reject reuse of presented targets with an explicit error.
    fn wait_display_release(&mut self, fence: u64) -> Result<(), PresenterError> {
        let _ = fence;
        Err(io_error("mali: display release fences unavailable"))
    }

    /// Reset the render context after a GPU fault (P3 recovery seam). The
    /// default is unsupported so callers still fall back to software.
    fn reset(&mut self) -> Result<(), PresenterError> {
        Err(io_error("mali: reset unsupported"))
    }

    /// Read the kernel context statistics snapshot.
    fn stats(&mut self) -> Result<MaliStats, PresenterError> {
        Err(io_error("mali: stats unsupported"))
    }

    /// Ask the device to drain context work (last-close cleanup path).
    fn drain(&mut self) -> Result<(), PresenterError> {
        Err(io_error("mali: drain unsupported"))
    }
}

fn io_error(msg: impl Into<String>) -> PresenterError {
    PresenterError::Io(io::Error::other(msg.into()))
}

fn frame_error(msg: &'static str) -> PresenterError {
    io_error(msg)
}

fn swap_error(err: SwapchainError) -> PresenterError {
    io_error(format!("mali: swapchain error: {err}"))
}

fn target_size(width: u32, height: u32) -> u32 {
    let bytes = u64::from(width).saturating_mul(u64::from(height)).saturating_mul(4).max(4096);
    bytes.min(u64::from(u32::MAX)) as u32
}

fn alloc_cleanup(
    device: &Rc<RefCell<Box<dyn MaliDevice>>>,
    allocated: &mut Vec<MaliBo>,
    size: u32,
    align: u32,
) -> Result<MaliBo, PresenterError> {
    let result = { device.borrow_mut().alloc_bo(size, align) };
    match result {
        Ok(bo) => {
            allocated.push(bo);
            Ok(bo)
        }
        Err(err) => {
            if let Ok(mut dev) = device.try_borrow_mut() {
                for bo in allocated.drain(..).rev() {
                    let _ = dev.free_bo(&bo);
                }
            }
            Err(err)
        }
    }
}

/// One render target BO with its GPU submission and display ownership fences.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
struct MaliTarget {
    bo: MaliBo,
    /// GPU submission fence not yet waited (deferred or failed wait paths).
    pending_fence: Option<u64>,
    /// Last presented fence still owned by the display until release.
    display_fence: Option<u64>,
}

/// Diagnostic ownership snapshot for one Mali target slot.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct MaliTargetOwnership {
    pub slot: u32,
    pub bo_id: u32,
    pub state: SwapchainSlotState,
    pub pending_fence: Option<u64>,
    pub display_fence: Option<u64>,
    pub uses: u64,
}

/// A native Mali renderer implementing [`ScenePresenter`].
pub struct MaliPresenter {
    device: Rc<RefCell<Box<dyn MaliDevice>>>,
    info: MaliDeviceInfo,
    width: u32,
    height: u32,
    atlas: SharedGlyphAtlas,
    pipeline_bo: MaliBo,
    targets: Vec<MaliTarget>,
    current_target: usize,
    swapchain: FrameSwapchain,
    wait_mode: MaliWaitMode,
    mono_bo: MaliBo,
    poly_bo: MaliBo,
    present: bool,
    pipeline_dirty: bool,
    mono_dirty: bool,
    poly_dirty: bool,
    pending_uploads: Vec<AtlasUpload>,
    stats: MaliPresenterStats,
}

impl MaliPresenter {
    pub fn new(
        device: Box<dyn MaliDevice>,
        width: u32,
        height: u32,
    ) -> Result<Self, PresenterError> {
        Self::with_shared_atlas(
            device,
            width,
            height,
            GlyphAtlas::shared_with_size(1, 2, ATLAS_DIM, ATLAS_DIM),
        )
    }

    pub fn new_with_config(
        device: Box<dyn MaliDevice>,
        width: u32,
        height: u32,
        config: MaliPresenterConfig,
    ) -> Result<Self, PresenterError> {
        Self::with_shared_atlas_and_config(
            device,
            width,
            height,
            config,
            GlyphAtlas::shared_with_size(1, 2, ATLAS_DIM, ATLAS_DIM),
        )
    }

    pub fn with_shared_atlas(
        device: Box<dyn MaliDevice>,
        width: u32,
        height: u32,
        atlas: SharedGlyphAtlas,
    ) -> Result<Self, PresenterError> {
        Self::from_shared_with_config_and_atlas(
            Rc::new(RefCell::new(device)),
            width,
            height,
            MaliPresenterConfig::default(),
            atlas,
        )
    }

    pub fn with_shared_atlas_and_config(
        device: Box<dyn MaliDevice>,
        width: u32,
        height: u32,
        config: MaliPresenterConfig,
        atlas: SharedGlyphAtlas,
    ) -> Result<Self, PresenterError> {
        Self::from_shared_with_config_and_atlas(
            Rc::new(RefCell::new(device)),
            width,
            height,
            config,
            atlas,
        )
    }

    pub fn from_shared(
        device: Rc<RefCell<Box<dyn MaliDevice>>>,
        width: u32,
        height: u32,
    ) -> Result<Self, PresenterError> {
        Self::from_shared_with_config_and_atlas(
            device,
            width,
            height,
            MaliPresenterConfig::default(),
            GlyphAtlas::shared_with_size(1, 2, ATLAS_DIM, ATLAS_DIM),
        )
    }

    pub fn from_shared_with_config(
        device: Rc<RefCell<Box<dyn MaliDevice>>>,
        width: u32,
        height: u32,
        config: MaliPresenterConfig,
    ) -> Result<Self, PresenterError> {
        Self::from_shared_with_config_and_atlas(
            device,
            width,
            height,
            config,
            GlyphAtlas::shared_with_size(1, 2, ATLAS_DIM, ATLAS_DIM),
        )
    }

    pub fn from_shared_with_atlas(
        device: Rc<RefCell<Box<dyn MaliDevice>>>,
        width: u32,
        height: u32,
        atlas: SharedGlyphAtlas,
    ) -> Result<Self, PresenterError> {
        Self::from_shared_with_config_and_atlas(
            device,
            width,
            height,
            MaliPresenterConfig::default(),
            atlas,
        )
    }

    pub fn from_shared_with_config_and_atlas(
        device: Rc<RefCell<Box<dyn MaliDevice>>>,
        width: u32,
        height: u32,
        config: MaliPresenterConfig,
        atlas: SharedGlyphAtlas,
    ) -> Result<Self, PresenterError> {
        {
            let atlas = atlas.borrow();
            if atlas.dimensions(AtlasKind::Monochrome) != (ATLAS_DIM, ATLAS_DIM)
                || atlas.dimensions(AtlasKind::Polychrome) != (ATLAS_DIM, ATLAS_DIM)
            {
                return Err(frame_error("mali: shared atlas must be 1024x1024"));
            }
        }
        let target_count = usize::from(config.target_count);
        if !(1..=3).contains(&target_count) {
            return Err(frame_error("mali: target count must be between 1 and 3"));
        }
        if config.wait_mode == MaliWaitMode::WaitBeforeFlip && target_count != 1 {
            return Err(frame_error("mali: deferred wait is required for multiple targets"));
        }
        let info = device.borrow_mut().info()?;
        if info.width == 0 || info.height == 0 || info.pitch < info.width.saturating_mul(4) {
            return Err(frame_error("mali: invalid scanout geometry"));
        }
        let width = width.max(1).min(info.width);
        let height = height.max(1).min(info.height);
        let mut allocated = Vec::with_capacity(target_count + 3);
        let pipeline_bo = alloc_cleanup(&device, &mut allocated, PIPELINE_BO_SIZE, BO_ALIGN)?;
        let mut targets = Vec::with_capacity(target_count);
        for _ in 0..target_count {
            let bo = alloc_cleanup(&device, &mut allocated, target_size(width, height), BO_ALIGN)?;
            targets.push(MaliTarget { bo, pending_fence: None, display_fence: None });
        }
        let mono_bo = alloc_cleanup(&device, &mut allocated, ATLAS_MONO_BYTES, BO_ALIGN)?;
        let poly_bo = alloc_cleanup(&device, &mut allocated, ATLAS_POLY_BYTES, BO_ALIGN)?;
        let stats = MaliPresenterStats {
            bo_allocations: allocated.len() as u64,
            atlas_bo_allocations: 2,
            ..Default::default()
        };
        let mut presenter = Self {
            device,
            info,
            width,
            height,
            atlas,
            pipeline_bo,
            targets,
            current_target: 0,
            swapchain: FrameSwapchain::new(target_count),
            wait_mode: config.wait_mode,
            mono_bo,
            poly_bo,
            present: true,
            pipeline_dirty: false,
            mono_dirty: false,
            poly_dirty: false,
            pending_uploads: Vec::new(),
            stats,
        };
        presenter.upload_pipeline()?;
        Ok(presenter)
    }

    pub fn atlas_mut(&self) -> RefMut<'_, GlyphAtlas> {
        self.atlas.borrow_mut()
    }

    pub fn shared_atlas(&self) -> SharedGlyphAtlas {
        Rc::clone(&self.atlas)
    }

    pub fn device_info(&self) -> MaliDeviceInfo {
        self.info
    }

    pub fn shared_device(&self) -> Rc<RefCell<Box<dyn MaliDevice>>> {
        Rc::clone(&self.device)
    }

    pub fn target_resource(&self) -> u32 {
        self.targets[self.current_target].bo.id
    }

    pub fn target_resources(&self) -> Vec<u32> {
        self.targets.iter().map(|target| target.bo.id).collect()
    }

    /// Diagnostic ownership snapshot for every target slot: swapchain state,
    /// GPU pending fence, display-owned fence and bounded slot use count.
    pub fn target_ownership(&self) -> Vec<MaliTargetOwnership> {
        let slots = self.swapchain.slots();
        self.targets
            .iter()
            .enumerate()
            .map(|(index, target)| {
                let slot = slots.get(index);
                MaliTargetOwnership {
                    slot: index as u32,
                    bo_id: target.bo.id,
                    state: slot.map_or(SwapchainSlotState::Free, |slot| slot.state),
                    pending_fence: target.pending_fence,
                    display_fence: target.display_fence,
                    uses: slot.map_or(0, |slot| slot.uses),
                }
            })
            .collect()
    }

    /// Bounded swapchain counters integrated with this presenter's slots.
    pub fn swapchain(&self) -> &FrameSwapchain {
        &self.swapchain
    }

    pub fn set_present(&mut self, present: bool) {
        self.present = present;
    }

    pub fn stats(&self) -> MaliPresenterStats {
        let mut stats = self.stats.clone();
        let atlas = self.atlas.borrow().stats();
        stats.atlas_inserts = atlas.inserts;
        stats.atlas_updates = atlas.updates;
        stats.atlas_exhaustions = atlas.exhausted;
        stats.atlas_evictions = atlas.evictions;
        stats.atlas_clears = atlas.clears;
        stats.atlas_mono_clears = atlas.mono_clears;
        stats.atlas_poly_clears = atlas.poly_clears;
        stats
    }

    pub fn atlas_stats(&self) -> crate::atlas::AtlasStats {
        self.atlas.borrow().stats()
    }

    pub fn device_stats(&mut self) -> Result<MaliStats, PresenterError> {
        self.device.borrow_mut().stats()
    }

    fn upload_pipeline(&mut self) -> Result<(), PresenterError> {
        let bytes = pipeline_table_bytes();
        debug_assert_eq!(bytes.len(), MALI_PIPELINES.len() * 16);
        self.device.borrow_mut().write_bo(&self.pipeline_bo, 0, &bytes)?;
        self.pipeline_dirty = true;
        Ok(())
    }

    fn upload_atlas(&mut self, upload: &AtlasUpload) -> Result<bool, PresenterError> {
        let rect = upload.rect;
        if rect.width == 0 || rect.height == 0 {
            return Ok(false);
        }
        let bpp = upload.kind.bytes_per_pixel() as u32;
        let x1 = rect
            .x
            .checked_add(rect.width)
            .ok_or_else(|| frame_error("mali: atlas upload overflow"))?;
        let y1 = rect
            .y
            .checked_add(rect.height)
            .ok_or_else(|| frame_error("mali: atlas upload overflow"))?;
        if x1 > ATLAS_DIM || y1 > ATLAS_DIM {
            return Err(frame_error("mali: atlas upload out of bounds"));
        }
        let expected = rect.width as usize * rect.height as usize * bpp as usize;
        if upload.bytes.len() != expected {
            return Err(frame_error("mali: atlas upload size mismatch"));
        }
        let bo = match upload.kind {
            AtlasKind::Monochrome => self.mono_bo,
            AtlasKind::Polychrome => self.poly_bo,
        };
        let row_bytes = rect.width as usize * bpp as usize;
        let mut calls = 0u64;
        {
            let mut device = self.device.borrow_mut();
            for row in 0..rect.height {
                let offset = (rect.y + row) * ATLAS_DIM * bpp + rect.x * bpp;
                let start = row as usize * row_bytes;
                device.write_bo(&bo, offset, &upload.bytes[start..start + row_bytes])?;
                calls += 1;
            }
        }
        self.stats.atlas_write_calls += calls;
        self.stats.atlas_bytes += expected as u64;
        Ok(true)
    }

    /// Reclaim an owned slot so it can be acquired again: wait any GPU fence,
    /// then wait display release for a presented target before returning it to
    /// the swapchain. Display release errors leave the slot display-owned.
    fn reclaim_slot(&mut self, index: usize) -> Result<(), PresenterError> {
        let state = self
            .swapchain
            .state(index as u32)
            .ok_or_else(|| frame_error("mali: invalid target slot"))?;
        match state {
            SwapchainSlotState::Free => Ok(()),
            SwapchainSlotState::Acquired => {
                if let Some(pending) = self.targets[index].pending_fence {
                    self.device.borrow_mut().wait_fence(pending)?;
                    self.stats.fences_waited += 1;
                    self.targets[index].pending_fence = None;
                }
                self.swapchain.abort_acquired(index as u32).map_err(swap_error)?;
                self.targets[index].display_fence = None;
                Ok(())
            }
            SwapchainSlotState::InFlight { fence } => {
                if let Some(pending) = self.targets[index].pending_fence {
                    if pending != fence {
                        return Err(frame_error("mali: target fence mismatch"));
                    }
                    self.device.borrow_mut().wait_fence(pending)?;
                    self.stats.fences_waited += 1;
                    self.targets[index].pending_fence = None;
                }
                self.swapchain.complete_unpresented(index as u32, fence).map_err(swap_error)?;
                self.targets[index].display_fence = None;
                Ok(())
            }
            SwapchainSlotState::Presented { fence } => {
                if let Some(pending) = self.targets[index].pending_fence {
                    if pending != fence {
                        return Err(frame_error("mali: target fence mismatch"));
                    }
                    self.device.borrow_mut().wait_fence(pending)?;
                    self.stats.fences_waited += 1;
                    self.targets[index].pending_fence = None;
                }
                if let Err(err) = self.device.borrow_mut().wait_display_release(fence) {
                    self.stats.display_release_failures += 1;
                    return Err(err);
                }
                self.stats.display_releases_waited += 1;
                self.swapchain.release(index as u32, fence).map_err(swap_error)?;
                self.targets[index].display_fence = None;
                Ok(())
            }
        }
    }

    fn acquire_target(&mut self) -> Result<usize, PresenterError> {
        if let Some(slot) = self.swapchain.acquire() {
            return Ok(slot as usize);
        }
        let candidate = self.swapchain.next_slot() as usize;
        self.reclaim_slot(candidate)?;
        match self.swapchain.acquire() {
            Some(slot) => Ok(slot as usize),
            None => Err(frame_error("mali: no target slot available")),
        }
    }

    fn resize_inner(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        let info = self.device.borrow_mut().info()?;
        if info.width == 0 || info.height == 0 || info.pitch < info.width.saturating_mul(4) {
            return Err(frame_error("mali: invalid scanout geometry"));
        }
        let new_width = width.max(1).min(info.width);
        let new_height = height.max(1).min(info.height);
        if new_width == self.width && new_height == self.height {
            self.info = info;
            return Ok(());
        }
        // Wait GPU completion and display release for every old target before
        // allocating replacements or freeing any displayed BO.
        for index in 0..self.targets.len() {
            self.reclaim_slot(index)?;
        }
        let count = self.targets.len();
        let mut allocated = Vec::with_capacity(count);
        let mut new_targets = Vec::with_capacity(count);
        for _ in 0..count {
            let bo = match alloc_cleanup(
                &self.device,
                &mut allocated,
                target_size(new_width, new_height),
                BO_ALIGN,
            ) {
                Ok(bo) => bo,
                Err(err) => {
                    if let Ok(mut device) = self.device.try_borrow_mut() {
                        for bo in allocated.drain(..).rev() {
                            let _ = device.free_bo(&bo);
                        }
                    }
                    return Err(err);
                }
            };
            new_targets.push(MaliTarget { bo, pending_fence: None, display_fence: None });
        }
        self.stats.bo_allocations += allocated.len() as u64;
        let old_targets = std::mem::replace(&mut self.targets, new_targets);
        self.current_target = 0;
        self.width = new_width;
        self.height = new_height;
        self.info = info;
        self.stats.target_reallocations += 1;
        let mut freed = 0u64;
        {
            let mut device = self.device.borrow_mut();
            for target in &old_targets {
                if device.free_bo(&target.bo).is_ok() {
                    freed += 1;
                }
            }
        }
        self.stats.bo_frees += freed;
        Ok(())
    }

    fn wait_pending_target_fences(&mut self) -> Result<(), PresenterError> {
        // Shared atlas BOs are about to be overwritten. Every frame still in
        // flight (deferred multi-target mode) may sample the previous atlas
        // contents, so wait all pending target fences first.
        for index in 0..self.targets.len() {
            let Some(fence) = self.targets[index].pending_fence else { continue };
            self.device.borrow_mut().wait_fence(fence)?;
            self.targets[index].pending_fence = None;
            self.stats.fences_waited += 1;
            if let Some(SwapchainSlotState::InFlight { fence: state_fence }) =
                self.swapchain.state(index as u32)
                && state_fence == fence
            {
                self.swapchain
                    .complete_unpresented(index as u32, fence)
                    .map_err(swap_error)?;
            }
        }
        Ok(())
    }

    fn render_inner(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        let mut uploads = std::mem::take(&mut self.pending_uploads);
        uploads.extend(self.atlas.borrow_mut().take_uploads());
        let target_index = match self.acquire_target() {
            Ok(index) => index,
            Err(err) => {
                self.pending_uploads = uploads;
                return Err(err);
            }
        };
        if !uploads.is_empty()
            && let Err(err) = self.wait_pending_target_fences()
        {
            let _ = self.swapchain.abort_acquired(target_index as u32);
            self.pending_uploads = uploads;
            return Err(err);
        }
        let mut applied = 0usize;
        let mut index = 0usize;
        while index < uploads.len() {
            let upload = uploads[index].clone();
            match self.upload_atlas(&upload) {
                Ok(wrote) => {
                    if wrote {
                        match upload.kind {
                            AtlasKind::Monochrome => self.mono_dirty = true,
                            AtlasKind::Polychrome => self.poly_dirty = true,
                        }
                    }
                    self.stats.atlas_uploads += 1;
                    applied += 1;
                    index += 1;
                }
                Err(err) => {
                    let _ = self.swapchain.abort_acquired(target_index as u32);
                    self.pending_uploads = uploads[index..].to_vec();
                    return Err(err);
                }
            }
        }

        let target = self.targets[target_index];
        let job = compile_scene(
            scene,
            self.width,
            self.height,
            MaliFrameSlots {
                pipeline_table: self.pipeline_bo.id,
                mono_atlas: self.mono_bo.id,
                poly_atlas: self.poly_bo.id,
                target: target.bo.id,
            },
        );
        let draw_calls = job.draw_calls;
        let mut write_bos = Vec::new();
        if self.pipeline_dirty {
            write_bos.push(self.pipeline_bo);
        }
        if self.mono_dirty {
            write_bos.push(self.mono_bo);
        }
        if self.poly_dirty {
            write_bos.push(self.poly_bo);
        }
        let submit = MaliSubmit { job, write_bos, target: target.bo };
        let fence = match self.device.borrow_mut().submit(&submit) {
            Ok(fence) => fence,
            Err(err) => {
                let _ = self.swapchain.abort_acquired(target_index as u32);
                return Err(err);
            }
        };
        self.stats.gpu_submits += 1;
        self.targets[target_index].pending_fence = Some(fence);
        self.swapchain.submit(target_index as u32, fence).map_err(swap_error)?;

        if self.wait_mode == MaliWaitMode::WaitBeforeFlip {
            if let Err(err) = self.device.borrow_mut().wait_fence(fence) {
                return Err(err);
            }
            self.stats.fences_waited += 1;
            self.targets[target_index].pending_fence = None;
            if self.present {
                if let Err(err) = self.device.borrow_mut().flip(target.bo.id, fence) {
                    return Err(err);
                }
                self.stats.flips += 1;
                self.swapchain.present(target_index as u32, fence).map_err(swap_error)?;
                self.targets[target_index].display_fence = Some(fence);
            } else {
                self.swapchain
                    .complete_unpresented(target_index as u32, fence)
                    .map_err(swap_error)?;
            }
        } else if self.present {
            if let Err(err) = self.device.borrow_mut().flip(target.bo.id, fence) {
                return Err(err);
            }
            self.stats.flips += 1;
            self.swapchain.present(target_index as u32, fence).map_err(swap_error)?;
            self.targets[target_index].display_fence = Some(fence);
        }
        self.current_target = target_index;
        self.pipeline_dirty = false;
        self.mono_dirty = false;
        self.poly_dirty = false;
        Ok(PresentedFrame {
            presentation: Presentation::MaliSlot { slot: target.bo.id, fence },
            width: self.width,
            height: self.height,
            fence: Some(fence),
            software: false,
            primitives: scene.len(),
            draw_calls,
            atlas_uploads: applied,
        })
    }
}

impl Drop for MaliPresenter {
    fn drop(&mut self) {
        let Ok(mut device) = self.device.try_borrow_mut() else { return };
        for target in &mut self.targets {
            if let Some(fence) = target.pending_fence.take() {
                let _ = device.wait_fence(fence);
            }
        }
        for target in &self.targets {
            let released = match target.display_fence {
                Some(fence) => device.wait_display_release(fence).is_ok(),
                None => true,
            };
            if released {
                let _ = device.free_bo(&target.bo);
            }
        }
        for bo in [self.pipeline_bo, self.mono_bo, self.poly_bo] {
            let _ = device.free_bo(&bo);
        }
    }
}

impl ScenePresenter for MaliPresenter {
    fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        match self.resize_inner(width, height) {
            Ok(()) => Ok(()),
            Err(err) => {
                self.stats.last_error = Some(err.to_string());
                Err(err)
            }
        }
    }

    fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        self.render_tracked(scene)
    }

    fn uses_gpu(&self) -> bool {
        true
    }

    fn capabilities(&self) -> PresenterCapabilities {
        PresenterCapabilities::ALL
    }

    fn shared_atlas(&self) -> Option<SharedGlyphAtlas> {
        Some(Rc::clone(&self.atlas))
    }
}

impl MaliPresenter {
    fn render_tracked(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        self.stats.render_calls += 1;
        match self.render_inner(scene) {
            Ok(frame) => {
                self.stats.frames_rendered += 1;
                Ok(frame)
            }
            Err(err) => {
                self.stats.render_failures += 1;
                self.stats.last_error = Some(err.to_string());
                Err(err)
            }
        }
    }
}

/// Shared-device factory for native Mali presenters. When no device is
/// present, [`GpuWindowFactory::create`] returns [`PresenterError::NoGpu`]
/// so `R9Window` falls back to [`crate::SoftwareScenePresenter`].
pub struct MaliWindowFactory {
    device: Option<Rc<RefCell<Box<dyn MaliDevice>>>>,
    config: MaliPresenterConfig,
}

impl MaliWindowFactory {
    pub fn new(device: Rc<RefCell<Box<dyn MaliDevice>>>) -> Self {
        Self { device: Some(device), config: MaliPresenterConfig::default() }
    }

    pub fn with_config(
        device: Rc<RefCell<Box<dyn MaliDevice>>>,
        config: MaliPresenterConfig,
    ) -> Self {
        Self { device: Some(device), config }
    }

    pub fn unavailable() -> Self {
        Self { device: None, config: MaliPresenterConfig::default() }
    }

    pub fn device(&self) -> Option<&Rc<RefCell<Box<dyn MaliDevice>>>> {
        self.device.as_ref()
    }

    /// Open `<prefix>/mali` on a live r9 namespace.
    ///
    /// Availability is fail-closed: the namespace device requires a readable
    /// `#G/mali/display/mode` (and present node) plus a bound render context,
    /// and its `wait_display_release` remains unavailable until a production
    /// `MaliDisplayBackend` publishes display-release fences. The production
    /// `MaliDisplayBackend` is not published by the platform, so the kernel's
    /// display seam rejects mode reads until that backend exists; in that
    /// state this factory returns `NoGpu` and callers stay on the software
    /// path. Host mocks do not claim physical Mali display success.
    #[cfg(target_os = "r9")]
    pub fn open(prefix: &std::path::Path) -> Result<Self, PresenterError> {
        let device = super::namespace::NamespaceMaliDevice::open(prefix)?;
        let device: Box<dyn MaliDevice> = Box::new(device);
        Ok(Self::new(Rc::new(RefCell::new(device))))
    }

    /// Use the namespace's native Mali device when one is present, else
    /// return an unavailable factory for the software fallback. Remains
    /// fail-closed until a production `MaliDisplayBackend` is published.
    #[cfg(target_os = "r9")]
    pub fn system() -> Self {
        for prefix in ["/dev/gpu", "/n/#G", "#G"] {
            if let Ok(factory) = Self::open(std::path::Path::new(prefix)) {
                return factory;
            }
        }
        Self::unavailable()
    }

    #[cfg(not(target_os = "r9"))]
    pub fn system() -> Self {
        Self::unavailable()
    }
}

impl GpuWindowFactory for MaliWindowFactory {
    fn create(&self, width: u32, height: u32) -> Result<Box<dyn ScenePresenter>, PresenterError> {
        let Some(device) = self.device.as_ref() else {
            return Err(PresenterError::NoGpu);
        };
        Ok(Box::new(MaliPresenter::from_shared_with_config(
            Rc::clone(device),
            width,
            height,
            self.config,
        )?))
    }
}

/// Probe a namespace prefix for the `mali/clone` context node.
pub fn mali_available(prefix: &std::path::Path) -> bool {
    prefix.join("mali").join("clone").exists()
}
