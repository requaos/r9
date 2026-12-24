//! The native Mali presenter and its safe device transport seam.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use crate::atlas::{AtlasKind, AtlasUpload, GlyphAtlas};
use crate::presenter::{
    GpuWindowFactory, PresentedFrame, PresenterCapabilities, PresenterError, ScenePresenter,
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

/// A native Mali renderer implementing [`ScenePresenter`].
pub struct MaliPresenter {
    device: Rc<RefCell<Box<dyn MaliDevice>>>,
    info: MaliDeviceInfo,
    width: u32,
    height: u32,
    atlas: GlyphAtlas,
    pipeline_bo: MaliBo,
    target_bo: MaliBo,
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
        Self::from_shared(Rc::new(RefCell::new(device)), width, height)
    }

    pub fn from_shared(
        device: Rc<RefCell<Box<dyn MaliDevice>>>,
        width: u32,
        height: u32,
    ) -> Result<Self, PresenterError> {
        let info = device.borrow_mut().info()?;
        if info.width == 0 || info.height == 0 || info.pitch < info.width.saturating_mul(4) {
            return Err(frame_error("mali: invalid scanout geometry"));
        }
        let width = width.max(1).min(info.width);
        let height = height.max(1).min(info.height);
        let mut allocated = Vec::with_capacity(4);
        let pipeline_bo = alloc_cleanup(&device, &mut allocated, PIPELINE_BO_SIZE, BO_ALIGN)?;
        let target_bo =
            alloc_cleanup(&device, &mut allocated, target_size(width, height), BO_ALIGN)?;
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
            atlas: GlyphAtlas::with_size(1, 2, ATLAS_DIM, ATLAS_DIM),
            pipeline_bo,
            target_bo,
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

    pub fn atlas_mut(&mut self) -> &mut GlyphAtlas {
        &mut self.atlas
    }

    pub fn device_info(&self) -> MaliDeviceInfo {
        self.info
    }

    pub fn shared_device(&self) -> Rc<RefCell<Box<dyn MaliDevice>>> {
        Rc::clone(&self.device)
    }

    pub fn target_resource(&self) -> u32 {
        self.target_bo.id
    }

    pub fn set_present(&mut self, present: bool) {
        self.present = present;
    }

    pub fn stats(&self) -> MaliPresenterStats {
        let mut stats = self.stats.clone();
        let atlas = self.atlas.stats();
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
        self.atlas.stats()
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
        let new_target =
            self.device.borrow_mut().alloc_bo(target_size(new_width, new_height), BO_ALIGN)?;
        self.stats.bo_allocations += 1;
        self.stats.target_reallocations += 1;
        let old = self.target_bo;
        self.target_bo = new_target;
        self.width = new_width;
        self.height = new_height;
        self.info = info;
        if self.device.borrow_mut().free_bo(&old).is_ok() {
            self.stats.bo_frees += 1;
        }
        Ok(())
    }

    fn render_inner(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        let mut uploads = std::mem::take(&mut self.pending_uploads);
        uploads.extend(self.atlas.take_uploads());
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
                    self.pending_uploads = uploads[index..].to_vec();
                    return Err(err);
                }
            }
        }

        let job = compile_scene(
            scene,
            self.width,
            self.height,
            MaliFrameSlots {
                pipeline_table: self.pipeline_bo.id,
                mono_atlas: self.mono_bo.id,
                poly_atlas: self.poly_bo.id,
                target: self.target_bo.id,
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
        let submit = MaliSubmit { job, write_bos, target: self.target_bo };
        let fence = {
            let mut device = self.device.borrow_mut();
            let fence = device.submit(&submit)?;
            self.stats.gpu_submits += 1;
            device.wait_fence(fence)?;
            self.stats.fences_waited += 1;
            if self.present {
                device.flip(self.target_bo.id, fence)?;
                self.stats.flips += 1;
            }
            fence
        };
        self.pipeline_dirty = false;
        self.mono_dirty = false;
        self.poly_dirty = false;
        Ok(PresentedFrame {
            gpu_res_id: Some(self.target_bo.id),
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
        for bo in [self.pipeline_bo, self.target_bo, self.mono_bo, self.poly_bo] {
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

    fn uses_gpu(&self) -> bool {
        true
    }

    fn capabilities(&self) -> PresenterCapabilities {
        PresenterCapabilities::ALL
    }
}

/// Shared-device factory for native Mali presenters. When no device is
/// present, [`GpuWindowFactory::create`] returns [`PresenterError::NoGpu`]
/// so `R9Window` falls back to [`crate::SoftwareScenePresenter`].
pub struct MaliWindowFactory {
    device: Option<Rc<RefCell<Box<dyn MaliDevice>>>>,
}

impl MaliWindowFactory {
    pub fn new(device: Rc<RefCell<Box<dyn MaliDevice>>>) -> Self {
        Self { device: Some(device) }
    }

    pub fn unavailable() -> Self {
        Self { device: None }
    }

    pub fn device(&self) -> Option<&Rc<RefCell<Box<dyn MaliDevice>>>> {
        self.device.as_ref()
    }

    /// Open `<prefix>/mali` on a live r9 namespace.
    #[cfg(target_os = "r9")]
    pub fn open(prefix: &std::path::Path) -> Result<Self, PresenterError> {
        let device = super::namespace::NamespaceMaliDevice::open(prefix)?;
        let device: Box<dyn MaliDevice> = Box::new(device);
        Ok(Self::new(Rc::new(RefCell::new(device))))
    }

    /// Use the namespace's native Mali device when one is present, else
    /// return an unavailable factory for the software fallback.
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
        Ok(Box::new(MaliPresenter::from_shared(Rc::clone(device), width, height)?))
    }
}

/// Probe a namespace prefix for the `mali/clone` context node.
pub fn mali_available(prefix: &std::path::Path) -> bool {
    prefix.join("mali").join("clone").exists()
}
