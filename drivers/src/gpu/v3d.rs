//! Broadcom VideoCore VI (V3D v4.2) 3D GPU driver core (BCM2711, Raspberry Pi 4B).

use core::sync::atomic::Ordering;

use port::Result;

pub const V3D_HUB_BASE: usize = 0xFEC0_0000;
pub const V3D_CORE0_BASE: usize = 0xFEC0_4000;

pub const V3D_IDENT0_MAGIC_MASK: u32 = 0x00FF_FFFF;
pub const V3D_IDENT0_MAGIC: u32 = 0x0044_3356; // "V3D"
pub const V3D_HUB_IDENT0_MAGIC: u32 = 0x4255_4856; // "VHUB" on BCM2711 V3D 4.2
pub const V3D_VERSION_42: u32 = 42;
pub const V3D_TVER_4: u32 = 4;
pub const V3D_REV_2: u32 = 2;

// Hub control & identification registers (V3dBlock::Hub).
pub const V3D_HUB_AXICFG: usize = 0x0000;
pub const V3D_HUB_AXICFG_MAX_LEN_MASK: u32 = 0xF;
pub const V3D_HUB_UIFCFG: usize = 0x0004;
pub const V3D_HUB_IDENT0: usize = 0x0008;
pub const V3D_HUB_IDENT1: usize = 0x000C;
pub const V3D_HUB_IDENT2: usize = 0x0010;
pub const V3D_HUB_IDENT3: usize = 0x0014;

pub const V3D_HUB_IDENT1_TVER_SHIFT: u32 = 0;
pub const V3D_HUB_IDENT1_TVER_MASK: u32 = 0xF;
pub const V3D_HUB_IDENT1_REV_SHIFT: u32 = 4;
pub const V3D_HUB_IDENT1_REV_MASK: u32 = 0xF << V3D_HUB_IDENT1_REV_SHIFT;
pub const V3D_HUB_IDENT1_NCORES_SHIFT: u32 = 8;
pub const V3D_HUB_IDENT1_NCORES_MASK: u32 = 0xF << V3D_HUB_IDENT1_NCORES_SHIFT;
pub const V3D_HUB_IDENT1_NHOSTS_SHIFT: u32 = 12;
pub const V3D_HUB_IDENT1_NHOSTS_MASK: u32 = 0xF << V3D_HUB_IDENT1_NHOSTS_SHIFT;
pub const V3D_HUB_IDENT1_WITH_L3C: u32 = 1 << 16;
pub const V3D_HUB_IDENT1_WITH_TFU: u32 = 1 << 17;
pub const V3D_HUB_IDENT1_WITH_TSY: u32 = 1 << 18;
pub const V3D_HUB_IDENT1_WITH_MSO: u32 = 1 << 19;

pub const V3D_HUB_IDENT2_L3C_NKB_SHIFT: u32 = 0;
pub const V3D_HUB_IDENT2_L3C_NKB_MASK: u32 = 0xFF;
pub const V3D_HUB_IDENT2_WITH_MMU: u32 = 1 << 8;

pub const V3D_HUB_IDENT3_IPIDX_SHIFT: u32 = 0;
pub const V3D_HUB_IDENT3_IPIDX_MASK: u32 = 0xFF;
pub const V3D_HUB_IDENT3_IPREV_SHIFT: u32 = 8;
pub const V3D_HUB_IDENT3_IPREV_MASK: u32 = 0xFF << V3D_HUB_IDENT3_IPREV_SHIFT;

// Hub interrupt registers (V3dBlock::Hub).
pub const V3D_HUB_INT_STS: usize = 0x0050;
pub const V3D_HUB_INT_SET: usize = 0x0054;
pub const V3D_HUB_INT_CLR: usize = 0x0058;
pub const V3D_HUB_INT_MSK_STS: usize = 0x005C;
pub const V3D_HUB_INT_MSK_SET: usize = 0x0060;
pub const V3D_HUB_INT_MSK_CLR: usize = 0x0064;

pub const V3D_HUB_INT_TFUF: u32 = 1 << 0;
pub const V3D_HUB_INT_TFUC: u32 = 1 << 1;
pub const V3D_HUB_INT_MSO: u32 = 1 << 2;
pub const V3D_HUB_INT_MMU_CAP: u32 = 1 << 3;
pub const V3D_HUB_INT_MMU_PTI: u32 = 1 << 4;
pub const V3D_HUB_INT_MMU_WRV: u32 = 1 << 5;
pub const V3D_HUB_INT_MMU_MASK: u32 = V3D_HUB_INT_MMU_CAP | V3D_HUB_INT_MMU_PTI | V3D_HUB_INT_MMU_WRV;
pub const V3D_HUB_IRQS: u32 = V3D_HUB_INT_TFUC | V3D_HUB_INT_MMU_MASK;

// Texture Formatting Unit (TFU) registers (V3dBlock::Hub).
pub const V3D_TFU_CS: usize = 0x0400;
pub const V3D_TFU_SU: usize = 0x0404;
pub const V3D_TFU_ICFG: usize = 0x0408;
pub const V3D_TFU_IIA: usize = 0x040C;
pub const V3D_TFU_IIS: usize = 0x0410;
pub const V3D_TFU_ICA: usize = 0x0414;
pub const V3D_TFU_IUA: usize = 0x0418;
pub const V3D_TFU_IOA: usize = 0x041C;
pub const V3D_TFU_IOS: usize = 0x0420;
pub const V3D_TFU_COEF0: usize = 0x0424;
pub const V3D_TFU_COEF1: usize = 0x0428;
pub const V3D_TFU_COEF2: usize = 0x042C;
pub const V3D_TFU_COEF3: usize = 0x0430;
pub const V3D_TFU_CRC: usize = 0x0434;

pub const V3D_TFU_CS_BUSY: u32 = 1 << 0;
pub const V3D_TFU_CS_NFREE_SHIFT: u32 = 8;
pub const V3D_TFU_CS_NFREE_MASK: u32 = 0x3F << V3D_TFU_CS_NFREE_SHIFT;
pub const V3D_TFU_ICFG_IOC: u32 = 1 << 0;
pub const V3D_TFU_COEF0_USECOEF: u32 = 1 << 31;

// GPU MMU cache and translation registers (V3dBlock::Hub).
pub const V3D_MMUC_CONTROL: usize = 0x1000;
pub const V3D_MMUC_CONTROL_ENABLE: u32 = 1 << 0;
pub const V3D_MMUC_CONTROL_FLUSH: u32 = 1 << 1;
pub const V3D_MMUC_CONTROL_FLUSHING: u32 = 1 << 2;
pub const V3D_MMUC_CONTROL_CLEAR: u32 = 1 << 3;

pub const V3D_MMU_CTL: usize = 0x1200;
pub const V3D_MMU_PT_PA_BASE: usize = 0x1204;
pub const V3D_MMU_HIT: usize = 0x1208;
pub const V3D_MMU_MISSES: usize = 0x120C;
pub const V3D_MMU_STALLS: usize = 0x1210;
pub const V3D_MMU_ADDR_CAP: usize = 0x1214;
pub const V3D_MMU_SHOOT_DOWN: usize = 0x1218;
pub const V3D_MMU_BYPASS_START: usize = 0x121C;
pub const V3D_MMU_BYPASS_END: usize = 0x1220;
/// AXI ID of the access that faulted.
pub const V3D_MMU_VIO_ID: usize = 0x122C;
/// Address for illegal PTEs to return.
pub const V3D_MMU_ILLEGAL_ADDR: usize = 0x1230;
/// Address that faulted.
pub const V3D_MMU_VIO_ADDR: usize = 0x1234;
pub const V3D_MMU_DEBUG_INFO: usize = 0x1238;

pub const V3D_MMU_CTL_ENABLE: u32 = 1 << 0;
pub const V3D_MMU_CTL_TLB_STATS_ENABLE: u32 = 1 << 1;
pub const V3D_MMU_CTL_TLB_CLEAR: u32 = 1 << 2;
pub const V3D_MMU_CTL_TLB_STATS_CLEAR: u32 = 1 << 3;
pub const V3D_MMU_CTL_TLB_CLEARING: u32 = 1 << 7;
pub const V3D_MMU_CTL_WRITE_VIOLATION_EXCEPTION: u32 = 1 << 9;
pub const V3D_MMU_CTL_WRITE_VIOLATION_INT: u32 = 1 << 10;
pub const V3D_MMU_CTL_WRITE_VIOLATION_ABORT: u32 = 1 << 11;
pub const V3D_MMU_CTL_WRITE_VIOLATION: u32 = 1 << 12;
pub const V3D_MMU_CTL_PT_INVALID_ENABLE: u32 = 1 << 16;
pub const V3D_MMU_CTL_PT_INVALID_EXCEPTION: u32 = 1 << 17;
pub const V3D_MMU_CTL_PT_INVALID_INT: u32 = 1 << 18;
pub const V3D_MMU_CTL_PT_INVALID_ABORT: u32 = 1 << 19;
pub const V3D_MMU_CTL_PT_INVALID: u32 = 1 << 20;
pub const V3D_MMU_CTL_CAP_EXCEEDED_EXCEPTION: u32 = 1 << 24;
pub const V3D_MMU_CTL_CAP_EXCEEDED_INT: u32 = 1 << 25;
pub const V3D_MMU_CTL_CAP_EXCEEDED_ABORT: u32 = 1 << 26;
pub const V3D_MMU_CTL_CAP_EXCEEDED: u32 = 1 << 27;

pub const V3D_MMU_CTL_INIT: u32 = V3D_MMU_CTL_ENABLE
    | V3D_MMU_CTL_PT_INVALID_ENABLE
    | V3D_MMU_CTL_PT_INVALID_INT
    | V3D_MMU_CTL_PT_INVALID_ABORT
    | V3D_MMU_CTL_WRITE_VIOLATION_INT
    | V3D_MMU_CTL_WRITE_VIOLATION_ABORT
    | V3D_MMU_CTL_CAP_EXCEEDED_INT
    | V3D_MMU_CTL_CAP_EXCEEDED_ABORT;

pub const V3D_MMU_ILLEGAL_ADDR_ENABLE: u32 = 1 << 31;

pub const V3D_MMU_PAGE_SHIFT: usize = 12;
pub const V3D_MMU_PAGE_SIZE: usize = 1 << V3D_MMU_PAGE_SHIFT;
pub const V3D_MMU_PT_ENTRIES: usize = 1 << 20;
pub const V3D_MMU_PT_BYTES: usize = V3D_MMU_PT_ENTRIES * 4;

pub const V3D_PTE_VALID: u32 = 1 << 28;
pub const V3D_PTE_WRITEABLE: u32 = 1 << 29;
pub const V3D_PTE_BIGPAGE: u32 = 1 << 30;
pub const V3D_PTE_SUPERPAGE: u32 = 1 << 31;
pub const V3D_PTE_PFN_MASK: u32 = (1 << 28) - 1;

pub const V3D_MMU_PA_WIDTH_SHIFT: u32 = 8;
pub const V3D_MMU_PA_WIDTH_MASK: u32 = 0xF << V3D_MMU_PA_WIDTH_SHIFT;
pub const V3D_MMU_VA_WIDTH_SHIFT: u32 = 4;
pub const V3D_MMU_VA_WIDTH_MASK: u32 = 0xF << V3D_MMU_VA_WIDTH_SHIFT;
pub const V3D_MMU_VERSION_SHIFT: u32 = 0;
pub const V3D_MMU_VERSION_MASK: u32 = 0xF;

// Core identification & control registers (V3dBlock::Core0).
pub const V3D_CORE_IDENT0: usize = 0x0000;
pub const V3D_CORE_IDENT1: usize = 0x0004;
pub const V3D_CORE_IDENT2: usize = 0x0008;
pub const V3D_CTL_IDENT0: usize = V3D_CORE_IDENT0;
pub const V3D_CTL_IDENT1: usize = V3D_CORE_IDENT1;
pub const V3D_CTL_IDENT2: usize = V3D_CORE_IDENT2;

pub const V3D_IDENT0_VER_SHIFT: u32 = 24;
pub const V3D_IDENT0_VER_MASK: u32 = 0xFF << V3D_IDENT0_VER_SHIFT;
pub const V3D_IDENT1_REV_MASK: u32 = 0xF;
pub const V3D_IDENT1_NSLC_SHIFT: u32 = 4;
pub const V3D_IDENT1_NSLC_MASK: u32 = 0xF << V3D_IDENT1_NSLC_SHIFT;
pub const V3D_IDENT1_QUPS_SHIFT: u32 = 8;
pub const V3D_IDENT1_QUPS_MASK: u32 = 0xF << V3D_IDENT1_QUPS_SHIFT;
pub const V3D_IDENT1_NTMU_SHIFT: u32 = 12;
pub const V3D_IDENT1_NTMU_MASK: u32 = 0xF << V3D_IDENT1_NTMU_SHIFT;
pub const V3D_IDENT1_NSEM_SHIFT: u32 = 16;
pub const V3D_IDENT1_NSEM_MASK: u32 = 0xFF << V3D_IDENT1_NSEM_SHIFT;
pub const V3D_IDENT1_VPM_SIZE_SHIFT: u32 = 28;
pub const V3D_IDENT1_VPM_SIZE_MASK: u32 = 0xF << V3D_IDENT1_VPM_SIZE_SHIFT;
pub const V3D_VPM_SIZE_UNIT: u32 = 8192;

pub const V3D_CTL_MISCCFG: usize = 0x0018;
pub const V3D_MISCCFG_QRMAXCNT_SHIFT: u32 = 1;
pub const V3D_MISCCFG_QRMAXCNT_MASK: u32 = 0x7 << V3D_MISCCFG_QRMAXCNT_SHIFT;
pub const V3D_MISCCFG_OVRTMUOUT: u32 = 1 << 0;
pub const V3D_CTL_L2CACTL: usize = 0x0020;
pub const V3D_L2CACTL_L2CCLR: u32 = 1 << 2;
pub const V3D_L2CACTL_L2CDIS: u32 = 1 << 1;
pub const V3D_L2CACTL_L2CENA: u32 = 1 << 0;
pub const V3D_CTL_SLCACTL: usize = 0x0024;
pub const V3D_SLCACTL_TVCCS_SHIFT: u32 = 24;
pub const V3D_SLCACTL_TDCCS_SHIFT: u32 = 16;
pub const V3D_SLCACTL_UCC_SHIFT: u32 = 8;
pub const V3D_SLCACTL_ICC_SHIFT: u32 = 0;
pub const V3D_CTL_L2TCACTL: usize = 0x0030;
pub const V3D_L2TCACTL_TMUWCF: u32 = 1 << 8;
pub const V3D_L2TCACTL_FLM_SHIFT: u32 = 1;
pub const V3D_L2TCACTL_FLM_MASK: u32 = 0x3 << V3D_L2TCACTL_FLM_SHIFT;
pub const V3D_L2TCACTL_FLM_FLUSH: u32 = 0;
pub const V3D_L2TCACTL_FLM_CLEAR: u32 = 1;
pub const V3D_L2TCACTL_FLM_CLEAN: u32 = 2;
pub const V3D_L2TCACTL_L2TFLS: u32 = 1 << 0;
pub const V3D_CTL_L2TFLSTA: usize = 0x0034;
pub const V3D_CTL_L2TFLEND: usize = 0x0038;

// Core interrupt registers (V3dBlock::Core0).
pub const V3D_CTL_INT_STS: usize = 0x0050;
pub const V3D_CTL_INT_SET: usize = 0x0054;
pub const V3D_CTL_INT_CLR: usize = 0x0058;
pub const V3D_CTL_INT_MSK_STS: usize = 0x005C;
pub const V3D_CTL_INT_MSK_SET: usize = 0x0060;
pub const V3D_CTL_INT_MSK_CLR: usize = 0x0064;

pub const V3D_INT_FRDONE: u32 = 1 << 0;
pub const V3D_INT_FLDONE: u32 = 1 << 1;
pub const V3D_INT_OUTOMEM: u32 = 1 << 2;
pub const V3D_INT_SPILLUSE: u32 = 1 << 3;
pub const V3D_INT_TRFB: u32 = 1 << 4;
pub const V3D_INT_GMPV: u32 = 1 << 5;
pub const V3D_INT_CSDDONE: u32 = 1 << 7;
pub const V3D_CORE_IRQS: u32 = V3D_INT_FRDONE
    | V3D_INT_FLDONE
    | V3D_INT_OUTOMEM
    | V3D_INT_GMPV
    | V3D_INT_CSDDONE;

// Control List Executor (CLE) registers (V3dBlock::Core0).
pub const V3D_CLE_CT0CS: usize = 0x0100;
pub const V3D_CLE_CT1CS: usize = 0x0104;
pub const V3D_CLE_CT0EA: usize = 0x0108;
pub const V3D_CLE_CT1EA: usize = 0x010C;
pub const V3D_CLE_CT0CA: usize = 0x0110;
pub const V3D_CLE_CT1CA: usize = 0x0114;
pub const V3D_CLE_CT0RA: usize = 0x0118;
pub const V3D_CLE_CT1RA: usize = 0x011C;
pub const V3D_CLE_CT0LC: usize = 0x0120;
pub const V3D_CLE_CT1LC: usize = 0x0124;
pub const V3D_CLE_CT0PC: usize = 0x0128;
pub const V3D_CLE_CT1PC: usize = 0x012C;
pub const V3D_CLE_PCS: usize = 0x0130;
pub const V3D_CLE_BFC: usize = 0x0134;
pub const V3D_CLE_RFC: usize = 0x0138;
pub const V3D_CLE_TFBC: usize = 0x013C;
pub const V3D_CLE_TFIT: usize = 0x0140;
pub const V3D_CLE_CT1CFG: usize = 0x0144;
pub const V3D_CLE_CT1TILECT: usize = 0x0148;
pub const V3D_CLE_CT1TSKIP: usize = 0x014C;
pub const V3D_CLE_CT1PTCT: usize = 0x0150;
pub const V3D_CLE_CT0SYNC: usize = 0x0154;
pub const V3D_CLE_CT1SYNC: usize = 0x0158;
pub const V3D_CLE_CT0QTS: usize = 0x015C;
pub const V3D_CLE_CT0QBA: usize = 0x0160;
pub const V3D_CLE_CT1QBA: usize = 0x0164;
pub const V3D_CLE_CT0QEA: usize = 0x0168;
pub const V3D_CLE_CT1QEA: usize = 0x016C;
pub const V3D_CLE_CT0QMA: usize = 0x0170;
pub const V3D_CLE_CT0QMS: usize = 0x0174;
pub const V3D_CLE_CT1QCFG: usize = 0x0178;

pub const V3D_CLE_QCFG_ETFILT: u32 = 1 << 7;
pub const V3D_CLE_QCFG_ETPROC: u32 = 1 << 6;
pub const V3D_CLE_QCFG_MCDIS: u32 = 1 << 0;

pub const V3D_CTNCS_CTERR: u32 = 1 << 3;
pub const V3D_CTNCS_CTRUN: u32 = 1 << 5;
pub const V3D_CTNCS_CTRSTA: u32 = 1 << 15;
pub const V3D_CLE_CT0QTS_ENABLE: u32 = 1 << 1;

// Primitive Tile Binner (PTB) overflow pool registers (V3dBlock::Core0).
pub const V3D_PTB_BPCA: usize = 0x0300;
pub const V3D_PTB_BPCS: usize = 0x0304;
pub const V3D_PTB_BPOA: usize = 0x0308;
pub const V3D_PTB_BPOS: usize = 0x030C;
pub const V3D_PTB_BXCF: usize = 0x0310;

// Performance counter registers (V3dBlock::Core0).
pub const V3D_PCTR_0_EN: usize = 0x0650;
pub const V3D_PCTR_0_CLR: usize = 0x0654;
pub const V3D_PCTR_0_OVERFLOW: usize = 0x0658;

// Compute Shader Dispatch (CSD) registers (V3dBlock::Core0).
pub const V3D_CSD_STATUS: usize = 0x0900;
pub const V3D_CSD_QUEUED_CFG0: usize = 0x0904;
pub const V3D_CSD_QUEUED_CFG1: usize = 0x0908;
pub const V3D_CSD_QUEUED_CFG2: usize = 0x090C;
pub const V3D_CSD_QUEUED_CFG3: usize = 0x0910;
pub const V3D_CSD_QUEUED_CFG4: usize = 0x0914;
pub const V3D_CSD_QUEUED_CFG5: usize = 0x0918;
pub const V3D_CSD_QUEUED_CFG6: usize = 0x091C;
pub const V3D_CSD_CURRENT_CFG0: usize = 0x0920;
pub const V3D_CSD_CURRENT_CFG6: usize = 0x0938;
pub const V3D_CSD_CURRENT_ID0: usize = 0x093C;
pub const V3D_CSD_CURRENT_ID1: usize = 0x0940;

pub const V3D_CSD_STATUS_HAVE_QUEUED_DISPATCH: u32 = 1 << 0;
pub const V3D_CSD_STATUS_HAVE_CURRENT_DISPATCH: u32 = 1 << 1;
pub const V3D_CSD_STATUS_NUM_ACTIVE_SHIFT: u32 = 2;
pub const V3D_CSD_STATUS_NUM_ACTIVE_MASK: u32 = 0x3 << V3D_CSD_STATUS_NUM_ACTIVE_SHIFT;
pub const V3D_CSD_STATUS_NUM_COMPLETED_SHIFT: u32 = 4;
pub const V3D_CSD_STATUS_NUM_COMPLETED_MASK: u32 = 0xFF << V3D_CSD_STATUS_NUM_COMPLETED_SHIFT;

pub const V3D_CSD_CFG3_OVERLAP_WITH_PREV: u32 = 1 << 26;

pub const V3D_POLL_LIMIT: usize = 100_000;

pub const ERR_BAD_MAGIC: &str = "v3d: invalid IDENT0 magic";
pub const ERR_UNSUPPORTED_VER: &str = "v3d: expected V3D 4.2 hardware";
pub const ERR_NO_CORES: &str = "v3d: hub reports zero cores";
pub const ERR_NO_MMU: &str = "v3d: hub reports no MMU";
pub const ERR_NO_QPU: &str = "v3d: core reports zero QPUs";
pub const ERR_PT_ALIGN: &str = "v3d: page table physical address not 4 KiB aligned";
pub const ERR_PT_RANGE: &str = "v3d: page table physical address exceeds 44-bit limit";
pub const ERR_PTE_ALIGN: &str = "v3d: physical page not 4 KiB aligned";
pub const ERR_PTE_RANGE: &str = "v3d: physical page exceeds 40-bit PTE PFN";
pub const ERR_VA_ALIGN: &str = "v3d: GPU virtual address or size not 4 KiB aligned";
pub const ERR_VA_RANGE: &str = "v3d: GPU virtual address range overflow";
pub const ERR_MMU_FLUSH_TIMEOUT: &str = "v3d: MMU TLB flush timeout";
pub const ERR_CLE_RANGE: &str = "v3d: invalid CLE command list address range";
pub const ERR_CLE_ERROR: &str = "v3d: CLE thread in error state";
pub const ERR_OVERFLOW_SIZE: &str = "v3d: binner overflow size must be non-zero";
pub const ERR_CSD_WORKGROUP: &str = "v3d: CSD workgroup dimensions must be non-zero";
pub const ERR_CSD_SHADER_ADDR: &str = "v3d: CSD shader address must be non-zero and 8-byte aligned";
pub const ERR_CSD_FLAGS: &str = "v3d: CSD shader flags exceed 3 bits";
pub const ERR_CSD_BUSY: &str = "v3d: CSD queue full";
pub const ERR_TFU_ADDR: &str = "v3d: TFU input/output GPU addresses must be non-zero";
pub const ERR_TFU_BUSY: &str = "v3d: TFU queue full";
pub const ERR_WAIT_TIMEOUT: &str = "v3d: GPU job timeout";
pub const ERR_GPU_FAULT: &str = "v3d: GPU fault";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum V3dBlock {
    Hub,
    Core0,
}

impl V3dBlock {
    pub const fn base_addr(self) -> usize {
        match self {
            Self::Hub => V3D_HUB_BASE,
            Self::Core0 => V3D_CORE0_BASE,
        }
    }
}

pub trait V3dRegs {
    fn read32(&self, block: V3dBlock, off: usize) -> u32;
    fn write32(&self, block: V3dBlock, off: usize, val: u32);
}

pub trait V3dDma {
    fn page_table_paddr(&self) -> u64;
    fn write_pte(&self, pte_index: usize, pte: u32) -> Result<()>;
    fn read_pte(&self, pte_index: usize) -> Result<u32>;
    fn alloc_buffer(&self, len: usize, align: usize) -> Result<u64>;
    fn free_buffer(&self, phys: u64);
    fn write_buffer(&self, phys: u64, offset: usize, src: &[u8]) -> Result<()>;
    fn read_buffer(&self, phys: u64, offset: usize, dst: &mut [u8]) -> Result<()>;
    fn sync_for_device(&self, phys: u64, len: usize);
    fn sync_for_cpu(&self, phys: u64, len: usize);
    fn fence(&self, order: Ordering) {
        core::sync::atomic::fence(order);
    }
    /// Physical address of the MMU scratch page for illegal accesses.
    fn mmu_scratch_paddr(&self) -> Option<u64> {
        None
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct V3dIdent {
    pub hub_ident0: u32,
    pub hub_ident1: u32,
    pub hub_ident2: u32,
    pub hub_ident3: u32,
    pub core_ident0: u32,
    pub core_ident1: u32,
    pub core_ident2: u32,
    pub version: u32,
    pub rev: u32,
    pub core_major: u32,
    pub ncores: u32,
    pub with_mmu: bool,
    pub with_tfu: bool,
    pub with_l3c: bool,
    pub l3c_kb: u32,
    pub nslc: u32,
    pub qups: u32,
    pub qpu_count: u32,
    pub ntmu: u32,
    pub nsem: u32,
    pub vpm_size: u32,
}

impl V3dIdent {
    pub const fn tech_ver(&self) -> u32 {
        self.version / 10
    }

    pub const fn tech_rev(&self) -> u32 {
        self.version % 10
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MmuViolation {
    pub addr: u32,
    pub id: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HubIrqStatus {
    pub raw: u32,
    pub tfu_done: bool,
    pub mmu_wrv: bool,
    pub mmu_pti: bool,
    pub mmu_cap: bool,
    pub mmu_violation: Option<MmuViolation>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CoreIrqStatus {
    pub raw: u32,
    pub rcl_done: bool,
    pub bcl_done: bool,
    pub out_of_mem: bool,
    pub spill_use: bool,
    pub gmp_violation: bool,
    pub csd_done: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BclJob {
    pub qba: u32,
    pub qea: u32,
    pub dma_phys: u64,
    pub dma_len: usize,
    pub qma: Option<u32>,
    pub qms: u32,
    pub enable_qts: bool,
    pub qts: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RclJob {
    pub qba: u32,
    pub qea: u32,
    pub dma_phys: u64,
    pub dma_len: usize,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CsdJob {
    pub wg_x: u16,
    pub wg_y: u16,
    pub wg_z: u16,
    pub wg_x_offset: u16,
    pub wg_y_offset: u16,
    pub wg_z_offset: u16,
    pub cfg3: u32,
    pub cfg4: u32,
    pub shader_addr: u32,
    pub shader_flags: u8,
    pub uniform_addr: u32,
    pub shader_dma: Option<(u64, usize)>,
    pub uniform_dma: Option<(u64, usize)>,
}

impl CsdJob {
    pub fn encode_cfgs(&self) -> Result<[u32; 7]> {
        if self.wg_x == 0 || self.wg_y == 0 || self.wg_z == 0 {
            return Err(ERR_CSD_WORKGROUP);
        }
        if self.shader_addr == 0 || (self.shader_addr & 0x7) != 0 {
            return Err(ERR_CSD_SHADER_ADDR);
        }
        if self.shader_flags > 0x7 {
            return Err(ERR_CSD_FLAGS);
        }
        Ok([
            (u32::from(self.wg_x) << 16) | u32::from(self.wg_x_offset),
            (u32::from(self.wg_y) << 16) | u32::from(self.wg_y_offset),
            (u32::from(self.wg_z) << 16) | u32::from(self.wg_z_offset),
            self.cfg3,
            self.cfg4,
            (self.shader_addr & !0x7) | u32::from(self.shader_flags),
            self.uniform_addr,
        ])
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TfuJob {
    pub iia: u32,
    pub iis: u32,
    pub ica: u32,
    pub iua: u32,
    pub ioa: u32,
    pub ios: u32,
    pub icfg: u32,
    pub coef: [u32; 4],
    pub src_dma: Option<(u64, usize)>,
}

pub const fn encode_csd_cfg3(
    wg_size: u8,
    wgs_per_sg: u8,
    batches_per_sg_m1: u8,
    max_sg_id: u8,
    overlap_with_prev: bool,
) -> u32 {
    let base = (wg_size as u32)
        | (((wgs_per_sg & 0xF) as u32) << 8)
        | ((batches_per_sg_m1 as u32) << 12)
        | (((max_sg_id & 0x3F) as u32) << 20);
    if overlap_with_prev {
        base | V3D_CSD_CFG3_OVERLAP_WITH_PREV
    } else {
        base
    }
}

pub fn encode_pte(paddr: u64, writeable: bool) -> Result<u32> {
    if (paddr & (V3D_MMU_PAGE_SIZE as u64 - 1)) != 0 {
        return Err(ERR_PTE_ALIGN);
    }
    let pfn = paddr >> V3D_MMU_PAGE_SHIFT;
    if pfn > u64::from(V3D_PTE_PFN_MASK) {
        return Err(ERR_PTE_RANGE);
    }
    let flags = if writeable {
        V3D_PTE_VALID | V3D_PTE_WRITEABLE
    } else {
        V3D_PTE_VALID
    };
    Ok(flags | (pfn as u32))
}

pub const fn decode_pte(pte: u32) -> Option<(u64, bool)> {
    if pte & V3D_PTE_VALID == 0 {
        return None;
    }
    let paddr = ((pte & V3D_PTE_PFN_MASK) as u64) << V3D_MMU_PAGE_SHIFT;
    let writeable = (pte & V3D_PTE_WRITEABLE) != 0;
    Some((paddr, writeable))
}

pub struct V3d<'a, R: V3dRegs + ?Sized, D: V3dDma + ?Sized> {
    pub(crate) regs: &'a R,
    pub(crate) dma: &'a D,
    pub(crate) poll_limit: usize,
}

impl<'a, R: V3dRegs + ?Sized, D: V3dDma + ?Sized> V3d<'a, R, D> {
    pub const fn new(regs: &'a R, dma: &'a D) -> Self {
        Self {
            regs,
            dma,
            poll_limit: V3D_POLL_LIMIT,
        }
    }

    pub const fn with_poll_limit(regs: &'a R, dma: &'a D, poll_limit: usize) -> Self {
        Self {
            regs,
            dma,
            poll_limit,
        }
    }

    pub fn probe(&self) -> Result<V3dIdent> {
        let hub_ident0 = self.regs.read32(V3dBlock::Hub, V3D_HUB_IDENT0);
        let hub_ident1 = self.regs.read32(V3dBlock::Hub, V3D_HUB_IDENT1);
        let hub_ident2 = self.regs.read32(V3dBlock::Hub, V3D_HUB_IDENT2);
        let hub_ident3 = self.regs.read32(V3dBlock::Hub, V3D_HUB_IDENT3);

        if hub_ident0 != V3D_HUB_IDENT0_MAGIC
            && (hub_ident0 & V3D_IDENT0_MAGIC_MASK) != V3D_IDENT0_MAGIC
        {
            return Err(ERR_BAD_MAGIC);
        }

        let tver = (hub_ident1 & V3D_HUB_IDENT1_TVER_MASK) >> V3D_HUB_IDENT1_TVER_SHIFT;
        let rev = (hub_ident1 & V3D_HUB_IDENT1_REV_MASK) >> V3D_HUB_IDENT1_REV_SHIFT;
        let version = tver * 10 + rev;
        if version != V3D_VERSION_42 {
            return Err(ERR_UNSUPPORTED_VER);
        }

        let ncores = (hub_ident1 & V3D_HUB_IDENT1_NCORES_MASK) >> V3D_HUB_IDENT1_NCORES_SHIFT;
        if ncores == 0 {
            return Err(ERR_NO_CORES);
        }

        let with_mmu = (hub_ident2 & V3D_HUB_IDENT2_WITH_MMU) != 0;
        if !with_mmu {
            return Err(ERR_NO_MMU);
        }

        let core_ident0 = self.regs.read32(V3dBlock::Core0, V3D_CORE_IDENT0);
        let core_ident1 = self.regs.read32(V3dBlock::Core0, V3D_CORE_IDENT1);
        let core_ident2 = self.regs.read32(V3dBlock::Core0, V3D_CORE_IDENT2);

        if (core_ident0 & V3D_IDENT0_MAGIC_MASK) != V3D_IDENT0_MAGIC {
            return Err(ERR_BAD_MAGIC);
        }
        let core_major = (core_ident0 & V3D_IDENT0_VER_MASK) >> V3D_IDENT0_VER_SHIFT;
        if core_major != V3D_TVER_4 {
            return Err(ERR_UNSUPPORTED_VER);
        }
        if (core_ident1 & V3D_IDENT1_REV_MASK) != V3D_REV_2 {
            return Err(ERR_UNSUPPORTED_VER);
        }
        let nslc = (core_ident1 & V3D_IDENT1_NSLC_MASK) >> V3D_IDENT1_NSLC_SHIFT;
        let qups = (core_ident1 & V3D_IDENT1_QUPS_MASK) >> V3D_IDENT1_QUPS_SHIFT;
        let qpu_count = nslc * qups;
        if qpu_count == 0 {
            return Err(ERR_NO_QPU);
        }

        Ok(V3dIdent {
            hub_ident0,
            hub_ident1,
            hub_ident2,
            hub_ident3,
            core_ident0,
            core_ident1,
            core_ident2,
            version,
            rev,
            core_major,
            ncores,
            with_mmu,
            with_tfu: (hub_ident1 & V3D_HUB_IDENT1_WITH_TFU) != 0,
            with_l3c: (hub_ident1 & V3D_HUB_IDENT1_WITH_L3C) != 0,
            l3c_kb: (hub_ident2 & V3D_HUB_IDENT2_L3C_NKB_MASK) >> V3D_HUB_IDENT2_L3C_NKB_SHIFT,
            nslc,
            qups,
            qpu_count,
            ntmu: (core_ident1 & V3D_IDENT1_NTMU_MASK) >> V3D_IDENT1_NTMU_SHIFT,
            nsem: (core_ident1 & V3D_IDENT1_NSEM_MASK) >> V3D_IDENT1_NSEM_SHIFT,
            vpm_size: ((core_ident1 & V3D_IDENT1_VPM_SIZE_MASK) >> V3D_IDENT1_VPM_SIZE_SHIFT)
                * V3D_VPM_SIZE_UNIT,
        })
    }

    pub fn init(&self) -> Result<V3dIdent> {
        let ident = self.probe()?;
        self.disable_irqs();
        self.init_core();
        self.configure_mmu()?;
        self.enable_irqs();
        Ok(ident)
    }

    pub fn init_core(&self) {
        self.regs.write32(V3dBlock::Core0, V3D_CTL_L2TFLSTA, 0);
        self.regs
            .write32(V3dBlock::Core0, V3D_CTL_L2TFLEND, u32::MAX);
    }

    /// Invalidate the texture and slice caches before starting a job.
    pub fn invalidate_caches(&self) {
        self.regs.write32(
            V3dBlock::Core0,
            V3D_CTL_L2TCACTL,
            V3D_L2TCACTL_L2TFLS | (V3D_L2TCACTL_FLM_FLUSH << V3D_L2TCACTL_FLM_SHIFT),
        );
        self.regs.write32(
            V3dBlock::Core0,
            V3D_CTL_SLCACTL,
            (0xf << V3D_SLCACTL_TVCCS_SHIFT)
                | (0xf << V3D_SLCACTL_TDCCS_SHIFT)
                | (0xf << V3D_SLCACTL_UCC_SHIFT)
                | (0xf << V3D_SLCACTL_ICC_SHIFT),
        );
    }

    /// Reinitialize hardware state after a platform GPU reset.
    pub fn resume_after_reset(&self) -> Result<V3dIdent> {
        self.init()
    }

    pub fn reset_cle(&self) {
        self.regs
            .write32(V3dBlock::Core0, V3D_CLE_CT0CS, V3D_CTNCS_CTRSTA);
        self.regs
            .write32(V3dBlock::Core0, V3D_CLE_CT1CS, V3D_CTNCS_CTRSTA);
    }

    pub fn disable_irqs(&self) {
        self.regs
            .write32(V3dBlock::Hub, V3D_HUB_INT_MSK_SET, u32::MAX);
        self.regs
            .write32(V3dBlock::Core0, V3D_CTL_INT_MSK_SET, u32::MAX);
        self.regs.write32(V3dBlock::Hub, V3D_HUB_INT_CLR, u32::MAX);
        self.regs
            .write32(V3dBlock::Core0, V3D_CTL_INT_CLR, u32::MAX);
    }

    pub fn enable_irqs(&self) {
        self.regs
            .write32(V3dBlock::Core0, V3D_CTL_INT_CLR, V3D_CORE_IRQS);
        self.regs.write32(V3dBlock::Hub, V3D_HUB_INT_CLR, V3D_HUB_IRQS);
        self.regs
            .write32(V3dBlock::Core0, V3D_CTL_INT_MSK_SET, !V3D_CORE_IRQS);
        self.regs
            .write32(V3dBlock::Core0, V3D_CTL_INT_MSK_CLR, V3D_CORE_IRQS);
        self.regs
            .write32(V3dBlock::Hub, V3D_HUB_INT_MSK_SET, !V3D_HUB_IRQS);
        self.regs
            .write32(V3dBlock::Hub, V3D_HUB_INT_MSK_CLR, V3D_HUB_IRQS);
    }

    pub fn configure_mmu(&self) -> Result<()> {
        let pt_pa = self.dma.page_table_paddr();
        if (pt_pa & (V3D_MMU_PAGE_SIZE as u64 - 1)) != 0 {
            return Err(ERR_PT_ALIGN);
        }
        let pt_pfn = pt_pa >> V3D_MMU_PAGE_SHIFT;
        if pt_pfn > u64::from(u32::MAX) {
            return Err(ERR_PT_RANGE);
        }

        self.dma.sync_for_device(pt_pa, V3D_MMU_PT_BYTES);
        self.dma.fence(Ordering::Release);

        self.regs
            .write32(V3dBlock::Hub, V3D_MMU_PT_PA_BASE, pt_pfn as u32);
        self.regs
            .write32(V3dBlock::Hub, V3D_MMU_CTL, V3D_MMU_CTL_INIT);
        if let Some(scratch) = self.dma.mmu_scratch_paddr() {
            if (scratch & (V3D_MMU_PAGE_SIZE as u64 - 1)) != 0 {
                return Err(ERR_PT_ALIGN);
            }
            let scratch_pfn = permission_pfn(scratch)?;
            self.regs.write32(
                V3dBlock::Hub,
                V3D_MMU_ILLEGAL_ADDR,
                scratch_pfn | V3D_MMU_ILLEGAL_ADDR_ENABLE,
            );
        }
        self.regs
            .write32(V3dBlock::Hub, V3D_MMUC_CONTROL, V3D_MMUC_CONTROL_ENABLE);
        self.flush_mmu_tlb()
    }

    pub fn is_mmu_flush_done(&self) -> bool {
        let mmu_busy =
            (self.regs.read32(V3dBlock::Hub, V3D_MMU_CTL) & V3D_MMU_CTL_TLB_CLEARING) != 0;
        let mmuc_busy =
            (self.regs.read32(V3dBlock::Hub, V3D_MMUC_CONTROL) & V3D_MMUC_CONTROL_FLUSHING) != 0;
        !mmu_busy && !mmuc_busy
    }

    pub fn flush_mmu_tlb(&self) -> Result<()> {
        self.regs.write32(
            V3dBlock::Hub,
            V3D_MMUC_CONTROL,
            V3D_MMUC_CONTROL_FLUSH | V3D_MMUC_CONTROL_ENABLE,
        );
        self.poll_mmu_bit_clear(V3D_MMUC_CONTROL, V3D_MMUC_CONTROL_FLUSHING)?;

        let ctl = self.regs.read32(V3dBlock::Hub, V3D_MMU_CTL);
        self.regs
            .write32(V3dBlock::Hub, V3D_MMU_CTL, ctl | V3D_MMU_CTL_TLB_CLEAR);
        self.poll_mmu_bit_clear(V3D_MMU_CTL, V3D_MMU_CTL_TLB_CLEARING)?;
        Ok(())
    }

    fn poll_mmu_bit_clear(&self, reg: usize, mask: u32) -> Result<()> {
        for _ in 0..self.poll_limit {
            if (self.regs.read32(V3dBlock::Hub, reg) & mask) == 0 {
                return Ok(());
            }
        }
        Err(ERR_MMU_FLUSH_TIMEOUT)
    }

    pub fn mmu_violation_info(&self) -> MmuViolation {
        MmuViolation {
            addr: self.regs.read32(V3dBlock::Hub, V3D_MMU_VIO_ADDR),
            id: self.regs.read32(V3dBlock::Hub, V3D_MMU_VIO_ID),
        }
    }

    pub fn mmu_debug_info(&self) -> u32 {
        self.regs.read32(V3dBlock::Hub, V3D_MMU_DEBUG_INFO)
    }

    pub fn submit_bcl(&self, job: &BclJob) -> Result<()> {
        if job.qba >= job.qea || job.dma_len == 0 {
            return Err(ERR_CLE_RANGE);
        }
        let ct0cs = self.regs.read32(V3dBlock::Core0, V3D_CLE_CT0CS);
        if (ct0cs & V3D_CTNCS_CTERR) != 0 {
            return Err(ERR_CLE_ERROR);
        }

        self.dma.sync_for_device(job.dma_phys, job.dma_len);
        self.dma.fence(Ordering::Release);
        self.invalidate_caches();
        self.regs.write32(V3dBlock::Core0, V3D_PTB_BPOS, 0);

        if let Some(qma) = job.qma {
            self.regs.write32(V3dBlock::Core0, V3D_CLE_CT0QMA, qma);
            self.regs.write32(V3dBlock::Core0, V3D_CLE_CT0QMS, job.qms);
        }
        if job.enable_qts {
            self.regs.write32(
                V3dBlock::Core0,
                V3D_CLE_CT0QTS,
                V3D_CLE_CT0QTS_ENABLE | job.qts,
            );
        }
        self.regs.write32(V3dBlock::Core0, V3D_CLE_CT0QBA, job.qba);
        self.regs.write32(V3dBlock::Core0, V3D_CLE_CT0QEA, job.qea);
        Ok(())
    }

    pub fn submit_rcl(&self, job: &RclJob) -> Result<()> {
        if job.qba >= job.qea || job.dma_len == 0 {
            return Err(ERR_CLE_RANGE);
        }
        let ct1cs = self.regs.read32(V3dBlock::Core0, V3D_CLE_CT1CS);
        if (ct1cs & V3D_CTNCS_CTERR) != 0 {
            return Err(ERR_CLE_ERROR);
        }

        self.dma.sync_for_device(job.dma_phys, job.dma_len);
        self.dma.fence(Ordering::Release);
        self.invalidate_caches();

        self.regs.write32(V3dBlock::Core0, V3D_CLE_CT1QBA, job.qba);
        self.regs.write32(V3dBlock::Core0, V3D_CLE_CT1QEA, job.qea);
        Ok(())
    }

    pub fn supply_binner_overflow(&self, gpu_va: u32, size: u32) -> Result<()> {
        if size == 0 {
            return Err(ERR_OVERFLOW_SIZE);
        }
        self.dma.fence(Ordering::Release);
        self.regs.write32(V3dBlock::Core0, V3D_PTB_BPOA, gpu_va);
        self.regs.write32(V3dBlock::Core0, V3D_PTB_BPOS, size);
        Ok(())
    }

    pub fn submit_csd(&self, job: &CsdJob) -> Result<()> {
        let cfgs = job.encode_cfgs()?;
        let status = self.regs.read32(V3dBlock::Core0, V3D_CSD_STATUS);
        if (status & V3D_CSD_STATUS_HAVE_QUEUED_DISPATCH) != 0 {
            return Err(ERR_CSD_BUSY);
        }

        if let Some((phys, len)) = job.shader_dma {
            self.dma.sync_for_device(phys, len);
        }
        if let Some((phys, len)) = job.uniform_dma {
            self.dma.sync_for_device(phys, len);
        }
        self.dma.fence(Ordering::Release);
        self.invalidate_caches();

        for (i, &cfg) in cfgs.iter().enumerate().skip(1) {
            self.regs
                .write32(V3dBlock::Core0, V3D_CSD_QUEUED_CFG0 + i * 4, cfg);
        }
        self.regs
            .write32(V3dBlock::Core0, V3D_CSD_QUEUED_CFG0, cfgs[0]);
        Ok(())
    }

    pub fn submit_tfu(&self, job: &TfuJob) -> Result<()> {
        if job.iia == 0 || job.ioa == 0 {
            return Err(ERR_TFU_ADDR);
        }
        let cs = self.regs.read32(V3dBlock::Hub, V3D_TFU_CS);
        if (cs & V3D_TFU_CS_BUSY) != 0 && (cs & V3D_TFU_CS_NFREE_MASK) == 0 {
            return Err(ERR_TFU_BUSY);
        }

        if let Some((phys, len)) = job.src_dma {
            self.dma.sync_for_device(phys, len);
        }
        self.dma.fence(Ordering::Release);

        self.regs.write32(V3dBlock::Hub, V3D_TFU_IIA, job.iia);
        self.regs.write32(V3dBlock::Hub, V3D_TFU_IIS, job.iis);
        self.regs.write32(V3dBlock::Hub, V3D_TFU_ICA, job.ica);
        self.regs.write32(V3dBlock::Hub, V3D_TFU_IUA, job.iua);
        self.regs.write32(V3dBlock::Hub, V3D_TFU_IOA, job.ioa);
        self.regs.write32(V3dBlock::Hub, V3D_TFU_IOS, job.ios);
        self.regs.write32(V3dBlock::Hub, V3D_TFU_COEF0, job.coef[0]);
        if (job.coef[0] & V3D_TFU_COEF0_USECOEF) != 0 {
            self.regs.write32(V3dBlock::Hub, V3D_TFU_COEF1, job.coef[1]);
            self.regs.write32(V3dBlock::Hub, V3D_TFU_COEF2, job.coef[2]);
            self.regs.write32(V3dBlock::Hub, V3D_TFU_COEF3, job.coef[3]);
        }
        self.regs
            .write32(V3dBlock::Hub, V3D_TFU_ICFG, job.icfg | V3D_TFU_ICFG_IOC);
        Ok(())
    }

    pub fn handle_hub_irq(&self) -> HubIrqStatus {
        let raw = self.regs.read32(V3dBlock::Hub, V3D_HUB_INT_STS);
        if raw != 0 {
            self.regs.write32(V3dBlock::Hub, V3D_HUB_INT_CLR, raw);
        }
        let tfu_done = (raw & V3D_HUB_INT_TFUC) != 0;
        let mmu_wrv = (raw & V3D_HUB_INT_MMU_WRV) != 0;
        let mmu_pti = (raw & V3D_HUB_INT_MMU_PTI) != 0;
        let mmu_cap = (raw & V3D_HUB_INT_MMU_CAP) != 0;
        let mmu_violation = if (raw & V3D_HUB_INT_MMU_MASK) != 0 {
            Some(self.mmu_violation_info())
        } else {
            None
        };
        if tfu_done {
            self.dma.fence(Ordering::Acquire);
        }
        HubIrqStatus {
            raw,
            tfu_done,
            mmu_wrv,
            mmu_pti,
            mmu_cap,
            mmu_violation,
        }
    }

    pub fn handle_core_irq(&self) -> CoreIrqStatus {
        let raw = self.regs.read32(V3dBlock::Core0, V3D_CTL_INT_STS);
        if raw != 0 {
            self.regs.write32(V3dBlock::Core0, V3D_CTL_INT_CLR, raw);
        }
        let rcl_done = (raw & V3D_INT_FRDONE) != 0;
        let bcl_done = (raw & V3D_INT_FLDONE) != 0;
        let out_of_mem = (raw & V3D_INT_OUTOMEM) != 0;
        let spill_use = (raw & V3D_INT_SPILLUSE) != 0;
        let gmp_violation = (raw & V3D_INT_GMPV) != 0;
        let csd_done = (raw & V3D_INT_CSDDONE) != 0;
        if rcl_done || bcl_done || csd_done {
            self.dma.fence(Ordering::Acquire);
        }
        CoreIrqStatus {
            raw,
            rcl_done,
            bcl_done,
            out_of_mem,
            spill_use,
            gmp_violation,
            csd_done,
        }
    }

    /// Poll core interrupt status for `mask` (without acknowledging) or service MMU faults.
    pub fn wait_core_irq(&self, mask: u32, limit: usize) -> Result<CoreIrqStatus> {
        for _ in 0..limit {
            let hub = self.regs.read32(V3dBlock::Hub, V3D_HUB_INT_STS);
            if hub & V3D_HUB_INT_MMU_MASK != 0 {
                let _ = self.handle_hub_irq();
                return Err(ERR_GPU_FAULT);
            }
            let raw = self.regs.read32(V3dBlock::Core0, V3D_CTL_INT_STS);
            if raw & V3D_INT_OUTOMEM != 0 {
                let _ = self.handle_core_irq();
                return Err(ERR_GPU_FAULT);
            }
            if raw & V3D_INT_GMPV != 0 {
                let _ = self.handle_core_irq();
                return Err(ERR_GPU_FAULT);
            }
            if raw & mask != 0 {
                return Ok(self.handle_core_irq());
            }
            core::hint::spin_loop();
        }
        Err(ERR_WAIT_TIMEOUT)
    }

    pub fn wait_tfu_done(&self, limit: usize) -> Result<HubIrqStatus> {
        for _ in 0..limit {
            let raw = self.regs.read32(V3dBlock::Hub, V3D_HUB_INT_STS);
            if raw & V3D_HUB_INT_MMU_MASK != 0 {
                let _ = self.handle_hub_irq();
                return Err(ERR_GPU_FAULT);
            }
            if raw & V3D_HUB_INT_TFUC != 0 {
                return Ok(self.handle_hub_irq());
            }
            core::hint::spin_loop();
        }
        Err(ERR_WAIT_TIMEOUT)
    }

    pub fn sync_output_for_cpu(&self, phys: u64, len: usize) {
        self.dma.fence(Ordering::Acquire);
        self.dma.sync_for_cpu(phys, len);
    }
}

/// Maximum time multiplier for a job whose control list is still advancing.
pub const PROGRESS_TIMEOUT_MAX_MULTIPLIER: u32 = 4;

/// Control-list executor progress registers sampled by the job watchdog.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ControlListProgress {
    pub ct0cs: u32,
    pub ct0ca: u32,
    pub ct0ra: u32,
    pub ct0ea: u32,
    pub ct1cs: u32,
    pub ct1ca: u32,
    pub ct1ra: u32,
    pub ct1ea: u32,
}

/// Decision returned by [`ProgressWatchdog::check`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProgressWatchdogAction {
    Continue,
    TimedOut,
}

/// Progress-aware timeout watchdog: advancing control lists extend the
/// deadline, stalled lists time out at the base deadline, and the total
/// extension is bounded by `max_multiplier * base_timeout`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProgressWatchdog {
    base_timeout: u64,
    max_elapsed: u64,
    deadline: u64,
    last: ControlListProgress,
}

impl ProgressWatchdog {
    pub fn new(base_timeout: u64, max_multiplier: u32, initial: ControlListProgress) -> Self {
        let base_timeout = base_timeout.max(1);
        let max_elapsed = base_timeout.saturating_mul(u64::from(max_multiplier.max(1)));
        Self {
            base_timeout,
            max_elapsed,
            deadline: base_timeout,
            last: initial,
        }
    }

    pub const fn deadline(&self) -> u64 {
        self.deadline
    }

    pub const fn max_elapsed(&self) -> u64 {
        self.max_elapsed
    }

    pub fn check(&mut self, elapsed: u64, progress: ControlListProgress) -> ProgressWatchdogAction {
        if elapsed < self.deadline {
            return ProgressWatchdogAction::Continue;
        }
        let advanced = progress != self.last;
        self.last = progress;
        if !advanced || elapsed >= self.max_elapsed {
            return ProgressWatchdogAction::TimedOut;
        }
        let next = self
            .deadline
            .saturating_add(self.base_timeout)
            .min(self.max_elapsed);
        if next <= elapsed || next <= self.deadline {
            return ProgressWatchdogAction::TimedOut;
        }
        self.deadline = next;
        ProgressWatchdogAction::Continue
    }
}

fn permission_pfn(paddr: u64) -> Result<u32> {
    let pfn = paddr >> V3D_MMU_PAGE_SHIFT;
    if pfn > u64::from(u32::MAX) {
        return Err(ERR_PT_RANGE);
    }
    Ok(pfn as u32)
}
