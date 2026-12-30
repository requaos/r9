//! Valhall v10 (Mali-G610) pipeline descriptors and CSF command-stream encoder
//! for atlas-textured quads, solid fills, shadows, clipping and blending.
//!
//! Descriptor field positions follow the Valhall v10 descriptor layouts used
//! by Panfrost (`genxml/v10.xml`, 32-bit descriptor words, 64-byte descriptor
//! alignment) and the CSF instruction encoders live in [`super::mali_csf`].
//! This module emits portable descriptor words and CSF `RUN_FULLSCREEN` draw
//! commands suitable for a `MaliPresenter`; physical shader ISA binaries and
//! DCD/shader-environment emission are hardware-pending and are not faked
//! here.  Host tests pin descriptor invariants only.

#![forbid(unsafe_code)]

use alloc::vec::Vec;

use port::Result;

use super::mali_csf::{
    cs_error_barrier, cs_flush_cache2, cs_move32, cs_move48, cs_run_fullscreen, cs_sync_add64,
    cs_wait,
};

// ---------------------------------------------------------------------------
// Descriptor geometry and format selectors.
// ---------------------------------------------------------------------------

pub const VALHALL_SCISSOR_WORDS: usize = 2;
pub const VALHALL_BLEND_WORDS: usize = 4;
pub const VALHALL_TEXTURE_WORDS: usize = 8;
pub const VALHALL_SAMPLER_WORDS: usize = 8;
pub const VALHALL_PLANE_WORDS: usize = 8;
pub const VALHALL_RT_WORDS: usize = 16;
pub const VALHALL_FB_WORDS: usize = 16;
pub const VALHALL_DESCRIPTOR_ALIGN: usize = 64;
pub const VALHALL_MAX_DIM: u32 = 16_384;
pub const MAX_PRESENTER_DRAWS: usize = 256;

// Portable descriptor format selector for linear RGBA8/XRGB8888 surfaces.
// Exact Valhall pixel-format packing is hardware-pending.
pub const VALHALL_PIXEL_FORMAT_RGBA8: u32 = 0x1;
pub const VALHALL_INTERNAL_FORMAT_RGBA8: u32 = 1;
pub const VALHALL_WRITEBACK_FORMAT_RGBA8: u32 = 19;
pub const VALHALL_BLOCK_FORMAT_LINEAR: u32 = 2;

pub const VALHALL_DESC_TYPE_SAMPLER: u32 = 1;
pub const VALHALL_DESC_TYPE_TEXTURE: u32 = 2;
pub const VALHALL_DESC_TYPE_PLANE: u32 = 10;
pub const VALHALL_TEXTURE_DIM_2D: u32 = 2;
pub const VALHALL_PLANE_TYPE_GENERIC: u32 = 1;
pub const VALHALL_CLUMP_ORDER_LINEAR: u32 = 2;
pub const VALHALL_CLUMP_FORMAT_RAW32: u32 = 2;
pub const VALHALL_WRAP_REPEAT: u32 = 8;
pub const VALHALL_WRAP_CLAMP_EDGE: u32 = 9;

pub const VALHALL_CHANNEL_R: u32 = 0;
pub const VALHALL_CHANNEL_G: u32 = 1;
pub const VALHALL_CHANNEL_B: u32 = 2;
pub const VALHALL_CHANNEL_A: u32 = 3;

pub const VALHALL_BLEND_OPERAND_A_ZERO: u32 = 1;
pub const VALHALL_BLEND_OPERAND_A_SRC: u32 = 2;
pub const VALHALL_BLEND_OPERAND_A_DEST: u32 = 3;
pub const VALHALL_BLEND_OPERAND_B_SRC_MINUS_DEST: u32 = 0;
pub const VALHALL_BLEND_OPERAND_B_SRC_PLUS_DEST: u32 = 1;
pub const VALHALL_BLEND_OPERAND_B_SRC: u32 = 2;
pub const VALHALL_BLEND_OPERAND_B_DEST: u32 = 3;
pub const VALHALL_BLEND_OPERAND_C_ZERO: u32 = 1;
pub const VALHALL_BLEND_OPERAND_C_SRC: u32 = 2;
pub const VALHALL_BLEND_OPERAND_C_DEST: u32 = 3;
pub const VALHALL_BLEND_OPERAND_C_SRC_ALPHA: u32 = 5;
pub const VALHALL_BLEND_OPERAND_C_DEST_ALPHA: u32 = 6;
pub const VALHALL_BLEND_MODE_FIXED_FUNCTION: u32 = 2;

pub const ERR_SHADER_ATLAS: &str = "mali: atlas descriptor invalid";
pub const ERR_SHADER_DESC: &str = "mali: pipeline descriptor invalid";
pub const ERR_SHADER_DRAW_LIMIT: &str = "mali: presenter draw limit exceeded";

pub const fn valhall_swizzle(r: u32, g: u32, b: u32, a: u32) -> u32 {
    (r & 0x7) | ((g & 0x7) << 3) | ((b & 0x7) << 6) | ((a & 0x7) << 9)
}

pub const fn valhall_rgba_swizzle() -> u32 {
    valhall_swizzle(
        VALHALL_CHANNEL_R,
        VALHALL_CHANNEL_G,
        VALHALL_CHANNEL_B,
        VALHALL_CHANNEL_A,
    )
}

// ---------------------------------------------------------------------------
// Rectangles, scissors and clipping.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ValhallRect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl ValhallRect {
    pub const fn new(x: u32, y: u32, width: u32, height: u32) -> Self {
        Self { x, y, width, height }
    }

    pub fn is_empty(&self) -> bool {
        self.width == 0 || self.height == 0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValhallScissor {
    pub min_x: u16,
    pub min_y: u16,
    pub max_x: u16,
    pub max_y: u16,
}

fn rect_intersection(a: ValhallRect, b: ValhallRect) -> Option<ValhallRect> {
    if a.is_empty() || b.is_empty() {
        return None;
    }
    let ax0 = a.x as u64;
    let ay0 = a.y as u64;
    let ax1 = ax0.checked_add(a.width as u64)?;
    let ay1 = ay0.checked_add(a.height as u64)?;
    let bx0 = b.x as u64;
    let by0 = b.y as u64;
    let bx1 = bx0.checked_add(b.width as u64)?;
    let by1 = by0.checked_add(b.height as u64)?;
    let x0 = ax0.max(bx0);
    let y0 = ay0.max(by0);
    let x1 = ax1.min(bx1);
    let y1 = ay1.min(by1);
    if x0 >= x1 || y0 >= y1 {
        return None;
    }
    let width = x1 - x0;
    let height = y1 - y0;
    if x1 > VALHALL_MAX_DIM as u64 || y1 > VALHALL_MAX_DIM as u64 {
        return None;
    }
    Some(ValhallRect {
        x: x0 as u32,
        y: y0 as u32,
        width: width as u32,
        height: height as u32,
    })
}

pub fn scissor_for_rect(rect: ValhallRect, bounds: ValhallRect) -> Option<ValhallScissor> {
    if bounds.width > VALHALL_MAX_DIM || bounds.height > VALHALL_MAX_DIM {
        return None;
    }
    let clipped = rect_intersection(rect, bounds)?;
    let max_x = clipped.x.checked_add(clipped.width)?;
    let max_y = clipped.y.checked_add(clipped.height)?;
    if max_x > u16::MAX as u32 || max_y > u16::MAX as u32 {
        return None;
    }
    Some(ValhallScissor {
        min_x: clipped.x as u16,
        min_y: clipped.y as u16,
        max_x: max_x as u16,
        max_y: max_y as u16,
    })
}

pub fn encode_scissor(scissor: ValhallScissor) -> [u32; VALHALL_SCISSOR_WORDS] {
    let word0 = (scissor.min_x as u32) | ((scissor.min_y as u32) << 16);
    let word1 = (scissor.max_x as u32) | ((scissor.max_y as u32) << 16);
    [word0, word1]
}

// ---------------------------------------------------------------------------
// Blend descriptor (Bloom/Blend state).
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValhallBlendMode {
    Opaque,
    SrcAlpha,
    PremultipliedAlpha,
    Additive,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ValhallBlendState {
    pub mode: ValhallBlendMode,
    pub constant: u16,
    pub color_mask: u8,
    pub srgb: bool,
    pub alpha_to_one: bool,
}

impl ValhallBlendState {
    pub const fn opaque() -> Self {
        Self {
            mode: ValhallBlendMode::Opaque,
            constant: 0,
            color_mask: 0xf,
            srgb: false,
            alpha_to_one: false,
        }
    }

    pub const fn src_alpha() -> Self {
        Self {
            mode: ValhallBlendMode::SrcAlpha,
            constant: 0,
            color_mask: 0xf,
            srgb: false,
            alpha_to_one: false,
        }
    }

    pub const fn premultiplied() -> Self {
        Self {
            mode: ValhallBlendMode::PremultipliedAlpha,
            constant: 0,
            color_mask: 0xf,
            srgb: false,
            alpha_to_one: false,
        }
    }

    pub const fn additive() -> Self {
        Self {
            mode: ValhallBlendMode::Additive,
            constant: 0,
            color_mask: 0xf,
            srgb: false,
            alpha_to_one: false,
        }
    }
}

const fn blend_function(a: u32, neg_a: bool, b: u32, neg_b: bool, c: u32, invert_c: bool) -> u32 {
    (a & 0x3)
        | ((neg_a as u32) << 3)
        | ((b & 0x3) << 4)
        | ((neg_b as u32) << 7)
        | ((c & 0x7) << 8)
        | ((invert_c as u32) << 11)
}

pub fn encode_blend(state: ValhallBlendState) -> [u32; VALHALL_BLEND_WORDS] {
    let (enabled, function) = match state.mode {
        ValhallBlendMode::Opaque => {
            let f = blend_function(
                VALHALL_BLEND_OPERAND_A_SRC,
                false,
                VALHALL_BLEND_OPERAND_B_SRC,
                false,
                VALHALL_BLEND_OPERAND_C_ZERO,
                false,
            );
            (false, f)
        }
        ValhallBlendMode::SrcAlpha => {
            let f = blend_function(
                VALHALL_BLEND_OPERAND_A_DEST,
                false,
                VALHALL_BLEND_OPERAND_B_SRC_MINUS_DEST,
                false,
                VALHALL_BLEND_OPERAND_C_SRC_ALPHA,
                false,
            );
            (true, f)
        }
        ValhallBlendMode::PremultipliedAlpha => {
            let f = blend_function(
                VALHALL_BLEND_OPERAND_A_SRC,
                false,
                VALHALL_BLEND_OPERAND_B_DEST,
                false,
                VALHALL_BLEND_OPERAND_C_SRC_ALPHA,
                true,
            );
            (true, f)
        }
        ValhallBlendMode::Additive => {
            let f = blend_function(
                VALHALL_BLEND_OPERAND_A_DEST,
                false,
                VALHALL_BLEND_OPERAND_B_SRC,
                false,
                VALHALL_BLEND_OPERAND_C_SRC_ALPHA,
                false,
            );
            (true, f)
        }
    };
    let word0 = ((state.alpha_to_one as u32) << 8)
        | ((enabled as u32) << 9)
        | ((state.srgb as u32) << 10)
        | ((state.constant as u32) << 16);
    let word1 = (function & 0xfff)
        | ((function & 0xfff) << 12)
        | (((state.color_mask & 0xf) as u32) << 28);
    let word2 = VALHALL_BLEND_MODE_FIXED_FUNCTION | ((4 - 1) << 3);
    let word3 = VALHALL_PIXEL_FORMAT_RGBA8 & 0x3f_ffff;
    [word0, word1, word2, word3]
}

// ---------------------------------------------------------------------------
// Atlas texture, plane and sampler descriptors.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasRegion {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasUv {
    pub u0: u16,
    pub v0: u16,
    pub u1: u16,
    pub v1: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasTexture {
    pub base_gpu_va: u64,
    pub width: u32,
    pub height: u32,
    pub row_stride: u32,
    pub format: u32,
    pub swizzle: u32,
    pub levels: u8,
}

impl AtlasTexture {
    pub fn new(
        base_gpu_va: u64,
        width: u32,
        height: u32,
        row_stride: u32,
        format: u32,
        swizzle: u32,
        levels: u8,
    ) -> Result<Self> {
        let texture =
            Self { base_gpu_va, width, height, row_stride, format, swizzle, levels };
        texture.validate()?;
        Ok(texture)
    }

    pub fn validate(&self) -> Result<()> {
        if self.width == 0
            || self.height == 0
            || self.width > VALHALL_MAX_DIM
            || self.height > VALHALL_MAX_DIM
        {
            return Err(ERR_SHADER_ATLAS);
        }
        if self.base_gpu_va & (VALHALL_DESCRIPTOR_ALIGN as u64 - 1) != 0 {
            return Err(ERR_SHADER_ATLAS);
        }
        if self.format > 0x3f_ffff || self.swizzle > 0xfff {
            return Err(ERR_SHADER_ATLAS);
        }
        let Some(row_bytes) = self.width.checked_mul(4) else {
            return Err(ERR_SHADER_ATLAS);
        };
        if !self.row_stride.is_multiple_of(4) || self.row_stride < row_bytes {
            return Err(ERR_SHADER_ATLAS);
        }
        if self.levels == 0 || self.levels > 16 {
            return Err(ERR_SHADER_ATLAS);
        }
        let _ = self
            .row_stride
            .checked_mul(self.height)
            .ok_or(ERR_SHADER_ATLAS)?;
        Ok(())
    }

    pub fn size_bytes(&self) -> Result<u32> {
        self.validate()?;
        self.row_stride.checked_mul(self.height).ok_or(ERR_SHADER_ATLAS)
    }

    pub fn texture_descriptor(&self) -> Result<[u32; VALHALL_TEXTURE_WORDS]> {
        self.validate()?;
        let mut words = [0u32; VALHALL_TEXTURE_WORDS];
        words[0] = VALHALL_DESC_TYPE_TEXTURE
            | (VALHALL_TEXTURE_DIM_2D << 4)
            | (1 << 9)
            | ((self.format & 0x3f_ffff) << 10);
        words[1] = (self.width - 1) | ((self.height - 1) << 16);
        words[2] = (self.swizzle & 0xfff) | (((self.levels - 1) as u32) << 16);
        words[3] = 0;
        words[4] = self.base_gpu_va as u32;
        words[5] = (self.base_gpu_va >> 32) as u32;
        words[6] = 0;
        words[7] = 0;
        Ok(words)
    }

    pub fn plane_descriptor(&self) -> Result<[u32; VALHALL_PLANE_WORDS]> {
        let size = self.size_bytes()?;
        let mut words = [0u32; VALHALL_PLANE_WORDS];
        words[0] = VALHALL_DESC_TYPE_PLANE
            | (VALHALL_PLANE_TYPE_GENERIC << 4)
            | (VALHALL_CLUMP_ORDER_LINEAR << 8)
            | (VALHALL_CLUMP_FORMAT_RAW32 << 24);
        words[1] = size;
        words[2] = self.base_gpu_va as u32;
        words[3] = (self.base_gpu_va >> 32) as u32;
        words[4] = self.row_stride;
        words[5] = 0;
        words[6] = size;
        words[7] = (self.width - 1) | ((self.height - 1) << 16);
        Ok(words)
    }

    pub fn uv_for(&self, region: AtlasRegion) -> Result<AtlasUv> {
        self.validate()?;
        if region.width == 0 || region.height == 0 {
            return Err(ERR_SHADER_ATLAS);
        }
        let x1 = region.x.checked_add(region.width).ok_or(ERR_SHADER_ATLAS)?;
        let y1 = region.y.checked_add(region.height).ok_or(ERR_SHADER_ATLAS)?;
        if x1 > self.width || y1 > self.height {
            return Err(ERR_SHADER_ATLAS);
        }
        let scale = 65_535u64;
        let u0 = ((region.x as u64 * scale) / self.width as u64) as u16;
        let v0 = ((region.y as u64 * scale) / self.height as u64) as u16;
        let u1 = ((x1 as u64 * scale) / self.width as u64).min(65_535) as u16;
        let v1 = ((y1 as u64 * scale) / self.height as u64).min(65_535) as u16;
        Ok(AtlasUv { u0, v0, u1, v1 })
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ValhallWrap {
    Repeat,
    ClampToEdge,
}

impl ValhallWrap {
    pub const fn as_u32(self) -> u32 {
        match self {
            Self::Repeat => VALHALL_WRAP_REPEAT,
            Self::ClampToEdge => VALHALL_WRAP_CLAMP_EDGE,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AtlasSampler {
    pub wrap: ValhallWrap,
    pub normalized: bool,
    pub minify_nearest: bool,
    pub magnify_nearest: bool,
    pub srgb_override: bool,
}

impl AtlasSampler {
    pub const fn clamp_edge() -> Self {
        Self {
            wrap: ValhallWrap::ClampToEdge,
            normalized: true,
            minify_nearest: false,
            magnify_nearest: false,
            srgb_override: false,
        }
    }
}

pub fn encode_sampler(sampler: AtlasSampler) -> [u32; VALHALL_SAMPLER_WORDS] {
    let wrap = sampler.wrap.as_u32();
    let mut words = [0u32; VALHALL_SAMPLER_WORDS];
    words[0] = VALHALL_DESC_TYPE_SAMPLER
        | (wrap << 8)
        | (wrap << 12)
        | (wrap << 16)
        | (1 << 21)
        | ((sampler.srgb_override as u32) << 22)
        | (1 << 23)
        | ((sampler.normalized as u32) << 25)
        | (1 << 26)
        | ((sampler.minify_nearest as u32) << 27)
        | ((sampler.magnify_nearest as u32) << 28);
    words[1] = 0;
    words[2] = 0;
    words
}

// ---------------------------------------------------------------------------
// Framebuffer and render-target descriptors.
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramebufferParams {
    pub width: u32,
    pub height: u32,
    pub bounds: ValhallRect,
    pub rt_count: u8,
}

impl FramebufferParams {
    pub fn new(width: u32, height: u32, rt_count: u8) -> Result<Self> {
        let params = Self {
            width,
            height,
            bounds: ValhallRect::new(0, 0, width, height),
            rt_count,
        };
        params.validate()?;
        Ok(params)
    }

    pub fn validate(&self) -> Result<()> {
        if self.width == 0
            || self.height == 0
            || self.width > VALHALL_MAX_DIM
            || self.height > VALHALL_MAX_DIM
        {
            return Err(ERR_SHADER_DESC);
        }
        if self.rt_count == 0 || self.rt_count > 8 {
            return Err(ERR_SHADER_DESC);
        }
        let b = self.bounds;
        if b.width == 0 || b.height == 0 {
            return Err(ERR_SHADER_DESC);
        }
        let max_x = b.x.checked_add(b.width).ok_or(ERR_SHADER_DESC)?;
        let max_y = b.y.checked_add(b.height).ok_or(ERR_SHADER_DESC)?;
        if max_x > self.width || max_y > self.height {
            return Err(ERR_SHADER_DESC);
        }
        Ok(())
    }
}

pub fn encode_framebuffer(params: FramebufferParams) -> Result<[u32; VALHALL_FB_WORDS]> {
    params.validate()?;
    let mut words = [0u32; VALHALL_FB_WORDS];
    words[8] = (params.width - 1) | ((params.height - 1) << 16);
    let min_x = params.bounds.x;
    let min_y = params.bounds.y;
    let max_x = params.bounds.x + params.bounds.width;
    let max_y = params.bounds.y + params.bounds.height;
    words[9] = (min_x & 0xffff) | ((min_y & 0xffff) << 16);
    words[10] = (max_x & 0xffff) | ((max_y & 0xffff) << 16);
    words[11] = ((params.rt_count - 1) as u32) << 19;
    Ok(words)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderTargetDescriptor {
    pub base_gpu_va: u64,
    pub row_stride: u32,
    pub height: u32,
    pub clear: [u32; 4],
}

pub fn encode_rgb_render_target(rt: &RenderTargetDescriptor) -> Result<[u32; VALHALL_RT_WORDS]> {
    if rt.base_gpu_va & (VALHALL_DESCRIPTOR_ALIGN as u64 - 1) != 0 {
        return Err(ERR_SHADER_DESC);
    }
    if rt.height == 0 || rt.row_stride == 0 || !rt.row_stride.is_multiple_of(4) {
        return Err(ERR_SHADER_DESC);
    }
    let surface_stride = rt.row_stride.checked_mul(rt.height).ok_or(ERR_SHADER_DESC)?;
    let mut words = [0u32; VALHALL_RT_WORDS];
    words[0] = VALHALL_INTERNAL_FORMAT_RGBA8 << 26;
    words[1] = 1
        | (VALHALL_WRITEBACK_FORMAT_RGBA8 << 3)
        | (VALHALL_BLOCK_FORMAT_LINEAR << 8)
        | (valhall_rgba_swizzle() << 16);
    words[8] = rt.base_gpu_va as u32;
    words[9] = (rt.base_gpu_va >> 32) as u32;
    words[10] = rt.row_stride;
    words[11] = surface_stride;
    words[12] = rt.clear[0];
    words[13] = rt.clear[1];
    words[14] = rt.clear[2];
    words[15] = rt.clear[3];
    Ok(words)
}

// ---------------------------------------------------------------------------
// CSF command stream builder and presenter frame encoding.
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CsfCommandStream {
    words: Vec<u64>,
}

impl CsfCommandStream {
    pub fn new() -> Self {
        Self { words: Vec::new() }
    }

    pub fn push(&mut self, instr: u64) {
        self.words.push(instr);
    }

    pub fn len_words(&self) -> usize {
        self.words.len()
    }

    pub fn is_empty(&self) -> bool {
        self.words.is_empty()
    }

    pub fn words(&self) -> &[u64] {
        &self.words
    }

    pub fn into_words(self) -> Vec<u64> {
        self.words
    }

    pub fn emit_run_fullscreen(&mut self, dcd_index: u8, flags: u32) -> Result<()> {
        self.words.push(cs_run_fullscreen(dcd_index, flags, false));
        Ok(())
    }

    pub fn emit_wait(&mut self, wait_mask: u16) {
        self.words.push(cs_wait(wait_mask, false));
    }

    pub fn emit_sync_add64(
        &mut self,
        scope: u8,
        error_propagate: bool,
        wait_mask: u16,
        data_reg: u8,
        addr_reg: u8,
        signal_slot: u8,
    ) {
        self.words.push(cs_sync_add64(scope, error_propagate, wait_mask, data_reg, addr_reg, signal_slot));
    }

    pub fn emit_error_barrier(&mut self) {
        self.words.push(cs_error_barrier());
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentOp {
    SolidFill { rect: ValhallRect, color: u32 },
    Shadow { rect: ValhallRect, color: u32, spread: u16 },
    AtlasQuad { rect: ValhallRect, region: AtlasRegion, tint: u32 },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresentPipeline {
    pub width: u32,
    pub height: u32,
    pub target_base_gpu_va: u64,
    pub target_stride: u32,
    pub clear: [u32; 4],
    pub atlas: AtlasTexture,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresentDrawKind {
    SolidFill,
    Shadow,
    AtlasQuad,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EncodedPresenterDraw {
    pub kind: PresentDrawKind,
    pub scissor: [u32; 2],
    pub blend: [u32; 4],
    pub uv: Option<AtlasUv>,
    pub color: u32,
    pub dcd_index: u8,
    pub draw_word: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedPresenterFrame {
    pub fb: [u32; VALHALL_FB_WORDS],
    pub rt: [u32; VALHALL_RT_WORDS],
    pub texture: [u32; VALHALL_TEXTURE_WORDS],
    pub plane: [u32; VALHALL_PLANE_WORDS],
    pub sampler: [u32; VALHALL_SAMPLER_WORDS],
    pub blend_opaque: [u32; VALHALL_BLEND_WORDS],
    pub blend_alpha: [u32; VALHALL_BLEND_WORDS],
    pub stream: CsfCommandStream,
    pub draws: Vec<EncodedPresenterDraw>,
}

fn expanded_shadow_rect(rect: ValhallRect, spread: u16) -> Option<ValhallRect> {
    if rect.is_empty() {
        return None;
    }
    let spread = spread as u32;
    let x0 = rect.x.saturating_sub(spread);
    let y0 = rect.y.saturating_sub(spread);
    let x1 = rect.x.checked_add(rect.width)?.checked_add(spread)?;
    let y1 = rect.y.checked_add(rect.height)?.checked_add(spread)?;
    if x1 <= x0 || y1 <= y0 {
        return None;
    }
    Some(ValhallRect::new(x0, y0, x1 - x0, y1 - y0))
}

pub fn encode_presenter_frame(
    pipeline: &PresentPipeline,
    ops: &[PresentOp],
) -> Result<EncodedPresenterFrame> {
    if ops.len() > MAX_PRESENTER_DRAWS {
        return Err(ERR_SHADER_DRAW_LIMIT);
    }
    let fb_params = FramebufferParams::new(
        pipeline.width,
        pipeline.height,
        1,
    )?;
    let fb = encode_framebuffer(fb_params)?;
    let rt = encode_rgb_render_target(&RenderTargetDescriptor {
        base_gpu_va: pipeline.target_base_gpu_va,
        row_stride: pipeline.target_stride,
        height: pipeline.height,
        clear: pipeline.clear,
    })?;
    let texture = pipeline.atlas.texture_descriptor()?;
    let plane = pipeline.atlas.plane_descriptor()?;
    let sampler = encode_sampler(AtlasSampler::clamp_edge());
    let blend_opaque = encode_blend(ValhallBlendState::opaque());
    let blend_alpha = encode_blend(ValhallBlendState::src_alpha());
    let bounds = ValhallRect::new(0, 0, pipeline.width, pipeline.height);
    let mut stream = CsfCommandStream::new();
    let mut draws = Vec::new();
    for op in ops {
        let (rect, kind, blend, uv, color) = match *op {
            PresentOp::SolidFill { rect, color } => {
                (rect, PresentDrawKind::SolidFill, blend_opaque, None, color)
            }
            PresentOp::Shadow { rect, color, spread } => {
                let Some(expanded) = expanded_shadow_rect(rect, spread) else {
                    continue;
                };
                (expanded, PresentDrawKind::Shadow, blend_alpha, None, color)
            }
            PresentOp::AtlasQuad { rect, region, tint } => {
                let uv = pipeline.atlas.uv_for(region)?;
                (rect, PresentDrawKind::AtlasQuad, blend_alpha, Some(uv), tint)
            }
        };
        let Some(scissor) = scissor_for_rect(rect, bounds) else {
            continue;
        };
        let dcd_index = draws.len() as u8;
        let draw_word = cs_run_fullscreen(dcd_index, 0, false);
        stream.emit_run_fullscreen(dcd_index, 0)?;
        draws.push(EncodedPresenterDraw {
            kind,
            scissor: encode_scissor(scissor),
            blend,
            uv,
            color,
            dcd_index,
            draw_word,
        });
    }
    stream.emit_error_barrier();
    Ok(EncodedPresenterFrame {
        fb,
        rt,
        texture,
        plane,
        sampler,
        blend_opaque,
        blend_alpha,
        stream,
        draws,
    })
}


// ---------------------------------------------------------------------------
// Native `#G/mali` presenter job lowering.
// ---------------------------------------------------------------------------
//
// The userland `MaliPresenter` submits neutral job words (`MALI_JOB_MAGIC`).
// The kernel lowers each frame into compute shader dispatches on the Panthor
// CSF core: one 16x16 workgroup grid per clipped draw, with per-draw push
// constants in an internal scratch blob.  The shaders rasterize into the
// ARGB8888 target blob in the layout VOP2 scans out (B,G,R,A bytes).

pub const MALI_JOB_MAGIC: u32 = 0x4D41_4C49;
pub const MALI_JOB_VERSION: u32 = 1;
pub const MALI_JOB_HEADER_WORDS: usize = 10;
pub const MALI_OP_END: u32 = 0;
pub const MALI_OP_SET_PIPELINE: u32 = 1;
pub const MALI_OP_SET_SCISSOR: u32 = 2;
pub const MALI_OP_SET_BLEND: u32 = 3;
pub const MALI_OP_DRAW_SOLID: u32 = 4;
pub const MALI_OP_DRAW_TEXTURED: u32 = 5;
pub const MALI_TEXTURE_MONO: u32 = 0;
pub const MALI_TEXTURE_POLY: u32 = 1;

/// Internal scratch blob layout (relative to its GPU VA).
pub const SCRATCH_SIZE: u64 = 0x10000;
pub const SCRATCH_SHADER_SOLID: u64 = 0x0000;
pub const SCRATCH_SHADER_MONO: u64 = 0x0400;
pub const SCRATCH_SHADER_POLY: u64 = 0x0800;
pub const SCRATCH_SPD_SOLID: u64 = 0x1000;
pub const SCRATCH_SPD_MONO: u64 = 0x1020;
pub const SCRATCH_SPD_POLY: u64 = 0x1040;
pub const SCRATCH_TSD: u64 = 0x1080;
pub const SCRATCH_SRT: u64 = 0x10C0;
pub const SCRATCH_FAU_BASE: u64 = 0x2000;
pub const SCRATCH_FAU_STRIDE: u64 = 128;
pub const SCRATCH_DUMMY: u64 = 0xF000;
pub const FAU_SLOTS: u32 = 28;
pub const INV_255_F32_BITS: u32 = 0x3B80_8081;

pub const PRESENTER_SHADER_SOLID: [u64; 37] = [
    0x0110D400000000C0, 0x0110D500000001C0, 0x0110D6000000FFC0, 0x0091D7000000009A, 
    0x0150D8041415963C, 0x0150D8041418973D, 0x00A0C6000000943C, 0x00A0C7000000953D, 
    0x00A0C400000A8C07, 0x00A0C40000000604, 0x01A3C20020270480, 0x0150C20398021418, 
    0x0150C30399031418, 0x0060898218000042, 0x0091CA0000000082, 0x0090CE0000190018, 
    0x0090CC003011000A, 0x00B2CC0000C00E0C, 0x00B2C80000C0170C, 0x0090CD000011000A, 
    0x0090CE001011000A, 0x0090CF002011000A, 0x0890D00020110009, 0x0090D10010110009, 
    0x0090D20000110009, 0x00A4D3100000100D, 0x00B2D30000100813, 0x00A4D0100000110E, 
    0x00B2D00000110810, 0x00A4D1100000120F, 0x00B2D10000120811, 0x0090CD00001C0013, 
    0x0090CE00001C0010, 0x0090CF00001C0011, 0x00BDC10000C0160D, 0x00BDC00000010E0F, 
    0x7861400218000042, 
];

pub const PRESENTER_SHADER_MONO: [u64; 49] = [
    0x0110D400000000C0, 0x0110D500000001C0, 0x0110D6000000FFC0, 0x0091D7000000009A, 
    0x0150D8041415963C, 0x0150D8041418973D, 0x00A0C6000000943C, 0x00A0C7000000953D, 
    0x00A0C400000A8C07, 0x00A0C40000000604, 0x01A3C20020270480, 0x0150C20398021418, 
    0x0150C30399031418, 0x0060898218000042, 0x00A0D00000009006, 0x00A0D10000009107, 
    0x0110D200000400C0, 0x00A0C400000A1211, 0x00A0C40000001004, 0x01A3DA002007048E, 
    0x0150DA03981A1418, 0x0150DB03991B1418, 0x00608A824000005A, 0x0091CB0000000082, 
    0x0090CE0000190018, 0x1090CC000011000A, 0x0090CD003011000B, 0x00B2CC0000C00D0C, 
    0x00B2CC0000C00E0C, 0x00B2CC0000C0170C, 0x00B2C80000C0170C, 0x0090CD000011000B, 
    0x0090CE001011000B, 0x0090CF002011000B, 0x0890D00020110009, 0x0090D10010110009, 
    0x0090D20000110009, 0x00A4D3100000100D, 0x00B2D30000100813, 0x00A4D0100000110E, 
    0x00B2D00000110810, 0x00A4D1100000120F, 0x00B2D10000120811, 0x0090CD00001C0013, 
    0x0090CE00001C0010, 0x0090CF00001C0011, 0x00BDC10000C0160D, 0x00BDC00000010E0F, 
    0x7861400218000042, 
];

pub const PRESENTER_SHADER_POLY: [u64; 49] = [
    0x0110D400000000C0, 0x0110D500000001C0, 0x0110D6000000FFC0, 0x0091D7000000009A, 
    0x0150D8041415963C, 0x0150D8041418973D, 0x00A0C6000000943C, 0x00A0C7000000953D, 
    0x00A0C400000A8C07, 0x00A0C40000000604, 0x01A3C20020270480, 0x0150C20398021418, 
    0x0150C30399031418, 0x0060898218000042, 0x00A0D00000009006, 0x00A0D10000009107, 
    0x0110D200000400C0, 0x00A0C400000A1211, 0x00A0C40000001004, 0x01A3DA002027048E, 
    0x0150DA03981A1418, 0x0150DB03991B1418, 0x00608A825800005A, 0x0091CB0000000082, 
    0x0090CE0000190018, 0x1090CC003011000A, 0x0090CD003011000B, 0x00B2CC0000C00D0C, 
    0x00B2CC0000C00E0C, 0x00B2CC0000C0170C, 0x00B2C80000C0170C, 0x0090CD000011000A, 
    0x0090CE001011000A, 0x0090CF002011000A, 0x0890D00020110009, 0x0090D10010110009, 
    0x0090D20000110009, 0x00A4D3100000100D, 0x00B2D30000100813, 0x00A4D0100000110E, 
    0x00B2D00000110810, 0x00A4D1100000120F, 0x00B2D10000120811, 0x0090CD00001C0013, 
    0x0090CE00001C0010, 0x0090CF00001C0011, 0x00BDC10000C0160D, 0x00BDC00000010E0F, 
    0x7861400218000042, 
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PresenterDrawKind {
    Solid,
    Mono,
    Poly,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PresenterDraw {
    pub kind: PresenterDrawKind,
    /// Clipped dispatch rectangle in screen coordinates.
    pub rect: ValhallRect,
    /// Packed RGBA job colour (solid colour or tint).
    pub color: u32,
    pub radii: [u32; 4],
    pub atlas_dx: i32,
    pub atlas_dy: i32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PresenterFrame {
    pub width: u32,
    pub height: u32,
    pub target_slot: u32,
    pub mono_slot: u32,
    pub poly_slot: u32,
    pub draws: Vec<PresenterDraw>,
}

pub struct PresenterSubmission {
    pub cs: Vec<u8>,
    pub fau: Vec<u8>,
}

fn take_words<'a>(words: &'a [u32], index: &mut usize, count: usize) -> Result<&'a [u32]> {
    let start = *index;
    let end = start.checked_add(count).ok_or("mali: job length overflow")?;
    if end > words.len() {
        return Err("mali: truncated presenter job");
    }
    *index = end;
    Ok(&words[start..end])
}

fn word_rect(words: &[u32]) -> ValhallRect {
    ValhallRect::new(words[0], words[1], words[2], words[3])
}

fn clip_to_screen(rect: ValhallRect, clip: ValhallRect, width: u32, height: u32) -> Option<ValhallRect> {
    let screen = ValhallRect::new(0, 0, width, height);
    let clipped = rect_intersection(rect, clip)?;
    rect_intersection(clipped, screen)
}

/// Parse a userland neutral Mali job into clipped draws for the compute
/// rasterizer.  The scene background is emitted as the first full-screen
/// opaque solid draw.
pub fn parse_presenter_job(bytes: &[u8]) -> Result<PresenterFrame> {
    if bytes.len() < MALI_JOB_HEADER_WORDS * 4 || !bytes.len().is_multiple_of(4) {
        return Err("mali: malformed presenter job length");
    }
    let mut words = Vec::with_capacity(bytes.len() / 4);
    for chunk in bytes.chunks_exact(4) {
        words.push(u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
    }
    if words[0] != MALI_JOB_MAGIC {
        return Err("mali: bad presenter job magic");
    }
    if words[1] != MALI_JOB_VERSION {
        return Err("mali: unsupported presenter job version");
    }
    let width = words[2];
    let height = words[3];
    if width == 0 || height == 0 || width > VALHALL_MAX_DIM || height > VALHALL_MAX_DIM {
        return Err("mali: bad presenter geometry");
    }
    let background = words[4];
    let mono_slot = words[6];
    let poly_slot = words[7];
    let target_slot = words[8];
    let screen = ValhallRect::new(0, 0, width, height);
    let mut draws = Vec::new();
    draws.push(PresenterDraw {
        kind: PresenterDrawKind::Solid,
        rect: screen,
        color: (background & 0x00FF_FFFF) | 0xFF00_0000,
        radii: [0; 4],
        atlas_dx: 0,
        atlas_dy: 0,
    });
    let mut clip = screen;
    let mut index = MALI_JOB_HEADER_WORDS;
    while index < words.len() {
        let op = words[index];
        index += 1;
        match op {
            MALI_OP_END => break,
            MALI_OP_SET_PIPELINE => {
                let w = take_words(&words, &mut index, 1)?;
                if w[0] >= 5 {
                    return Err("mali: bad presenter pipeline kind");
                }
            }
            MALI_OP_SET_SCISSOR => {
                let w = take_words(&words, &mut index, 4)?;
                clip = word_rect(w);
            }
            MALI_OP_SET_BLEND => {
                let _ = take_words(&words, &mut index, 5)?;
            }
            MALI_OP_DRAW_SOLID => {
                let w = take_words(&words, &mut index, 10)?;
                let rect = word_rect(&w[0..4]);
                let color = w[4];
                let radii = [w[5], w[6], w[7], w[8]];
                if let Some(clipped) = clip_to_screen(rect, clip, width, height) {
                    if draws.len() >= MAX_PRESENTER_DRAWS {
                        return Err(ERR_SHADER_DRAW_LIMIT);
                    }
                    draws.push(PresenterDraw {
                        kind: PresenterDrawKind::Solid,
                        rect: clipped,
                        color,
                        radii,
                        atlas_dx: 0,
                        atlas_dy: 0,
                    });
                }
            }
            MALI_OP_DRAW_TEXTURED => {
                let w = take_words(&words, &mut index, 11)?;
                let texture = w[0];
                let rect = word_rect(&w[1..5]);
                let tile = word_rect(&w[5..9]);
                let tint = w[9];
                let kind = match texture {
                    MALI_TEXTURE_MONO => PresenterDrawKind::Mono,
                    MALI_TEXTURE_POLY => PresenterDrawKind::Poly,
                    _ => return Err("mali: bad presenter texture selector"),
                };
                if let Some(clipped) = clip_to_screen(rect, clip, width, height) {
                    if draws.len() >= MAX_PRESENTER_DRAWS {
                        return Err(ERR_SHADER_DRAW_LIMIT);
                    }
                    draws.push(PresenterDraw {
                        kind,
                        rect: clipped,
                        color: tint,
                        radii: [0; 4],
                        atlas_dx: tile.x as i32 - rect.x as i32,
                        atlas_dy: tile.y as i32 - rect.y as i32,
                    });
                }
            }
            _ => return Err("mali: unknown presenter opcode"),
        }
    }
    Ok(PresenterFrame { width, height, target_slot, mono_slot, poly_slot, draws })
}

fn write_u32_le(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn push_cs_word(out: &mut Vec<u8>, word: u64) {
    out.extend_from_slice(&word.to_le_bytes());
}

pub fn draw_fau_words(
    frame: &PresenterFrame,
    draw: &PresenterDraw,
    scratch_base: u64,
    target_va: u64,
    atlas_va: u64,
) -> [u32; 28] {
    let dummy_va = scratch_base + SCRATCH_DUMMY;
    let mut w = [0u32; 28];
    w[0] = target_va as u32;
    w[1] = (target_va >> 32) as u32;
    w[2] = draw.color;
    w[3] = 0;
    w[4] = draw.rect.x;
    w[5] = draw.rect.y;
    w[6] = draw.rect.width;
    w[7] = draw.rect.height;
    w[8] = draw.radii[0];
    w[9] = draw.radii[1];
    w[10] = draw.radii[2];
    w[11] = draw.radii[3];
    w[12] = frame.width;
    w[13] = frame.height;
    w[14] = atlas_va as u32;
    w[15] = (atlas_va >> 32) as u32;
    w[16] = draw.atlas_dx as u32;
    w[17] = draw.atlas_dy as u32;
    w[18] = 0;
    w[19] = 0;
    w[20] = draw.rect.x;
    w[21] = draw.rect.y;
    w[22] = draw.rect.width;
    w[23] = draw.rect.height;
    w[24] = dummy_va as u32;
    w[25] = (dummy_va >> 32) as u32;
    w[26] = INV_255_F32_BITS;
    w[27] = 0;
    w
}

/// Lower a parsed frame into a CSF compute stream and the per-draw push
/// constant bytes to write into the scratch blob.
pub fn lower_presenter_frame(
    frame: &PresenterFrame,
    scratch_base: u64,
    target_va: u64,
    mono_va: u64,
    poly_va: u64,
) -> Result<PresenterSubmission> {
    let mut cs = Vec::with_capacity(frame.draws.len() * 128 + 64);
    let mut fau = Vec::with_capacity(frame.draws.len() * SCRATCH_FAU_STRIDE as usize);
    fau.resize(frame.draws.len() * SCRATCH_FAU_STRIDE as usize, 0);
    let srt_va = scratch_base + SCRATCH_SRT;
    let tsd_va = scratch_base + SCRATCH_TSD;
    // Select scoreboard entry 0 for endpoint (compute) tasks and "other"
    // tasks, matching the wait mask used after each RUN_COMPUTE.
    push_cs_word(&mut cs, (23u64 << 56) | 0);
    for (i, draw) in frame.draws.iter().enumerate() {
        let (spd_off, atlas_va) = match draw.kind {
            PresenterDrawKind::Solid => (SCRATCH_SPD_SOLID, 0u64),
            PresenterDrawKind::Mono => (SCRATCH_SPD_MONO, mono_va),
            PresenterDrawKind::Poly => (SCRATCH_SPD_POLY, poly_va),
        };
        let fau_va = scratch_base + SCRATCH_FAU_BASE + i as u64 * SCRATCH_FAU_STRIDE;
        let words = draw_fau_words(frame, draw, scratch_base, target_va, atlas_va);
        let base = i * SCRATCH_FAU_STRIDE as usize;
        for (j, word) in words.iter().enumerate() {
            write_u32_le(&mut fau, base + j * 4, *word);
        }
        let wg_x = (draw.rect.width + 15) / 16;
        let wg_y = (draw.rect.height + 15) / 16;
        push_cs_word(&mut cs, cs_move48(0, srt_va));
        push_cs_word(&mut cs, cs_move32(8, fau_va as u32));
        push_cs_word(&mut cs, cs_move32(9, ((fau_va >> 32) as u32) | (FAU_SLOTS << 24)));
        push_cs_word(&mut cs, cs_move48(16, scratch_base + spd_off));
        push_cs_word(&mut cs, cs_move48(24, tsd_va));
        push_cs_word(&mut cs, cs_move32(32, 0));
        push_cs_word(&mut cs, cs_move32(33, 15 | (15 << 10)));
        push_cs_word(&mut cs, cs_move32(34, 0));
        push_cs_word(&mut cs, cs_move32(35, 0));
        push_cs_word(&mut cs, cs_move32(36, 0));
        push_cs_word(&mut cs, cs_move32(37, wg_x));
        push_cs_word(&mut cs, cs_move32(38, wg_y));
        push_cs_word(&mut cs, cs_move32(39, 1));
        push_cs_word(&mut cs, 1 | (34u64 << 56));
        push_cs_word(&mut cs, 1 | (4u64 << 56));
        push_cs_word(&mut cs, cs_wait(1, false));
    }
    // Clean and invalidate the GPU L2 so VOP2's DMA sees the finished frame.
    push_cs_word(&mut cs, cs_move32(0, 0));
    push_cs_word(&mut cs, cs_flush_cache2(3, 3, 0, 0, 0, 0));
    push_cs_word(&mut cs, cs_wait(1, false));
    push_cs_word(&mut cs, cs_error_barrier());
    if cs.len() > 64 * 1024 {
        return Err(ERR_SHADER_DRAW_LIMIT);
    }
    Ok(PresenterSubmission { cs, fau })
}
