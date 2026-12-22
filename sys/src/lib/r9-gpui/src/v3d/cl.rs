//! V3D 4.2 control-list packet encoder (BCL and RCL).
//!
//! Packet layouts follow Mesa's `v3d_packet_v42.xml` byte-for-byte. Packets
//! are unaligned byte streams (their header is one opcode byte).

#![allow(dead_code)]
type Result<T> = core::result::Result<T, &'static str>;

pub const OP_HALT: u8 = 0;
pub const OP_NOP: u8 = 1;
pub const OP_FLUSH: u8 = 4;
pub const OP_FLUSH_ALL_STATE: u8 = 5;
pub const OP_START_TILE_BINNING: u8 = 6;
pub const OP_INCREMENT_SEMAPHORE: u8 = 7;
pub const OP_WAIT_SEMAPHORE: u8 = 8;
pub const OP_END_OF_RENDERING: u8 = 13;
pub const OP_BRANCH: u8 = 16;
pub const OP_BRANCH_TO_SUB_LIST: u8 = 17;
pub const OP_RETURN_FROM_SUB_LIST: u8 = 18;
pub const OP_FLUSH_VCD_CACHE: u8 = 19;
pub const OP_START_ADDRESS_OF_GENERIC_TILE_LIST: u8 = 20;
pub const OP_BRANCH_TO_IMPLICIT_TILE_LIST: u8 = 21;
pub const OP_SUPERTILE_COORDINATES: u8 = 23;
pub const OP_CLEAR_TILE_BUFFERS: u8 = 25;
pub const OP_END_OF_LOADS: u8 = 26;
pub const OP_END_OF_TILE_MARKER: u8 = 27;
pub const OP_STORE_TILE_BUFFER_GENERAL: u8 = 29;
pub const OP_LOAD_TILE_BUFFER_GENERAL: u8 = 30;
pub const OP_VERTEX_ARRAY_PRIMS: u8 = 36;
pub const OP_SET_INSTANCEID: u8 = 54;
pub const OP_PRIM_LIST_FORMAT: u8 = 56;
pub const OP_GL_SHADER_STATE: u8 = 64;
pub const OP_VCM_CACHE_SIZE: u8 = 71;
pub const OP_BLEND_ENABLES: u8 = 83;
pub const OP_BLEND_CFG: u8 = 84;
pub const OP_BLEND_CONSTANT_COLOR: u8 = 86;
pub const OP_COLOR_WRITE_MASKS: u8 = 87;
pub const OP_SAMPLE_STATE: u8 = 91;
pub const OP_OCCLUSION_QUERY_COUNTER: u8 = 92;
pub const OP_CFG_BITS: u8 = 96;
pub const OP_ZERO_ALL_FLAT_SHADE_FLAGS: u8 = 97;
pub const OP_FLAT_SHADE_FLAGS: u8 = 98;
pub const OP_ZERO_ALL_NON_PERSPECTIVE_FLAGS: u8 = 99;
pub const OP_NON_PERSPECTIVE_FLAGS: u8 = 100;
pub const OP_POINT_SIZE: u8 = 104;
pub const OP_LINE_WIDTH: u8 = 105;
pub const OP_CLIP_WINDOW: u8 = 107;
pub const OP_VIEWPORT_OFFSET: u8 = 108;
pub const OP_CLIPPER_Z_MIN_MAX_CLIPPING_PLANES: u8 = 109;
pub const OP_CLIPPER_XY_SCALING: u8 = 110;
pub const OP_CLIPPER_Z_SCALE_AND_OFFSET: u8 = 111;
pub const OP_NUMBER_OF_LAYERS: u8 = 119;
pub const OP_TILE_BINNING_MODE_CFG: u8 = 120;
pub const OP_TILE_RENDERING_MODE_CFG: u8 = 121;
pub const OP_MULTICORE_RENDERING_SUPERTILE_CFG: u8 = 122;
pub const OP_MULTICORE_RENDERING_TILE_LIST_SET_BASE: u8 = 123;
pub const OP_TILE_COORDINATES: u8 = 124;
pub const OP_TILE_COORDINATES_IMPLICIT: u8 = 125;
pub const OP_TILE_LIST_INITIAL_BLOCK_SIZE: u8 = 126;

pub const OUTPUT_IMAGE_FORMAT_RGBA8: u8 = 27;
pub const OUTPUT_IMAGE_FORMAT_R8: u8 = 30;
pub const OUTPUT_IMAGE_FORMAT_RGBA8UI: u8 = 34;

pub const INTERNAL_TYPE_8: u8 = 2;
pub const INTERNAL_BPP_32: u8 = 0;
pub const INTERNAL_BPP_64: u8 = 1;
pub const INTERNAL_BPP_128: u8 = 2;

pub const MEMORY_FORMAT_RASTER: u8 = 0;
pub const MEMORY_FORMAT_UIF_NO_XOR: u8 = 4;
pub const MEMORY_FORMAT_UIF_XOR: u8 = 5;

pub const DECIMATE_SAMPLE_0: u8 = 0;
pub const DITHER_NONE: u8 = 0;

pub const BUFFER_RT0: u8 = 0;
pub const BUFFER_NONE: u8 = 8;

pub const PRIM_POINTS: u8 = 0;
pub const PRIM_LINES: u8 = 1;
pub const PRIM_TRIANGLES: u8 = 4;
pub const PRIM_TRIANGLE_STRIP: u8 = 5;
pub const PRIM_TRIANGLE_FAN: u8 = 6;

pub const LIST_POINTS: u8 = 0;
pub const LIST_LINES: u8 = 1;
pub const LIST_TRIANGLES: u8 = 2;

pub const ATTRIBUTE_FLOAT: u8 = 2;

pub const BLEND_ZERO: u8 = 0;
pub const BLEND_ONE: u8 = 1;
pub const BLEND_SRC_COLOR: u8 = 2;
pub const BLEND_INV_SRC_COLOR: u8 = 3;
pub const BLEND_DST_COLOR: u8 = 4;
pub const BLEND_INV_DST_COLOR: u8 = 5;
pub const BLEND_SRC_ALPHA: u8 = 6;
pub const BLEND_INV_SRC_ALPHA: u8 = 7;
pub const BLEND_DST_ALPHA: u8 = 8;
pub const BLEND_INV_DST_ALPHA: u8 = 9;
pub const BLEND_CONST_COLOR: u8 = 10;
pub const BLEND_INV_CONST_COLOR: u8 = 11;
pub const BLEND_CONST_ALPHA: u8 = 12;
pub const BLEND_INV_CONST_ALPHA: u8 = 13;
pub const BLEND_SRC_ALPHA_SATURATE: u8 = 14;

pub const BLEND_MODE_ADD: u8 = 0;

pub const COMPARE_NEVER: u8 = 0;
pub const COMPARE_ALWAYS: u8 = 7;

pub const TILE_ALLOCATION_BLOCK_SIZE_64B: u8 = 0;
pub const TILE_ALLOCATION_INITIAL_BLOCK_SIZE_64B: u8 = 0;

pub const TEXTURE_DATA_FORMAT_R8: u8 = 0;
pub const TEXTURE_DATA_FORMAT_RGBA8: u8 = 4;
pub const TEXTURE_DATA_FORMAT_RGBA8UI: u8 = 101;

fn set_bits(buf: &mut [u8], start: u32, size: u32, value: u64) {
    let mask = if size >= 64 { u64::MAX } else { (1u64 << size) - 1 };
    let value = value & mask;
    for i in 0..size {
        if (value >> i) & 1 != 0 {
            let bit = (start + i) as usize;
            buf[bit / 8] |= 1 << (bit % 8);
        }
    }
}

fn f32_bits(v: f32) -> u32 {
    v.to_bits()
}

fn fixed_round_u(v: f32, frac: u32) -> u32 {
    if !v.is_finite() || v <= 0.0 {
        return 0;
    }
    let factor = (1u32 << frac) as f32;
    let scaled = v * factor + 0.5;
    if scaled >= 4294967295.0 { u32::MAX } else { scaled as u32 }
}

/// Byte stream builder for V3D control lists.
#[derive(Clone, Debug, Default)]
pub struct ClWriter {
    bytes: Vec<u8>,
}

impl ClWriter {
    pub const fn new() -> Self {
        Self { bytes: Vec::new() }
    }

    pub fn with_capacity(capacity: usize) -> Self {
        Self { bytes: Vec::with_capacity(capacity) }
    }

    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }

    pub fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }

    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    pub fn pad_to(&mut self, align: usize) {
        while self.bytes.len() % align != 0 {
            self.bytes.push(0);
        }
    }

    fn emit(&mut self, packet: &[u8]) {
        self.bytes.extend_from_slice(packet);
    }

    fn push_op(&mut self, op: u8) {
        self.bytes.push(op);
    }

    pub fn halt(&mut self) {
        self.push_op(OP_HALT);
    }

    pub fn nop(&mut self) {
        self.push_op(OP_NOP);
    }

    pub fn flush(&mut self) {
        self.push_op(OP_FLUSH);
    }

    pub fn flush_all_state(&mut self) {
        self.push_op(OP_FLUSH_ALL_STATE);
    }

    pub fn start_tile_binning(&mut self) {
        self.push_op(OP_START_TILE_BINNING);
    }

    pub fn flush_vcd_cache(&mut self) {
        self.push_op(OP_FLUSH_VCD_CACHE);
    }

    pub fn end_of_rendering(&mut self) {
        self.push_op(OP_END_OF_RENDERING);
    }

    pub fn branch(&mut self, address: u32) {
        let mut p = [0u8; 5];
        p[0] = OP_BRANCH;
        set_bits(&mut p, 8, 32, address as u64);
        self.emit(&p);
    }

    pub fn branch_to_sub_list(&mut self, address: u32) {
        let mut p = [0u8; 5];
        p[0] = OP_BRANCH_TO_SUB_LIST;
        set_bits(&mut p, 8, 32, address as u64);
        self.emit(&p);
    }

    pub fn return_from_sub_list(&mut self) {
        self.push_op(OP_RETURN_FROM_SUB_LIST);
    }

    pub fn start_address_of_generic_tile_list(&mut self, start: u32, end: u32) {
        let mut p = [0u8; 9];
        p[0] = OP_START_ADDRESS_OF_GENERIC_TILE_LIST;
        set_bits(&mut p, 8, 32, start as u64);
        set_bits(&mut p, 40, 32, end as u64);
        self.emit(&p);
    }

    pub fn branch_to_implicit_tile_list(&mut self, tile_list_set_number: u8) {
        let mut p = [0u8; 2];
        p[0] = OP_BRANCH_TO_IMPLICIT_TILE_LIST;
        set_bits(&mut p, 8, 8, tile_list_set_number as u64);
        self.emit(&p);
    }

    pub fn supertile_coordinates(&mut self, column: u8, row: u8) {
        let mut p = [0u8; 3];
        p[0] = OP_SUPERTILE_COORDINATES;
        set_bits(&mut p, 8, 8, column as u64);
        set_bits(&mut p, 16, 8, row as u64);
        self.emit(&p);
    }

    pub fn tile_coordinates(&mut self, column: u16, row: u16) {
        let mut p = [0u8; 4];
        p[0] = OP_TILE_COORDINATES;
        set_bits(&mut p, 8, 12, column as u64);
        set_bits(&mut p, 20, 12, row as u64);
        self.emit(&p);
    }

    pub fn tile_coordinates_implicit(&mut self) {
        self.push_op(OP_TILE_COORDINATES_IMPLICIT);
    }

    pub fn tile_list_initial_block_size(&mut self, auto_chained: bool, first_block_size: u8) {
        let mut p = [0u8; 2];
        p[0] = OP_TILE_LIST_INITIAL_BLOCK_SIZE;
        set_bits(&mut p, 8, 2, first_block_size as u64);
        set_bits(&mut p, 10, 1, auto_chained as u64);
        self.emit(&p);
    }

    pub fn clear_tile_buffers(&mut self, clear_z_stencil: bool, clear_all_rt: bool) {
        let mut p = [0u8; 2];
        p[0] = OP_CLEAR_TILE_BUFFERS;
        set_bits(&mut p, 8, 1, clear_all_rt as u64);
        set_bits(&mut p, 9, 1, clear_z_stencil as u64);
        self.emit(&p);
    }

    pub fn end_of_loads(&mut self) {
        self.push_op(OP_END_OF_LOADS);
    }

    pub fn end_of_tile_marker(&mut self) {
        self.push_op(OP_END_OF_TILE_MARKER);
    }

    pub fn set_instanceid(&mut self, instance_id: u32) {
        let mut p = [0u8; 5];
        p[0] = OP_SET_INSTANCEID;
        set_bits(&mut p, 8, 32, instance_id as u64);
        self.emit(&p);
    }

    pub fn prim_list_format(&mut self, primitive_type: u8, strip_or_fan: bool) {
        let mut p = [0u8; 2];
        p[0] = OP_PRIM_LIST_FORMAT;
        set_bits(&mut p, 8, 6, primitive_type as u64);
        set_bits(&mut p, 15, 1, strip_or_fan as u64);
        self.emit(&p);
    }

    pub fn occlusion_query_counter(&mut self, address: u32) {
        let mut p = [0u8; 5];
        p[0] = OP_OCCLUSION_QUERY_COUNTER;
        set_bits(&mut p, 8, 32, address as u64);
        self.emit(&p);
    }

    pub fn zero_all_flat_shade_flags(&mut self) {
        self.push_op(OP_ZERO_ALL_FLAT_SHADE_FLAGS);
    }

    pub fn zero_all_non_perspective_flags(&mut self) {
        self.push_op(OP_ZERO_ALL_NON_PERSPECTIVE_FLAGS);
    }

    pub fn number_of_layers(&mut self, layers: u8) {
        assert!(layers >= 1);
        let mut p = [0u8; 2];
        p[0] = OP_NUMBER_OF_LAYERS;
        set_bits(&mut p, 8, 8, (layers - 1) as u64);
        self.emit(&p);
    }

    pub fn point_size(&mut self, size: f32) {
        let mut p = [0u8; 5];
        p[0] = OP_POINT_SIZE;
        set_bits(&mut p, 8, 32, f32_bits(size) as u64);
        self.emit(&p);
    }

    pub fn line_width(&mut self, width: f32) {
        let mut p = [0u8; 5];
        p[0] = OP_LINE_WIDTH;
        set_bits(&mut p, 8, 32, f32_bits(width) as u64);
        self.emit(&p);
    }

    pub fn clip_window(&mut self, left: u16, bottom: u16, width: u16, height: u16) {
        let mut p = [0u8; 9];
        p[0] = OP_CLIP_WINDOW;
        set_bits(&mut p, 8, 16, left as u64);
        set_bits(&mut p, 24, 16, bottom as u64);
        set_bits(&mut p, 40, 16, width as u64);
        set_bits(&mut p, 56, 16, height as u64);
        self.emit(&p);
    }

    pub fn viewport_offset(&mut self, coarse_x: i16, fine_x: f32, coarse_y: i16, fine_y: f32) {
        let mut p = [0u8; 9];
        p[0] = OP_VIEWPORT_OFFSET;
        set_bits(&mut p, 8, 22, fixed_round_u(fine_x, 8) as u64);
        set_bits(&mut p, 30, 10, coarse_x as u16 as u64);
        set_bits(&mut p, 40, 22, fixed_round_u(fine_y, 8) as u64);
        set_bits(&mut p, 62, 10, coarse_y as u16 as u64);
        self.emit(&p);
    }

    pub fn clipper_xy_scaling(&mut self, half_width_256: f32, half_height_256: f32) {
        let mut p = [0u8; 9];
        p[0] = OP_CLIPPER_XY_SCALING;
        set_bits(&mut p, 8, 32, f32_bits(half_width_256) as u64);
        set_bits(&mut p, 40, 32, f32_bits(half_height_256) as u64);
        self.emit(&p);
    }

    pub fn clipper_z_scale_and_offset(&mut self, scale: f32, offset: f32) {
        let mut p = [0u8; 9];
        p[0] = OP_CLIPPER_Z_SCALE_AND_OFFSET;
        set_bits(&mut p, 8, 32, f32_bits(scale) as u64);
        set_bits(&mut p, 40, 32, f32_bits(offset) as u64);
        self.emit(&p);
    }

    pub fn clipper_z_min_max(&mut self, min_zw: f32, max_zw: f32) {
        let mut p = [0u8; 9];
        p[0] = OP_CLIPPER_Z_MIN_MAX_CLIPPING_PLANES;
        set_bits(&mut p, 8, 32, f32_bits(min_zw) as u64);
        set_bits(&mut p, 40, 32, f32_bits(max_zw) as u64);
        self.emit(&p);
    }

    pub fn blend_enables(&mut self, mask: u8) {
        let mut p = [0u8; 2];
        p[0] = OP_BLEND_ENABLES;
        set_bits(&mut p, 8, 8, mask as u64);
        self.emit(&p);
    }

    pub fn blend_cfg(
        &mut self,
        rt_mask: u8,
        color_mode: u8,
        color_src: u8,
        color_dst: u8,
        alpha_mode: u8,
        alpha_src: u8,
        alpha_dst: u8,
    ) {
        let mut p = [0u8; 5];
        p[0] = OP_BLEND_CFG;
        set_bits(&mut p, 8, 4, alpha_mode as u64);
        set_bits(&mut p, 12, 4, alpha_src as u64);
        set_bits(&mut p, 16, 4, alpha_dst as u64);
        set_bits(&mut p, 20, 4, color_mode as u64);
        set_bits(&mut p, 24, 4, color_src as u64);
        set_bits(&mut p, 28, 4, color_dst as u64);
        set_bits(&mut p, 32, 4, rt_mask as u64);
        self.emit(&p);
    }

    pub fn blend_constant_color(&mut self, r: u16, g: u16, b: u16, a: u16) {
        let mut p = [0u8; 9];
        p[0] = OP_BLEND_CONSTANT_COLOR;
        set_bits(&mut p, 8, 16, r as u64);
        set_bits(&mut p, 24, 16, g as u64);
        set_bits(&mut p, 40, 16, b as u64);
        set_bits(&mut p, 56, 16, a as u64);
        self.emit(&p);
    }

    pub fn color_write_masks(&mut self, mask: u32) {
        let mut p = [0u8; 5];
        p[0] = OP_COLOR_WRITE_MASKS;
        set_bits(&mut p, 8, 32, mask as u64);
        self.emit(&p);
    }

    pub fn sample_state(&mut self, mask: u8, coverage: f32) {
        let mut p = [0u8; 5];
        p[0] = OP_SAMPLE_STATE;
        set_bits(&mut p, 8, 4, mask as u64);
        set_bits(&mut p, 24, 16, (f32_bits(coverage) >> 16) as u64);
        self.emit(&p);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn cfg_bits(
        &mut self,
        enable_forward: bool,
        enable_reverse: bool,
        clockwise: bool,
        enable_depth_offset: bool,
        line_rasterization: u8,
        rasterizer_oversample: u8,
        wireframe: bool,
        depth_test_function: u8,
        z_updates_enable: bool,
        early_z_enable: bool,
        early_z_updates_enable: bool,
        stencil_enable: bool,
        blend_enable: bool,
        point_fill: bool,
        provoking_vertex: bool,
    ) {
        let mut p = [0u8; 4];
        p[0] = OP_CFG_BITS;
        set_bits(&mut p, 8, 1, enable_forward as u64);
        set_bits(&mut p, 9, 1, enable_reverse as u64);
        set_bits(&mut p, 10, 1, clockwise as u64);
        set_bits(&mut p, 11, 1, enable_depth_offset as u64);
        set_bits(&mut p, 12, 2, line_rasterization as u64);
        set_bits(&mut p, 14, 2, rasterizer_oversample as u64);
        set_bits(&mut p, 19, 1, wireframe as u64);
        set_bits(&mut p, 20, 3, depth_test_function as u64);
        set_bits(&mut p, 23, 1, z_updates_enable as u64);
        set_bits(&mut p, 24, 1, early_z_enable as u64);
        set_bits(&mut p, 25, 1, early_z_updates_enable as u64);
        set_bits(&mut p, 26, 1, stencil_enable as u64);
        set_bits(&mut p, 27, 1, blend_enable as u64);
        set_bits(&mut p, 28, 1, point_fill as u64);
        set_bits(&mut p, 29, 1, provoking_vertex as u64);
        self.emit(&p);
    }

    pub fn vcm_cache_size(&mut self, rendering_batches: u8, binning_batches: u8) {
        let mut p = [0u8; 2];
        p[0] = OP_VCM_CACHE_SIZE;
        set_bits(&mut p, 8, 4, binning_batches as u64);
        set_bits(&mut p, 12, 4, rendering_batches as u64);
        self.emit(&p);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tile_binning_mode_cfg(
        &mut self,
        width: u16,
        height: u16,
        render_targets: u8,
        max_bpp: u8,
        msaa: bool,
        double_buffer: bool,
        block_size: u8,
        initial_block_size: u8,
    ) {
        assert!(width >= 1 && height >= 1 && render_targets >= 1);
        let mut p = [0u8; 9];
        p[0] = OP_TILE_BINNING_MODE_CFG;
        set_bits(&mut p, 10, 2, initial_block_size as u64);
        set_bits(&mut p, 12, 2, block_size as u64);
        set_bits(&mut p, 16, 4, (render_targets - 1) as u64);
        set_bits(&mut p, 20, 2, max_bpp as u64);
        set_bits(&mut p, 22, 1, msaa as u64);
        set_bits(&mut p, 23, 1, double_buffer as u64);
        set_bits(&mut p, 40, 16, (width - 1) as u64);
        set_bits(&mut p, 56, 16, (height - 1) as u64);
        self.emit(&p);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn tile_rendering_mode_cfg_common(
        &mut self,
        width: u16,
        height: u16,
        render_targets: u8,
        max_bpp: u8,
        msaa: bool,
        double_buffer: bool,
        early_z_disable: bool,
        early_z_direction: u8,
        early_depth_stencil_clear: bool,
        internal_depth_type: u8,
        pad: u16,
    ) {
        assert!(width >= 1 && height >= 1 && render_targets >= 1);
        let mut p = [0u8; 9];
        p[0] = OP_TILE_RENDERING_MODE_CFG;
        set_bits(&mut p, 8, 4, 0);
        set_bits(&mut p, 12, 4, (render_targets - 1) as u64);
        set_bits(&mut p, 16, 16, width as u64);
        set_bits(&mut p, 32, 16, height as u64);
        set_bits(&mut p, 48, 2, max_bpp as u64);
        set_bits(&mut p, 50, 1, msaa as u64);
        set_bits(&mut p, 51, 1, double_buffer as u64);
        set_bits(&mut p, 53, 1, early_z_direction as u64);
        set_bits(&mut p, 54, 1, early_z_disable as u64);
        set_bits(&mut p, 55, 4, internal_depth_type as u64);
        set_bits(&mut p, 59, 1, early_depth_stencil_clear as u64);
        set_bits(&mut p, 60, 12, pad as u64);
        self.emit(&p);
    }

    pub fn tile_rendering_mode_cfg_clear_colors_part1(
        &mut self,
        render_target: u8,
        clear_color_low_32: u32,
        clear_color_next_24: u32,
    ) {
        let mut p = [0u8; 9];
        p[0] = OP_TILE_RENDERING_MODE_CFG;
        set_bits(&mut p, 8, 4, 3);
        set_bits(&mut p, 12, 4, render_target as u64);
        set_bits(&mut p, 16, 32, clear_color_low_32 as u64);
        set_bits(&mut p, 48, 24, clear_color_next_24 as u64);
        self.emit(&p);
    }

    pub fn tile_rendering_mode_cfg_clear_colors_part2(
        &mut self,
        render_target: u8,
        clear_color_mid_low_32: u32,
        clear_color_mid_high_24: u32,
    ) {
        let mut p = [0u8; 9];
        p[0] = OP_TILE_RENDERING_MODE_CFG;
        set_bits(&mut p, 8, 4, 4);
        set_bits(&mut p, 12, 4, render_target as u64);
        set_bits(&mut p, 16, 32, clear_color_mid_low_32 as u64);
        set_bits(&mut p, 48, 24, clear_color_mid_high_24 as u64);
        self.emit(&p);
    }

    pub fn tile_rendering_mode_cfg_clear_colors_part3(
        &mut self,
        render_target: u8,
        clear_color_high_16: u16,
        raster_row_stride_or_height: u16,
        uif_padded_height_blocks: u16,
        pad: u16,
    ) {
        let mut p = [0u8; 9];
        p[0] = OP_TILE_RENDERING_MODE_CFG;
        set_bits(&mut p, 8, 4, 5);
        set_bits(&mut p, 12, 4, render_target as u64);
        set_bits(&mut p, 16, 16, clear_color_high_16 as u64);
        set_bits(&mut p, 32, 16, raster_row_stride_or_height as u64);
        set_bits(&mut p, 48, 13, uif_padded_height_blocks as u64);
        set_bits(&mut p, 61, 11, pad as u64);
        self.emit(&p);
    }

    pub fn tile_rendering_mode_cfg_color(&mut self, rt: &[RenderTargetFormat; 4], pad: u32) {
        let mut p = [0u8; 9];
        p[0] = OP_TILE_RENDERING_MODE_CFG;
        set_bits(&mut p, 8, 4, 1);
        set_bits(&mut p, 12, 2, rt[0].internal_bpp as u64);
        set_bits(&mut p, 14, 4, rt[0].internal_type as u64);
        set_bits(&mut p, 18, 2, rt[0].clamp as u64);
        set_bits(&mut p, 20, 2, rt[1].internal_bpp as u64);
        set_bits(&mut p, 22, 4, rt[1].internal_type as u64);
        set_bits(&mut p, 26, 2, rt[1].clamp as u64);
        set_bits(&mut p, 28, 2, rt[2].internal_bpp as u64);
        set_bits(&mut p, 30, 4, rt[2].internal_type as u64);
        set_bits(&mut p, 34, 2, rt[2].clamp as u64);
        set_bits(&mut p, 36, 2, rt[3].internal_bpp as u64);
        set_bits(&mut p, 38, 4, rt[3].internal_type as u64);
        set_bits(&mut p, 42, 2, rt[3].clamp as u64);
        set_bits(&mut p, 44, 28, pad as u64);
        self.emit(&p);
    }

    pub fn tile_rendering_mode_cfg_zs_clear_values(
        &mut self,
        z_clear: f32,
        stencil_clear: u8,
        unused: u16,
    ) {
        let mut p = [0u8; 9];
        p[0] = OP_TILE_RENDERING_MODE_CFG;
        set_bits(&mut p, 8, 4, 2);
        set_bits(&mut p, 16, 8, stencil_clear as u64);
        set_bits(&mut p, 24, 32, f32_bits(z_clear) as u64);
        set_bits(&mut p, 56, 16, unused as u64);
        self.emit(&p);
    }

    #[allow(clippy::too_many_arguments)]
    pub fn multicore_rendering_supertile_cfg(
        &mut self,
        number_of_bin_tile_lists: u8,
        supertile_raster_order: bool,
        multicore_enable: bool,
        total_frame_width_in_tiles: u16,
        total_frame_height_in_tiles: u16,
        total_frame_width_in_supertiles: u8,
        total_frame_height_in_supertiles: u8,
        supertile_width_in_tiles: u8,
        supertile_height_in_tiles: u8,
    ) {
        assert!(
            number_of_bin_tile_lists >= 1
                && supertile_width_in_tiles >= 1
                && supertile_height_in_tiles >= 1
        );
        let mut p = [0u8; 9];
        p[0] = OP_MULTICORE_RENDERING_SUPERTILE_CFG;
        set_bits(&mut p, 8, 8, (supertile_width_in_tiles - 1) as u64);
        set_bits(&mut p, 16, 8, (supertile_height_in_tiles - 1) as u64);
        set_bits(&mut p, 24, 8, total_frame_width_in_supertiles as u64);
        set_bits(&mut p, 32, 8, total_frame_height_in_supertiles as u64);
        set_bits(&mut p, 40, 12, total_frame_width_in_tiles as u64);
        set_bits(&mut p, 52, 12, total_frame_height_in_tiles as u64);
        set_bits(&mut p, 64, 1, multicore_enable as u64);
        set_bits(&mut p, 68, 1, supertile_raster_order as u64);
        set_bits(&mut p, 69, 3, (number_of_bin_tile_lists - 1) as u64);
        self.emit(&p);
    }

    pub fn multicore_rendering_tile_list_set_base(
        &mut self,
        address: u32,
        tile_list_set_number: u8,
    ) {
        assert_eq!(address & 0x3F, 0, "tile list base must be 64-byte aligned");
        let mut p = [0u8; 5];
        p[0] = OP_MULTICORE_RENDERING_TILE_LIST_SET_BASE;
        set_bits(&mut p, 8, 4, tile_list_set_number as u64);
        set_bits(&mut p, 14, 26, (address >> 6) as u64);
        self.emit(&p);
    }

    pub fn store_tile_buffer_general(&mut self, store: &StoreTileBufferGeneral) {
        let mut p = [0u8; 13];
        p[0] = OP_STORE_TILE_BUFFER_GENERAL;
        set_bits(&mut p, 8, 4, store.buffer_to_store as u64);
        set_bits(&mut p, 12, 3, store.memory_format as u64);
        set_bits(&mut p, 15, 1, store.flip_y as u64);
        set_bits(&mut p, 16, 2, store.dither_mode as u64);
        set_bits(&mut p, 18, 2, store.decimate_mode as u64);
        set_bits(&mut p, 20, 6, store.output_image_format as u64);
        set_bits(&mut p, 26, 1, store.clear_buffer_being_stored as u64);
        set_bits(&mut p, 27, 1, store.channel_reverse as u64);
        set_bits(&mut p, 28, 1, store.r_b_swap as u64);
        set_bits(&mut p, 36, 20, store.height_in_ub_or_stride as u64);
        set_bits(&mut p, 56, 16, store.height as u64);
        set_bits(&mut p, 72, 32, store.address as u64);
        self.emit(&p);
    }

    pub fn load_tile_buffer_general(&mut self, load: &LoadTileBufferGeneral) {
        let mut p = [0u8; 13];
        p[0] = OP_LOAD_TILE_BUFFER_GENERAL;
        set_bits(&mut p, 8, 4, load.buffer_to_load as u64);
        set_bits(&mut p, 12, 3, load.memory_format as u64);
        set_bits(&mut p, 15, 1, load.flip_y as u64);
        set_bits(&mut p, 18, 2, load.decimate_mode as u64);
        set_bits(&mut p, 20, 6, load.input_image_format as u64);
        set_bits(&mut p, 26, 1, load.force_alpha_1 as u64);
        set_bits(&mut p, 27, 1, load.channel_reverse as u64);
        set_bits(&mut p, 28, 1, load.r_b_swap as u64);
        set_bits(&mut p, 36, 20, load.height_in_ub_or_stride as u64);
        set_bits(&mut p, 56, 16, load.height as u64);
        set_bits(&mut p, 72, 32, load.address as u64);
        self.emit(&p);
    }

    pub fn vertex_array_prims(
        &mut self,
        mode: u8,
        index_of_first_vertex: u32,
        length: u32,
    ) {
        let mut p = [0u8; 10];
        p[0] = OP_VERTEX_ARRAY_PRIMS;
        set_bits(&mut p, 8, 8, mode as u64);
        set_bits(&mut p, 16, 32, length as u64);
        set_bits(&mut p, 48, 32, index_of_first_vertex as u64);
        self.emit(&p);
    }

    pub fn gl_shader_state(&mut self, address: u32, number_of_attribute_arrays: u8) {
        assert_eq_aligned(address, 32);
        let mut p = [0u8; 5];
        p[0] = OP_GL_SHADER_STATE;
        set_bits(&mut p, 8, 5, number_of_attribute_arrays as u64);
        set_bits(&mut p, 13, 27, (address >> 5) as u64);
        self.emit(&p);
    }
}

fn assert_eq_aligned(address: u32, align: u32) {
    assert_eq!(address & (align - 1), 0, "V3D address must be aligned");
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderTargetFormat {
    pub internal_bpp: u8,
    pub internal_type: u8,
    pub clamp: u8,
}

impl RenderTargetFormat {
    pub const NONE: Self = Self { internal_bpp: 0, internal_type: 0, clamp: 0 };
    pub const RGBA8: Self =
        Self { internal_bpp: INTERNAL_BPP_32, internal_type: INTERNAL_TYPE_8, clamp: 0 };
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StoreTileBufferGeneral {
    pub buffer_to_store: u8,
    pub address: u32,
    pub height: u16,
    pub height_in_ub_or_stride: u32,
    pub r_b_swap: bool,
    pub channel_reverse: bool,
    pub clear_buffer_being_stored: bool,
    pub output_image_format: u8,
    pub decimate_mode: u8,
    pub dither_mode: u8,
    pub flip_y: bool,
    pub memory_format: u8,
}

impl StoreTileBufferGeneral {
    pub const fn none() -> Self {
        Self {
            buffer_to_store: BUFFER_NONE,
            address: 0,
            height: 0,
            height_in_ub_or_stride: 0,
            r_b_swap: false,
            channel_reverse: false,
            clear_buffer_being_stored: false,
            output_image_format: 0,
            decimate_mode: DECIMATE_SAMPLE_0,
            dither_mode: DITHER_NONE,
            flip_y: false,
            memory_format: MEMORY_FORMAT_RASTER,
        }
    }

    pub const fn linear_rgba8(address: u32, stride: u32) -> Self {
        Self {
            buffer_to_store: BUFFER_RT0,
            address,
            height: 0,
            height_in_ub_or_stride: stride,
            r_b_swap: false,
            channel_reverse: false,
            clear_buffer_being_stored: false,
            output_image_format: OUTPUT_IMAGE_FORMAT_RGBA8,
            decimate_mode: DECIMATE_SAMPLE_0,
            dither_mode: DITHER_NONE,
            flip_y: false,
            memory_format: MEMORY_FORMAT_RASTER,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LoadTileBufferGeneral {
    pub buffer_to_load: u8,
    pub address: u32,
    pub height: u16,
    pub height_in_ub_or_stride: u32,
    pub r_b_swap: bool,
    pub channel_reverse: bool,
    pub force_alpha_1: bool,
    pub input_image_format: u8,
    pub decimate_mode: u8,
    pub flip_y: bool,
    pub memory_format: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RclClearConfig {
    pub width: u16,
    pub height: u16,
    /// RGBA8 word in memory order: R | G<<8 | B<<16 | A<<24.
    pub clear_color: u32,
    pub output_gpu_va: u32,
    pub output_stride: u32,
    pub tile_alloc_gpu_va: u32,
    pub rcl_gpu_va: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RclProgram {
    pub bytes: Vec<u8>,
    pub rcl_end: usize,
    pub generic_start: usize,
    pub generic_end: usize,
    pub tile_width: u16,
    pub tile_height: u16,
    pub tiles_x: u16,
    pub tiles_y: u16,
}

pub fn tile_size_v42(
    render_targets: u8,
    max_internal_bpp: u8,
    msaa: bool,
    double_buffer: bool,
) -> (u16, u16) {
    let sizes: [(u16, u16); 7] =
        [(64, 64), (64, 32), (32, 32), (32, 16), (16, 16), (16, 8), (8, 8)];
    let mut idx = 0usize;
    if render_targets > 4 {
        idx += 3;
    } else if render_targets > 2 {
        idx += 2;
    } else if render_targets > 1 {
        idx += 1;
    }
    if msaa {
        idx += 2;
    } else if double_buffer {
        idx += 1;
    }
    idx += max_internal_bpp as usize;
    sizes[idx.min(sizes.len() - 1)]
}

/// Build the RCL clear-and-linear-store program.
pub fn build_rcl_clear(cfg: &RclClearConfig) -> Result<RclProgram> {
    if cfg.width == 0
        || cfg.height == 0
        || cfg.output_stride < u32::from(cfg.width) * 4
        || cfg.tile_alloc_gpu_va & 0x3F != 0
    {
        return Err("v3d_cl: invalid clear configuration");
    }
    let (tile_width, tile_height) = tile_size_v42(1, INTERNAL_BPP_32, false, false);
    let tiles_x = cfg.width.div_ceil(tile_width);
    let tiles_y = cfg.height.div_ceil(tile_height);

    // Grow supertiles until the supertile grid fits the 256-entry limit.
    let mut supertile_w = 1u16;
    let mut supertile_h = 1u16;
    let (frame_w_super, frame_h_super) = loop {
        let fw = tiles_x.div_ceil(supertile_w);
        let fh = tiles_y.div_ceil(supertile_h);
        if fw * fh <= 256 {
            break (fw, fh);
        }
        if supertile_w < supertile_h {
            supertile_w += 1;
        } else {
            supertile_h += 1;
        }
        if supertile_w > tiles_x.max(1) || supertile_h > tiles_y.max(1) {
            return Err("v3d_cl: clear image exceeds supertile limits");
        }
    };
    if supertile_w > 255 || supertile_h > 255 || frame_w_super > 255 || frame_h_super > 255 {
        return Err("v3d_cl: clear image exceeds supertile field width");
    }

    let mut w = ClWriter::with_capacity(256);
    w.tile_rendering_mode_cfg_common(
        cfg.width,
        cfg.height,
        1,
        INTERNAL_BPP_32,
        false,
        false,
        true,
        0,
        false,
        0,
        0,
    );
    w.tile_rendering_mode_cfg_clear_colors_part1(0, cfg.clear_color, 0);
    let rt = [
        RenderTargetFormat::RGBA8,
        RenderTargetFormat::NONE,
        RenderTargetFormat::NONE,
        RenderTargetFormat::NONE,
    ];
    w.tile_rendering_mode_cfg_color(&rt, 0);
    w.tile_rendering_mode_cfg_zs_clear_values(1.0, 0, 0);
    w.tile_list_initial_block_size(true, TILE_ALLOCATION_BLOCK_SIZE_64B);
    w.multicore_rendering_tile_list_set_base(cfg.tile_alloc_gpu_va, 0);
    w.multicore_rendering_supertile_cfg(
        1,
        false,
        false,
        tiles_x,
        tiles_y,
        frame_w_super as u8,
        frame_h_super as u8,
        supertile_w as u8,
        supertile_h as u8,
    );
    for i in 0..2 {
        w.tile_coordinates(0, 0);
        w.end_of_loads();
        w.store_tile_buffer_general(&StoreTileBufferGeneral::none());
        if i == 0 {
            w.clear_tile_buffers(true, true);
        }
        w.end_of_tile_marker();
    }
    w.flush_vcd_cache();

    let mut generic = ClWriter::with_capacity(32);
    generic.tile_coordinates_implicit();
    generic.end_of_loads();
    generic.prim_list_format(LIST_TRIANGLES, false);
    generic.set_instanceid(0);
    generic.branch_to_implicit_tile_list(0);
    generic.store_tile_buffer_general(&StoreTileBufferGeneral::linear_rgba8(
        cfg.output_gpu_va,
        cfg.output_stride,
    ));
    generic.clear_tile_buffers(true, true);
    generic.end_of_tile_marker();
    generic.return_from_sub_list();

    let start_addr_offset = w.len() + 1;
    w.start_address_of_generic_tile_list(0, 0);
    for y in 0..frame_h_super {
        for x in 0..frame_w_super {
            w.supertile_coordinates(x as u8, y as u8);
        }
    }
    w.end_of_rendering();
    let rcl_end = w.len();
    w.pad_to(4);
    let generic_start = w.len();
    w.bytes.extend_from_slice(generic.as_slice());
    let generic_end = w.len();
    let generic_va = cfg
        .rcl_gpu_va
        .checked_add(generic_start as u32)
        .ok_or("v3d_cl: GPU address overflow")?;
    let generic_end_va = cfg
        .rcl_gpu_va
        .checked_add(generic_end as u32)
        .ok_or("v3d_cl: GPU address overflow")?;
    let mut bytes = w.into_bytes();
    bytes[start_addr_offset..start_addr_offset + 4].copy_from_slice(&generic_va.to_le_bytes());
    bytes[start_addr_offset + 4..start_addr_offset + 8]
        .copy_from_slice(&generic_end_va.to_le_bytes());

    Ok(RclProgram {
        bytes,
        rcl_end,
        generic_start,
        generic_end,
        tile_width,
        tile_height,
        tiles_x,
        tiles_y,
    })
}

/// V3D 4.2 shader state record (GL_SHADER_STATE_RECORD, 36 bytes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ShaderStateRecord {
    pub point_size_in_shaded_vertex_data: bool,
    pub enable_clipping: bool,
    pub vertex_id_read_by_coordinate_shader: bool,
    pub instance_id_read_by_coordinate_shader: bool,
    pub base_instance_id_read_by_coordinate_shader: bool,
    pub vertex_id_read_by_vertex_shader: bool,
    pub instance_id_read_by_vertex_shader: bool,
    pub base_instance_id_read_by_vertex_shader: bool,
    pub fragment_shader_does_z_writes: bool,
    pub turn_off_early_z_test: bool,
    pub coordinate_shader_has_separate_input_and_output_vpm_blocks: bool,
    pub vertex_shader_has_separate_input_and_output_vpm_blocks: bool,
    pub fragment_shader_uses_real_pixel_centre_w_in_addition_to_centroid_w2: bool,
    pub enable_sample_rate_shading: bool,
    pub any_shader_reads_hardware_written_primitive_id: bool,
    pub insert_primitive_id_as_first_varying_to_fragment_shader: bool,
    pub turn_off_scoreboard: bool,
    pub do_scoreboard_wait_on_first_thread_switch: bool,
    pub disable_implicit_point_line_varyings: bool,
    pub no_prim_pack: bool,
    pub number_of_varyings_in_fragment_shader: u8,
    pub coordinate_shader_output_vpm_segment_size: u8,
    pub min_coord_shader_output_segments_required_in_play_in_addition_to_vcm_cache_size: u8,
    pub coordinate_shader_input_vpm_segment_size: u8,
    pub min_coord_shader_input_segments_required_in_play: u8,
    pub vertex_shader_output_vpm_segment_size: u8,
    pub min_vertex_shader_output_segments_required_in_play_in_addition_to_vcm_cache_size: u8,
    pub vertex_shader_input_vpm_segment_size: u8,
    pub min_vertex_shader_input_segments_required_in_play: u8,
    pub address_of_default_attribute_values: u32,
    pub fragment_shader_code_address: u32,
    pub fragment_shader_4_way_threadable: bool,
    pub fragment_shader_start_in_final_thread_section: bool,
    pub fragment_shader_propagate_nans: bool,
    pub fragment_shader_uniforms_address: u32,
    pub vertex_shader_code_address: u32,
    pub vertex_shader_4_way_threadable: bool,
    pub vertex_shader_start_in_final_thread_section: bool,
    pub vertex_shader_propagate_nans: bool,
    pub vertex_shader_uniforms_address: u32,
    pub coordinate_shader_code_address: u32,
    pub coordinate_shader_4_way_threadable: bool,
    pub coordinate_shader_start_in_final_thread_section: bool,
    pub coordinate_shader_propagate_nans: bool,
    pub coordinate_shader_uniforms_address: u32,
}

impl ShaderStateRecord {
    pub const fn new() -> Self {
        Self {
            point_size_in_shaded_vertex_data: false,
            enable_clipping: true,
            vertex_id_read_by_coordinate_shader: false,
            instance_id_read_by_coordinate_shader: false,
            base_instance_id_read_by_coordinate_shader: false,
            vertex_id_read_by_vertex_shader: false,
            instance_id_read_by_vertex_shader: false,
            base_instance_id_read_by_vertex_shader: false,
            fragment_shader_does_z_writes: false,
            turn_off_early_z_test: false,
            coordinate_shader_has_separate_input_and_output_vpm_blocks: false,
            vertex_shader_has_separate_input_and_output_vpm_blocks: false,
            fragment_shader_uses_real_pixel_centre_w_in_addition_to_centroid_w2: false,
            enable_sample_rate_shading: false,
            any_shader_reads_hardware_written_primitive_id: false,
            insert_primitive_id_as_first_varying_to_fragment_shader: false,
            turn_off_scoreboard: false,
            do_scoreboard_wait_on_first_thread_switch: false,
            disable_implicit_point_line_varyings: true,
            no_prim_pack: false,
            number_of_varyings_in_fragment_shader: 0,
            coordinate_shader_output_vpm_segment_size: 1,
            min_coord_shader_output_segments_required_in_play_in_addition_to_vcm_cache_size: 0,
            coordinate_shader_input_vpm_segment_size: 0,
            min_coord_shader_input_segments_required_in_play: 1,
            vertex_shader_output_vpm_segment_size: 1,
            min_vertex_shader_output_segments_required_in_play_in_addition_to_vcm_cache_size: 0,
            vertex_shader_input_vpm_segment_size: 0,
            min_vertex_shader_input_segments_required_in_play: 1,
            address_of_default_attribute_values: 0,
            fragment_shader_code_address: 0,
            fragment_shader_4_way_threadable: false,
            fragment_shader_start_in_final_thread_section: true,
            fragment_shader_propagate_nans: true,
            fragment_shader_uniforms_address: 0,
            vertex_shader_code_address: 0,
            vertex_shader_4_way_threadable: false,
            vertex_shader_start_in_final_thread_section: true,
            vertex_shader_propagate_nans: true,
            vertex_shader_uniforms_address: 0,
            coordinate_shader_code_address: 0,
            coordinate_shader_4_way_threadable: false,
            coordinate_shader_start_in_final_thread_section: true,
            coordinate_shader_propagate_nans: true,
            coordinate_shader_uniforms_address: 0,
        }
    }

    pub fn pack(&self) -> [u8; 36] {
        let mut p = [0u8; 36];
        set_bits(&mut p, 0, 1, self.point_size_in_shaded_vertex_data as u64);
        set_bits(&mut p, 1, 1, self.enable_clipping as u64);
        set_bits(&mut p, 2, 1, self.vertex_id_read_by_coordinate_shader as u64);
        set_bits(&mut p, 3, 1, self.instance_id_read_by_coordinate_shader as u64);
        set_bits(&mut p, 4, 1, self.base_instance_id_read_by_coordinate_shader as u64);
        set_bits(&mut p, 5, 1, self.vertex_id_read_by_vertex_shader as u64);
        set_bits(&mut p, 6, 1, self.instance_id_read_by_vertex_shader as u64);
        set_bits(&mut p, 7, 1, self.base_instance_id_read_by_vertex_shader as u64);
        set_bits(&mut p, 8, 1, self.fragment_shader_does_z_writes as u64);
        set_bits(&mut p, 9, 1, self.turn_off_early_z_test as u64);
        set_bits(
            &mut p,
            10,
            1,
            self.coordinate_shader_has_separate_input_and_output_vpm_blocks as u64,
        );
        set_bits(
            &mut p,
            11,
            1,
            self.vertex_shader_has_separate_input_and_output_vpm_blocks as u64,
        );
        set_bits(
            &mut p,
            12,
            1,
            self.fragment_shader_uses_real_pixel_centre_w_in_addition_to_centroid_w2 as u64,
        );
        set_bits(&mut p, 13, 1, self.enable_sample_rate_shading as u64);
        set_bits(&mut p, 14, 1, self.any_shader_reads_hardware_written_primitive_id as u64);
        set_bits(
            &mut p,
            15,
            1,
            self.insert_primitive_id_as_first_varying_to_fragment_shader as u64,
        );
        set_bits(&mut p, 16, 1, self.turn_off_scoreboard as u64);
        set_bits(&mut p, 17, 1, self.do_scoreboard_wait_on_first_thread_switch as u64);
        set_bits(&mut p, 18, 1, self.disable_implicit_point_line_varyings as u64);
        set_bits(&mut p, 19, 1, self.no_prim_pack as u64);
        set_bits(&mut p, 24, 8, self.number_of_varyings_in_fragment_shader as u64);
        set_bits(&mut p, 32, 4, self.coordinate_shader_output_vpm_segment_size as u64);
        set_bits(
            &mut p,
            36,
            4,
            self.min_coord_shader_output_segments_required_in_play_in_addition_to_vcm_cache_size
                as u64,
        );
        set_bits(&mut p, 40, 4, self.coordinate_shader_input_vpm_segment_size as u64);
        set_bits(
            &mut p,
            44,
            4,
            self.min_coord_shader_input_segments_required_in_play.saturating_sub(1) as u64,
        );
        set_bits(&mut p, 48, 4, self.vertex_shader_output_vpm_segment_size as u64);
        set_bits(
            &mut p,
            52,
            4,
            self.min_vertex_shader_output_segments_required_in_play_in_addition_to_vcm_cache_size
                as u64,
        );
        set_bits(&mut p, 56, 4, self.vertex_shader_input_vpm_segment_size as u64);
        set_bits(
            &mut p,
            60,
            4,
            self.min_vertex_shader_input_segments_required_in_play.saturating_sub(1) as u64,
        );
        set_bits(&mut p, 64, 32, self.address_of_default_attribute_values as u64);
        set_bits(&mut p, 96, 1, self.fragment_shader_4_way_threadable as u64);
        set_bits(&mut p, 97, 1, self.fragment_shader_start_in_final_thread_section as u64);
        set_bits(&mut p, 98, 1, self.fragment_shader_propagate_nans as u64);
        set_bits(&mut p, 99, 29, (self.fragment_shader_code_address >> 3) as u64);
        set_bits(&mut p, 128, 32, self.fragment_shader_uniforms_address as u64);
        set_bits(&mut p, 160, 1, self.vertex_shader_4_way_threadable as u64);
        set_bits(&mut p, 161, 1, self.vertex_shader_start_in_final_thread_section as u64);
        set_bits(&mut p, 162, 1, self.vertex_shader_propagate_nans as u64);
        set_bits(&mut p, 163, 29, (self.vertex_shader_code_address >> 3) as u64);
        set_bits(&mut p, 192, 32, self.vertex_shader_uniforms_address as u64);
        set_bits(&mut p, 224, 1, self.coordinate_shader_4_way_threadable as u64);
        set_bits(&mut p, 225, 1, self.coordinate_shader_start_in_final_thread_section as u64);
        set_bits(&mut p, 226, 1, self.coordinate_shader_propagate_nans as u64);
        set_bits(&mut p, 227, 29, (self.coordinate_shader_code_address >> 3) as u64);
        set_bits(&mut p, 256, 32, self.coordinate_shader_uniforms_address as u64);
        p
    }
}

impl Default for ShaderStateRecord {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AttributeRecord {
    pub address: u32,
    pub vec_size: u8,
    pub kind: u8,
    pub signed_int_type: bool,
    pub normalized_int_type: bool,
    pub read_as_int_uint: bool,
    pub values_read_by_coordinate_shader: u8,
    pub values_read_by_vertex_shader: u8,
    pub instance_divisor: u16,
    pub stride: u32,
    pub maximum_index: u32,
}

impl AttributeRecord {
    pub fn pack(&self) -> [u8; 16] {
        let mut p = [0u8; 16];
        set_bits(&mut p, 0, 32, self.address as u64);
        set_bits(&mut p, 32, 2, self.vec_size as u64);
        set_bits(&mut p, 34, 3, self.kind as u64);
        set_bits(&mut p, 37, 1, self.signed_int_type as u64);
        set_bits(&mut p, 38, 1, self.normalized_int_type as u64);
        set_bits(&mut p, 39, 1, self.read_as_int_uint as u64);
        set_bits(&mut p, 40, 4, self.values_read_by_coordinate_shader as u64);
        set_bits(&mut p, 44, 4, self.values_read_by_vertex_shader as u64);
        set_bits(&mut p, 48, 16, self.instance_divisor as u64);
        set_bits(&mut p, 64, 32, self.stride as u64);
        set_bits(&mut p, 96, 32, self.maximum_index as u64);
        p
    }
}

pub fn tmu_config_parameter_0(texture_state_address: u32, return_words: u8) -> [u8; 4] {
    assert_eq!(texture_state_address & 0xF, 0, "texture state address must be 16-byte aligned");
    let value = (texture_state_address & !0xF) | u32::from(return_words & 0xF);
    value.to_le_bytes()
}

pub fn tmu_config_parameter_1(
    sampler_state_address: u32,
    per_pixel_mask_enable: bool,
    unnormalized_coordinates: bool,
    output_type_32_bit: bool,
) -> [u8; 4] {
    assert_eq!(sampler_state_address & 0x7, 0, "sampler state address must be 8-byte aligned");
    let value = (sampler_state_address & !0x7)
        | ((per_pixel_mask_enable as u32) << 2)
        | ((unnormalized_coordinates as u32) << 1)
        | (output_type_32_bit as u32);
    value.to_le_bytes()
}

#[allow(clippy::too_many_arguments)]
pub fn tmu_config_parameter_2(
    op: u8,
    offset_s: i8,
    offset_t: i8,
    offset_r: i8,
    gather_mode: bool,
    gather_component: u8,
    coefficient_mode: bool,
    sample_number: u8,
    disable_autolod: bool,
    offset_format_8: bool,
    lod_query: bool,
) -> [u8; 4] {
    let mut p = [0u8; 4];
    set_bits(&mut p, 0, 1, offset_format_8 as u64);
    set_bits(&mut p, 1, 1, disable_autolod as u64);
    set_bits(&mut p, 2, 2, sample_number as u64);
    set_bits(&mut p, 4, 1, coefficient_mode as u64);
    set_bits(&mut p, 5, 2, gather_component as u64);
    set_bits(&mut p, 7, 1, gather_mode as u64);
    set_bits(&mut p, 8, 4, offset_s as u8 as u64);
    set_bits(&mut p, 12, 4, offset_t as u8 as u64);
    set_bits(&mut p, 16, 4, offset_r as u8 as u64);
    set_bits(&mut p, 20, 4, op as u64);
    set_bits(&mut p, 24, 1, lod_query as u64);
    p
}

/// Pack sampler state (24 bytes) for a simple 2D texture.
#[allow(clippy::too_many_arguments)]
pub fn sampler_state(
    mag_nearest: bool,
    min_nearest: bool,
    mip_nearest: bool,
    wrap_s: u8,
    wrap_t: u8,
    wrap_r: u8,
    max_lod: f32,
    min_lod: f32,
) -> [u8; 24] {
    let mut p = [0u8; 24];
    set_bits(&mut p, 0, 1, mag_nearest as u64);
    set_bits(&mut p, 1, 1, min_nearest as u64);
    set_bits(&mut p, 2, 1, mip_nearest as u64);
    set_bits(&mut p, 7, 1, 1);
    set_bits(&mut p, 8, 12, fixed_round_u(min_lod, 8) as u64);
    set_bits(&mut p, 20, 12, fixed_round_u(max_lod, 8) as u64);
    set_bits(&mut p, 48, 3, wrap_s as u64);
    set_bits(&mut p, 51, 3, wrap_t as u64);
    set_bits(&mut p, 54, 3, wrap_r as u64);
    p
}

/// Pack a texture shader state (24 bytes, V3D 4.2) for a 2D UIF texture.
#[allow(clippy::too_many_arguments)]
pub fn texture_shader_state(
    base_pointer: u32,
    width: u16,
    height: u16,
    depth: u16,
    texture_type: u8,
    swizzle_r: u8,
    swizzle_g: u8,
    swizzle_b: u8,
    swizzle_a: u8,
    array_stride_64: u32,
    flip_x: bool,
    flip_y: bool,
    flip_s_and_t: bool,
    srgb: bool,
    ahdr: bool,
    reverse_border: bool,
    uif_xor: bool,
) -> [u8; 24] {
    let mut p = [0u8; 24];
    assert_eq!(base_pointer & 0x3F, 0, "texture base must be 64-byte aligned");
    let flags = (flip_x as u32)
        | ((flip_y as u32) << 1)
        | ((flip_s_and_t as u32) << 2)
        | ((srgb as u32) << 3)
        | ((ahdr as u32) << 4)
        | ((reverse_border as u32) << 5);
    set_bits(&mut p, 0, 32, base_pointer as u64);
    set_bits(&mut p, 0, 6, flags as u64);
    set_bits(&mut p, 32, 26, array_stride_64 as u64);
    set_bits(&mut p, 58, 14, width as u64);
    set_bits(&mut p, 72, 14, height as u64);
    set_bits(&mut p, 86, 14, depth as u64);
    set_bits(&mut p, 100, 7, texture_type as u64);
    set_bits(&mut p, 107, 1, 1);
    set_bits(&mut p, 108, 3, swizzle_r as u64);
    set_bits(&mut p, 111, 3, swizzle_g as u64);
    set_bits(&mut p, 114, 3, swizzle_b as u64);
    set_bits(&mut p, 117, 3, swizzle_a as u64);
    set_bits(&mut p, 132, 1, uif_xor as u64);
    set_bits(&mut p, 134, 1, 1);
    p
}

/// One draw call in a binning command list (fullscreen triangle plus a
/// per-draw shader state record and clip rectangle).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BclDraw {
    pub clip_left: u16,
    pub clip_bottom: u16,
    pub clip_width: u16,
    pub clip_height: u16,
    pub shader_state_gpu_va: u32,
    pub attribute_count: u8,
    pub primitive_mode: u8,
    pub vertex_first: u32,
    pub vertex_count: u32,
    pub blending: bool,
}

/// Binning command list configuration.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BclConfig {
    pub width: u16,
    pub height: u16,
    /// Number of 16-vertex batches cached in the VCM (2..=4).
    pub vcm_batches: u8,
    pub draws: Vec<BclDraw>,
}

/// Build a complete BCL byte stream: binning mode, cache flush, draws, flush.
pub fn build_bcl(cfg: &BclConfig) -> Result<Vec<u8>> {
    if cfg.width == 0 || cfg.height == 0 {
        return Err("v3d_cl: invalid binning dimensions");
    }
    let mut w = ClWriter::with_capacity(64 + cfg.draws.len() * 80);
    w.tile_binning_mode_cfg(
        cfg.width,
        cfg.height,
        1,
        INTERNAL_BPP_32,
        false,
        false,
        TILE_ALLOCATION_BLOCK_SIZE_64B,
        TILE_ALLOCATION_INITIAL_BLOCK_SIZE_64B,
    );
    w.flush_vcd_cache();
    w.occlusion_query_counter(0);
    w.start_tile_binning();
    w.vcm_cache_size(cfg.vcm_batches.clamp(2, 4), cfg.vcm_batches.clamp(2, 4));
    let half_w = f32::from(cfg.width) * 0.5;
    let half_h = f32::from(cfg.height) * 0.5;
    w.viewport_offset(0, half_w, 0, half_h);
    w.clipper_xy_scaling(half_w * 256.0, half_h * 256.0);
    w.clipper_z_scale_and_offset(1.0, 0.0);
    w.clipper_z_min_max(0.0, 1.0);
    for draw in &cfg.draws {
        if draw.clip_width == 0 || draw.clip_height == 0 || draw.vertex_count == 0 {
            continue;
        }
        if draw.attribute_count == 0 || draw.attribute_count > 16 {
            return Err("v3d_cl: invalid attribute count");
        }
        w.clip_window(draw.clip_left, draw.clip_bottom, draw.clip_width, draw.clip_height);
        w.cfg_bits(
            true,
            true,
            true,
            false,
            0,
            0,
            false,
            COMPARE_ALWAYS,
            false,
            false,
            false,
            false,
            draw.blending,
            false,
            false,
        );
        if draw.blending {
            w.blend_enables(1);
            w.blend_cfg(
                1,
                BLEND_MODE_ADD,
                BLEND_SRC_ALPHA,
                BLEND_INV_SRC_ALPHA,
                BLEND_MODE_ADD,
                BLEND_ONE,
                BLEND_INV_SRC_ALPHA,
            );
        }
        w.color_write_masks(0);
        w.gl_shader_state(draw.shader_state_gpu_va, draw.attribute_count);
        w.vertex_array_prims(draw.primitive_mode, draw.vertex_first, draw.vertex_count);
    }
    w.flush();
    Ok(w.into_bytes())
}
