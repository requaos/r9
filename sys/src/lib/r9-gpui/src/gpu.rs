//! The `#G` Venus scene presenter and its per-window factory.

use std::cell::RefMut;
use std::collections::BTreeMap;
use std::sync::Arc;

use r9_draw::Rectangle;
use r9_venus::{BlobUsage, GpuBlob, GpuContext, GpuTransport, VenusError, VkExtent2D};

use crate::atlas::{GlyphAtlas, SharedGlyphAtlas};
use crate::presenter::{
    GpuWindowFactory, Presentation, PresentedFrame, PresenterError, ScenePresenter,
};
use crate::scene::{Scene, SceneBatcher, ScenePipelines};

/// A Venus renderer: one persistent render target and one staging frame
/// per draw.
pub struct VenusScenePresenter<T: GpuTransport> {
    ctx: Arc<GpuContext<T>>,
    target: GpuBlob<T>,
    pipelines: ScenePipelines,
    queue: u64,
    atlas: SharedGlyphAtlas,
    width: u32,
    height: u32,
    pending_fence: Option<r9_venus::FenceId>,
    image_layouts: BTreeMap<u64, u32>,
}

impl<T: GpuTransport + 'static> VenusScenePresenter<T> {
    pub fn new(
        ctx: Arc<GpuContext<T>>,
        width: u32,
        height: u32,
        pipelines: ScenePipelines,
        queue: u64,
    ) -> Result<Self, PresenterError> {
        let width = width.max(1);
        let height = height.max(1);
        let target =
            GpuBlob::alloc(&ctx, target_bytes(width, height), BlobUsage::DeviceRenderTarget)?;
        let mono_image = ctx.alloc_venus_object_id();
        let poly_image = ctx.alloc_venus_object_id();
        let atlas = GlyphAtlas::shared(mono_image, poly_image);
        Ok(Self {
            ctx,
            target,
            pipelines,
            queue,
            atlas,
            width,
            height,
            pending_fence: None,
            image_layouts: BTreeMap::new(),
        })
    }

    /// Build a Venus presenter around a shared atlas handle (for example one
    /// also handed to [`crate::text::TextPainter`]). Callers must construct the
    /// atlas with Venus image object ids from this context so upload copies
    /// target valid atlas resources.
    pub fn with_shared_atlas(
        ctx: Arc<GpuContext<T>>,
        width: u32,
        height: u32,
        pipelines: ScenePipelines,
        queue: u64,
        atlas: SharedGlyphAtlas,
    ) -> Result<Self, PresenterError> {
        let width = width.max(1);
        let height = height.max(1);
        let target =
            GpuBlob::alloc(&ctx, target_bytes(width, height), BlobUsage::DeviceRenderTarget)?;
        Ok(Self {
            ctx,
            target,
            pipelines,
            queue,
            atlas,
            width,
            height,
            pending_fence: None,
            image_layouts: BTreeMap::new(),
        })
    }

    pub fn target_resource(&self) -> u32 {
        self.target.gpu_res_id
    }

    pub fn shared_atlas(&self) -> SharedGlyphAtlas {
        std::rc::Rc::clone(&self.atlas)
    }

    pub fn atlas_mut(&self) -> RefMut<'_, GlyphAtlas> {
        self.atlas.borrow_mut()
    }
}

impl<T: GpuTransport + 'static> VenusScenePresenter<T> {
    fn wait_pending_fence(&mut self) -> Result<(), PresenterError> {
        let Some(fence) = self.pending_fence else { return Ok(()) };
        self.ctx.wait_fence(fence)?;
        self.pending_fence = None;
        Ok(())
    }
}

impl<T: GpuTransport + 'static> ScenePresenter for VenusScenePresenter<T> {
    fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return Ok(());
        }
        // Do not release the old target while an unwaited frame may use it.
        self.wait_pending_fence()?;
        self.target =
            GpuBlob::alloc(&self.ctx, target_bytes(width, height), BlobUsage::DeviceRenderTarget)?;
        self.width = width;
        self.height = height;
        Ok(())
    }

    fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        // Synchronous wait ordering: if a prior wait failed, finish it before
        // queueing new atlas copies or rendering on top of its target.
        self.wait_pending_fence()?;
        let mut batcher = SceneBatcher::new(scene.bounds);
        {
            let mut atlas = self.atlas.borrow_mut();
            batcher.push_scene(scene, &mut atlas)?;
        }
        let command_buffer = self.ctx.alloc_venus_object_id();
        let frame = batcher.stage_with_layouts(
            &self.ctx,
            self.target.gpu_res_id,
            &self.pipelines,
            command_buffer,
            self.queue,
            self.width,
            self.height,
            &mut self.image_layouts,
        )?;
        self.pending_fence = Some(frame.fence);
        frame.wait(&self.ctx)?;
        self.pending_fence = None;
        Ok(PresentedFrame {
            presentation: Presentation::VenusResource(self.target.gpu_res_id),
            width: self.width,
            height: self.height,
            fence: Some(frame.fence),
            software: false,
            primitives: scene.len(),
            draw_calls: frame.draw_calls.len(),
            atlas_uploads: frame.atlas_uploads.len(),
        })
    }

    fn uses_gpu(&self) -> bool {
        true
    }

    fn shared_atlas(&self) -> Option<SharedGlyphAtlas> {
        Some(std::rc::Rc::clone(&self.atlas))
    }
}

/// A factory that opens one Venus presenter per window over a shared
/// `#G` context.
pub struct VenusWindowFactory<T: GpuTransport> {
    ctx: Arc<GpuContext<T>>,
    pipelines: ScenePipelines,
    queue: u64,
}

impl<T: GpuTransport + 'static> VenusWindowFactory<T> {
    pub fn new(ctx: Arc<GpuContext<T>>, pipelines: ScenePipelines, queue: u64) -> Self {
        Self { ctx, pipelines, queue }
    }

    pub fn context(&self) -> &Arc<GpuContext<T>> {
        &self.ctx
    }
}

impl<T: GpuTransport + 'static> GpuWindowFactory for VenusWindowFactory<T> {
    fn create(&self, width: u32, height: u32) -> Result<Box<dyn ScenePresenter>, PresenterError> {
        Ok(Box::new(VenusScenePresenter::new(
            Arc::clone(&self.ctx),
            width,
            height,
            self.pipelines,
            self.queue,
        )?))
    }
}

/// Probe the namespace for the `#G` clone node.
pub fn gpu_available(prefix: &std::path::Path) -> bool {
    prefix.join("clone").exists()
}

/// The `#G` error a caller can map to the software fallback.
pub fn is_gpu_absent(err: &VenusError) -> bool {
    matches!(err, VenusError::OpenFailed(_))
}

fn target_bytes(width: u32, height: u32) -> usize {
    (width as usize).saturating_mul(height as usize).saturating_mul(4).max(4096)
}

/// Allocate an unused `VkExtent2D` for a render target.
pub fn target_extent(width: u32, height: u32) -> VkExtent2D {
    VkExtent2D { width: width.max(1), height: height.max(1) }
}

/// A minimal CPU rect for callers that need the logical window area.
pub fn scene_bounds(width: u32, height: u32) -> Rectangle {
    Rectangle::from_coords(0, 0, width.max(1) as i32, height.max(1) as i32)
}

/// Re-exported for tests that shape atlas keys.
pub use crate::atlas::GlyphKey;
