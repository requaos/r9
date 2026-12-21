//! Broadcom BCM2711 MIPI CSI-2 camera receiver (`brcm,bcm2835-unicam`).

use core::sync::atomic::{Ordering, fence};

use crate::Result;

pub const UNICAM0_BASE: usize = 0xFE80_0000;
pub const UNICAM1_BASE: usize = 0xFE80_1000;
pub const UNICAM_REG_SIZE: usize = 0x0800;

pub const BUFFER_SLOTS: usize = 2;
pub const UNICAM_STRIDE_ALIGN: u32 = 16;
pub const UNICAM_BUF_ALIGN: u64 = 16;

// Core and CSI-2 registers.
pub const UNICAM_CTRL: usize = 0x000;
pub const UNICAM_STA: usize = 0x004;
pub const UNICAM_ANA: usize = 0x008;
pub const UNICAM_PRI: usize = 0x00C;
pub const UNICAM_CLK: usize = 0x010;
pub const UNICAM_CLT: usize = 0x014;
pub const UNICAM_DAT0: usize = 0x018;
pub const UNICAM_DAT1: usize = 0x01C;
pub const UNICAM_DAT2: usize = 0x020;
pub const UNICAM_DAT3: usize = 0x024;
pub const UNICAM_DAT_REGS: [usize; 4] = [UNICAM_DAT0, UNICAM_DAT1, UNICAM_DAT2, UNICAM_DAT3];

// Image pipeline and DMA registers.
pub const UNICAM_ICTL: usize = 0x100;
pub const UNICAM_ISTA: usize = 0x104;
pub const UNICAM_IDI0: usize = 0x108;
pub const UNICAM_IPIPE: usize = 0x10C;
pub const UNICAM_IBSA0: usize = 0x110;
pub const UNICAM_IBEA0: usize = 0x114;
pub const UNICAM_IBLS: usize = 0x118;
pub const UNICAM_IBWP: usize = 0x11C;

// UNICAM_CTRL bits.
pub const CTRL_CPE: u32 = 1 << 0;
pub const CTRL_MEM: u32 = 1 << 1;
pub const CTRL_CPM_SHIFT: u32 = 2;
pub const CTRL_CPM_MASK: u32 = 0x3 << CTRL_CPM_SHIFT;
pub const CTRL_CPM_CSI2: u32 = 0 << CTRL_CPM_SHIFT;
pub const CTRL_SOE: u32 = 1 << 4;
pub const CTRL_DCM: u32 = 1 << 5;
pub const CTRL_SLS: u32 = 1 << 6;
pub const CTRL_PFT_SHIFT: u32 = 8;
pub const CTRL_PFT_MASK: u32 = 0xF << CTRL_PFT_SHIFT;
pub const CTRL_OET_SHIFT: u32 = 12;
pub const CTRL_OET_MASK: u32 = 0xFF << CTRL_OET_SHIFT;
pub const CTRL_PFT_DEFAULT: u32 = 0xF;
pub const CTRL_OET_DEFAULT: u32 = 0x80;

// UNICAM_STA bits (W1C).
pub const STA_IS: u32 = 1 << 0;
pub const STA_PI0: u32 = 1 << 1;
pub const STA_SBE: u32 = 1 << 2;
pub const STA_PBE: u32 = 1 << 3;
pub const STA_HOE: u32 = 1 << 4;
pub const STA_PLE: u32 = 1 << 5;
pub const STA_SSC: u32 = 1 << 6;
pub const STA_CRCE: u32 = 1 << 7;
pub const STA_OES: u32 = 1 << 8;
pub const STA_IFO: u32 = 1 << 9;
pub const STA_OFO: u32 = 1 << 10;
pub const STA_BFO: u32 = 1 << 11;
pub const STA_ERROR_MASK: u32 =
    STA_SBE | STA_PBE | STA_HOE | STA_PLE | STA_SSC | STA_CRCE | STA_IFO | STA_OFO | STA_BFO;
pub const STA_OVERFLOW_MASK: u32 = STA_IFO | STA_OFO | STA_BFO;
pub const STA_ALL: u32 = STA_IS | STA_PI0 | STA_OES | STA_ERROR_MASK;

// UNICAM_ANA bits (D-PHY analog power/reset/bandgap).
pub const ANA_APD: u32 = 1 << 0;
pub const ANA_BPD: u32 = 1 << 1;
pub const ANA_AR: u32 = 1 << 2;
pub const ANA_DDL: u32 = 1 << 3;
pub const ANA_CTATADJ_SHIFT: u32 = 4;
pub const ANA_CTATADJ_MASK: u32 = 0xF << ANA_CTATADJ_SHIFT;
pub const ANA_PTATADJ_SHIFT: u32 = 8;
pub const ANA_PTATADJ_MASK: u32 = 0xF << ANA_PTATADJ_SHIFT;
pub const ANA_CTATADJ_DEFAULT: u32 = 0x7;
pub const ANA_PTATADJ_DEFAULT: u32 = 0x7;
pub const ANA_BIAS_DEFAULT: u32 =
    (ANA_CTATADJ_DEFAULT << ANA_CTATADJ_SHIFT) | (ANA_PTATADJ_DEFAULT << ANA_PTATADJ_SHIFT);
pub const ANA_POWER_DOWN: u32 = ANA_APD | ANA_BPD | ANA_AR;

// UNICAM_PRI bits.
pub const PRI_PE: u32 = 1 << 0;
pub const PRI_PT_SHIFT: u32 = 1;
pub const PRI_PT_MASK: u32 = 0x3 << PRI_PT_SHIFT;
pub const PRI_NP_SHIFT: u32 = 4;
pub const PRI_NP_MASK: u32 = 0xF << PRI_NP_SHIFT;
pub const PRI_PP_SHIFT: u32 = 8;
pub const PRI_PP_MASK: u32 = 0xF << PRI_PP_SHIFT;
pub const PRI_BS_SHIFT: u32 = 12;
pub const PRI_BS_MASK: u32 = 0xF << PRI_BS_SHIFT;
pub const PRI_BL_SHIFT: u32 = 16;
pub const PRI_BL_MASK: u32 = 0xFF << PRI_BL_SHIFT;
pub const PRI_DEFAULT: u32 = PRI_PE | (2 << PRI_PT_SHIFT);

// UNICAM_CLK bits.
pub const CLK_CLE: u32 = 1 << 0;
pub const CLK_CLPD: u32 = 1 << 1;
pub const CLK_CLLPE: u32 = 1 << 2;
pub const CLK_CLHSE: u32 = 1 << 3;
pub const CLK_CLTRE: u32 = 1 << 4;
pub const CLK_CLAC_SHIFT: u32 = 5;
pub const CLK_CLAC_MASK: u32 = 0x3 << CLK_CLAC_SHIFT;
pub const CLK_CLSTE: u32 = 1 << 29;
pub const CLK_ENABLE_MASK: u32 = CLK_CLE | CLK_CLLPE | CLK_CLHSE | CLK_CLTRE;

// UNICAM_CLT bits.
pub const CLT1_SHIFT: u32 = 0;
pub const CLT1_MASK: u32 = 0xFF;
pub const CLT2_SHIFT: u32 = 8;
pub const CLT2_MASK: u32 = 0xFF << CLT2_SHIFT;
pub const CLT_DEFAULT: u32 = (6 << CLT2_SHIFT) | 2;

// UNICAM_DAT0..3 bits.
pub const DAT_DLE: u32 = 1 << 0;
pub const DAT_DLPD: u32 = 1 << 1;
pub const DAT_DLLPE: u32 = 1 << 2;
pub const DAT_DLHSE: u32 = 1 << 3;
pub const DAT_DLTRE: u32 = 1 << 4;
pub const DAT_DLSM: u32 = 1 << 5;
pub const DAT_DLFO: u32 = 1 << 28;
pub const DAT_DLSTE: u32 = 1 << 29;
pub const DAT_ENABLE_MASK: u32 = DAT_DLE | DAT_DLLPE | DAT_DLHSE | DAT_DLTRE;

// UNICAM_ICTL bits.
pub const ICTL_FSIE: u32 = 1 << 0;
pub const ICTL_FEIE: u32 = 1 << 1;
pub const ICTL_IBOB: u32 = 1 << 2;
pub const ICTL_FCM: u32 = 1 << 3;
pub const ICTL_TFC: u32 = 1 << 4;
pub const ICTL_LIP_SHIFT: u32 = 5;
pub const ICTL_LIP_MASK: u32 = 0x3 << ICTL_LIP_SHIFT;
pub const ICTL_LCIE_SHIFT: u32 = 16;
pub const ICTL_LCIE_MAX: u16 = 0x1FFF;
pub const ICTL_LCIE_MASK: u32 = (ICTL_LCIE_MAX as u32) << ICTL_LCIE_SHIFT;

// UNICAM_ISTA bits (W1C).
pub const ISTA_FSI: u32 = 1 << 0;
pub const ISTA_FEI: u32 = 1 << 1;
pub const ISTA_LCI: u32 = 1 << 2;
pub const ISTA_ALL: u32 = ISTA_FSI | ISTA_FEI | ISTA_LCI;

// UNICAM_IDI0 MIPI CSI-2 data types and virtual channel field.
pub const CSI2_DT_YUV422: u8 = 0x1E;
pub const CSI2_DT_RGB888: u8 = 0x24;
pub const CSI2_DT_RAW8: u8 = 0x2A;
pub const CSI2_DT_RAW10: u8 = 0x2B;
pub const CSI2_DT_RAW12: u8 = 0x2C;
pub const IDI0_DT_MASK: u32 = 0x3F;
pub const IDI0_VC_SHIFT: u32 = 6;
pub const IDI0_VC_MASK: u32 = 0x3 << IDI0_VC_SHIFT;

// UNICAM_IPIPE bits.
pub const IPIPE_PUM_SHIFT: u32 = 0;
pub const IPIPE_PUM_MASK: u32 = 0x7 << IPIPE_PUM_SHIFT;
pub const IPIPE_DDM_SHIFT: u32 = 3;
pub const IPIPE_DDM_MASK: u32 = 0x7 << IPIPE_DDM_SHIFT;
pub const IPIPE_PPM_SHIFT: u32 = 6;
pub const IPIPE_PPM_MASK: u32 = 0x7 << IPIPE_PPM_SHIFT;
pub const IPIPE_DEM_SHIFT: u32 = 9;
pub const IPIPE_DEM_MASK: u32 = 0x7 << IPIPE_DEM_SHIFT;
pub const IPIPE_PASSTHROUGH: u32 = 0;

pub trait UnicamRegs {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

impl<T: UnicamRegs + ?Sized> UnicamRegs for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }

    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val)
    }
}

pub trait UnicamDma {
    fn buf_phys(&self, slot: usize) -> u64;
    fn buf_len(&self, slot: usize) -> usize;
    fn sync_for_cpu(&self, slot: usize, len: usize);
}

impl<T: UnicamDma + ?Sized> UnicamDma for &T {
    fn buf_phys(&self, slot: usize) -> u64 {
        (**self).buf_phys(slot)
    }

    fn buf_len(&self, slot: usize) -> usize {
        (**self).buf_len(slot)
    }

    fn sync_for_cpu(&self, slot: usize, len: usize) {
        (**self).sync_for_cpu(slot, len)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Lanes {
    One = 1,
    Two = 2,
    Four = 4,
}

impl Lanes {
    pub const fn from_count(count: u8) -> Result<Self> {
        match count {
            1 => Ok(Self::One),
            2 => Ok(Self::Two),
            4 => Ok(Self::Four),
            _ => Err("bcm2711-unicam: invalid CSI-2 lane count"),
        }
    }

    pub const fn count(self) -> usize {
        self as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PixelFormat {
    Raw8,
    Raw10,
    Raw12,
    Yuv422,
    Rgb888,
}

impl PixelFormat {
    pub const fn csi2_data_type(self) -> u8 {
        match self {
            Self::Raw8 => CSI2_DT_RAW8,
            Self::Raw10 => CSI2_DT_RAW10,
            Self::Raw12 => CSI2_DT_RAW12,
            Self::Yuv422 => CSI2_DT_YUV422,
            Self::Rgb888 => CSI2_DT_RGB888,
        }
    }

    pub const fn from_csi2_data_type(dt: u8) -> Result<Self> {
        match dt {
            CSI2_DT_RAW8 => Ok(Self::Raw8),
            CSI2_DT_RAW10 => Ok(Self::Raw10),
            CSI2_DT_RAW12 => Ok(Self::Raw12),
            CSI2_DT_YUV422 => Ok(Self::Yuv422),
            CSI2_DT_RGB888 => Ok(Self::Rgb888),
            _ => Err("bcm2711-unicam: unsupported CSI-2 data type"),
        }
    }

    /// Packed MIPI CSI-2 byte width for one line of `width` pixels.
    pub fn packed_line_bytes(self, width: u32) -> Result<u32> {
        if width == 0 {
            return Err("bcm2711-unicam: zero frame width");
        }
        let bytes = match self {
            Self::Raw8 => Some(width),
            // MIPI CSI-2 RAW10 packs 4 pixels into 5 bytes.
            Self::Raw10 => width.div_ceil(4).checked_mul(5),
            // MIPI CSI-2 RAW12 packs 2 pixels into 3 bytes.
            Self::Raw12 => width.div_ceil(2).checked_mul(3),
            Self::Yuv422 => width.checked_mul(2),
            Self::Rgb888 => width.checked_mul(3),
        };
        bytes.ok_or("bcm2711-unicam: line byte count overflow")
    }

    pub fn line_stride(self, width: u32, align: u32) -> Result<u32> {
        if align == 0 || !align.is_power_of_two() {
            return Err("bcm2711-unicam: stride alignment must be a power of two");
        }
        let packed = self.packed_line_bytes(width)?;
        let mask = align - 1;
        packed
            .checked_add(mask)
            .map(|v| v & !mask)
            .ok_or("bcm2711-unicam: stride overflow")
    }

    pub fn frame_size(self, width: u32, height: u32, align: u32) -> Result<usize> {
        if height == 0 {
            return Err("bcm2711-unicam: zero frame height");
        }
        let stride = self.line_stride(width, align)?;
        (stride as usize)
            .checked_mul(height as usize)
            .ok_or("bcm2711-unicam: frame size overflow")
    }
}

pub const fn idi0_encode(vc: u8, format: PixelFormat) -> Result<u32> {
    if vc > 3 {
        return Err("bcm2711-unicam: virtual channel out of range");
    }
    Ok(((vc as u32) << IDI0_VC_SHIFT) | ((format.csi2_data_type() as u32) & IDI0_DT_MASK))
}

pub const fn clt_encode(clt1: u8, clt2: u8) -> u32 {
    ((clt2 as u32) << CLT2_SHIFT) | (clt1 as u32)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CaptureConfig {
    pub lanes: Lanes,
    pub format: PixelFormat,
    pub width: u32,
    pub height: u32,
    pub virtual_channel: u8,
    pub stride: Option<u32>,
    pub clt: u32,
    pub pri: u32,
    pub ipipe: u32,
    pub non_continuous_clock: bool,
    pub stop_on_error: bool,
    pub line_int_count: u16,
}

impl CaptureConfig {
    pub const fn new(lanes: Lanes, format: PixelFormat, width: u32, height: u32) -> Self {
        Self {
            lanes,
            format,
            width,
            height,
            virtual_channel: 0,
            stride: None,
            clt: CLT_DEFAULT,
            pri: PRI_DEFAULT,
            ipipe: IPIPE_PASSTHROUGH,
            non_continuous_clock: false,
            stop_on_error: true,
            line_int_count: 0,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CompletedFrame {
    pub slot: usize,
    pub phys: u64,
    pub bytes: usize,
    pub sequence: u64,
    pub errors: u32,
}

impl CompletedFrame {
    pub const fn has_error(&self) -> bool {
        self.errors != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IrqEvent {
    pub frame_started: bool,
    pub line_count: bool,
    pub completed: Option<CompletedFrame>,
    pub errors: u32,
}

impl IrqEvent {
    pub const fn empty() -> Self {
        Self {
            frame_started: false,
            line_count: false,
            completed: None,
            errors: 0,
        }
    }

    pub const fn is_empty(&self) -> bool {
        !self.frame_started && !self.line_count && self.completed.is_none() && self.errors == 0
    }

    pub const fn has_error(&self) -> bool {
        self.errors != 0
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct UnicamStats {
    pub frames_started: u64,
    pub frames_completed: u64,
    pub line_interrupts: u64,
    pub error_count: u64,
    pub last_errors: u32,
}

pub struct Bcm2711Unicam<R: UnicamRegs, D: UnicamDma> {
    regs: R,
    dma: D,
    streaming: bool,
    active_slot: usize,
    next_slot: Option<usize>,
    slot_phys: [u64; BUFFER_SLOTS],
    slot_len: [usize; BUFFER_SLOTS],
    stride: u32,
    frame_bytes: usize,
    stats: UnicamStats,
}

impl<R: UnicamRegs, D: UnicamDma> Bcm2711Unicam<R, D> {
    pub const fn new(regs: R, dma: D) -> Self {
        Self {
            regs,
            dma,
            streaming: false,
            active_slot: 0,
            next_slot: None,
            slot_phys: [0; BUFFER_SLOTS],
            slot_len: [0; BUFFER_SLOTS],
            stride: 0,
            frame_bytes: 0,
            stats: UnicamStats {
                frames_started: 0,
                frames_completed: 0,
                line_interrupts: 0,
                error_count: 0,
                last_errors: 0,
            },
        }
    }

    pub const fn is_streaming(&self) -> bool {
        self.streaming
    }

    pub const fn active_slot(&self) -> usize {
        self.active_slot
    }

    pub const fn stride(&self) -> u32 {
        self.stride
    }

    pub const fn frame_bytes(&self) -> usize {
        self.frame_bytes
    }

    pub const fn stats(&self) -> UnicamStats {
        self.stats
    }

    pub const fn regs(&self) -> &R {
        &self.regs
    }

    pub const fn dma(&self) -> &D {
        &self.dma
    }

    fn validate_dma_ring(&self, min_frame_bytes: usize) -> Result<([u64; BUFFER_SLOTS], [usize; BUFFER_SLOTS])> {
        let mut phys = [0u64; BUFFER_SLOTS];
        let mut len = [0usize; BUFFER_SLOTS];
        for slot in 0..BUFFER_SLOTS {
            let p = self.dma.buf_phys(slot);
            let l = self.dma.buf_len(slot);
            if l < min_frame_bytes || l == 0 {
                return Err("bcm2711-unicam: DMA buffer too small for frame");
            }
            if p & (UNICAM_BUF_ALIGN - 1) != 0 {
                return Err("bcm2711-unicam: DMA buffer address not 16-byte aligned");
            }
            let end = p
                .checked_add(l as u64)
                .ok_or("bcm2711-unicam: DMA buffer range overflow")?;
            if end > u64::from(u32::MAX) {
                return Err("bcm2711-unicam: DMA buffer exceeds 32-bit address space");
            }
            phys[slot] = p;
            len[slot] = l;
        }
        let end0 = phys[0] + len[0] as u64;
        let end1 = phys[1] + len[1] as u64;
        if phys[0] < end1 && phys[1] < end0 {
            return Err("bcm2711-unicam: double-buffer slots overlap");
        }
        Ok((phys, len))
    }

    fn program_slot(&self, slot: usize) {
        let start = self.slot_phys[slot] as u32;
        let end = (self.slot_phys[slot] + self.slot_len[slot] as u64) as u32;
        fence(Ordering::Release);
        self.regs.write32(UNICAM_IBSA0, start);
        self.regs.write32(UNICAM_IBEA0, end);
    }

    pub fn start(&mut self, cfg: &CaptureConfig) -> Result<()> {
        if self.streaming {
            return Err("bcm2711-unicam: already streaming");
        }
        if cfg.height == 0 {
            return Err("bcm2711-unicam: zero frame height");
        }
        if cfg.line_int_count > ICTL_LCIE_MAX {
            return Err("bcm2711-unicam: line interrupt count out of range");
        }

        let idi0 = idi0_encode(cfg.virtual_channel, cfg.format)?;
        let packed = cfg.format.packed_line_bytes(cfg.width)?;
        let stride = match cfg.stride {
            Some(s) => {
                if s < packed {
                    return Err("bcm2711-unicam: stride smaller than packed line width");
                }
                if s & (UNICAM_STRIDE_ALIGN - 1) != 0 {
                    return Err("bcm2711-unicam: stride not 16-byte aligned");
                }
                s
            }
            None => cfg.format.line_stride(cfg.width, UNICAM_STRIDE_ALIGN)?,
        };
        let frame_bytes = (stride as usize)
            .checked_mul(cfg.height as usize)
            .ok_or("bcm2711-unicam: frame size overflow")?;
        let (slot_phys, slot_len) = self.validate_dma_ring(frame_bytes)?;

        // Clean initial state before bringing up D-PHY.
        self.regs.write32(UNICAM_ICTL, 0);
        self.regs.write32(UNICAM_CTRL, 0);
        self.regs.write32(UNICAM_ISTA, ISTA_ALL);
        self.regs.write32(UNICAM_STA, STA_ALL);

        // Enable memory interface, power up D-PHY analog/bandgap, then release analog reset.
        self.regs.write32(UNICAM_CTRL, CTRL_MEM);
        self.regs.write32(UNICAM_ANA, ANA_AR | ANA_BIAS_DEFAULT);
        self.regs.write32(UNICAM_ANA, ANA_BIAS_DEFAULT);

        // Priority and clock lane timing/enable.
        self.regs.write32(UNICAM_PRI, cfg.pri);
        self.regs.write32(UNICAM_CLT, cfg.clt);
        let clk_val = if cfg.non_continuous_clock {
            CLK_ENABLE_MASK | CLK_CLSTE
        } else {
            CLK_ENABLE_MASK
        };
        self.regs.write32(UNICAM_CLK, clk_val);

        // Enable active data lanes and power down unused lanes.
        let dat_active = if cfg.non_continuous_clock {
            DAT_ENABLE_MASK | DAT_DLSTE
        } else {
            DAT_ENABLE_MASK
        };
        let lane_count = cfg.lanes.count();
        for (idx, &reg) in UNICAM_DAT_REGS.iter().enumerate() {
            if idx < lane_count {
                self.regs.write32(reg, dat_active);
            } else {
                self.regs.write32(reg, DAT_DLPD);
            }
        }

        // CSI-2 data type, image pipeline, line stride, and initial buffer slot 0.
        self.regs.write32(UNICAM_IDI0, idi0);
        self.regs.write32(UNICAM_IPIPE, cfg.ipipe);
        self.regs.write32(UNICAM_IBLS, stride);

        self.slot_phys = slot_phys;
        self.slot_len = slot_len;
        self.stride = stride;
        self.frame_bytes = frame_bytes;
        self.active_slot = 0;
        self.next_slot = None;
        self.program_slot(0);

        // Enable FSI/FEI interrupts and shadow-buffer switching, then start capture.
        let mut ictl = ICTL_FSIE | ICTL_FEIE | ICTL_IBOB;
        if cfg.line_int_count > 0 {
            ictl |= u32::from(cfg.line_int_count) << ICTL_LCIE_SHIFT;
        }
        self.regs.write32(UNICAM_ISTA, ISTA_ALL);
        self.regs.write32(UNICAM_ICTL, ictl);

        let mut ctrl = CTRL_CPE
            | CTRL_MEM
            | CTRL_CPM_CSI2
            | (CTRL_PFT_DEFAULT << CTRL_PFT_SHIFT)
            | (CTRL_OET_DEFAULT << CTRL_OET_SHIFT);
        if cfg.stop_on_error {
            ctrl |= CTRL_SOE;
        }
        self.regs.write32(UNICAM_CTRL, ctrl);
        self.streaming = true;
        Ok(())
    }

    pub fn stop(&mut self) {
        self.regs.write32(UNICAM_ICTL, 0);
        self.regs.write32(UNICAM_CTRL, 0);
        for &reg in &UNICAM_DAT_REGS {
            self.regs.write32(reg, DAT_DLPD);
        }
        self.regs.write32(UNICAM_CLK, CLK_CLPD);
        self.regs.write32(UNICAM_ANA, ANA_POWER_DOWN);
        self.regs.write32(UNICAM_ISTA, ISTA_ALL);
        self.regs.write32(UNICAM_STA, STA_ALL);

        self.streaming = false;
        self.active_slot = 0;
        self.next_slot = None;
    }

    pub fn handle_irq(&mut self) -> Result<IrqEvent> {
        let ista = self.regs.read32(UNICAM_ISTA);
        let sta = self.regs.read32(UNICAM_STA);
        let errors = sta & STA_ERROR_MASK;

        let fsi = (ista & ISTA_FSI) != 0;
        let fei = (ista & ISTA_FEI) != 0;
        let lci = (ista & ISTA_LCI) != 0;

        // Latch IBWP before acknowledging interrupts or reprogramming IBSA0.
        let ibwp = if fei && self.streaming {
            Some(u64::from(self.regs.read32(UNICAM_IBWP)))
        } else {
            None
        };

        if ista != 0 {
            self.regs.write32(UNICAM_ISTA, ista);
        }
        let sta_ack = sta & (STA_IS | STA_PI0 | STA_ERROR_MASK);
        if sta_ack != 0 {
            self.regs.write32(UNICAM_STA, sta_ack);
        }

        if errors != 0 {
            self.stats.error_count += 1;
            self.stats.last_errors = errors;
        }

        if !self.streaming {
            return Ok(IrqEvent {
                frame_started: false,
                line_count: false,
                completed: None,
                errors,
            });
        }

        if lci {
            self.stats.line_interrupts += 1;
        }

        let had_next = self.next_slot.is_some();
        let mut completed = None;

        if let Some(wp) = ibwp {
            let slot = self.active_slot;
            let start = self.slot_phys[slot];
            let end = start + self.slot_len[slot] as u64;
            if wp < start || wp > end {
                self.stats.error_count += 1;
                self.stats.last_errors = errors | STA_BFO;
                if let Some(next) = self.next_slot.take() {
                    self.active_slot = next;
                } else {
                    let next = slot ^ 1;
                    self.program_slot(next);
                    self.active_slot = next;
                }
                return Err("bcm2711-unicam: IBWP out of buffer bounds");
            }

            let bytes = (wp - start) as usize;
            fence(Ordering::Acquire);
            self.dma.sync_for_cpu(slot, bytes);

            let sequence = self.stats.frames_completed;
            self.stats.frames_completed += 1;
            completed = Some(CompletedFrame {
                slot,
                phys: start,
                bytes,
                sequence,
                errors,
            });

            if let Some(next) = self.next_slot.take() {
                self.active_slot = next;
            } else {
                let next = slot ^ 1;
                self.program_slot(next);
                self.active_slot = next;
            }
        }

        // Schedule the shadowed next buffer on FSI unless FSI belonged to the first frame that just ended.
        if fsi {
            self.stats.frames_started += 1;
            if (!fei || had_next) && self.next_slot.is_none() {
                let next = self.active_slot ^ 1;
                self.program_slot(next);
                self.next_slot = Some(next);
            }
        }

        Ok(IrqEvent {
            frame_started: fsi,
            line_count: lci,
            completed,
            errors,
        })
    }
}
