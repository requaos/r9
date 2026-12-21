//! Motorcomm YT6801 PCIe Gigabit Ethernet wrapper over the DWMAC4 core.
//!
//! The YT6801 exposes reset, eFuse and interrupt-control registers in BAR0
//! and places its DWMAC4 MAC at `BAR0 + 0x2000`. Its integrated YT8531S PHY
//! is reachable through the MAC's MDIO registers at address 0.

use alloc::vec::Vec;

use crate::Result;
use crate::dwmac4::{
    self, DMA_CHAN_STATUS_RI, DMA_CHAN_STATUS_TI, DMA_SYS_BUS_MODE, Dwmac, DwmacConfig, DwmacDma,
    DwmacRegs, Speed as MacSpeed, TxDone,
};
use crate::phy_yt8531::{self as ytphy, LinkSpeed, LinkState, MdioBus, YT8531_ID};

pub const YT6801_VENDOR_ID: u16 = 0x1F0A;
pub const YT6801_DEVICE_ID: u16 = 0x6801;
pub const YT6801_PCI_ID: u32 = 0x6801_1F0A;

pub const YT6801_BAR0: u8 = 0;
pub const EPHY_CTRL: usize = 0x1004;
pub const EPHY_MDIO_PHY_RESET: u32 = 1 << 0;
pub const OOB_WOL_CTRL: usize = 0x1010;
pub const OOB_WOL_CTRL_DIS: u32 = 1 << 0;
pub const MGMT_INT_CTRL0: usize = 0x1100;
pub const INT_MODERATION: usize = 0x1108;
pub const INT_MODERATION_RX_MASK: u32 = 0x0FFF;
pub const INT_MODERATION_TX_SHIFT: u32 = 16;
pub const INT_MODERATION_TX_MASK: u32 = 0x0FFF << INT_MODERATION_TX_SHIFT;
pub const INT_MODERATION_DEFAULT: u32 = 200;
pub const EFUSE_OP_CTRL_0: usize = 0x1500;
pub const EFUSE_OP_MODE_MASK: u32 = 0x3;
pub const EFUSE_OP_ROW_READ: u32 = 0x1;
pub const EFUSE_OP_START: u32 = 1 << 2;
pub const EFUSE_OP_ADDR_SHIFT: u32 = 8;
pub const EFUSE_OP_ADDR_MASK: u32 = 0xFF << EFUSE_OP_ADDR_SHIFT;
pub const EFUSE_OP_CTRL_1: usize = 0x1504;
pub const EFUSE_OP_DONE: u32 = 1 << 1;
pub const EFUSE_OP_RD_DATA_SHIFT: u32 = 24;
pub const EFUSE_OP_RD_DATA_MASK: u32 = 0xFF << EFUSE_OP_RD_DATA_SHIFT;
pub const SYS_RESET: usize = 0x152C;
pub const SYS_RESET_RESET: u32 = 1 << 31;
pub const GMAC_OFFSET: usize = 0x2000;

pub const EFUSE_PATCH_REGION_OFFSET: u8 = 18;
pub const EFUSE_PATCH_MAX_NUM: usize = 39;
pub const EFUSE_PATCH_LEN: usize = 6;
pub const EFUSE_ADDR_MACA0LR: u16 = 0x1520;
pub const EFUSE_ADDR_MACA0HR: u16 = 0x1524;
pub const EFUSE_LOAD_DELAY_US: u32 = 5000;

pub const YT6801_PHY_ADDR: u8 = 0;
pub const YT6801_PHY_ID: u32 = YT8531_ID;
pub const YT6801_PHY_ID_MASK: u32 = 0xFFFF_FFF0;

pub const YT6801_AXI_WR_OSR_LMT: u32 = 1;
pub const YT6801_AXI_RD_OSR_LMT: u32 = 1;
pub const DMA_AXI_BLEN4: u32 = 1 << 1;
pub const DMA_AXI_BLEN8: u32 = 1 << 2;
pub const DMA_AXI_BLEN16: u32 = 1 << 3;
pub const DMA_AXI_BLEN32: u32 = 1 << 4;
pub const DMA_AXI_BLEN_MASK: u32 = 0xFE;
pub const DMA_AXI_WR_OSR_LMT_SHIFT: u32 = 24;
pub const DMA_AXI_RD_OSR_LMT_SHIFT: u32 = 16;
pub const DMA_AXI_WR_OSR_LMT_MASK: u32 = 0xF << DMA_AXI_WR_OSR_LMT_SHIFT;
pub const DMA_AXI_RD_OSR_LMT_MASK: u32 = 0xF << DMA_AXI_RD_OSR_LMT_SHIFT;
pub const DMA_SYS_BUS_MB: u32 = 1 << 14;
pub const DMA_SYS_BUS_EAME: u32 = 1 << 11;

pub const ORANGE_PI_5_PRO_PCIE2X1L2_APB_BASE: usize = 0xFE19_0000;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_APB_SIZE: usize = 0x1_0000;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_DBI_BASE: u64 = 0xA_4100_0000;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_DBI_SIZE: usize = 0x40_0000;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_CFG_BASE: usize = 0xF400_0000;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_CFG_SIZE: usize = 0x10_0000;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_PHY_BASE: usize = 0xFEE0_0000;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_PHY_SIZE: usize = 0x100;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_BUS_START: u8 = 0x40;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_BUS_END: u8 = 0x4F;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_MEM32_BASE: u64 = 0xF420_0000;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_MEM64_BASE: u64 = 0xA_0000_0000;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_SYS: u32 = 253;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_PMC: u32 = 252;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_MSG: u32 = 251;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_LEGACY: u32 = 250;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_IRQ_ERR: u32 = 249;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_MSI_MAP_BASE: u32 = 0x4000;
pub const ORANGE_PI_5_PRO_PCIE2X1L2_MSI_MAP_SIZE: u32 = 0x1000;
pub const ORANGE_PI_5_PRO_ETH_POWER_GPIO_BANK: u8 = 3;
pub const ORANGE_PI_5_PRO_ETH_POWER_GPIO_PIN: u8 = 15;
pub const ORANGE_PI_5_PRO_ETH_POWER_DELAY_US: u32 = 50_000;
pub const ORANGE_PI_5_PRO_ETH_PERST_GPIO_BANK: u8 = 3;
pub const ORANGE_PI_5_PRO_ETH_PERST_GPIO_PIN: u8 = 25;

pub const ERR_EFUSE_NOT_FOUND: &str = "yt6801: eFuse MAC not found";
pub const ERR_EFUSE_TIMEOUT: &str = "yt6801: eFuse read timeout";
pub const ERR_EFUSE_INDEX: &str = "yt6801: eFuse patch index out of range";

const DWMAC_TX_RING_FULL: &str = "dwmac4: tx ring full";

pub fn pci_id_matches(vendor: u16, device: u16) -> bool {
    vendor == YT6801_VENDOR_ID && device == YT6801_DEVICE_ID
}

pub fn pci_id_matches_packed(id: u32) -> bool {
    id == YT6801_PCI_ID
}

pub trait Yt6801Bar {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
    fn delay_us(&self, us: u32);
}

impl<T: Yt6801Bar + ?Sized> Yt6801Bar for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }

    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val);
    }

    fn delay_us(&self, us: u32) {
        (**self).delay_us(us);
    }
}

pub struct GmacRegs<R> {
    bar: R,
}

impl<R: Yt6801Bar> GmacRegs<R> {
    pub const fn new(bar: R) -> Self {
        Self { bar }
    }
}

impl<R: Yt6801Bar> DwmacRegs for GmacRegs<R> {
    fn read32(&self, off: usize) -> u32 {
        self.bar.read32(GMAC_OFFSET + off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.bar.write32(GMAC_OFFSET + off, val);
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EfusePatch {
    pub addr: u16,
    pub data: u32,
}

impl EfusePatch {
    pub fn from_bytes(bytes: [u8; EFUSE_PATCH_LEN]) -> Self {
        let addr = u16::from_le_bytes([bytes[0], bytes[1]]);
        let data = u32::from_le_bytes([bytes[2], bytes[3], bytes[4], bytes[5]]);
        Self { addr, data }
    }

    pub fn to_bytes(self) -> [u8; EFUSE_PATCH_LEN] {
        let addr = self.addr.to_le_bytes();
        let data = self.data.to_le_bytes();
        [addr[0], addr[1], data[0], data[1], data[2], data[3]]
    }
}

pub fn mac_from_efuse_words(maca0lr: u32, maca0hr: u32) -> [u8; 6] {
    [
        ((maca0hr >> 8) & 0xFF) as u8,
        (maca0hr & 0xFF) as u8,
        ((maca0lr >> 24) & 0xFF) as u8,
        ((maca0lr >> 16) & 0xFF) as u8,
        ((maca0lr >> 8) & 0xFF) as u8,
        (maca0lr & 0xFF) as u8,
    ]
}

pub fn mac_to_efuse_words(mac: [u8; 6]) -> (u32, u32) {
    let maca0hr = (u32::from(mac[0]) << 8) | u32::from(mac[1]);
    let maca0lr = (u32::from(mac[2]) << 24)
        | (u32::from(mac[3]) << 16)
        | (u32::from(mac[4]) << 8)
        | u32::from(mac[5]);
    (maca0lr, maca0hr)
}

pub struct Yt6801<'a, R: Yt6801Bar, D: DwmacDma> {
    bar: &'a R,
    dwmac: Dwmac<GmacRegs<&'a R>, D>,
    poll_limit: usize,
    mac: [u8; 6],
}

impl<'a, R: Yt6801Bar, D: DwmacDma> Yt6801<'a, R, D> {
    pub fn new(bar: &'a R, dma: D, cfg: DwmacConfig) -> Self {
        let poll_limit = cfg.poll_limit;
        Self { bar, dwmac: Dwmac::new(GmacRegs::new(bar), dma, cfg), poll_limit, mac: [0; 6] }
    }

    pub fn bar(&self) -> &'a R {
        self.bar
    }

    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    pub fn reset(&self) {
        let reg = self.bar.read32(SYS_RESET);
        self.bar.write32(SYS_RESET, reg & !SYS_RESET_RESET);
        self.bar.write32(SYS_RESET, reg | SYS_RESET_RESET);
        self.deassert_mdio_phy_reset();
    }

    pub fn deassert_mdio_phy_reset(&self) {
        let reg = self.bar.read32(EPHY_CTRL);
        self.bar.write32(EPHY_CTRL, reg | EPHY_MDIO_PHY_RESET);
    }

    pub fn init_chip(&self) {
        self.bar.write32(MGMT_INT_CTRL0, 0);
        let moderation = (INT_MODERATION_DEFAULT << INT_MODERATION_TX_SHIFT)
            | (INT_MODERATION_DEFAULT & INT_MODERATION_RX_MASK);
        self.bar.write32(INT_MODERATION, moderation);
        self.bar.write32(OOB_WOL_CTRL, OOB_WOL_CTRL_DIS);
    }

    pub fn configure_axi(&self) {
        let cur = self.bar.read32(GMAC_OFFSET + DMA_SYS_BUS_MODE);
        let mut val =
            cur & !(DMA_AXI_BLEN_MASK | DMA_AXI_WR_OSR_LMT_MASK | DMA_AXI_RD_OSR_LMT_MASK);
        val |= DMA_AXI_BLEN4 | DMA_AXI_BLEN8 | DMA_AXI_BLEN16 | DMA_AXI_BLEN32;
        val |= (YT6801_AXI_WR_OSR_LMT << DMA_AXI_WR_OSR_LMT_SHIFT)
            | (YT6801_AXI_RD_OSR_LMT << DMA_AXI_RD_OSR_LMT_SHIFT);
        val |= DMA_SYS_BUS_MB | DMA_SYS_BUS_EAME;
        self.bar.write32(GMAC_OFFSET + DMA_SYS_BUS_MODE, val);
    }

    pub fn reset_dma(&mut self) -> Result<()> {
        self.dwmac.reset_dma()
    }

    pub fn configure_mtl(&mut self) {
        self.dwmac.configure_mtl();
    }

    pub fn configure_rings(&mut self) -> Result<()> {
        self.dwmac.configure_rings()
    }

    pub fn start_rx(&mut self) {
        self.dwmac.start_rx();
    }

    pub fn start_tx(&mut self) {
        self.dwmac.start_tx();
    }

    pub fn start(&mut self) {
        self.start_rx();
        self.start_tx();
    }

    pub fn set_mac_address(&mut self, mac: [u8; 6]) {
        self.mac = mac;
        self.dwmac.set_mac_address(mac);
    }

    pub fn configure_mac(&mut self, mac: [u8; 6]) -> Result<()> {
        self.init_chip();
        self.reset_dma()?;
        self.configure_axi();
        self.configure_mtl();
        self.set_mac_address(mac);
        self.configure_rings()
    }

    pub fn bringup(&mut self, fallback_mac: Option<[u8; 6]>) -> Result<[u8; 6]> {
        let mac = self.probe_mac(fallback_mac)?;
        self.configure_mac(mac)?;
        Ok(mac)
    }

    pub fn read_efuse_byte(&self, offset: u8) -> Result<u8> {
        let cmd = EFUSE_OP_ROW_READ | (u32::from(offset) << EFUSE_OP_ADDR_SHIFT) | EFUSE_OP_START;
        self.bar.write32(EFUSE_OP_CTRL_0, cmd);
        for _ in 0..self.poll_limit {
            let reg = self.bar.read32(EFUSE_OP_CTRL_1);
            if reg & EFUSE_OP_DONE != 0 {
                return Ok(((reg & EFUSE_OP_RD_DATA_MASK) >> EFUSE_OP_RD_DATA_SHIFT) as u8);
            }
        }
        Err(ERR_EFUSE_TIMEOUT)
    }

    pub fn read_efuse_patch(&self, index: u8) -> Result<EfusePatch> {
        if usize::from(index) >= EFUSE_PATCH_MAX_NUM {
            return Err(ERR_EFUSE_INDEX);
        }
        let base =
            u16::from(EFUSE_PATCH_REGION_OFFSET) + (u16::from(index) * EFUSE_PATCH_LEN as u16);
        let mut bytes = [0u8; EFUSE_PATCH_LEN];
        for (i, slot) in bytes.iter_mut().enumerate() {
            *slot = self.read_efuse_byte((base + i as u16) as u8)?;
        }
        Ok(EfusePatch::from_bytes(bytes))
    }

    pub fn efuse_get_patch_value(&self, addr: u16) -> Result<Option<u32>> {
        for index in 0..EFUSE_PATCH_MAX_NUM {
            let patch = self.read_efuse_patch(index as u8)?;
            if patch.addr == 0 {
                return Ok(None);
            }
            if patch.addr == addr {
                return Ok(Some(patch.data));
            }
        }
        Ok(None)
    }

    pub fn mac_from_efuse(&self) -> Result<[u8; 6]> {
        let maca0lr = self.efuse_get_patch_value(EFUSE_ADDR_MACA0LR)?.ok_or(ERR_EFUSE_NOT_FOUND)?;
        let maca0hr = self.efuse_get_patch_value(EFUSE_ADDR_MACA0HR)?.ok_or(ERR_EFUSE_NOT_FOUND)?;
        Ok(mac_from_efuse_words(maca0lr, maca0hr))
    }

    pub fn probe_mac(&self, fallback: Option<[u8; 6]>) -> Result<[u8; 6]> {
        self.reset();
        self.bar.delay_us(EFUSE_LOAD_DELAY_US);
        match self.mac_from_efuse() {
            Ok(mac) => Ok(mac),
            Err(e) if e == ERR_EFUSE_NOT_FOUND => fallback.ok_or(ERR_EFUSE_NOT_FOUND),
            Err(e) => Err(e),
        }
    }

    pub fn mdio_read(&mut self, phy: u8, reg: u8) -> Result<u16> {
        self.dwmac.mdio_read(phy, reg)
    }

    pub fn mdio_write(&mut self, phy: u8, reg: u8, val: u16) -> Result<()> {
        self.dwmac.mdio_write(phy, reg, val)
    }

    pub fn phy_id(&mut self) -> Result<u32> {
        ytphy::probe_phy(self, YT6801_PHY_ADDR)
    }

    pub fn soft_reset_phy(&mut self) -> Result<()> {
        ytphy::soft_reset_phy(self, YT6801_PHY_ADDR)
    }

    pub fn restart_autoneg(&mut self) -> Result<()> {
        ytphy::restart_autoneg_phy(self, YT6801_PHY_ADDR)
    }

    pub fn phy_link_state(&mut self) -> Result<LinkState> {
        ytphy::read_link_state(self, YT6801_PHY_ADDR)
    }

    pub fn program_link(&mut self, state: &LinkState) {
        let speed = match state.speed {
            LinkSpeed::Speed10 => MacSpeed::Mbps10,
            LinkSpeed::Speed100 => MacSpeed::Mbps100,
            LinkSpeed::Speed1000 | LinkSpeed::Unknown => MacSpeed::Mbps1000,
        };
        self.dwmac.set_link(speed, state.full_duplex);
    }

    pub fn update_link(&mut self) -> Result<LinkState> {
        let state = self.phy_link_state()?;
        if state.up {
            self.program_link(&state);
        }
        Ok(state)
    }

    pub fn wait_link(&mut self, max_polls: u32) -> Result<LinkState> {
        let state = ytphy::wait_autoneg_phy(self, YT6801_PHY_ADDR, max_polls)?;
        if state.up {
            self.program_link(&state);
        }
        Ok(state)
    }

    pub fn tx_post(&mut self, data: &[u8]) -> Result<()> {
        self.dwmac.tx_post(data)
    }

    pub fn tx_retire(&mut self) -> Result<Option<TxDone>> {
        self.dwmac.tx_retire()
    }

    pub fn rx_refill(&mut self) -> Result<usize> {
        self.dwmac.rx_refill()
    }

    pub fn rx_harvest(&mut self, dst: &mut [u8]) -> Result<Option<usize>> {
        self.dwmac.rx_harvest(dst)
    }

    pub fn irq_status(&self) -> u32 {
        self.dwmac.irq_status()
    }

    pub fn irq_ack(&mut self) -> u32 {
        self.dwmac.irq_ack()
    }
}

impl<R: Yt6801Bar, D: DwmacDma> MdioBus for Yt6801<'_, R, D> {
    fn read(&mut self, phy_addr: u8, reg: u8) -> Result<u16> {
        self.dwmac.mdio_read(phy_addr, reg)
    }

    fn write(&mut self, phy_addr: u8, reg: u8, val: u16) -> Result<()> {
        self.dwmac.mdio_write(phy_addr, reg, val)
    }

    fn delay_us(&mut self, us: u32) {
        self.bar.delay_us(us);
    }
}

pub struct Yt6801Devether<'a, R: Yt6801Bar, D: DwmacDma> {
    driver: Yt6801<'a, R, D>,
    rx_intr: u32,
    tx_intr: u32,
}

impl<'a, R: Yt6801Bar, D: DwmacDma> Yt6801Devether<'a, R, D> {
    pub fn new(driver: Yt6801<'a, R, D>) -> Self {
        Self { driver, rx_intr: 0, tx_intr: 0 }
    }

    pub fn driver(&self) -> &Yt6801<'a, R, D> {
        &self.driver
    }

    pub fn driver_mut(&mut self) -> &mut Yt6801<'a, R, D> {
        &mut self.driver
    }

    pub fn into_driver(self) -> Yt6801<'a, R, D> {
        self.driver
    }

    pub fn mac(&self) -> [u8; 6] {
        self.driver.mac()
    }

    pub fn tx_post(&mut self, frame: &[u8]) -> Result<bool> {
        let _ = self.driver.tx_retire()?;
        match self.driver.tx_post(frame) {
            Ok(()) => Ok(true),
            Err(e) if e == DWMAC_TX_RING_FULL => Ok(false),
            Err(e) => Err(e),
        }
    }

    pub fn rx_harvest(&mut self, out: &mut [u8]) -> Result<Option<usize>> {
        self.driver.rx_harvest(out)
    }

    pub fn ifstats(&self) -> [(u16, u16, u16, u32, u32); 2] {
        [(0, 0, 0, self.rx_intr, 0), (0, 0, 0, self.tx_intr, 0)]
    }

    pub fn service_irq(&mut self, frames: &mut Vec<Vec<u8>>) -> Result<bool> {
        let status = self.driver.irq_ack();
        if status & DMA_CHAN_STATUS_RI != 0 {
            self.rx_intr = self.rx_intr.wrapping_add(1);
        }
        if status & DMA_CHAN_STATUS_TI != 0 {
            self.tx_intr = self.tx_intr.wrapping_add(1);
        }
        let mut buf = [0u8; dwmac4::RX_FRAME_LEN];
        while let Some(len) = self.driver.rx_harvest(&mut buf)? {
            frames.push(buf[..len].to_vec());
        }
        let mut tx_retired = false;
        while self.driver.tx_retire()?.is_some() {
            tx_retired = true;
        }
        Ok(tx_retired)
    }

    pub fn update_link(&mut self) -> Result<LinkState> {
        self.driver.update_link()
    }

    pub fn wait_link(&mut self, max_polls: u32) -> Result<LinkState> {
        self.driver.wait_link(max_polls)
    }
}
