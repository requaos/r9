use core::cell::RefCell;
use std::collections::BTreeMap;

use crate::rk3588_soc::*;

#[derive(Default)]
struct MockMmio {
    regs: RefCell<BTreeMap<usize, u32>>,
    log: RefCell<Vec<(usize, u32)>>,
}

impl MockMmio {
    fn new() -> Self {
        Self::default()
    }

    fn set(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn writes(&self) -> Vec<(usize, u32)> {
        self.log.borrow().clone()
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
    }
}

impl Mmio32 for MockMmio {
    fn read32(&self, off: usize) -> u32 {
        *self.regs.borrow().get(&off).unwrap_or(&0)
    }

    fn write32(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
        self.log.borrow_mut().push((off, val));
    }
}

#[test]
fn gpio_pin_index_maps_board_pins() {
    assert_eq!(gpio_pin_index(2, 5), Ok(21));
    assert_eq!(gpio_pin_index(3, 1), Ok(25));
    assert_eq!(gpio_pin_index(1, 2), Ok(10));
    assert_eq!(gpio_pin_index(1, 5), Ok(13));
    assert_eq!(GPIO_PCIE_3V3_EN.index(), Ok(21));
    assert_eq!(GPIO_PCIE_PERST.index(), Ok(25));
    assert_eq!(GPIO_PHY_RESET.index(), Ok(10));
    assert_eq!(GPIO_SD_POWER.index(), Ok(13));
    assert!(gpio_pin_index(4, 0).is_err());
    assert!(gpio_pin_index(0, 8).is_err());
    assert_eq!(gpio_bank_base(0), Ok(0xFD8A_0000));
    assert_eq!(gpio_bank_base(3), Ok(0xFEC4_0000));
    assert_eq!(gpio_bank_base(4), Ok(0xFEC5_0000));
    assert!(gpio_bank_base(5).is_err());
}

#[test]
fn gpio_low_half_write_mask() {
    let mmio = MockMmio::new();
    let gpio = GpioV2::new(&mmio);

    gpio.set_level(1, 5, Level::High).unwrap();
    gpio.set_direction(1, 5, Direction::Output).unwrap();
    assert_eq!(mmio.writes(), vec![(0x00, 0x2000_2000), (0x08, 0x2000_2000)]);

    mmio.clear_log();
    gpio.set_level(1, 5, Level::Low).unwrap();
    gpio.set_direction(1, 5, Direction::Input).unwrap();
    assert_eq!(mmio.writes(), vec![(0x00, 0x2000_0000), (0x08, 0x2000_0000)]);
    assert_eq!(gpio.read_direction(1, 5), Ok(Direction::Input));
}

#[test]
fn gpio_high_half_write_mask_and_ext_port() {
    let mmio = MockMmio::new();
    let gpio = GpioV2::new(&mmio);

    gpio.set_level(2, 5, Level::High).unwrap();
    gpio.set_direction(2, 5, Direction::Output).unwrap();
    assert_eq!(mmio.writes(), vec![(0x04, 0x0020_0020), (0x0C, 0x0020_0020)]);
    assert_eq!(gpio.read_direction(2, 5), Ok(Direction::Output));

    mmio.set(0x70, 1 << 21);
    assert_eq!(gpio.read_level(2, 5), Ok(Level::High));
    mmio.set(0x70, 1 << 5);
    assert_eq!(gpio.read_level(2, 5), Ok(Level::Low));
    assert_eq!(gpio.read_level(0, 5), Ok(Level::High));
}

#[test]
fn gpio_drive_respects_pin_polarity() {
    let mmio = MockMmio::new();
    let gpio = GpioV2::new(&mmio);

    gpio.drive(GPIO_SD_POWER, true).unwrap();
    assert_eq!(mmio.writes(), vec![(0x00, 0x2000_0000), (0x08, 0x2000_2000)]);

    mmio.clear_log();
    gpio.drive(GPIO_PCIE_PERST, true).unwrap();
    assert_eq!(mmio.writes(), vec![(0x04, 0x0200_0200), (0x0C, 0x0200_0200)]);
}

#[test]
fn pcie_rc_init_link_up_and_intx() {
    let mmio = MockMmio::new();
    let pcie = PcieApb::new(&mmio);

    pcie.init_rc();
    assert_eq!(
        mmio.writes(),
        vec![(0x180, 0x0010_0010), (0x00, 0x00F0_0040), (0x2C, 0x3001_1000)]
    );

    mmio.clear_log();
    pcie.enable_ltssm();
    pcie.disable_ltssm();
    assert_eq!(
        mmio.writes(),
        vec![(0x00, 0x0004_0004), (0x00, 0x0004_0000)]
    );

    mmio.set(0x300, 0x0002_0000);
    assert!(!pcie.link_up());
    mmio.set(0x300, 0x0003_003F);
    assert!(pcie.link_up());

    mmio.set(0x08, 0x05);
    assert_eq!(pcie.intx_status(), 0x05);
    mmio.set(0x08, 0xF0);
    assert_eq!(pcie.intx_status(), 0x00);

    mmio.clear_log();
    pcie.mask_intx(2).unwrap();
    pcie.unmask_intx(2).unwrap();
    pcie.mask_intx(0).unwrap();
    pcie.unmask_intx(0).unwrap();
    assert_eq!(
        mmio.writes(),
        vec![
            (0x1C, 0x0004_0004),
            (0x1C, 0x0004_0000),
            (0x1C, 0x0001_0001),
            (0x1C, 0x0001_0000),
        ]
    );
    assert!(pcie.mask_intx(4).is_err());
    assert!(pcie.unmask_intx(4).is_err());
}

#[test]
fn combphy_pcie_100mhz_sequence() {
    let phy = MockMmio::new();
    let grf = MockMmio::new();
    phy.set(0x64, 0x0000_0001);
    phy.set(0x80, 0x0000_0003);
    phy.set(0x7C, 0x0000_000F);

    let combphy = CombPhy::new(&phy, &grf);
    combphy.init_pcie_100mhz();

    assert_eq!(
        grf.writes(),
        vec![
            (0x00, 0xFFFF_1000),
            (0x04, 0xFFFF_0000),
            (0x08, 0xFFFF_0101),
            (0x0C, 0xFFFF_0200),
            (0x04, 0x6000_4000),
        ]
    );
    assert_eq!(
        phy.writes(),
        vec![
            (0x64, 0x0000_0021),
            (0x80, 0x0000_0013),
            (0x2C, 0x0000_0004),
            (0x6C, 0x0000_004C),
            (0x28, 0x0000_00F0),
            (0x7C, 0x0000_001F),
        ]
    );
}

#[test]
fn gmac1_rgmii_mode_and_clock_encoding() {
    let sys_grf = MockMmio::new();
    let php_grf = MockMmio::new();
    let gmac = Gmac1Grf::new(&sys_grf, &php_grf);

    gmac.set_rgmii_mode();
    assert_eq!(php_grf.writes(), vec![(0x0008, 0x0E00_0200)]);

    php_grf.clear_log();
    gmac.set_clock_output(true);
    assert_eq!(php_grf.writes(), vec![(0x0070, 0x0200_0200)]);
    php_grf.clear_log();
    gmac.set_clock_output(false);
    assert_eq!(php_grf.writes(), vec![(0x0070, 0x0200_0000)]);

    php_grf.clear_log();
    gmac.set_rgmii_speed(1000).unwrap();
    gmac.set_rgmii_speed(100).unwrap();
    gmac.set_rgmii_speed(10).unwrap();
    assert_eq!(
        php_grf.writes(),
        vec![
            (0x0070, 0x0180_0000),
            (0x0070, 0x0180_0180),
            (0x0070, 0x0180_0100),
        ]
    );
    assert!(gmac.set_rgmii_speed(2500).is_err());
}

#[test]
fn gmac1_rgmii_delay_encoding() {
    let sys_grf = MockMmio::new();
    let php_grf = MockMmio::new();
    let gmac = Gmac1Grf::new(&sys_grf, &php_grf);

    gmac.set_delay_lines(0x42, 0);
    assert_eq!(
        sys_grf.writes(),
        vec![(0x031C, 0x0030_0030), (0x0324, 0xFFFF_0042)]
    );

    sys_grf.clear_log();
    gmac.set_delay_lines(0x42, 0x10);
    assert_eq!(
        sys_grf.writes(),
        vec![(0x031C, 0x0030_0030), (0x0324, 0xFFFF_1042)]
    );

    sys_grf.clear_log();
    php_grf.clear_log();
    gmac.init_rgmii(GMAC1_TX_DELAY, 0, true).unwrap();
    assert_eq!(
        php_grf.writes(),
        vec![
            (0x0008, 0x0E00_0200),
            (0x0070, 0x0200_0200),
            (0x0070, 0x0180_0000),
        ]
    );
    assert_eq!(
        sys_grf.writes(),
        vec![(0x031C, 0x0030_0030), (0x0324, 0xFFFF_0042)]
    );
}
