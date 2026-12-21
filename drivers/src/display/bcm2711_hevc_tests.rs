//! Unit tests for the BCM2711 H.265/HEVC (rpivid/Argon) hardware decoder driver.

use core::cell::{Cell, RefCell};
use std::collections::BTreeMap;

use crate::bcm2711_hevc::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum RegOp {
    Read(HevcBlock, usize),
    Write(HevcBlock, usize, u32),
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum DmaSyncOp {
    ForDevice(HevcBuf, usize, usize),
    ForCpu(HevcBuf, usize, usize),
}

struct MockRegs {
    argon: RefCell<BTreeMap<usize, u32>>,
    intc: RefCell<BTreeMap<usize, u32>>,
    ops: RefCell<Vec<RegOp>>,
    p1_delay: Cell<usize>,
    p2_delay: Cell<usize>,
    p1_armed: Cell<bool>,
    p2_armed: Cell<bool>,
    p1_timeout: Cell<bool>,
    p2_timeout: Cell<bool>,
}

impl MockRegs {
    fn new() -> Self {
        Self {
            argon: RefCell::new(BTreeMap::new()),
            intc: RefCell::new(BTreeMap::new()),
            ops: RefCell::new(Vec::new()),
            p1_delay: Cell::new(0),
            p2_delay: Cell::new(0),
            p1_armed: Cell::new(false),
            p2_armed: Cell::new(false),
            p1_timeout: Cell::new(false),
            p2_timeout: Cell::new(false),
        }
    }

    fn set(&self, block: HevcBlock, off: usize, val: u32) {
        match block {
            HevcBlock::Argon => {
                self.argon.borrow_mut().insert(off, val);
            }
            HevcBlock::Intc => {
                self.intc.borrow_mut().insert(off, val);
            }
        }
    }

    fn get(&self, block: HevcBlock, off: usize) -> u32 {
        match block {
            HevcBlock::Argon => *self.argon.borrow().get(&off).unwrap_or(&0),
            HevcBlock::Intc => *self.intc.borrow().get(&off).unwrap_or(&0),
        }
    }

    fn ops(&self) -> Vec<RegOp> {
        self.ops.borrow().clone()
    }
}

impl HevcRegs for MockRegs {
    fn read32(&self, block: HevcBlock, off: usize) -> u32 {
        self.ops.borrow_mut().push(RegOp::Read(block, off));
        if block == HevcBlock::Intc && off == IC_STATUS {
            let mut status = *self.intc.borrow().get(&IC_STATUS).unwrap_or(&0);
            if self.p1_armed.get() && !self.p1_timeout.get() {
                let d = self.p1_delay.get();
                if d == 0 {
                    status |= IC_IRQ_PHASE1;
                    self.intc.borrow_mut().insert(IC_STATUS, status);
                    self.p1_armed.set(false);
                } else {
                    self.p1_delay.set(d - 1);
                }
            }
            if self.p2_armed.get() && !self.p2_timeout.get() {
                let d = self.p2_delay.get();
                if d == 0 {
                    status |= IC_IRQ_PHASE2;
                    self.intc.borrow_mut().insert(IC_STATUS, status);
                    self.p2_armed.set(false);
                } else {
                    self.p2_delay.set(d - 1);
                }
            }
            return status;
        }
        self.get(block, off)
    }

    fn write32(&self, block: HevcBlock, off: usize, val: u32) {
        self.ops.borrow_mut().push(RegOp::Write(block, off, val));
        match block {
            HevcBlock::Argon => {
                self.argon.borrow_mut().insert(off, val);
                if off == RPI_CONTROL && (val & RPI_CTRL_PHASE1_START) != 0 {
                    self.p1_armed.set(true);
                }
                if off == RPI_STATUS2 && (val & RPI_STATUS2_RECON_START) != 0 {
                    self.p2_armed.set(true);
                }
            }
            HevcBlock::Intc => {
                self.intc.borrow_mut().insert(off, val);
                if off == IC_ACK {
                    let cur = *self.intc.borrow().get(&IC_STATUS).unwrap_or(&0);
                    self.intc.borrow_mut().insert(IC_STATUS, cur & !val);
                }
            }
        }
    }
}

struct MockDma {
    bitstream: DmaBuf,
    cmd_fifo: DmaBuf,
    pu: DmaBuf,
    coeff: DmaBuf,
    recon_y: DmaBuf,
    recon_c: DmaBuf,
    syncs: Vec<DmaSyncOp>,
}

impl MockDma {
    fn new_1080p() -> Self {
        Self {
            bitstream: DmaBuf { dma_addr: 0x1000_0000, len: 64 * 1024 },
            cmd_fifo: DmaBuf { dma_addr: 0x1010_0000, len: 16 * 1024 },
            pu: DmaBuf { dma_addr: 0x1020_0000, len: 256 * 1024 },
            coeff: DmaBuf { dma_addr: 0x1030_0000, len: 512 * 1024 },
            recon_y: DmaBuf { dma_addr: 0x2000_0000, len: 4 * 1024 * 1024 },
            recon_c: DmaBuf { dma_addr: 0x2080_0000, len: 2 * 1024 * 1024 },
            syncs: Vec::new(),
        }
    }
}

impl HevcDma for MockDma {
    fn buf(&self, kind: HevcBuf) -> DmaBuf {
        match kind {
            HevcBuf::Bitstream => self.bitstream,
            HevcBuf::CmdFifo => self.cmd_fifo,
            HevcBuf::Pu => self.pu,
            HevcBuf::Coeff => self.coeff,
            HevcBuf::ReconY => self.recon_y,
            HevcBuf::ReconC => self.recon_c,
            HevcBuf::RefY(_) | HevcBuf::RefC(_) => DmaBuf { dma_addr: 0, len: 0 },
        }
    }

    fn sync_for_device(&mut self, kind: HevcBuf, offset: usize, len: usize) {
        self.syncs.push(DmaSyncOp::ForDevice(kind, offset, len));
    }

    fn sync_for_cpu(&mut self, kind: HevcBuf, offset: usize, len: usize) {
        self.syncs.push(DmaSyncOp::ForCpu(kind, offset, len));
    }
}

fn sample_sps() -> SpsParams {
    SpsParams {
        log2_min_luma_cb_size_minus3: 0,
        log2_diff_max_min_luma_cb_size: 3,
        log2_min_luma_tb_size_minus2: 0,
        log2_diff_max_min_luma_tb_size: 3,
        max_transform_hierarchy_depth_inter: 2,
        max_transform_hierarchy_depth_intra: 2,
        bit_depth_luma_minus8: 0,
        bit_depth_chroma_minus8: 0,
        pcm_enabled: false,
        amp_enabled: true,
        sao_enabled: true,
        temporal_mvp_enabled: true,
        strong_intra_smoothing_enabled: true,
        scaling_list_enabled: false,
        chroma_format_idc: 1,
        pic_width_in_luma_samples: 1920,
        pic_height_in_luma_samples: 1080,
        log2_max_pic_order_cnt_lsb_minus4: 4,
        separate_colour_plane: false,
    }
}

fn sample_pps() -> PpsParams {
    PpsParams {
        sign_data_hiding_enabled: true,
        cabac_init_present: true,
        constrained_intra_pred: false,
        transform_skip_enabled: true,
        cu_qp_delta_enabled: true,
        diff_cu_qp_delta_depth: 1,
        slice_chroma_qp_offsets_present: true,
        weighted_pred: true,
        weighted_bipred: false,
        transquant_bypass_enabled: false,
        tiles_enabled: false,
        entropy_coding_sync_enabled: true,
        loop_filter_across_slices_enabled: true,
        deblocking_filter_control_present: true,
        deblocking_filter_override_enabled: false,
        deblocking_filter_disabled: false,
        lists_modification_present: true,
        slice_header_extension_present: false,
        init_qp_minus26: -6,
        num_extra_slice_header_bits: 0,
    }
}

fn sample_slice() -> SliceParams {
    SliceParams {
        slice_type: SliceType::P,
        dependent_slice_segment: false,
        sao_luma: true,
        sao_chroma: true,
        cabac_init: false,
        mvd_l1_zero: false,
        collocated_from_l0: true,
        temporal_mvp_enabled: true,
        deblocking_filter_disabled: false,
        loop_filter_across_slices_enabled: true,
        num_ref_idx_l0_active_minus1: 2,
        num_ref_idx_l1_active_minus1: 0,
        five_minus_max_num_merge_cand: 0,
        slice_qp_delta: -4,
    }
}

fn make_nal_hdr(nal_type: u8, layer_id: u8, temporal_id_plus1: u8) -> [u8; 2] {
    let b0 = ((nal_type & 0x3F) << 1) | ((layer_id >> 5) & 0x01);
    let b1 = ((layer_id & 0x1F) << 3) | (temporal_id_plus1 & 0x07);
    [b0, b1]
}

// ---------------------------------------------------------------------------
// Annex-B NAL scanner tests
// ---------------------------------------------------------------------------

#[test]
fn annexb_scanner_3byte_and_4byte_start_codes() {
    let mut stream = Vec::new();
    // 4-byte start code -> VPS (32)
    stream.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
    stream.extend_from_slice(&make_nal_hdr(NAL_VPS, 0, 1));
    stream.extend_from_slice(&[0x11, 0x22]);

    // 3-byte start code -> SPS (33)
    stream.extend_from_slice(&[0x00, 0x00, 0x01]);
    stream.extend_from_slice(&make_nal_hdr(NAL_SPS, 0, 1));
    stream.extend_from_slice(&[0x33, 0x00, 0x00, 0x03, 0x01, 0x44]);

    // 4-byte start code -> PPS (34)
    stream.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
    stream.extend_from_slice(&make_nal_hdr(NAL_PPS, 0, 1));
    stream.extend_from_slice(&[0x55]);

    // 3-byte start code -> IDR_W_RADL (19)
    stream.extend_from_slice(&[0x00, 0x00, 0x01]);
    stream.extend_from_slice(&make_nal_hdr(NAL_IDR_W_RADL, 3, 2));
    stream.extend_from_slice(&[0xAA, 0xBB, 0xCC]);

    // 4-byte start code -> IDR_N_LP (20)
    stream.extend_from_slice(&[0x00, 0x00, 0x00, 0x01]);
    stream.extend_from_slice(&make_nal_hdr(NAL_IDR_N_LP, 0, 1));
    stream.extend_from_slice(&[0xDD]);

    // 3-byte start code -> TRAIL_R (1)
    stream.extend_from_slice(&[0x00, 0x00, 0x01]);
    stream.extend_from_slice(&make_nal_hdr(NAL_TRAIL_R, 0, 3));
    stream.extend_from_slice(&[0xEE, 0xFF]);

    let nals: Vec<NalUnit<'_>> = scan_nals(&stream).collect();
    assert_eq!(nals.len(), 6);

    assert_eq!(nals[0].nal_type, NalUnitType::Vps);
    assert_eq!(nals[0].start_code_len, 4);
    assert_eq!(nals[0].payload, &[0x11, 0x22]);
    assert!(nals[0].nal_type.is_parameter_set());
    assert!(!nals[0].nal_type.is_vcl());

    assert_eq!(nals[1].nal_type, NalUnitType::Sps);
    assert_eq!(nals[1].start_code_len, 3);
    // Emulation prevention sequence 00 00 03 01 must not split the NAL.
    assert_eq!(nals[1].payload, &[0x33, 0x00, 0x00, 0x03, 0x01, 0x44]);

    assert_eq!(nals[2].nal_type, NalUnitType::Pps);
    assert_eq!(nals[2].start_code_len, 4);
    assert_eq!(nals[2].payload, &[0x55]);

    assert_eq!(nals[3].nal_type, NalUnitType::IdrWRadl);
    assert_eq!(nals[3].start_code_len, 3);
    assert_eq!(nals[3].layer_id, 3);
    assert_eq!(nals[3].temporal_id_plus1, 2);
    assert!(nals[3].nal_type.is_idr());
    assert!(nals[3].nal_type.is_vcl());
    assert_eq!(nals[3].payload, &[0xAA, 0xBB, 0xCC]);

    assert_eq!(nals[4].nal_type, NalUnitType::IdrNLp);
    assert_eq!(nals[4].start_code_len, 4);
    assert!(nals[4].nal_type.is_idr());
    assert_eq!(nals[4].payload, &[0xDD]);

    assert_eq!(nals[5].nal_type, NalUnitType::TrailR);
    assert_eq!(nals[5].start_code_len, 3);
    assert_eq!(nals[5].temporal_id_plus1, 3);
    assert!(nals[5].nal_type.is_vcl());
    assert!(!nals[5].nal_type.is_idr());
    assert_eq!(nals[5].payload, &[0xEE, 0xFF]);
    assert!(nals[5].remaining.is_empty());
}

#[test]
fn annexb_scanner_edge_cases() {
    assert!(next_nal(&[]).is_none());
    assert!(next_nal(&[0x00, 0x00]).is_none());
    assert!(next_nal(&[0x00, 0x00, 0x01, 0x40]).is_none());

    // Leading zeros, invalid forbidden_zero_bit NAL skipped, then valid TRAIL_R.
    let mut buf = vec![0xFF, 0x00, 0x00, 0x00, 0x00, 0x01, 0x80, 0x01, 0x12];
    buf.extend_from_slice(&[0x00, 0x00, 0x01]);
    buf.extend_from_slice(&make_nal_hdr(NAL_TRAIL_R, 0x2A, 4));
    buf.push(0x99);

    let nal = next_nal(&buf).expect("should find valid TRAIL_R after bad NAL");
    assert_eq!(nal.nal_type, NalUnitType::TrailR);
    assert_eq!(nal.layer_id, 0x2A);
    assert_eq!(nal.temporal_id_plus1, 4);
    assert_eq!(nal.payload, &[0x99]);
    assert_eq!(NalUnitType::Other(25).code(), 25);
    assert_eq!(NalUnitType::from_code(25), NalUnitType::Other(25));
}

// ---------------------------------------------------------------------------
// SPS / PPS / Slice register packing tests
// ---------------------------------------------------------------------------

#[test]
fn sps_pps_slice_register_packing() {
    let sps = sample_sps();
    let (sps0, sps1) = sps.pack().unwrap();

    let expected_sps0 = (3u32 << 2)
        | (3u32 << 6)
        | (2u32 << 8)
        | (2u32 << 11)
        | (1u32 << 19)
        | (1u32 << 20)
        | (1u32 << 21)
        | (1u32 << 22)
        | (1u32 << 24);
    assert_eq!(sps0, expected_sps0);

    let expected_sps1 = 1920u32 | (1080u32 << 13) | (4u32 << 26);
    assert_eq!(sps1, expected_sps1);

    let pps = sample_pps().pack_pps().unwrap();
    let qp_bits = ((-6i32 as u32) & 0x7F) << 19;
    let expected_pps = (1u32 << 0)
        | (1u32 << 1)
        | (1u32 << 3)
        | (1u32 << 4)
        | (1u32 << 5)
        | (1u32 << 7)
        | (1u32 << 8)
        | (1u32 << 12)
        | (1u32 << 13)
        | (1u32 << 14)
        | (1u32 << 17)
        | qp_bits;
    assert_eq!(pps, expected_pps);
    assert_eq!((pps >> 19) & 0x7F, 0x7A); // -6 in 7-bit two's complement

    let slice = sample_slice().pack_slice().unwrap();
    let delta_bits = ((-4i32 as u32) & 0x7F) << 22;
    let expected_slice = (SliceType::P as u32)
        | (1u32 << 3)
        | (1u32 << 4)
        | (1u32 << 7)
        | (1u32 << 8)
        | (1u32 << 10)
        | (2u32 << 11)
        | delta_bits;
    assert_eq!(slice, expected_slice);
    assert_eq!((slice >> 22) & 0x7F, 0x7C); // -4 in 7-bit two's complement

    // Out-of-range checks.
    let mut bad_sps = sample_sps();
    bad_sps.chroma_format_idc = 4;
    assert!(bad_sps.pack_sps0().is_err());

    let mut bad_dims = sample_sps();
    bad_dims.pic_width_in_luma_samples = 0;
    assert!(bad_dims.pack_sps1().is_err());

    let mut bad_pps = sample_pps();
    bad_pps.init_qp_minus26 = -27;
    assert!(bad_pps.pack_pps().is_err());

    let mut bad_slice = sample_slice();
    bad_slice.five_minus_max_num_merge_cand = 5;
    assert!(bad_slice.pack_slice().is_err());
}

// ---------------------------------------------------------------------------
// Phase-1 CABAC submit + DMA sync + IRQ ack
// ---------------------------------------------------------------------------

#[test]
fn phase1_cabac_submit_dma_sync_and_irq_ack() {
    let regs = MockRegs::new();
    regs.set(HevcBlock::Argon, RPI_VERSION, 0x0002_0100);
    regs.set(HevcBlock::Argon, RPI_STATUS, 0x0000_00A5);
    regs.set(HevcBlock::Argon, RPI_BFSTATUS, 0x0000_1200);
    regs.p1_delay.set(2);

    let dma = MockDma::new_1080p();
    let mut hevc = Bcm2711Hevc::new(&regs, dma);

    assert_eq!(hevc.init(), 0x0002_0100);
    assert_eq!(regs.get(HevcBlock::Intc, IC_ENABLE), IC_IRQ_ALL);

    let job = Phase1Job {
        sps: sample_sps(),
        pps: sample_pps(),
        slice: sample_slice(),
        bitstream_offset: 12,
        bitstream_len: 4096,
        cmd_words: 32,
        pu_stride: 1024,
        coeff_stride: 2048,
        max_polls: 10,
    };

    let res = hevc.submit_phase1(&job).unwrap();
    assert_eq!(res.irq_mask, IC_IRQ_PHASE1);
    assert_eq!(res.status, 0x0000_00A5);
    assert_eq!(res.bf_status, 0x0000_1200);

    // Verify SPS/PPS/Slice & bitstream/buffer register programming.
    let (sps0, sps1) = job.sps.pack().unwrap();
    assert_eq!(regs.get(HevcBlock::Argon, RPI_SPS0), sps0);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_SPS1), sps1);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_PPS), job.pps.pack_pps().unwrap());
    assert_eq!(regs.get(HevcBlock::Argon, RPI_SLICE), job.slice.pack_slice().unwrap());
    assert_eq!(regs.get(HevcBlock::Argon, RPI_BFBASE), (0x1000_0000u64 >> 6) as u32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_BFNUM), 4096);
    assert_eq!(
        regs.get(HevcBlock::Argon, RPI_BFCONTROL),
        RPI_BFCONTROL_ENABLE | (12u32 << RPI_BFCONTROL_OFFSET_SHIFT)
    );
    assert_eq!(regs.get(HevcBlock::Argon, RPI_PUWBASE), (0x1020_0000u64 >> 6) as u32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_PUWSTRIDE), 1024);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_COEFFWBASE), (0x1030_0000u64 >> 6) as u32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_COEFFWSTRIDE), 2048);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_CFBASE), (0x1010_0000u64 >> 6) as u32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_CFNUM), 32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_CONTROL), RPI_CTRL_PHASE1_START);

    // Phase-1 IRQ must be acknowledged and cleared in status.
    assert_eq!(regs.get(HevcBlock::Intc, IC_STATUS) & IC_IRQ_PHASE1, 0);
    assert!(regs.ops().contains(&RegOp::Write(HevcBlock::Intc, IC_ACK, IC_IRQ_PHASE1)));

    // DMA sync order: sync_for_device on inputs/outputs before trigger, sync_for_cpu on PU/Coeff after.
    assert_eq!(
        hevc.dma().syncs,
        vec![
            DmaSyncOp::ForDevice(HevcBuf::Bitstream, 12, 4096),
            DmaSyncOp::ForDevice(HevcBuf::CmdFifo, 0, 128),
            DmaSyncOp::ForDevice(HevcBuf::Pu, 0, 256 * 1024),
            DmaSyncOp::ForDevice(HevcBuf::Coeff, 0, 512 * 1024),
            DmaSyncOp::ForCpu(HevcBuf::Pu, 0, 256 * 1024),
            DmaSyncOp::ForCpu(HevcBuf::Coeff, 0, 512 * 1024),
        ]
    );
}

// ---------------------------------------------------------------------------
// Phase-2 Recon submit + Sand128 stride math + IRQ ack
// ---------------------------------------------------------------------------

#[test]
fn sand128_stride_and_tile_geometry_math() {
    // 1920x1080 8-bit:
    // aligned_height = align_up(1080, 64) = 1088
    // num_cols = ceil(1920 / 128) = 15
    // y_col_stride = 1088 * 128 = 139_264 -> reg = 8704
    // c_col_stride = 544 * 128 = 69_632 -> reg = 4352
    let g1080 = Sand128Geometry::compute(1920, 1080, 8).unwrap();
    assert_eq!(g1080.aligned_height, 1088);
    assert_eq!(g1080.num_cols, 15);
    assert_eq!(g1080.y_col_stride_bytes, 139_264);
    assert_eq!(g1080.c_col_stride_bytes, 69_632);
    assert_eq!(g1080.y_stride_reg, 8704);
    assert_eq!(g1080.c_stride_reg, 4352);
    assert_eq!(g1080.y_buf_size, 15 * 139_264);
    assert_eq!(g1080.c_buf_size, 15 * 69_632);

    // Pixel (0, 0) -> 0; (127, 0) -> 127; (128, 0) -> col 1 base; (130, 3) -> col 1 + 3*128 + 2.
    assert_eq!(g1080.luma_byte_offset(0, 0).unwrap(), 0);
    assert_eq!(g1080.luma_byte_offset(127, 0).unwrap(), 127);
    assert_eq!(g1080.luma_byte_offset(128, 0).unwrap(), 139_264);
    assert_eq!(g1080.luma_byte_offset(130, 3).unwrap(), 139_264 + 3 * 128 + 2);
    assert!(g1080.luma_byte_offset(1920, 0).is_err());

    // 3840x2160 10-bit:
    // row_bytes = ceil(3840 / 3) * 4 = 5120 -> num_cols = 5120 / 128 = 40
    // aligned_height = align_up(2160, 64) = 2176
    let g4k10 = Sand128Geometry::compute(3840, 2160, 10).unwrap();
    assert_eq!(g4k10.aligned_height, 2176);
    assert_eq!(g4k10.num_cols, 40);
    assert_eq!(g4k10.y_col_stride_bytes, 2176 * 128);
    assert_eq!(g4k10.c_col_stride_bytes, 1088 * 128);

    // Invalid bit depth or dimensions.
    assert!(Sand128Geometry::compute(1920, 1080, 12).is_err());
    assert!(Sand128Geometry::compute(0, 1080, 8).is_err());
    assert!(Sand128Geometry::compute(4097, 1080, 8).is_err());
}

#[test]
fn phase2_recon_submit_sand128_and_irq_ack() {
    let regs = MockRegs::new();
    regs.p2_delay.set(1);

    let dma = MockDma::new_1080p();
    let mut hevc = Bcm2711Hevc::new(&regs, dma);

    let refs = [
        RefPic { slot: 0, y_addr: 0x3000_0000, c_addr: 0x3040_0000, poc: 2 },
        RefPic { slot: 3, y_addr: 0x3080_0000, c_addr: 0x30C0_0000, poc: -4 },
    ];
    let job = Phase2Job {
        width: 1920,
        height: 1080,
        bit_depth: 8,
        ctu_size: 64,
        curr_poc: 4,
        pu_stride: 1024,
        coeff_stride: 2048,
        refs: &refs,
        max_polls: 10,
    };

    let res = hevc.submit_phase2(&job).unwrap();
    assert_eq!(res.irq_mask, IC_IRQ_PHASE2);
    assert_eq!(res.geometry.y_stride_reg, 8704);
    assert_eq!(res.geometry.c_stride_reg, 4352);

    assert_eq!(regs.get(HevcBlock::Argon, RPI_PURBASE), (0x1020_0000u64 >> 6) as u32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_PURSTRIDE), 1024);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_COEFFRBASE), (0x1030_0000u64 >> 6) as u32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_COEFFRSTRIDE), 2048);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_FRAMESIZE), pack_framesize(1920, 1080));
    assert_eq!(regs.get(HevcBlock::Argon, RPI_NUMROWS), 17); // ceil(1080 / 64)
    assert_eq!(regs.get(HevcBlock::Argon, RPI_CONFIG2), pack_config2(8, 8704));
    assert_eq!(regs.get(HevcBlock::Argon, RPI_OUTYBASE), (0x2000_0000u64 >> 6) as u32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_OUTYSTRIDE), 8704);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_OUTCBASE), (0x2080_0000u64 >> 6) as u32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_OUTCSTRIDE), 4352);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_CURRPOC), 4);

    // Reference picture list registers.
    assert_eq!(regs.get(HevcBlock::Argon, RPI_REF_YBASE_0), (0x3000_0000u64 >> 6) as u32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_REF_CBASE_0), (0x3040_0000u64 >> 6) as u32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_REF_POC_0), 2);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_REF_YBASE_0 + 12), (0x3080_0000u64 >> 6) as u32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_REF_CBASE_0 + 12), (0x30C0_0000u64 >> 6) as u32);
    assert_eq!(regs.get(HevcBlock::Argon, RPI_REF_POC_0 + 12), (-4i32) as u32);

    // Phase-2 IRQ ack & clear.
    assert_eq!(regs.get(HevcBlock::Intc, IC_STATUS) & IC_IRQ_PHASE2, 0);
    assert!(regs.ops().contains(&RegOp::Write(HevcBlock::Intc, IC_ACK, IC_IRQ_PHASE2)));

    // DMA sync order.
    assert_eq!(
        hevc.dma().syncs,
        vec![
            DmaSyncOp::ForDevice(HevcBuf::Pu, 0, 256 * 1024),
            DmaSyncOp::ForDevice(HevcBuf::Coeff, 0, 512 * 1024),
            DmaSyncOp::ForDevice(HevcBuf::ReconY, 0, res.geometry.y_buf_size),
            DmaSyncOp::ForDevice(HevcBuf::ReconC, 0, res.geometry.c_buf_size),
            DmaSyncOp::ForCpu(HevcBuf::ReconY, 0, res.geometry.y_buf_size),
            DmaSyncOp::ForCpu(HevcBuf::ReconC, 0, res.geometry.c_buf_size),
        ]
    );
}

// ---------------------------------------------------------------------------
// Timeout handling & validation tests
// ---------------------------------------------------------------------------

#[test]
fn phase1_and_phase2_timeout_handling() {
    // Phase-1 timeout.
    let regs = MockRegs::new();
    regs.p1_timeout.set(true);
    let mut hevc = Bcm2711Hevc::new(&regs, MockDma::new_1080p());

    let p1_job = Phase1Job {
        sps: sample_sps(),
        pps: sample_pps(),
        slice: sample_slice(),
        bitstream_offset: 0,
        bitstream_len: 512,
        cmd_words: 0,
        pu_stride: 1024,
        coeff_stride: 2048,
        max_polls: 5,
    };
    let err = hevc.submit_phase1(&p1_job).unwrap_err();
    assert_eq!(err, "bcm2711-hevc: phase1 timeout");
    assert!(!regs.ops().contains(&RegOp::Write(HevcBlock::Intc, IC_ACK, IC_IRQ_PHASE1)));
    assert!(hevc.dma().syncs.iter().all(|op| matches!(op, DmaSyncOp::ForDevice(..))));

    // Phase-2 timeout.
    let regs2 = MockRegs::new();
    regs2.p2_timeout.set(true);
    let mut hevc2 = Bcm2711Hevc::new(&regs2, MockDma::new_1080p());
    let p2_job = Phase2Job {
        width: 1920,
        height: 1080,
        bit_depth: 8,
        ctu_size: 64,
        curr_poc: 0,
        pu_stride: 1024,
        coeff_stride: 2048,
        refs: &[],
        max_polls: 4,
    };
    let err2 = hevc2.submit_phase2(&p2_job).unwrap_err();
    assert_eq!(err2, "bcm2711-hevc: phase2 timeout");
    assert!(!regs2.ops().contains(&RegOp::Write(HevcBlock::Intc, IC_ACK, IC_IRQ_PHASE2)));
    assert!(hevc2.dma().syncs.iter().all(|op| matches!(op, DmaSyncOp::ForDevice(..))));
}

#[test]
fn dma_alignment_and_phase_validation_errors() {
    assert!(encode_dma_addr(0x1000).is_ok());
    assert!(encode_dma_addr(0x1004).is_err());
    assert!(encode_dma_addr(DMA_MAX_ADDR + DMA_ALIGN).is_err());

    let regs = MockRegs::new();
    let mut dma = MockDma::new_1080p();
    dma.recon_y.len = 1024; // Too small for 1080p Sand128.
    let mut hevc = Bcm2711Hevc::new(&regs, dma);

    let p2_job = Phase2Job {
        width: 1920,
        height: 1080,
        bit_depth: 8,
        ctu_size: 64,
        curr_poc: 0,
        pu_stride: 1024,
        coeff_stride: 2048,
        refs: &[],
        max_polls: 4,
    };
    assert!(hevc.submit_phase2(&p2_job).is_err());

    let bad_ctu = Phase2Job { ctu_size: 128, ..p2_job };
    assert!(hevc.submit_phase2(&bad_ctu).is_err());

    let bad_ref = [RefPic { slot: 16, y_addr: 0x3000_0000, c_addr: 0x3040_0000, poc: 0 }];
    let mut hevc_ok_buf = Bcm2711Hevc::new(&regs, MockDma::new_1080p());
    let bad_ref_job = Phase2Job { refs: &bad_ref, ..p2_job };
    assert!(hevc_ok_buf.submit_phase2(&bad_ref_job).is_err());
}
