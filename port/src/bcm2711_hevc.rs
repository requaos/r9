//! Broadcom BCM2711 H.265/HEVC (rpivid/Argon) two-phase stateless hardware decoder.

use crate::Result;

pub const RPIVID_BASE: usize = 0xFEB1_0000;
pub const RPIVID_INTC_BASE: usize = 0xFEB1_0000;
pub const RPIVID_ARGON_BASE: usize = 0xFEB0_0000;

// Interrupt controller registers (HevcBlock::Intc).
pub const IC_STATUS: usize = 0x00;
pub const IC_ENABLE: usize = 0x04;
pub const IC_ACK: usize = 0x08;
pub const IC_IRQ_PHASE1: u32 = 1 << 0;
pub const IC_IRQ_PHASE2: u32 = 1 << 1;
pub const IC_IRQ_ALL: u32 = IC_IRQ_PHASE1 | IC_IRQ_PHASE2;

// Phase-1 (CABAC / bitstream) registers (HevcBlock::Argon).
pub const RPI_SPS0: usize = 0x0000;
pub const RPI_SPS1: usize = 0x0004;
pub const RPI_PPS: usize = 0x0008;
pub const RPI_SLICE: usize = 0x000C;
pub const RPI_TILESTART: usize = 0x0010;
pub const RPI_TILEEND: usize = 0x0014;
pub const RPI_SLICESTART: usize = 0x0018;
pub const RPI_MODE: usize = 0x001C;
pub const RPI_QP: usize = 0x0030;
pub const RPI_CONTROL: usize = 0x0034;
pub const RPI_STATUS: usize = 0x0038;
pub const RPI_VERSION: usize = 0x003C;
pub const RPI_BFBASE: usize = 0x0040;
pub const RPI_BFNUM: usize = 0x0044;
pub const RPI_BFCONTROL: usize = 0x0048;
pub const RPI_BFSTATUS: usize = 0x004C;
pub const RPI_PUWBASE: usize = 0x0050;
pub const RPI_PUWSTRIDE: usize = 0x0054;
pub const RPI_COEFFWBASE: usize = 0x0058;
pub const RPI_COEFFWSTRIDE: usize = 0x005C;
pub const RPI_SLICECMDS: usize = 0x0060;
pub const RPI_BEGINTILEEND: usize = 0x0064;
pub const RPI_TRANSFER: usize = 0x0068;
pub const RPI_CFBASE: usize = 0x006C;
pub const RPI_CFNUM: usize = 0x0070;
pub const RPI_CFSTATUS: usize = 0x0074;

pub const RPI_CTRL_PHASE1_START: u32 = 1 << 0;
pub const RPI_CTRL_RESET: u32 = 1 << 1;
pub const RPI_BFCONTROL_ENABLE: u32 = 1 << 0;
pub const RPI_BFCONTROL_OFFSET_SHIFT: u32 = 8;

// Phase-2 (reconstruction / deblocking) registers (HevcBlock::Argon).
pub const RPI_PURBASE: usize = 0x8000;
pub const RPI_PURSTRIDE: usize = 0x8004;
pub const RPI_COEFFRBASE: usize = 0x8008;
pub const RPI_COEFFRSTRIDE: usize = 0x800C;
pub const RPI_NUMROWS: usize = 0x8010;
pub const RPI_CONFIG2: usize = 0x8014;
pub const RPI_OUTYBASE: usize = 0x8018;
pub const RPI_OUTYSTRIDE: usize = 0x801C;
pub const RPI_OUTCBASE: usize = 0x8020;
pub const RPI_OUTCSTRIDE: usize = 0x8024;
pub const RPI_STATUS2: usize = 0x8028;
pub const RPI_FRAMESIZE: usize = 0x802C;
pub const RPI_MVBASE: usize = 0x8030;
pub const RPI_COLBASE: usize = 0x8034;
pub const RPI_CURRPOC: usize = 0x8038;
pub const RPI_REF_YBASE_0: usize = 0x8040;
pub const RPI_REF_CBASE_0: usize = 0x8080;
pub const RPI_REF_POC_0: usize = 0x80C0;

pub const RPI_STATUS2_RECON_START: u32 = 1 << 0;
pub const RPI_CONFIG2_10BIT: u32 = 1 << 0;
pub const RPI_CONFIG2_SAND128: u32 = 1 << 1;
pub const RPI_CONFIG2_STRIDE_SHIFT: u32 = 8;

pub const MAX_REF_PICS: usize = 16;
pub const DMA_ALIGN: u64 = 64;
pub const DMA_ADDR_SHIFT: u32 = 6;
pub const DMA_MAX_ADDR: u64 = (u32::MAX as u64) << DMA_ADDR_SHIFT;

pub const SAND128_COL_WIDTH: u32 = 128;
pub const SAND128_HEIGHT_ALIGN: u32 = 64;
pub const SAND128_STRIDE_UNIT: u32 = 16;
pub const MAX_FRAME_DIM: u32 = 4096;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HevcBlock {
    Argon,
    Intc,
}

pub trait HevcRegs {
    fn read32(&self, block: HevcBlock, off: usize) -> u32;
    fn write32(&self, block: HevcBlock, off: usize, val: u32);
}

impl<T: HevcRegs + ?Sized> HevcRegs for &T {
    fn read32(&self, block: HevcBlock, off: usize) -> u32 {
        (**self).read32(block, off)
    }

    fn write32(&self, block: HevcBlock, off: usize, val: u32) {
        (**self).write32(block, off, val);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmaBuf {
    pub dma_addr: u64,
    pub len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HevcBuf {
    Bitstream,
    CmdFifo,
    Pu,
    Coeff,
    ReconY,
    ReconC,
    RefY(u8),
    RefC(u8),
}

pub trait HevcDma {
    fn buf(&self, kind: HevcBuf) -> DmaBuf;
    fn sync_for_device(&mut self, kind: HevcBuf, offset: usize, len: usize);
    fn sync_for_cpu(&mut self, kind: HevcBuf, offset: usize, len: usize);
}

pub fn encode_dma_addr(addr: u64) -> Result<u32> {
    if addr & (DMA_ALIGN - 1) != 0 {
        return Err("bcm2711-hevc: dma address not 64-byte aligned");
    }
    if addr > DMA_MAX_ADDR {
        return Err("bcm2711-hevc: dma address out of range");
    }
    Ok((addr >> DMA_ADDR_SHIFT) as u32)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpsParams {
    pub log2_min_luma_cb_size_minus3: u8,
    pub log2_diff_max_min_luma_cb_size: u8,
    pub log2_min_luma_tb_size_minus2: u8,
    pub log2_diff_max_min_luma_tb_size: u8,
    pub max_transform_hierarchy_depth_inter: u8,
    pub max_transform_hierarchy_depth_intra: u8,
    pub bit_depth_luma_minus8: u8,
    pub bit_depth_chroma_minus8: u8,
    pub pcm_enabled: bool,
    pub amp_enabled: bool,
    pub sao_enabled: bool,
    pub temporal_mvp_enabled: bool,
    pub strong_intra_smoothing_enabled: bool,
    pub scaling_list_enabled: bool,
    pub chroma_format_idc: u8,
    pub pic_width_in_luma_samples: u16,
    pub pic_height_in_luma_samples: u16,
    pub log2_max_pic_order_cnt_lsb_minus4: u8,
    pub separate_colour_plane: bool,
}

impl SpsParams {
    pub fn pack_sps0(&self) -> Result<u32> {
        if self.log2_min_luma_cb_size_minus3 > 3
            || self.log2_diff_max_min_luma_cb_size > 3
            || self.log2_min_luma_tb_size_minus2 > 3
            || self.log2_diff_max_min_luma_tb_size > 3
            || self.max_transform_hierarchy_depth_inter > 7
            || self.max_transform_hierarchy_depth_intra > 7
            || self.bit_depth_luma_minus8 > 3
            || self.bit_depth_chroma_minus8 > 3
            || self.chroma_format_idc > 3
        {
            return Err("bcm2711-hevc: sps0 field out of range");
        }
        let mut reg = 0u32;
        reg |= u32::from(self.log2_min_luma_cb_size_minus3);
        reg |= u32::from(self.log2_diff_max_min_luma_cb_size) << 2;
        reg |= u32::from(self.log2_min_luma_tb_size_minus2) << 4;
        reg |= u32::from(self.log2_diff_max_min_luma_tb_size) << 6;
        reg |= u32::from(self.max_transform_hierarchy_depth_inter) << 8;
        reg |= u32::from(self.max_transform_hierarchy_depth_intra) << 11;
        reg |= u32::from(self.bit_depth_luma_minus8) << 14;
        reg |= u32::from(self.bit_depth_chroma_minus8) << 16;
        reg |= u32::from(self.pcm_enabled) << 18;
        reg |= u32::from(self.amp_enabled) << 19;
        reg |= u32::from(self.sao_enabled) << 20;
        reg |= u32::from(self.temporal_mvp_enabled) << 21;
        reg |= u32::from(self.strong_intra_smoothing_enabled) << 22;
        reg |= u32::from(self.scaling_list_enabled) << 23;
        reg |= u32::from(self.chroma_format_idc) << 24;
        Ok(reg)
    }

    pub fn pack_sps1(&self) -> Result<u32> {
        let w = u32::from(self.pic_width_in_luma_samples);
        let h = u32::from(self.pic_height_in_luma_samples);
        if w == 0 || w > MAX_FRAME_DIM || h == 0 || h > MAX_FRAME_DIM {
            return Err("bcm2711-hevc: sps1 dimensions out of range");
        }
        if self.log2_max_pic_order_cnt_lsb_minus4 > 12 {
            return Err("bcm2711-hevc: sps1 poc lsb out of range");
        }
        let mut reg = 0u32;
        reg |= w & 0x1FFF;
        reg |= (h & 0x1FFF) << 13;
        reg |= u32::from(self.log2_max_pic_order_cnt_lsb_minus4) << 26;
        reg |= u32::from(self.separate_colour_plane) << 30;
        Ok(reg)
    }

    pub fn pack(&self) -> Result<(u32, u32)> {
        Ok((self.pack_sps0()?, self.pack_sps1()?))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PpsParams {
    pub sign_data_hiding_enabled: bool,
    pub cabac_init_present: bool,
    pub constrained_intra_pred: bool,
    pub transform_skip_enabled: bool,
    pub cu_qp_delta_enabled: bool,
    pub diff_cu_qp_delta_depth: u8,
    pub slice_chroma_qp_offsets_present: bool,
    pub weighted_pred: bool,
    pub weighted_bipred: bool,
    pub transquant_bypass_enabled: bool,
    pub tiles_enabled: bool,
    pub entropy_coding_sync_enabled: bool,
    pub loop_filter_across_slices_enabled: bool,
    pub deblocking_filter_control_present: bool,
    pub deblocking_filter_override_enabled: bool,
    pub deblocking_filter_disabled: bool,
    pub lists_modification_present: bool,
    pub slice_header_extension_present: bool,
    pub init_qp_minus26: i8,
    pub num_extra_slice_header_bits: u8,
}

impl PpsParams {
    pub fn pack_pps(&self) -> Result<u32> {
        if self.diff_cu_qp_delta_depth > 3 || self.num_extra_slice_header_bits > 7 {
            return Err("bcm2711-hevc: pps field out of range");
        }
        if !(-26..=25).contains(&self.init_qp_minus26) {
            return Err("bcm2711-hevc: pps init_qp_minus26 out of range");
        }
        let mut reg = 0u32;
        reg |= u32::from(self.sign_data_hiding_enabled);
        reg |= u32::from(self.cabac_init_present) << 1;
        reg |= u32::from(self.constrained_intra_pred) << 2;
        reg |= u32::from(self.transform_skip_enabled) << 3;
        reg |= u32::from(self.cu_qp_delta_enabled) << 4;
        reg |= u32::from(self.diff_cu_qp_delta_depth) << 5;
        reg |= u32::from(self.slice_chroma_qp_offsets_present) << 7;
        reg |= u32::from(self.weighted_pred) << 8;
        reg |= u32::from(self.weighted_bipred) << 9;
        reg |= u32::from(self.transquant_bypass_enabled) << 10;
        reg |= u32::from(self.tiles_enabled) << 11;
        reg |= u32::from(self.entropy_coding_sync_enabled) << 12;
        reg |= u32::from(self.loop_filter_across_slices_enabled) << 13;
        reg |= u32::from(self.deblocking_filter_control_present) << 14;
        reg |= u32::from(self.deblocking_filter_override_enabled) << 15;
        reg |= u32::from(self.deblocking_filter_disabled) << 16;
        reg |= u32::from(self.lists_modification_present) << 17;
        reg |= u32::from(self.slice_header_extension_present) << 18;
        reg |= ((i32::from(self.init_qp_minus26) as u32) & 0x7F) << 19;
        reg |= u32::from(self.num_extra_slice_header_bits) << 26;
        Ok(reg)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum SliceType {
    B = 0,
    P = 1,
    I = 2,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SliceParams {
    pub slice_type: SliceType,
    pub dependent_slice_segment: bool,
    pub sao_luma: bool,
    pub sao_chroma: bool,
    pub cabac_init: bool,
    pub mvd_l1_zero: bool,
    pub collocated_from_l0: bool,
    pub temporal_mvp_enabled: bool,
    pub deblocking_filter_disabled: bool,
    pub loop_filter_across_slices_enabled: bool,
    pub num_ref_idx_l0_active_minus1: u8,
    pub num_ref_idx_l1_active_minus1: u8,
    pub five_minus_max_num_merge_cand: u8,
    pub slice_qp_delta: i8,
}

impl SliceParams {
    pub fn pack_slice(&self) -> Result<u32> {
        if self.num_ref_idx_l0_active_minus1 > 15
            || self.num_ref_idx_l1_active_minus1 > 15
            || self.five_minus_max_num_merge_cand > 4
        {
            return Err("bcm2711-hevc: slice field out of range");
        }
        if !(-64..=63).contains(&self.slice_qp_delta) {
            return Err("bcm2711-hevc: slice qp delta out of range");
        }
        let mut reg = u32::from(self.slice_type as u8);
        reg |= u32::from(self.dependent_slice_segment) << 2;
        reg |= u32::from(self.sao_luma) << 3;
        reg |= u32::from(self.sao_chroma) << 4;
        reg |= u32::from(self.cabac_init) << 5;
        reg |= u32::from(self.mvd_l1_zero) << 6;
        reg |= u32::from(self.collocated_from_l0) << 7;
        reg |= u32::from(self.temporal_mvp_enabled) << 8;
        reg |= u32::from(self.deblocking_filter_disabled) << 9;
        reg |= u32::from(self.loop_filter_across_slices_enabled) << 10;
        reg |= u32::from(self.num_ref_idx_l0_active_minus1) << 11;
        reg |= u32::from(self.num_ref_idx_l1_active_minus1) << 15;
        reg |= u32::from(self.five_minus_max_num_merge_cand) << 19;
        reg |= ((i32::from(self.slice_qp_delta) as u32) & 0x7F) << 22;
        Ok(reg)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Sand128Geometry {
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub aligned_height: u32,
    pub num_cols: u32,
    pub y_col_stride_bytes: u32,
    pub c_col_stride_bytes: u32,
    pub y_stride_reg: u32,
    pub c_stride_reg: u32,
    pub y_buf_size: usize,
    pub c_buf_size: usize,
}

impl Sand128Geometry {
    pub fn compute(width: u32, height: u32, bit_depth: u8) -> Result<Self> {
        if width == 0 || width > MAX_FRAME_DIM || height == 0 || height > MAX_FRAME_DIM {
            return Err("bcm2711-hevc: frame dimensions out of range");
        }
        let row_bytes = match bit_depth {
            8 => width,
            // 10-bit Sand128 packs 3 samples into 4 bytes (32 bits).
            10 => width.div_ceil(3) * 4,
            _ => return Err("bcm2711-hevc: unsupported bit depth"),
        };
        let aligned_height = height.div_ceil(SAND128_HEIGHT_ALIGN) * SAND128_HEIGHT_ALIGN;
        let num_cols = row_bytes.div_ceil(SAND128_COL_WIDTH);
        let y_col_stride_bytes = aligned_height * SAND128_COL_WIDTH;
        let c_col_stride_bytes = (aligned_height / 2) * SAND128_COL_WIDTH;
        let y_stride_reg = y_col_stride_bytes / SAND128_STRIDE_UNIT;
        let c_stride_reg = c_col_stride_bytes / SAND128_STRIDE_UNIT;
        let y_buf_size = (num_cols as usize)
            .checked_mul(y_col_stride_bytes as usize)
            .ok_or("bcm2711-hevc: y buffer size overflow")?;
        let c_buf_size = (num_cols as usize)
            .checked_mul(c_col_stride_bytes as usize)
            .ok_or("bcm2711-hevc: c buffer size overflow")?;
        Ok(Self {
            width,
            height,
            bit_depth,
            aligned_height,
            num_cols,
            y_col_stride_bytes,
            c_col_stride_bytes,
            y_stride_reg,
            c_stride_reg,
            y_buf_size,
            c_buf_size,
        })
    }

    pub fn luma_byte_offset(&self, x_byte: u32, y: u32) -> Result<usize> {
        let row_bytes = self.num_cols * SAND128_COL_WIDTH;
        if x_byte >= row_bytes || y >= self.aligned_height {
            return Err("bcm2711-hevc: sand128 coordinates out of bounds");
        }
        let col = x_byte / SAND128_COL_WIDTH;
        let x_in_col = x_byte % SAND128_COL_WIDTH;
        Ok((col as usize) * (self.y_col_stride_bytes as usize)
            + (y as usize) * (SAND128_COL_WIDTH as usize)
            + (x_in_col as usize))
    }
}

pub const fn pack_framesize(width: u32, height: u32) -> u32 {
    (width & 0xFFFF) | ((height & 0xFFFF) << 16)
}

pub const fn pack_config2(bit_depth: u8, y_stride_reg: u32) -> u32 {
    let mut reg = RPI_CONFIG2_SAND128 | ((y_stride_reg & 0xFFFF) << RPI_CONFIG2_STRIDE_SHIFT);
    if bit_depth > 8 {
        reg |= RPI_CONFIG2_10BIT;
    }
    reg
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Phase1Job {
    pub sps: SpsParams,
    pub pps: PpsParams,
    pub slice: SliceParams,
    pub bitstream_offset: usize,
    pub bitstream_len: usize,
    pub cmd_words: usize,
    pub pu_stride: u32,
    pub coeff_stride: u32,
    pub max_polls: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Phase1Result {
    pub irq_mask: u32,
    pub status: u32,
    pub bf_status: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RefPic {
    pub slot: u8,
    pub y_addr: u64,
    pub c_addr: u64,
    pub poc: i32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Phase2Job<'a> {
    pub width: u32,
    pub height: u32,
    pub bit_depth: u8,
    pub ctu_size: u32,
    pub curr_poc: i32,
    pub pu_stride: u32,
    pub coeff_stride: u32,
    pub refs: &'a [RefPic],
    pub max_polls: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Phase2Result {
    pub irq_mask: u32,
    pub status2: u32,
    pub geometry: Sand128Geometry,
}

pub struct Bcm2711Hevc<R: HevcRegs, D: HevcDma> {
    regs: R,
    dma: D,
}

impl<R: HevcRegs, D: HevcDma> Bcm2711Hevc<R, D> {
    pub const fn new(regs: R, dma: D) -> Self {
        Self { regs, dma }
    }

    pub const fn regs(&self) -> &R {
        &self.regs
    }

    pub const fn dma(&self) -> &D {
        &self.dma
    }

    pub const fn dma_mut(&mut self) -> &mut D {
        &mut self.dma
    }

    pub fn init(&self) -> u32 {
        self.regs.write32(HevcBlock::Intc, IC_ENABLE, 0);
        self.regs.write32(HevcBlock::Intc, IC_ACK, IC_IRQ_ALL);
        self.regs.write32(HevcBlock::Intc, IC_ENABLE, IC_IRQ_ALL);
        self.regs.read32(HevcBlock::Argon, RPI_VERSION)
    }

    pub fn enable_irqs(&self, mask: u32) {
        self.regs.write32(HevcBlock::Intc, IC_ENABLE, mask & IC_IRQ_ALL);
    }

    pub fn disable_irqs(&self) {
        self.regs.write32(HevcBlock::Intc, IC_ENABLE, 0);
    }

    pub fn irq_status(&self) -> u32 {
        self.regs.read32(HevcBlock::Intc, IC_STATUS)
    }

    pub fn ack_irqs(&self, mask: u32) {
        self.regs.write32(HevcBlock::Intc, IC_ACK, mask);
    }

    pub fn poll_irq(&self, mask: u32, max_polls: usize, err_msg: &'static str) -> Result<u32> {
        for _ in 0..max_polls {
            let pending = self.regs.read32(HevcBlock::Intc, IC_STATUS) & mask;
            if pending != 0 {
                self.regs.write32(HevcBlock::Intc, IC_ACK, pending);
                return Ok(pending);
            }
        }
        Err(err_msg)
    }

    pub fn submit_phase1(&mut self, job: &Phase1Job) -> Result<Phase1Result> {
        if job.bitstream_len == 0 {
            return Err("bcm2711-hevc: empty bitstream");
        }
        let bs_buf = self.dma.buf(HevcBuf::Bitstream);
        let bs_end = job
            .bitstream_offset
            .checked_add(job.bitstream_len)
            .ok_or("bcm2711-hevc: bitstream range overflow")?;
        if bs_end > bs_buf.len {
            return Err("bcm2711-hevc: bitstream exceeds dma buffer");
        }

        let pu_buf = self.dma.buf(HevcBuf::Pu);
        let coeff_buf = self.dma.buf(HevcBuf::Coeff);
        if pu_buf.len == 0 || coeff_buf.len == 0 {
            return Err("bcm2711-hevc: missing phase1 output buffer");
        }

        let bs_abs = bs_buf
            .dma_addr
            .checked_add(job.bitstream_offset as u64)
            .ok_or("bcm2711-hevc: bitstream dma address overflow")?;
        let bs_aligned = bs_abs & !(DMA_ALIGN - 1);
        let bs_skip = (bs_abs & (DMA_ALIGN - 1)) as u32;
        let bf_base = encode_dma_addr(bs_aligned)?;
        let pu_base = encode_dma_addr(pu_buf.dma_addr)?;
        let coeff_base = encode_dma_addr(coeff_buf.dma_addr)?;

        let cf_base = if job.cmd_words > 0 {
            let cmd_buf = self.dma.buf(HevcBuf::CmdFifo);
            let cmd_bytes = job
                .cmd_words
                .checked_mul(4)
                .ok_or("bcm2711-hevc: cmd fifo size overflow")?;
            if cmd_bytes > cmd_buf.len {
                return Err("bcm2711-hevc: cmd fifo exceeds dma buffer");
            }
            Some((encode_dma_addr(cmd_buf.dma_addr)?, cmd_bytes))
        } else {
            None
        };

        let (sps0, sps1) = job.sps.pack()?;
        let pps = job.pps.pack_pps()?;
        let slice = job.slice.pack_slice()?;

        self.dma.sync_for_device(HevcBuf::Bitstream, job.bitstream_offset, job.bitstream_len);
        if let Some((_, cmd_bytes)) = cf_base {
            self.dma.sync_for_device(HevcBuf::CmdFifo, 0, cmd_bytes);
        }
        self.dma.sync_for_device(HevcBuf::Pu, 0, pu_buf.len);
        self.dma.sync_for_device(HevcBuf::Coeff, 0, coeff_buf.len);

        self.regs.write32(HevcBlock::Argon, RPI_SPS0, sps0);
        self.regs.write32(HevcBlock::Argon, RPI_SPS1, sps1);
        self.regs.write32(HevcBlock::Argon, RPI_PPS, pps);
        self.regs.write32(HevcBlock::Argon, RPI_SLICE, slice);
        self.regs.write32(HevcBlock::Argon, RPI_BFBASE, bf_base);
        self.regs.write32(HevcBlock::Argon, RPI_BFNUM, job.bitstream_len as u32);
        self.regs.write32(
            HevcBlock::Argon,
            RPI_BFCONTROL,
            RPI_BFCONTROL_ENABLE | (bs_skip << RPI_BFCONTROL_OFFSET_SHIFT),
        );
        self.regs.write32(HevcBlock::Argon, RPI_PUWBASE, pu_base);
        self.regs.write32(HevcBlock::Argon, RPI_PUWSTRIDE, job.pu_stride);
        self.regs.write32(HevcBlock::Argon, RPI_COEFFWBASE, coeff_base);
        self.regs.write32(HevcBlock::Argon, RPI_COEFFWSTRIDE, job.coeff_stride);
        if let Some((base, _)) = cf_base {
            self.regs.write32(HevcBlock::Argon, RPI_CFBASE, base);
            self.regs.write32(HevcBlock::Argon, RPI_CFNUM, job.cmd_words as u32);
        }
        self.regs.write32(HevcBlock::Argon, RPI_CONTROL, RPI_CTRL_PHASE1_START);

        let irq_mask =
            self.poll_irq(IC_IRQ_PHASE1, job.max_polls, "bcm2711-hevc: phase1 timeout")?;
        let status = self.regs.read32(HevcBlock::Argon, RPI_STATUS);
        let bf_status = self.regs.read32(HevcBlock::Argon, RPI_BFSTATUS);

        self.dma.sync_for_cpu(HevcBuf::Pu, 0, pu_buf.len);
        self.dma.sync_for_cpu(HevcBuf::Coeff, 0, coeff_buf.len);

        Ok(Phase1Result { irq_mask, status, bf_status })
    }

    pub fn submit_phase2(&mut self, job: &Phase2Job<'_>) -> Result<Phase2Result> {
        if !matches!(job.ctu_size, 16 | 32 | 64) {
            return Err("bcm2711-hevc: invalid ctu size");
        }
        if job.refs.len() > MAX_REF_PICS {
            return Err("bcm2711-hevc: too many reference pictures");
        }
        let geom = Sand128Geometry::compute(job.width, job.height, job.bit_depth)?;

        let pu_buf = self.dma.buf(HevcBuf::Pu);
        let coeff_buf = self.dma.buf(HevcBuf::Coeff);
        let recon_y = self.dma.buf(HevcBuf::ReconY);
        let recon_c = self.dma.buf(HevcBuf::ReconC);
        if pu_buf.len == 0 || coeff_buf.len == 0 {
            return Err("bcm2711-hevc: missing phase2 input buffer");
        }
        if recon_y.len < geom.y_buf_size || recon_c.len < geom.c_buf_size {
            return Err("bcm2711-hevc: recon buffer smaller than sand128 geometry");
        }

        let pu_base = encode_dma_addr(pu_buf.dma_addr)?;
        let coeff_base = encode_dma_addr(coeff_buf.dma_addr)?;
        let out_y_base = encode_dma_addr(recon_y.dma_addr)?;
        let out_c_base = encode_dma_addr(recon_c.dma_addr)?;

        for r in job.refs {
            if usize::from(r.slot) >= MAX_REF_PICS {
                return Err("bcm2711-hevc: reference slot out of range");
            }
            encode_dma_addr(r.y_addr)?;
            encode_dma_addr(r.c_addr)?;
        }

        self.dma.sync_for_device(HevcBuf::Pu, 0, pu_buf.len);
        self.dma.sync_for_device(HevcBuf::Coeff, 0, coeff_buf.len);
        self.dma.sync_for_device(HevcBuf::ReconY, 0, geom.y_buf_size);
        self.dma.sync_for_device(HevcBuf::ReconC, 0, geom.c_buf_size);

        self.regs.write32(HevcBlock::Argon, RPI_PURBASE, pu_base);
        self.regs.write32(HevcBlock::Argon, RPI_PURSTRIDE, job.pu_stride);
        self.regs.write32(HevcBlock::Argon, RPI_COEFFRBASE, coeff_base);
        self.regs.write32(HevcBlock::Argon, RPI_COEFFRSTRIDE, job.coeff_stride);
        self.regs.write32(HevcBlock::Argon, RPI_FRAMESIZE, pack_framesize(job.width, job.height));
        self.regs.write32(HevcBlock::Argon, RPI_NUMROWS, job.height.div_ceil(job.ctu_size));
        self.regs.write32(
            HevcBlock::Argon,
            RPI_CONFIG2,
            pack_config2(job.bit_depth, geom.y_stride_reg),
        );
        self.regs.write32(HevcBlock::Argon, RPI_OUTYBASE, out_y_base);
        self.regs.write32(HevcBlock::Argon, RPI_OUTYSTRIDE, geom.y_stride_reg);
        self.regs.write32(HevcBlock::Argon, RPI_OUTCBASE, out_c_base);
        self.regs.write32(HevcBlock::Argon, RPI_OUTCSTRIDE, geom.c_stride_reg);
        self.regs.write32(HevcBlock::Argon, RPI_CURRPOC, job.curr_poc as u32);

        for r in job.refs {
            let slot_off = usize::from(r.slot) * 4;
            let ry = encode_dma_addr(r.y_addr)?;
            let rc = encode_dma_addr(r.c_addr)?;
            self.regs.write32(HevcBlock::Argon, RPI_REF_YBASE_0 + slot_off, ry);
            self.regs.write32(HevcBlock::Argon, RPI_REF_CBASE_0 + slot_off, rc);
            self.regs.write32(HevcBlock::Argon, RPI_REF_POC_0 + slot_off, r.poc as u32);
        }

        self.regs.write32(HevcBlock::Argon, RPI_STATUS2, RPI_STATUS2_RECON_START);

        let irq_mask =
            self.poll_irq(IC_IRQ_PHASE2, job.max_polls, "bcm2711-hevc: phase2 timeout")?;
        let status2 = self.regs.read32(HevcBlock::Argon, RPI_STATUS2);

        self.dma.sync_for_cpu(HevcBuf::ReconY, 0, geom.y_buf_size);
        self.dma.sync_for_cpu(HevcBuf::ReconC, 0, geom.c_buf_size);

        Ok(Phase2Result { irq_mask, status2, geometry: geom })
    }
}

// ---------------------------------------------------------------------------
// HEVC Annex-B NAL unit scanner
// ---------------------------------------------------------------------------

pub const NAL_TRAIL_N: u8 = 0;
pub const NAL_TRAIL_R: u8 = 1;
pub const NAL_IDR_W_RADL: u8 = 19;
pub const NAL_IDR_N_LP: u8 = 20;
pub const NAL_VPS: u8 = 32;
pub const NAL_SPS: u8 = 33;
pub const NAL_PPS: u8 = 34;
pub const NAL_AUD: u8 = 35;
pub const NAL_PREFIX_SEI: u8 = 39;
pub const NAL_SUFFIX_SEI: u8 = 40;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NalUnitType {
    TrailN,
    TrailR,
    IdrWRadl,
    IdrNLp,
    Vps,
    Sps,
    Pps,
    Aud,
    PrefixSei,
    SuffixSei,
    Other(u8),
}

impl NalUnitType {
    pub const fn from_code(code: u8) -> Self {
        match code {
            NAL_TRAIL_N => Self::TrailN,
            NAL_TRAIL_R => Self::TrailR,
            NAL_IDR_W_RADL => Self::IdrWRadl,
            NAL_IDR_N_LP => Self::IdrNLp,
            NAL_VPS => Self::Vps,
            NAL_SPS => Self::Sps,
            NAL_PPS => Self::Pps,
            NAL_AUD => Self::Aud,
            NAL_PREFIX_SEI => Self::PrefixSei,
            NAL_SUFFIX_SEI => Self::SuffixSei,
            other => Self::Other(other),
        }
    }

    pub const fn code(self) -> u8 {
        match self {
            Self::TrailN => NAL_TRAIL_N,
            Self::TrailR => NAL_TRAIL_R,
            Self::IdrWRadl => NAL_IDR_W_RADL,
            Self::IdrNLp => NAL_IDR_N_LP,
            Self::Vps => NAL_VPS,
            Self::Sps => NAL_SPS,
            Self::Pps => NAL_PPS,
            Self::Aud => NAL_AUD,
            Self::PrefixSei => NAL_PREFIX_SEI,
            Self::SuffixSei => NAL_SUFFIX_SEI,
            Self::Other(code) => code,
        }
    }

    pub const fn is_idr(self) -> bool {
        matches!(self, Self::IdrWRadl | Self::IdrNLp)
    }

    pub const fn is_parameter_set(self) -> bool {
        matches!(self, Self::Vps | Self::Sps | Self::Pps)
    }

    pub const fn is_vcl(self) -> bool {
        self.code() < 32
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NalUnit<'a> {
    pub nal_type: NalUnitType,
    pub layer_id: u8,
    pub temporal_id_plus1: u8,
    pub start_code_len: usize,
    pub offset: usize,
    pub data: &'a [u8],
    pub payload: &'a [u8],
    pub remaining: &'a [u8],
}

fn find_start_code(data: &[u8], from: usize) -> Option<(usize, usize)> {
    if data.len() < from + 3 {
        return None;
    }
    let mut i = from;
    while i + 2 < data.len() {
        if data[i] == 0x00 && data[i + 1] == 0x00 {
            if data[i + 2] == 0x01 {
                return Some((i, 3));
            }
            if i + 3 < data.len() && data[i + 2] == 0x00 && data[i + 3] == 0x01 {
                return Some((i, 4));
            }
        }
        i += 1;
    }
    None
}

pub fn next_nal(bitstream: &[u8]) -> Option<NalUnit<'_>> {
    let mut cursor = 0;
    while let Some((sc_off, sc_len)) = find_start_code(bitstream, cursor) {
        let nal_start = sc_off + sc_len;
        let (nal_end, next_off) = match find_start_code(bitstream, nal_start) {
            Some((next_sc, _)) => (next_sc, next_sc),
            None => (bitstream.len(), bitstream.len()),
        };
        let data = &bitstream[nal_start..nal_end];
        if data.len() >= 2 && (data[0] & 0x80) == 0 {
            let code = (data[0] >> 1) & 0x3F;
            let layer_id = ((data[0] & 0x01) << 5) | ((data[1] >> 3) & 0x1F);
            let temporal_id_plus1 = data[1] & 0x07;
            return Some(NalUnit {
                nal_type: NalUnitType::from_code(code),
                layer_id,
                temporal_id_plus1,
                start_code_len: sc_len,
                offset: sc_off,
                data,
                payload: &data[2..],
                remaining: &bitstream[next_off..],
            });
        }
        cursor = next_off;
    }
    None
}

pub struct NalScanner<'a> {
    rest: &'a [u8],
}

impl<'a> Iterator for NalScanner<'a> {
    type Item = NalUnit<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        let nal = next_nal(self.rest)?;
        self.rest = nal.remaining;
        Some(nal)
    }
}

pub const fn scan_nals(bitstream: &[u8]) -> NalScanner<'_> {
    NalScanner { rest: bitstream }
}
