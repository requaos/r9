//! SpacemiT K1 Ethernet MAC driver core (register map, descriptor rings, MDIO, APMU RGMII).

use core::sync::atomic::Ordering;

use crate::Result;

pub const DESC_SIZE: usize = 16;
pub const POLL_LIMIT: usize = 100_000;
pub const DEFAULT_FRAME_SIZE: u16 = 1518;
pub const MAX_FRAME_SIZE_LIMIT: u16 = 0x3FFF;

pub const DMA_CONFIGURATION: usize = 0x0000;
pub const DMA_CONTROL: usize = 0x0004;
pub const DMA_STATUS_IRQ: usize = 0x0008;
pub const DMA_INTERRUPT_ENABLE: usize = 0x000C;
pub const DMA_TX_POLL_DEMAND: usize = 0x0014;
pub const DMA_RX_POLL_DEMAND: usize = 0x0018;
pub const DMA_TX_BASE: usize = 0x001C;
pub const DMA_RX_BASE: usize = 0x0020;
pub const DMA_RX_IRQ_MITIGATION: usize = 0x002C;

pub const DMA_CONFIG_SWR: u32 = 1 << 0;
pub const DMA_CONFIG_BURST_MASK: u32 = 0x7F << 1;
pub const DMA_CONFIG_TX_RX_ARBITRATION: u32 = 1 << 15;
pub const DMA_CONFIG_WAIT_FOR_DONE: u32 = 1 << 16;
pub const DMA_CONFIG_STRICT_BURST: u32 = 1 << 17;

pub const DMA_CONTROL_START_TX: u32 = 1 << 0;
pub const DMA_CONTROL_START_RX: u32 = 1 << 1;

pub const DMA_STATUS_TX_DONE: u32 = 1 << 0;
pub const DMA_STATUS_RX_DONE: u32 = 1 << 4;
pub const DMA_STATUS_RX_MISSED: u32 = 1 << 7;
pub const DMA_STATUS_MAC_IRQ: u32 = 1 << 8;

pub const MAC_GLOBAL_CONTROL: usize = 0x0100;
pub const MAC_TX_CONTROL: usize = 0x0104;
pub const MAC_RX_CONTROL: usize = 0x0108;
pub const MAC_MAX_FRAME_SIZE: usize = 0x010C;
pub const MAC_TX_JABBER: usize = 0x0110;
pub const MAC_RX_JABBER: usize = 0x0114;
pub const MAC_ADDR_CTRL: usize = 0x0118;
pub const MAC_MDIO_CLK_DIV: usize = 0x011C;
pub const MAC_ADDR1_HI: usize = 0x0120;
pub const MAC_ADDR1_MED: usize = 0x0124;
pub const MAC_ADDR1_LO: usize = 0x0128;
pub const MAC_MDIO_CONTROL: usize = 0x01A0;
pub const MAC_MDIO_DATA: usize = 0x01A4;
pub const MAC_TX_FIFO_AF: usize = 0x01C0;
pub const MAC_TX_START_THRESH: usize = 0x01C4;
pub const MAC_RX_START_THRESH: usize = 0x01C8;
pub const MAC_STATUS_IRQ: usize = 0x01E0;
pub const MAC_INT_EN: usize = 0x01E4;

pub const MAC_GLOBAL_SPEED_MASK: u32 = 0x3;
pub const MAC_GLOBAL_SPEED_10M: u32 = 0;
pub const MAC_GLOBAL_SPEED_100M: u32 = 1;
pub const MAC_GLOBAL_SPEED_1000M: u32 = 2;
pub const MAC_GLOBAL_FULL_DUPLEX: u32 = 1 << 2;

pub const MAC_TX_EN: u32 = 1 << 0;
pub const MAC_TX_AUTO_RETRY: u32 = 1 << 3;

pub const MAC_RX_EN: u32 = 1 << 0;
pub const MAC_RX_STRIP_FCS: u32 = 1 << 2;
pub const MAC_RX_STORE_FORWARD: u32 = 1 << 3;

pub const MAC_ADDR_CTRL_ADDR1_EN: u32 = 1 << 0;
pub const MAC_ADDR_CTRL_PROMISC: u32 = 1 << 8;

pub const MAC_MDIO_CTRL_PHY_MASK: u32 = 0x1F;
pub const MAC_MDIO_CTRL_REG_SHIFT: u32 = 5;
pub const MAC_MDIO_CTRL_RW_READ: u32 = 1 << 10;
pub const MAC_MDIO_CTRL_START: u32 = 1 << 15;
pub const MAC_MDIO_DATA_MASK: u32 = 0xFFFF;

pub const APMU_EMAC_CTRL_REG: usize = 0x0;
pub const APMU_EMAC_DLINE_REG: usize = 0x4;
pub const APMU_EMAC0_BASE: usize = 0x3E4;
pub const APMU_EMAC1_BASE: usize = 0x3EC;

pub const APMU_PHY_INTF_RGMII: u32 = 1 << 2;
pub const APMU_FUNC_CLK_SEL: u32 = 1 << 4;
pub const APMU_RGMII_TX_CLK_SEL: u32 = 1 << 8;
pub const APMU_AXI_SINGLE_ID: u32 = 1 << 13;
pub const APMU_EMAC_CTRL_RGMII_MASK: u32 =
    APMU_PHY_INTF_RGMII | APMU_FUNC_CLK_SEL | APMU_RGMII_TX_CLK_SEL;

pub const DLINE_RX_EN: u32 = 1 << 0;
pub const DLINE_RX_STEP_SHIFT: u32 = 4;
pub const DLINE_RX_STEP_MASK: u32 = 0x3 << DLINE_RX_STEP_SHIFT;
pub const DLINE_RX_CODE_SHIFT: u32 = 8;
pub const DLINE_RX_CODE_MASK: u32 = 0xFF << DLINE_RX_CODE_SHIFT;
pub const DLINE_TX_EN: u32 = 1 << 16;
pub const DLINE_TX_STEP_SHIFT: u32 = 20;
pub const DLINE_TX_STEP_MASK: u32 = 0x3 << DLINE_TX_STEP_SHIFT;
pub const DLINE_TX_CODE_SHIFT: u32 = 24;
pub const DLINE_TX_CODE_MASK: u32 = 0xFF << DLINE_TX_CODE_SHIFT;
pub const DLINE_CONFIG_MASK: u32 = DLINE_RX_EN
    | DLINE_RX_STEP_MASK
    | DLINE_RX_CODE_MASK
    | DLINE_TX_EN
    | DLINE_TX_STEP_MASK
    | DLINE_TX_CODE_MASK;

pub const ORANGE_PI_RV2_ETH1_TX_DELAY_PS: u32 = 250;

pub const RX_DESC0_LEN_MASK: u32 = 0x3FFF;
pub const RX_DESC0_CRC_ERR: u32 = 1 << 20;
pub const RX_DESC0_LAST: u32 = 1 << 29;
pub const RX_DESC0_FIRST: u32 = 1 << 30;
pub const RX_DESC0_OWN: u32 = 1 << 31;

pub const RX_DESC1_BUF1_SZ_MASK: u32 = 0xFFF;
pub const RX_DESC1_END_RING: u32 = 1 << 26;

pub const TX_DESC0_OWN: u32 = 1 << 31;

pub const TX_DESC1_BUF1_SZ_MASK: u32 = 0xFFF;
pub const TX_DESC1_END_RING: u32 = 1 << 26;
pub const TX_DESC1_FIRST: u32 = 1 << 29;
pub const TX_DESC1_LAST: u32 = 1 << 30;
pub const TX_DESC1_IOC: u32 = 1 << 31;

pub const ERR_DMA_RANGE: &str = "k1_emac: DMA address exceeds 32 bits";
pub const ERR_MDIO_TIMEOUT: &str = "k1_emac: MDIO timed out";
pub const ERR_RESET_TIMEOUT: &str = "k1_emac: DMA reset timed out";
pub const ERR_TX_RING_FULL: &str = "k1_emac: TX ring full";
pub const ERR_TX_RING_UNINIT: &str = "k1_emac: TX ring not initialized";
pub const ERR_RX_RING_UNINIT: &str = "k1_emac: RX ring not initialized";

pub trait EmacRegs {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

pub trait EmacDma {
    fn read_desc(&self, dma: u32) -> Result<[u32; 4]>;
    fn write_desc(&self, dma: u32, desc: [u32; 4]) -> Result<()>;
    fn read_buf(&self, dma: u32, out: &mut [u8]) -> Result<()>;
    fn write_buf(&self, dma: u32, data: &[u8]) -> Result<()>;
    fn sync_for_device(&self, dma: u32, len: usize);
    fn sync_for_cpu(&self, dma: u32, len: usize);
    fn fence(&self, order: Ordering) {
        core::sync::atomic::fence(order);
    }
}

pub fn dma32(addr: u64) -> Result<u32> {
    u32::try_from(addr).map_err(|_| ERR_DMA_RANGE)
}

pub fn check_dma_range(addr: u64, len: usize) -> Result<u32> {
    let base = dma32(addr)?;
    let end = addr.checked_add(len as u64).ok_or("k1_emac: DMA range overflow")?;
    if end > u64::from(u32::MAX) + 1 {
        return Err(ERR_DMA_RANGE);
    }
    Ok(base)
}

pub fn check_ring_range(base: u64, count: usize) -> Result<u32> {
    if count == 0 {
        return Err("k1_emac: empty descriptor ring");
    }
    let base32 = dma32(base)?;
    let bytes = (count as u64)
        .checked_mul(DESC_SIZE as u64)
        .ok_or("k1_emac: descriptor ring size overflow")?;
    let end = base.checked_add(bytes).ok_or("k1_emac: descriptor ring address overflow")?;
    if end > u64::from(u32::MAX) + 1 {
        return Err(ERR_DMA_RANGE);
    }
    Ok(base32)
}

pub fn desc_addr(ring_base: u32, index: usize) -> Result<u32> {
    let off =
        (index as u64).checked_mul(DESC_SIZE as u64).ok_or("k1_emac: descriptor index overflow")?;
    let addr =
        u64::from(ring_base).checked_add(off).ok_or("k1_emac: descriptor address overflow")?;
    dma32(addr)
}

pub fn read_desc_checked<D: EmacDma>(dma: &D, addr: u64) -> Result<[u32; 4]> {
    let addr = dma32(addr)?;
    dma.read_desc(addr)
}

pub fn write_desc_checked<D: EmacDma>(dma: &D, addr: u64, desc: [u32; 4]) -> Result<()> {
    let addr = dma32(addr)?;
    dma.write_desc(addr, desc)
}

pub fn tx_desc_write<D: EmacDma>(dma: &D, addr: u64, desc: [u32; 4]) -> Result<()> {
    write_desc_checked(dma, addr, desc)
}

pub fn rx_desc_write<D: EmacDma>(dma: &D, addr: u64, desc: [u32; 4]) -> Result<()> {
    write_desc_checked(dma, addr, desc)
}

pub fn write_tx_base<R: EmacRegs>(regs: &R, base: u64) -> Result<()> {
    regs.write32(DMA_TX_BASE, dma32(base)?);
    Ok(())
}

pub fn write_rx_base<R: EmacRegs>(regs: &R, base: u64) -> Result<()> {
    regs.write32(DMA_RX_BASE, dma32(base)?);
    Ok(())
}

pub fn build_rx_desc(buf: u64, buf_size: u16, end_ring: bool) -> Result<[u32; 4]> {
    if buf_size == 0 || u32::from(buf_size) > RX_DESC1_BUF1_SZ_MASK {
        return Err("k1_emac: invalid RX buffer size");
    }
    let buf = check_dma_range(buf, usize::from(buf_size))?;
    let mut desc1 = u32::from(buf_size);
    if end_ring {
        desc1 |= RX_DESC1_END_RING;
    }
    Ok([RX_DESC0_OWN, desc1, buf, 0])
}

pub fn build_tx_desc(buf: u64, len: u16, end_ring: bool) -> Result<[u32; 4]> {
    if len == 0 || u32::from(len) > TX_DESC1_BUF1_SZ_MASK {
        return Err("k1_emac: invalid TX buffer size");
    }
    let buf = check_dma_range(buf, usize::from(len))?;
    let mut desc1 = u32::from(len) | TX_DESC1_FIRST | TX_DESC1_LAST | TX_DESC1_IOC;
    if end_ring {
        desc1 |= TX_DESC1_END_RING;
    }
    Ok([TX_DESC0_OWN, desc1, buf, 0])
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Speed {
    Speed10,
    Speed100,
    Speed1000,
}

impl Speed {
    pub fn bits(self) -> u32 {
        match self {
            Speed::Speed10 => MAC_GLOBAL_SPEED_10M,
            Speed::Speed100 => MAC_GLOBAL_SPEED_100M,
            Speed::Speed1000 => MAC_GLOBAL_SPEED_1000M,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RxOutcome {
    NoFrame,
    Frame(usize),
    Dropped(&'static str),
}

pub struct K1Emac<'a, R: EmacRegs, D: EmacDma> {
    regs: &'a R,
    dma: &'a D,
    poll_limit: usize,
    tx_base: u32,
    tx_count: usize,
    tx_head: usize,
    tx_tail: usize,
    rx_base: u32,
    rx_count: usize,
    rx_buf_size: u16,
    rx_tail: usize,
}

impl<'a, R: EmacRegs, D: EmacDma> K1Emac<'a, R, D> {
    pub fn new(regs: &'a R, dma: &'a D) -> Self {
        Self {
            regs,
            dma,
            poll_limit: POLL_LIMIT,
            tx_base: 0,
            tx_count: 0,
            tx_head: 0,
            tx_tail: 0,
            rx_base: 0,
            rx_count: 0,
            rx_buf_size: 0,
            rx_tail: 0,
        }
    }

    pub fn with_poll_limit(mut self, limit: usize) -> Self {
        self.poll_limit = limit;
        self
    }

    pub fn reset(&self) -> Result<()> {
        self.regs.write32(DMA_CONFIGURATION, DMA_CONFIG_SWR);
        for _ in 0..self.poll_limit {
            if self.regs.read32(DMA_CONFIGURATION) & DMA_CONFIG_SWR == 0 {
                return Ok(());
            }
        }
        Err(ERR_RESET_TIMEOUT)
    }

    pub fn init_tx_ring(&mut self, base: u64, count: usize) -> Result<()> {
        let base32 = check_ring_range(base, count)?;
        for i in 0..count {
            let addr = desc_addr(base32, i)?;
            write_desc_checked(self.dma, u64::from(addr), [0; 4])?;
        }
        write_tx_base(self.regs, base)?;
        self.tx_base = base32;
        self.tx_count = count;
        self.tx_head = 0;
        self.tx_tail = 0;
        Ok(())
    }

    pub fn init_rx_ring(
        &mut self,
        base: u64,
        count: usize,
        buf_size: u16,
        buffers: &[u64],
    ) -> Result<()> {
        let base32 = check_ring_range(base, count)?;
        if buffers.len() != count {
            return Err("k1_emac: RX buffer count mismatch");
        }
        for (i, &buf) in buffers.iter().enumerate() {
            build_rx_desc(buf, buf_size, i + 1 == count)?;
        }
        for (i, &buf) in buffers.iter().enumerate() {
            let desc = build_rx_desc(buf, buf_size, i + 1 == count)?;
            let addr = desc_addr(base32, i)?;
            rx_desc_write(self.dma, u64::from(addr), desc)?;
        }
        write_rx_base(self.regs, base)?;
        self.rx_base = base32;
        self.rx_count = count;
        self.rx_buf_size = buf_size;
        self.rx_tail = 0;
        Ok(())
    }

    pub fn set_mac_addr(&self, mac: [u8; 6]) {
        let hi = u32::from(mac[1]) << 8 | u32::from(mac[0]);
        let med = u32::from(mac[3]) << 8 | u32::from(mac[2]);
        let lo = u32::from(mac[5]) << 8 | u32::from(mac[4]);
        self.regs.write32(MAC_ADDR1_HI, hi);
        self.regs.write32(MAC_ADDR1_MED, med);
        self.regs.write32(MAC_ADDR1_LO, lo);
        let ctrl = self.regs.read32(MAC_ADDR_CTRL);
        self.regs.write32(MAC_ADDR_CTRL, ctrl | MAC_ADDR_CTRL_ADDR1_EN);
    }

    pub fn configure_frame(&self, max_frame: u16) -> Result<()> {
        if max_frame == 0 || max_frame > MAX_FRAME_SIZE_LIMIT {
            return Err("k1_emac: invalid max frame size");
        }
        let val = u32::from(max_frame);
        self.regs.write32(MAC_MAX_FRAME_SIZE, val);
        self.regs.write32(MAC_TX_JABBER, val);
        self.regs.write32(MAC_RX_JABBER, val);
        Ok(())
    }

    pub fn set_speed_duplex(&self, speed: Speed, full_duplex: bool) {
        let mut ctrl = self.regs.read32(MAC_GLOBAL_CONTROL);
        ctrl &= !(MAC_GLOBAL_SPEED_MASK | MAC_GLOBAL_FULL_DUPLEX);
        ctrl |= speed.bits();
        if full_duplex {
            ctrl |= MAC_GLOBAL_FULL_DUPLEX;
        }
        self.regs.write32(MAC_GLOBAL_CONTROL, ctrl);
    }

    pub fn configure_link(&self, speed: Speed, full_duplex: bool) {
        self.set_speed_duplex(speed, full_duplex);
        let tx = self.regs.read32(MAC_TX_CONTROL);
        self.regs.write32(MAC_TX_CONTROL, tx | MAC_TX_EN | MAC_TX_AUTO_RETRY);
        let rx = self.regs.read32(MAC_RX_CONTROL);
        self.regs.write32(MAC_RX_CONTROL, rx | MAC_RX_EN | MAC_RX_STRIP_FCS | MAC_RX_STORE_FORWARD);
    }

    fn mdio_poll(&self) -> Result<()> {
        for _ in 0..self.poll_limit {
            if self.regs.read32(MAC_MDIO_CONTROL) & MAC_MDIO_CTRL_START == 0 {
                return Ok(());
            }
        }
        Err(ERR_MDIO_TIMEOUT)
    }

    fn mdio_cmd(phy_addr: u8, reg: u8) -> Result<u32> {
        if u32::from(phy_addr) > MAC_MDIO_CTRL_PHY_MASK {
            return Err("k1_emac: MDIO PHY address out of range");
        }
        if reg > 0x1F {
            return Err("k1_emac: MDIO register out of range");
        }
        Ok(u32::from(phy_addr) | (u32::from(reg) << MAC_MDIO_CTRL_REG_SHIFT))
    }

    pub fn mdio_read(&self, phy_addr: u8, reg: u8) -> Result<u16> {
        let cmd = Self::mdio_cmd(phy_addr, reg)? | MAC_MDIO_CTRL_RW_READ | MAC_MDIO_CTRL_START;
        self.regs.write32(MAC_MDIO_DATA, 0);
        self.regs.write32(MAC_MDIO_CONTROL, cmd);
        self.mdio_poll()?;
        Ok((self.regs.read32(MAC_MDIO_DATA) & MAC_MDIO_DATA_MASK) as u16)
    }

    pub fn mdio_write(&self, phy_addr: u8, reg: u8, val: u16) -> Result<()> {
        let cmd = Self::mdio_cmd(phy_addr, reg)? | MAC_MDIO_CTRL_START;
        self.regs.write32(MAC_MDIO_DATA, u32::from(val));
        self.regs.write32(MAC_MDIO_CONTROL, cmd);
        self.mdio_poll()
    }

    pub fn post_tx(&mut self, buf_dma: u64, data: &[u8]) -> Result<()> {
        if self.tx_count == 0 {
            return Err(ERR_TX_RING_UNINIT);
        }
        let len = u16::try_from(data.len()).map_err(|_| "k1_emac: invalid TX buffer size")?;
        let next = (self.tx_head + 1) % self.tx_count;
        if next == self.tx_tail {
            return Err(ERR_TX_RING_FULL);
        }
        let desc = build_tx_desc(buf_dma, len, self.tx_head + 1 == self.tx_count)?;
        let buf = dma32(buf_dma)?;
        let addr = desc_addr(self.tx_base, self.tx_head)?;
        self.dma.write_buf(buf, data)?;
        self.dma.sync_for_device(buf, data.len());
        tx_desc_write(self.dma, u64::from(addr), desc)?;
        self.dma.fence(Ordering::Release);
        self.regs.write32(DMA_TX_POLL_DEMAND, 1);
        self.tx_head = next;
        Ok(())
    }

    pub fn retire_tx(&mut self) -> Result<usize> {
        if self.tx_count == 0 {
            return Err(ERR_TX_RING_UNINIT);
        }
        let mut retired = 0;
        while self.tx_tail != self.tx_head {
            let addr = desc_addr(self.tx_base, self.tx_tail)?;
            self.dma.fence(Ordering::Acquire);
            let desc = read_desc_checked(self.dma, u64::from(addr))?;
            if desc[0] & TX_DESC0_OWN != 0 {
                break;
            }
            write_desc_checked(self.dma, u64::from(addr), [0; 4])?;
            self.tx_tail = (self.tx_tail + 1) % self.tx_count;
            retired += 1;
        }
        Ok(retired)
    }

    pub fn harvest_rx(&mut self, out: &mut [u8]) -> Result<RxOutcome> {
        if self.rx_count == 0 {
            return Err(ERR_RX_RING_UNINIT);
        }
        if out.len() < usize::from(self.rx_buf_size) {
            return Err("k1_emac: RX output buffer too small");
        }
        let addr = desc_addr(self.rx_base, self.rx_tail)?;
        self.dma.fence(Ordering::Acquire);
        let desc = read_desc_checked(self.dma, u64::from(addr))?;
        if desc[0] & RX_DESC0_OWN != 0 {
            return Ok(RxOutcome::NoFrame);
        }
        let buf = desc[2];
        let len = (desc[0] & RX_DESC0_LEN_MASK) as usize;
        self.dma.sync_for_cpu(buf, usize::from(self.rx_buf_size));
        let outcome = if desc[0] & RX_DESC0_FIRST == 0 {
            RxOutcome::Dropped("k1_emac: RX missing FIRST")
        } else if desc[0] & RX_DESC0_LAST == 0 {
            RxOutcome::Dropped("k1_emac: RX missing LAST")
        } else if desc[0] & RX_DESC0_CRC_ERR != 0 {
            RxOutcome::Dropped("k1_emac: RX CRC error")
        } else if len == 0 || len > usize::from(self.rx_buf_size) {
            RxOutcome::Dropped("k1_emac: RX bad length")
        } else {
            self.dma.read_buf(buf, &mut out[..len])?;
            RxOutcome::Frame(len)
        };
        let refill =
            build_rx_desc(u64::from(buf), self.rx_buf_size, self.rx_tail + 1 == self.rx_count)?;
        rx_desc_write(self.dma, u64::from(addr), refill)?;
        self.dma.sync_for_device(addr, DESC_SIZE);
        self.dma.fence(Ordering::Release);
        self.rx_tail = (self.rx_tail + 1) % self.rx_count;
        self.regs.write32(DMA_RX_POLL_DEMAND, 1);
        Ok(outcome)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EthPort {
    Eth0,
    Eth1,
}

impl EthPort {
    pub fn apmu_base(self) -> usize {
        match self {
            EthPort::Eth0 => APMU_EMAC0_BASE,
            EthPort::Eth1 => APMU_EMAC1_BASE,
        }
    }

    pub fn apmu_ctrl_offset(self) -> usize {
        self.apmu_base() + APMU_EMAC_CTRL_REG
    }

    pub fn apmu_dline_offset(self) -> usize {
        self.apmu_base() + APMU_EMAC_DLINE_REG
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DlineStep {
    Ps15_6,
    Ps24_4,
    Ps29_7,
    Ps35_1,
}

impl DlineStep {
    pub fn code(self) -> u32 {
        match self {
            DlineStep::Ps15_6 => 0,
            DlineStep::Ps24_4 => 1,
            DlineStep::Ps29_7 => 2,
            DlineStep::Ps35_1 => 3,
        }
    }

    pub fn tenths_ps(self) -> u32 {
        match self {
            DlineStep::Ps15_6 => 156,
            DlineStep::Ps24_4 => 244,
            DlineStep::Ps29_7 => 297,
            DlineStep::Ps35_1 => 351,
        }
    }
}

pub fn delay_ps_to_code(ps: u32, step: DlineStep) -> Result<u8> {
    let denom = u64::from(step.tenths_ps());
    let units = (u64::from(ps) * 10 + denom / 2) / denom;
    if units > u64::from(u8::MAX) {
        return Err("k1_emac: RGMII delay exceeds delayline range");
    }
    Ok(units as u8)
}

pub fn encode_dline(rx_ps: u32, tx_ps: u32, rx_step: DlineStep, tx_step: DlineStep) -> Result<u32> {
    let rx_code = u32::from(delay_ps_to_code(rx_ps, rx_step)?);
    let tx_code = u32::from(delay_ps_to_code(tx_ps, tx_step)?);
    Ok(DLINE_RX_EN
        | (rx_step.code() << DLINE_RX_STEP_SHIFT)
        | (rx_code << DLINE_RX_CODE_SHIFT)
        | DLINE_TX_EN
        | (tx_step.code() << DLINE_TX_STEP_SHIFT)
        | (tx_code << DLINE_TX_CODE_SHIFT))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgmiiDelay {
    pub rx_ps: u32,
    pub tx_ps: u32,
}

impl RgmiiDelay {
    pub const fn none() -> Self {
        Self { rx_ps: 0, tx_ps: 0 }
    }

    pub const fn orange_pi_rv2_eth1() -> Self {
        Self { rx_ps: 0, tx_ps: ORANGE_PI_RV2_ETH1_TX_DELAY_PS }
    }

    pub fn encode(&self) -> Result<u32> {
        encode_dline(self.rx_ps, self.tx_ps, DlineStep::Ps15_6, DlineStep::Ps15_6)
    }
}

pub fn program_apmu_rgmii<R: EmacRegs>(apmu: &R, port: EthPort, delay: RgmiiDelay) -> Result<()> {
    let dline = delay.encode()?;
    let ctrl_off = port.apmu_ctrl_offset();
    let ctrl = apmu.read32(ctrl_off);
    let ctrl = (ctrl & !APMU_EMAC_CTRL_RGMII_MASK) | APMU_PHY_INTF_RGMII | APMU_AXI_SINGLE_ID;
    apmu.write32(ctrl_off, ctrl);
    let dline_off = port.apmu_dline_offset();
    let cur = apmu.read32(dline_off);
    apmu.write32(dline_off, (cur & !DLINE_CONFIG_MASK) | dline);
    Ok(())
}
