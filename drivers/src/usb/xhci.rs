//! Generic USB 3.0 xHCI 1.1 host core: capability parse, controller bring-up,
//! TRB rings, root-hub port control, USB descriptor/HID/BOT-SCSI parsers.
//! `no_std`, zero `unsafe`: MMIO and DMA are abstracted behind traits.

use core::sync::atomic::{Ordering, fence};

use port::Result;

// ---------------------------------------------------------------------------
// Register and DMA seams
// ---------------------------------------------------------------------------

pub trait XhciRegs {
    fn read8(&self, off: usize) -> u8;
    fn read16(&self, off: usize) -> u16;
    fn read32(&self, off: usize) -> u32;
    fn read64(&self, off: usize) -> u64;
    fn write32(&self, off: usize, val: u32);
    fn write64(&self, off: usize, val: u64);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DmaBuf {
    pub phys: u64,
    pub id: usize,
    pub len: usize,
}

pub trait XhciDma {
    /// Allocate zeroed DMA memory of `size` bytes aligned to `align`.
    fn alloc(&mut self, size: usize, align: usize) -> Result<DmaBuf>;
    fn write32(&mut self, id: usize, offset: usize, val: u32);
    fn read32(&self, id: usize, offset: usize) -> u32;
    fn write64(&mut self, id: usize, offset: usize, val: u64);
    fn read64(&self, id: usize, offset: usize) -> u64;
    fn write_bytes(&mut self, id: usize, offset: usize, data: &[u8]);
    fn read_bytes(&self, id: usize, offset: usize, out: &mut [u8]);
    fn phys(&self, id: usize) -> u64;
    fn sync_for_device(&mut self, phys: u64, len: usize);
    fn sync_for_cpu(&mut self, phys: u64, len: usize);
}

// ---------------------------------------------------------------------------
// Capability registers
// ---------------------------------------------------------------------------

pub const CAP_CAPLENGTH: usize = 0x00;
pub const CAP_HCIVERSION: usize = 0x02;
pub const CAP_HCSPARAMS1: usize = 0x04;
pub const CAP_HCSPARAMS2: usize = 0x08;
pub const CAP_HCSPARAMS3: usize = 0x0C;
pub const CAP_HCCPARAMS1: usize = 0x10;
pub const CAP_DBOFF: usize = 0x14;
pub const CAP_RTSOFF: usize = 0x18;
pub const CAP_HCCPARAMS2: usize = 0x1C;

pub const HCSPARAMS1_MAX_SLOTS_MASK: u32 = 0xFF;
pub const HCSPARAMS1_MAX_INTRS_SHIFT: u32 = 8;
pub const HCSPARAMS1_MAX_INTRS_MASK: u32 = 0x7FF;
pub const HCSPARAMS1_MAX_PORTS_SHIFT: u32 = 24;

pub const HCSPARAMS2_ERST_MAX_SHIFT: u32 = 4;
pub const HCSPARAMS2_ERST_MAX_MASK: u32 = 0xF;
// xHCI §5.3.4 Table 5-10: bits 25:21 = Max Scratchpad Bufs Hi, bits 31:27 = Lo.
pub const HCSPARAMS2_SCRATCHPAD_HI_SHIFT: u32 = 21;
pub const HCSPARAMS2_SCRATCHPAD_LO_SHIFT: u32 = 27;
pub const HCSPARAMS2_SCRATCHPAD_MASK: u32 = 0x1F;
pub const HCSPARAMS2_SCRATCHPAD_RESTORE: u32 = 1 << 26;

pub const HCC1_AC64: u32 = 1 << 0;
pub const HCC1_BNC: u32 = 1 << 1;
pub const HCC1_CSZ: u32 = 1 << 2;
pub const HCC1_PPC: u32 = 1 << 3;
pub const HCC1_PIND: u32 = 1 << 4;
pub const HCC1_LHRC: u32 = 1 << 5;
pub const HCC1_LTC: u32 = 1 << 6;
pub const HCC1_NSS: u32 = 1 << 7;
pub const HCC1_PAE: u32 = 1 << 8;
pub const HCC1_SPC: u32 = 1 << 9;
pub const HCC1_SEC: u32 = 1 << 10;
pub const HCC1_CFC: u32 = 1 << 11;
pub const HCC1_MAX_PSA_SIZE_SHIFT: u32 = 12;
pub const HCC1_MAX_PSA_SIZE_MASK: u32 = 0xF << 12;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Caps {
    pub caplength: u8,
    pub hci_version: u16,
    pub max_slots: u8,
    pub max_intrs: u16,
    pub max_ports: u8,
    pub erst_max: u8,
    pub max_scratchpad_bufs: u16,
    pub scratchpad_restore: bool,
    pub ac64: bool,
    pub context_size: u16,
    pub max_psa_size: u8,
    pub dboff: u32,
    pub rtsoff: u32,
    pub hcsparams1: u32,
    pub hcsparams2: u32,
    pub hcsparams3: u32,
    pub hccparams1: u32,
    pub hccparams2: u32,
}

impl Caps {
    pub fn probe(regs: &impl XhciRegs) -> Self {
        let caplength = regs.read8(CAP_CAPLENGTH);
        let hci_version = regs.read16(CAP_HCIVERSION);
        let hcsparams1 = regs.read32(CAP_HCSPARAMS1);
        let hcsparams2 = regs.read32(CAP_HCSPARAMS2);
        let hcsparams3 = regs.read32(CAP_HCSPARAMS3);
        let hccparams1 = regs.read32(CAP_HCCPARAMS1);
        let dboff = regs.read32(CAP_DBOFF) & !0x3;
        let rtsoff = regs.read32(CAP_RTSOFF) & !0x1F;
        let hccparams2 = regs.read32(CAP_HCCPARAMS2);
        let scratch_lo = (hcsparams2 >> HCSPARAMS2_SCRATCHPAD_LO_SHIFT) & HCSPARAMS2_SCRATCHPAD_MASK;
        let scratch_hi = (hcsparams2 >> HCSPARAMS2_SCRATCHPAD_HI_SHIFT) & HCSPARAMS2_SCRATCHPAD_MASK;
        Self {
            caplength,
            hci_version,
            max_slots: (hcsparams1 & HCSPARAMS1_MAX_SLOTS_MASK) as u8,
            max_intrs: ((hcsparams1 >> HCSPARAMS1_MAX_INTRS_SHIFT) & HCSPARAMS1_MAX_INTRS_MASK)
                as u16,
            max_ports: (hcsparams1 >> HCSPARAMS1_MAX_PORTS_SHIFT) as u8,
            erst_max: ((hcsparams2 >> HCSPARAMS2_ERST_MAX_SHIFT) & HCSPARAMS2_ERST_MAX_MASK)
                as u8,
            max_scratchpad_bufs: (scratch_lo | (scratch_hi << 5)) as u16,
            scratchpad_restore: hcsparams2 & HCSPARAMS2_SCRATCHPAD_RESTORE != 0,
            ac64: hccparams1 & HCC1_AC64 != 0,
            context_size: if hccparams1 & HCC1_CSZ != 0 { 64 } else { 32 },
            max_psa_size: ((hccparams1 & HCC1_MAX_PSA_SIZE_MASK) >> HCC1_MAX_PSA_SIZE_SHIFT) as u8,
            dboff,
            rtsoff,
            hcsparams1,
            hcsparams2,
            hcsparams3,
            hccparams1,
            hccparams2,
        }
    }

    pub fn op_base(&self) -> usize {
        self.caplength as usize
    }

    pub fn runtime_base(&self) -> usize {
        self.rtsoff as usize
    }

    pub fn doorbell_base(&self) -> usize {
        self.dboff as usize
    }

    pub fn intr0_base(&self) -> usize {
        self.runtime_base() + RUNTIME_INTR0_OFF
    }

    pub fn usbcmd_off(&self) -> usize {
        self.op_base() + OP_USBCMD
    }

    pub fn usbsts_off(&self) -> usize {
        self.op_base() + OP_USBSTS
    }

    pub fn crcr_off(&self) -> usize {
        self.op_base() + OP_CRCR
    }

    pub fn dcbaap_off(&self) -> usize {
        self.op_base() + OP_DCBAAP
    }

    pub fn config_off(&self) -> usize {
        self.op_base() + OP_CONFIG
    }

    pub fn iman_off(&self) -> usize {
        self.intr0_base() + INTR_IMAN_OFF
    }

    pub fn imod_off(&self) -> usize {
        self.intr0_base() + INTR_IMOD_OFF
    }

    pub fn erstsz_off(&self) -> usize {
        self.intr0_base() + INTR_ERSTSZ_OFF
    }

    pub fn erstba_off(&self) -> usize {
        self.intr0_base() + INTR_ERSTBA_OFF
    }

    pub fn erdp_off(&self) -> usize {
        self.intr0_base() + INTR_ERDP_OFF
    }

    pub fn portsc_off(&self, port: u8) -> Result<usize> {
        if port == 0 || port > self.max_ports {
            return Err("xhci: invalid port");
        }
        Ok(self.op_base() + OP_PORTSC_BASE + (port as usize - 1) * OP_PORTSC_STRIDE)
    }

    /// Maximum number of Event Ring Segments (2^ERST Max, at least 1).
    pub fn max_erst_segments(&self) -> u32 {
        1u32 << self.erst_max.min(15)
    }
}

// ---------------------------------------------------------------------------
// Operational, runtime and doorbell registers
// ---------------------------------------------------------------------------

pub const OP_USBCMD: usize = 0x00;
pub const OP_USBSTS: usize = 0x04;
pub const OP_PAGESIZE: usize = 0x08;
pub const OP_DNCTRL: usize = 0x14;
pub const OP_CRCR: usize = 0x18;
pub const OP_DCBAAP: usize = 0x30;
pub const OP_CONFIG: usize = 0x38;
pub const OP_PORTSC_BASE: usize = 0x400;
pub const OP_PORTSC_STRIDE: usize = 0x10;

pub const USBCMD_RS: u32 = 1 << 0;
pub const USBCMD_HCRST: u32 = 1 << 1;
pub const USBCMD_INTE: u32 = 1 << 2;
pub const USBCMD_HSEE: u32 = 1 << 3;
pub const USBCMD_LHCRST: u32 = 1 << 7;
pub const USBCMD_CSS: u32 = 1 << 8;
pub const USBCMD_CRS: u32 = 1 << 9;
pub const USBCMD_EWE: u32 = 1 << 10;
pub const USBCMD_EU3S: u32 = 1 << 11;

pub const USBSTS_HCH: u32 = 1 << 0;
pub const USBSTS_HSE: u32 = 1 << 2;
pub const USBSTS_EINT: u32 = 1 << 3;
pub const USBSTS_PCD: u32 = 1 << 4;
pub const USBSTS_SSS: u32 = 1 << 8;
pub const USBSTS_RSS: u32 = 1 << 9;
pub const USBSTS_SRE: u32 = 1 << 10;
pub const USBSTS_CNR: u32 = 1 << 11;
pub const USBSTS_HCE: u32 = 1 << 12;

pub const CRCR_RCS: u64 = 1 << 0;
pub const CRCR_CS: u64 = 1 << 1;
pub const CRCR_CA: u64 = 1 << 2;
pub const CRCR_CRR: u64 = 1 << 3;
pub const CRCR_PTR_MASK: u64 = !0x3F;

pub const RUNTIME_INTR0_OFF: usize = 0x20;
pub const INTR_IMAN_OFF: usize = 0x00;
pub const INTR_IMOD_OFF: usize = 0x04;
pub const INTR_ERSTSZ_OFF: usize = 0x08;
pub const INTR_ERSTBA_OFF: usize = 0x10;
pub const INTR_ERDP_OFF: usize = 0x18;

pub const IMAN_IP: u32 = 1 << 0;
pub const IMAN_IE: u32 = 1 << 1;
pub const IMAN_EHB: u32 = 1 << 2;
pub const ERDP_EHB: u64 = 1 << 3;

pub const ERST_ENTRY_SIZE: usize = 16;
pub const TRB_SIZE: usize = 16;
pub const DEFAULT_POLL_LIMIT: usize = 1_000_000;
pub const DEFAULT_CMD_RING_SLOTS: usize = 64;
pub const DEFAULT_EVENT_RING_SLOTS: usize = 64;

// ---------------------------------------------------------------------------
// TRB encoding/decoding
// ---------------------------------------------------------------------------

pub const TRB_CYCLE: u32 = 1 << 0;
pub const TRB_ENT: u32 = 1 << 1;
pub const TRB_ISP: u32 = 1 << 2;
pub const TRB_NS: u32 = 1 << 3;
pub const TRB_CH: u32 = 1 << 4;
pub const TRB_IOC: u32 = 1 << 5;
pub const TRB_IDT: u32 = 1 << 6;
pub const TRB_BEI: u32 = 1 << 9;
pub const TRB_TYPE_SHIFT: u32 = 10;
pub const TRB_TYPE_MASK: u32 = 0x3F << TRB_TYPE_SHIFT;
pub const TRB_CONTROL_MASK: u32 = TRB_CYCLE | TRB_ENT | TRB_ISP | TRB_NS | TRB_CH | TRB_IOC | TRB_IDT | TRB_BEI;
pub const TRB_CMD_FLAG_MASK: u32 =
    TRB_CYCLE | TRB_ENT | TRB_ISP | TRB_NS | TRB_CH | TRB_IOC | TRB_IDT | (0xFF << 24);

pub const TRB_LEN_MASK: u32 = 0x1FFFF;
pub const TRB_TD_SIZE_SHIFT: u32 = 17;
pub const TRB_TD_SIZE_MASK: u32 = 0x1F << TRB_TD_SIZE_SHIFT;
pub const TRB_EVENT_LEN_MASK: u32 = 0x00FF_FFFF;

pub const TRT_NO_DATA: u32 = 0;
pub const TRT_OUT: u32 = 2;
pub const TRT_IN: u32 = 3;
pub const TRB_DIR_IN: u32 = 1 << 16;
pub const TRB_TRT_SHIFT: u32 = 16;
pub const TRB_LINK_TC: u32 = 1 << 1;

pub const TRB_TYPE_NORMAL: u8 = 1;
pub const TRB_TYPE_SETUP_STAGE: u8 = 2;
pub const TRB_TYPE_DATA_STAGE: u8 = 3;
pub const TRB_TYPE_STATUS_STAGE: u8 = 4;
pub const TRB_TYPE_ISOCH: u8 = 5;
pub const TRB_TYPE_LINK: u8 = 6;
pub const TRB_TYPE_EVENT_DATA: u8 = 7;
pub const TRB_TYPE_NOOP_TRANSFER: u8 = 8;
pub const TRB_TYPE_ENABLE_SLOT_CMD: u8 = 9;
pub const TRB_TYPE_DISABLE_SLOT_CMD: u8 = 10;
pub const TRB_TYPE_ADDRESS_DEVICE_CMD: u8 = 11;
pub const TRB_TYPE_CONFIGURE_ENDPOINT_CMD: u8 = 12;
pub const TRB_TYPE_EVALUATE_CONTEXT_CMD: u8 = 13;
pub const TRB_TYPE_RESET_ENDPOINT_CMD: u8 = 14;
pub const TRB_TYPE_STOP_ENDPOINT_CMD: u8 = 15;
pub const TRB_TYPE_SET_TR_DEQUEUE_CMD: u8 = 16;
pub const TRB_TYPE_RESET_DEVICE_CMD: u8 = 17;
pub const TRB_TYPE_NOOP_CMD: u8 = 23;
pub const TRB_TYPE_TRANSFER_EVENT: u8 = 32;
pub const TRB_TYPE_CMD_COMPLETION_EVENT: u8 = 33;
pub const TRB_TYPE_PORT_STATUS_CHANGE_EVENT: u8 = 34;
pub const TRB_TYPE_BANDWIDTH_REQUEST_EVENT: u8 = 35;
pub const TRB_TYPE_DOORBELL_EVENT: u8 = 36;
pub const TRB_TYPE_HOST_CONTROLLER_EVENT: u8 = 37;
pub const TRB_TYPE_DEVICE_NOTIFICATION_EVENT: u8 = 38;
pub const TRB_TYPE_MFINDEX_WRAP_EVENT: u8 = 39;

pub const COMPLETION_SUCCESS: u8 = 1;
pub const COMPLETION_SHORT_PACKET: u8 = 13;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TrbFlags(pub u32);

impl TrbFlags {
    pub const NONE: Self = Self(0);
    pub const CYCLE: Self = Self(TRB_CYCLE);
    pub const ENT: Self = Self(TRB_ENT);
    pub const ISP: Self = Self(TRB_ISP);
    pub const NS: Self = Self(TRB_NS);
    pub const CH: Self = Self(TRB_CH);
    pub const IOC: Self = Self(TRB_IOC);
    pub const IDT: Self = Self(TRB_IDT);
    pub const BEI: Self = Self(TRB_BEI);

    pub const fn bits(self) -> u32 {
        self.0
    }

    pub const fn contains(self, other: Self) -> bool {
        (self.0 & other.0) == other.0
    }

    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    pub const fn with_slot(self, slot_id: u8) -> Self {
        Self((self.0 & 0x00FF_FFFF) | ((slot_id as u32) << 24))
    }
}

impl core::ops::BitOr for TrbFlags {
    type Output = Self;
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl core::ops::BitOrAssign for TrbFlags {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

pub fn trb_to_bytes(words: [u32; 4]) -> [u8; TRB_SIZE] {
    let mut out = [0u8; TRB_SIZE];
    for (i, w) in words.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&w.to_le_bytes());
    }
    out
}

pub fn trb_from_bytes(bytes: &[u8]) -> Result<[u32; 4]> {
    if bytes.len() < TRB_SIZE {
        return Err("xhci: short trb");
    }
    let mut words = [0u32; 4];
    for (i, w) in words.iter_mut().enumerate() {
        *w = u32::from_le_bytes([
            bytes[i * 4],
            bytes[i * 4 + 1],
            bytes[i * 4 + 2],
            bytes[i * 4 + 3],
        ]);
    }
    Ok(words)
}

fn check_type(d3: u32, expected: u8) -> Result<()> {
    if ((d3 & TRB_TYPE_MASK) >> TRB_TYPE_SHIFT) as u8 != expected {
        return Err("xhci: unexpected trb type");
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SetupDataStage {
    NoData,
    Out,
    In,
}

impl SetupDataStage {
    pub fn trt(self) -> u32 {
        match self {
            Self::NoData => TRT_NO_DATA,
            Self::Out => TRT_OUT,
            Self::In => TRT_IN,
        }
    }

    pub fn from_trt(trt: u32) -> Result<Self> {
        match trt {
            TRT_NO_DATA => Ok(Self::NoData),
            TRT_OUT => Ok(Self::Out),
            TRT_IN => Ok(Self::In),
            _ => Err("xhci: invalid setup trt"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NormalTrb {
    pub buffer: u64,
    pub length: u32,
    pub td_size: u8,
    pub flags: TrbFlags,
}

impl NormalTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let d2 = (self.length & TRB_LEN_MASK)
            | ((self.td_size as u32 & 0x1F) << TRB_TD_SIZE_SHIFT);
        let d3 = (self.flags.bits() & TRB_CONTROL_MASK)
            | ((TRB_TYPE_NORMAL as u32) << TRB_TYPE_SHIFT);
        [self.buffer as u32, (self.buffer >> 32) as u32, d2, d3]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_NORMAL)?;
        Ok(Self {
            buffer: (words[0] as u64) | ((words[1] as u64) << 32),
            length: words[2] & TRB_LEN_MASK,
            td_size: ((words[2] & TRB_TD_SIZE_MASK) >> TRB_TD_SIZE_SHIFT) as u8,
            flags: TrbFlags(words[3] & TRB_CONTROL_MASK),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SetupStageTrb {
    pub bm_request_type: u8,
    pub b_request: u8,
    pub w_value: u16,
    pub w_index: u16,
    pub w_length: u16,
    pub transfer_length: u32,
    pub trt: SetupDataStage,
    pub flags: TrbFlags,
}

impl SetupStageTrb {
    pub fn control(w_value: u16, w_index: u16, w_length: u16, trt: SetupDataStage) -> Self {
        Self {
            bm_request_type: 0x80,
            b_request: 0x06,
            w_value,
            w_index,
            w_length,
            transfer_length: 8,
            trt,
            flags: TrbFlags::IDT,
        }
    }

    pub fn to_trb(self) -> [u32; 4] {
        let d0 = (self.bm_request_type as u32)
            | ((self.b_request as u32) << 8)
            | ((self.w_value as u32) << 16);
        let d1 = (self.w_index as u32) | ((self.w_length as u32) << 16);
        let d2 = self.transfer_length & TRB_LEN_MASK;
        let d3 = (self.flags.bits() & TRB_CONTROL_MASK)
            | (self.trt.trt() << TRB_TRT_SHIFT)
            | ((TRB_TYPE_SETUP_STAGE as u32) << TRB_TYPE_SHIFT);
        [d0, d1, d2, d3]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_SETUP_STAGE)?;
        let trt_raw = (words[3] >> TRB_TRT_SHIFT) & 0x3;
        Ok(Self {
            bm_request_type: words[0] as u8,
            b_request: (words[0] >> 8) as u8,
            w_value: (words[0] >> 16) as u16,
            w_index: words[1] as u16,
            w_length: (words[1] >> 16) as u16,
            transfer_length: words[2] & TRB_LEN_MASK,
            trt: SetupDataStage::from_trt(trt_raw)?,
            flags: TrbFlags(words[3] & TRB_CONTROL_MASK),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DataStageTrb {
    pub buffer: u64,
    pub length: u32,
    pub td_size: u8,
    pub direction_in: bool,
    pub flags: TrbFlags,
}

impl DataStageTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let d2 = (self.length & TRB_LEN_MASK)
            | ((self.td_size as u32 & 0x1F) << TRB_TD_SIZE_SHIFT);
        let mut d3 = (self.flags.bits() & TRB_CONTROL_MASK)
            | ((TRB_TYPE_DATA_STAGE as u32) << TRB_TYPE_SHIFT);
        if self.direction_in {
            d3 |= TRB_DIR_IN;
        }
        [self.buffer as u32, (self.buffer >> 32) as u32, d2, d3]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_DATA_STAGE)?;
        Ok(Self {
            buffer: (words[0] as u64) | ((words[1] as u64) << 32),
            length: words[2] & TRB_LEN_MASK,
            td_size: ((words[2] & TRB_TD_SIZE_MASK) >> TRB_TD_SIZE_SHIFT) as u8,
            direction_in: words[3] & TRB_DIR_IN != 0,
            flags: TrbFlags(words[3] & TRB_CONTROL_MASK),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct StatusStageTrb {
    pub direction_in: bool,
    pub flags: TrbFlags,
}

impl StatusStageTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let mut d3 = (self.flags.bits() & TRB_CONTROL_MASK)
            | ((TRB_TYPE_STATUS_STAGE as u32) << TRB_TYPE_SHIFT);
        if self.direction_in {
            d3 |= TRB_DIR_IN;
        }
        [0, 0, 0, d3]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_STATUS_STAGE)?;
        Ok(Self {
            direction_in: words[3] & TRB_DIR_IN != 0,
            flags: TrbFlags(words[3] & TRB_CONTROL_MASK),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkTrb {
    pub segment: u64,
    pub toggle_cycle: bool,
    pub flags: TrbFlags,
}

impl LinkTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let mut d3 = (self.flags.bits() & TRB_CYCLE)
            | ((TRB_TYPE_LINK as u32) << TRB_TYPE_SHIFT);
        if self.toggle_cycle {
            d3 |= TRB_LINK_TC;
        }
        [self.segment as u32, (self.segment >> 32) as u32, 0, d3]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_LINK)?;
        Ok(Self {
            segment: (words[0] as u64) | ((words[1] as u64) << 32),
            toggle_cycle: words[3] & TRB_LINK_TC != 0,
            flags: TrbFlags(words[3] & TRB_CYCLE),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnableSlotCommandTrb {
    pub flags: TrbFlags,
}

impl EnableSlotCommandTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let d3 = (self.flags.bits() & TRB_CMD_FLAG_MASK)
            | ((TRB_TYPE_ENABLE_SLOT_CMD as u32) << TRB_TYPE_SHIFT);
        [0, 0, 0, d3]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_ENABLE_SLOT_CMD)?;
        Ok(Self { flags: TrbFlags(words[3] & TRB_CMD_FLAG_MASK) })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DisableSlotCommandTrb {
    pub flags: TrbFlags,
}

impl DisableSlotCommandTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let d3 = (self.flags.bits() & TRB_CMD_FLAG_MASK)
            | ((TRB_TYPE_DISABLE_SLOT_CMD as u32) << TRB_TYPE_SHIFT);
        [0, 0, 0, d3]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_DISABLE_SLOT_CMD)?;
        Ok(Self { flags: TrbFlags(words[3] & TRB_CMD_FLAG_MASK) })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AddressDeviceCommandTrb {
    pub input_context: u64,
    pub bsr: bool,
    pub flags: TrbFlags,
}

impl AddressDeviceCommandTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let mut d3 = (self.flags.bits() & TRB_CMD_FLAG_MASK)
            | ((TRB_TYPE_ADDRESS_DEVICE_CMD as u32) << TRB_TYPE_SHIFT);
        if self.bsr {
            d3 |= TRB_BEI;
        }
        [
            self.input_context as u32,
            (self.input_context >> 32) as u32,
            0,
            d3,
        ]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_ADDRESS_DEVICE_CMD)?;
        Ok(Self {
            input_context: (words[0] as u64) | ((words[1] as u64) << 32),
            bsr: words[3] & TRB_BEI != 0,
            flags: TrbFlags(words[3] & TRB_CMD_FLAG_MASK),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigureEndpointCommandTrb {
    pub input_context: u64,
    pub deconfigure: bool,
    pub flags: TrbFlags,
}

impl ConfigureEndpointCommandTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let mut d3 = (self.flags.bits() & TRB_CMD_FLAG_MASK)
            | ((TRB_TYPE_CONFIGURE_ENDPOINT_CMD as u32) << TRB_TYPE_SHIFT);
        if self.deconfigure {
            d3 |= TRB_BEI;
        }
        [
            self.input_context as u32,
            (self.input_context >> 32) as u32,
            0,
            d3,
        ]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_CONFIGURE_ENDPOINT_CMD)?;
        Ok(Self {
            input_context: (words[0] as u64) | ((words[1] as u64) << 32),
            deconfigure: words[3] & TRB_BEI != 0,
            flags: TrbFlags(words[3] & TRB_CMD_FLAG_MASK),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EvaluateContextCommandTrb {
    pub input_context: u64,
    pub flags: TrbFlags,
}

impl EvaluateContextCommandTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let d3 = (self.flags.bits() & TRB_CMD_FLAG_MASK)
            | ((TRB_TYPE_EVALUATE_CONTEXT_CMD as u32) << TRB_TYPE_SHIFT);
        [
            self.input_context as u32,
            (self.input_context >> 32) as u32,
            0,
            d3,
        ]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_EVALUATE_CONTEXT_CMD)?;
        Ok(Self {
            input_context: (words[0] as u64) | ((words[1] as u64) << 32),
            flags: TrbFlags(words[3] & TRB_CMD_FLAG_MASK),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NoOpCommandTrb {
    pub flags: TrbFlags,
}

impl NoOpCommandTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let d3 = (self.flags.bits() & TRB_CMD_FLAG_MASK)
            | ((TRB_TYPE_NOOP_CMD as u32) << TRB_TYPE_SHIFT);
        [0, 0, 0, d3]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_NOOP_CMD)?;
        Ok(Self { flags: TrbFlags(words[3] & TRB_CMD_FLAG_MASK) })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TransferEventTrb {
    pub trb_pointer: u64,
    pub length: u32,
    pub completion_code: u8,
    pub slot_id: u8,
    pub event_data: bool,
    pub flags: TrbFlags,
}

impl TransferEventTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let d2 = (self.length & TRB_EVENT_LEN_MASK) | ((self.completion_code as u32) << 24);
        let mut d3 = (self.flags.bits() & TRB_CYCLE)
            | ((TRB_TYPE_TRANSFER_EVENT as u32) << TRB_TYPE_SHIFT)
            | ((self.slot_id as u32) << 24);
        if self.event_data {
            d3 |= TRB_ISP;
        }
        [
            self.trb_pointer as u32,
            (self.trb_pointer >> 32) as u32,
            d2,
            d3,
        ]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_TRANSFER_EVENT)?;
        Ok(Self {
            trb_pointer: (words[0] as u64) | ((words[1] as u64) << 32),
            length: words[2] & TRB_EVENT_LEN_MASK,
            completion_code: (words[2] >> 24) as u8,
            slot_id: (words[3] >> 24) as u8,
            event_data: words[3] & TRB_ISP != 0,
            flags: TrbFlags(words[3] & TRB_CYCLE),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CommandCompletionEventTrb {
    pub command_trb_pointer: u64,
    pub completion_code: u8,
    pub slot_id: u8,
    pub flags: TrbFlags,
}

impl CommandCompletionEventTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let d2 = (self.completion_code as u32) << 24;
        let d3 = (self.flags.bits() & TRB_CYCLE)
            | ((TRB_TYPE_CMD_COMPLETION_EVENT as u32) << TRB_TYPE_SHIFT)
            | ((self.slot_id as u32) << 24);
        [
            self.command_trb_pointer as u32,
            (self.command_trb_pointer >> 32) as u32,
            d2,
            d3,
        ]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_CMD_COMPLETION_EVENT)?;
        Ok(Self {
            command_trb_pointer: (words[0] as u64) | ((words[1] as u64) << 32),
            completion_code: (words[2] >> 24) as u8,
            slot_id: (words[3] >> 24) as u8,
            flags: TrbFlags(words[3] & TRB_CYCLE),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PortStatusChangeEventTrb {
    pub port_id: u8,
    pub flags: TrbFlags,
}

impl PortStatusChangeEventTrb {
    pub fn to_trb(self) -> [u32; 4] {
        let d0 = (self.port_id as u32) << 24;
        let d3 = (self.flags.bits() & TRB_CYCLE)
            | ((TRB_TYPE_PORT_STATUS_CHANGE_EVENT as u32) << TRB_TYPE_SHIFT);
        [d0, 0, 0, d3]
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        check_type(words[3], TRB_TYPE_PORT_STATUS_CHANGE_EVENT)?;
        Ok(Self {
            port_id: (words[0] >> 24) as u8,
            flags: TrbFlags(words[3] & TRB_CYCLE),
        })
    }
}

macro_rules! trb_byte_codec {
    ($($ty:ty),+ $(,)?) => {
        $(
            impl $ty {
                pub fn to_bytes(self) -> [u8; TRB_SIZE] {
                    trb_to_bytes(self.to_trb())
                }

                pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
                    Self::from_trb(trb_from_bytes(bytes)?)
                }
            }
        )+
    };
}

trb_byte_codec!(
    NormalTrb,
    SetupStageTrb,
    DataStageTrb,
    StatusStageTrb,
    LinkTrb,
    EnableSlotCommandTrb,
    DisableSlotCommandTrb,
    AddressDeviceCommandTrb,
    ConfigureEndpointCommandTrb,
    EvaluateContextCommandTrb,
    NoOpCommandTrb,
    TransferEventTrb,
    CommandCompletionEventTrb,
    PortStatusChangeEventTrb,
);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trb {
    Normal(NormalTrb),
    SetupStage(SetupStageTrb),
    DataStage(DataStageTrb),
    StatusStage(StatusStageTrb),
    Link(LinkTrb),
    EnableSlotCommand(EnableSlotCommandTrb),
    DisableSlotCommand(DisableSlotCommandTrb),
    AddressDeviceCommand(AddressDeviceCommandTrb),
    ConfigureEndpointCommand(ConfigureEndpointCommandTrb),
    EvaluateContextCommand(EvaluateContextCommandTrb),
    NoOpCommand(NoOpCommandTrb),
    TransferEvent(TransferEventTrb),
    CommandCompletionEvent(CommandCompletionEventTrb),
    PortStatusChangeEvent(PortStatusChangeEventTrb),
    Unknown { trb_type: u8, dwords: [u32; 4] },
}

impl Trb {
    pub fn trb_type(&self) -> u8 {
        match self {
            Self::Normal(_) => TRB_TYPE_NORMAL,
            Self::SetupStage(_) => TRB_TYPE_SETUP_STAGE,
            Self::DataStage(_) => TRB_TYPE_DATA_STAGE,
            Self::StatusStage(_) => TRB_TYPE_STATUS_STAGE,
            Self::Link(_) => TRB_TYPE_LINK,
            Self::EnableSlotCommand(_) => TRB_TYPE_ENABLE_SLOT_CMD,
            Self::DisableSlotCommand(_) => TRB_TYPE_DISABLE_SLOT_CMD,
            Self::AddressDeviceCommand(_) => TRB_TYPE_ADDRESS_DEVICE_CMD,
            Self::ConfigureEndpointCommand(_) => TRB_TYPE_CONFIGURE_ENDPOINT_CMD,
            Self::EvaluateContextCommand(_) => TRB_TYPE_EVALUATE_CONTEXT_CMD,
            Self::NoOpCommand(_) => TRB_TYPE_NOOP_CMD,
            Self::TransferEvent(_) => TRB_TYPE_TRANSFER_EVENT,
            Self::CommandCompletionEvent(_) => TRB_TYPE_CMD_COMPLETION_EVENT,
            Self::PortStatusChangeEvent(_) => TRB_TYPE_PORT_STATUS_CHANGE_EVENT,
            Self::Unknown { trb_type, .. } => *trb_type,
        }
    }

    pub fn to_trb(self) -> [u32; 4] {
        match self {
            Self::Normal(t) => t.to_trb(),
            Self::SetupStage(t) => t.to_trb(),
            Self::DataStage(t) => t.to_trb(),
            Self::StatusStage(t) => t.to_trb(),
            Self::Link(t) => t.to_trb(),
            Self::EnableSlotCommand(t) => t.to_trb(),
            Self::DisableSlotCommand(t) => t.to_trb(),
            Self::AddressDeviceCommand(t) => t.to_trb(),
            Self::ConfigureEndpointCommand(t) => t.to_trb(),
            Self::EvaluateContextCommand(t) => t.to_trb(),
            Self::NoOpCommand(t) => t.to_trb(),
            Self::TransferEvent(t) => t.to_trb(),
            Self::CommandCompletionEvent(t) => t.to_trb(),
            Self::PortStatusChangeEvent(t) => t.to_trb(),
            Self::Unknown { dwords, .. } => dwords,
        }
    }

    pub fn from_trb(words: [u32; 4]) -> Result<Self> {
        let trb_type = ((words[3] & TRB_TYPE_MASK) >> TRB_TYPE_SHIFT) as u8;
        Ok(match trb_type {
            TRB_TYPE_NORMAL => Self::Normal(NormalTrb::from_trb(words)?),
            TRB_TYPE_SETUP_STAGE => Self::SetupStage(SetupStageTrb::from_trb(words)?),
            TRB_TYPE_DATA_STAGE => Self::DataStage(DataStageTrb::from_trb(words)?),
            TRB_TYPE_STATUS_STAGE => Self::StatusStage(StatusStageTrb::from_trb(words)?),
            TRB_TYPE_LINK => Self::Link(LinkTrb::from_trb(words)?),
            TRB_TYPE_ENABLE_SLOT_CMD => {
                Self::EnableSlotCommand(EnableSlotCommandTrb::from_trb(words)?)
            }
            TRB_TYPE_DISABLE_SLOT_CMD => {
                Self::DisableSlotCommand(DisableSlotCommandTrb::from_trb(words)?)
            }
            TRB_TYPE_ADDRESS_DEVICE_CMD => {
                Self::AddressDeviceCommand(AddressDeviceCommandTrb::from_trb(words)?)
            }
            TRB_TYPE_CONFIGURE_ENDPOINT_CMD => {
                Self::ConfigureEndpointCommand(ConfigureEndpointCommandTrb::from_trb(words)?)
            }
            TRB_TYPE_EVALUATE_CONTEXT_CMD => {
                Self::EvaluateContextCommand(EvaluateContextCommandTrb::from_trb(words)?)
            }
            TRB_TYPE_NOOP_CMD => Self::NoOpCommand(NoOpCommandTrb::from_trb(words)?),
            TRB_TYPE_TRANSFER_EVENT => Self::TransferEvent(TransferEventTrb::from_trb(words)?),
            TRB_TYPE_CMD_COMPLETION_EVENT => {
                Self::CommandCompletionEvent(CommandCompletionEventTrb::from_trb(words)?)
            }
            TRB_TYPE_PORT_STATUS_CHANGE_EVENT => {
                Self::PortStatusChangeEvent(PortStatusChangeEventTrb::from_trb(words)?)
            }
            other => Self::Unknown { trb_type: other, dwords: words },
        })
    }

    pub fn to_bytes(self) -> [u8; TRB_SIZE] {
        trb_to_bytes(self.to_trb())
    }

    pub fn from_bytes(bytes: &[u8]) -> Result<Self> {
        Self::from_trb(trb_from_bytes(bytes)?)
    }
}

// ---------------------------------------------------------------------------
// Host controller core
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TrbRing {
    pub buf: DmaBuf,
    /// Total slots including the trailing Link TRB slot.
    pub slots: usize,
    pub enqueue: usize,
    pub cycle: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EventRing {
    pub buf: DmaBuf,
    pub erst: DmaBuf,
    pub slots: usize,
    pub dequeue: usize,
    pub cycle: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InitConfig {
    /// Slots enabled in CONFIG; 0 selects `Caps::max_slots`.
    pub max_slots_en: u8,
    pub cmd_ring_slots: usize,
    pub event_ring_slots: usize,
}

impl Default for InitConfig {
    fn default() -> Self {
        Self {
            max_slots_en: 0,
            cmd_ring_slots: DEFAULT_CMD_RING_SLOTS,
            event_ring_slots: DEFAULT_EVENT_RING_SLOTS,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InitInfo {
    pub max_slots_en: u8,
    pub dcbaa: DmaBuf,
    pub dcbaa_entries: usize,
    pub cmd_ring: TrbRing,
    pub event_ring: EventRing,
}

pub struct Xhci<'a, R: XhciRegs, D: XhciDma> {
    regs: &'a R,
    dma: &'a mut D,
    caps: Caps,
    poll_limit: usize,
    max_slots_en: u8,
}

fn validate_producer_slots(slots: usize) -> Result<()> {
    if slots < 2 || !slots.is_power_of_two() {
        return Err("xhci: invalid ring slots");
    }
    Ok(())
}

fn validate_event_slots(slots: usize) -> Result<()> {
    if !(2..=0xFFFF).contains(&slots) {
        return Err("xhci: invalid event ring slots");
    }
    Ok(())
}

impl<'a, R: XhciRegs, D: XhciDma> Xhci<'a, R, D> {
    pub fn new(regs: &'a R, dma: &'a mut D) -> Self {
        let caps = Caps::probe(regs);
        let max_slots_en = caps.max_slots;
        Self { regs, dma, caps, poll_limit: DEFAULT_POLL_LIMIT, max_slots_en }
    }

    pub fn caps(&self) -> &Caps {
        &self.caps
    }

    pub fn usbcmd(&self) -> u32 {
        self.regs.read32(self.caps.usbcmd_off())
    }

    pub fn usbsts(&self) -> u32 {
        self.regs.read32(self.caps.usbsts_off())
    }

    pub fn set_poll_limit(&mut self, limit: usize) {
        self.poll_limit = limit;
    }

    pub fn with_poll_limit(mut self, limit: usize) -> Self {
        self.set_poll_limit(limit);
        self
    }

    pub fn poll_limit(&self) -> usize {
        self.poll_limit
    }

    pub fn dma_mut(&mut self) -> &mut D {
        self.dma
    }

    fn write64_split(&self, off: usize, val: u64) {
        self.regs.write32(off, val as u32);
        self.regs.write32(off + 4, (val >> 32) as u32);
    }

    /// Clear USBCMD.RS and wait for USBSTS.HCH.
    pub fn halt(&mut self) -> Result<()> {
        let cmd_off = self.caps.usbcmd_off();
        let sts_off = self.caps.usbsts_off();
        let cmd = self.regs.read32(cmd_off);
        self.regs.write32(cmd_off, cmd & !USBCMD_RS);
        for _ in 0..self.poll_limit {
            if self.regs.read32(sts_off) & USBSTS_HCH != 0 {
                return Ok(());
            }
        }
        Err("xhci: halt timeout")
    }

    /// Assert USBCMD.HCRST and wait for HCRST=0 and USBSTS.CNR=0.
    pub fn reset(&mut self) -> Result<()> {
        let cmd_off = self.caps.usbcmd_off();
        let sts_off = self.caps.usbsts_off();
        let cmd = self.regs.read32(cmd_off);
        self.regs.write32(cmd_off, (cmd & !USBCMD_RS) | USBCMD_HCRST);
        for _ in 0..self.poll_limit {
            let c = self.regs.read32(cmd_off);
            let s = self.regs.read32(sts_off);
            if c & USBCMD_HCRST == 0 && s & USBSTS_CNR == 0 {
                return Ok(());
            }
        }
        Err("xhci: reset timeout")
    }

    pub fn program_config(&mut self, max_slots_en: u8) -> Result<()> {
        if max_slots_en == 0 || max_slots_en > self.caps.max_slots {
            return Err("xhci: invalid max_slots_en");
        }
        self.regs.write32(self.caps.config_off(), max_slots_en as u32);
        self.max_slots_en = max_slots_en;
        Ok(())
    }

    pub fn program_dcbaa(&mut self, dcbaa_phys: u64) -> Result<()> {
        if dcbaa_phys & 0x3F != 0 {
            return Err("xhci: dcbaa not 64-byte aligned");
        }
        self.write64_split(self.caps.dcbaap_off(), dcbaa_phys);
        Ok(())
    }

    pub fn program_command_ring(&mut self, ring_phys: u64, rcs: bool) -> Result<()> {
        if ring_phys & 0x3F != 0 {
            return Err("xhci: command ring not 64-byte aligned");
        }
        let val = (ring_phys & CRCR_PTR_MASK) | if rcs { CRCR_RCS } else { 0 };
        self.write64_split(self.caps.crcr_off(), val);
        Ok(())
    }

    /// Program Interrupter 0: ERSTSZ, ERSTBA, ERDP and IMAN (IE + clear IP).
    pub fn program_event_ring(&mut self, erst_size: u32, erst_phys: u64, erdp: u64) -> Result<()> {
        if erst_size == 0 || erst_size > self.caps.max_erst_segments() {
            return Err("xhci: invalid erst size");
        }
        if erst_phys & 0x3F != 0 {
            return Err("xhci: erst not 64-byte aligned");
        }
        if erdp & 0xF != 0 {
            return Err("xhci: erdp not 16-byte aligned");
        }
        self.regs.write32(self.caps.erstsz_off(), erst_size);
        self.write64_split(self.caps.erstba_off(), erst_phys);
        self.write64_split(self.caps.erdp_off(), erdp);
        self.regs.write32(self.caps.iman_off(), IMAN_IE | IMAN_IP);
        Ok(())
    }

    /// Set USBCMD.RS | INTE and wait for USBSTS.HCH=0.
    pub fn start(&mut self) -> Result<()> {
        let cmd_off = self.caps.usbcmd_off();
        let sts_off = self.caps.usbsts_off();
        let cmd = self.regs.read32(cmd_off);
        self.regs
            .write32(cmd_off, (cmd & !USBCMD_HCRST) | USBCMD_RS | USBCMD_INTE);
        for _ in 0..self.poll_limit {
            if self.regs.read32(sts_off) & USBSTS_HCH == 0 {
                return Ok(());
            }
        }
        Err("xhci: start timeout")
    }

    /// Full bring-up: halt, reset, allocate DCBAA/rings, program registers, start.
    pub fn init(&mut self, cfg: &InitConfig) -> Result<InitInfo> {
        validate_producer_slots(cfg.cmd_ring_slots)?;
        validate_event_slots(cfg.event_ring_slots)?;
        if self.caps.max_slots == 0 {
            return Err("xhci: no slots available");
        }
        let slots_en = if cfg.max_slots_en == 0 { self.caps.max_slots } else { cfg.max_slots_en };
        if slots_en > self.caps.max_slots {
            return Err("xhci: max_slots_en exceeds capability");
        }
        self.halt()?;
        self.reset()?;
        let dcbaa_entries = slots_en as usize + 1;
        let dcbaa = self.dma.alloc(dcbaa_entries * 8, 64)?;
        let scratch_count = usize::from(self.caps.max_scratchpad_bufs);
        if scratch_count > 0 {
            // xHCI §4.20: DCBAA[0] must point to the Scratchpad Buffer Array
            // whenever HCSPARAMS2.MaxScratchpadBufs > 0 (e.g. VIA VL805).
            let scratch_arr = self.dma.alloc(scratch_count * 8, 64)?;
            for i in 0..scratch_count {
                let page = self.dma.alloc(4096, 4096)?;
                self.dma.sync_for_device(page.phys, page.len);
                self.dma.write64(scratch_arr.id, i * 8, page.phys);
            }
            fence(Ordering::Release);
            self.dma.sync_for_device(scratch_arr.phys, scratch_arr.len);
            self.dma.write64(dcbaa.id, 0, scratch_arr.phys);
        }
        fence(Ordering::Release);
        self.dma.sync_for_device(dcbaa.phys, dcbaa.len);
        let cmd_ring = self.alloc_trb_ring(cfg.cmd_ring_slots)?;
        let event_ring = self.alloc_event_ring(cfg.event_ring_slots)?;
        self.program_config(slots_en)?;
        self.program_dcbaa(dcbaa.phys)?;
        self.program_command_ring(cmd_ring.buf.phys, true)?;
        self.program_event_ring(1, event_ring.erst.phys, event_ring.buf.phys)?;
        self.start()?;
        Ok(InitInfo {
            max_slots_en: slots_en,
            dcbaa,
            dcbaa_entries,
            cmd_ring,
            event_ring,
        })
    }

    /// Allocate a zeroed producer ring (last slot reserved for a Link TRB).
    pub fn alloc_trb_ring(&mut self, slots: usize) -> Result<TrbRing> {
        validate_producer_slots(slots)?;
        let buf = self.dma.alloc(slots * TRB_SIZE, 64)?;
        let link = Trb::Link(LinkTrb {
            segment: buf.phys,
            toggle_cycle: true,
            flags: TrbFlags::CYCLE,
        });
        let off = (slots - 1) * TRB_SIZE;
        for (i, w) in link.to_trb().iter().enumerate() {
            self.dma.write32(buf.id, off + i * 4, *w);
        }
        fence(Ordering::Release);
        self.dma.sync_for_device(buf.phys, buf.len);
        Ok(TrbRing { buf, slots, enqueue: 0, cycle: true })
    }

    /// Allocate a single-segment event ring plus its 1-entry ERST.
    pub fn alloc_event_ring(&mut self, slots: usize) -> Result<EventRing> {
        validate_event_slots(slots)?;
        let buf = self.dma.alloc(slots * TRB_SIZE, 64)?;
        let erst = self.dma.alloc(ERST_ENTRY_SIZE, 64)?;
        self.dma.write64(erst.id, 0, buf.phys);
        self.dma.write32(erst.id, 8, slots as u32);
        self.dma.write32(erst.id, 12, 0);
        fence(Ordering::Release);
        self.dma.sync_for_device(buf.phys, buf.len);
        self.dma.sync_for_device(erst.phys, erst.len);
        Ok(EventRing { buf, erst, slots, dequeue: 0, cycle: true })
    }

    fn enqueue_trb(&mut self, ring: &mut TrbRing, trb: &Trb) {
        let mut words = trb.to_trb();
        words[3] = (words[3] & !TRB_CYCLE) | if ring.cycle { TRB_CYCLE } else { 0 };
        let off = ring.enqueue * TRB_SIZE;
        for (i, w) in words.iter().enumerate() {
            self.dma.write32(ring.buf.id, off + i * 4, *w);
        }
        ring.enqueue += 1;
        if ring.enqueue == ring.slots - 1 {
            let link = Trb::Link(LinkTrb {
                segment: ring.buf.phys,
                toggle_cycle: true,
                flags: TrbFlags(if ring.cycle { TRB_CYCLE } else { 0 }),
            });
            let loff = (ring.slots - 1) * TRB_SIZE;
            for (i, w) in link.to_trb().iter().enumerate() {
                self.dma.write32(ring.buf.id, loff + i * 4, *w);
            }
            ring.enqueue = 0;
            ring.cycle = !ring.cycle;
        }
    }

    /// Release fence, then DMA sync: call before any doorbell.
    fn publish_ring(&mut self, ring: &TrbRing) {
        fence(Ordering::Release);
        self.dma.sync_for_device(ring.buf.phys, ring.buf.len);
    }

    pub fn host_doorbell_off(&self) -> usize {
        self.caps.doorbell_base()
    }

    pub fn device_doorbell_off(&self, slot_id: u8) -> Result<usize> {
        let limit = self.max_slots_en.min(self.caps.max_slots);
        if slot_id == 0 || slot_id > limit {
            return Err("xhci: invalid slot id");
        }
        // xHCI §5.6: DB0 = Host Controller, DBn = Device Slot n (1..=MaxSlots).
        Ok(self.caps.doorbell_base() + 4 * (slot_id as usize))
    }

    pub fn ring_host_doorbell(&mut self) {
        self.regs.write32(self.host_doorbell_off(), 0);
    }

    pub fn ring_device_doorbell(&mut self, slot_id: u8, target: u8) -> Result<()> {
        let off = self.device_doorbell_off(slot_id)?;
        self.regs.write32(off, target as u32);
        Ok(())
    }

    pub fn submit_command(&mut self, ring: &mut TrbRing, cmd: &Trb) -> Result<()> {
        self.enqueue_trb(ring, cmd);
        self.publish_ring(ring);
        self.ring_host_doorbell();
        Ok(())
    }

    pub fn submit_transfer(
        &mut self,
        ring: &mut TrbRing,
        trbs: &[Trb],
        slot_id: u8,
        target: u8,
    ) -> Result<()> {
        let off = self.device_doorbell_off(slot_id)?;
        if trbs.is_empty() {
            return Err("xhci: empty transfer");
        }
        for trb in trbs {
            self.enqueue_trb(ring, trb);
        }
        self.publish_ring(ring);
        self.regs.write32(off, target as u32);
        Ok(())
    }

    pub fn submit_control_transfer(
        &mut self,
        ring: &mut TrbRing,
        setup: &SetupStageTrb,
        data: Option<&DataStageTrb>,
        status: &StatusStageTrb,
        slot_id: u8,
        target: u8,
    ) -> Result<()> {
        let off = self.device_doorbell_off(slot_id)?;
        self.enqueue_trb(ring, &Trb::SetupStage(*setup));
        if let Some(d) = data {
            self.enqueue_trb(ring, &Trb::DataStage(*d));
        }
        self.enqueue_trb(ring, &Trb::StatusStage(*status));
        self.publish_ring(ring);
        self.regs.write32(off, target as u32);
        Ok(())
    }

    /// Consume the next cycle-matching event TRB, if any, and advance ERDP.
    pub fn next_event(&mut self, ring: &mut EventRing) -> Result<Option<Trb>> {
        self.dma.sync_for_cpu(ring.buf.phys, ring.buf.len);
        fence(Ordering::Acquire);
        let off = ring.dequeue * TRB_SIZE;
        let mut words = [0u32; 4];
        for (i, w) in words.iter_mut().enumerate() {
            *w = self.dma.read32(ring.buf.id, off + i * 4);
        }
        let cycle = words[3] & TRB_CYCLE != 0;
        if cycle != ring.cycle {
            return Ok(None);
        }
        ring.dequeue += 1;
        if ring.dequeue == ring.slots {
            ring.dequeue = 0;
            ring.cycle = !ring.cycle;
        }
        let erdp = ring.buf.phys + (ring.dequeue as u64) * TRB_SIZE as u64;
        self.write64_split(self.caps.erdp_off(), erdp | ERDP_EHB);
        Trb::from_trb(words).map(Some)
    }

    /// Poll `next_event` up to `poll_limit` times.
    pub fn wait_event(&mut self, ring: &mut EventRing) -> Result<Trb> {
        for _ in 0..self.poll_limit {
            if let Some(ev) = self.next_event(ring)? {
                return Ok(ev);
            }
        }
        Err("xhci: event timeout")
    }

    pub fn portsc_off(&self, port: u8) -> Result<usize> {
        self.caps.portsc_off(port)
    }

    pub fn read_portsc(&self, port: u8) -> Result<u32> {
        Ok(self.regs.read32(self.portsc_off(port)?))
    }

    /// Safe PORTSC update: `set` holds RWS/trigger bits to assert, `clear`
    /// holds RWS bits to clear and W1C bits (incl. PED = disable) to write-1.
    pub fn update_portsc(&self, port: u8, set: u32, clear: u32) -> Result<u32> {
        let off = self.portsc_off(port)?;
        let cur = self.regs.read32(off);
        let next = portsc_next_value(cur, set, clear);
        self.regs.write32(off, next);
        Ok(next)
    }

    pub fn clear_port_change_bits(&self, port: u8, bits: u32) -> Result<u32> {
        self.update_portsc(port, 0, bits & PORTSC_CHANGE_MASK)
    }

    pub fn port_power(&self, port: u8, on: bool) -> Result<u32> {
        if on {
            self.update_portsc(port, PORTSC_PP, 0)
        } else {
            self.update_portsc(port, 0, PORTSC_PP)
        }
    }

    /// Disable the port by writing 1 to PED (RW1C); PP is preserved.
    pub fn port_disable(&self, port: u8) -> Result<u32> {
        self.update_portsc(port, 0, PORTSC_PED)
    }

    /// Power the port if needed and issue a port reset; returns post-reset status.
    pub fn port_enable(&self, port: u8) -> Result<u32> {
        let cur = self.read_portsc(port)?;
        if cur & PORTSC_CCS == 0 {
            return Err("xhci: port not connected");
        }
        if cur & PORTSC_PP == 0 {
            self.update_portsc(port, PORTSC_PP, 0)?;
        }
        self.reset_port(port)
    }

    pub fn set_port_link_state(&self, port: u8, state: PortLinkState) -> Result<u32> {
        let set = ((state.code() as u32) << PORTSC_PLS_SHIFT) | PORTSC_LWS;
        self.update_portsc(port, set, PORTSC_PLS_MASK)
    }

    /// Reset the port: preserve RWS state, assert PR, poll PR=0, verify PED,
    /// then clear PRC via W1C.
    pub fn reset_port(&self, port: u8) -> Result<u32> {
        let off = self.portsc_off(port)?;
        let cur = self.regs.read32(off);
        if cur & PORTSC_CCS == 0 {
            return Err("xhci: port not connected");
        }
        // Clear PLS (the port may still be in Polling after power-on) before
        // asserting PR; preserving PLS=7 can leave the reset incomplete.
        let reset_val = portsc_next_value(cur, PORTSC_PR, PORTSC_PLS_MASK);
        self.regs.write32(off, reset_val);
        let mut status = 0u32;
        let mut done = false;
        for _ in 0..self.poll_limit {
            status = self.regs.read32(off);
            if status & PORTSC_PR == 0
                && status & PORTSC_PED != 0
                && status & PORTSC_PLS_MASK == 0
            {
                done = true;
                break;
            }
        }
        if !done {
            return Err("xhci: port reset timeout");
        }
        if status & PORTSC_PRC != 0 {
            let clear_val = portsc_next_value(status, 0, PORTSC_PRC);
            self.regs.write32(off, clear_val);
        }
        Ok(status)
    }
}

// ---------------------------------------------------------------------------
// Root-hub port status/control
// ---------------------------------------------------------------------------

pub const PORTSC_CCS: u32 = 1 << 0;
pub const PORTSC_PED: u32 = 1 << 1;
pub const PORTSC_OCA: u32 = 1 << 3;
pub const PORTSC_PR: u32 = 1 << 4;
pub const PORTSC_PLS_SHIFT: u32 = 5;
pub const PORTSC_PLS_MASK: u32 = 0xF << PORTSC_PLS_SHIFT;
pub const PORTSC_PP: u32 = 1 << 9;
pub const PORTSC_SPEED_SHIFT: u32 = 10;
pub const PORTSC_SPEED_MASK: u32 = 0xF << PORTSC_SPEED_SHIFT;
pub const PORTSC_PIC_SHIFT: u32 = 14;
pub const PORTSC_PIC_MASK: u32 = 0x3 << PORTSC_PIC_SHIFT;
pub const PORTSC_LWS: u32 = 1 << 16;
pub const PORTSC_CSC: u32 = 1 << 17;
pub const PORTSC_PEC: u32 = 1 << 18;
pub const PORTSC_WRC: u32 = 1 << 19;
pub const PORTSC_OCC: u32 = 1 << 20;
pub const PORTSC_PRC: u32 = 1 << 21;
pub const PORTSC_PLC: u32 = 1 << 22;
pub const PORTSC_CEC: u32 = 1 << 23;
pub const PORTSC_CAS: u32 = 1 << 24;
pub const PORTSC_WAKE: u32 = 1 << 25;
pub const PORTSC_WCE: u32 = 1 << 26;
pub const PORTSC_WDE: u32 = 1 << 27;
pub const PORTSC_WOE: u32 = 1 << 28;
pub const PORTSC_DR: u32 = 1 << 30;

pub const PORTSC_CHANGE_MASK: u32 =
    PORTSC_CSC | PORTSC_PEC | PORTSC_WRC | PORTSC_OCC | PORTSC_PRC | PORTSC_PLC | PORTSC_CEC;
/// PED is write-1-to-disable; change bits are write-1-to-clear.
pub const PORTSC_W1C_MASK: u32 = PORTSC_CHANGE_MASK | PORTSC_PED;
pub const PORTSC_RO_MASK: u32 = PORTSC_CCS | PORTSC_OCA | PORTSC_SPEED_MASK | PORTSC_CAS | PORTSC_DR;
pub const PORTSC_TRIGGER_MASK: u32 = PORTSC_PR | PORTSC_LWS;
/// RWS/state bits safe to write back during read-modify-write.
pub const PORTSC_PRESERVE_MASK: u32 = PORTSC_PLS_MASK
    | PORTSC_PP
    | PORTSC_PIC_MASK
    | PORTSC_WAKE
    | PORTSC_WCE
    | PORTSC_WDE
    | PORTSC_WOE;

/// Compute a safe PORTSC write value from the current read value.
pub fn portsc_next_value(cur: u32, set: u32, clear: u32) -> u32 {
    let mut next = cur & PORTSC_PRESERVE_MASK;
    next &= !(clear & PORTSC_PRESERVE_MASK);
    next |= set & PORTSC_PRESERVE_MASK;
    next |= set & PORTSC_TRIGGER_MASK;
    next |= clear & PORTSC_W1C_MASK;
    next
}

pub fn port_connected(portsc: u32) -> bool {
    portsc & PORTSC_CCS != 0
}

pub fn port_enabled(portsc: u32) -> bool {
    portsc & PORTSC_PED != 0
}

pub fn port_change_bits(portsc: u32) -> u32 {
    portsc & PORTSC_CHANGE_MASK
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortSpeed {
    Undefined,
    Full,
    Low,
    High,
    Super,
    SuperPlus,
}

impl PortSpeed {
    pub fn from_code(code: u8) -> Self {
        match code {
            1 => Self::Full,
            2 => Self::Low,
            3 => Self::High,
            4 => Self::Super,
            5 => Self::SuperPlus,
            _ => Self::Undefined,
        }
    }

    pub fn from_portsc(portsc: u32) -> Self {
        Self::from_code(((portsc & PORTSC_SPEED_MASK) >> PORTSC_SPEED_SHIFT) as u8)
    }

    pub fn code(self) -> u8 {
        match self {
            Self::Undefined => 0,
            Self::Full => 1,
            Self::Low => 2,
            Self::High => 3,
            Self::Super => 4,
            Self::SuperPlus => 5,
        }
    }

    pub fn mbps(self) -> u32 {
        match self {
            Self::Undefined => 0,
            Self::Full => 12,
            Self::Low => 1,
            Self::High => 480,
            Self::Super => 5000,
            Self::SuperPlus => 10000,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PortLinkState {
    U0,
    U1,
    U2,
    U3,
    Disabled,
    RxDetect,
    Inactive,
    Polling,
    Recovery,
    HotReset,
    Compliance,
    TestMode,
    Resume,
    Unknown(u8),
}

impl PortLinkState {
    pub fn from_portsc(portsc: u32) -> Self {
        Self::from_code(((portsc & PORTSC_PLS_MASK) >> PORTSC_PLS_SHIFT) as u8)
    }

    pub fn from_code(code: u8) -> Self {
        match code {
            0 => Self::U0,
            1 => Self::U1,
            2 => Self::U2,
            3 => Self::U3,
            4 => Self::Disabled,
            5 => Self::RxDetect,
            6 => Self::Inactive,
            7 => Self::Polling,
            8 => Self::Recovery,
            9 => Self::HotReset,
            10 => Self::Compliance,
            11 => Self::TestMode,
            15 => Self::Resume,
            other => Self::Unknown(other),
        }
    }

    pub fn code(self) -> u8 {
        match self {
            Self::U0 => 0,
            Self::U1 => 1,
            Self::U2 => 2,
            Self::U3 => 3,
            Self::Disabled => 4,
            Self::RxDetect => 5,
            Self::Inactive => 6,
            Self::Polling => 7,
            Self::Recovery => 8,
            Self::HotReset => 9,
            Self::Compliance => 10,
            Self::TestMode => 11,
            Self::Resume => 15,
            Self::Unknown(c) => c,
        }
    }
}

// ---------------------------------------------------------------------------
// USB standard descriptors
// ---------------------------------------------------------------------------

pub const USB_DESC_DEVICE: u8 = 0x01;
pub const USB_DESC_CONFIGURATION: u8 = 0x02;
pub const USB_DESC_STRING: u8 = 0x03;
pub const USB_DESC_INTERFACE: u8 = 0x04;
pub const USB_DESC_ENDPOINT: u8 = 0x05;
pub const USB_DESC_DEVICE_QUALIFIER: u8 = 0x06;
pub const USB_DESC_OTHER_SPEED_CONFIG: u8 = 0x07;
pub const USB_DESC_INTERFACE_ASSOCIATION: u8 = 0x0B;
pub const USB_DESC_HID: u8 = 0x21;
pub const USB_DESC_HID_REPORT: u8 = 0x22;
pub const USB_DESC_CS_INTERFACE: u8 = 0x24;
pub const USB_DESC_CS_ENDPOINT: u8 = 0x25;

pub const USB_REQ_GET_DESCRIPTOR: u8 = 0x06;
pub const USB_DESC_DEVICE_LEN: usize = 18;
pub const USB_DESC_CONFIG_LEN: usize = 9;
pub const USB_DESC_INTERFACE_LEN: usize = 9;
pub const USB_DESC_ENDPOINT_LEN: usize = 7;

fn le16(bytes: &[u8], off: usize) -> u16 {
    u16::from_le_bytes([bytes[off], bytes[off + 1]])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeviceDescriptor {
    pub b_length: u8,
    pub b_descriptor_type: u8,
    pub bcd_usb: u16,
    pub b_device_class: u8,
    pub b_device_subclass: u8,
    pub b_device_protocol: u8,
    pub b_max_packet_size0: u8,
    pub id_vendor: u16,
    pub id_product: u16,
    pub bcd_device: u16,
    pub i_manufacturer: u8,
    pub i_product: u8,
    pub i_serial_number: u8,
    pub b_num_configurations: u8,
}

impl DeviceDescriptor {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < USB_DESC_DEVICE_LEN {
            return Err("usb: short device descriptor");
        }
        if bytes[1] != USB_DESC_DEVICE {
            return Err("usb: wrong device descriptor type");
        }
        if (bytes[0] as usize) < USB_DESC_DEVICE_LEN {
            return Err("usb: invalid device descriptor length");
        }
        Ok(Self {
            b_length: bytes[0],
            b_descriptor_type: bytes[1],
            bcd_usb: le16(bytes, 2),
            b_device_class: bytes[4],
            b_device_subclass: bytes[5],
            b_device_protocol: bytes[6],
            b_max_packet_size0: bytes[7],
            id_vendor: le16(bytes, 8),
            id_product: le16(bytes, 10),
            bcd_device: le16(bytes, 12),
            i_manufacturer: bytes[14],
            i_product: bytes[15],
            i_serial_number: bytes[16],
            b_num_configurations: bytes[17],
        })
    }

    pub fn to_bytes(&self) -> [u8; USB_DESC_DEVICE_LEN] {
        let mut b = [0u8; USB_DESC_DEVICE_LEN];
        b[0] = USB_DESC_DEVICE_LEN as u8;
        b[1] = USB_DESC_DEVICE;
        b[2..4].copy_from_slice(&self.bcd_usb.to_le_bytes());
        b[4] = self.b_device_class;
        b[5] = self.b_device_subclass;
        b[6] = self.b_device_protocol;
        b[7] = self.b_max_packet_size0;
        b[8..10].copy_from_slice(&self.id_vendor.to_le_bytes());
        b[10..12].copy_from_slice(&self.id_product.to_le_bytes());
        b[12..14].copy_from_slice(&self.bcd_device.to_le_bytes());
        b[14] = self.i_manufacturer;
        b[15] = self.i_product;
        b[16] = self.i_serial_number;
        b[17] = self.b_num_configurations;
        b
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfigDescriptor {
    pub b_length: u8,
    pub b_descriptor_type: u8,
    pub w_total_length: u16,
    pub b_num_interfaces: u8,
    pub b_configuration_value: u8,
    pub i_configuration: u8,
    pub bm_attributes: u8,
    pub b_max_power: u8,
}

impl ConfigDescriptor {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < USB_DESC_CONFIG_LEN {
            return Err("usb: short configuration descriptor");
        }
        if bytes[1] != USB_DESC_CONFIGURATION {
            return Err("usb: wrong configuration descriptor type");
        }
        if (bytes[0] as usize) < USB_DESC_CONFIG_LEN {
            return Err("usb: invalid configuration descriptor length");
        }
        Ok(Self {
            b_length: bytes[0],
            b_descriptor_type: bytes[1],
            w_total_length: le16(bytes, 2),
            b_num_interfaces: bytes[4],
            b_configuration_value: bytes[5],
            i_configuration: bytes[6],
            bm_attributes: bytes[7],
            b_max_power: bytes[8],
        })
    }

    pub fn to_bytes(&self) -> [u8; USB_DESC_CONFIG_LEN] {
        let mut b = [0u8; USB_DESC_CONFIG_LEN];
        b[0] = USB_DESC_CONFIG_LEN as u8;
        b[1] = USB_DESC_CONFIGURATION;
        b[2..4].copy_from_slice(&self.w_total_length.to_le_bytes());
        b[4] = self.b_num_interfaces;
        b[5] = self.b_configuration_value;
        b[6] = self.i_configuration;
        b[7] = self.bm_attributes;
        b[8] = self.b_max_power;
        b
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterfaceDescriptor {
    pub b_length: u8,
    pub b_descriptor_type: u8,
    pub b_interface_number: u8,
    pub b_alternate_setting: u8,
    pub b_num_endpoints: u8,
    pub b_interface_class: u8,
    pub b_interface_subclass: u8,
    pub b_interface_protocol: u8,
    pub i_interface: u8,
}

impl InterfaceDescriptor {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < USB_DESC_INTERFACE_LEN {
            return Err("usb: short interface descriptor");
        }
        if bytes[1] != USB_DESC_INTERFACE {
            return Err("usb: wrong interface descriptor type");
        }
        if (bytes[0] as usize) < USB_DESC_INTERFACE_LEN {
            return Err("usb: invalid interface descriptor length");
        }
        Ok(Self {
            b_length: bytes[0],
            b_descriptor_type: bytes[1],
            b_interface_number: bytes[2],
            b_alternate_setting: bytes[3],
            b_num_endpoints: bytes[4],
            b_interface_class: bytes[5],
            b_interface_subclass: bytes[6],
            b_interface_protocol: bytes[7],
            i_interface: bytes[8],
        })
    }

    pub fn to_bytes(&self) -> [u8; USB_DESC_INTERFACE_LEN] {
        let mut b = [0u8; USB_DESC_INTERFACE_LEN];
        b[0] = USB_DESC_INTERFACE_LEN as u8;
        b[1] = USB_DESC_INTERFACE;
        b[2] = self.b_interface_number;
        b[3] = self.b_alternate_setting;
        b[4] = self.b_num_endpoints;
        b[5] = self.b_interface_class;
        b[6] = self.b_interface_subclass;
        b[7] = self.b_interface_protocol;
        b[8] = self.i_interface;
        b
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EndpointTransferType {
    Control,
    Isochronous,
    Bulk,
    Interrupt,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EndpointDescriptor {
    pub b_length: u8,
    pub b_descriptor_type: u8,
    pub b_endpoint_address: u8,
    pub bm_attributes: u8,
    pub w_max_packet_size: u16,
    pub b_interval: u8,
}

impl EndpointDescriptor {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < USB_DESC_ENDPOINT_LEN {
            return Err("usb: short endpoint descriptor");
        }
        if bytes[1] != USB_DESC_ENDPOINT {
            return Err("usb: wrong endpoint descriptor type");
        }
        if (bytes[0] as usize) < USB_DESC_ENDPOINT_LEN {
            return Err("usb: invalid endpoint descriptor length");
        }
        Ok(Self {
            b_length: bytes[0],
            b_descriptor_type: bytes[1],
            b_endpoint_address: bytes[2],
            bm_attributes: bytes[3],
            w_max_packet_size: le16(bytes, 4),
            b_interval: bytes[6],
        })
    }

    pub fn to_bytes(&self) -> [u8; USB_DESC_ENDPOINT_LEN] {
        let mut b = [0u8; USB_DESC_ENDPOINT_LEN];
        b[0] = USB_DESC_ENDPOINT_LEN as u8;
        b[1] = USB_DESC_ENDPOINT;
        b[2] = self.b_endpoint_address;
        b[3] = self.bm_attributes;
        b[4..6].copy_from_slice(&self.w_max_packet_size.to_le_bytes());
        b[6] = self.b_interval;
        b
    }

    pub fn direction_in(&self) -> bool {
        self.b_endpoint_address & 0x80 != 0
    }

    pub fn endpoint_number(&self) -> u8 {
        self.b_endpoint_address & 0x0F
    }

    pub fn transfer_type(&self) -> EndpointTransferType {
        match self.bm_attributes & 0x03 {
            0 => EndpointTransferType::Control,
            1 => EndpointTransferType::Isochronous,
            2 => EndpointTransferType::Bulk,
            _ => EndpointTransferType::Interrupt,
        }
    }

    pub fn max_packet_size(&self) -> u16 {
        self.w_max_packet_size & 0x07FF
    }

    pub fn transactions_per_microframe(&self) -> u8 {
        ((self.w_max_packet_size >> 11) & 0x03) as u8
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Descriptor<'a> {
    Device(DeviceDescriptor),
    Configuration(ConfigDescriptor),
    Interface(InterfaceDescriptor),
    Endpoint(EndpointDescriptor),
    Other { descriptor_type: u8, bytes: &'a [u8] },
}

pub struct DescriptorIter<'a> {
    data: &'a [u8],
    pos: usize,
    done: bool,
}

impl<'a> Iterator for DescriptorIter<'a> {
    type Item = Result<Descriptor<'a>>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.done || self.pos >= self.data.len() {
            return None;
        }
        let rest = &self.data[self.pos..];
        if rest.len() < 2 {
            self.done = true;
            return Some(Err("usb: truncated descriptor header"));
        }
        let len = rest[0] as usize;
        if len < 2 {
            self.done = true;
            return Some(Err("usb: invalid descriptor length"));
        }
        if len > rest.len() {
            self.done = true;
            return Some(Err("usb: descriptor exceeds buffer"));
        }
        let raw = &rest[..len];
        self.pos += len;
        let dtype = raw[1];
        let item = match dtype {
            USB_DESC_DEVICE => DeviceDescriptor::parse(raw).map(Descriptor::Device),
            USB_DESC_CONFIGURATION => ConfigDescriptor::parse(raw).map(Descriptor::Configuration),
            USB_DESC_INTERFACE => InterfaceDescriptor::parse(raw).map(Descriptor::Interface),
            USB_DESC_ENDPOINT => EndpointDescriptor::parse(raw).map(Descriptor::Endpoint),
            _ => Ok(Descriptor::Other { descriptor_type: dtype, bytes: raw }),
        };
        if item.is_err() {
            self.done = true;
        }
        Some(item)
    }
}

pub fn walk_descriptors(data: &[u8]) -> DescriptorIter<'_> {
    DescriptorIter { data, pos: 0, done: false }
}

// ---------------------------------------------------------------------------
// USB HID boot protocol
// ---------------------------------------------------------------------------

pub const HID_BOOT_KEYBOARD_REPORT_LEN: usize = 8;
pub const HID_BOOT_MOUSE_MIN_REPORT_LEN: usize = 3;
pub const HID_KEY_ERROR_ROLLOVER: u8 = 0x01;

pub const HID_MOUSE_BTN_LEFT: u8 = 1 << 0;
pub const HID_MOUSE_BTN_RIGHT: u8 = 1 << 1;
pub const HID_MOUSE_BTN_MIDDLE: u8 = 1 << 2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyList {
    keys: [u8; 6],
    len: u8,
}

impl KeyList {
    pub const EMPTY: Self = Self { keys: [0; 6], len: 0 };

    pub fn as_slice(&self) -> &[u8] {
        &self.keys[..self.len as usize]
    }

    pub fn len(&self) -> usize {
        self.len as usize
    }

    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub fn contains(&self, key: u8) -> bool {
        self.as_slice().contains(&key)
    }

    fn push(&mut self, key: u8) {
        if key != 0 && !self.contains(key) && (self.len as usize) < self.keys.len() {
            self.keys[self.len as usize] = key;
            self.len += 1;
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyboardReport {
    pub modifiers: u8,
    pub reserved: u8,
    pub keys: [u8; 6],
}

impl KeyboardReport {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < HID_BOOT_KEYBOARD_REPORT_LEN {
            return Err("hid: short keyboard report");
        }
        Ok(Self {
            modifiers: bytes[0],
            reserved: bytes[1],
            keys: [bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7]],
        })
    }

    pub fn rollover(&self) -> bool {
        self.keys.contains(&HID_KEY_ERROR_ROLLOVER)
    }

    pub fn key_list(&self) -> KeyList {
        let mut list = KeyList::EMPTY;
        for key in self.keys {
            list.push(key);
        }
        list
    }

    pub fn is_pressed(&self, key: u8) -> bool {
        key != 0 && self.keys.contains(&key)
    }

    pub fn is_modifier_pressed(&self, bit: u8) -> bool {
        bit < 8 && self.modifiers & (1 << bit) != 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct KeyboardDelta {
    pub report: KeyboardReport,
    pub modifiers: u8,
    /// Modifier bits newly asserted since the previous report.
    pub modifier_pressed: u8,
    /// Modifier bits released since the previous report.
    pub modifier_released: u8,
    pub currently_pressed: KeyList,
    pub pressed: KeyList,
    pub released: KeyList,
    pub rollover: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct BootKeyboard {
    previous: KeyboardReport,
}

impl BootKeyboard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn previous(&self) -> KeyboardReport {
        self.previous
    }

    pub fn reset(&mut self) {
        self.previous = KeyboardReport::default();
    }

    /// Decode one boot keyboard report and diff it against the previous one.
    pub fn update(&mut self, bytes: &[u8]) -> Result<KeyboardDelta> {
        let report = KeyboardReport::parse(bytes)?;
        let mut delta = KeyboardDelta {
            report,
            modifiers: report.modifiers,
            modifier_pressed: report.modifiers & !self.previous.modifiers,
            modifier_released: self.previous.modifiers & !report.modifiers,
            ..KeyboardDelta::default()
        };
        if report.rollover() {
            delta.rollover = true;
            delta.modifier_pressed = 0;
            delta.modifier_released = 0;
            return Ok(delta);
        }
        delta.currently_pressed = report.key_list();
        let cur = report.key_list();
        let prev = self.previous.key_list();
        for &key in cur.as_slice() {
            if !prev.contains(key) {
                delta.pressed.push(key);
            }
        }
        for &key in prev.as_slice() {
            if !cur.contains(key) {
                delta.released.push(key);
            }
        }
        self.previous = report;
        Ok(delta)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct MouseReport {
    pub buttons: u8,
    pub dx: i8,
    pub dy: i8,
    pub wheel: i8,
}

impl MouseReport {
    /// Parse a 3-byte boot report or a 4+-byte report with a wheel byte.
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < HID_BOOT_MOUSE_MIN_REPORT_LEN {
            return Err("hid: short mouse report");
        }
        Ok(Self {
            buttons: bytes[0],
            dx: bytes[1] as i8,
            dy: bytes[2] as i8,
            wheel: if bytes.len() >= 4 { bytes[3] as i8 } else { 0 },
        })
    }

    pub fn left(&self) -> bool {
        self.buttons & HID_MOUSE_BTN_LEFT != 0
    }

    pub fn right(&self) -> bool {
        self.buttons & HID_MOUSE_BTN_RIGHT != 0
    }

    pub fn middle(&self) -> bool {
        self.buttons & HID_MOUSE_BTN_MIDDLE != 0
    }
}

// ---------------------------------------------------------------------------
// USB Mass Storage Bulk-Only Transport + SCSI commands
// ---------------------------------------------------------------------------

pub const BOT_CBW_LEN: usize = 31;
pub const BOT_CSW_LEN: usize = 13;
/// "USBC" in little-endian byte order.
pub const BOT_CBW_SIGNATURE: u32 = 0x4342_5355;
/// "USBS" in little-endian byte order.
pub const BOT_CSW_SIGNATURE: u32 = 0x5342_5355;
pub const BOT_CBW_FLAG_DIR_IN: u8 = 0x80;

pub const SCSI_CMD_INQUIRY: u8 = 0x12;
pub const SCSI_CMD_READ_CAPACITY_10: u8 = 0x25;
pub const SCSI_CMD_READ_10: u8 = 0x28;
pub const SCSI_CMD_WRITE_10: u8 = 0x2A;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cbw {
    pub signature: u32,
    pub tag: u32,
    pub transfer_length: u32,
    /// Bit 7: direction (1 = device-to-host IN); bits 6:0 reserved zero.
    pub flags: u8,
    /// Bits 4:0 LUN; bits 7:5 reserved zero.
    pub lun: u8,
    /// Bits 4:0 CDB length (1..=16); bits 7:5 reserved zero.
    pub cb_length: u8,
    pub cdb: [u8; 16],
}

impl Cbw {
    pub fn new(
        tag: u32,
        transfer_length: u32,
        direction_in: bool,
        lun: u8,
        cdb: &[u8],
    ) -> Result<Self> {
        if cdb.is_empty() || cdb.len() > 16 {
            return Err("bot: invalid cdb length");
        }
        if lun > 0x1F {
            return Err("bot: invalid lun");
        }
        let mut cdb16 = [0u8; 16];
        cdb16[..cdb.len()].copy_from_slice(cdb);
        Ok(Self {
            signature: BOT_CBW_SIGNATURE,
            tag,
            transfer_length,
            flags: if direction_in { BOT_CBW_FLAG_DIR_IN } else { 0 },
            lun,
            cb_length: cdb.len() as u8,
            cdb: cdb16,
        })
    }

    pub fn from_scsi(tag: u32, lun: u8, transfer_length: u32, cdb: &ScsiCdb) -> Result<Self> {
        let (bytes, len) = cdb.to_cdb16();
        Self::new(tag, transfer_length, cdb.direction_in(), lun, &bytes[..len])
    }

    pub fn direction_in(&self) -> bool {
        self.flags & BOT_CBW_FLAG_DIR_IN != 0
    }

    pub fn cdb_slice(&self) -> &[u8] {
        &self.cdb[..(self.cb_length as usize).min(16)]
    }

    pub fn to_bytes(&self) -> Result<[u8; BOT_CBW_LEN]> {
        if self.signature != BOT_CBW_SIGNATURE {
            return Err("bot: bad cbw signature");
        }
        if self.flags & !BOT_CBW_FLAG_DIR_IN != 0 {
            return Err("bot: invalid cbw flags");
        }
        if self.lun > 0x1F {
            return Err("bot: invalid lun");
        }
        if self.cb_length == 0 || self.cb_length > 16 {
            return Err("bot: invalid cdb length");
        }
        let mut b = [0u8; BOT_CBW_LEN];
        b[0..4].copy_from_slice(&self.signature.to_le_bytes());
        b[4..8].copy_from_slice(&self.tag.to_le_bytes());
        b[8..12].copy_from_slice(&self.transfer_length.to_le_bytes());
        b[12] = self.flags;
        b[13] = self.lun;
        b[14] = self.cb_length;
        b[15..31].copy_from_slice(&self.cdb);
        Ok(b)
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < BOT_CBW_LEN {
            return Err("bot: short cbw");
        }
        let signature = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if signature != BOT_CBW_SIGNATURE {
            return Err("bot: bad cbw signature");
        }
        let tag = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let transfer_length = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let flags = bytes[12];
        if flags & !BOT_CBW_FLAG_DIR_IN != 0 {
            return Err("bot: invalid cbw flags");
        }
        if bytes[13] & 0xE0 != 0 {
            return Err("bot: invalid lun");
        }
        let lun = bytes[13] & 0x1F;
        if bytes[14] & 0xE0 != 0 {
            return Err("bot: invalid cdb length");
        }
        let cb_length = bytes[14] & 0x1F;
        if cb_length == 0 || cb_length > 16 {
            return Err("bot: invalid cdb length");
        }
        let mut cdb = [0u8; 16];
        cdb.copy_from_slice(&bytes[15..31]);
        Ok(Self { signature, tag, transfer_length, flags, lun, cb_length, cdb })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum CswStatus {
    Passed = 0,
    Failed = 1,
    PhaseError = 2,
}

impl CswStatus {
    pub fn from_byte(byte: u8) -> Result<Self> {
        match byte {
            0 => Ok(Self::Passed),
            1 => Ok(Self::Failed),
            2 => Ok(Self::PhaseError),
            _ => Err("bot: invalid csw status"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Csw {
    pub signature: u32,
    pub tag: u32,
    pub residue: u32,
    pub status: CswStatus,
}

impl Csw {
    pub fn new(tag: u32, residue: u32, status: CswStatus) -> Self {
        Self { signature: BOT_CSW_SIGNATURE, tag, residue, status }
    }

    pub fn to_bytes(&self) -> [u8; BOT_CSW_LEN] {
        let mut b = [0u8; BOT_CSW_LEN];
        b[0..4].copy_from_slice(&self.signature.to_le_bytes());
        b[4..8].copy_from_slice(&self.tag.to_le_bytes());
        b[8..12].copy_from_slice(&self.residue.to_le_bytes());
        b[12] = self.status as u8;
        b
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() < BOT_CSW_LEN {
            return Err("bot: short csw");
        }
        let signature = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
        if signature != BOT_CSW_SIGNATURE {
            return Err("bot: bad csw signature");
        }
        let tag = u32::from_le_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
        let residue = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]);
        let status = CswStatus::from_byte(bytes[12])?;
        Ok(Self { signature, tag, residue, status })
    }

    pub fn is_ok(&self) -> bool {
        self.status == CswStatus::Passed
    }

    /// Check tag and command status; non-passed status is an error.
    pub fn validate(&self, expected_tag: u32) -> Result<()> {
        if self.signature != BOT_CSW_SIGNATURE {
            return Err("bot: bad csw signature");
        }
        if self.tag != expected_tag {
            return Err("bot: csw tag mismatch");
        }
        match self.status {
            CswStatus::Passed => Ok(()),
            CswStatus::Failed => Err("bot: command failed"),
            CswStatus::PhaseError => Err("bot: phase error"),
        }
    }

    /// Bytes actually transferred: `expected_len - residue`.
    pub fn bytes_transferred(&self, expected_len: u32) -> Result<u32> {
        if self.residue > expected_len {
            return Err("bot: residue exceeds transfer length");
        }
        Ok(expected_len - self.residue)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InquiryCdb {
    pub evpd: bool,
    pub page_code: u8,
    pub allocation_length: u16,
}

impl InquiryCdb {
    pub fn new(allocation_length: u16) -> Self {
        Self { evpd: false, page_code: 0, allocation_length }
    }

    pub fn to_cdb(&self) -> [u8; 6] {
        [
            SCSI_CMD_INQUIRY,
            if self.evpd { 0x01 } else { 0x00 },
            self.page_code,
            (self.allocation_length >> 8) as u8,
            self.allocation_length as u8,
            0,
        ]
    }

    pub fn parse(cdb: &[u8]) -> Result<Self> {
        if cdb.len() < 6 {
            return Err("scsi: short inquiry cdb");
        }
        if cdb[0] != SCSI_CMD_INQUIRY {
            return Err("scsi: not an inquiry cdb");
        }
        Ok(Self {
            evpd: cdb[1] & 0x01 != 0,
            page_code: cdb[2],
            allocation_length: u16::from_be_bytes([cdb[3], cdb[4]]),
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReadCapacity10Cdb {
    pub lba: u32,
    pub pmi: bool,
}

impl ReadCapacity10Cdb {
    pub fn new(lba: u32, pmi: bool) -> Self {
        Self { lba, pmi }
    }

    pub fn to_cdb(&self) -> [u8; 10] {
        let l = self.lba.to_be_bytes();
        [
            SCSI_CMD_READ_CAPACITY_10,
            0,
            l[0],
            l[1],
            l[2],
            l[3],
            0,
            0,
            self.pmi as u8,
            0,
        ]
    }

    pub fn parse(cdb: &[u8]) -> Result<Self> {
        if cdb.len() < 10 {
            return Err("scsi: short read capacity cdb");
        }
        if cdb[0] != SCSI_CMD_READ_CAPACITY_10 {
            return Err("scsi: not a read capacity cdb");
        }
        Ok(Self {
            lba: u32::from_be_bytes([cdb[2], cdb[3], cdb[4], cdb[5]]),
            pmi: cdb[8] & 0x01 != 0,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rw10Cdb {
    pub lba: u32,
    pub transfer_length: u16,
    /// Byte 1 of the CDB (RDPROTECT/DPO/FUA/FUA_NV/reladr flags).
    pub flags: u8,
}

impl Rw10Cdb {
    pub fn read(lba: u32, transfer_length: u16) -> Self {
        Self { lba, transfer_length, flags: 0 }
    }

    pub fn write(lba: u32, transfer_length: u16) -> Self {
        Self { lba, transfer_length, flags: 0 }
    }

    fn to_cdb_op(self, opcode: u8) -> [u8; 10] {
        let l = self.lba.to_be_bytes();
        [
            opcode,
            self.flags,
            l[0],
            l[1],
            l[2],
            l[3],
            0,
            (self.transfer_length >> 8) as u8,
            self.transfer_length as u8,
            0,
        ]
    }

    pub fn to_cdb_read(&self) -> [u8; 10] {
        self.to_cdb_op(SCSI_CMD_READ_10)
    }

    pub fn to_cdb_write(&self) -> [u8; 10] {
        self.to_cdb_op(SCSI_CMD_WRITE_10)
    }

    fn parse_op(cdb: &[u8], opcode: u8) -> Result<Self> {
        if cdb.len() < 10 {
            return Err("scsi: short rw10 cdb");
        }
        if cdb[0] != opcode {
            return Err("scsi: wrong rw10 opcode");
        }
        Ok(Self {
            lba: u32::from_be_bytes([cdb[2], cdb[3], cdb[4], cdb[5]]),
            transfer_length: u16::from_be_bytes([cdb[7], cdb[8]]),
            flags: cdb[1],
        })
    }

    pub fn parse_read(cdb: &[u8]) -> Result<Self> {
        Self::parse_op(cdb, SCSI_CMD_READ_10)
    }

    pub fn parse_write(cdb: &[u8]) -> Result<Self> {
        Self::parse_op(cdb, SCSI_CMD_WRITE_10)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ScsiCdb {
    Inquiry(InquiryCdb),
    ReadCapacity10(ReadCapacity10Cdb),
    Read10(Rw10Cdb),
    Write10(Rw10Cdb),
}

impl ScsiCdb {
    pub fn parse(cdb: &[u8]) -> Result<Self> {
        let opcode = *cdb.first().ok_or("scsi: empty cdb")?;
        match opcode {
            SCSI_CMD_INQUIRY => Ok(Self::Inquiry(InquiryCdb::parse(cdb)?)),
            SCSI_CMD_READ_CAPACITY_10 => Ok(Self::ReadCapacity10(ReadCapacity10Cdb::parse(cdb)?)),
            SCSI_CMD_READ_10 => Ok(Self::Read10(Rw10Cdb::parse_read(cdb)?)),
            SCSI_CMD_WRITE_10 => Ok(Self::Write10(Rw10Cdb::parse_write(cdb)?)),
            _ => Err("scsi: unsupported opcode"),
        }
    }

    /// CDB zero-padded to 16 bytes plus the significant CDB length.
    pub fn to_cdb16(self) -> ([u8; 16], usize) {
        let mut out = [0u8; 16];
        let (src, len): ([u8; 10], usize) = match self {
            Self::Inquiry(c) => {
                let cdb = c.to_cdb();
                out[..6].copy_from_slice(&cdb);
                return (out, 6);
            }
            Self::ReadCapacity10(c) => (c.to_cdb(), 10),
            Self::Read10(c) => (c.to_cdb_read(), 10),
            Self::Write10(c) => (c.to_cdb_write(), 10),
        };
        out[..len].copy_from_slice(&src[..len]);
        (out, len)
    }

    pub fn opcode(&self) -> u8 {
        match self {
            Self::Inquiry(_) => SCSI_CMD_INQUIRY,
            Self::ReadCapacity10(_) => SCSI_CMD_READ_CAPACITY_10,
            Self::Read10(_) => SCSI_CMD_READ_10,
            Self::Write10(_) => SCSI_CMD_WRITE_10,
        }
    }

    /// True when data flows device-to-host (IN) for this command.
    pub fn direction_in(&self) -> bool {
        !matches!(self, Self::Write10(_))
    }
}
