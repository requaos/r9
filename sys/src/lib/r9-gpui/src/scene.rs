//! GPUI-shaped scene primitives and their Venus instance staging.

use std::fmt;
use std::sync::Arc;

use r9_draw::{Color, Rectangle};
use r9_venus::{
    BlobUsage, GpuBlob, GpuContext, GpuResId, GpuTransport, VenusCmdBuf, VenusError, VkExtent2D,
    VkRect2D,
};

use crate::atlas::{AtlasTile, AtlasUpload, GlyphAtlas};

/// A rounded rectangle fill and border.
#[derive(Clone, Debug, PartialEq)]
pub struct Quad {
    pub bounds: Rectangle,
    pub clip: Rectangle,
    pub background: Color,
    pub border: Color,
    pub corner_radii: [f32; 4],
    pub border_widths: [f32; 4],
}

impl Quad {
    pub fn new(bounds: Rectangle, background: Color) -> Self {
        Self {
            bounds,
            clip: bounds,
            background,
            border: Color::TRANSPARENT,
            corner_radii: [0.0; 4],
            border_widths: [0.0; 4],
        }
    }

    pub fn with_border(mut self, color: Color, widths: [f32; 4]) -> Self {
        self.border = color;
        self.border_widths = widths;
        self
    }

    pub fn with_radius(mut self, radii: [f32; 4]) -> Self {
        self.corner_radii = radii;
        self
    }
}

/// An analytic drop shadow.
#[derive(Clone, Debug, PartialEq)]
pub struct Shadow {
    pub bounds: Rectangle,
    pub clip: Rectangle,
    pub color: Color,
    pub blur_radius: f32,
    pub corner_radius: f32,
}

impl Shadow {
    pub fn new(bounds: Rectangle, color: Color, blur_radius: f32) -> Self {
        Self { bounds, clip: bounds, color, blur_radius, corner_radius: 0.0 }
    }
}

/// An `R8Unorm` glyph or icon.
#[derive(Clone, Debug, PartialEq)]
pub struct MonochromeSprite {
    pub bounds: Rectangle,
    pub clip: Rectangle,
    pub tile: AtlasTile,
    pub color: Color,
    /// 8-bit coverage for the software presenter (`tile.rect.width *
    /// tile.rect.height` bytes, 0 or 255); empty when only the GPU atlas
    /// carries the pixels.
    pub mask: Vec<u8>,
}

impl MonochromeSprite {
    pub fn new(bounds: Rectangle, tile: AtlasTile, color: Color) -> Self {
        Self { bounds, clip: bounds, tile, color, mask: Vec::new() }
    }

    pub fn with_mask(mut self, mask: Vec<u8>) -> Self {
        self.mask = mask;
        self
    }
}

/// An `R8G8B8A8Unorm` image or emoji tile.
#[derive(Clone, Debug, PartialEq)]
pub struct PolychromeSprite {
    pub bounds: Rectangle,
    pub clip: Rectangle,
    pub tile: AtlasTile,
    pub opacity: f32,
}

impl PolychromeSprite {
    pub fn new(bounds: Rectangle, tile: AtlasTile) -> Self {
        Self { bounds, clip: bounds, tile, opacity: 1.0 }
    }
}

/// A straight or wavy underline.
#[derive(Clone, Debug, PartialEq)]
pub struct Underline {
    pub bounds: Rectangle,
    pub clip: Rectangle,
    pub color: Color,
    pub thickness: f32,
    pub wavy: bool,
}

impl Underline {
    pub fn new(bounds: Rectangle, color: Color, thickness: f32) -> Self {
        Self { bounds, clip: bounds, color, thickness, wavy: false }
    }
}

/// One sorted drawing primitive.
#[derive(Clone, Debug, PartialEq)]
pub enum ScenePrimitive {
    Quad(Quad),
    Shadow(Shadow),
    MonochromeSprite(MonochromeSprite),
    PolychromeSprite(PolychromeSprite),
    Underline(Underline),
}

/// A back-to-front primitive list with a clear colour.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    pub bounds: Rectangle,
    pub background: Color,
    primitives: Vec<ScenePrimitive>,
}

impl Scene {
    pub fn new(bounds: Rectangle) -> Self {
        Self { bounds, background: Color::BLACK, primitives: Vec::new() }
    }

    pub fn push(&mut self, primitive: ScenePrimitive) -> &mut Self {
        self.primitives.push(primitive);
        self
    }

    pub fn primitives(&self) -> &[ScenePrimitive] {
        &self.primitives
    }

    pub(crate) fn primitives_mut(&mut self) -> &mut Vec<ScenePrimitive> {
        &mut self.primitives
    }

    pub fn len(&self) -> usize {
        self.primitives.len()
    }

    pub fn is_empty(&self) -> bool {
        self.primitives.is_empty()
    }
}

/// The six-pipeline ids a renderer binds per family.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct ScenePipelines {
    pub layout: u64,
    pub quad: u64,
    pub shadow: u64,
    pub monochrome_sprite: u64,
    pub polychrome_sprite: u64,
    pub underline: u64,
}

impl Default for ScenePipelines {
    fn default() -> Self {
        Self {
            layout: 10,
            quad: 11,
            shadow: 12,
            monochrome_sprite: 13,
            polychrome_sprite: 14,
            underline: 15,
        }
    }
}

/// The primitive family an instance buffer belongs to.
#[derive(Copy, Clone, Debug, Eq, PartialEq, Hash)]
pub enum PrimitiveKind {
    Quad,
    Shadow,
    MonochromeSprite,
    PolychromeSprite,
    Underline,
}

impl PrimitiveKind {
    pub const fn pipeline(self, pipelines: &ScenePipelines) -> u64 {
        match self {
            Self::Quad => pipelines.quad,
            Self::Shadow => pipelines.shadow,
            Self::MonochromeSprite => pipelines.monochrome_sprite,
            Self::PolychromeSprite => pipelines.polychrome_sprite,
            Self::Underline => pipelines.underline,
        }
    }

    pub const fn instance_size(self) -> usize {
        match self {
            Self::Quad => 96,
            Self::Shadow | Self::MonochromeSprite | Self::PolychromeSprite | Self::Underline => 64,
        }
    }
}

/// One family's packed instances.
#[derive(Clone, Debug)]
pub struct FamilyBuffer {
    pub kind: PrimitiveKind,
    pub bytes: Vec<u8>,
    pub instances: u32,
}

impl FamilyBuffer {
    fn new(kind: PrimitiveKind) -> Self {
        Self { kind, bytes: Vec::new(), instances: 0 }
    }
}

/// A draw encoded into the frame command buffer.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct DrawCall {
    pub kind: PrimitiveKind,
    pub pipeline: u64,
    pub instances: u32,
    pub byte_offset: u32,
}

/// Packs a [`Scene`] into stable back-to-front family runs.
///
/// Consecutive primitives of the same family share one batch; a family change
/// starts a new batch, so interleaved primitives are never reordered.
#[derive(Clone, Debug)]
pub struct SceneBatcher {
    pub bounds: Rectangle,
    background: Color,
    batches: Vec<FamilyBuffer>,
    uploads: Vec<AtlasUpload>,
}

impl SceneBatcher {
    pub fn new(bounds: Rectangle) -> Self {
        Self {
            bounds,
            background: Color::BLACK,
            batches: Vec::new(),
            uploads: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.background = Color::BLACK;
        self.batches.clear();
        self.uploads.clear();
    }

    pub fn uploads(&self) -> &[AtlasUpload] {
        &self.uploads
    }

    pub fn background(&self) -> Color {
        self.background
    }

    pub fn set_background(&mut self, background: Color) {
        self.background = background;
    }

    /// Ordered back-to-front batches; consecutive same-family runs are merged.
    pub fn batches(&self) -> &[FamilyBuffer] {
        &self.batches
    }

    pub fn total_instances(&self) -> u32 {
        self.batches.iter().map(|batch| batch.instances).sum()
    }

    fn push_bytes(&mut self, kind: PrimitiveKind, bytes: &[u8]) {
        if self.batches.last().is_none_or(|batch| batch.kind != kind) {
            self.batches.push(FamilyBuffer::new(kind));
        }
        let batch = self.batches.last_mut().expect("batch pushed above");
        batch.bytes.extend_from_slice(bytes);
        batch.instances += 1;
    }

    pub fn push(&mut self, primitive: &ScenePrimitive) {
        match primitive {
            ScenePrimitive::Quad(quad) => {
                let mut bytes = Vec::with_capacity(PrimitiveKind::Quad.instance_size());
                push_rect(&mut bytes, quad.bounds);
                push_rect(&mut bytes, quad.clip);
                push_color(&mut bytes, quad.background);
                push_color(&mut bytes, quad.border);
                for radius in quad.corner_radii {
                    push_f32(&mut bytes, radius);
                }
                for width in quad.border_widths {
                    push_f32(&mut bytes, width);
                }
                self.push_bytes(PrimitiveKind::Quad, &bytes);
            }
            ScenePrimitive::Shadow(shadow) => {
                let mut bytes = Vec::with_capacity(PrimitiveKind::Shadow.instance_size());
                push_rect(&mut bytes, shadow.bounds);
                push_rect(&mut bytes, shadow.clip);
                push_color(&mut bytes, shadow.color);
                push_f32(&mut bytes, shadow.blur_radius);
                push_f32(&mut bytes, shadow.corner_radius);
                push_f32(&mut bytes, 0.0);
                push_f32(&mut bytes, 0.0);
                self.push_bytes(PrimitiveKind::Shadow, &bytes);
            }
            ScenePrimitive::MonochromeSprite(sprite) => {
                let mut bytes = Vec::with_capacity(PrimitiveKind::MonochromeSprite.instance_size());
                push_rect(&mut bytes, sprite.bounds);
                push_rect(&mut bytes, sprite.clip);
                push_color(&mut bytes, sprite.color);
                push_tile(&mut bytes, sprite.tile);
                self.push_bytes(PrimitiveKind::MonochromeSprite, &bytes);
            }
            ScenePrimitive::PolychromeSprite(sprite) => {
                let mut bytes = Vec::with_capacity(PrimitiveKind::PolychromeSprite.instance_size());
                push_rect(&mut bytes, sprite.bounds);
                push_rect(&mut bytes, sprite.clip);
                push_tile(&mut bytes, sprite.tile);
                push_f32(&mut bytes, sprite.opacity);
                push_f32(&mut bytes, 0.0);
                push_f32(&mut bytes, 0.0);
                push_f32(&mut bytes, 0.0);
                self.push_bytes(PrimitiveKind::PolychromeSprite, &bytes);
            }
            ScenePrimitive::Underline(underline) => {
                let mut bytes = Vec::with_capacity(PrimitiveKind::Underline.instance_size());
                push_rect(&mut bytes, underline.bounds);
                push_rect(&mut bytes, underline.clip);
                push_color(&mut bytes, underline.color);
                push_f32(&mut bytes, underline.thickness);
                push_f32(&mut bytes, if underline.wavy { 1.0 } else { 0.0 });
                push_f32(&mut bytes, 0.0);
                push_f32(&mut bytes, 0.0);
                self.push_bytes(PrimitiveKind::Underline, &bytes);
            }
        }
    }

    /// Pack a scene and drain the atlas's pending uploads.
    pub fn push_scene(&mut self, scene: &Scene, atlas: &mut GlyphAtlas) -> Result<(), SceneError> {
        if self.bounds != scene.bounds {
            self.bounds = scene.bounds;
        }
        self.background = scene.background;
        for primitive in scene.primitives() {
            self.push(primitive);
        }
        self.uploads.extend(atlas.take_uploads());
        Ok(())
    }

    /// Allocate the staging blob, encode the command stream, and submit.
    ///
    /// Staging layout: a full-target background Quad instance first, the
    /// ordered primitive batches next, then each pending atlas upload's pixel
    /// bytes in order, each 4-byte aligned (offsets recorded in
    /// `VenusFrame::upload_offsets`).
    ///
    /// Wire contract limitation: the `r9-venus` wire builder for
    /// `cmd_copy_buffer_to_image` has no buffer-offset or destination-rect
    /// fields (it encodes `command_buffer`, `buffer`, `image`, extent width and
    /// height only). This encoder therefore emits, after `begin_command_buffer`
    /// and before `cmd_begin_rendering`, one copy per `AtlasUpload` in upload
    /// order with `buffer` = the bound staging object id, `image` =
    /// `AtlasUpload::image`, and extent = the upload rect size; the staging
    /// offset and destination rect `(x, y)` are implicit in the ordered staging
    /// payload and `AtlasUpload::rect`, not representable on the wire. Full
    /// offset/rect copies and a transfer barrier require extending `r9-venus`.
    #[allow(clippy::too_many_arguments)]
    pub fn stage<T: GpuTransport>(
        &self,
        ctx: &Arc<GpuContext<T>>,
        target: GpuResId,
        pipelines: &ScenePipelines,
        command_buffer: u64,
        queue: u64,
        width: u32,
        height: u32,
    ) -> Result<VenusFrame<T>, SceneError> {
        let width = width.max(1);
        let height = height.max(1);
        let target_rect = Rectangle::from_coords(0, 0, width as i32, height as i32);
        let background_bounds = target_rect.union(self.bounds);
        let mut staging = Vec::new();
        let mut draw_calls = Vec::new();

        // Complete-target background clear as the first Quad draw.
        let mut background_bytes = Vec::with_capacity(PrimitiveKind::Quad.instance_size());
        push_rect(&mut background_bytes, background_bounds);
        push_rect(&mut background_bytes, target_rect);
        push_color(&mut background_bytes, self.background);
        push_color(&mut background_bytes, Color::TRANSPARENT);
        for _ in 0..4 {
            push_f32(&mut background_bytes, 0.0);
        }
        for _ in 0..4 {
            push_f32(&mut background_bytes, 0.0);
        }
        staging.extend_from_slice(&background_bytes);
        draw_calls.push(DrawCall {
            kind: PrimitiveKind::Quad,
            pipeline: pipelines.quad,
            instances: 1,
            byte_offset: 0,
        });

        for batch in &self.batches {
            if batch.instances == 0 {
                continue;
            }
            let offset = u32::try_from(staging.len()).map_err(|_| SceneError::Overflow)?;
            staging.extend_from_slice(&batch.bytes);
            draw_calls.push(DrawCall {
                kind: batch.kind,
                pipeline: batch.kind.pipeline(pipelines),
                instances: batch.instances,
                byte_offset: offset,
            });
        }

        let mut upload_offsets = Vec::with_capacity(self.uploads.len());
        for upload in &self.uploads {
            let aligned = staging.len().checked_add(3).ok_or(SceneError::Overflow)? & !3;
            if aligned > staging.len() {
                staging.resize(aligned, 0);
            }
            let offset = u32::try_from(staging.len()).map_err(|_| SceneError::Overflow)?;
            let end = staging
                .len()
                .checked_add(upload.bytes.len())
                .ok_or(SceneError::Overflow)?;
            u32::try_from(end).map_err(|_| SceneError::Overflow)?;
            upload_offsets.push(offset);
            staging.extend_from_slice(&upload.bytes);
        }

        let size = staging.len().max(4096);
        let blob = GpuBlob::alloc(ctx, size, BlobUsage::HostMappableStaging)?;
        if !staging.is_empty() {
            blob.write_at(0, &staging)?;
        }

        let staging_object = ctx.alloc_venus_object_id();
        let mut commands = VenusCmdBuf::with_capacity(1024);
        commands.bind_blob(staging_object, blob.gpu_res_id, 0, blob.size_bytes as u64)?;
        commands.begin_command_buffer(command_buffer)?;
        for upload in &self.uploads {
            commands.cmd_copy_buffer_to_image(
                command_buffer,
                staging_object,
                upload.image,
                VkExtent2D { width: upload.rect.width, height: upload.rect.height },
            )?;
        }
        commands.cmd_begin_rendering(
            command_buffer,
            VkExtent2D { width, height },
            target,
        )?;
        commands.cmd_set_viewport(command_buffer, 0.0, 0.0, width as f32, height as f32)?;
        commands.cmd_set_scissor(
            command_buffer,
            VkRect2D { x: 0, y: 0, width, height },
        )?;

        for call in &draw_calls {
            let mut constants = Vec::with_capacity(16);
            push_f32(&mut constants, width as f32);
            push_f32(&mut constants, height as f32);
            push_u32(&mut constants, call.byte_offset);
            push_u32(&mut constants, 0);
            commands.cmd_push_constants(command_buffer, pipelines.layout, 1, 0, &constants)?;
            commands.cmd_bind_pipeline(command_buffer, call.pipeline)?;
            commands.cmd_draw(command_buffer, 4, call.instances, 0, 0)?;
        }

        commands.cmd_end_rendering(command_buffer)?;
        commands.end_command_buffer(command_buffer)?;
        commands.queue_submit(queue, 0)?;
        commands.finish()?;

        ctx.submit_bytes(commands.as_bytes())?;
        let fence = ctx.flush_and_signal_fence()?;

        Ok(VenusFrame {
            staging: blob,
            commands,
            fence,
            target,
            width,
            height,
            instances: self.total_instances(),
            draw_calls,
            atlas_uploads: self.uploads.clone(),
            upload_offsets,
            bytes_staged: staging.len(),
        })
    }
}

/// One submitted frame, holding the staging blob and fence alive.
pub struct VenusFrame<T: GpuTransport> {
    pub staging: GpuBlob<T>,
    pub commands: VenusCmdBuf,
    pub fence: r9_venus::FenceId,
    pub target: GpuResId,
    pub width: u32,
    pub height: u32,
    pub instances: u32,
    pub draw_calls: Vec<DrawCall>,
    pub atlas_uploads: Vec<AtlasUpload>,
    /// Staging offsets of `atlas_uploads` bytes (4-byte aligned, upload order).
    pub upload_offsets: Vec<u32>,
    /// Total staged bytes: background + primitive instances + atlas payloads.
    pub bytes_staged: usize,
}

impl<T: GpuTransport> VenusFrame<T> {
    pub fn wait(&self, ctx: &Arc<GpuContext<T>>) -> Result<(), SceneError> {
        ctx.wait_fence(self.fence)?;
        Ok(())
    }
}

/// Scene staging failures.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SceneError {
    Venus(VenusError),
    /// A byte offset or buffer length exceeded `u32`.
    Overflow,
}

impl fmt::Display for SceneError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Venus(err) => write!(f, "venus scene error: {err}"),
            Self::Overflow => f.write_str("scene buffer exceeds 4 GiB"),
        }
    }
}

impl std::error::Error for SceneError {}

impl From<VenusError> for SceneError {
    fn from(err: VenusError) -> Self {
        Self::Venus(err)
    }
}

fn push_rect(buffer: &mut Vec<u8>, rect: Rectangle) {
    push_i32(buffer, rect.min.x);
    push_i32(buffer, rect.min.y);
    push_i32(buffer, rect.max.x);
    push_i32(buffer, rect.max.y);
}

fn push_color(buffer: &mut Vec<u8>, color: Color) {
    push_f32(buffer, color.r() as f32 / 255.0);
    push_f32(buffer, color.g() as f32 / 255.0);
    push_f32(buffer, color.b() as f32 / 255.0);
    push_f32(buffer, color.a() as f32 / 255.0);
}

fn push_tile(buffer: &mut Vec<u8>, tile: AtlasTile) {
    push_f32(buffer, tile.rect.x as f32);
    push_f32(buffer, tile.rect.y as f32);
    push_f32(buffer, tile.rect.width as f32);
    push_f32(buffer, tile.rect.height as f32);
}

fn push_u32(buffer: &mut Vec<u8>, value: u32) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

fn push_i32(buffer: &mut Vec<u8>, value: i32) {
    buffer.extend_from_slice(&value.to_le_bytes());
}

fn push_f32(buffer: &mut Vec<u8>, value: f32) {
    buffer.extend_from_slice(&value.to_bits().to_le_bytes());
}
