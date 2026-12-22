//! Pure builders and pixel verification for the on-demand V3D textured and
//! alpha-blended draw self-test.

use alloc::vec::Vec;

use port::Result;

use super::v3d_cl::{
    self, ATTRIBUTE_FLOAT, AttributeRecord, BclConfig, BclDraw, PRIM_TRIANGLES, RclClearConfig,
    RclProgram, ShaderStateRecord, TEXTURE_DATA_FORMAT_RGBA8, sampler_state,
    texture_shader_state, tmu_config_parameter_0, tmu_config_parameter_1,
    tmu_config_parameter_2,
};
use super::v3d_qpu::{
    UNIFORM_PREFETCH_GUARD, assemble_coordinate_shader, assemble_textured_fragment_shader,
    assemble_vertex_shader,
};

pub const WIDTH: u16 = 128;
pub const HEIGHT: u16 = 128;
pub const STRIDE: u32 = WIDTH as u32 * 4;
pub const CLEAR_COLOR: u32 = 0xFF60_4020;
pub const TINT_ALPHA: u8 = 128;

pub const QUAD_X: u16 = 16;
pub const QUAD_Y: u16 = 16;
pub const QUAD_WIDTH: u16 = 96;
pub const QUAD_HEIGHT: u16 = 96;

pub const TEXTURE_DIM: u16 = 8;
pub const TEXTURE_BPP: u32 = 4;

pub const COLOR_RED: [u8; 4] = [255, 0, 0, 255];
pub const COLOR_GREEN: [u8; 4] = [0, 255, 0, 255];
pub const COLOR_BLUE: [u8; 4] = [0, 0, 255, 255];
pub const COLOR_YELLOW: [u8; 4] = [255, 255, 0, 255];

const CLEAR_RGBA: [u8; 4] = [
    (CLEAR_COLOR & 0xff) as u8,
    ((CLEAR_COLOR >> 8) & 0xff) as u8,
    ((CLEAR_COLOR >> 16) & 0xff) as u8,
    ((CLEAR_COLOR >> 24) & 0xff) as u8,
];

const CODE_BO_SIZE: usize = 4096;
const DATA_BO_SIZE: usize = 4096;
const TEXTURE_BO_SIZE: usize = 4096;

const CODE_OFF_CS: u32 = 0;
const CODE_OFF_VS: u32 = 256;
const CODE_OFF_POLY_FS: u32 = 1024;

const OFF_ZERO_UNIFORMS: u32 = 0;
const OFF_DEFAULTS: u32 = 64;
const OFF_SAMPLER_STATE: u32 = 128;
const OFF_TEX_STATE: u32 = 192;
const VERTICES_OFF: u32 = 256;
const VERTICES_BYTES: u32 = 6 * 24;
const RECORD_OFF: u32 = 416;
const UNIFORM_OFF: u32 = 484;

const TLB_CONFIG_RGBA8_F16: u32 = 0xffff_ffff;

/// Complete CPU-side program image for the textured blended self-test.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SelftestProgram {
    pub width: u16,
    pub height: u16,
    pub stride: u32,
    pub clear_color: u32,
    pub code: Vec<u8>,
    pub data: Vec<u8>,
    pub texture: Vec<u8>,
    pub bcl: Vec<u8>,
    pub rcl: RclProgram,
}

fn align_up(v: u32, align: u32) -> u32 {
    let align = align.max(1);
    (v + align - 1) & !(align - 1)
}

fn put_f32(bytes: &mut [u8], off: usize, value: f32) {
    bytes[off..off + 4].copy_from_slice(&value.to_bits().to_le_bytes());
}

fn put_u32(bytes: &mut [u8], off: usize, value: u32) {
    bytes[off..off + 4].copy_from_slice(&value.to_le_bytes());
}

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

fn texel_color(x: u32, y: u32) -> [u8; 4] {
    match (x < TEXTURE_DIM as u32 / 2, y < TEXTURE_DIM as u32 / 2) {
        (true, true) => COLOR_RED,
        (false, true) => COLOR_GREEN,
        (true, false) => COLOR_BLUE,
        (false, false) => COLOR_YELLOW,
    }
}

fn build_texture() -> Vec<u8> {
    let mut bytes = alloc::vec![0u8; TEXTURE_BO_SIZE];
    let dim = u32::from(TEXTURE_DIM);
    for y in 0..dim {
        for x in 0..dim {
            let off = uif_pixel_offset(TEXTURE_BPP, dim, x, y) as usize;
            let color = texel_color(x, y);
            bytes[off..off + 4].copy_from_slice(&color);
        }
    }
    bytes
}

fn build_code() -> Vec<u8> {
    let mut bytes = alloc::vec![0u8; CODE_BO_SIZE];
    let programs: [(u32, Vec<u64>); 3] = [
        (CODE_OFF_CS, assemble_coordinate_shader()),
        (CODE_OFF_VS, assemble_vertex_shader()),
        (CODE_OFF_POLY_FS, assemble_textured_fragment_shader(false)),
    ];
    for (off, code) in programs {
        let start = off as usize;
        for (i, word) in code.iter().enumerate() {
            let at = start + i * 8;
            bytes[at..at + 8].copy_from_slice(&word.to_le_bytes());
        }
    }
    bytes
}

fn build_vertices() -> [u8; VERTICES_BYTES as usize] {
    let x0 = f32::from(QUAD_X);
    let y0 = f32::from(QUAD_Y);
    let x1 = f32::from(QUAD_X + QUAD_WIDTH);
    let y1 = f32::from(QUAD_Y + QUAD_HEIGHT);
    let corners = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
    let order = [0usize, 1, 2, 0, 2, 3];
    let width = f32::from(WIDTH);
    let height = f32::from(HEIGHT);
    let mut bytes = [0u8; VERTICES_BYTES as usize];
    for (i, &corner) in order.iter().enumerate() {
        let (x, y) = corners[corner];
        let at = i * 24;
        put_f32(&mut bytes, at, x / width * 2.0 - 1.0);
        put_f32(&mut bytes, at + 4, y / height * 2.0 - 1.0);
        put_f32(&mut bytes, at + 8, 0.5);
        put_f32(&mut bytes, at + 12, 1.0);
        let vpx = ((x - width * 0.5) * 256.0) as i32;
        let vpy = ((y - height * 0.5) * 256.0) as i32;
        bytes[at + 16..at + 20].copy_from_slice(&vpx.to_le_bytes());
        bytes[at + 20..at + 24].copy_from_slice(&vpy.to_le_bytes());
    }
    bytes
}

fn build_shader_state(data_va: u32, code_va: u32, fragment_uniforms_va: u32) -> ShaderStateRecord {
    let mut record = ShaderStateRecord::new();
    record.enable_clipping = true;
    record.disable_implicit_point_line_varyings = true;
    record.number_of_varyings_in_fragment_shader = 0;
    record.coordinate_shader_code_address = code_va + CODE_OFF_CS;
    record.vertex_shader_code_address = code_va + CODE_OFF_VS;
    record.fragment_shader_code_address = code_va + CODE_OFF_POLY_FS;
    record.coordinate_shader_uniforms_address = data_va + OFF_ZERO_UNIFORMS;
    record.vertex_shader_uniforms_address = data_va + OFF_ZERO_UNIFORMS;
    record.fragment_shader_uniforms_address = fragment_uniforms_va;
    record.address_of_default_attribute_values = data_va + OFF_DEFAULTS;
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
    record
}

/// Build all CPU-side images for the self-test. Output geometry is fixed at
/// [`WIDTH`] x [`HEIGHT`] RGBA8 with [`STRIDE`] bytes per row.
pub fn build_program(
    code_gpu_va: u32,
    data_gpu_va: u32,
    texture_gpu_va: u32,
    output_gpu_va: u32,
    output_stride: u32,
    tile_alloc_gpu_va: u32,
    rcl_gpu_va: u32,
) -> Result<SelftestProgram> {
    let mut data = alloc::vec![0u8; DATA_BO_SIZE];
    let sampler = sampler_state(true, true, false, 1, 1, 1, 0.0, 0.0);
    data[OFF_SAMPLER_STATE as usize..OFF_SAMPLER_STATE as usize + 24].copy_from_slice(&sampler);
    let texture = texture_shader_state(
        texture_gpu_va,
        TEXTURE_DIM,
        TEXTURE_DIM,
        1,
        TEXTURE_DATA_FORMAT_RGBA8,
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
    data[OFF_TEX_STATE as usize..OFF_TEX_STATE as usize + 24].copy_from_slice(&texture);
    let vertex_gpu_va = data_gpu_va + VERTICES_OFF;
    data[VERTICES_OFF as usize..VERTICES_OFF as usize + VERTICES_BYTES as usize]
        .copy_from_slice(&build_vertices());
    let record = build_shader_state(data_gpu_va, code_gpu_va, data_gpu_va + UNIFORM_OFF);
    data[RECORD_OFF as usize..RECORD_OFF as usize + 36].copy_from_slice(&record.pack());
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
    let attr_off = RECORD_OFF as usize + 36;
    data[attr_off..attr_off + 16].copy_from_slice(&attr0.pack());
    data[attr_off + 16..attr_off + 32].copy_from_slice(&attr1.pack());
    let uniforms = [
        (1.0f32 / f32::from(QUAD_WIDTH)).to_bits(),
        (-f32::from(QUAD_X) / f32::from(QUAD_WIDTH)).to_bits(),
        (1.0f32 / f32::from(QUAD_HEIGHT)).to_bits(),
        (-f32::from(QUAD_Y) / f32::from(QUAD_HEIGHT)).to_bits(),
        1.0f32.to_bits(),
        1.0f32.to_bits(),
        1.0f32.to_bits(),
        (f32::from(TINT_ALPHA) / 255.0).to_bits(),
        u32::from_le_bytes(tmu_config_parameter_0(data_gpu_va + OFF_TEX_STATE, 0xf)),
        u32::from_le_bytes(tmu_config_parameter_1(
            data_gpu_va + OFF_SAMPLER_STATE,
            true,
            false,
            true,
        )),
        u32::from_le_bytes(tmu_config_parameter_2(
            15, 0, 0, 0, false, 0, false, 0, false, false, false,
        )),
        TLB_CONFIG_RGBA8_F16,
    ];
    for (i, word) in uniforms.iter().enumerate() {
        put_u32(&mut data, UNIFORM_OFF as usize + i * 4, *word);
    }
    let guard = uniforms.len() * 4;
    for i in 0..UNIFORM_PREFETCH_GUARD * 4 {
        data[UNIFORM_OFF as usize + guard + i] = 0;
    }

    let bcl = v3d_cl::build_bcl(&BclConfig {
        width: WIDTH,
        height: HEIGHT,
        vcm_batches: 2,
        draws: alloc::vec![BclDraw {
            clip_left: QUAD_X,
            clip_bottom: QUAD_Y,
            clip_width: QUAD_WIDTH,
            clip_height: QUAD_HEIGHT,
            shader_state_gpu_va: data_gpu_va + RECORD_OFF,
            attribute_count: 2,
            primitive_mode: PRIM_TRIANGLES,
            vertex_first: 0,
            vertex_count: 6,
            blending: true,
        }],
    })?;
    let rcl = v3d_cl::build_rcl_clear(&RclClearConfig {
        width: WIDTH,
        height: HEIGHT,
        clear_color: CLEAR_COLOR,
        output_gpu_va,
        output_stride,
        tile_alloc_gpu_va,
        rcl_gpu_va,
    })?;
    Ok(SelftestProgram {
        width: WIDTH,
        height: HEIGHT,
        stride: output_stride,
        clear_color: CLEAR_COLOR,
        code: build_code(),
        data,
        texture: build_texture(),
        bcl,
        rcl,
    })
}

/// Expected pixel after 50%-style alpha blending with the self-test shader.
pub fn expected_blend(clear: [u8; 4], texel: [u8; 4], tint_alpha: u8) -> [u8; 4] {
    let src_a = (u32::from(texel[3]) * u32::from(tint_alpha) + 127) / 255;
    let inv = 255 - src_a;
    let blend = |src: u8, dst: u8| -> u8 {
        ((u32::from(src) * src_a + u32::from(dst) * inv + 127) / 255) as u8
    };
    let alpha = src_a + (u32::from(clear[3]) * inv + 127) / 255;
    [
        blend(texel[0], clear[0]),
        blend(texel[1], clear[1]),
        blend(texel[2], clear[2]),
        alpha.min(255) as u8,
    ]
}

fn pixel_at(pixels: &[u8], stride: u32, x: u16, y: u16) -> Option<[u8; 4]> {
    let off = (y as usize).checked_mul(stride as usize)? + (x as usize).checked_mul(4)?;
    let bytes = pixels.get(off..off + 4)?;
    Some([bytes[0], bytes[1], bytes[2], bytes[3]])
}

fn close_to(actual: [u8; 4], expected: [u8; 4], tolerance: u8) -> bool {
    actual
        .iter()
        .zip(expected.iter())
        .all(|(&a, &e)| a.abs_diff(e) <= tolerance)
}

/// Verify the self-test output: clear-colored border plus four textured,
/// alpha-blended quadrant samples.
pub fn verify_output(pixels: &[u8], stride: u32) -> Result<()> {
    if stride < u32::from(WIDTH) * 4 || pixels.len() < stride as usize * HEIGHT as usize {
        return Err("v3d_selftest: output buffer too small");
    }
    for (x, y) in [
        (4u16, 4u16),
        (4, HEIGHT - 4),
        (WIDTH - 4, 4),
        (WIDTH - 4, HEIGHT - 4),
        (WIDTH / 2, 4),
        (4, HEIGHT / 2),
    ] {
        let got = pixel_at(pixels, stride, x, y).ok_or("v3d_selftest: output read failed")?;
        if got != CLEAR_RGBA {
            return Err("v3d_selftest: clear pixel mismatch");
        }
    }
    let samples = [
        (QUAD_X + QUAD_WIDTH / 4, QUAD_Y + QUAD_HEIGHT / 4, COLOR_RED),
        (QUAD_X + QUAD_WIDTH * 3 / 4, QUAD_Y + QUAD_HEIGHT / 4, COLOR_GREEN),
        (QUAD_X + QUAD_WIDTH / 4, QUAD_Y + QUAD_HEIGHT * 3 / 4, COLOR_BLUE),
        (
            QUAD_X + QUAD_WIDTH * 3 / 4,
            QUAD_Y + QUAD_HEIGHT * 3 / 4,
            COLOR_YELLOW,
        ),
    ];
    for (x, y, texel) in samples {
        let got = pixel_at(pixels, stride, x, y).ok_or("v3d_selftest: output read failed")?;
        let expected = expected_blend(CLEAR_RGBA, texel, TINT_ALPHA);
        if !close_to(got, expected, 3) {
            return Err("v3d_selftest: blended pixel mismatch");
        }
    }
    Ok(())
}

/// Build a synthetic output image matching the expected self-test result.
pub fn expected_output() -> Vec<u8> {
    let mut bytes = alloc::vec![0u8; STRIDE as usize * HEIGHT as usize];
    for y in 0..HEIGHT as usize {
        for x in 0..WIDTH as usize {
            let off = y * STRIDE as usize + x * 4;
            bytes[off..off + 4].copy_from_slice(&CLEAR_RGBA);
        }
    }
    let samples = [
        (QUAD_X + QUAD_WIDTH / 4, QUAD_Y + QUAD_HEIGHT / 4, COLOR_RED),
        (QUAD_X + QUAD_WIDTH * 3 / 4, QUAD_Y + QUAD_HEIGHT / 4, COLOR_GREEN),
        (QUAD_X + QUAD_WIDTH / 4, QUAD_Y + QUAD_HEIGHT * 3 / 4, COLOR_BLUE),
        (
            QUAD_X + QUAD_WIDTH * 3 / 4,
            QUAD_Y + QUAD_HEIGHT * 3 / 4,
            COLOR_YELLOW,
        ),
    ];
    for (x, y, texel) in samples {
        let off = y as usize * STRIDE as usize + x as usize * 4;
        bytes[off..off + 4].copy_from_slice(&expected_blend(CLEAR_RGBA, texel, TINT_ALPHA));
    }
    bytes
}

