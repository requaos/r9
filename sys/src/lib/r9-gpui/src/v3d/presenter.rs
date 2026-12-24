//! The native V3D scene presenter and its device transport seam.

use std::cell::{RefCell, RefMut};
use std::io;
use std::rc::Rc;

use r9_draw::{Color, Rectangle};

use crate::atlas::{AtlasKind, AtlasRect, AtlasTile, AtlasUpload, GlyphAtlas, SharedGlyphAtlas};
use crate::presenter::{
    GpuWindowFactory, Presentation, PresentedFrame, PresenterCapabilities, PresenterError,
    ScenePresenter,
};
use crate::scene::{Quad, Scene, ScenePrimitive, Shadow};

use super::cl::{
    self, AttributeRecord, BclConfig, BclDraw, RclClearConfig, ShaderStateRecord,
    ATTRIBUTE_FLOAT, PRIM_TRIANGLES, sampler_state, texture_shader_state,
    tmu_config_parameter_0, tmu_config_parameter_1, tmu_config_parameter_2,
};
use super::qpu::{
    UNIFORM_PREFETCH_GUARD, assemble_coordinate_shader, assemble_solid_fragment_shader,
    assemble_textured_fragment_shader, assemble_vertex_shader,
};

const ATLAS_DIM: u32 = 1024;
const ATLAS_TILE_MAX: u32 = 128;
const ATLAS_PAD: u32 = 2;

/// Smallest power-of-two atlas dimension (at least 1024) whose polychrome
/// plane can hold every 128px GUI tile of a `width` x `height` window with
/// the atlas's two-pixel tile padding.  A 1280x720 screen stays at 1024;
/// 1920x1080 needs 2048 so the full-screen GUI is not marked oversized.
fn atlas_dim_for(width: u32, height: u32) -> u32 {
    let width = width.max(1);
    let height = height.max(1);
    let mut total = 0u64;
    let mut y = 0u32;
    while y < height {
        let th = (height - y).min(ATLAS_TILE_MAX);
        let mut x = 0u32;
        while x < width {
            let tw = (width - x).min(ATLAS_TILE_MAX);
            total = total.saturating_add(u64::from(tw + ATLAS_PAD) * u64::from(th + ATLAS_PAD));
            x = x.saturating_add(ATLAS_TILE_MAX);
        }
        y = y.saturating_add(ATLAS_TILE_MAX);
    }
    let mut dim = ATLAS_DIM;
    while u64::from(dim) * u64::from(dim) < total && dim < 4096 {
        dim *= 2;
    }
    dim
}

#[cfg(test)]
const ATLAS_BPP_POLY: u32 = 4;
#[cfg(test)]
const ATLAS_BPP_MONO: u32 = 1;
#[cfg(test)]
const ATLAS_MONO_BYTES: u32 = ATLAS_DIM * ATLAS_DIM * ATLAS_BPP_MONO;
#[cfg(test)]
const ATLAS_POLY_BYTES: u32 = ATLAS_DIM * ATLAS_DIM * ATLAS_BPP_POLY;

const CODE_OFF_CS: u32 = 0;
const CODE_OFF_VS: u32 = 256;
const CODE_OFF_SOLID_FS: u32 = 512;
const CODE_OFF_MONO_FS: u32 = 1024;
const CODE_OFF_POLY_FS: u32 = 2048;
const CODE_BO_SIZE: u32 = 4096;

const OFF_ZERO_UNIFORMS: u32 = 0;
const OFF_DEFAULTS: u32 = 64;
const OFF_SAMPLER_STATE: u32 = 128;
const OFF_MONO_TEX_STATE: u32 = 192;
const OFF_POLY_TEX_STATE: u32 = 256;
const DATA_HEADER_BYTES: u32 = 512;

const TLB_CONFIG_RGBA8_F16: u32 = 0xffff_ffff;
const VCM_BATCHES: u8 = 2;

fn tile_alloc_size(width: u32, height: u32) -> u32 {
    let tiles_x = width.max(1).div_ceil(64);
    let tiles_y = height.max(1).div_ceil(64);
    let initial = align_up(64 * tiles_x * tiles_y, 4096);
    initial + 8192 + 1024 * 1024
}

/// One GPU buffer object exposed by the native device.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct V3dBo {
    pub id: u32,
    pub gpu_va: u32,
    pub size: u32,
}

/// A submitted control list and its end offset inside the BO.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct V3dJobBo {
    pub bo: V3dBo,
    pub end: u32,
}

/// Kernel-side native V3D counters exported by `#G/v3d/stats`.
#[derive(Copy, Clone, Debug, Default, Eq, PartialEq)]
pub struct V3dStats {
    pub attempted: u64,
    pub completed: u64,
    pub failed: u64,
    pub busy_ns: u64,
    pub bin_ns: u64,
    pub render_ns: u64,
    pub resets: u64,
    pub overflows: u64,
    pub faults: u64,
    pub timeouts: u64,
    pub recoveries: u64,
    pub recover_failed: u64,
}

/// Cumulative userland presenter and atlas diagnostics.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct V3dPresenterStats {
    pub render_calls: u64,
    pub frames_rendered: u64,
    pub render_failures: u64,
    pub gpu_submits: u64,
    pub fences_waited: u64,
    pub atlas_uploads: u64,
    pub atlas_bytes: u64,
    pub atlas_write_calls: u64,
    pub atlas_bo_allocations: u64,
    pub bo_allocations: u64,
    pub bo_frees: u64,
    pub atlas_inserts: u64,
    pub atlas_updates: u64,
    pub atlas_exhaustions: u64,
    pub atlas_evictions: u64,
    pub atlas_clears: u64,
    pub atlas_mono_clears: u64,
    pub atlas_poly_clears: u64,
    pub last_error: Option<String>,
}

impl V3dPresenterStats {
    /// Fold another presenter's cumulative counters into this snapshot.
    pub fn merge(&mut self, other: &Self) {
        self.render_calls += other.render_calls;
        self.frames_rendered += other.frames_rendered;
        self.render_failures += other.render_failures;
        self.gpu_submits += other.gpu_submits;
        self.fences_waited += other.fences_waited;
        self.atlas_uploads += other.atlas_uploads;
        self.atlas_bytes += other.atlas_bytes;
        self.atlas_write_calls += other.atlas_write_calls;
        self.atlas_bo_allocations += other.atlas_bo_allocations;
        self.bo_allocations += other.bo_allocations;
        self.bo_frees += other.bo_frees;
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

/// One native V3D submission.
#[derive(Clone, Debug)]
pub struct V3dSubmit {
    pub bcl: Option<V3dJobBo>,
    pub rcl: V3dJobBo,
    /// BOs the CPU wrote for this submission (cache clean before GPU use).
    pub write_bos: Vec<V3dBo>,
    pub target_gpu_va: u32,
    pub tile_alloc_gpu_va: u32,
    pub tile_alloc_size: u32,
}

/// The live scanout geometry exported by the native device.
///
/// `back_gpu_va == None` describes single-buffered scanout where only the
/// active front buffer exists. The presenter fails closed for that geometry so
/// rendering never overwrites the scanned-out front buffer; `R9Window`/rio
/// fall back to software. Presentation timing is governed by GPU fences and
/// the backend flip/vblank contract, not by a fixed poll interval.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub struct V3dDeviceInfo {
    pub width: u32,
    pub height: u32,
    pub pitch: u32,
    pub front_gpu_va: u32,
    pub back_gpu_va: Option<u32>,
}

/// The safe transport seam between the presenter and the native V3D
/// kernel/userland device.
pub trait V3dDevice {
    fn info(&mut self) -> Result<V3dDeviceInfo, PresenterError>;
    fn alloc_bo(&mut self, size: u32, align: u32) -> Result<V3dBo, PresenterError>;
    fn free_bo(&mut self, bo: &V3dBo) -> Result<(), PresenterError>;
    fn write_bo(&mut self, bo: &V3dBo, offset: u32, data: &[u8]) -> Result<(), PresenterError>;
    fn read_bo(&mut self, bo: &V3dBo, offset: u32, out: &mut [u8]) -> Result<(), PresenterError>;
    fn submit(&mut self, submit: &V3dSubmit) -> Result<u64, PresenterError>;
    fn wait_fence(&mut self, fence: u64) -> Result<(), PresenterError>;
    fn flip(&mut self, back: bool) -> Result<(), PresenterError>;

    /// Reset the GPU job/fault state without discarding client BO mappings.
    fn reset(&mut self) -> Result<(), PresenterError> {
        Err(io_error("v3d: reset unsupported"))
    }

    /// Read the kernel's `#G/v3d/stats` snapshot.
    fn stats(&mut self) -> Result<V3dStats, PresenterError> {
        Err(io_error("v3d: stats unsupported"))
    }

    /// Run the kernel's textured/blended draw self-test on demand.
    fn selftest(&mut self) -> Result<(), PresenterError> {
        Err(io_error("v3d: selftest unsupported"))
    }
}

fn io_error(msg: impl Into<String>) -> PresenterError {
    PresenterError::Io(io::Error::other(msg.into()))
}

fn frame_error(msg: &'static str) -> PresenterError {
    io_error(msg)
}

fn align_up(v: u32, align: u32) -> u32 {
    let align = align.max(1);
    (v + align - 1) & !(align - 1)
}

fn f32_bytes(v: f32) -> [u8; 4] {
    v.to_bits().to_le_bytes()
}

fn color_rgba(c: Color) -> [f32; 4] {
    [
        c.r() as f32 / 255.0,
        c.g() as f32 / 255.0,
        c.b() as f32 / 255.0,
        c.a() as f32 / 255.0,
    ]
}

fn color_clear_word(c: Color) -> u32 {
    u32::from(c.r()) | (u32::from(c.g()) << 8) | (u32::from(c.b()) << 16) | (u32::from(c.a()) << 24)
}

fn rect_intersect(a: Rectangle, b: Rectangle) -> Rectangle {
    Rectangle::from_coords(
        a.min.x.max(b.min.x),
        a.min.y.max(b.min.y),
        a.max.x.min(b.max.x),
        a.max.y.min(b.max.y),
    )
}

fn clip_rect(bounds: Rectangle, clip: Rectangle, width: u32, height: u32) -> Rectangle {
    let screen = Rectangle::from_coords(0, 0, width as i32, height as i32);
    rect_intersect(rect_intersect(bounds, clip), screen)
}

#[derive(Clone, Copy, Debug)]
struct Vertex {
    x: f32,
    y: f32,
}

fn rounded_rect_points(rect: Rectangle, radii: [f32; 4]) -> Vec<Vertex> {
    let x0 = rect.min.x as f32;
    let y0 = rect.min.y as f32;
    let x1 = rect.max.x as f32;
    let y1 = rect.max.y as f32;
    let w = (x1 - x0).max(0.0);
    let h = (y1 - y0).max(0.0);
    let max_r = (w.min(h) * 0.5).max(0.0);
    let r = radii.map(|r| r.max(0.0).min(max_r));
    let mut pts = Vec::new();
    let segments = 6u32;
    if r[0] > 0.01 {
        push_arc(&mut pts, x0 + r[0], y0 + r[0], r[0], 180.0, 270.0, segments);
    } else {
        pts.push(Vertex { x: x0, y: y0 });
    }
    if r[1] > 0.01 {
        push_arc(&mut pts, x1 - r[1], y0 + r[1], r[1], 270.0, 360.0, segments);
    } else {
        pts.push(Vertex { x: x1, y: y0 });
    }
    if r[2] > 0.01 {
        push_arc(&mut pts, x1 - r[2], y1 - r[2], r[2], 0.0, 90.0, segments);
    } else {
        pts.push(Vertex { x: x1, y: y1 });
    }
    if r[3] > 0.01 {
        push_arc(&mut pts, x0 + r[3], y1 - r[3], r[3], 90.0, 180.0, segments);
    } else {
        pts.push(Vertex { x: x0, y: y1 });
    }
    pts
}

fn push_arc(
    pts: &mut Vec<Vertex>,
    cx: f32,
    cy: f32,
    rad: f32,
    start: f32,
    end: f32,
    segments: u32,
) {
    for i in 0..=segments {
        let t = i as f32 / segments as f32;
        let a = (start + (end - start) * t).to_radians();
        pts.push(Vertex { x: cx + rad * a.cos(), y: cy + rad * a.sin() });
    }
}

struct FrameBuilder {
    data: Vec<u8>,
    data_va: u32,
    width: u32,
    height: u32,
    code_va: u32,
    sampler_va: u32,
    mono_tex_va: u32,
    poly_tex_va: u32,
    atlas_dim: u32,
    draws: Vec<BclDraw>,
}

impl FrameBuilder {
    #[allow(clippy::too_many_arguments)]
    fn new(
        data_va: u32,
        width: u32,
        height: u32,
        code_va: u32,
        mono_tex_va: u32,
        poly_tex_va: u32,
        mono_base: u32,
        poly_base: u32,
        atlas_dim: u32,
    ) -> Self {
        let mut data = vec![0u8; DATA_HEADER_BYTES as usize];
        let sampler_va = data_va + OFF_SAMPLER_STATE;
        let sampler = sampler_state(true, true, false, 1, 1, 1, 0.0, 0.0);
        data[OFF_SAMPLER_STATE as usize..OFF_SAMPLER_STATE as usize + 24].copy_from_slice(&sampler);
        let mono = texture_shader_state(
            mono_base,
            atlas_dim as u16,
            atlas_dim as u16,
            1,
            cl::TEXTURE_DATA_FORMAT_R8,
            2,
            2,
            2,
            2,
            0,
            false,
            false,
            false,
            false,
            false,
            false,
            false,
        );
        data[OFF_MONO_TEX_STATE as usize..OFF_MONO_TEX_STATE as usize + 24].copy_from_slice(&mono);
        let poly = texture_shader_state(
            poly_base,
            atlas_dim as u16,
            atlas_dim as u16,
            1,
            cl::TEXTURE_DATA_FORMAT_RGBA8,
            2,
            3,
            4,
            5,
            0,
            false,
            false,
            false,
            false,
            false,
            false,
            false,
        );
        data[OFF_POLY_TEX_STATE as usize..OFF_POLY_TEX_STATE as usize + 24].copy_from_slice(&poly);
        Self {
            data,
            data_va,
            width,
            height,
            code_va,
            sampler_va,
            mono_tex_va,
            poly_tex_va,
            atlas_dim,
            draws: Vec::new(),
        }
    }

    fn align(&mut self, align: u32) {
        let next = align_up(self.data.len() as u32, align) as usize;
        if next > self.data.len() {
            self.data.resize(next, 0);
        }
    }

    fn append_bytes(&mut self, bytes: &[u8]) -> u32 {
        let off = self.data.len() as u32;
        self.data.extend_from_slice(bytes);
        off
    }

    fn append_vertices(&mut self, points: &[Vertex]) -> (u32, u32) {
        self.align(16);
        let off = self.data.len() as u32;
        if points.len() < 3 {
            return (off, 0);
        }
        let p0 = points[0];
        let mut count = 0u32;
        for i in 1..points.len() - 1 {
            for p in [p0, points[i], points[i + 1]] {
                let clip_x = p.x / self.width as f32 * 2.0 - 1.0;
                let clip_y = p.y / self.height as f32 * 2.0 - 1.0;
                let vpx = ((p.x - self.width as f32 * 0.5) * 256.0).floor() as i32;
                let vpy = ((p.y - self.height as f32 * 0.5) * 256.0).floor() as i32;
                let mut vertex = [0u8; 24];
                vertex[0..4].copy_from_slice(&f32_bytes(clip_x));
                vertex[4..8].copy_from_slice(&f32_bytes(clip_y));
                vertex[8..12].copy_from_slice(&f32_bytes(0.5));
                vertex[12..16].copy_from_slice(&f32_bytes(1.0));
                vertex[16..20].copy_from_slice(&vpx.to_le_bytes());
                vertex[20..24].copy_from_slice(&vpy.to_le_bytes());
                self.data.extend_from_slice(&vertex);
                count += 1;
            }
        }
        (off, count)
    }

    fn record_offset(&mut self) -> u32 {
        self.align(32);
        self.data.len() as u32
    }

    fn append_shader_state(
        &mut self,
        vertex_gpu_va: u32,
        _vertex_count: u32,
        fs_code_off: u32,
        fs_uniforms: &[u32],
    ) -> u32 {
        let record_off = self.record_offset();
        self.data.resize(record_off as usize + 36 + 32, 0);
        let uniform_off = align_up(record_off + 68, 4);
        let uniform_va = self.data_va + uniform_off;
        let mut record = ShaderStateRecord::new();
        record.enable_clipping = true;
        record.disable_implicit_point_line_varyings = true;
        record.number_of_varyings_in_fragment_shader = 0;
        record.coordinate_shader_code_address = self.code_va + CODE_OFF_CS;
        record.vertex_shader_code_address = self.code_va + CODE_OFF_VS;
        record.fragment_shader_code_address = self.code_va + fs_code_off;
        record.coordinate_shader_uniforms_address = self.data_va + OFF_ZERO_UNIFORMS;
        record.vertex_shader_uniforms_address = self.data_va + OFF_ZERO_UNIFORMS;
        record.fragment_shader_uniforms_address = uniform_va;
        record.address_of_default_attribute_values = self.data_va + OFF_DEFAULTS;
        record.coordinate_shader_start_in_final_thread_section = true;
        record.vertex_shader_start_in_final_thread_section = true;
        record.fragment_shader_start_in_final_thread_section = false;
        record.coordinate_shader_4_way_threadable = true;
        record.vertex_shader_4_way_threadable = true;
        record.fragment_shader_4_way_threadable = true;
        record.coordinate_shader_propagate_nans = true;
        record.vertex_shader_propagate_nans = true;
        record.fragment_shader_propagate_nans = true;
        record.coordinate_shader_output_vpm_segment_size = 1;
        record.vertex_shader_output_vpm_segment_size = 1;
        record.coordinate_shader_input_vpm_segment_size = 1;
        record.vertex_shader_input_vpm_segment_size = 1;
        record.min_coord_shader_input_segments_required_in_play = 1;
        record.min_vertex_shader_input_segments_required_in_play = 1;
        record.min_coord_shader_output_segments_required_in_play_in_addition_to_vcm_cache_size = 0;
        record.min_vertex_shader_output_segments_required_in_play_in_addition_to_vcm_cache_size = 0;
        record.turn_off_early_z_test = true;
        record.fragment_shader_does_z_writes = false;
        let record_bytes = record.pack();
        self.data[record_off as usize..record_off as usize + 36].copy_from_slice(&record_bytes);
        let attr0 = AttributeRecord {
            address: vertex_gpu_va,
            vec_size: 0,
            kind: ATTRIBUTE_FLOAT,
            signed_int_type: false,
            normalized_int_type: false,
            read_as_int_uint: false,
            values_read_by_coordinate_shader: 4,
            values_read_by_vertex_shader: 4,
            instance_divisor: 0,
            stride: 24,
            maximum_index: 0x00ff_ffff,
        };
        let attr1 = AttributeRecord {
            address: vertex_gpu_va + 16,
            vec_size: 2,
            kind: ATTRIBUTE_FLOAT,
            signed_int_type: false,
            normalized_int_type: false,
            read_as_int_uint: false,
            values_read_by_coordinate_shader: 2,
            values_read_by_vertex_shader: 2,
            instance_divisor: 0,
            stride: 24,
            maximum_index: 0x00ff_ffff,
        };
        let attr_off = record_off as usize + 36;
        self.data[attr_off..attr_off + 16].copy_from_slice(&attr0.pack());
        self.data[attr_off + 16..attr_off + 32].copy_from_slice(&attr1.pack());
        let mut words = Vec::with_capacity(fs_uniforms.len());
        words.extend_from_slice(fs_uniforms);
        words.resize(fs_uniforms.len() + UNIFORM_PREFETCH_GUARD, 0);
        let mut bytes = Vec::with_capacity(words.len() * 4);
        for word in words {
            bytes.extend_from_slice(&word.to_le_bytes());
        }
        if self.data.len() < uniform_off as usize {
            self.data.resize(uniform_off as usize, 0);
        }
        self.append_bytes(&bytes);
        record_off
    }

    fn push_clip_draw(
        &mut self,
        clip: Rectangle,
        record_off: u32,
        vertex_count: u32,
        blending: bool,
    ) {
        let width = clip.dx().max(0) as u32;
        let height = clip.dy().max(0) as u32;
        if width == 0 || height == 0 || vertex_count == 0 {
            return;
        }
        self.draws.push(BclDraw {
            clip_left: clip.min.x.max(0) as u16,
            clip_bottom: clip.min.y.max(0) as u16,
            clip_width: width.min(u16::MAX as u32) as u16,
            clip_height: height.min(u16::MAX as u32) as u16,
            shader_state_gpu_va: self.data_va + record_off,
            attribute_count: 2,
            primitive_mode: PRIM_TRIANGLES,
            vertex_first: 0,
            vertex_count,
            blending,
        });
    }

    fn solid_draw(&mut self, clip: Rectangle, points: &[Vertex], color: Color) {
        if clip.is_empty() || color.a() == 0 {
            return;
        }
        let (vertex_off, vertex_count) = self.append_vertices(points);
        if vertex_count == 0 {
            return;
        }
        let rgba = color_rgba(color);
        let uniforms = [
            rgba[0].to_bits(),
            rgba[1].to_bits(),
            rgba[2].to_bits(),
            rgba[3].to_bits(),
            TLB_CONFIG_RGBA8_F16,
        ];
        let record_off = self.append_shader_state(
            self.data_va + vertex_off,
            vertex_count,
            CODE_OFF_SOLID_FS,
            &uniforms,
        );
        self.push_clip_draw(clip, record_off, vertex_count, color.a() < 255);
    }

    fn textured_draw(
        &mut self,
        clip: Rectangle,
        points: &[Vertex],
        kind: AtlasKind,
        tile: AtlasRect,
        tint: Color,
    ) {
        if clip.is_empty() || tint.a() == 0 {
            return;
        }
        let (vertex_off, vertex_count) = self.append_vertices(points);
        if vertex_count == 0 {
            return;
        }
        let bounds = points_bounds(points);
        let w = ((bounds.max.x - bounds.min.x) as f32).max(1.0);
        let h = ((bounds.max.y - bounds.min.y) as f32).max(1.0);
        let dim = self.atlas_dim as f32;
        let u_scale = (tile.width.max(1) as f32 / dim) / w;
        let v_scale = (tile.height.max(1) as f32 / dim) / h;
        let u_offset = tile.x as f32 / dim - bounds.min.x as f32 * u_scale;
        let v_offset = tile.y as f32 / dim - bounds.min.y as f32 * v_scale;
        let mono = kind == AtlasKind::Monochrome;
        let (tex_va, return_words, code_off, tint_rgba) = if mono {
            (self.mono_tex_va, 0x1u8, CODE_OFF_MONO_FS, color_rgba(tint))
        } else {
            (
                self.poly_tex_va,
                0xf,
                CODE_OFF_POLY_FS,
                [1.0, 1.0, 1.0, tint.a() as f32 / 255.0],
            )
        };
        let p0 = u32::from_le_bytes(tmu_config_parameter_0(tex_va, return_words));
        let p1 = u32::from_le_bytes(tmu_config_parameter_1(self.sampler_va, true, false, true));
        let p2 = u32::from_le_bytes(tmu_config_parameter_2(
            15, 0, 0, 0, false, 0, false, 0, false, false, false,
        ));
        let uniforms = [
            u_scale.to_bits(),
            u_offset.to_bits(),
            v_scale.to_bits(),
            v_offset.to_bits(),
            tint_rgba[0].to_bits(),
            tint_rgba[1].to_bits(),
            tint_rgba[2].to_bits(),
            tint_rgba[3].to_bits(),
            p0,
            p1,
            p2,
            TLB_CONFIG_RGBA8_F16,
        ];
        let record_off = self.append_shader_state(
            self.data_va + vertex_off,
            vertex_count,
            code_off,
            &uniforms,
        );
        self.push_clip_draw(clip, record_off, vertex_count, true);
    }
}

fn points_bounds(points: &[Vertex]) -> Rectangle {
    let mut min_x = f32::INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in points {
        min_x = min_x.min(p.x);
        min_y = min_y.min(p.y);
        max_x = max_x.max(p.x);
        max_y = max_y.max(p.y);
    }
    if points.is_empty() {
        return Rectangle::from_coords(0, 0, 0, 0);
    }
    Rectangle::from_coords(
        min_x.floor() as i32,
        min_y.floor() as i32,
        max_x.ceil() as i32,
        max_y.ceil() as i32,
    )
}

fn inset_rect(rect: Rectangle, l: f32, t: f32, r: f32, b: f32) -> Rectangle {
    Rectangle::from_coords(
        rect.min.x + l.round() as i32,
        rect.min.y + t.round() as i32,
        rect.max.x - r.round() as i32,
        rect.max.y - b.round() as i32,
    )
}

fn draw_quad(fb: &mut FrameBuilder, quad: &Quad) {
    if quad.bounds.is_empty() {
        return;
    }
    let max_border = quad.border_widths.iter().copied().fold(0.0f32, f32::max);
    let has_border =
        max_border > 0.0 && quad.border.a() > 0 && quad.border_widths.iter().any(|w| *w > 0.0);
    let bg_points = rounded_rect_points(quad.bounds, quad.corner_radii);
    let clip = clip_rect(quad.bounds, quad.clip, fb.width, fb.height);
    if has_border {
        let border_clip = clip;
        fb.solid_draw(border_clip, &bg_points, quad.border);
        if quad.background.a() > 0 {
            let [top, right, bottom, left] = quad.border_widths;
            let inner = inset_rect(quad.bounds, left, top, right, bottom);
            if !inner.is_empty() {
                let radii = quad
                    .corner_radii
                    .map(|r| (r - max_border).max(0.0));
                let inner_points = rounded_rect_points(inner, radii);
                let inner_clip = clip_rect(inner, quad.clip, fb.width, fb.height);
                fb.solid_draw(inner_clip, &inner_points, quad.background);
            }
        }
    } else {
        fb.solid_draw(clip, &bg_points, quad.background);
    }
}

fn draw_shadow(fb: &mut FrameBuilder, shadow: &Shadow) {
    if shadow.bounds.is_empty() || shadow.color.a() == 0 {
        return;
    }
    if shadow.blur_radius <= 0.5 {
        let radii = [shadow.corner_radius; 4];
        let points = rounded_rect_points(shadow.bounds, radii);
        let clip = clip_rect(shadow.bounds, shadow.clip, fb.width, fb.height);
        fb.solid_draw(clip, &points, shadow.color);
        return;
    }
    // Smooth multi-ring Gaussian-like feathering across [-blur .. +0.35*blur]
    // so the outermost edge starts at ~1-2% opacity with no hard step line.
    // Keep shadow quads at the window's corner_radius (2 triangles per layer
    // for square Plan 9 windows) so V3D 4.2 stays fast and never overflows VPM/PTB.
    let layers: usize = if shadow.blur_radius >= 6.0 { 6 } else { 4 };
    let target_a = (shadow.color.a() as f32 / 255.0).clamp(0.01, 0.99);
    let mut weights = [0.0f32; 6];
    let mut weight_sum = 0.0f32;
    for i in 0..layers {
        let t = (i as f32 + 0.5) / layers as f32;
        let w = t * t;
        weights[i] = w;
        weight_sum += w;
    }
    let keep = 1.0 - target_a;
    let radii = [shadow.corner_radius; 4];
    for i in 0..layers {
        let t = (i as f32 + 0.5) / layers as f32;
        // Negative inset expands outward to +blur_radius on outer rings,
        // feathering inward to +0.35*blur_radius at the shadow core.
        let inset = shadow.blur_radius * (1.35 * t - 1.0);
        let rect = inset_rect(shadow.bounds, inset, inset, inset, inset);
        if rect.is_empty() {
            continue;
        }
        let frac = weights[i] / weight_sum;
        let layer_a = (1.0 - keep.powf(frac)) * 255.0;
        let alpha = (layer_a.round() as u32).clamp(2, 255) as u8;
        let color = shadow.color.with_alpha(alpha);
        let points = rounded_rect_points(rect, radii);
        let clip = clip_rect(rect, shadow.clip, fb.width, fb.height);
        fb.solid_draw(clip, &points, color);
    }
}

fn draw_sprite(
    fb: &mut FrameBuilder,
    bounds: Rectangle,
    clip: Rectangle,
    tile: AtlasTile,
    kind: AtlasKind,
    tint: Color,
) {
    if bounds.is_empty() {
        return;
    }
    let points = rounded_rect_points(bounds, [0.0; 4]);
    let clip = clip_rect(bounds, clip, fb.width, fb.height);
    fb.textured_draw(clip, &points, kind, tile.rect, tint);
}

fn alloc_cleanup(
    device: &Rc<RefCell<Box<dyn V3dDevice>>>,
    allocated: &mut Vec<V3dBo>,
    size: u32,
    align: u32,
) -> Result<V3dBo, PresenterError> {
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

/// A native V3D 4.2 renderer implementing [`ScenePresenter`].
pub struct V3dPresenter {
    device: Rc<RefCell<Box<dyn V3dDevice>>>,
    info: V3dDeviceInfo,
    width: u32,
    height: u32,
    atlas: SharedGlyphAtlas,
    atlas_dim: u32,
    code_bo: V3dBo,
    data_bo: V3dBo,
    bcl_bo: V3dBo,
    rcl_bo: V3dBo,
    tile_alloc_bo: V3dBo,
    mono_bo: V3dBo,
    poly_bo: V3dBo,
    frame_index: u32,
    scanout_back: bool,
    code_dirty: bool,
    mono_dirty: bool,
    poly_dirty: bool,
    pending_fence: Option<u64>,
    stats: V3dPresenterStats,
}

impl V3dPresenter {
    pub fn new(
        device: Box<dyn V3dDevice>,
        width: u32,
        height: u32,
    ) -> Result<Self, PresenterError> {
        Self::from_shared(Rc::new(RefCell::new(device)), width, height)
    }

    pub fn with_shared_atlas(
        device: Box<dyn V3dDevice>,
        width: u32,
        height: u32,
        atlas: SharedGlyphAtlas,
    ) -> Result<Self, PresenterError> {
        Self::from_shared_with_atlas(Rc::new(RefCell::new(device)), width, height, atlas)
    }

    pub fn from_shared(
        device: Rc<RefCell<Box<dyn V3dDevice>>>,
        width: u32,
        height: u32,
    ) -> Result<Self, PresenterError> {
        Self::from_shared_inner(device, width, height, None)
    }

    pub fn from_shared_with_atlas(
        device: Rc<RefCell<Box<dyn V3dDevice>>>,
        width: u32,
        height: u32,
        atlas: SharedGlyphAtlas,
    ) -> Result<Self, PresenterError> {
        Self::from_shared_inner(device, width, height, Some(atlas))
    }

    fn from_shared_inner(
        device: Rc<RefCell<Box<dyn V3dDevice>>>,
        width: u32,
        height: u32,
        shared_atlas: Option<SharedGlyphAtlas>,
    ) -> Result<Self, PresenterError> {
        let info = device.borrow_mut().info()?;
        if info.width == 0 || info.height == 0 || info.pitch < info.width * 4 {
            return Err(frame_error("v3d: invalid scanout geometry"));
        }
        if info.back_gpu_va.is_none() {
            return Err(frame_error(
                "v3d: single-buffer scanout unsupported; refusing to overwrite the active front buffer",
            ));
        }
        let width = width.max(1).min(info.width);
        let height = height.max(1).min(info.height);
        let atlas_dim = atlas_dim_for(info.width, info.height);
        let atlas = match shared_atlas {
            Some(atlas) => {
                let atlas_guard = atlas.borrow();
                if atlas_guard.dimensions(AtlasKind::Monochrome) != (atlas_dim, atlas_dim)
                    || atlas_guard.dimensions(AtlasKind::Polychrome) != (atlas_dim, atlas_dim)
                {
                    return Err(io_error(format!(
                        "v3d: shared atlas must be {atlas_dim}x{atlas_dim}"
                    )));
                }
                drop(atlas_guard);
                atlas
            }
            None => GlyphAtlas::shared_with_size(1, 2, atlas_dim, atlas_dim),
        };
        let mut allocated = Vec::with_capacity(7);
        let code_bo = alloc_cleanup(&device, &mut allocated, CODE_BO_SIZE, 64)?;
        let data_bo = alloc_cleanup(&device, &mut allocated, 256 * 1024, 64)?;
        let bcl_bo = alloc_cleanup(&device, &mut allocated, 64 * 1024, 64)?;
        let rcl_bo = alloc_cleanup(&device, &mut allocated, 64 * 1024, 64)?;
        let tile_alloc_bo = alloc_cleanup(
            &device,
            &mut allocated,
            tile_alloc_size(info.width, info.height),
            64,
        )?;
        let mono_bytes = atlas_dim
            .checked_mul(atlas_dim)
            .ok_or_else(|| frame_error("v3d: mono atlas size overflow"))?;
        let poly_bytes = mono_bytes
            .checked_mul(4)
            .ok_or_else(|| frame_error("v3d: poly atlas size overflow"))?;
        let mono_bo = alloc_cleanup(&device, &mut allocated, mono_bytes, 64)?;
        let poly_bo = alloc_cleanup(&device, &mut allocated, poly_bytes, 64)?;
        let mut stats = V3dPresenterStats::default();
        stats.bo_allocations = allocated.len() as u64;
        stats.atlas_bo_allocations = 2;
        let mut presenter = Self {
            device,
            info,
            width,
            height,
            atlas,
            atlas_dim,
            code_bo,
            data_bo,
            bcl_bo,
            rcl_bo,
            tile_alloc_bo,
            mono_bo,
            poly_bo,
            frame_index: 0,
            scanout_back: false,
            code_dirty: false,
            mono_dirty: false,
            poly_dirty: false,
            pending_fence: None,
            stats,
        };
        // On shader upload failure, dropping `presenter` frees all allocations.
        presenter.upload_shaders()?;
        Ok(presenter)
    }

    pub fn atlas_mut(&self) -> RefMut<'_, GlyphAtlas> {
        self.atlas.borrow_mut()
    }

    pub fn shared_atlas(&self) -> SharedGlyphAtlas {
        Rc::clone(&self.atlas)
    }

    pub fn device_info(&self) -> V3dDeviceInfo {
        self.info
    }

    pub fn shared_device(&self) -> Rc<RefCell<Box<dyn V3dDevice>>> {
        Rc::clone(&self.device)
    }

    pub fn stats(&self) -> V3dPresenterStats {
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

    pub fn device_stats(&mut self) -> Result<V3dStats, PresenterError> {
        self.device.borrow_mut().stats()
    }

    fn upload_shaders(&mut self) -> Result<(), PresenterError> {
        let programs: [(u32, Vec<u64>); 5] = [
            (CODE_OFF_CS, assemble_coordinate_shader()),
            (CODE_OFF_VS, assemble_vertex_shader()),
            (CODE_OFF_SOLID_FS, assemble_solid_fragment_shader()),
            (CODE_OFF_MONO_FS, assemble_textured_fragment_shader(true)),
            (CODE_OFF_POLY_FS, assemble_textured_fragment_shader(false)),
        ];
        let mut image = vec![0u8; self.code_bo.size as usize];
        for (off, code) in programs {
            let end = off as usize + code.len() * 8;
            if end > image.len() {
                return Err(frame_error("v3d: shader code exceeds code BO"));
            }
            for (i, word) in code.iter().enumerate() {
                let at = off as usize + i * 8;
                image[at..at + 8].copy_from_slice(&word.to_le_bytes());
            }
        }
        self.device.borrow_mut().write_bo(&self.code_bo, 0, &image)?;
        self.code_dirty = true;
        Ok(())
    }

    fn upload_atlas(&mut self, upload: AtlasUpload) -> Result<bool, PresenterError> {
        let bo = match upload.kind {
            AtlasKind::Monochrome => self.mono_bo,
            AtlasKind::Polychrome => self.poly_bo,
        };
        let bpp = match upload.kind {
            AtlasKind::Monochrome => 1usize,
            AtlasKind::Polychrome => 4usize,
        };
        let rect = upload.rect;
        if rect.width == 0 || rect.height == 0 {
            return Ok(false);
        }
        let expected = rect.width as usize * rect.height as usize * bpp;
        if upload.bytes.len() != expected {
            return Err(frame_error("v3d: atlas upload size mismatch"));
        }
        let (runs, source_bytes) = {
            let mut device = self.device.borrow_mut();
            let (runs, source_bytes) = uif_upload_runs(
                &upload.bytes,
                rect,
                bpp as u32,
                self.atlas_dim,
                bo.size,
                |offset, buf| device.read_bo(&bo, offset, buf),
            )?;
            let mut calls = 0u64;
            for run in &runs {
                device.write_bo(&bo, run.offset, &run.bytes)?;
                calls += 1;
            }
            self.stats.atlas_write_calls += calls;
            (runs, source_bytes)
        };
        let wrote = !runs.is_empty();
        self.stats.atlas_bytes += source_bytes;
        Ok(wrote)
    }

    fn realloc_bo(&mut self, old: V3dBo, size: u32) -> Result<V3dBo, PresenterError> {
        let new_bo = self.device.borrow_mut().alloc_bo(size, 64)?;
        self.stats.bo_allocations += 1;
        if self.device.borrow_mut().free_bo(&old).is_ok() {
            self.stats.bo_frees += 1;
        }
        Ok(new_bo)
    }

    fn grow_data_bo(&mut self, needed: usize) -> Result<(), PresenterError> {
        let mut size = self.data_bo.size.max(256 * 1024);
        while (size as usize) < needed {
            size = size.checked_mul(2).ok_or_else(|| frame_error("v3d: data BO overflow"))?;
        }
        let old = self.data_bo;
        self.data_bo = self.realloc_bo(old, size)?;
        Ok(())
    }

    fn set_size(&mut self, width: u32, height: u32) {
        self.width = width.max(1).min(self.info.width);
        self.height = height.max(1).min(self.info.height);
    }

    fn build_frame(
        &mut self,
        scene: &Scene,
    ) -> Result<(FrameBuilder, cl::RclProgram, Vec<u8>), PresenterError> {
        let mono_bo = self.mono_bo.gpu_va;
        let poly_bo = self.poly_bo.gpu_va;
        loop {
            let data_va = self.data_bo.gpu_va;
            let mut fb = FrameBuilder::new(
                data_va,
                self.width,
                self.height,
                self.code_bo.gpu_va,
                data_va + OFF_MONO_TEX_STATE,
                data_va + OFF_POLY_TEX_STATE,
                mono_bo,
                poly_bo,
                self.atlas_dim,
            );
            self.emit_scene(&mut fb, scene)?;
            if fb.data.len() > self.data_bo.size as usize {
                let needed = fb.data.len();
                self.grow_data_bo(needed)?;
                continue;
            }
            let draws = fb.draws.clone();
            let bcl_bytes = cl::build_bcl(&BclConfig {
                width: self.width as u16,
                height: self.height as u16,
                vcm_batches: VCM_BATCHES,
                draws,
            })
            .map_err(|e| io_error(e))?;
            if bcl_bytes.is_empty() {
                return Err(frame_error("v3d: empty BCL"));
            }
            if bcl_bytes.len() > self.bcl_bo.size as usize {
                let size =
                    (bcl_bytes.len() as u32).next_power_of_two().max(64 * 1024);
                let old = self.bcl_bo;
                self.bcl_bo = self.realloc_bo(old, size)?;
                continue;
            }
            let output_va = self.target_gpu_va();
            let cfg = RclClearConfig {
                width: self.width as u16,
                height: self.height as u16,
                clear_color: color_clear_word(scene.background),
                output_gpu_va: output_va,
                output_stride: self.info.pitch,
                tile_alloc_gpu_va: self.tile_alloc_bo.gpu_va,
                rcl_gpu_va: self.rcl_bo.gpu_va,
            };
            let program = cl::build_rcl_clear(&cfg).map_err(|e| io_error(e))?;
            if program.bytes.len() > self.rcl_bo.size as usize {
                let size = (program.bytes.len() as u32).next_power_of_two().max(64 * 1024);
                let old = self.rcl_bo;
                self.rcl_bo = self.realloc_bo(old, size)?;
                continue;
            }
            return Ok((fb, program, bcl_bytes));
        }
    }

    fn emit_scene(
        &mut self,
        fb: &mut FrameBuilder,
        scene: &Scene,
    ) -> Result<(), PresenterError> {
        let data_va = self.data_bo.gpu_va;
        let sampler = sampler_state(true, true, false, 1, 1, 1, 0.0, 0.0);
        fb.data[OFF_SAMPLER_STATE as usize..OFF_SAMPLER_STATE as usize + 24]
            .copy_from_slice(&sampler);
        let mono_base = self.mono_bo.gpu_va;
        let poly_base = self.poly_bo.gpu_va;
        let mono = texture_shader_state(
            mono_base,
            self.atlas_dim as u16,
            self.atlas_dim as u16,
            1,
            cl::TEXTURE_DATA_FORMAT_R8,
            2,
            2,
            2,
            2,
            0,
            false,
            false,
            false,
            false,
            false,
            false,
            false,
        );
        fb.data[OFF_MONO_TEX_STATE as usize..OFF_MONO_TEX_STATE as usize + 24]
            .copy_from_slice(&mono);
        let poly = texture_shader_state(
            poly_base,
            self.atlas_dim as u16,
            self.atlas_dim as u16,
            1,
            cl::TEXTURE_DATA_FORMAT_RGBA8,
            2,
            3,
            4,
            5,
            0,
            false,
            false,
            false,
            false,
            false,
            false,
            false,
        );
        fb.data[OFF_POLY_TEX_STATE as usize..OFF_POLY_TEX_STATE as usize + 24]
            .copy_from_slice(&poly);
        fb.data_va = data_va;
        fb.sampler_va = data_va + OFF_SAMPLER_STATE;
        fb.mono_tex_va = data_va + OFF_MONO_TEX_STATE;
        fb.poly_tex_va = data_va + OFF_POLY_TEX_STATE;
        let screen = Rectangle::from_coords(0, 0, self.width as i32, self.height as i32);
        for primitive in scene.primitives() {
            match primitive {
                ScenePrimitive::Quad(quad) => draw_quad(fb, quad),
                ScenePrimitive::Shadow(shadow) => draw_shadow(fb, shadow),
                ScenePrimitive::MonochromeSprite(sprite) => {
                    draw_sprite(
                        fb,
                        sprite.bounds,
                        rect_intersect(sprite.clip, screen),
                        sprite.tile,
                        AtlasKind::Monochrome,
                        sprite.color,
                    );
                }
                ScenePrimitive::PolychromeSprite(sprite) => {
                    draw_sprite(
                        fb,
                        sprite.bounds,
                        rect_intersect(sprite.clip, screen),
                        sprite.tile,
                        AtlasKind::Polychrome,
                        Color::WHITE.with_alpha(
                            (sprite.opacity.clamp(0.0, 1.0) * 255.0).round() as u8,
                        ),
                    );
                }
                ScenePrimitive::Underline(underline) => {
                    let clip = clip_rect(underline.bounds, underline.clip, fb.width, fb.height);
                    let points = rounded_rect_points(underline.bounds, [0.0; 4]);
                    fb.solid_draw(clip, &points, underline.color);
                }
            }
        }
        Ok(())
    }

    fn resize_inner(&mut self, width: u32, height: u32) -> Result<(), PresenterError> {
        let info = self.device.borrow_mut().info()?;
        if info.width == 0 || info.height == 0 || info.pitch < info.width * 4 {
            return Err(frame_error("v3d: invalid scanout geometry"));
        }
        if info.back_gpu_va.is_none() {
            return Err(frame_error(
                "v3d: single-buffer scanout unsupported; refusing to overwrite the active front buffer",
            ));
        }
        self.info = info;
        self.set_size(width, height);
        Ok(())
    }

    fn wait_pending_fence(&mut self) -> Result<(), PresenterError> {
        let Some(fence) = self.pending_fence else { return Ok(()) };
        self.device.borrow_mut().wait_fence(fence)?;
        self.pending_fence = None;
        self.stats.fences_waited += 1;
        Ok(())
    }

    fn render_inner(&mut self, scene: &Scene) -> Result<PresentedFrame, PresenterError> {
        if self.info.back_gpu_va.is_none() {
            return Err(frame_error(
                "v3d: single-buffer scanout unsupported; refusing to overwrite the active front buffer",
            ));
        }
        // Synchronous frame ordering: a prior frame normally waited before
        // returning; if that wait failed, finish it before uploading shared
        // atlas pixels or overwriting any per-frame BOs.
        self.wait_pending_fence()?;
        let uploads = self.atlas.borrow_mut().take_uploads();
        let atlas_uploads = uploads.len();
        self.stats.atlas_uploads += atlas_uploads as u64;
        for upload in uploads {
            let kind = upload.kind;
            if self.upload_atlas(upload)? {
                match kind {
                    AtlasKind::Monochrome => self.mono_dirty = true,
                    AtlasKind::Polychrome => self.poly_dirty = true,
                }
            }
        }
        let (fb, program, bcl_bytes) = self.build_frame(scene)?;
        let data_len = fb.data.len();
        let draw_calls = fb.draws.len();
        let target_gpu_va = self.target_gpu_va();
        let mut write_bos = Vec::new();
        if self.code_dirty {
            write_bos.push(self.code_bo);
        }
        write_bos.push(self.data_bo);
        write_bos.push(self.bcl_bo);
        write_bos.push(self.rcl_bo);
        if self.mono_dirty {
            write_bos.push(self.mono_bo);
        }
        if self.poly_dirty {
            write_bos.push(self.poly_bo);
        }
        let (fence, using_back) = {
            let mut device = self.device.borrow_mut();
            device.write_bo(&self.data_bo, 0, &fb.data[..data_len])?;
            device.write_bo(&self.bcl_bo, 0, &bcl_bytes)?;
            device.write_bo(&self.rcl_bo, 0, &program.bytes)?;
            let submit = V3dSubmit {
                bcl: Some(V3dJobBo {
                    bo: self.bcl_bo,
                    end: bcl_bytes.len() as u32,
                }),
                rcl: V3dJobBo { bo: self.rcl_bo, end: program.rcl_end as u32 },
                write_bos,
                target_gpu_va,
                tile_alloc_gpu_va: self.tile_alloc_bo.gpu_va,
                tile_alloc_size: self.tile_alloc_bo.size,
            };
            let fence = device.submit(&submit)?;
            self.stats.gpu_submits += 1;
            self.pending_fence = Some(fence);
            device.wait_fence(fence)?;
            self.pending_fence = None;
            self.stats.fences_waited += 1;
            let using_back = target_gpu_va != self.info.front_gpu_va;
            if using_back != self.scanout_back {
                device.flip(using_back)?;
            }
            (fence, using_back)
        };
        self.scanout_back = using_back;
        self.code_dirty = false;
        self.mono_dirty = false;
        self.poly_dirty = false;
        self.frame_index = self.frame_index.wrapping_add(1);
        Ok(PresentedFrame {
            presentation: Presentation::V3dTarget { target: target_gpu_va, fence },
            width: self.width,
            height: self.height,
            fence: Some(fence),
            software: false,
            primitives: scene.len(),
            draw_calls,
            atlas_uploads,
        })
    }

    fn target_gpu_va(&self) -> u32 {
        if self.frame_index % 2 == 1
            && let Some(back) = self.info.back_gpu_va
        {
            return back;
        }
        self.info.front_gpu_va
    }
}

impl Drop for V3dPresenter {
    fn drop(&mut self) {
        let Ok(mut device) = self.device.try_borrow_mut() else { return };
        if self.scanout_back {
            let _ = device.flip(false);
            self.scanout_back = false;
        }
        for bo in [
            self.code_bo,
            self.data_bo,
            self.bcl_bo,
            self.rcl_bo,
            self.tile_alloc_bo,
            self.mono_bo,
            self.poly_bo,
        ] {
            let _ = device.free_bo(&bo);
        }
    }
}

impl ScenePresenter for V3dPresenter {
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

    fn shared_atlas(&self) -> Option<SharedGlyphAtlas> {
        Some(Rc::clone(&self.atlas))
    }
}


struct AtlasWriteRun {
    offset: u32,
    bytes: Vec<u8>,
}

/// Group an atlas update into contiguous destination writes in UIF layout.
///
/// `bytes` is the source rectangle in row-major order. Adjacent pixels inside
/// each utile tile are contiguous in UIF memory, and the four utiles of an
/// 8x8 (RGBA) or 16x16 (R8) microtile block form one 256-byte region. We build
/// those regions from the covered pixels, coalesce touching regions in
/// destination order, and clip the result to `image_dim` and `bo_size`.
fn uif_upload_runs<F>(
    bytes: &[u8],
    rect: AtlasRect,
    bpp: u32,
    image_dim: u32,
    bo_size: u32,
    mut read_existing: F,
) -> Result<(Vec<AtlasWriteRun>, u64), PresenterError>
where
    F: FnMut(u32, &mut [u8]) -> Result<(), PresenterError>,
{
    let bpp_usize = bpp as usize;
    if bpp == 0 || rect.width == 0 || rect.height == 0 || image_dim == 0 || bo_size == 0 {
        return Ok((Vec::new(), 0));
    }
    let expected = rect.width as usize * rect.height as usize * bpp_usize;
    if bytes.len() < expected {
        return Ok((Vec::new(), 0));
    }
    let x0 = rect.x.min(image_dim);
    let y0 = rect.y.min(image_dim);
    let x1 = rect.x.saturating_add(rect.width).min(image_dim);
    let y1 = rect.y.saturating_add(rect.height).min(image_dim);
    if x0 >= x1 || y0 >= y1 {
        return Ok((Vec::new(), 0));
    }
    let (utile_w, utile_h) = match bpp {
        1 | 2 => (8u32, 8u32),
        4 | 8 => (4u32, 4u32),
        _ => (2u32, 2u32),
    };
    let mb_w = utile_w * 2;
    let mb_h = utile_h * 2;
    let mb_h_count = align_up(image_dim, mb_h) / mb_h;
    let mut raw: Vec<(u32, Vec<u8>)> = Vec::new();
    let mut source_bytes = 0u64;
    let mb_y0 = y0 / mb_h;
    let mb_y1 = (y1 - 1) / mb_h;
    let mb_x0 = x0 / mb_w;
    let mb_x1 = (x1 - 1) / mb_w;
    for mb_y in mb_y0..=mb_y1 {
        let mpy0 = mb_y * mb_h;
        let ry0 = y0.max(mpy0);
        let ry1 = y1.min(mpy0 + mb_h);
        for mb_x in mb_x0..=mb_x1 {
            let mpx0 = mb_x * mb_w;
            let rx0 = x0.max(mpx0);
            let rx1 = x1.min(mpx0 + mb_w);
            if rx0 >= rx1 || ry0 >= ry1 {
                continue;
            }
            let mb_id = (mb_x / 4)
                .wrapping_mul((mb_h_count.saturating_sub(1)) * 4)
                .wrapping_add(mb_x)
                .wrapping_add(mb_y * 4);
            let Some(mb_base_u64) = u64::from(mb_id).checked_mul(256) else { continue };
            if mb_base_u64 >= u64::from(bo_size) {
                continue;
            }
            let mb_base = mb_base_u64 as u32;
            let valid_mb_len = (u64::from(bo_size) - mb_base_u64).min(256) as usize;
            let mut local = [0u8; 256];
            let mut covered = [false; 256];
            for py in ry0..ry1 {
                for px in rx0..rx1 {
                    let px_in = px - mpx0;
                    let py_in = py - mpy0;
                    let top = py_in < utile_h;
                    let left = px_in < utile_w;
                    let tile_off = if top { 0 } else { 128 } + if left { 0 } else { 64 };
                    let ux = px_in & (utile_w - 1);
                    let uy = py_in & (utile_h - 1);
                    let off = (tile_off + ux * bpp + uy * utile_w * bpp) as usize;
                    let src = (((py - rect.y) * rect.width + (px - rect.x)) as usize) * bpp_usize;
                    if off + bpp_usize <= valid_mb_len && src + bpp_usize <= bytes.len() {
                        local[off..off + bpp_usize].copy_from_slice(&bytes[src..src + bpp_usize]);
                        covered[off..off + bpp_usize].fill(true);
                        source_bytes += bpp as u64;
                    }
                }
            }
            let mut runs: Vec<(usize, usize)> = Vec::new();
            let mut i = 0usize;
            while i < valid_mb_len {
                if !covered[i] {
                    i += 1;
                    continue;
                }
                let start = i;
                while i < valid_mb_len && covered[i] {
                    i += 1;
                }
                runs.push((start, i));
            }
            if runs.is_empty() {
                continue;
            }
            if runs.len() == 1 {
                let (start, end) = runs[0];
                let Some(off) = mb_base.checked_add(start as u32) else { continue };
                raw.push((off, local[start..end].to_vec()));
            } else {
                // Partial microtile coverage: read the existing bytes so the
                // surrounding atlas pixels are preserved, patch the covered
                // pixels, and write the whole contiguous block once.
                let mut block = vec![0u8; valid_mb_len];
                read_existing(mb_base, &mut block)?;
                for (start, end) in runs {
                    block[start..end].copy_from_slice(&local[start..end]);
                }
                raw.push((mb_base, block));
            }
        }
    }
    raw.sort_by_key(|(off, _)| *off);
    let mut runs: Vec<AtlasWriteRun> = Vec::new();
    for (off, seg) in raw {
        if off >= bo_size || seg.is_empty() {
            continue;
        }
        let max_len = (bo_size - off) as usize;
        let seg = if seg.len() > max_len { &seg[..max_len] } else { &seg[..] };
        if let Some(last) = runs.last_mut()
            && u64::from(last.offset) + last.bytes.len() as u64 == u64::from(off)
        {
            last.bytes.extend_from_slice(seg);
            continue;
        }
        runs.push(AtlasWriteRun { offset: off, bytes: seg.to_vec() });
    }
    Ok((runs, source_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn runs_no_read(
        bytes: &[u8],
        rect: AtlasRect,
        bpp: u32,
        image_dim: u32,
        bo_size: u32,
    ) -> (Vec<AtlasWriteRun>, u64) {
        uif_upload_runs(bytes, rect, bpp, image_dim, bo_size, |_, _| Ok(())).unwrap()
    }

    #[test]
    fn uif_upload_runs_clip_to_image_and_bo_bounds() {
        let edge = AtlasRect::new(1020, 1020, 8, 8);
        let bytes = vec![0xAB; 8 * 8 * 4];
        let (clipped, source) = runs_no_read(&bytes, edge, 4, 1024, ATLAS_POLY_BYTES);
        assert!(!clipped.is_empty());
        assert_eq!(source, 4 * 4 * 4);
        for run in &clipped {
            assert!(u64::from(run.offset) + run.bytes.len() as u64 <= u64::from(ATLAS_POLY_BYTES));
        }
        assert!(runs_no_read(&bytes, AtlasRect::new(1024, 0, 4, 4), 4, 1024, ATLAS_POLY_BYTES).0.is_empty());
        assert!(runs_no_read(&bytes, edge, 4, 1024, 0).0.is_empty());
        let origin = AtlasRect::new(0, 0, 8, 8);
        let (full, source) = runs_no_read(&bytes, origin, 4, 1024, 64);
        assert_eq!(full.len(), 1);
        assert_eq!(full[0].offset, 0);
        assert_eq!(full[0].bytes.len(), 64);
        assert_eq!(source, 64);
        let (partial, source) = runs_no_read(&bytes, origin, 4, 1024, 10);
        assert_eq!(partial.len(), 1);
        assert_eq!(partial[0].bytes.len(), 8);
        assert_eq!(source, 8);
        let (clipped_bo, source) = runs_no_read(&bytes, origin, 4, 1024, 200);
        assert_eq!(clipped_bo.len(), 1);
        assert_eq!(clipped_bo[0].bytes.len(), 200);
        assert_eq!(source, 200);
    }

    #[test]
    fn uif_upload_runs_match_pixel_offsets_for_scattered_rect() {
        let rect = AtlasRect::new(3, 5, 5, 6);
        let bytes: Vec<u8> = (0..(5 * 6 * 4) as u8).map(|b| b.wrapping_mul(7)).collect();
        let existing = vec![0x5A; 1024 * 1024 * 4];
        let (runs, source) = uif_upload_runs(
            &bytes,
            rect,
            4,
            1024,
            ATLAS_POLY_BYTES,
            |offset, buf| {
                buf.copy_from_slice(&existing[offset as usize..offset as usize + buf.len()]);
                Ok(())
            },
        )
        .unwrap();
        assert_eq!(source, (5 * 6 * 4) as u64);
        let mut reconstructed = existing.clone();
        let mut written = vec![false; existing.len()];
        for run in &runs {
            reconstructed[run.offset as usize..run.offset as usize + run.bytes.len()]
                .copy_from_slice(&run.bytes);
            written[run.offset as usize..run.offset as usize + run.bytes.len()].fill(true);
        }
        for y in 0..rect.height {
            for x in 0..rect.width {
                let off = uif_pixel_offset(4, 1024, rect.x + x, rect.y + y) as usize;
                let src = ((y * rect.width + x) as usize) * 4;
                assert_eq!(&reconstructed[off..off + 4], &bytes[src..src + 4]);
                assert!(written[off] && written[off + 3]);
            }
        }
        // Uncovered atlas pixels inside patched microtile blocks survive.
        assert_eq!(reconstructed[0], 0x5A);
    }
}

#[allow(dead_code)]
fn uif_pixel_offset(cpp: u32, image_h: u32, x: u32, y: u32) -> u32 {
    let (utile_w, utile_h) = match cpp {
        1 | 2 => (8, 8),
        4 | 8 => (4, 4),
        _ => (2, 2),
    };
    let mb_w = utile_w * 2;
    let mb_h = utile_h * 2;
    let mb_x = x / mb_w;
    let mb_y = y / mb_h;
    let px = x % mb_w;
    let py = y % mb_h;
    let mb_h_count = align_up(image_h, mb_h) / mb_h;
    let mb_id = (mb_x / 4) * ((mb_h_count - 1) * 4) + mb_x + mb_y * 4;
    let mb_base = mb_id * 256;
    let top = py < utile_h;
    let left = px < utile_w;
    let tile_off = if !top { 128 } else { 0 } + if !left { 64 } else { 0 };
    let ux = px & (utile_w - 1);
    let uy = py & (utile_h - 1);
    let utile_off = ux * cpp + uy * utile_w * cpp;
    mb_base + tile_off + utile_off
}

/// Shared-device factory for native V3D presenters. When no device is
/// present, [`GpuWindowFactory::create`] returns [`PresenterError::NoGpu`]
/// so `R9Window` falls back to [`crate::SoftwareScenePresenter`].
pub struct V3dWindowFactory {
    device: Option<Rc<RefCell<Box<dyn V3dDevice>>>>,
}

impl V3dWindowFactory {
    pub fn new(device: Rc<RefCell<Box<dyn V3dDevice>>>) -> Self {
        Self { device: Some(device) }
    }

    pub fn unavailable() -> Self {
        Self { device: None }
    }

    pub fn device(&self) -> Option<&Rc<RefCell<Box<dyn V3dDevice>>>> {
        self.device.as_ref()
    }

    /// Open `<prefix>/v3d` on a live r9 namespace.
    #[cfg(target_os = "r9")]
    pub fn open(prefix: &std::path::Path) -> Result<Self, PresenterError> {
        let device = super::namespace::NamespaceV3dDevice::open(prefix)?;
        let device: Box<dyn V3dDevice> = Box::new(device);
        Ok(Self::new(Rc::new(RefCell::new(device))))
    }

    /// Use the namespace's native V3D device when one is present, else
    /// return an unavailable factory for the software fallback.
    #[cfg(target_os = "r9")]
    pub fn system() -> Self {
        for prefix in ["/dev/gpu", "#G"] {
            if let Ok(factory) = Self::open(std::path::Path::new(prefix)) {
                return factory;
            }
        }
        Self::unavailable()
    }
}

impl GpuWindowFactory for V3dWindowFactory {
    fn create(&self, width: u32, height: u32) -> Result<Box<dyn ScenePresenter>, PresenterError> {
        let Some(device) = self.device.as_ref() else {
            return Err(PresenterError::NoGpu);
        };
        Ok(Box::new(V3dPresenter::from_shared(Rc::clone(device), width, height)?))
    }
}

/// Probe a `#G` mount for the native V3D device node.
pub fn v3d_available(prefix: &std::path::Path) -> bool {
    prefix.join("v3d").join("info").exists()
}
