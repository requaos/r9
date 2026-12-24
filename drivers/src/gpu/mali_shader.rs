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
    cs_error_barrier, cs_run_fullscreen, cs_sync_add64, cs_wait,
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
    ((r & 0x7) << 0) | ((g & 0x7) << 3) | ((b & 0x7) << 6) | ((a & 0x7) << 9)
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
    ((a & 0x3) << 0)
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
    let min_x = params.bounds.x as u32;
    let min_y = params.bounds.y as u32;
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
