//! Clause 22 MDIO helpers and a Motorcomm YT8531C PHY driver.

use crate::Result;

pub const PHY_ADDR_YT8531: u8 = 0x01;
pub const YT8531_ID: u32 = 0x4F51_E91A;
pub const YT8531_ID_MASK: u32 = 0xFFFF_FFF0;

pub const BMCR: u8 = 0x00;
pub const BMSR: u8 = 0x01;
pub const PHYSID1: u8 = 0x02;
pub const PHYSID2: u8 = 0x03;
pub const ADVERTISE: u8 = 0x04;
pub const LPA: u8 = 0x05;
pub const CTRL1000: u8 = 0x09;
pub const STAT1000: u8 = 0x0A;
pub const PHY_STATUS: u8 = 0x11;

pub const BMCR_RESET: u16 = 0x8000;
pub const BMCR_ANENABLE: u16 = 0x1000;
pub const BMCR_ANRESTART: u16 = 0x0200;

pub const BMSR_LSTATUS: u16 = 0x0004;
pub const BMSR_ANEGCOMPLETE: u16 = 0x0020;

pub const CTRL1000_ADVERTISE_1000FULL: u16 = 0x0200;
pub const CTRL1000_ADVERTISE_1000HALF: u16 = 0x0100;

pub const STAT1000_LPACK: u16 = 0x0400;
pub const STAT1000_LPA_1000FULL: u16 = 0x0800;
pub const STAT1000_LPA_1000HALF: u16 = 0x1000;

/// PHY-specific status speed field (bits 15:14): 0=10, 1=100, 2=1000.
pub const PHY_STATUS_SPEED_SHIFT: u8 = 14;
pub const PHY_STATUS_SPEED_MASK: u16 = 0x3 << PHY_STATUS_SPEED_SHIFT;
pub const PHY_STATUS_FULL_DUPLEX: u16 = 1 << 13;

pub const EXT_ADDR_REG: u8 = 0x1E;
pub const EXT_DATA_REG: u8 = 0x1F;

pub const SLEEP_CONTROL1_REG: u16 = 0x27;
pub const SLEEP_CONTROL1_AUTO_SLEEP_BIT: u16 = 1 << 8;

pub const CHIP_CONFIG_REG: u16 = 0xA001;
pub const CHIP_CONFIG_RXC_DLY_2NS: u16 = 1 << 8;

pub const RGMII_CONFIG1_REG: u16 = 0xA003;
pub const RGMII_CONFIG1_TX_DELAY_SHIFT: u16 = 0;
pub const RGMII_CONFIG1_RX_DELAY_SHIFT: u16 = 4;
pub const RGMII_CONFIG1_DELAY_MASK: u16 = 0xF;
pub const RGMII_DELAY_STEP_PS: u16 = 150;
pub const RGMII_DELAY_MAX_STEP: u16 = 15;
pub const ORANGE_PI_RV2_ETH1_TX_DELAY_PS: u16 = 250;

pub const RESET_POLL_LIMIT: u32 = 100;
pub const RESET_POLL_DELAY_US: u32 = 100;
pub const AUTONEG_POLL_DELAY_US: u32 = 1000;

pub trait MdioBus {
    fn read(&mut self, phy_addr: u8, reg: u8) -> Result<u16>;
    fn write(&mut self, phy_addr: u8, reg: u8, val: u16) -> Result<()>;
    fn delay_us(&mut self, us: u32);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkSpeed {
    Speed10,
    Speed100,
    Speed1000,
    Unknown,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct LinkState {
    pub up: bool,
    pub speed: LinkSpeed,
    pub full_duplex: bool,
}

pub fn decode_link(bmsr: u16, phy_status: u16) -> LinkState {
    if bmsr & BMSR_LSTATUS == 0 {
        return LinkState { up: false, speed: LinkSpeed::Unknown, full_duplex: false };
    }
    let speed = match (phy_status & PHY_STATUS_SPEED_MASK) >> PHY_STATUS_SPEED_SHIFT {
        0 => LinkSpeed::Speed10,
        1 => LinkSpeed::Speed100,
        2 => LinkSpeed::Speed1000,
        _ => LinkSpeed::Unknown,
    };
    LinkState {
        up: true,
        speed,
        full_duplex: phy_status & PHY_STATUS_FULL_DUPLEX != 0,
    }
}

pub fn probe_phy<B: MdioBus>(bus: &mut B, phy_addr: u8) -> Result<u32> {
    let hi = u32::from(bus.read(phy_addr, PHYSID1)?);
    let lo = u32::from(bus.read(phy_addr, PHYSID2)?);
    let id = (hi << 16) | lo;
    if (id & YT8531_ID_MASK) == (YT8531_ID & YT8531_ID_MASK) {
        Ok(id)
    } else {
        Err("YT8531: PHY id mismatch")
    }
}

pub fn soft_reset_phy<B: MdioBus>(bus: &mut B, phy_addr: u8) -> Result<()> {
    bus.write(phy_addr, BMCR, BMCR_RESET)?;
    bus.delay_us(RESET_POLL_DELAY_US);
    for _ in 0..RESET_POLL_LIMIT {
        if bus.read(phy_addr, BMCR)? & BMCR_RESET == 0 {
            return Ok(());
        }
        bus.delay_us(RESET_POLL_DELAY_US);
    }
    Err("YT8531: soft reset timed out")
}

pub fn restart_autoneg_phy<B: MdioBus>(bus: &mut B, phy_addr: u8) -> Result<()> {
    let bmcr = bus.read(phy_addr, BMCR)?;
    bus.write(phy_addr, BMCR, bmcr | BMCR_ANENABLE | BMCR_ANRESTART)
}

pub fn read_link_state<B: MdioBus>(bus: &mut B, phy_addr: u8) -> Result<LinkState> {
    let bmsr = bus.read(phy_addr, BMSR)?;
    let status = bus.read(phy_addr, PHY_STATUS)?;
    Ok(decode_link(bmsr, status))
}

pub fn wait_autoneg_phy<B: MdioBus>(
    bus: &mut B,
    phy_addr: u8,
    max_polls: u32,
) -> Result<LinkState> {
    let want = BMSR_ANEGCOMPLETE | BMSR_LSTATUS;
    for _ in 0..max_polls {
        if bus.read(phy_addr, BMSR)? & want == want {
            return read_link_state(bus, phy_addr);
        }
        bus.delay_us(AUTONEG_POLL_DELAY_US);
    }
    Err("YT8531: autonegotiation timed out")
}

pub fn delay_step(ps: u16) -> u16 {
    let step = (u32::from(ps) + u32::from(RGMII_DELAY_STEP_PS / 2))
        / u32::from(RGMII_DELAY_STEP_PS);
    u16::try_from(step).map_or(RGMII_DELAY_MAX_STEP, |s| s.min(RGMII_DELAY_MAX_STEP))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RgmiiConfig {
    pub rxc_2ns_delay: bool,
    pub tx_delay_ps: u16,
    pub rx_delay_ps: u16,
}

impl RgmiiConfig {
    pub const fn orange_pi_5_rgmii_rxid() -> Self {
        Self { rxc_2ns_delay: true, tx_delay_ps: 0, rx_delay_ps: 0 }
    }

    pub const fn orange_pi_rv2_rgmii_id() -> Self {
        Self { rxc_2ns_delay: true, tx_delay_ps: 0, rx_delay_ps: 0 }
    }

    pub const fn orange_pi_rv2_eth1_rgmii_id() -> Self {
        Self {
            rxc_2ns_delay: true,
            tx_delay_ps: ORANGE_PI_RV2_ETH1_TX_DELAY_PS,
            rx_delay_ps: 0,
        }
    }

    pub fn tx_step(&self) -> u16 {
        delay_step(self.tx_delay_ps)
    }

    pub fn rx_step(&self) -> u16 {
        delay_step(self.rx_delay_ps)
    }

    pub fn rgmii_config1_bits(&self) -> u16 {
        (self.tx_step() << RGMII_CONFIG1_TX_DELAY_SHIFT)
            | (self.rx_step() << RGMII_CONFIG1_RX_DELAY_SHIFT)
    }
}

pub struct Yt8531<B: MdioBus> {
    bus: B,
    addr: u8,
}

impl<B: MdioBus> Yt8531<B> {
    pub fn new(bus: B, addr: u8) -> Self {
        Self { bus, addr }
    }

    pub fn bus(&self) -> &B {
        &self.bus
    }

    pub fn into_inner(self) -> B {
        self.bus
    }

    pub fn probe(&mut self) -> Result<u32> {
        probe_phy(&mut self.bus, self.addr)
    }

    pub fn soft_reset(&mut self) -> Result<()> {
        soft_reset_phy(&mut self.bus, self.addr)
    }

    pub fn restart_autoneg(&mut self) -> Result<()> {
        restart_autoneg_phy(&mut self.bus, self.addr)
    }

    pub fn link_state(&mut self) -> Result<LinkState> {
        read_link_state(&mut self.bus, self.addr)
    }

    pub fn wait_link(&mut self, max_polls: u32) -> Result<LinkState> {
        for _ in 0..max_polls {
            if self.bus.read(self.addr, BMSR)? & BMSR_LSTATUS != 0 {
                return self.link_state();
            }
            self.bus.delay_us(AUTONEG_POLL_DELAY_US);
        }
        Err("YT8531: link timed out")
    }

    pub fn wait_autoneg(&mut self, max_polls: u32) -> Result<LinkState> {
        wait_autoneg_phy(&mut self.bus, self.addr, max_polls)
    }

    pub fn read_ext(&mut self, reg: u16) -> Result<u16> {
        self.bus.write(self.addr, EXT_ADDR_REG, reg)?;
        self.bus.read(self.addr, EXT_DATA_REG)
    }

    pub fn write_ext(&mut self, reg: u16, val: u16) -> Result<()> {
        self.bus.write(self.addr, EXT_ADDR_REG, reg)?;
        self.bus.write(self.addr, EXT_DATA_REG, val)
    }

    pub fn disable_auto_sleep(&mut self) -> Result<()> {
        let val = self.read_ext(SLEEP_CONTROL1_REG)?;
        self.write_ext(SLEEP_CONTROL1_REG, val & !SLEEP_CONTROL1_AUTO_SLEEP_BIT)
    }

    pub fn configure_rgmii(&mut self, cfg: RgmiiConfig) -> Result<()> {
        let chip = self.read_ext(CHIP_CONFIG_REG)?;
        let chip = if cfg.rxc_2ns_delay {
            chip | CHIP_CONFIG_RXC_DLY_2NS
        } else {
            chip & !CHIP_CONFIG_RXC_DLY_2NS
        };
        self.write_ext(CHIP_CONFIG_REG, chip)?;

        let delay_mask = (RGMII_CONFIG1_DELAY_MASK << RGMII_CONFIG1_TX_DELAY_SHIFT)
            | (RGMII_CONFIG1_DELAY_MASK << RGMII_CONFIG1_RX_DELAY_SHIFT);
        let rgmii = self.read_ext(RGMII_CONFIG1_REG)?;
        self.write_ext(RGMII_CONFIG1_REG, (rgmii & !delay_mask) | cfg.rgmii_config1_bits())
    }
}
