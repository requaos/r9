//! Neutral Mali pipeline descriptors and per-frame job words.
//!
//! These structures describe what the presenter wants drawn without naming
//! hardware packet bitfields or another GPU's command stream. The kernel
//! Mali driver lowers the job words and pipeline table into Valhall
//! shader/pipeline descriptors and CSF queue commands.

use r9_draw::{Color, Rectangle};

use crate::atlas::{AtlasKind, AtlasRect};
use crate::scene::{Quad, Scene, ScenePrimitive, Shadow};

/// Magic first word of every compiled job buffer.
pub const MALI_JOB_MAGIC: u32 = 0x4D41_4C49;
/// Job buffer format version.
pub const MALI_JOB_VERSION: u32 = 1;
/// Fixed header words before the first command.
pub const MALI_JOB_HEADER_WORDS: usize = 10;
/// Magic first word of each pipeline descriptor record.
pub const MALI_PIPELINE_TABLE_MAGIC: u32 = 0x5049_5045;
/// Pipeline descriptor size in words.
pub const MALI_PIPELINE_DESCRIPTOR_WORDS: usize = 4;
/// Number of pipeline descriptors in the table.
pub const MALI_PIPELINE_COUNT: usize = 5;

/// Texture selector for a textured draw.
pub const MALI_TEXTURE_MONO: u32 = 0;
/// Texture selector for a textured draw.
pub const MALI_TEXTURE_POLY: u32 = 1;

/// Job command opcodes.
pub const MALI_OP_END: u32 = 0;
pub const MALI_OP_SET_PIPELINE: u32 = 1;
pub const MALI_OP_SET_SCISSOR: u32 = 2;
pub const MALI_OP_SET_BLEND: u32 = 3;
pub const MALI_OP_DRAW_SOLID: u32 = 4;
pub const MALI_OP_DRAW_TEXTURED: u32 = 5;

/// Atlas texture formats sampled by the textured pipelines.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MaliTextureFormat {
    None = 0,
    R8 = 1,
    Rgba8 = 2,
}

/// Blend factors understood by the neutral descriptor.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MaliBlendFactor {
    Zero = 0,
    One = 1,
    SrcAlpha = 2,
    InvSrcAlpha = 3,
}

/// Source-over or opaque blend state.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MaliBlendState {
    pub enabled: bool,
    pub color_src: MaliBlendFactor,
    pub color_dst: MaliBlendFactor,
    pub alpha_src: MaliBlendFactor,
    pub alpha_dst: MaliBlendFactor,
}

impl MaliBlendState {
    pub const OPAQUE: Self = Self {
        enabled: false,
        color_src: MaliBlendFactor::One,
        color_dst: MaliBlendFactor::Zero,
        alpha_src: MaliBlendFactor::One,
        alpha_dst: MaliBlendFactor::Zero,
    };

    pub const ALPHA: Self = Self {
        enabled: true,
        color_src: MaliBlendFactor::SrcAlpha,
        color_dst: MaliBlendFactor::InvSrcAlpha,
        alpha_src: MaliBlendFactor::One,
        alpha_dst: MaliBlendFactor::InvSrcAlpha,
    };

    pub const fn encode_word(self) -> u32 {
        ((self.enabled as u32) & 1)
            | (((self.color_src as u32) & 0x7) << 1)
            | (((self.color_dst as u32) & 0x7) << 4)
            | (((self.alpha_src as u32) & 0x7) << 8)
            | (((self.alpha_dst as u32) & 0x7) << 11)
    }
}

/// The five primitive families rendered by the presenter.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum MaliPipelineKind {
    Solid = 0,
    Shadow = 1,
    MonoTextured = 2,
    PolyTextured = 3,
    Underline = 4,
}

impl MaliPipelineKind {
    pub const ALL: [Self; MALI_PIPELINE_COUNT] =
        [Self::Solid, Self::Shadow, Self::MonoTextured, Self::PolyTextured, Self::Underline];

    pub const fn texture_format(self) -> MaliTextureFormat {
        match self {
            Self::Solid | Self::Shadow | Self::Underline => MaliTextureFormat::None,
            Self::MonoTextured => MaliTextureFormat::R8,
            Self::PolyTextured => MaliTextureFormat::Rgba8,
        }
    }

    pub const fn default_blend(self) -> MaliBlendState {
        match self {
            Self::Solid | Self::Underline => MaliBlendState::OPAQUE,
            Self::Shadow | Self::MonoTextured | Self::PolyTextured => MaliBlendState::ALPHA,
        }
    }

    pub const fn descriptor(self) -> MaliPipelineDescriptor {
        MaliPipelineDescriptor {
            kind: self,
            texture: self.texture_format(),
            blend: self.default_blend(),
        }
    }
}

/// One neutral pipeline descriptor record.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MaliPipelineDescriptor {
    pub kind: MaliPipelineKind,
    pub texture: MaliTextureFormat,
    pub blend: MaliBlendState,
}

impl MaliPipelineDescriptor {
    pub const fn for_kind(kind: MaliPipelineKind) -> Self {
        kind.descriptor()
    }

    /// Encode the descriptor as four neutral words.
    pub const fn encode(self) -> [u32; MALI_PIPELINE_DESCRIPTOR_WORDS] {
        [
            MALI_PIPELINE_TABLE_MAGIC,
            (self.kind as u32) | ((self.texture as u32) << 8),
            self.blend.encode_word(),
            1,
        ]
    }
}

/// The pipeline table uploaded once per presenter.
pub const MALI_PIPELINES: [MaliPipelineDescriptor; MALI_PIPELINE_COUNT] = [
    MaliPipelineKind::Solid.descriptor(),
    MaliPipelineKind::Shadow.descriptor(),
    MaliPipelineKind::MonoTextured.descriptor(),
    MaliPipelineKind::PolyTextured.descriptor(),
    MaliPipelineKind::Underline.descriptor(),
];

/// Encode the whole pipeline table in little-endian order.
pub fn pipeline_table_bytes() -> Vec<u8> {
    let mut bytes = Vec::with_capacity(MALI_PIPELINES.len() * MALI_PIPELINE_DESCRIPTOR_WORDS * 4);
    for descriptor in MALI_PIPELINES {
        for word in descriptor.encode() {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
    }
    bytes
}

/// Pack a colour into the job's RGBA memory-order word.
pub fn pack_color(color: Color) -> u32 {
    u32::from(color.r())
        | (u32::from(color.g()) << 8)
        | (u32::from(color.b()) << 16)
        | (u32::from(color.a()) << 24)
}

/// Blob slots referenced by one frame's job.
#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub struct MaliFrameSlots {
    pub pipeline_table: u32,
    pub mono_atlas: u32,
    pub poly_atlas: u32,
    pub target: u32,
}

/// A compiled frame job: header (ten words), command stream, and sentinel.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct MaliJob {
    pub words: Vec<u32>,
    pub draw_calls: usize,
    pub primitives: usize,
}

struct JobBuilder {
    words: Vec<u32>,
    draw_calls: usize,
    width: u32,
    height: u32,
}

impl JobBuilder {
    fn new(width: u32, height: u32, background: Color, slots: MaliFrameSlots) -> Self {
        Self {
            words: vec![
                MALI_JOB_MAGIC,
                MALI_JOB_VERSION,
                width,
                height,
                pack_color(background),
                slots.pipeline_table,
                slots.mono_atlas,
                slots.poly_atlas,
                slots.target,
                0,
            ],
            draw_calls: 0,
            width,
            height,
        }
    }

    fn draw_solid(
        &mut self,
        pipeline: MaliPipelineKind,
        clip: Rectangle,
        rect: Rectangle,
        color: Color,
        radii: [f32; 4],
        blend: MaliBlendState,
    ) {
        self.push_state(pipeline, clip, blend);
        self.words.push(MALI_OP_DRAW_SOLID);
        push_rect(&mut self.words, rect);
        self.words.push(pack_color(color));
        let clamped = clamp_radii(rect, radii);
        for radius in clamped {
            self.words.push(radius.to_bits());
        }
        self.words.push(0);
        self.draw_calls += 1;
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_textured(
        &mut self,
        pipeline: MaliPipelineKind,
        texture: u32,
        clip: Rectangle,
        rect: Rectangle,
        tile: AtlasRect,
        tint: Color,
        blend: MaliBlendState,
    ) {
        self.push_state(pipeline, clip, blend);
        self.words.push(MALI_OP_DRAW_TEXTURED);
        self.words.push(texture);
        push_rect(&mut self.words, rect);
        self.words.push(tile.x);
        self.words.push(tile.y);
        self.words.push(tile.width);
        self.words.push(tile.height);
        self.words.push(pack_color(tint));
        self.words.push(0);
        self.draw_calls += 1;
    }

    fn push_state(&mut self, pipeline: MaliPipelineKind, clip: Rectangle, blend: MaliBlendState) {
        self.words.push(MALI_OP_SET_PIPELINE);
        self.words.push(pipeline as u32);
        self.words.push(MALI_OP_SET_SCISSOR);
        push_rect(&mut self.words, clip);
        self.words.push(MALI_OP_SET_BLEND);
        self.words.push(u32::from(blend.enabled));
        self.words.push(blend.color_src as u32);
        self.words.push(blend.color_dst as u32);
        self.words.push(blend.alpha_src as u32);
        self.words.push(blend.alpha_dst as u32);
    }

    fn finish(mut self, primitives: usize) -> MaliJob {
        self.words.push(MALI_OP_END);
        MaliJob { words: self.words, draw_calls: self.draw_calls, primitives }
    }
}

fn push_rect(words: &mut Vec<u32>, rect: Rectangle) {
    words.push(rect.min.x.max(0) as u32);
    words.push(rect.min.y.max(0) as u32);
    words.push(rect.dx().max(0) as u32);
    words.push(rect.dy().max(0) as u32);
}

fn clamp_radii(rect: Rectangle, radii: [f32; 4]) -> [f32; 4] {
    let max_r = (rect.dx().min(rect.dy()).max(0) as f32 * 0.5).max(0.0);
    radii.map(|radius| radius.max(0.0).min(max_r))
}

fn blend_for_alpha(alpha: u8) -> MaliBlendState {
    if alpha < 255 { MaliBlendState::ALPHA } else { MaliBlendState::OPAQUE }
}

fn clip_rect(bounds: Rectangle, clip: Rectangle, width: u32, height: u32) -> Option<Rectangle> {
    let screen = Rectangle::from_coords(
        0,
        0,
        width.min(i32::MAX as u32) as i32,
        height.min(i32::MAX as u32) as i32,
    );
    bounds.intersect(clip).and_then(|rect| rect.intersect(screen))
}

fn inset_rect(rect: Rectangle, l: f32, t: f32, r: f32, b: f32) -> Rectangle {
    Rectangle::from_coords(
        rect.min.x + l.round() as i32,
        rect.min.y + t.round() as i32,
        rect.max.x - r.round() as i32,
        rect.max.y - b.round() as i32,
    )
}

fn emit_quad(job: &mut JobBuilder, quad: &Quad) {
    if quad.bounds.is_empty() {
        return;
    }
    let max_border = quad.border_widths.iter().copied().fold(0.0f32, f32::max);
    let has_border =
        max_border > 0.0 && quad.border.a() > 0 && quad.border_widths.iter().any(|w| *w > 0.0);
    let Some(clip) = clip_rect(quad.bounds, quad.clip, job.width, job.height) else {
        return;
    };
    if has_border {
        job.draw_solid(
            MaliPipelineKind::Solid,
            clip,
            quad.bounds,
            quad.border,
            quad.corner_radii,
            blend_for_alpha(quad.border.a()),
        );
        if quad.background.a() > 0 {
            let [top, right, bottom, left] = quad.border_widths;
            let inner = inset_rect(quad.bounds, left, top, right, bottom);
            if !inner.is_empty()
                && let Some(inner_clip) = clip_rect(inner, quad.clip, job.width, job.height)
            {
                let radii = quad.corner_radii.map(|r| (r - max_border).max(0.0));
                job.draw_solid(
                    MaliPipelineKind::Solid,
                    inner_clip,
                    inner,
                    quad.background,
                    radii,
                    blend_for_alpha(quad.background.a()),
                );
            }
        }
    } else if quad.background.a() > 0 {
        job.draw_solid(
            MaliPipelineKind::Solid,
            clip,
            quad.bounds,
            quad.background,
            quad.corner_radii,
            blend_for_alpha(quad.background.a()),
        );
    }
}

fn emit_shadow(job: &mut JobBuilder, shadow: &Shadow) {
    if shadow.bounds.is_empty() || shadow.color.a() == 0 {
        return;
    }
    let radii = [shadow.corner_radius.max(0.0); 4];
    if shadow.blur_radius <= 0.5 {
        if let Some(clip) = clip_rect(shadow.bounds, shadow.clip, job.width, job.height) {
            job.draw_solid(
                MaliPipelineKind::Shadow,
                clip,
                shadow.bounds,
                shadow.color,
                radii,
                blend_for_alpha(shadow.color.a()),
            );
        }
        return;
    }
    let layers: usize = if shadow.blur_radius >= 6.0 { 6 } else { 4 };
    let target_a = (shadow.color.a() as f32 / 255.0).clamp(0.01, 0.99);
    let mut weights = [0.0f32; 6];
    let mut weight_sum = 0.0f32;
    for (i, weight) in weights.iter_mut().take(layers).enumerate() {
        let t = (i as f32 + 0.5) / layers as f32;
        *weight = t * t;
        weight_sum += *weight;
    }
    let keep = 1.0 - target_a;
    for (i, &weight) in weights.iter().take(layers).enumerate() {
        let t = (i as f32 + 0.5) / layers as f32;
        let inset = shadow.blur_radius * (1.35 * t - 1.0);
        let rect = inset_rect(shadow.bounds, inset, inset, inset, inset);
        if rect.is_empty() {
            continue;
        }
        let frac = weight / weight_sum;
        let layer_a = (1.0 - keep.powf(frac)) * 255.0;
        let alpha = (layer_a.round() as u32).clamp(2, 255) as u8;
        let color = shadow.color.with_alpha(alpha);
        if let Some(clip) = clip_rect(rect, shadow.clip, job.width, job.height) {
            job.draw_solid(
                MaliPipelineKind::Shadow,
                clip,
                rect,
                color,
                radii,
                blend_for_alpha(alpha),
            );
        }
    }
}

fn emit_sprite(
    job: &mut JobBuilder,
    bounds: Rectangle,
    clip: Rectangle,
    kind: AtlasKind,
    tile: AtlasRect,
    tint: Color,
) {
    if bounds.is_empty() || tint.a() == 0 || tile.width == 0 || tile.height == 0 {
        return;
    }
    let Some(clip) = clip_rect(bounds, clip, job.width, job.height) else {
        return;
    };
    let (pipeline, texture) = match kind {
        AtlasKind::Monochrome => (MaliPipelineKind::MonoTextured, MALI_TEXTURE_MONO),
        AtlasKind::Polychrome => (MaliPipelineKind::PolyTextured, MALI_TEXTURE_POLY),
    };
    job.draw_textured(pipeline, texture, clip, bounds, tile, tint, MaliBlendState::ALPHA);
}

fn emit_underline(job: &mut JobBuilder, underline: &crate::scene::Underline) {
    if underline.bounds.is_empty() || underline.color.a() == 0 {
        return;
    }
    let Some(clip) = clip_rect(underline.bounds, underline.clip, job.width, job.height) else {
        return;
    };
    job.draw_solid(
        MaliPipelineKind::Underline,
        clip,
        underline.bounds,
        underline.color,
        [0.0; 4],
        blend_for_alpha(underline.color.a()),
    );
}

/// Compile a scene into a neutral Mali frame job.
pub fn compile_scene(scene: &Scene, width: u32, height: u32, slots: MaliFrameSlots) -> MaliJob {
    let width = width.max(1);
    let height = height.max(1);
    let mut job = JobBuilder::new(width, height, scene.background, slots);
    for primitive in scene.primitives() {
        match primitive {
            ScenePrimitive::Quad(quad) => emit_quad(&mut job, quad),
            ScenePrimitive::Shadow(shadow) => emit_shadow(&mut job, shadow),
            ScenePrimitive::MonochromeSprite(sprite) => emit_sprite(
                &mut job,
                sprite.bounds,
                sprite.clip,
                AtlasKind::Monochrome,
                sprite.tile.rect,
                sprite.color,
            ),
            ScenePrimitive::PolychromeSprite(sprite) => {
                let alpha = (sprite.opacity.clamp(0.0, 1.0) * 255.0).round() as u8;
                emit_sprite(
                    &mut job,
                    sprite.bounds,
                    sprite.clip,
                    AtlasKind::Polychrome,
                    sprite.tile.rect,
                    Color::WHITE.with_alpha(alpha),
                );
            }
            ScenePrimitive::Underline(underline) => emit_underline(&mut job, underline),
        }
    }
    job.finish(scene.len())
}
