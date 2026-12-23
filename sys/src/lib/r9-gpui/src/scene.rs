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

    fn clear(&mut self) {
        self.bytes.clear();
        self.instances = 0;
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

/// Packs a [`Scene`] into per-family instance arrays.
#[derive(Clone, Debug)]
pub struct SceneBatcher {
    pub bounds: Rectangle,
    quads: FamilyBuffer,
    shadows: FamilyBuffer,
    mono: FamilyBuffer,
    poly: FamilyBuffer,
    underlines: FamilyBuffer,
    uploads: Vec<AtlasUpload>,
}

impl SceneBatcher {
    pub fn new(bounds: Rectangle) -> Self {
        Self {
            bounds,
            quads: FamilyBuffer::new(PrimitiveKind::Quad),
            shadows: FamilyBuffer::new(PrimitiveKind::Shadow),
            mono: FamilyBuffer::new(PrimitiveKind::MonochromeSprite),
            poly: FamilyBuffer::new(PrimitiveKind::PolychromeSprite),
            underlines: FamilyBuffer::new(PrimitiveKind::Underline),
            uploads: Vec::new(),
        }
    }

    pub fn clear(&mut self) {
        self.quads.clear();
        self.shadows.clear();
        self.mono.clear();
        self.poly.clear();
        self.underlines.clear();
        self.uploads.clear();
    }

    pub fn uploads(&self) -> &[AtlasUpload] {
        &self.uploads
    }

    pub fn families(&self) -> [&FamilyBuffer; 5] {
        [&self.quads, &self.shadows, &self.mono, &self.poly, &self.underlines]
    }

    pub fn total_instances(&self) -> u32 {
        self.families().iter().map(|family| family.instances).sum()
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
                self.quads.bytes.extend_from_slice(&bytes);
                self.quads.instances += 1;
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
                self.shadows.bytes.extend_from_slice(&bytes);
                self.shadows.instances += 1;
            }
            ScenePrimitive::MonochromeSprite(sprite) => {
                let mut bytes = Vec::with_capacity(PrimitiveKind::MonochromeSprite.instance_size());
                push_rect(&mut bytes, sprite.bounds);
                push_rect(&mut bytes, sprite.clip);
                push_color(&mut bytes, sprite.color);
                push_tile(&mut bytes, sprite.tile);
                self.mono.bytes.extend_from_slice(&bytes);
                self.mono.instances += 1;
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
                self.poly.bytes.extend_from_slice(&bytes);
                self.poly.instances += 1;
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
                self.underlines.bytes.extend_from_slice(&bytes);
                self.underlines.instances += 1;
            }
        }
    }

    /// Pack a scene and drain the atlas's pending uploads.
    pub fn push_scene(&mut self, scene: &Scene, atlas: &mut GlyphAtlas) -> Result<(), SceneError> {
        if self.bounds != scene.bounds {
            self.bounds = scene.bounds;
        }
        for primitive in scene.primitives() {
            self.push(primitive);
        }
        self.uploads.extend(atlas.take_uploads());
        Ok(())
    }

    /// Allocate the staging blob, encode the command stream, and submit.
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
        let mut staging = Vec::new();
        let mut draw_calls = Vec::new();
        for family in self.families() {
            if family.instances == 0 {
                continue;
            }
            let offset = staging.len();
            staging.extend_from_slice(&family.bytes);
            draw_calls.push(DrawCall {
                kind: family.kind,
                pipeline: family.kind.pipeline(pipelines),
                instances: family.instances,
                byte_offset: offset as u32,
            });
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
        commands.cmd_begin_rendering(
            command_buffer,
            VkExtent2D { width: width.max(1), height: height.max(1) },
            target,
        )?;
        commands.cmd_set_viewport(
            command_buffer,
            0.0,
            0.0,
            width.max(1) as f32,
            height.max(1) as f32,
        )?;
        commands.cmd_set_scissor(
            command_buffer,
            VkRect2D { x: 0, y: 0, width: width.max(1), height: height.max(1) },
        )?;

        for call in &draw_calls {
            let mut constants = Vec::with_capacity(16);
            push_f32(&mut constants, width.max(1) as f32);
            push_f32(&mut constants, height.max(1) as f32);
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
            width: width.max(1),
            height: height.max(1),
            instances: self.total_instances(),
            draw_calls,
            atlas_uploads: self.uploads.clone(),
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
