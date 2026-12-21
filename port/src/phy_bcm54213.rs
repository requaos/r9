//! Broadcom BCM54213PE GbE PHY driver and Raspberry Pi firmware mailbox tag helpers.

use crate::Result;

pub trait BcmMdio {
    fn read(&mut self, phy: u8, reg: u8) -> Result<u16>;
    fn write(&mut self, phy: u8, reg: u8, val: u16) -> Result<()>;
    fn delay_us(&mut self, us: u32);
}

pub const PHY_ADDR_BCM54213: u8 = 1;
pub const BCM54213_ID: u32 = 0x600D_84A0;
pub const BCM54213_ID_MASK: u32 = 0xFFFF_FFF0;

pub const BMCR: u8 = 0x00;
pub const BMSR: u8 = 0x01;
pub const PHYSID1: u8 = 0x02;
pub const PHYSID2: u8 = 0x03;
pub const ADVERTISE: u8 = 0x04;
pub const LPA: u8 = 0x05;
pub const CTRL1000: u8 = 0x09;
pub const STAT1000: u8 = 0x0A;
pub const MMD_CTRL: u8 = 0x0D;
pub const MMD_DATA: u8 = 0x0E;
pub const AUX_CTL: u8 = 0x18;
pub const SHADOW_1C: u8 = 0x1C;

pub const BMCR_RESET: u16 = 0x8000;
pub const BMCR_ANENABLE: u16 = 0x1000;
pub const BMCR_ANRESTART: u16 = 0x0200;
pub const BMCR_FULLDPLX: u16 = 0x0100;
pub const BMCR_SPEED1000: u16 = 0x0040;
pub const BMCR_SPEED100: u16 = 0x2000;

pub const BMSR_LSTATUS: u16 = 0x0004;
pub const BMSR_ANEGCOMPLETE: u16 = 0x0020;

pub const ADVERTISE_10HALF: u16 = 0x0020;
pub const ADVERTISE_10FULL: u16 = 0x0040;
pub const ADVERTISE_100HALF: u16 = 0x0080;
pub const ADVERTISE_100FULL: u16 = 0x0100;

pub const LPA_10HALF: u16 = 0x0020;
pub const LPA_10FULL: u16 = 0x0040;
pub const LPA_100HALF: u16 = 0x0080;
pub const LPA_100FULL: u16 = 0x0100;

pub const CTRL1000_ADVERTISE_1000HALF: u16 = 0x0100;
pub const CTRL1000_ADVERTISE_1000FULL: u16 = 0x0200;

pub const STAT1000_LPA_1000HALF: u16 = 0x0400;
pub const STAT1000_LPA_1000FULL: u16 = 0x0800;

pub const SHD_MISC: u16 = 0x07;
pub const SHD_CLK_CTRL: u16 = 0x03;

pub const AUXCTL_WREN: u16 = 0x8000;
pub const AUXCTL_SHDWSEL_READ_SHIFT: u8 = 12;
pub const AUXCTL_SHDWSEL_MASK: u16 = 0x0007;
pub const AUXCTL_MISC_DATA_MASK: u16 = 0x0FF8;
pub const AUXCTL_MISC_RGMII_EN: u16 = 0x0080;
pub const AUXCTL_MISC_RGMII_SKEW_EN: u16 = 0x0100;

pub const SHD_1C_WRITE_EN: u16 = 0x8000;
pub const SHD_1C_VAL_SHIFT: u8 = 10;
pub const SHD_1C_VAL_MASK: u16 = 0x001F;
pub const SHD_1C_DATA_MASK: u16 = 0x03FF;
pub const SHD_1C_GTXCLK_EN: u16 = 0x0200;

pub const MMD_CTRL_ADDR: u16 = 0x0000;
pub const MMD_CTRL_DATA_NO_INC: u16 = 0x4000;
pub const MMD_DEV_AN: u8 = 7;
pub const MMD_AN_EEE_ADV: u16 = 0x3C;

pub const RESET_POLL_LIMIT: u32 = 100;
pub const RESET_POLL_DELAY_US: u32 = 100;
pub const AUTONEG_POLL_DELAY_US: u32 = 1000;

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

pub fn decode_link(bmsr: u16, lpa: u16, stat1000: u16, bmcr: u16) -> LinkState {
    if bmsr & BMSR_LSTATUS == 0 {
        return LinkState { up: false, speed: LinkSpeed::Unknown, full_duplex: false };
    }
    if stat1000 & (STAT1000_LPA_1000FULL | STAT1000_LPA_1000HALF) != 0 {
        return LinkState {
            up: true,
            speed: LinkSpeed::Speed1000,
            full_duplex: stat1000 & STAT1000_LPA_1000FULL != 0,
        };
    }
    if lpa & (LPA_100FULL | LPA_100HALF) != 0 {
        return LinkState {
            up: true,
            speed: LinkSpeed::Speed100,
            full_duplex: lpa & LPA_100FULL != 0,
        };
    }
    if lpa & (LPA_10FULL | LPA_10HALF) != 0 {
        return LinkState {
            up: true,
            speed: LinkSpeed::Speed10,
            full_duplex: lpa & LPA_10FULL != 0,
        };
    }
    let speed = match (bmcr & BMCR_SPEED1000 != 0, bmcr & BMCR_SPEED100 != 0) {
        (true, false) => LinkSpeed::Speed1000,
        (false, true) => LinkSpeed::Speed100,
        (false, false) => LinkSpeed::Speed10,
        (true, true) => LinkSpeed::Unknown,
    };
    LinkState { up: true, speed, full_duplex: bmcr & BMCR_FULLDPLX != 0 }
}

pub fn probe_phy<B: BcmMdio>(bus: &mut B, phy_addr: u8) -> Result<u32> {
    let hi = u32::from(bus.read(phy_addr, PHYSID1)?);
    let lo = u32::from(bus.read(phy_addr, PHYSID2)?);
    let id = (hi << 16) | lo;
    if (id & BCM54213_ID_MASK) == (BCM54213_ID & BCM54213_ID_MASK) {
        Ok(id)
    } else {
        Err("BCM54213: PHY id mismatch")
    }
}

pub fn soft_reset_phy<B: BcmMdio>(bus: &mut B, phy_addr: u8) -> Result<()> {
    bus.write(phy_addr, BMCR, BMCR_RESET)?;
    bus.delay_us(RESET_POLL_DELAY_US);
    for _ in 0..RESET_POLL_LIMIT {
        if bus.read(phy_addr, BMCR)? & BMCR_RESET == 0 {
            return Ok(());
        }
        bus.delay_us(RESET_POLL_DELAY_US);
    }
    Err("BCM54213: soft reset timed out")
}

pub fn restart_autoneg_phy<B: BcmMdio>(bus: &mut B, phy_addr: u8) -> Result<()> {
    let bmcr = bus.read(phy_addr, BMCR)?;
    bus.write(phy_addr, BMCR, bmcr | BMCR_ANENABLE | BMCR_ANRESTART)
}

pub fn read_link_state<B: BcmMdio>(bus: &mut B, phy_addr: u8) -> Result<LinkState> {
    let bmsr = bus.read(phy_addr, BMSR)?;
    let lpa = bus.read(phy_addr, LPA)?;
    let stat1000 = bus.read(phy_addr, STAT1000)?;
    let bmcr = bus.read(phy_addr, BMCR)?;
    Ok(decode_link(bmsr, lpa, stat1000, bmcr))
}

pub fn wait_autoneg_phy<B: BcmMdio>(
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
    Err("BCM54213: autonegotiation timed out")
}

fn shadow_read_word(reg: u8, shadow: u16) -> Result<u16> {
    match reg {
        AUX_CTL if shadow <= AUXCTL_SHDWSEL_MASK => {
            Ok((shadow << AUXCTL_SHDWSEL_READ_SHIFT) | (shadow & AUXCTL_SHDWSEL_MASK))
        }
        SHADOW_1C if shadow <= SHD_1C_VAL_MASK => {
            Ok((shadow & SHD_1C_VAL_MASK) << SHD_1C_VAL_SHIFT)
        }
        AUX_CTL | SHADOW_1C => Err("BCM54213: shadow selector out of range"),
        _ => Err("BCM54213: unsupported shadow register"),
    }
}

fn shadow_data_mask(reg: u8, shadow: u16) -> Result<u16> {
    match reg {
        AUX_CTL if shadow <= AUXCTL_SHDWSEL_MASK => Ok(AUXCTL_MISC_DATA_MASK),
        SHADOW_1C if shadow <= SHD_1C_VAL_MASK => Ok(SHD_1C_DATA_MASK),
        AUX_CTL | SHADOW_1C => Err("BCM54213: shadow selector out of range"),
        _ => Err("BCM54213: unsupported shadow register"),
    }
}

fn shadow_write_word(reg: u8, shadow: u16, val: u16) -> Result<u16> {
    let sel = shadow_read_word(reg, shadow)?;
    let data_mask = shadow_data_mask(reg, shadow)?;
    let wren = match reg {
        AUX_CTL => AUXCTL_WREN,
        SHADOW_1C => SHD_1C_WRITE_EN,
        _ => return Err("BCM54213: unsupported shadow register"),
    };
    Ok(wren | sel | (val & data_mask))
}

pub fn read_shadow<B: BcmMdio>(bus: &mut B, phy_addr: u8, reg: u8, shadow: u16) -> Result<u16> {
    let selector = shadow_read_word(reg, shadow)?;
    let data_mask = shadow_data_mask(reg, shadow)?;
    bus.write(phy_addr, reg, selector)?;
    let raw = bus.read(phy_addr, reg)?;
    Ok(raw & data_mask)
}

pub fn write_shadow<B: BcmMdio>(
    bus: &mut B,
    phy_addr: u8,
    reg: u8,
    shadow: u16,
    val: u16,
) -> Result<()> {
    let word = shadow_write_word(reg, shadow, val)?;
    bus.write(phy_addr, reg, word)
}

pub fn modify_shadow<B: BcmMdio>(
    bus: &mut B,
    phy_addr: u8,
    reg: u8,
    shadow: u16,
    mask: u16,
    set: u16,
) -> Result<u16> {
    let data_mask = shadow_data_mask(reg, shadow)?;
    let cur = read_shadow(bus, phy_addr, reg, shadow)?;
    let mask = mask & data_mask;
    let new = (cur & !mask) | (set & mask);
    write_shadow(bus, phy_addr, reg, shadow, new)?;
    Ok(new)
}

pub fn configure_rgmii_rx_skew<B: BcmMdio>(bus: &mut B, phy_addr: u8, enable: bool) -> Result<()> {
    let mask = AUXCTL_MISC_RGMII_EN | AUXCTL_MISC_RGMII_SKEW_EN;
    let set = if enable { mask } else { AUXCTL_MISC_RGMII_EN };
    modify_shadow(bus, phy_addr, AUX_CTL, SHD_MISC, mask, set)?;
    Ok(())
}

pub fn configure_gtxclk_tx_delay<B: BcmMdio>(
    bus: &mut B,
    phy_addr: u8,
    enable: bool,
) -> Result<()> {
    let mask = SHD_1C_GTXCLK_EN;
    let set = if enable { SHD_1C_GTXCLK_EN } else { 0 };
    modify_shadow(bus, phy_addr, SHADOW_1C, SHD_CLK_CTRL, mask, set)?;
    Ok(())
}

fn mmd_ctrl_word(func: u16, dev: u8) -> u16 {
    func | u16::from(dev & 0x1F)
}

pub fn mmd_read<B: BcmMdio>(bus: &mut B, phy_addr: u8, dev: u8, reg: u16) -> Result<u16> {
    bus.write(phy_addr, MMD_CTRL, mmd_ctrl_word(MMD_CTRL_ADDR, dev))?;
    bus.write(phy_addr, MMD_DATA, reg)?;
    bus.write(phy_addr, MMD_CTRL, mmd_ctrl_word(MMD_CTRL_DATA_NO_INC, dev))?;
    bus.read(phy_addr, MMD_DATA)
}

pub fn mmd_write<B: BcmMdio>(bus: &mut B, phy_addr: u8, dev: u8, reg: u16, val: u16) -> Result<()> {
    bus.write(phy_addr, MMD_CTRL, mmd_ctrl_word(MMD_CTRL_ADDR, dev))?;
    bus.write(phy_addr, MMD_DATA, reg)?;
    bus.write(phy_addr, MMD_CTRL, mmd_ctrl_word(MMD_CTRL_DATA_NO_INC, dev))?;
    bus.write(phy_addr, MMD_DATA, val)
}

pub fn mmd_modify<B: BcmMdio>(
    bus: &mut B,
    phy_addr: u8,
    dev: u8,
    reg: u16,
    mask: u16,
    set: u16,
) -> Result<u16> {
    let cur = mmd_read(bus, phy_addr, dev, reg)?;
    let new = (cur & !mask) | (set & mask);
    mmd_write(bus, phy_addr, dev, reg, new)?;
    Ok(new)
}

pub fn disable_eee<B: BcmMdio>(bus: &mut B, phy_addr: u8) -> Result<()> {
    mmd_write(bus, phy_addr, MMD_DEV_AN, MMD_AN_EEE_ADV, 0)
}

pub fn init_bcm54213_with_delays<B: BcmMdio>(
    bus: &mut B,
    phy_addr: u8,
    rx_skew: bool,
    tx_delay: bool,
) -> Result<u32> {
    let id = probe_phy(bus, phy_addr)?;
    soft_reset_phy(bus, phy_addr)?;
    disable_eee(bus, phy_addr)?;
    configure_rgmii_rx_skew(bus, phy_addr, rx_skew)?;
    configure_gtxclk_tx_delay(bus, phy_addr, tx_delay)?;
    restart_autoneg_phy(bus, phy_addr)?;
    Ok(id)
}

pub fn init_bcm54213<B: BcmMdio>(bus: &mut B, phy_addr: u8) -> Result<u32> {
    init_bcm54213_with_delays(bus, phy_addr, true, false)
}

pub struct Bcm54213<B: BcmMdio> {
    bus: B,
    addr: u8,
}

impl<B: BcmMdio> Bcm54213<B> {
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

    pub fn disable_eee(&mut self) -> Result<()> {
        disable_eee(&mut self.bus, self.addr)
    }

    pub fn read_shadow(&mut self, reg: u8, shadow: u16) -> Result<u16> {
        read_shadow(&mut self.bus, self.addr, reg, shadow)
    }

    pub fn write_shadow(&mut self, reg: u8, shadow: u16, val: u16) -> Result<()> {
        write_shadow(&mut self.bus, self.addr, reg, shadow, val)
    }

    pub fn modify_shadow(&mut self, reg: u8, shadow: u16, mask: u16, set: u16) -> Result<u16> {
        modify_shadow(&mut self.bus, self.addr, reg, shadow, mask, set)
    }

    pub fn configure_rgmii_rx_skew(&mut self, enable: bool) -> Result<()> {
        configure_rgmii_rx_skew(&mut self.bus, self.addr, enable)
    }

    pub fn configure_gtxclk_tx_delay(&mut self, enable: bool) -> Result<()> {
        configure_gtxclk_tx_delay(&mut self.bus, self.addr, enable)
    }

    pub fn mmd_read(&mut self, dev: u8, reg: u16) -> Result<u16> {
        mmd_read(&mut self.bus, self.addr, dev, reg)
    }

    pub fn mmd_write(&mut self, dev: u8, reg: u16, val: u16) -> Result<()> {
        mmd_write(&mut self.bus, self.addr, dev, reg, val)
    }

    pub fn mmd_modify(&mut self, dev: u8, reg: u16, mask: u16, set: u16) -> Result<u16> {
        mmd_modify(&mut self.bus, self.addr, dev, reg, mask, set)
    }

    pub fn restart_autoneg(&mut self) -> Result<()> {
        restart_autoneg_phy(&mut self.bus, self.addr)
    }

    pub fn init(&mut self) -> Result<u32> {
        init_bcm54213(&mut self.bus, self.addr)
    }

    pub fn init_with_delays(&mut self, rx_skew: bool, tx_delay: bool) -> Result<u32> {
        init_bcm54213_with_delays(&mut self.bus, self.addr, rx_skew, tx_delay)
    }

    pub fn link_state(&mut self) -> Result<LinkState> {
        read_link_state(&mut self.bus, self.addr)
    }

    pub fn wait_autoneg(&mut self, max_polls: u32) -> Result<LinkState> {
        wait_autoneg_phy(&mut self.bus, self.addr, max_polls)
    }
}

pub const MBOX_REQUEST: u32 = 0;
pub const MBOX_RESPONSE_BIT: u32 = 0x8000_0000;

pub const MBOX_WORD_BUF_SIZE: usize = 0;
pub const MBOX_WORD_RESPONSE: usize = 1;
pub const MBOX_WORD_TAG_ID: usize = 2;
pub const MBOX_WORD_VALUE_SIZE: usize = 3;
pub const MBOX_WORD_TAG_CODE: usize = 4;
pub const MBOX_WORD_BODY: usize = 5;

pub const MBOX_TAG_GET_MAX_CLOCK_RATE: u32 = 0x0003_0004;
pub const MBOX_TAG_SET_CLOCK_RATE: u32 = 0x0003_8002;
pub const MBOX_TAG_GET_TEMPERATURE: u32 = 0x0003_0006;

pub const ARM_CLOCK_ID: u32 = 3;
pub const ARM_BOOT_CLOCK_HZ: u32 = 600_000_000;
pub const ARM_TURBO_CLOCK_HZ: u32 = 1_500_000_000;
pub const TEMPERATURE_SENSOR_SOC: u32 = 0;

pub const GET_MAX_CLOCK_RATE_TAG_LEN: usize = 7;
pub const SET_CLOCK_RATE_TAG_LEN: usize = 8;
pub const GET_TEMPERATURE_TAG_LEN: usize = 7;

pub fn build_get_max_clock_rate_tag(clk_id: u32) -> [u32; GET_MAX_CLOCK_RATE_TAG_LEN] {
    let mut tag = [0u32; GET_MAX_CLOCK_RATE_TAG_LEN];
    tag[MBOX_WORD_BUF_SIZE] = (GET_MAX_CLOCK_RATE_TAG_LEN * 4) as u32;
    tag[MBOX_WORD_RESPONSE] = MBOX_REQUEST;
    tag[MBOX_WORD_TAG_ID] = MBOX_TAG_GET_MAX_CLOCK_RATE;
    tag[MBOX_WORD_VALUE_SIZE] = 8;
    tag[MBOX_WORD_TAG_CODE] = 4;
    tag[MBOX_WORD_BODY] = clk_id;
    tag
}

pub fn build_set_clock_rate_tag(
    clk_id: u32,
    rate_hz: u32,
    skip_turbo: bool,
) -> [u32; SET_CLOCK_RATE_TAG_LEN] {
    let mut tag = [0u32; SET_CLOCK_RATE_TAG_LEN];
    tag[MBOX_WORD_BUF_SIZE] = (SET_CLOCK_RATE_TAG_LEN * 4) as u32;
    tag[MBOX_WORD_RESPONSE] = MBOX_REQUEST;
    tag[MBOX_WORD_TAG_ID] = MBOX_TAG_SET_CLOCK_RATE;
    tag[MBOX_WORD_VALUE_SIZE] = 12;
    tag[MBOX_WORD_TAG_CODE] = 12;
    tag[MBOX_WORD_BODY] = clk_id;
    tag[MBOX_WORD_BODY + 1] = rate_hz;
    tag[MBOX_WORD_BODY + 2] = u32::from(skip_turbo);
    tag
}

pub fn build_arm_clock_boost_tag() -> [u32; SET_CLOCK_RATE_TAG_LEN] {
    build_set_clock_rate_tag(ARM_CLOCK_ID, ARM_TURBO_CLOCK_HZ, false)
}

pub fn build_get_temperature_tag(sensor_id: u32) -> [u32; GET_TEMPERATURE_TAG_LEN] {
    let mut tag = [0u32; GET_TEMPERATURE_TAG_LEN];
    tag[MBOX_WORD_BUF_SIZE] = (GET_TEMPERATURE_TAG_LEN * 4) as u32;
    tag[MBOX_WORD_RESPONSE] = MBOX_REQUEST;
    tag[MBOX_WORD_TAG_ID] = MBOX_TAG_GET_TEMPERATURE;
    tag[MBOX_WORD_VALUE_SIZE] = 8;
    tag[MBOX_WORD_TAG_CODE] = 4;
    tag[MBOX_WORD_BODY] = sensor_id;
    tag
}

pub fn mailbox_response_ok(buf: &[u32]) -> bool {
    buf.get(MBOX_WORD_RESPONSE).is_some_and(|w| w & MBOX_RESPONSE_BIT != 0)
}

pub fn tag_response_ok(buf: &[u32]) -> bool {
    mailbox_response_ok(buf)
        && buf.get(MBOX_WORD_TAG_CODE).is_some_and(|w| w & MBOX_RESPONSE_BIT != 0)
}

pub fn tag_response_length(buf: &[u32]) -> Result<u32> {
    if buf.len() <= MBOX_WORD_TAG_CODE {
        return Err("BCM54213 mbox: truncated tag");
    }
    if buf[MBOX_WORD_RESPONSE] & MBOX_RESPONSE_BIT == 0 {
        return Err("BCM54213 mbox: request failed");
    }
    let code = buf[MBOX_WORD_TAG_CODE];
    if code & MBOX_RESPONSE_BIT == 0 {
        return Err("BCM54213 mbox: tag failed");
    }
    Ok(code & !MBOX_RESPONSE_BIT)
}

fn checked_tag_len(buf: &[u32], tag_id: u32, min_words: usize, min_bytes: u32) -> Result<()> {
    if buf.len() < min_words {
        return Err("BCM54213 mbox: truncated tag");
    }
    let len = tag_response_length(buf)?;
    if buf[MBOX_WORD_TAG_ID] != tag_id {
        return Err("BCM54213 mbox: unexpected tag id");
    }
    if len < min_bytes {
        return Err("BCM54213 mbox: short tag response");
    }
    Ok(())
}

pub fn parse_get_max_clock_rate(buf: &[u32]) -> Result<u32> {
    checked_tag_len(buf, MBOX_TAG_GET_MAX_CLOCK_RATE, GET_MAX_CLOCK_RATE_TAG_LEN, 8)?;
    Ok(buf[MBOX_WORD_BODY + 1])
}

pub fn parse_set_clock_rate(buf: &[u32]) -> Result<u32> {
    checked_tag_len(buf, MBOX_TAG_SET_CLOCK_RATE, SET_CLOCK_RATE_TAG_LEN, 12)?;
    Ok(buf[MBOX_WORD_BODY + 1])
}

pub fn parse_get_temperature_raw(buf: &[u32]) -> Result<u32> {
    checked_tag_len(buf, MBOX_TAG_GET_TEMPERATURE, GET_TEMPERATURE_TAG_LEN, 8)?;
    Ok(buf[MBOX_WORD_BODY + 1])
}

pub fn parse_get_temperature(buf: &[u32]) -> Result<i32> {
    Ok(parse_get_temperature_raw(buf)? as i32)
}
