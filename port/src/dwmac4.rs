//! Synopsys DWMAC 4.20a Ethernet MAC (RK3588S gmac1).
//!
//! The driver is split across two seams: [`DwmacRegs`] for MMIO and
//! [`DwmacDma`] for the 16-byte normal descriptor rings, frame buffer pool
//! and non-coherent cache maintenance. Host tests log both to check order.

use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{fence, Ordering};

use crate::Result;

pub const DESC_LEN: usize = 16;
pub const RX_FRAME_LEN: usize = 2048;
pub const MAX_FRAME_LEN: usize = 0x3fff;

pub const MAC_CONF: usize = 0x0000;
pub const MAC_MDIO_ADDR: usize = 0x0200;
pub const MAC_MDIO_DATA: usize = 0x0204;
pub const MAC_ADDR0_HI: usize = 0x0300;
pub const MAC_ADDR0_LO: usize = 0x0304;
pub const MTL_TXQ0_OP_MODE: usize = 0x0d00;
pub const MTL_RXQ0_OP_MODE: usize = 0x0d30;
pub const DMA_MODE: usize = 0x1000;
pub const DMA_SYS_BUS_MODE: usize = 0x1004;
pub const DMA_CH0_TX_CONTROL: usize = 0x1104;
pub const DMA_CH0_RX_CONTROL: usize = 0x1108;
pub const DMA_CH0_TX_BASE_ADDR_HI: usize = 0x1110;
pub const DMA_CH0_TX_BASE_ADDR: usize = 0x1114;
pub const DMA_CH0_RX_BASE_ADDR_HI: usize = 0x1118;
pub const DMA_CH0_RX_BASE_ADDR: usize = 0x111c;
pub const DMA_CH0_TX_TAIL_PTR: usize = 0x1120;
pub const DMA_CH0_RX_TAIL_PTR: usize = 0x1128;
pub const DMA_CH0_TX_RING_LEN: usize = 0x112c;
pub const DMA_CH0_RX_RING_LEN: usize = 0x1130;
pub const DMA_CH0_INTR_ENA: usize = 0x1134;
pub const DMA_CH0_STAT: usize = 0x1160;

pub const MAC_CONF_RE: u32 = 1 << 0;
pub const MAC_CONF_TE: u32 = 1 << 1;
pub const MAC_CONF_DM: u32 = 1 << 13;
pub const MAC_CONF_FES: u32 = 1 << 14;
pub const MAC_CONF_PS: u32 = 1 << 15;
pub const MAC_CONF_ACS: u32 = 1 << 20;

pub const TDES2_BUF1_SIZE_MASK: u32 = 0x3fff;
pub const TDES3_OWN: u32 = 1 << 31;
pub const TDES3_FD: u32 = 1 << 29;
pub const TDES3_LD: u32 = 1 << 28;
pub const TDES3_ERROR_SUMMARY: u32 = 1 << 15;
pub const TDES3_PACKET_SIZE_MASK: u32 = 0x7fff;

pub const RDES3_OWN: u32 = 1 << 31;
pub const RDES3_INT_ON_COMPLETION: u32 = 1 << 30;
pub const RDES3_BUF1_VALID: u32 = 1 << 24;
pub const RDES3_ERROR_SUMMARY: u32 = 1 << 15;
pub const RDES3_PACKET_SIZE_MASK: u32 = 0x7fff;

pub const DMA_CHAN_STATUS_TI: u32 = 1 << 0;
pub const DMA_CHAN_STATUS_RI: u32 = 1 << 6;

const DMA_MODE_SWR: u32 = 1 << 0;

const DMA_AXI_BLEN4: u32 = 1 << 1;
const DMA_AXI_BLEN8: u32 = 1 << 2;
const DMA_AXI_BLEN16: u32 = 1 << 3;
const DMA_AXI_BLEN_MASK: u32 = 0xfe;
const DMA_AXI_RD_OSR_SHIFT: u32 = 16;
const DMA_AXI_WR_OSR_SHIFT: u32 = 24;
const DMA_AXI_RD_OSR_MASK: u32 = 0xf << DMA_AXI_RD_OSR_SHIFT;
const DMA_AXI_WR_OSR_MASK: u32 = 0xf << DMA_AXI_WR_OSR_SHIFT;

const MTL_OP_TSF: u32 = 1 << 1;
const MTL_OP_RSF: u32 = 1 << 5;
const MTL_OP_TXQEN: u32 = 1 << 3;

const MAC_ADDR_AE: u32 = 1 << 31;

const MDIO_MB: u32 = 1 << 0;
const MDIO_MOC_WRITE: u32 = 1 << 2;
const MDIO_MOC_READ: u32 = 3 << 2;
const MDIO_PA_SHIFT: u32 = 21;
const MDIO_RDA_SHIFT: u32 = 16;
const MDIO_CR_SHIFT: u32 = 8;

const DMA_RBSZ_MASK: u32 = 0x7ffe;
const DMA_CONTROL_ST: u32 = 1 << 0;
const DMA_CONTROL_SR: u32 = 1 << 0;
const DMA_CHAN_INTR_DEFAULT: u32 =
    (1 << 0) | (1 << 6) | (1 << 7) | (1 << 8) | (1 << 12) | (1 << 14) | (1 << 15);

pub trait DwmacRegs {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

pub trait DwmacDma {
    fn read_desc(&self, phys: u64) -> [u32; 4];
    fn write_desc(&mut self, phys: u64, desc: [u32; 4]);
    fn alloc_frame(&mut self, len: usize) -> Option<u64>;
    fn free_frame(&mut self, phys: u64);
    fn read_frame(&self, phys: u64, dst: &mut [u8]) -> usize;
    fn write_frame(&mut self, phys: u64, src: &[u8]) -> usize;
    fn sync_for_device(&self, phys: u64, len: usize);
    fn sync_for_cpu(&self, phys: u64, len: usize);
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Speed {
    Mbps10,
    Mbps100,
    Mbps1000,
}

#[derive(Clone, Copy, Debug)]
pub struct DwmacConfig {
    pub tx_ring: u64,
    pub rx_ring: u64,
    pub ring_len: usize,
    pub poll_limit: usize,
    pub mdio_clk_csr: u8,
}

impl DwmacConfig {
    pub fn new(tx_ring: u64, rx_ring: u64, ring_len: usize) -> Self {
        Self {
            tx_ring,
            rx_ring,
            ring_len,
            poll_limit: 1000,
            mdio_clk_csr: 2,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TxDone {
    pub index: usize,
    pub error: bool,
}

pub struct Dwmac<R, D> {
    regs: R,
    dma: D,
    cfg: DwmacConfig,
    tx_head: usize,
    tx_tail: usize,
    tx_used: usize,
    rx_tail: usize,
    tx_bufs: Vec<Option<u64>>,
    rx_bufs: Vec<Option<u64>>,
}

impl<R: DwmacRegs, D: DwmacDma> Dwmac<R, D> {
    pub fn new(regs: R, dma: D, mut cfg: DwmacConfig) -> Self {
        if cfg.ring_len == 0 {
            cfg.ring_len = 1;
        }
        let ring_len = cfg.ring_len;
        Self {
            regs,
            dma,
            cfg,
            tx_head: 0,
            tx_tail: 0,
            tx_used: 0,
            rx_tail: 0,
            tx_bufs: vec![None; ring_len],
            rx_bufs: vec![None; ring_len],
        }
    }

    fn desc_phys(&self, ring: u64, index: usize) -> u64 {
        ring + (index as u64) * DESC_LEN as u64
    }

    pub fn reset_dma(&mut self) -> Result<()> {
        let val = self.regs.read32(DMA_MODE) | DMA_MODE_SWR;
        self.regs.write32(DMA_MODE, val);
        for _ in 0..self.cfg.poll_limit {
            if self.regs.read32(DMA_MODE) & DMA_MODE_SWR == 0 {
                return Ok(());
            }
        }
        Err("dwmac4: DMA reset timeout")
    }

    pub fn configure_axi(&mut self) {
        let cur = self.regs.read32(DMA_SYS_BUS_MODE);
        let val = (cur & !(DMA_AXI_BLEN_MASK | DMA_AXI_WR_OSR_MASK | DMA_AXI_RD_OSR_MASK))
            | DMA_AXI_BLEN4
            | DMA_AXI_BLEN8
            | DMA_AXI_BLEN16
            | (4 << DMA_AXI_WR_OSR_SHIFT)
            | (8 << DMA_AXI_RD_OSR_SHIFT);
        self.regs.write32(DMA_SYS_BUS_MODE, val);
    }

    pub fn configure_mtl(&mut self) {
        let tx = self.regs.read32(MTL_TXQ0_OP_MODE);
        self.regs.write32(MTL_TXQ0_OP_MODE, tx | MTL_OP_TSF | MTL_OP_TXQEN);
        let rx = self.regs.read32(MTL_RXQ0_OP_MODE);
        self.regs.write32(MTL_RXQ0_OP_MODE, rx | MTL_OP_RSF);
    }

    pub fn set_mac_address(&mut self, mac: [u8; 6]) {
        let hi = (mac[4] as u32) | ((mac[5] as u32) << 8) | MAC_ADDR_AE;
        let lo = (mac[0] as u32)
            | ((mac[1] as u32) << 8)
            | ((mac[2] as u32) << 16)
            | ((mac[3] as u32) << 24);
        self.regs.write32(MAC_ADDR0_HI, hi);
        self.regs.write32(MAC_ADDR0_LO, lo);
    }

    pub fn set_link(&mut self, speed: Speed, full_duplex: bool) {
        let mut val = self.regs.read32(MAC_CONF);
        val &= !(MAC_CONF_PS | MAC_CONF_FES | MAC_CONF_DM);
        match speed {
            Speed::Mbps10 => val |= MAC_CONF_PS,
            Speed::Mbps100 => val |= MAC_CONF_PS | MAC_CONF_FES,
            Speed::Mbps1000 => {}
        }
        if full_duplex {
            val |= MAC_CONF_DM;
        }
        val |= MAC_CONF_ACS | MAC_CONF_TE | MAC_CONF_RE;
        self.regs.write32(MAC_CONF, val);
    }

    fn mdio_wait(&self) -> Result<()> {
        for _ in 0..self.cfg.poll_limit {
            if self.regs.read32(MAC_MDIO_ADDR) & MDIO_MB == 0 {
                return Ok(());
            }
        }
        Err("dwmac4: MDIO timeout")
    }

    fn mdio_addr(&self, phy: u8, reg: u8, op: u32) -> u32 {
        (((phy as u32) & 0x1f) << MDIO_PA_SHIFT)
            | (((reg as u32) & 0x1f) << MDIO_RDA_SHIFT)
            | (((self.cfg.mdio_clk_csr as u32) & 0xf) << MDIO_CR_SHIFT)
            | op
            | MDIO_MB
    }

    pub fn mdio_read(&mut self, phy: u8, reg: u8) -> Result<u16> {
        self.mdio_wait()?;
        self.regs.write32(MAC_MDIO_DATA, 0);
        let addr = self.mdio_addr(phy, reg, MDIO_MOC_READ);
        self.regs.write32(MAC_MDIO_ADDR, addr);
        self.mdio_wait()?;
        Ok((self.regs.read32(MAC_MDIO_DATA) & 0xffff) as u16)
    }

    pub fn mdio_write(&mut self, phy: u8, reg: u8, val: u16) -> Result<()> {
        self.mdio_wait()?;
        self.regs.write32(MAC_MDIO_DATA, val as u32);
        let addr = self.mdio_addr(phy, reg, MDIO_MOC_WRITE);
        self.regs.write32(MAC_MDIO_ADDR, addr);
        self.mdio_wait()
    }

    pub fn configure_rings(&mut self) -> Result<()> {
        let len = self.cfg.ring_len;
        if len > 4096 {
            return Err("dwmac4: ring length");
        }
        self.regs.write32(DMA_CH0_TX_BASE_ADDR_HI, (self.cfg.tx_ring >> 32) as u32);
        self.regs.write32(DMA_CH0_TX_BASE_ADDR, self.cfg.tx_ring as u32);
        self.regs.write32(DMA_CH0_RX_BASE_ADDR_HI, (self.cfg.rx_ring >> 32) as u32);
        self.regs.write32(DMA_CH0_RX_BASE_ADDR, self.cfg.rx_ring as u32);
        self.regs.write32(DMA_CH0_TX_RING_LEN, (len - 1) as u32);
        self.regs.write32(DMA_CH0_RX_RING_LEN, (len - 1) as u32);
        let rx_ctrl = self.regs.read32(DMA_CH0_RX_CONTROL);
        let rx_ctrl = (rx_ctrl & !DMA_RBSZ_MASK)
            | (((RX_FRAME_LEN as u32) << 1) & DMA_RBSZ_MASK);
        self.regs.write32(DMA_CH0_RX_CONTROL, rx_ctrl);
        self.regs.write32(DMA_CH0_INTR_ENA, DMA_CHAN_INTR_DEFAULT);
        Ok(())
    }

    pub fn start_rx(&mut self) {
        let val = self.regs.read32(DMA_CH0_RX_CONTROL);
        self.regs.write32(DMA_CH0_RX_CONTROL, val | DMA_CONTROL_SR);
    }

    pub fn start_tx(&mut self) {
        let val = self.regs.read32(DMA_CH0_TX_CONTROL);
        self.regs.write32(DMA_CH0_TX_CONTROL, val | DMA_CONTROL_ST);
    }

    pub fn tx_post(&mut self, data: &[u8]) -> Result<()> {
        if data.is_empty() || data.len() > MAX_FRAME_LEN {
            return Err("dwmac4: tx frame length");
        }
        if self.tx_used >= self.cfg.ring_len {
            return Err("dwmac4: tx ring full");
        }
        let Some(phys) = self.dma.alloc_frame(data.len()) else {
            return Err("dwmac4: tx frame alloc");
        };
        if self.dma.write_frame(phys, data) != data.len() {
            self.dma.free_frame(phys);
            return Err("dwmac4: tx frame write");
        }
        self.dma.sync_for_device(phys, data.len());
        let idx = self.tx_head;
        let dphys = self.desc_phys(self.cfg.tx_ring, idx);
        let len = data.len() as u32;
        let desc = [
            phys as u32,
            (phys >> 32) as u32,
            len & TDES2_BUF1_SIZE_MASK,
            TDES3_OWN | TDES3_FD | TDES3_LD | (len & TDES3_PACKET_SIZE_MASK),
        ];
        self.dma.write_desc(dphys, desc);
        fence(Ordering::Release);
        self.dma.sync_for_device(dphys, DESC_LEN);
        self.tx_bufs[idx] = Some(phys);
        self.tx_head = (idx + 1) % self.cfg.ring_len;
        self.tx_used += 1;
        self.regs.write32(DMA_CH0_TX_TAIL_PTR, dphys as u32);
        Ok(())
    }

    pub fn tx_retire(&mut self) -> Result<Option<TxDone>> {
        if self.tx_used == 0 {
            return Ok(None);
        }
        let idx = self.tx_tail;
        let dphys = self.desc_phys(self.cfg.tx_ring, idx);
        self.dma.sync_for_cpu(dphys, DESC_LEN);
        let desc = self.dma.read_desc(dphys);
        if desc[3] & TDES3_OWN != 0 {
            return Ok(None);
        }
        fence(Ordering::Acquire);
        let error = desc[3] & TDES3_ERROR_SUMMARY != 0;
        if let Some(phys) = self.tx_bufs[idx].take() {
            self.dma.free_frame(phys);
        }
        self.tx_tail = (idx + 1) % self.cfg.ring_len;
        self.tx_used -= 1;
        Ok(Some(TxDone { index: idx, error }))
    }

    fn rx_fill_slot(&mut self, idx: usize, phys: u64) {
        let dphys = self.desc_phys(self.cfg.rx_ring, idx);
        let desc = [
            phys as u32,
            (phys >> 32) as u32,
            0,
            RDES3_OWN | RDES3_BUF1_VALID | RDES3_INT_ON_COMPLETION,
        ];
        self.dma.sync_for_device(phys, RX_FRAME_LEN);
        self.dma.write_desc(dphys, desc);
        fence(Ordering::Release);
        self.dma.sync_for_device(dphys, DESC_LEN);
        self.rx_bufs[idx] = Some(phys);
    }

    fn rx_doorbell(&self, idx: usize) {
        let dphys = self.desc_phys(self.cfg.rx_ring, idx);
        self.regs.write32(DMA_CH0_RX_TAIL_PTR, dphys as u32);
    }

    pub fn rx_refill(&mut self) -> Result<usize> {
        let mut last = None;
        let mut count = 0;
        for idx in 0..self.cfg.ring_len {
            if self.rx_bufs[idx].is_some() {
                continue;
            }
            let Some(phys) = self.dma.alloc_frame(RX_FRAME_LEN) else {
                if count == 0 {
                    return Err("dwmac4: rx frame alloc");
                }
                break;
            };
            self.rx_fill_slot(idx, phys);
            last = Some(idx);
            count += 1;
        }
        if let Some(idx) = last {
            self.rx_doorbell(idx);
        }
        Ok(count)
    }

    pub fn rx_harvest(&mut self, dst: &mut [u8]) -> Result<Option<usize>> {
        let idx = self.rx_tail;
        if self.rx_bufs[idx].is_none() {
            return Ok(None);
        }
        let dphys = self.desc_phys(self.cfg.rx_ring, idx);
        self.dma.sync_for_cpu(dphys, DESC_LEN);
        let desc = self.dma.read_desc(dphys);
        if desc[3] & RDES3_OWN != 0 {
            return Ok(None);
        }
        fence(Ordering::Acquire);
        let error = desc[3] & RDES3_ERROR_SUMMARY != 0;
        let len = (desc[3] & RDES3_PACKET_SIZE_MASK) as usize;
        if !error && len > dst.len() {
            return Err("dwmac4: rx buffer too small");
        }
        let Some(old_phys) = self.rx_bufs[idx].take() else {
            return Err("dwmac4: rx slot empty");
        };
        let mut ok = !error;
        if ok {
            self.dma.sync_for_cpu(old_phys, len);
            if self.dma.read_frame(old_phys, &mut dst[..len]) != len {
                ok = false;
            }
        }
        self.dma.free_frame(old_phys);
        self.rx_tail = (idx + 1) % self.cfg.ring_len;
        let Some(phys) = self.dma.alloc_frame(RX_FRAME_LEN) else {
            return Err("dwmac4: rx frame alloc");
        };
        self.rx_fill_slot(idx, phys);
        self.rx_doorbell(idx);
        if !ok {
            return Err("dwmac4: rx frame error");
        }
        Ok(Some(len))
    }

    pub fn irq_status(&self) -> u32 {
        self.regs.read32(DMA_CH0_STAT)
    }

    pub fn irq_ack(&mut self) -> u32 {
        let status = self.regs.read32(DMA_CH0_STAT);
        self.regs.write32(DMA_CH0_STAT, status);
        status
    }
}
