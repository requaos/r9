use std::collections::{HashMap, VecDeque};

use crate::phy_yt8531::{
    BMCR, BMCR_ANENABLE, BMCR_ANRESTART, BMCR_RESET, BMSR, BMSR_ANEGCOMPLETE, BMSR_LSTATUS,
    CHIP_CONFIG_REG, CHIP_CONFIG_RXC_DLY_2NS, EXT_ADDR_REG, EXT_DATA_REG, LinkSpeed, LinkState,
    MdioBus, PHY_ADDR_YT8531, PHY_STATUS, PHY_STATUS_FULL_DUPLEX, PHYSID1, PHYSID2,
    RGMII_CONFIG1_REG, RESET_POLL_LIMIT, RgmiiConfig, SLEEP_CONTROL1_AUTO_SLEEP_BIT,
    SLEEP_CONTROL1_REG, Yt8531, YT8531_ID, delay_step, probe_phy, restart_autoneg_phy,
    soft_reset_phy, decode_link,
};
use crate::Result;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(u8, u8),
    Write(u8, u8, u16),
    Delay(u32),
}

struct MockMdio {
    regs: [u16; 32],
    ext: HashMap<u16, u16>,
    ext_addr: u16,
    bmsr_script: VecDeque<u16>,
    reset_stuck: bool,
    log: Vec<Op>,
}

impl MockMdio {
    fn new() -> Self {
        Self {
            regs: [0; 32],
            ext: HashMap::new(),
            ext_addr: 0,
            bmsr_script: VecDeque::new(),
            reset_stuck: false,
            log: Vec::new(),
        }
    }

    fn set_ext(&mut self, reg: u16, val: u16) {
        self.ext.insert(reg, val);
    }

    fn ext(&self, reg: u16) -> u16 {
        self.ext.get(&reg).copied().unwrap_or(0)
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

impl MdioBus for MockMdio {
    fn read(&mut self, phy_addr: u8, reg: u8) -> Result<u16> {
        self.log.push(Op::Read(phy_addr, reg));
        if reg == BMSR && let Some(v) = self.bmsr_script.pop_front() {
            return Ok(v);
        }
        if reg == EXT_DATA_REG {
            return Ok(self.ext(self.ext_addr));
        }
        Ok(self.regs[usize::from(reg) & 0x1F])
    }

    fn write(&mut self, phy_addr: u8, reg: u8, val: u16) -> Result<()> {
        self.log.push(Op::Write(phy_addr, reg, val));
        match reg {
            EXT_ADDR_REG => self.ext_addr = val,
            EXT_DATA_REG => {
                self.ext.insert(self.ext_addr, val);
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
    let mut m = mock_with_id(YT8531_ID);
    assert_eq!(probe_phy(&mut m, PHY_ADDR_YT8531), Ok(YT8531_ID));
    assert_eq!(
        m.log,
        vec![
            Op::Read(PHY_ADDR_YT8531, PHYSID1),
            Op::Read(PHY_ADDR_YT8531, PHYSID2),
        ]
    );

    // Low nibble is masked off.
    let mut m2 = mock_with_id((YT8531_ID & !0xF) | 0x5);
    assert_eq!(probe_phy(&mut m2, PHY_ADDR_YT8531), Ok((YT8531_ID & !0xF) | 0x5));
}

#[test]
fn probe_id_mismatch() {
    let mut m = mock_with_id(0x4F51_E92A);
    assert!(probe_phy(&mut m, PHY_ADDR_YT8531).is_err());
    assert_eq!(
        m.log,
        vec![
            Op::Read(PHY_ADDR_YT8531, PHYSID1),
            Op::Read(PHY_ADDR_YT8531, PHYSID2),
        ]
    );
}

#[test]
fn soft_reset_succeeds() {
    let mut m = MockMdio::new();
    assert_eq!(soft_reset_phy(&mut m, PHY_ADDR_YT8531), Ok(()));
    assert_eq!(
        m.log,
        vec![
            Op::Write(PHY_ADDR_YT8531, BMCR, BMCR_RESET),
            Op::Delay(100),
            Op::Read(PHY_ADDR_YT8531, BMCR),
        ]
    );
}

#[test]
fn soft_reset_bounded_timeout() {
    let mut m = MockMdio::new();
    m.regs[usize::from(BMCR)] = BMCR_RESET;
    m.reset_stuck = true;
    assert!(soft_reset_phy(&mut m, PHY_ADDR_YT8531).is_err());
    assert_eq!(m.reads_of(BMCR), RESET_POLL_LIMIT as usize);
}

#[test]
fn autoneg_restart_preserves_bmcr_bits() {
    let mut m = MockMdio::new();
    m.regs[usize::from(BMCR)] = 0x2140;
    assert_eq!(restart_autoneg_phy(&mut m, PHY_ADDR_YT8531), Ok(()));
    let want = 0x2140 | BMCR_ANENABLE | BMCR_ANRESTART;
    assert_eq!(
        m.log,
        vec![
            Op::Read(PHY_ADDR_YT8531, BMCR),
            Op::Write(PHY_ADDR_YT8531, BMCR, want),
        ]
    );
    assert_eq!(m.regs[usize::from(BMCR)], want);
}

#[test]
fn decode_speeds_and_duplex() {
    let cases = [
        (0u16, LinkSpeed::Speed10, false),
        (PHY_STATUS_FULL_DUPLEX, LinkSpeed::Speed10, true),
        (1 << 14, LinkSpeed::Speed100, false),
        ((1 << 14) | PHY_STATUS_FULL_DUPLEX, LinkSpeed::Speed100, true),
        (2 << 14, LinkSpeed::Speed1000, false),
        ((2 << 14) | PHY_STATUS_FULL_DUPLEX, LinkSpeed::Speed1000, true),
        (3 << 14, LinkSpeed::Unknown, false),
    ];
    for (status, speed, full_duplex) in cases {
        let st = decode_link(BMSR_LSTATUS, status);
        assert_eq!(st, LinkState { up: true, speed, full_duplex });
    }
    let down = decode_link(0, (2 << 14) | PHY_STATUS_FULL_DUPLEX);
    assert_eq!(
        down,
        LinkState { up: false, speed: LinkSpeed::Unknown, full_duplex: false }
    );
}

#[test]
fn link_state_reads_bmsr_and_phy_status() {
    let mut m = MockMdio::new();
    m.regs[usize::from(BMSR)] = BMSR_LSTATUS;
    m.regs[usize::from(PHY_STATUS)] = (2 << 14) | PHY_STATUS_FULL_DUPLEX;
    let mut drv = Yt8531::new(m, PHY_ADDR_YT8531);
    assert_eq!(
        drv.link_state(),
        Ok(LinkState { up: true, speed: LinkSpeed::Speed1000, full_duplex: true })
    );
    assert_eq!(
        drv.into_inner().log,
        vec![
            Op::Read(PHY_ADDR_YT8531, BMSR),
            Op::Read(PHY_ADDR_YT8531, PHY_STATUS),
        ]
    );
}

#[test]
fn wait_autoneg_polls_then_decodes() {
    let mut m = MockMdio::new();
    m.regs[usize::from(BMSR)] = BMSR_LSTATUS;
    m.regs[usize::from(PHY_STATUS)] = (1 << 14) | PHY_STATUS_FULL_DUPLEX;
    m.bmsr_script.push_back(0);
    m.bmsr_script.push_back(BMSR_ANEGCOMPLETE | BMSR_LSTATUS);
    let mut drv = Yt8531::new(m, PHY_ADDR_YT8531);
    assert_eq!(
        drv.wait_autoneg(4),
        Ok(LinkState { up: true, speed: LinkSpeed::Speed100, full_duplex: true })
    );
    let m = drv.into_inner();
    assert_eq!(m.reads_of(BMSR), 3);
    assert!(m.log.contains(&Op::Delay(1000)));
}

#[test]
fn wait_link_times_out() {
    let mut drv = Yt8531::new(MockMdio::new(), PHY_ADDR_YT8531);
    assert!(drv.wait_link(3).is_err());
    let m = drv.into_inner();
    assert_eq!(m.reads_of(BMSR), 3);
    assert_eq!(m.log.iter().filter(|op| matches!(op, Op::Delay(_))).count(), 3);
}

#[test]
fn ext_read_order() {
    let mut m = MockMdio::new();
    m.set_ext(0xA003, 0x1234);
    let mut drv = Yt8531::new(m, PHY_ADDR_YT8531);
    assert_eq!(drv.read_ext(0xA003), Ok(0x1234));
    assert_eq!(
        drv.into_inner().log,
        vec![
            Op::Write(PHY_ADDR_YT8531, EXT_ADDR_REG, 0xA003),
            Op::Read(PHY_ADDR_YT8531, EXT_DATA_REG),
        ]
    );
}

#[test]
fn ext_write_order() {
    let mut drv = Yt8531::new(MockMdio::new(), PHY_ADDR_YT8531);
    assert_eq!(drv.write_ext(0x0027, 0x00AB), Ok(()));
    let m = drv.into_inner();
    assert_eq!(m.ext(0x0027), 0x00AB);
    assert_eq!(
        m.log,
        vec![
            Op::Write(PHY_ADDR_YT8531, EXT_ADDR_REG, 0x0027),
            Op::Write(PHY_ADDR_YT8531, EXT_DATA_REG, 0x00AB),
        ]
    );
}

#[test]
fn disable_auto_sleep_preserves_other_bits() {
    let mut m = MockMdio::new();
    m.set_ext(SLEEP_CONTROL1_REG, 0x74FF);
    let mut drv = Yt8531::new(m, PHY_ADDR_YT8531);
    assert_eq!(drv.disable_auto_sleep(), Ok(()));
    let m = drv.into_inner();
    assert_eq!(m.ext(SLEEP_CONTROL1_REG), 0x74FF & !SLEEP_CONTROL1_AUTO_SLEEP_BIT);
    assert_eq!(m.ext(SLEEP_CONTROL1_REG), 0x74FF & !0x0100);
    assert_eq!(
        m.log,
        vec![
            Op::Write(PHY_ADDR_YT8531, EXT_ADDR_REG, SLEEP_CONTROL1_REG),
            Op::Read(PHY_ADDR_YT8531, EXT_DATA_REG),
            Op::Write(PHY_ADDR_YT8531, EXT_ADDR_REG, SLEEP_CONTROL1_REG),
            Op::Write(PHY_ADDR_YT8531, EXT_DATA_REG, 0x74FF & !SLEEP_CONTROL1_AUTO_SLEEP_BIT),
        ]
    );
}

#[test]
fn rgmii_delay_step_quantization() {
    assert_eq!(delay_step(0), 0);
    assert_eq!(delay_step(74), 0);
    assert_eq!(delay_step(75), 1);
    assert_eq!(delay_step(150), 1);
    assert_eq!(delay_step(250), 2);
    assert_eq!(delay_step(2250), 15);
    assert_eq!(delay_step(u16::MAX), 15);
}

#[test]
fn orange_pi_5_rgmii_rxid_config() {
    let mut m = MockMdio::new();
    m.set_ext(CHIP_CONFIG_REG, 0x0001);
    m.set_ext(RGMII_CONFIG1_REG, 0x0F33);
    let mut drv = Yt8531::new(m, PHY_ADDR_YT8531);
    let cfg = RgmiiConfig::orange_pi_5_rgmii_rxid();
    assert_eq!(cfg.tx_step(), 0);
    assert_eq!(cfg.rx_step(), 0);
    assert_eq!(drv.configure_rgmii(cfg), Ok(()));
    let m = drv.into_inner();
    let chip_want = 0x0001 | CHIP_CONFIG_RXC_DLY_2NS;
    assert_eq!(m.ext(CHIP_CONFIG_REG), chip_want);
    assert_eq!(m.ext(RGMII_CONFIG1_REG), 0x0F00);
    assert_eq!(
        m.log,
        vec![
            Op::Write(PHY_ADDR_YT8531, EXT_ADDR_REG, CHIP_CONFIG_REG),
            Op::Read(PHY_ADDR_YT8531, EXT_DATA_REG),
            Op::Write(PHY_ADDR_YT8531, EXT_ADDR_REG, CHIP_CONFIG_REG),
            Op::Write(PHY_ADDR_YT8531, EXT_DATA_REG, chip_want),
            Op::Write(PHY_ADDR_YT8531, EXT_ADDR_REG, RGMII_CONFIG1_REG),
            Op::Read(PHY_ADDR_YT8531, EXT_DATA_REG),
            Op::Write(PHY_ADDR_YT8531, EXT_ADDR_REG, RGMII_CONFIG1_REG),
            Op::Write(PHY_ADDR_YT8531, EXT_DATA_REG, 0x0F00),
        ]
    );
}

#[test]
fn orange_pi_rv2_rgmii_id_configs() {
    let mut m = MockMdio::new();
    m.set_ext(CHIP_CONFIG_REG, 0);
    m.set_ext(RGMII_CONFIG1_REG, 0);
    let mut drv = Yt8531::new(m, PHY_ADDR_YT8531);
    let cfg = RgmiiConfig::orange_pi_rv2_rgmii_id();
    assert_eq!(drv.configure_rgmii(cfg), Ok(()));
    let m = drv.into_inner();
    assert_eq!(m.ext(CHIP_CONFIG_REG), CHIP_CONFIG_RXC_DLY_2NS);
    assert_eq!(m.ext(RGMII_CONFIG1_REG), 0x0000);

    let mut m = MockMdio::new();
    m.set_ext(CHIP_CONFIG_REG, 0);
    m.set_ext(RGMII_CONFIG1_REG, 0x00F3);
    let mut drv = Yt8531::new(m, PHY_ADDR_YT8531);
    let cfg = RgmiiConfig::orange_pi_rv2_eth1_rgmii_id();
    assert_eq!(cfg.tx_delay_ps, 250);
    assert_eq!(cfg.tx_step(), 2);
    assert_eq!(drv.configure_rgmii(cfg), Ok(()));
    let m = drv.into_inner();
    assert_eq!(m.ext(CHIP_CONFIG_REG), CHIP_CONFIG_RXC_DLY_2NS);
    assert_eq!(m.ext(RGMII_CONFIG1_REG), 0x0002);
    assert!(m.log.contains(&Op::Write(
        PHY_ADDR_YT8531,
        EXT_DATA_REG,
        0x0002
    )));
}
