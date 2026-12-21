use std::collections::{HashMap, VecDeque};

use crate::Result;
use crate::phy_bcm54213::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(u8, u8),
    Write(u8, u8, u16),
    Delay(u32),
}

struct MockMdio {
    regs: [u16; 32],
    bmsr_script: VecDeque<u16>,
    shadow_sel: HashMap<u8, u16>,
    shadow_data: HashMap<(u8, u16), u16>,
    mmd_dev: u8,
    mmd_reg: u16,
    mmd_data_phase: bool,
    mmd: HashMap<(u8, u16), u16>,
    reset_stuck: bool,
    log: Vec<Op>,
}

impl MockMdio {
    fn new() -> Self {
        Self {
            regs: [0; 32],
            bmsr_script: VecDeque::new(),
            shadow_sel: HashMap::new(),
            shadow_data: HashMap::new(),
            mmd_dev: 0,
            mmd_reg: 0,
            mmd_data_phase: false,
            mmd: HashMap::new(),
            reset_stuck: false,
            log: Vec::new(),
        }
    }

    fn set_shadow(&mut self, reg: u8, shadow: u16, data: u16) {
        self.shadow_data.insert((reg, shadow), data);
    }

    fn shadow(&self, reg: u8, shadow: u16) -> u16 {
        self.shadow_data.get(&(reg, shadow)).copied().unwrap_or(0)
    }

    fn set_mmd(&mut self, dev: u8, reg: u16, val: u16) {
        self.mmd.insert((dev, reg), val);
    }

    fn mmd(&self, dev: u8, reg: u16) -> u16 {
        self.mmd.get(&(dev, reg)).copied().unwrap_or(0)
    }

    fn reads_of(&self, reg: u8) -> usize {
        self.log.iter().filter(|op| matches!(op, Op::Read(_, r) if *r == reg)).count()
    }
}

impl Default for MockMdio {
    fn default() -> Self {
        Self::new()
    }
}

impl BcmMdio for MockMdio {
    fn read(&mut self, phy_addr: u8, reg: u8) -> Result<u16> {
        self.log.push(Op::Read(phy_addr, reg));
        if reg == BMSR
            && let Some(v) = self.bmsr_script.pop_front()
        {
            return Ok(v);
        }
        match reg {
            AUX_CTL => {
                let sel = self.shadow_sel.get(&AUX_CTL).copied().unwrap_or(0) & AUXCTL_SHDWSEL_MASK;
                let data = self.shadow(AUX_CTL, sel);
                Ok((sel << AUXCTL_SHDWSEL_READ_SHIFT) | sel | data)
            }
            SHADOW_1C => {
                let sel = self.shadow_sel.get(&SHADOW_1C).copied().unwrap_or(0) & SHD_1C_VAL_MASK;
                let data = self.shadow(SHADOW_1C, sel);
                Ok((sel << SHD_1C_VAL_SHIFT) | data)
            }
            MMD_DATA => Ok(self.mmd(self.mmd_dev, self.mmd_reg)),
            _ => Ok(self.regs[usize::from(reg) & 0x1F]),
        }
    }

    fn write(&mut self, phy_addr: u8, reg: u8, val: u16) -> Result<()> {
        self.log.push(Op::Write(phy_addr, reg, val));
        match reg {
            AUX_CTL => {
                if val & AUXCTL_WREN != 0 {
                    let sel = (val >> AUXCTL_SHDWSEL_READ_SHIFT) & AUXCTL_SHDWSEL_MASK;
                    self.shadow_data.insert((AUX_CTL, sel), val & AUXCTL_MISC_DATA_MASK);
                } else {
                    self.shadow_sel.insert(AUX_CTL, val & AUXCTL_SHDWSEL_MASK);
                }
            }
            SHADOW_1C => {
                if val & SHD_1C_WRITE_EN != 0 {
                    let sel = (val >> SHD_1C_VAL_SHIFT) & SHD_1C_VAL_MASK;
                    self.shadow_data.insert((SHADOW_1C, sel), val & SHD_1C_DATA_MASK);
                } else {
                    let sel = (val >> SHD_1C_VAL_SHIFT) & SHD_1C_VAL_MASK;
                    self.shadow_sel.insert(SHADOW_1C, sel);
                }
            }
            MMD_CTRL => {
                let func = val >> 14;
                self.mmd_dev = (val & 0x1F) as u8;
                match func {
                    0 => self.mmd_data_phase = false,
                    1 => self.mmd_data_phase = true,
                    _ => {}
                }
            }
            MMD_DATA => {
                if self.mmd_data_phase {
                    self.mmd.insert((self.mmd_dev, self.mmd_reg), val);
                } else {
                    self.mmd_reg = val;
                }
            }
            BMCR if val & BMCR_RESET != 0 && !self.reset_stuck => {
                self.regs[usize::from(BMCR)] = val & !BMCR_RESET;
            }
            _ => self.regs[usize::from(reg) & 0x1F] = val,
        }
        Ok(())
    }

    fn delay_us(&mut self, us: u32) {
        self.log.push(Op::Delay(us));
    }
}

fn mock_with_id(id: u32) -> MockMdio {
    let mut m = MockMdio::new();
    m.regs[usize::from(PHYSID1)] = (id >> 16) as u16;
    m.regs[usize::from(PHYSID2)] = id as u16;
    m
}

#[test]
fn probe_id_match() {
    let mut m = mock_with_id(BCM54213_ID);
    assert_eq!(probe_phy(&mut m, PHY_ADDR_BCM54213), Ok(BCM54213_ID));
    assert_eq!(
        m.log,
        vec![Op::Read(PHY_ADDR_BCM54213, PHYSID1), Op::Read(PHY_ADDR_BCM54213, PHYSID2),]
    );

    let mut m2 = mock_with_id((BCM54213_ID & !0xF) | 0x5);
    assert_eq!(probe_phy(&mut m2, PHY_ADDR_BCM54213), Ok((BCM54213_ID & !0xF) | 0x5));
}

#[test]
fn probe_id_mismatch() {
    let mut m = mock_with_id(0x600D_84B0);
    assert!(probe_phy(&mut m, PHY_ADDR_BCM54213).is_err());
    assert_eq!(
        m.log,
        vec![Op::Read(PHY_ADDR_BCM54213, PHYSID1), Op::Read(PHY_ADDR_BCM54213, PHYSID2),]
    );
}

#[test]
fn soft_reset_succeeds() {
    let mut m = MockMdio::new();
    assert_eq!(soft_reset_phy(&mut m, PHY_ADDR_BCM54213), Ok(()));
    assert_eq!(
        m.log,
        vec![
            Op::Write(PHY_ADDR_BCM54213, BMCR, BMCR_RESET),
            Op::Delay(RESET_POLL_DELAY_US),
            Op::Read(PHY_ADDR_BCM54213, BMCR),
        ]
    );
}

#[test]
fn soft_reset_bounded_timeout() {
    let mut m = MockMdio::new();
    m.regs[usize::from(BMCR)] = BMCR_RESET;
    m.reset_stuck = true;
    assert!(soft_reset_phy(&mut m, PHY_ADDR_BCM54213).is_err());
    assert_eq!(m.reads_of(BMCR), RESET_POLL_LIMIT as usize);
    let delays = m.log.iter().filter(|op| matches!(op, Op::Delay(_))).count();
    assert_eq!(delays, RESET_POLL_LIMIT as usize + 1);
}

#[test]
fn rgmii_rx_skew_shadow_sequence() {
    let mut m = MockMdio::new();
    m.set_shadow(AUX_CTL, SHD_MISC, 0x0060);
    assert_eq!(configure_rgmii_rx_skew(&mut m, PHY_ADDR_BCM54213, true), Ok(()));
    assert_eq!(
        m.log,
        vec![
            Op::Write(PHY_ADDR_BCM54213, AUX_CTL, 0x7007),
            Op::Read(PHY_ADDR_BCM54213, AUX_CTL),
            Op::Write(PHY_ADDR_BCM54213, AUX_CTL, 0xF1E7),
        ]
    );
    assert_eq!(m.shadow(AUX_CTL, SHD_MISC), 0x01E0);

    m.log.clear();
    assert_eq!(configure_rgmii_rx_skew(&mut m, PHY_ADDR_BCM54213, false), Ok(()));
    assert_eq!(
        m.log,
        vec![
            Op::Write(PHY_ADDR_BCM54213, AUX_CTL, 0x7007),
            Op::Read(PHY_ADDR_BCM54213, AUX_CTL),
            Op::Write(PHY_ADDR_BCM54213, AUX_CTL, 0xF0E7),
        ]
    );
    assert_eq!(m.shadow(AUX_CTL, SHD_MISC), 0x00E0);
}

#[test]
fn gtxclk_tx_delay_shadow_sequence() {
    let mut m = MockMdio::new();
    m.set_shadow(SHADOW_1C, SHD_CLK_CTRL, 0x0001);
    assert_eq!(configure_gtxclk_tx_delay(&mut m, PHY_ADDR_BCM54213, true), Ok(()));
    assert_eq!(
        m.log,
        vec![
            Op::Write(PHY_ADDR_BCM54213, SHADOW_1C, 0x0C00),
            Op::Read(PHY_ADDR_BCM54213, SHADOW_1C),
            Op::Write(PHY_ADDR_BCM54213, SHADOW_1C, 0x8E01),
        ]
    );
    assert_eq!(m.shadow(SHADOW_1C, SHD_CLK_CTRL), 0x0201);

    m.log.clear();
    assert_eq!(configure_gtxclk_tx_delay(&mut m, PHY_ADDR_BCM54213, false), Ok(()));
    assert_eq!(
        m.log,
        vec![
            Op::Write(PHY_ADDR_BCM54213, SHADOW_1C, 0x0C00),
            Op::Read(PHY_ADDR_BCM54213, SHADOW_1C),
            Op::Write(PHY_ADDR_BCM54213, SHADOW_1C, 0x8C01),
        ]
    );
    assert_eq!(m.shadow(SHADOW_1C, SHD_CLK_CTRL), 0x0001);
}

#[test]
fn shadow_read_and_invalid_access() {
    let mut m = MockMdio::new();
    m.set_shadow(SHADOW_1C, SHD_CLK_CTRL, 0x0255);
    let mut drv = Bcm54213::new(m, PHY_ADDR_BCM54213);
    assert_eq!(drv.read_shadow(SHADOW_1C, SHD_CLK_CTRL), Ok(0x0255));
    assert_eq!(
        drv.bus().log,
        vec![
            Op::Write(PHY_ADDR_BCM54213, SHADOW_1C, 0x0C00),
            Op::Read(PHY_ADDR_BCM54213, SHADOW_1C),
        ]
    );

    let mut m = MockMdio::new();
    assert!(read_shadow(&mut m, PHY_ADDR_BCM54213, 0x19, 0).is_err());
    assert!(write_shadow(&mut m, PHY_ADDR_BCM54213, AUX_CTL, 8, 0).is_err());
    assert!(write_shadow(&mut m, PHY_ADDR_BCM54213, SHADOW_1C, 0x20, 0).is_err());
    assert!(m.log.is_empty());
    assert_eq!(
        modify_shadow(
            &mut m,
            PHY_ADDR_BCM54213,
            AUX_CTL,
            SHD_MISC,
            AUXCTL_MISC_RGMII_SKEW_EN,
            AUXCTL_MISC_RGMII_SKEW_EN,
        ),
        Ok(AUXCTL_MISC_RGMII_SKEW_EN)
    );
}

#[test]
fn disable_eee_mmd_sequence() {
    let mut m = MockMdio::new();
    m.set_mmd(MMD_DEV_AN, MMD_AN_EEE_ADV, 0x0006);
    assert_eq!(disable_eee(&mut m, PHY_ADDR_BCM54213), Ok(()));
    assert_eq!(
        m.log,
        vec![
            Op::Write(PHY_ADDR_BCM54213, MMD_CTRL, 0x0007),
            Op::Write(PHY_ADDR_BCM54213, MMD_DATA, 0x003C),
            Op::Write(PHY_ADDR_BCM54213, MMD_CTRL, 0x4007),
            Op::Write(PHY_ADDR_BCM54213, MMD_DATA, 0x0000),
        ]
    );
    assert_eq!(m.mmd(MMD_DEV_AN, MMD_AN_EEE_ADV), 0);
}

#[test]
fn mmd_read_write_modify() {
    let mut m = mock_with_eee();
    assert_eq!(mmd_read(&mut m, PHY_ADDR_BCM54213, MMD_DEV_AN, MMD_AN_EEE_ADV), Ok(0x0006));
    assert_eq!(
        m.log,
        vec![
            Op::Write(PHY_ADDR_BCM54213, MMD_CTRL, 0x0007),
            Op::Write(PHY_ADDR_BCM54213, MMD_DATA, 0x003C),
            Op::Write(PHY_ADDR_BCM54213, MMD_CTRL, 0x4007),
            Op::Read(PHY_ADDR_BCM54213, MMD_DATA),
        ]
    );

    m.log.clear();
    assert_eq!(
        mmd_modify(&mut m, PHY_ADDR_BCM54213, MMD_DEV_AN, MMD_AN_EEE_ADV, 0x0006, 0x0004),
        Ok(0x0004)
    );
    assert_eq!(
        m.log,
        vec![
            Op::Write(PHY_ADDR_BCM54213, MMD_CTRL, 0x0007),
            Op::Write(PHY_ADDR_BCM54213, MMD_DATA, 0x003C),
            Op::Write(PHY_ADDR_BCM54213, MMD_CTRL, 0x4007),
            Op::Read(PHY_ADDR_BCM54213, MMD_DATA),
            Op::Write(PHY_ADDR_BCM54213, MMD_CTRL, 0x0007),
            Op::Write(PHY_ADDR_BCM54213, MMD_DATA, 0x003C),
            Op::Write(PHY_ADDR_BCM54213, MMD_CTRL, 0x4007),
            Op::Write(PHY_ADDR_BCM54213, MMD_DATA, 0x0004),
        ]
    );
    assert_eq!(m.mmd(MMD_DEV_AN, MMD_AN_EEE_ADV), 0x0004);

    m.log.clear();
    assert_eq!(mmd_write(&mut m, PHY_ADDR_BCM54213, MMD_DEV_AN, 0x003D, 0x1234), Ok(()));
    assert_eq!(m.mmd(MMD_DEV_AN, 0x003D), 0x1234);
    assert_eq!(mmd_read(&mut m, PHY_ADDR_BCM54213, MMD_DEV_AN, 0x003D), Ok(0x1234));
}

fn mock_with_eee() -> MockMdio {
    let mut m = MockMdio::new();
    m.set_mmd(MMD_DEV_AN, MMD_AN_EEE_ADV, 0x0006);
    m
}

#[test]
fn decode_speeds_and_duplex() {
    let an = BMCR_ANENABLE;
    let cases = [
        (LPA_10HALF, 0u16, LinkSpeed::Speed10, false),
        (LPA_10FULL, 0, LinkSpeed::Speed10, true),
        (LPA_100HALF, 0, LinkSpeed::Speed100, false),
        (LPA_100FULL, 0, LinkSpeed::Speed100, true),
        (LPA_100FULL, STAT1000_LPA_1000HALF, LinkSpeed::Speed1000, false),
        (LPA_100FULL, STAT1000_LPA_1000FULL, LinkSpeed::Speed1000, true),
    ];
    for (lpa, stat1000, speed, full_duplex) in cases {
        assert_eq!(
            decode_link(BMSR_LSTATUS | BMSR_ANEGCOMPLETE, lpa, stat1000, an),
            LinkState { up: true, speed, full_duplex }
        );
    }

    let down = decode_link(0, LPA_100FULL, STAT1000_LPA_1000FULL, an);
    assert_eq!(down, LinkState { up: false, speed: LinkSpeed::Unknown, full_duplex: false });

    let forced = [
        (BMCR_SPEED1000 | BMCR_FULLDPLX, LinkSpeed::Speed1000, true),
        (BMCR_SPEED1000, LinkSpeed::Speed1000, false),
        (BMCR_SPEED100, LinkSpeed::Speed100, false),
        (BMCR_SPEED100 | BMCR_FULLDPLX, LinkSpeed::Speed100, true),
        (0, LinkSpeed::Speed10, false),
        (BMCR_FULLDPLX, LinkSpeed::Speed10, true),
        (BMCR_SPEED1000 | BMCR_SPEED100 | BMCR_FULLDPLX, LinkSpeed::Unknown, true),
    ];
    for (bmcr, speed, full_duplex) in forced {
        assert_eq!(
            decode_link(BMSR_LSTATUS, 0, 0, bmcr),
            LinkState { up: true, speed, full_duplex }
        );
    }
}

#[test]
fn link_state_read_sequence() {
    let mut m = MockMdio::new();
    m.regs[usize::from(BMSR)] = BMSR_LSTATUS | BMSR_ANEGCOMPLETE;
    m.regs[usize::from(LPA)] = LPA_100FULL;
    m.regs[usize::from(STAT1000)] = 0;
    m.regs[usize::from(BMCR)] = BMCR_ANENABLE;
    let mut drv = Bcm54213::new(m, PHY_ADDR_BCM54213);
    assert_eq!(
        drv.link_state(),
        Ok(LinkState { up: true, speed: LinkSpeed::Speed100, full_duplex: true })
    );
    assert_eq!(
        drv.into_inner().log,
        vec![
            Op::Read(PHY_ADDR_BCM54213, BMSR),
            Op::Read(PHY_ADDR_BCM54213, LPA),
            Op::Read(PHY_ADDR_BCM54213, STAT1000),
            Op::Read(PHY_ADDR_BCM54213, BMCR),
        ]
    );
}

#[test]
fn autoneg_restart_preserves_bmcr_bits() {
    let mut m = MockMdio::new();
    m.regs[usize::from(BMCR)] = 0x2140;
    assert_eq!(restart_autoneg_phy(&mut m, PHY_ADDR_BCM54213), Ok(()));
    let want = 0x2140 | BMCR_ANENABLE | BMCR_ANRESTART;
    assert_eq!(
        m.log,
        vec![Op::Read(PHY_ADDR_BCM54213, BMCR), Op::Write(PHY_ADDR_BCM54213, BMCR, want),]
    );
    assert_eq!(m.regs[usize::from(BMCR)], want);
}

#[test]
fn init_bcm54213_full_sequence() {
    let mut m = mock_with_id(BCM54213_ID);
    m.set_shadow(AUX_CTL, SHD_MISC, 0x0060);
    m.set_shadow(SHADOW_1C, SHD_CLK_CTRL, 0x0200);
    assert_eq!(init_bcm54213(&mut m, PHY_ADDR_BCM54213), Ok(BCM54213_ID));
    assert_eq!(
        m.log,
        vec![
            Op::Read(PHY_ADDR_BCM54213, PHYSID1),
            Op::Read(PHY_ADDR_BCM54213, PHYSID2),
            Op::Write(PHY_ADDR_BCM54213, BMCR, BMCR_RESET),
            Op::Delay(RESET_POLL_DELAY_US),
            Op::Read(PHY_ADDR_BCM54213, BMCR),
            Op::Write(PHY_ADDR_BCM54213, MMD_CTRL, 0x0007),
            Op::Write(PHY_ADDR_BCM54213, MMD_DATA, 0x003C),
            Op::Write(PHY_ADDR_BCM54213, MMD_CTRL, 0x4007),
            Op::Write(PHY_ADDR_BCM54213, MMD_DATA, 0x0000),
            Op::Write(PHY_ADDR_BCM54213, AUX_CTL, 0x7007),
            Op::Read(PHY_ADDR_BCM54213, AUX_CTL),
            Op::Write(PHY_ADDR_BCM54213, AUX_CTL, 0xF1E7),
            Op::Write(PHY_ADDR_BCM54213, SHADOW_1C, 0x0C00),
            Op::Read(PHY_ADDR_BCM54213, SHADOW_1C),
            Op::Write(PHY_ADDR_BCM54213, SHADOW_1C, 0x8C00),
            Op::Read(PHY_ADDR_BCM54213, BMCR),
            Op::Write(PHY_ADDR_BCM54213, BMCR, BMCR_ANENABLE | BMCR_ANRESTART),
        ]
    );
    assert_eq!(m.shadow(AUX_CTL, SHD_MISC), 0x01E0);
    assert_eq!(m.shadow(SHADOW_1C, SHD_CLK_CTRL), 0x0000);
    assert_eq!(m.mmd(MMD_DEV_AN, MMD_AN_EEE_ADV), 0);
}

#[test]
fn mailbox_get_max_clock_rate_tag_encode_decode() {
    let tag = build_get_max_clock_rate_tag(ARM_CLOCK_ID);
    assert_eq!(tag, [28, 0, 0x0003_0004, 8, 4, 3, 0]);
    assert_eq!(MBOX_TAG_GET_MAX_CLOCK_RATE, 0x0003_0004);
    assert!(!mailbox_response_ok(&tag));
    assert!(!tag_response_ok(&tag));
    assert!(parse_get_max_clock_rate(&tag).is_err());

    let mut resp = tag;
    resp[1] = MBOX_RESPONSE_BIT;
    resp[4] = MBOX_RESPONSE_BIT | 8;
    resp[6] = ARM_TURBO_CLOCK_HZ;
    assert!(mailbox_response_ok(&resp));
    assert!(tag_response_ok(&resp));
    assert_eq!(tag_response_length(&resp), Ok(8));
    assert_eq!(parse_get_max_clock_rate(&resp), Ok(1_500_000_000));

    let mut failed = resp;
    failed[4] = 8;
    assert!(!tag_response_ok(&failed));
    assert!(parse_get_max_clock_rate(&failed).is_err());

    let mut wrong = resp;
    wrong[2] = MBOX_TAG_SET_CLOCK_RATE;
    assert!(parse_get_max_clock_rate(&wrong).is_err());
    assert!(parse_get_max_clock_rate(&resp[..6]).is_err());
}

#[test]
fn mailbox_set_clock_rate_boost_tag_encode_decode() {
    assert_eq!(ARM_CLOCK_ID, 3);
    assert_eq!(ARM_BOOT_CLOCK_HZ, 600_000_000);
    assert_eq!(ARM_TURBO_CLOCK_HZ, 1_500_000_000);
    let tag = build_set_clock_rate_tag(ARM_CLOCK_ID, ARM_TURBO_CLOCK_HZ, false);
    assert_eq!(tag, [32, 0, 0x0003_8002, 12, 12, 3, 1_500_000_000, 0]);
    assert_eq!(MBOX_TAG_SET_CLOCK_RATE, 0x0003_8002);
    assert_eq!(tag, build_arm_clock_boost_tag());

    let skipped = build_set_clock_rate_tag(ARM_CLOCK_ID, ARM_TURBO_CLOCK_HZ, true);
    assert_eq!(skipped[7], 1);

    let mut resp = tag;
    resp[1] = MBOX_RESPONSE_BIT;
    resp[4] = MBOX_RESPONSE_BIT | 12;
    resp[6] = ARM_TURBO_CLOCK_HZ;
    assert!(tag_response_ok(&resp));
    assert_eq!(tag_response_length(&resp), Ok(12));
    assert_eq!(parse_set_clock_rate(&resp), Ok(1_500_000_000));

    let mut failed = resp;
    failed[1] = 0;
    assert!(!mailbox_response_ok(&failed));
    assert!(parse_set_clock_rate(&failed).is_err());
}

#[test]
fn mailbox_get_temperature_tag_encode_decode() {
    let tag = build_get_temperature_tag(TEMPERATURE_SENSOR_SOC);
    assert_eq!(tag, [28, 0, 0x0003_0006, 8, 4, 0, 0]);
    assert_eq!(MBOX_TAG_GET_TEMPERATURE, 0x0003_0006);
    assert!(parse_get_temperature(&tag).is_err());

    let mut resp = tag;
    resp[1] = MBOX_RESPONSE_BIT;
    resp[4] = MBOX_RESPONSE_BIT | 8;
    resp[6] = 42_500;
    assert!(tag_response_ok(&resp));
    assert_eq!(parse_get_temperature(&resp), Ok(42_500));
    assert_eq!(parse_get_temperature_raw(&resp), Ok(42_500));

    resp[6] = (-5_000i32) as u32;
    assert_eq!(parse_get_temperature(&resp), Ok(-5_000));
    assert_eq!(parse_get_temperature_raw(&resp), Ok(0xFFFF_EC78));

    let mut failed = resp;
    failed[4] = 8;
    assert!(parse_get_temperature(&failed).is_err());
    assert!(parse_get_temperature_raw(&failed).is_err());
}
