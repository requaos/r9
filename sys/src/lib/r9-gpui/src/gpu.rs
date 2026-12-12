//! The `#G` Venus scene presenter and its per-window factory.

use std::sync::Arc;

use r9_draw::Rectangle;
use r9_venus::{BlobUsage, GpuBlob, GpuContext, GpuTransport, VenusError, VkExtent2D};

use crate::atlas::GlyphAtlas;
use crate::presenter::{GpuWindowFactory, PresentedFrame, PresenterError, ScenePresenter};
use crate::scene::{Scene, SceneBatcher, ScenePipelines};

/// A Venus renderer: one persistent render target and one staging frame
/// per draw.
pub struct VenusScenePresenter<T: GpuTransport> {
    ctx: Arc<GpuContext<T>>,
    target: GpuBlob<T>,
    pipelines: ScenePipelines,
    queue: u64,
    atlas: GlyphAtlas,
    width: u32,
    height: u32,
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
        let atlas = GlyphAtlas::new(mono_image, poly_image);
        Ok(Self { ctx, target, pipelines, queue, atlas, width, height })
    }

    pub fn target_resource(&self) -> u32 {
        self.target.gpu_res_id
    }

    pub fn atlas_mut(&mut self) -> &mut GlyphAtlas {
        &mut self.atlas
    }
}

impl<T: GpuTransport + 'static> ScenePresenter for VenusScenePresenter<T> {
    fn resize(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        let width = width.max(1);
        let height = height.max(1);
        if width == self.width && height == self.height {
            return Ok(());
        }
        self.target =
            GpuBlob::alloc(&self.ctx, target_bytes(width, height), BlobUsage::DeviceRenderTarget)?;
        self.width = width;
        self.height = height;
        Ok(())
    }

    fn render(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        let mut batcher = SceneBatcher::new(scene.bounds);
        batcher.push_scene(scene, &mut self.atlas)?;
        let command_buffer = self.ctx.alloc_venus_object_id();
        let frame = batcher.stage(
            &self.ctx,
            self.target.gpu_res_id,
            &self.pipelines,
            command_buffer,
            self.queue,
            self.width,
            self.height,
        )?;
        frame.wait(&self.ctx)?;
        Ok(PresentedFrame {
            gpu_res_id: Some(self.target.gpu_res_id),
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
