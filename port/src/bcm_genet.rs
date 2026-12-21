//! Broadcom GENET v5 Gigabit Ethernet driver core (BCM2711, Raspberry Pi 4B).

use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use crate::Result;

pub const GENET_BASE: usize = 0xFD58_0000;

pub const SYS_BASE: usize = 0x0000;
pub const SYS_REV_CTRL: usize = SYS_BASE;
pub const SYS_PORT_CTRL: usize = SYS_BASE + 0x04;
pub const SYS_RBUF_FLUSH_CTRL: usize = SYS_BASE + 0x08;
pub const SYS_TBUF_FLUSH_CTRL: usize = SYS_BASE + 0x0C;

pub const SYS_PORT_CTRL_EXT_GPHY: u32 = 3;
pub const SYS_RBUF_FLUSH: u32 = 1 << 1;
pub const SYS_TBUF_FLUSH: u32 = 1 << 1;

pub const EXT_BASE: usize = 0x0080;
pub const EXT_RGMII_OOB_CTRL: usize = EXT_BASE + 0x0C;
pub const RGMII_LINK: u32 = 1 << 4;
pub const OOB_DISABLE: u32 = 1 << 5;
pub const RGMII_MODE_EN: u32 = 1 << 6;
pub const ID_MODE_DIS: u32 = 1 << 16;

pub const INTRL2_0_BASE: usize = 0x0200;
pub const INTRL2_0_STAT: usize = INTRL2_0_BASE;
pub const INTRL2_0_CLEAR: usize = INTRL2_0_BASE + 0x08;
pub const INTRL2_0_MASK_SET: usize = INTRL2_0_BASE + 0x10;
pub const INTRL2_0_MASK_CLEAR: usize = INTRL2_0_BASE + 0x14;
pub const INTRL2_0_RXDMA_DONE: u32 = 1 << 13;
pub const INTRL2_0_TXDMA_DONE: u32 = 1 << 16;

pub const RBUF_BASE: usize = 0x0300;
pub const RBUF_CTRL: usize = RBUF_BASE;
pub const RBUF_TBUF_SIZE_CTRL: usize = RBUF_BASE + 0xB4;
pub const RBUF_64B_EN: u32 = 1;
pub const RBUF_ALIGN_2B: u32 = 1 << 1;

pub const UMAC_BASE: usize = 0x0800;
pub const UMAC_CMD: usize = UMAC_BASE + 0x08;
pub const UMAC_MAC0: usize = UMAC_BASE + 0x0C;
pub const UMAC_MAC1: usize = UMAC_BASE + 0x10;
pub const UMAC_MAX_FRAME_LEN: usize = UMAC_BASE + 0x14;
pub const UMAC_MIB_CTRL: usize = UMAC_BASE + 0x580;
pub const UMAC_MDIO_CMD: usize = UMAC_BASE + 0x614;
pub const MDIO_CMD: usize = UMAC_MDIO_CMD;

pub const UMAC_TX_EN: u32 = 1;
pub const UMAC_RX_EN: u32 = 1 << 1;
pub const UMAC_SPEED_SHIFT: u32 = 2;
pub const UMAC_SPEED_MASK: u32 = 0x3 << UMAC_SPEED_SHIFT;
pub const UMAC_SPEED_10: u32 = 0;
pub const UMAC_SPEED_100: u32 = 1;
pub const UMAC_SPEED_1000: u32 = 2;
pub const UMAC_PROMISC: u32 = 1 << 4;
pub const UMAC_HD_ENA: u32 = 1 << 10;
pub const UMAC_SW_RESET: u32 = 1 << 13;
pub const UMAC_LCL_LOOP_EN: u32 = 1 << 15;

pub const UMAC_MIB_RESET_RX: u32 = 1;
pub const UMAC_MIB_RESET_RUNT: u32 = 1 << 1;
pub const UMAC_MIB_RESET_TX: u32 = 1 << 2;

pub const MDIO_START_BUSY: u32 = 1 << 29;
pub const MDIO_READ_FAIL: u32 = 1 << 28;
pub const MDIO_READ: u32 = 1 << 27;
pub const MDIO_WRITE: u32 = 1 << 26;
pub const MDIO_PMD_SHIFT: u32 = 21;
pub const MDIO_REG_SHIFT: u32 = 16;
pub const MDIO_DATA_MASK: u32 = 0xFFFF;

pub const RDMA_REG_BASE: usize = 0x2000;
pub const TDMA_REG_BASE: usize = 0x4000;
pub const RDMA_BASE: usize = RDMA_REG_BASE;
pub const TDMA_BASE: usize = TDMA_REG_BASE;

pub const DMA_DESC_COUNT: usize = 256;
pub const DMA_DESC_SIZE: usize = 12;
pub const DMA_DESC_WORDS: usize = 3;
pub const DMA_RING_STRIDE: usize = 0x40;
pub const DMA_DEFAULT_RING: usize = 16;
pub const DMA_RING_COUNT: usize = 17;

pub const DMA_DESC_LENGTH_STATUS: usize = 0x00;
pub const DMA_DESC_LEN_STAT: usize = DMA_DESC_LENGTH_STATUS;
pub const DMA_DESC_ADDRESS_LO: usize = 0x04;
pub const DMA_DESC_ADDR_LO: usize = DMA_DESC_ADDRESS_LO;
pub const DMA_DESC_ADDRESS_HI: usize = 0x08;
pub const DMA_DESC_ADDR_HI: usize = DMA_DESC_ADDRESS_HI;

pub const RDMA_DESC_BASE: usize = RDMA_REG_BASE;
pub const TDMA_DESC_BASE: usize = TDMA_REG_BASE;
pub const RDMA_RING_REGS_BASE: usize = RDMA_REG_BASE + DMA_DESC_COUNT * DMA_DESC_SIZE;
pub const TDMA_RING_REGS_BASE: usize = TDMA_REG_BASE + DMA_DESC_COUNT * DMA_DESC_SIZE;
pub const RDMA_DEFAULT_RING_BASE: usize = RDMA_RING_REGS_BASE + DMA_DEFAULT_RING * DMA_RING_STRIDE;
pub const TDMA_DEFAULT_RING_BASE: usize = TDMA_RING_REGS_BASE + DMA_DEFAULT_RING * DMA_RING_STRIDE;

pub const RDMA_GLOBAL_BASE: usize = RDMA_REG_BASE + 0x1040;
pub const TDMA_GLOBAL_BASE: usize = TDMA_REG_BASE + 0x1040;

pub const DMA_RING_WRITE_PTR: usize = 0x00;
pub const DMA_RING_PROD_INDEX: usize = 0x04;
pub const DMA_RING_CONS_INDEX: usize = 0x08;
pub const DMA_RING_BUF_SIZE: usize = 0x0C;
pub const DMA_RING_START_ADDR: usize = 0x10;
pub const DMA_RING_END_ADDR: usize = 0x14;
pub const DMA_RING_MBUF_DONE_THRESH: usize = 0x18;
pub const DMA_RING_XON_XOFF_THRESH: usize = 0x1C;
pub const DMA_RING_READ_PTR: usize = 0x20;

pub const DMA_RING_CFG: usize = 0x00;
pub const DMA_CTRL: usize = 0x04;
pub const DMA_STATUS: usize = 0x08;
pub const DMA_SCB_BURST_SIZE: usize = 0x0C;

pub const RDMA_RING_CFG: usize = RDMA_GLOBAL_BASE + DMA_RING_CFG;
pub const RDMA_CTRL: usize = RDMA_GLOBAL_BASE + DMA_CTRL;
pub const RDMA_STATUS: usize = RDMA_GLOBAL_BASE + DMA_STATUS;
pub const RDMA_SCB_BURST_SIZE: usize = RDMA_GLOBAL_BASE + DMA_SCB_BURST_SIZE;
pub const TDMA_RING_CFG: usize = TDMA_GLOBAL_BASE + DMA_RING_CFG;
pub const TDMA_CTRL: usize = TDMA_GLOBAL_BASE + DMA_CTRL;
pub const TDMA_STATUS: usize = TDMA_GLOBAL_BASE + DMA_STATUS;
pub const TDMA_SCB_BURST_SIZE: usize = TDMA_GLOBAL_BASE + DMA_SCB_BURST_SIZE;

pub const DMA_EN: u32 = 1;
pub const DMA_RING_BUF_EN_SHIFT: usize = 1;
pub const DMA_RING_CFG_RING16: u32 = 1 << DMA_DEFAULT_RING;
pub const DMA_RING16_BUF_EN: u32 = 1 << (DMA_DEFAULT_RING + DMA_RING_BUF_EN_SHIFT);
pub const DMA_CTRL_ENABLE_RING16: u32 = DMA_EN | DMA_RING16_BUF_EN;
pub const DMA_MAX_BURST_LENGTH: u32 = 8;

pub const DMA_RING_SIZE_SHIFT: u32 = 16;
pub const DMA_RING_SIZE_MASK: u32 = 0xFFFF;
pub const DMA_RING_BUFFER_SIZE_MASK: u32 = 0xFFFF;

pub const DMA_P_INDEX_MASK: u32 = 0xFFFF;
pub const DMA_C_INDEX_MASK: u32 = 0xFFFF;

pub const MBUF_DONE_THRESHOLD: u32 = 10;
pub const DMA_FC_THRESH_LO: u32 = 5;
pub const DMA_FC_THRESH_HI: u32 = (DMA_DESC_COUNT as u32) >> 4;
pub const DMA_FC_THRESH_VALUE: u32 = (DMA_FC_THRESH_LO << 16) | DMA_FC_THRESH_HI;

pub const DMA_BUFLENGTH_MASK: u32 = 0x0FFF;
pub const DMA_BUFLENGTH_SHIFT: u32 = 16;
pub const DMA_OWN: u32 = 0x8000;
pub const DMA_EOP: u32 = 0x4000;
pub const DMA_SOP: u32 = 0x2000;
pub const DMA_WRAP: u32 = 0x1000;

pub const DMA_TX_UNDERRUN: u32 = 0x0200;
pub const DMA_TX_APPEND_CRC: u32 = 0x0040;
pub const DMA_TX_OW_CRC: u32 = 0x0020;
pub const DMA_TX_DO_CSUM: u32 = 0x0010;
pub const DMA_TX_QTAG_SHIFT: u32 = 7;
pub const DMA_TX_QTAG_MASK: u32 = 0x3F;
pub const DMA_TX_QTAG: u32 = DMA_TX_QTAG_MASK << DMA_TX_QTAG_SHIFT;

pub const DMA_RX_OV: u32 = 0x0001;
pub const DMA_RX_CRC_ERROR: u32 = 0x0002;
pub const DMA_RX_RXER: u32 = 0x0004;
pub const DMA_RX_NO: u32 = 0x0008;
pub const DMA_RX_LG: u32 = 0x0010;
pub const DMA_RX_MULT: u32 = 0x0020;
pub const DMA_RX_BRDCAST: u32 = 0x0040;
pub const DMA_RX_ERROR_MASK: u32 = DMA_RX_OV | DMA_RX_CRC_ERROR | DMA_RX_RXER | DMA_RX_NO | DMA_RX_LG;

pub const DMA_CEILING: u64 = 0xC000_0000;
pub const ERR_DMA_CEILING: &str = "genet: DMA address above 3GiB ceiling";
pub const ERR_MDIO_TIMEOUT: &str = "genet: MDIO timeout";
pub const ERR_MDIO_RANGE: &str = "genet: MDIO address out of range";
pub const ERR_MDIO_READ_FAIL: &str = "genet: MDIO read failed";
pub const ERR_RING_LEN: &str = "genet: invalid ring length";
pub const ERR_DESC_INDEX: &str = "genet: descriptor index out of range";
pub const ERR_TX_UNINIT: &str = "genet: TX ring not initialized";
pub const ERR_RX_UNINIT: &str = "genet: RX ring not initialized";
pub const ERR_TX_RING_FULL: &str = "genet: TX ring full";
pub const ERR_TX_FRAME_LEN: &str = "genet: TX frame length";
pub const ERR_TX_QTAG: &str = "genet: invalid TX queue tag";
pub const ERR_RX_FRAME: &str = "genet: RX frame error";
pub const ERR_RX_BUF_SMALL: &str = "genet: RX output buffer too small";
pub const ERR_RX_EMPTY: &str = "genet: RX slot empty";
pub const ERR_RX_BUF_LEN: &str = "genet: invalid RX buffer length";
pub const ERR_MAX_FRAME: &str = "genet: invalid max frame length";

pub const POLL_LIMIT: usize = 100_000;
pub const PHY_ADDR: u8 = 1;
pub const RX_BUF_LEN: usize = 2048;
pub const RX_ALIGN_PAD: usize = 2;
pub const MAX_FRAME_LEN: usize = 1536;
pub const MAX_FRAME_LEN_LIMIT: usize = 0x3FFF;

pub trait GenetRegs {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

pub trait GenetDma {
    fn alloc_frame(&self, len: usize) -> Result<u64>;
    fn free_frame(&self, phys: u64);
    fn register_buffer(&self, phys: u64, len: usize) -> Result<()> {
        check_dma_range(phys, len)
    }
    fn read_frame(&self, phys: u64, offset: usize, dst: &mut [u8]) -> Result<()>;
    fn write_frame(&self, phys: u64, src: &[u8]) -> Result<()>;
    fn sync_for_device(&self, phys: u64, len: usize);
    fn sync_for_cpu(&self, phys: u64, len: usize);
    fn fence(&self, order: Ordering) {
        core::sync::atomic::fence(order);
    }
}

pub fn check_dma_addr(phys: u64) -> Result<()> {
    if phys >= DMA_CEILING {
        return Err(ERR_DMA_CEILING);
    }
    Ok(())
}

pub fn check_dma_range(phys: u64, len: usize) -> Result<()> {
    check_dma_addr(phys)?;
    let end = phys.checked_add(len as u64).ok_or(ERR_DMA_CEILING)?;
    if end > DMA_CEILING {
        return Err(ERR_DMA_CEILING);
    }
    Ok(())
}

fn desc_offset(base: usize, index: usize) -> Result<usize> {
    if index >= DMA_DESC_COUNT {
        return Err(ERR_DESC_INDEX);
    }
    Ok(base + index * DMA_DESC_SIZE)
}

pub fn rdma_desc_offset(index: usize) -> Result<usize> {
    desc_offset(RDMA_DESC_BASE, index)
}

pub fn tdma_desc_offset(index: usize) -> Result<usize> {
    desc_offset(TDMA_DESC_BASE, index)
}

pub fn rdma_ring_reg(ring: usize, reg: usize) -> Result<usize> {
    ring_reg(RDMA_RING_REGS_BASE, ring, reg)
}

pub fn tdma_ring_reg(ring: usize, reg: usize) -> Result<usize> {
    ring_reg(TDMA_RING_REGS_BASE, ring, reg)
}

fn ring_reg(base: usize, ring: usize, reg: usize) -> Result<usize> {
    if ring >= DMA_RING_COUNT {
        return Err("genet: ring index out of range");
    }
    Ok(base + ring * DMA_RING_STRIDE + reg)
}

pub fn encode_tx_len_stat(len: usize, qtag_bits: u32) -> Result<u32> {
    if len == 0 || len > DMA_BUFLENGTH_MASK as usize {
        return Err(ERR_TX_FRAME_LEN);
    }
    if qtag_bits & !DMA_TX_QTAG != 0 {
        return Err(ERR_TX_QTAG);
    }
    let flags = DMA_SOP | DMA_EOP | DMA_TX_APPEND_CRC | qtag_bits;
    Ok(((len as u32) << DMA_BUFLENGTH_SHIFT) | flags)
}

pub fn build_tx_desc(phys: u64, len: usize) -> Result<[u32; 3]> {
    check_dma_range(phys, len)?;
    let len_stat = encode_tx_len_stat(len, DMA_TX_QTAG)?;
    Ok([len_stat, phys as u32, (phys >> 32) as u32])
}

pub fn build_rx_desc(phys: u64, len: usize) -> Result<[u32; 3]> {
    if len == 0 || len > DMA_BUFLENGTH_MASK as usize {
        return Err(ERR_RX_BUF_LEN);
    }
    check_dma_range(phys, len)?;
    Ok([0, phys as u32, (phys >> 32) as u32])
}

pub fn decode_rx_len_stat(len_stat: u32, align_2b: bool) -> Result<usize> {
    let flags = len_stat & 0xFFFF;
    let raw_len = ((len_stat >> DMA_BUFLENGTH_SHIFT) & DMA_BUFLENGTH_MASK) as usize;
    if flags & DMA_RX_ERROR_MASK != 0 {
        return Err(ERR_RX_FRAME);
    }
    if flags & (DMA_SOP | DMA_EOP) != (DMA_SOP | DMA_EOP) {
        return Err(ERR_RX_FRAME);
    }
    let pad = if align_2b { RX_ALIGN_PAD } else { 0 };
    raw_len.checked_sub(pad).filter(|&n| n > 0).ok_or(ERR_RX_FRAME)
}

pub fn mac_words(mac: [u8; 6]) -> (u32, u32) {
    let mac0 = (u32::from(mac[0]) << 24)
        | (u32::from(mac[1]) << 16)
        | (u32::from(mac[2]) << 8)
        | u32::from(mac[3]);
    let mac1 = (u32::from(mac[4]) << 8) | u32::from(mac[5]);
    (mac0, mac1)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Mbps10,
    Mbps100,
    Mbps1000,
}

impl Speed {
    pub const fn bits(self) -> u32 {
        match self {
            Speed::Mbps10 => UMAC_SPEED_10,
            Speed::Mbps100 => UMAC_SPEED_100,
            Speed::Mbps1000 => UMAC_SPEED_1000,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct GenetConfig {
    pub ring_len: usize,
    pub rx_buf_len: usize,
    pub poll_limit: usize,
}

impl GenetConfig {
    pub const fn new() -> Self {
        Self {
            ring_len: DMA_DESC_COUNT,
            rx_buf_len: RX_BUF_LEN,
            poll_limit: POLL_LIMIT,
        }
    }
}

impl Default for GenetConfig {
    fn default() -> Self {
        Self::new()
    }
}

pub struct Genet<'a, R: GenetRegs, D: GenetDma> {
    regs: &'a R,
    dma: &'a D,
    cfg: GenetConfig,
    rx_align_2b: bool,
    tx_ring_len: usize,
    tx_prod: u16,
    tx_cons: u16,
    tx_write: usize,
    tx_tail: usize,
    tx_pending: usize,
    tx_bufs: Vec<Option<u64>>,
    rx_ring_len: usize,
    rx_cons: u16,
    rx_tail: usize,
    rx_bufs: Vec<Option<u64>>,
}

impl<'a, R: GenetRegs, D: GenetDma> Genet<'a, R, D> {
    pub fn new(regs: &'a R, dma: &'a D) -> Self {
        Self::with_config(regs, dma, GenetConfig::new())
    }

    pub fn with_config(regs: &'a R, dma: &'a D, cfg: GenetConfig) -> Self {
        Self {
            regs,
            dma,
            cfg,
            rx_align_2b: false,
            tx_ring_len: 0,
            tx_prod: 0,
            tx_cons: 0,
            tx_write: 0,
            tx_tail: 0,
            tx_pending: 0,
            tx_bufs: vec![None; DMA_DESC_COUNT],
            rx_ring_len: 0,
            rx_cons: 0,
            rx_tail: 0,
            rx_bufs: vec![None; DMA_DESC_COUNT],
        }
    }

    pub fn revision(&self) -> u32 {
        self.regs.read32(SYS_REV_CTRL)
    }

    pub fn reset(&mut self) {
        self.regs.write32(SYS_RBUF_FLUSH_CTRL, 0);
        self.regs.write32(UMAC_CMD, 0);
        self.regs.write32(UMAC_CMD, UMAC_SW_RESET | UMAC_LCL_LOOP_EN);
        self.regs.write32(UMAC_CMD, 0);
        self.regs.write32(SYS_RBUF_FLUSH_CTRL, SYS_RBUF_FLUSH);
        self.regs.write32(SYS_TBUF_FLUSH_CTRL, SYS_TBUF_FLUSH);
        self.regs.write32(SYS_RBUF_FLUSH_CTRL, 0);
        self.regs.write32(SYS_TBUF_FLUSH_CTRL, 0);
    }

    pub fn configure_rbuf(&mut self, align_2b: bool) {
        let mut ctrl = self.regs.read32(RBUF_CTRL);
        if align_2b {
            ctrl |= RBUF_ALIGN_2B;
        } else {
            ctrl &= !RBUF_ALIGN_2B;
        }
        self.regs.write32(RBUF_CTRL, ctrl);
        self.regs.write32(RBUF_TBUF_SIZE_CTRL, 1);
        self.rx_align_2b = align_2b;
    }

    pub fn set_mac_address(&self, mac: [u8; 6]) {
        let (mac0, mac1) = mac_words(mac);
        self.regs.write32(UMAC_MAC0, mac0);
        self.regs.write32(UMAC_MAC1, mac1);
    }

    pub fn set_max_frame_len(&self, len: usize) -> Result<()> {
        if len == 0 || len > MAX_FRAME_LEN_LIMIT {
            return Err(ERR_MAX_FRAME);
        }
        self.regs.write32(UMAC_MAX_FRAME_LEN, len as u32);
        Ok(())
    }

    pub fn init_umac(&mut self, mac: [u8; 6]) -> Result<()> {
        self.reset();
        let mib_reset = UMAC_MIB_RESET_RX | UMAC_MIB_RESET_RUNT | UMAC_MIB_RESET_TX;
        self.regs.write32(UMAC_MIB_CTRL, mib_reset);
        self.regs.write32(UMAC_MIB_CTRL, 0);
        self.set_max_frame_len(MAX_FRAME_LEN)?;
        self.configure_rbuf(true);
        self.set_mac_address(mac);
        Ok(())
    }

    pub fn configure_speed_duplex(&self, speed: Speed, full_duplex: bool) {
        let mut val = self.regs.read32(UMAC_CMD);
        val &= !(UMAC_SPEED_MASK | UMAC_HD_ENA);
        val |= (speed.bits() << UMAC_SPEED_SHIFT) & UMAC_SPEED_MASK;
        if !full_duplex {
            val |= UMAC_HD_ENA;
        }
        self.regs.write32(UMAC_CMD, val);
    }

    pub fn set_mac_enable(&self, enable: bool) {
        let mut val = self.regs.read32(UMAC_CMD);
        if enable {
            val |= UMAC_TX_EN | UMAC_RX_EN;
        } else {
            val &= !(UMAC_TX_EN | UMAC_RX_EN);
        }
        self.regs.write32(UMAC_CMD, val);
    }

    pub fn set_promiscuous(&self, enable: bool) {
        let mut val = self.regs.read32(UMAC_CMD);
        if enable {
            val |= UMAC_PROMISC;
        } else {
            val &= !UMAC_PROMISC;
        }
        self.regs.write32(UMAC_CMD, val);
    }

    pub fn configure_rgmii(&self, rgmii_id: bool) {
        self.regs.write32(SYS_PORT_CTRL, SYS_PORT_CTRL_EXT_GPHY);
        let mut val = self.regs.read32(EXT_RGMII_OOB_CTRL);
        val &= !(RGMII_LINK | OOB_DISABLE | ID_MODE_DIS);
        val |= RGMII_MODE_EN;
        if !rgmii_id {
            val |= ID_MODE_DIS;
        }
        self.regs.write32(EXT_RGMII_OOB_CTRL, val);
    }

    pub fn set_rgmii_link(&self, up: bool) {
        let mut val = self.regs.read32(EXT_RGMII_OOB_CTRL);
        val &= !(RGMII_LINK | OOB_DISABLE);
        if up {
            val |= RGMII_LINK;
        }
        self.regs.write32(EXT_RGMII_OOB_CTRL, val);
    }

    fn mdio_wait(&self) -> Result<()> {
        for _ in 0..self.cfg.poll_limit {
            if self.regs.read32(UMAC_MDIO_CMD) & MDIO_START_BUSY == 0 {
                return Ok(());
            }
        }
        Err(ERR_MDIO_TIMEOUT)
    }

    fn mdio_check(phy: u8, reg: u8) -> Result<()> {
        if phy > 0x1F || reg > 0x1F {
            return Err(ERR_MDIO_RANGE);
        }
        Ok(())
    }

    pub fn mdio_read(&self, phy: u8, reg: u8) -> Result<u16> {
        Self::mdio_check(phy, reg)?;
        self.mdio_wait()?;
        let cmd = MDIO_READ
            | (u32::from(phy) << MDIO_PMD_SHIFT)
            | (u32::from(reg) << MDIO_REG_SHIFT)
            | MDIO_START_BUSY;
        self.regs.write32(UMAC_MDIO_CMD, cmd);
        self.mdio_wait()?;
        let val = self.regs.read32(UMAC_MDIO_CMD);
        if val & MDIO_READ_FAIL != 0 {
            return Err(ERR_MDIO_READ_FAIL);
        }
        Ok((val & MDIO_DATA_MASK) as u16)
    }

    pub fn mdio_write(&self, phy: u8, reg: u8, val: u16) -> Result<()> {
        Self::mdio_check(phy, reg)?;
        self.mdio_wait()?;
        let cmd = MDIO_WRITE
            | (u32::from(phy) << MDIO_PMD_SHIFT)
            | (u32::from(reg) << MDIO_REG_SHIFT)
            | u32::from(val)
            | MDIO_START_BUSY;
        self.regs.write32(UMAC_MDIO_CMD, cmd);
        self.mdio_wait()
    }

    fn validate_ring_cfg(&self) -> Result<()> {
        if self.cfg.ring_len == 0 || self.cfg.ring_len > DMA_DESC_COUNT {
            return Err(ERR_RING_LEN);
        }
        if self.cfg.rx_buf_len == 0 || self.cfg.rx_buf_len > DMA_BUFLENGTH_MASK as usize {
            return Err(ERR_RX_BUF_LEN);
        }
        Ok(())
    }

    fn ring_buf_size(&self, ring_len: usize) -> u32 {
        ((ring_len as u32) << DMA_RING_SIZE_SHIFT)
            | ((self.cfg.rx_buf_len as u32) & DMA_RING_BUFFER_SIZE_MASK)
    }

    pub fn init_tx_ring(&mut self) -> Result<()> {
        self.validate_ring_cfg()?;
        let ring_len = self.cfg.ring_len;
        for slot in &mut self.tx_bufs {
            *slot = None;
        }
        self.tx_ring_len = ring_len;
        self.tx_prod = 0;
        self.tx_cons = 0;
        self.tx_write = 0;
        self.tx_tail = 0;
        self.tx_pending = 0;

        let base = TDMA_DEFAULT_RING_BASE;
        self.regs.write32(base + DMA_RING_WRITE_PTR, 0);
        self.regs.write32(base + DMA_RING_PROD_INDEX, 0);
        self.regs.write32(base + DMA_RING_CONS_INDEX, 0);
        self.regs.write32(base + DMA_RING_BUF_SIZE, self.ring_buf_size(ring_len));
        self.regs.write32(base + DMA_RING_START_ADDR, 0);
        self.regs.write32(base + DMA_RING_END_ADDR, (ring_len as u32) * DMA_DESC_WORDS as u32 - 1);
        self.regs.write32(base + DMA_RING_MBUF_DONE_THRESH, MBUF_DONE_THRESHOLD);
        self.regs.write32(base + DMA_RING_XON_XOFF_THRESH, 0);
        self.regs.write32(base + DMA_RING_READ_PTR, 0);
        self.regs.write32(TDMA_SCB_BURST_SIZE, DMA_MAX_BURST_LENGTH);
        self.regs.write32(TDMA_RING_CFG, DMA_RING_CFG_RING16);
        self.regs.write32(TDMA_CTRL, DMA_CTRL_ENABLE_RING16);
        Ok(())
    }

    pub fn init_rx_ring_buffers(&mut self, buffers: &[u64]) -> Result<()> {
        self.validate_ring_cfg()?;
        if buffers.len() != self.cfg.ring_len {
            return Err(ERR_RING_LEN);
        }
        for &phys in buffers {
            check_dma_range(phys, self.cfg.rx_buf_len)?;
        }
        for &phys in buffers {
            self.dma.register_buffer(phys, self.cfg.rx_buf_len)?;
        }
        self.setup_rx_ring(buffers)
    }

    pub fn init_rx_ring(&mut self) -> Result<()> {
        self.validate_ring_cfg()?;
        let ring_len = self.cfg.ring_len;
        let mut bufs: Vec<u64> = Vec::with_capacity(ring_len);
        for _ in 0..ring_len {
            let phys = match self.dma.alloc_frame(self.cfg.rx_buf_len) {
                Ok(phys) => phys,
                Err(e) => {
                    for p in bufs {
                        self.dma.free_frame(p);
                    }
                    return Err(e);
                }
            };
            if let Err(e) = check_dma_range(phys, self.cfg.rx_buf_len) {
                for p in bufs {
                    self.dma.free_frame(p);
                }
                return Err(e);
            }
            bufs.push(phys);
        }
        self.setup_rx_ring(&bufs)
    }

    fn setup_rx_ring(&mut self, buffers: &[u64]) -> Result<()> {
        let ring_len = buffers.len();
        for slot in &mut self.rx_bufs {
            *slot = None;
        }
        self.rx_ring_len = ring_len;
        self.rx_cons = 0;
        self.rx_tail = 0;

        for (idx, &phys) in buffers.iter().enumerate() {
            let desc = build_rx_desc(phys, self.cfg.rx_buf_len)?;
            self.dma.sync_for_device(phys, self.cfg.rx_buf_len);
            self.write_rx_desc(idx, desc)?;
            self.rx_bufs[idx] = Some(phys);
        }
        self.dma.fence(Ordering::Release);

        let base = RDMA_DEFAULT_RING_BASE;
        self.regs.write32(base + DMA_RING_WRITE_PTR, 0);
        self.regs.write32(base + DMA_RING_PROD_INDEX, 0);
        self.regs.write32(base + DMA_RING_CONS_INDEX, 0);
        self.regs.write32(base + DMA_RING_BUF_SIZE, self.ring_buf_size(ring_len));
        self.regs.write32(base + DMA_RING_START_ADDR, 0);
        self.regs.write32(base + DMA_RING_END_ADDR, (ring_len as u32) * DMA_DESC_WORDS as u32 - 1);
        self.regs.write32(base + DMA_RING_MBUF_DONE_THRESH, MBUF_DONE_THRESHOLD);
        self.regs.write32(base + DMA_RING_XON_XOFF_THRESH, DMA_FC_THRESH_VALUE);
        self.regs.write32(base + DMA_RING_READ_PTR, 0);
        self.regs.write32(RDMA_SCB_BURST_SIZE, DMA_MAX_BURST_LENGTH);
        self.regs.write32(RDMA_RING_CFG, DMA_RING_CFG_RING16);
        self.regs.write32(RDMA_CTRL, DMA_CTRL_ENABLE_RING16);
        Ok(())
    }

    fn write_rx_desc(&self, idx: usize, desc: [u32; 3]) -> Result<()> {
        let off = rdma_desc_offset(idx)?;
        self.regs.write32(off + DMA_DESC_ADDRESS_LO, desc[1]);
        self.regs.write32(off + DMA_DESC_ADDRESS_HI, desc[2]);
        self.regs.write32(off + DMA_DESC_LENGTH_STATUS, desc[0]);
        Ok(())
    }

    pub fn tx_submit(&mut self, data: &[u8]) -> Result<()> {
        if self.tx_ring_len == 0 {
            return Err(ERR_TX_UNINIT);
        }
        if data.is_empty() || data.len() > MAX_FRAME_LEN {
            return Err(ERR_TX_FRAME_LEN);
        }
        if self.tx_pending >= self.tx_ring_len {
            return Err(ERR_TX_RING_FULL);
        }
        let phys = self.dma.alloc_frame(data.len())?;
        check_dma_range(phys, data.len())?;
        if let Err(e) = self.dma.write_frame(phys, data) {
            self.dma.free_frame(phys);
            return Err(e);
        }
        self.dma.sync_for_device(phys, data.len());

        let idx = self.tx_write;
        let off = tdma_desc_offset(idx)?;
        let len_stat = encode_tx_len_stat(data.len(), DMA_TX_QTAG)?;
        self.regs.write32(off + DMA_DESC_ADDRESS_LO, phys as u32);
        self.regs.write32(off + DMA_DESC_ADDRESS_HI, (phys >> 32) as u32);
        self.regs.write32(off + DMA_DESC_LENGTH_STATUS, len_stat);
        self.dma.fence(Ordering::Release);

        self.tx_bufs[idx] = Some(phys);
        self.tx_write = (idx + 1) % self.tx_ring_len;
        self.tx_prod = self.tx_prod.wrapping_add(1);
        self.tx_pending += 1;
        self.regs.write32(TDMA_DEFAULT_RING_BASE + DMA_RING_PROD_INDEX, u32::from(self.tx_prod));
        Ok(())
    }

    pub fn tx_retire(&mut self) -> Result<usize> {
        if self.tx_ring_len == 0 {
            return Err(ERR_TX_UNINIT);
        }
        let cons = self.regs.read32(TDMA_DEFAULT_RING_BASE + DMA_RING_CONS_INDEX) & DMA_C_INDEX_MASK;
        let done = cons.wrapping_sub(u32::from(self.tx_cons)) & DMA_C_INDEX_MASK;
        let retire = (done as usize).min(self.tx_pending);
        self.dma.fence(Ordering::Acquire);
        for _ in 0..retire {
            let idx = self.tx_tail;
            if let Some(phys) = self.tx_bufs[idx].take() {
                self.dma.free_frame(phys);
            }
            self.tx_tail = (idx + 1) % self.tx_ring_len;
        }
        self.tx_pending -= retire;
        if done as usize > retire {
            self.tx_cons = cons as u16;
        } else {
            self.tx_cons = self.tx_cons.wrapping_add(retire as u16);
        }
        Ok(retire)
    }

    pub fn rx_harvest(&mut self, out: &mut [u8]) -> Result<Option<usize>> {
        if self.rx_ring_len == 0 {
            return Err(ERR_RX_UNINIT);
        }
        let base = RDMA_DEFAULT_RING_BASE;
        let prod = self.regs.read32(base + DMA_RING_PROD_INDEX) & DMA_P_INDEX_MASK;
        let pending = prod.wrapping_sub(u32::from(self.rx_cons)) & DMA_P_INDEX_MASK;
        if pending == 0 {
            return Ok(None);
        }
        let idx = self.rx_tail;
        let old_phys = self.rx_bufs[idx].ok_or(ERR_RX_EMPTY)?;
        let off = rdma_desc_offset(idx)?;
        let len_stat = self.regs.read32(off + DMA_DESC_LENGTH_STATUS);
        let raw_len = ((len_stat >> DMA_BUFLENGTH_SHIFT) & DMA_BUFLENGTH_MASK) as usize;
        self.dma.sync_for_cpu(old_phys, raw_len.min(self.cfg.rx_buf_len));

        let outcome = if raw_len > self.cfg.rx_buf_len {
            Err(ERR_RX_FRAME)
        } else {
            match decode_rx_len_stat(len_stat, self.rx_align_2b) {
                Ok(len) if len <= out.len() => {
                    let pad = if self.rx_align_2b { RX_ALIGN_PAD } else { 0 };
                    match self.dma.read_frame(old_phys, pad, &mut out[..len]) {
                        Ok(()) => Ok(len),
                        Err(e) => Err(e),
                    }
                }
                Ok(_) => Err(ERR_RX_BUF_SMALL),
                Err(e) => Err(e),
            }
        };

        let new_phys = self.dma.alloc_frame(self.cfg.rx_buf_len)?;
        check_dma_range(new_phys, self.cfg.rx_buf_len)?;
        self.dma.sync_for_device(new_phys, self.cfg.rx_buf_len);
        let desc = build_rx_desc(new_phys, self.cfg.rx_buf_len)?;
        self.write_rx_desc(idx, desc)?;
        self.dma.fence(Ordering::Release);
        self.rx_bufs[idx] = Some(new_phys);
        self.dma.free_frame(old_phys);
        self.rx_tail = (idx + 1) % self.rx_ring_len;
        self.rx_cons = self.rx_cons.wrapping_add(1);
        self.regs.write32(base + DMA_RING_CONS_INDEX, u32::from(self.rx_cons));
        outcome.map(Some)
    }

    pub fn irq_status(&self) -> u32 {
        self.regs.read32(INTRL2_0_STAT)
    }

    pub fn irq_ack(&self) -> u32 {
        let status = self.regs.read32(INTRL2_0_STAT);
        self.regs.write32(INTRL2_0_CLEAR, status);
        status
    }

    pub fn irq_enable(&self, mask: u32) {
        self.regs.write32(INTRL2_0_MASK_CLEAR, mask);
    }

    pub fn irq_disable(&self, mask: u32) {
        self.regs.write32(INTRL2_0_MASK_SET, mask);
    }
}
