//! Mock MMIO tests for the SpacemiT K1 SoC glue module.

use std::cell::RefCell;
use std::collections::BTreeMap;

use crate::k1_soc::*;

#[derive(Debug, Clone, PartialEq, Eq)]
enum Op {
    Read(usize),
    Write(usize, u32),
}

struct MockMmio {
    regs: RefCell<BTreeMap<usize, u32>>,
    log: RefCell<Vec<Op>>,
}

impl MockMmio {
    fn new() -> Self {
        Self { regs: RefCell::new(BTreeMap::new()), log: RefCell::new(Vec::new()) }
    }

    fn set(&self, off: usize, val: u32) {
        self.regs.borrow_mut().insert(off, val);
    }

    fn get(&self, off: usize) -> u32 {
        self.regs.borrow().get(&off).copied().unwrap_or(0)
    }

    fn log(&self) -> Vec<Op> {
        self.log.borrow().clone()
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
    }
}

impl Mmio32 for MockMmio {
    fn read32(&self, off: usize) -> u32 {
        self.log.borrow_mut().push(Op::Read(off));
        self.get(off)
    }

    fn write32(&self, off: usize, val: u32) {
        self.log.borrow_mut().push(Op::Write(off, val));
        self.regs.borrow_mut().insert(off, val);
    }
}

// ---------------------------------------------------------------------------
// GPIO
// ---------------------------------------------------------------------------

#[test]
fn gpio_bank_offsets_are_exact() {
    assert_eq!(GPIO_BANK_OFFSETS, [0x00, 0x04, 0x08, 0x100]);
    for (bank, off) in [(0, 0x00), (1, 0x04), (2, 0x08), (3, 0x100)] {
        assert_eq!(bank_base_off(bank).unwrap(), off);
    }
    assert!(bank_base_off(4).is_err());
    assert_eq!(pin_reg_off(0, GPIO_GPDR).unwrap(), 0x0C);
    assert_eq!(pin_reg_off(32, GPIO_GPDR).unwrap(), 0x04 + 0x0C);
    assert_eq!(pin_reg_off(64, GPIO_GPDR).unwrap(), 0x08 + 0x0C);
    assert_eq!(pin_reg_off(96, GPIO_GPDR).unwrap(), 0x10C);
    assert_eq!(pin_reg_off(127, GPIO_GPDR).unwrap(), 0x10C);
    assert!(pin_reg_off(128, GPIO_GPDR).is_err());
}

#[test]
fn gpio_bank3_board_pins_hit_bank3_window() {
    let io = MockMmio::new();
    let gpio = K1Gpio::new(&io);
    let pins = [(96usize, 0u32), (110, 14), (115, 19), (116, 20), (123, 27)];
    for (pin, bit) in pins {
        let mask = 1u32 << bit;
        io.set(0x10C, 0x0000_00F0);
        io.clear_log();
        gpio.set_output(pin, true).unwrap();
        assert_eq!(io.get(0x10C), 0x0000_00F0 | mask);
        assert_eq!(io.get(0x118), mask);
        for op in io.log() {
            if let Op::Write(off, _) = op {
                assert!(off == 0x10C || off == 0x118, "unexpected bank3 write {off:#x}");
            }
        }

        io.set(0x124, 0);
        io.clear_log();
        gpio.set_output(pin, false).unwrap();
        assert_eq!(io.get(0x124), mask);
        for op in io.log() {
            if let Op::Write(off, _) = op {
                assert!(off == 0x10C || off == 0x124, "unexpected bank3 write {off:#x}");
            }
        }
    }

    io.set(0x100, 1 << 27);
    assert!(gpio.read_pin(123).unwrap());
    assert!(!gpio.read_pin(116).unwrap());
    io.set(0x100, 0);
    assert!(!gpio.read_pin(123).unwrap());
}

#[test]
fn gpio_input_read_and_irq_disable() {
    let io = MockMmio::new();
    let gpio = K1Gpio::new(&io);

    io.set(0x10C, 0xFFFF_FFFF);
    gpio.set_input(116).unwrap();
    let expected = !(1u32 << 20);
    assert_eq!(io.get(0x10C), expected);
    assert_eq!(io.log().first(), Some(&Op::Read(0x10C)));
    assert_eq!(io.log().last(), Some(&Op::Write(0x10C, expected)));

    io.clear_log();
    assert!(gpio.set_output(128, true).is_err());
    assert!(gpio.set_input(128).is_err());
    assert!(gpio.read_pin(128).is_err());
    assert!(io.log().is_empty());

    gpio.disable_all_irqs();
    let log = io.log();
    assert_eq!(log.len(), 8);
    for base in GPIO_BANK_OFFSETS {
        assert!(log.contains(&Op::Write(base + GPIO_GAPMASK, 0)));
        assert!(log.contains(&Op::Write(base + GPIO_GEDR, u32::MAX)));
    }
    assert_eq!(GPIO_GPLR, 0x00);
    assert_eq!(GPIO_GPSR, 0x18);
    assert_eq!(GPIO_GPCR, 0x24);
    assert_eq!(GPIO_GSDR, 0x54);
    assert_eq!(GPIO_GCDR, 0x60);
}

// ---------------------------------------------------------------------------
// PCIe APMU + link
// ---------------------------------------------------------------------------

#[test]
fn pcie_apmu_and_link_sequence() {
    for (port, apmu_off, link_base, phy_base) in [
        (PciePort::Pcie1, 0x3D4, 0xC0C2_0000, 0xC0C1_0000),
        (PciePort::Pcie2, 0x3DC, 0xC0D2_0000, 0xC0D1_0000),
    ] {
        assert_eq!(port.apmu_off(), apmu_off);
        assert_eq!(port.link_base(), link_base);
        assert_eq!(port.phy_base(), phy_base);
    }
    assert_eq!(APMU_BASE, 0xD428_2800);

    let apmu = MockMmio::new();
    let link = MockMmio::new();
    let pcie = K1Pcie::new(&apmu, &link, PciePort::Pcie1);

    apmu.set(0x3D4 + PCIE_CONTROL_LOGIC, 0xA5A5_0002);
    pcie.soft_reset().unwrap();
    assert_eq!(
        apmu.log(),
        vec![
            Op::Read(0x3D8),
            Op::Write(0x3D8, 0xA5A5_0003),
            Op::Read(0x3D8),
            Op::Write(0x3D8, 0xA5A5_0002),
        ]
    );

    apmu.set(0x3D4, 0x0000_0001);
    pcie.set_rc_mode().unwrap();
    assert_eq!(apmu.get(0x3D4), 0x0000_0001 | DEVICE_TYPE_RC | PCIE_AUX_PWR_DET);
    assert_eq!(DEVICE_TYPE_RC, 1 << 31);
    assert_eq!(PCIE_AUX_PWR_DET, 1 << 9);

    pcie.assert_perst().unwrap();
    assert_eq!(apmu.get(0x3D4) & PCIE_RC_PERST, 0);
    pcie.deassert_perst().unwrap();
    assert_eq!(apmu.get(0x3D4) & PCIE_RC_PERST, PCIE_RC_PERST);

    apmu.set(0x3D4, DEVICE_TYPE_RC | PCIE_AUX_PWR_DET | PCIE_RC_PERST | APP_HOLD_PHY_RST);
    link.set(K1_PHY_AHB_IRQ_EN, 0x10);
    pcie.start_link().unwrap();
    let v = apmu.get(0x3D4);
    assert_eq!(v & LTSSM_EN, LTSSM_EN);
    assert_eq!(v & APP_HOLD_PHY_RST, 0);
    assert_eq!(link.get(K1_PHY_AHB_IRQ_EN), 0x10 | PCIE_INTERRUPT_EN);
    assert_eq!(LTSSM_EN, 1 << 6);
    assert_eq!(APP_HOLD_PHY_RST, 1 << 30);

    link.set(INTR_ENABLE, 0x8);
    pcie.enable_msi_irq().unwrap();
    assert_eq!(link.get(INTR_ENABLE), 0x8 | MSI_CTRL_INT);
    pcie.disable_msi_irq().unwrap();
    assert_eq!(link.get(INTR_ENABLE), 0x8);
    assert_eq!(INTR_ENABLE, 0x14);
    assert_eq!(MSI_CTRL_INT, 1 << 11);

    pcie.stop_link().unwrap();
    assert_eq!(apmu.get(0x3D4) & LTSSM_EN, 0);
    assert_eq!(link.get(K1_PHY_AHB_IRQ_EN), 0x10);

    let apmu2 = MockMmio::new();
    let link2 = MockMmio::new();
    let pcie2 = K1Pcie::new(&apmu2, &link2, PciePort::Pcie2);
    pcie2.set_rc_mode().unwrap();
    assert_eq!(apmu2.get(0x3DC), DEVICE_TYPE_RC | PCIE_AUX_PWR_DET);
    assert_eq!(apmu2.get(0x3D4), 0);

    link2.set(K1_PHY_AHB_IRQ_EN, 0);
    pcie2.start_link().unwrap();
    assert_eq!(link2.get(K1_PHY_AHB_IRQ_EN), PCIE_INTERRUPT_EN);
    assert_eq!(apmu2.get(0x3DC) & LTSSM_EN, LTSSM_EN);
}

#[test]
fn pcie_is_link_up_requires_both_smlh_and_rdlh() {
    let apmu = MockMmio::new();
    let link = MockMmio::new();
    let pcie = K1Pcie::new(&apmu, &link, PciePort::Pcie2);

    link.set(K1_PHY_AHB_LINK_STS, 0);
    assert!(!pcie.is_link_up().unwrap());
    link.set(K1_PHY_AHB_LINK_STS, SMLH_LINK_UP);
    assert!(!pcie.is_link_up().unwrap());
    link.set(K1_PHY_AHB_LINK_STS, RDLH_LINK_UP);
    assert!(!pcie.is_link_up().unwrap());
    link.set(K1_PHY_AHB_LINK_STS, SMLH_LINK_UP | RDLH_LINK_UP);
    assert!(pcie.is_link_up().unwrap());

    link.clear_log();
    assert!(pcie.is_link_up().unwrap());
    assert_eq!(link.log(), vec![Op::Read(K1_PHY_AHB_LINK_STS)]);
    assert_eq!(SMLH_LINK_UP, 1 << 1);
    assert_eq!(RDLH_LINK_UP, 1 << 12);
    assert_eq!(K1_PHY_AHB_LINK_STS, 0x04);
}

// ---------------------------------------------------------------------------
// Combo PHY + PCIe PHY
// ---------------------------------------------------------------------------

#[test]
fn combo_phy_rterm_mode_select_and_calibration_timeout() {
    assert_eq!(RtermValues::from_rcal(u32::MAX), RtermValues { rx: 0xF, tx: 0xF });
    let rcal = (0xA << 4) | 0x5 | R_TUNE_DONE | (1 << 20);
    assert_eq!(RtermValues::from_rcal(rcal), RtermValues { rx: 0x5, tx: 0xA });
    assert_eq!(R_TUNE_DONE, 1 << 10);
    assert_eq!(PCIE_RCAL_RESULT, 0x84);
    assert_eq!(COMBO_PHY_BASE, 0xC0B1_0000);

    let combo = MockMmio::new();
    let apmu = MockMmio::new();
    let phy = K1ComboPhy::new(&combo, &apmu);

    combo.set(PCIE_RCAL_RESULT, rcal);
    let r = phy.calibrate().unwrap();
    assert_eq!(r, RtermValues { rx: 0x5, tx: 0xA });
    assert_eq!(combo.log(), vec![Op::Read(PCIE_RCAL_RESULT)]);

    let combo_empty = MockMmio::new();
    let phy_timeout = K1ComboPhy::new(&combo_empty, &apmu);
    assert!(phy_timeout.calibrate().is_err());
    assert_eq!(combo_empty.log().len(), POLL_LIMIT);
    assert_eq!(combo_empty.log()[0], Op::Read(PCIE_RCAL_RESULT));
    assert!(phy_timeout.calibrate_with_limit(0).is_err());
    assert!(phy_timeout.calibrate_with_limit(3).is_err());
    assert_eq!(combo_empty.log().len(), POLL_LIMIT + 3);

    apmu.set(PMUA_USB_PHY_CTRL0, 0x1);
    phy.select_mode(false).unwrap();
    assert_eq!(apmu.get(PMUA_USB_PHY_CTRL0), 0x1);
    phy.select_mode(true).unwrap();
    assert_eq!(apmu.get(PMUA_USB_PHY_CTRL0), 0x1 | COMBO_PHY_SEL);
    assert_eq!(COMBO_PHY_SEL, 1 << 3);
    assert_eq!(PMUA_USB_PHY_CTRL0, 0x110);

    apmu.clear_log();
    phy.select_mode(false).unwrap();
    assert_eq!(
        apmu.log(),
        vec![Op::Read(PMUA_USB_PHY_CTRL0), Op::Write(PMUA_USB_PHY_CTRL0, 0x1)]
    );
}

#[test]
fn pcie_phy_two_lane_init_and_register_fields() {
    assert_eq!(PHY_LANE_OFFSET, 0x400);
    assert_eq!(lane_reg_offset(0, PCIE_RX_REG1).unwrap(), 0x50);
    assert_eq!(lane_reg_offset(1, PCIE_RX_REG1).unwrap(), 0x450);
    assert_eq!(lane_reg_offset(1, PCIE_TX_REG1).unwrap(), 0x464);
    assert!(lane_reg_offset(2, 0).is_err());
    assert_eq!(SSC_DEP_NONE, 0);

    let rterm = RtermValues { rx: 0x5, tx: 0xA };
    let io = MockMmio::new();
    for lane in 0..PHY_LANE_COUNT {
        let base = lane * PHY_LANE_OFFSET;
        io.set(base + PCIE_RX_REG1, 0xF000_0003);
        io.set(base + PCIE_RX_REG2, 0xFFFF_FFFF);
        io.set(base + PCIE_TX_REG1, 0x0200_0003);
        io.set(base + PCIE_RC_CAL_REG2, 0x0000_0001);
        io.set(base + PCIE_LTSSM_DIS_ENTRY, 0);
        io.set(base + PCIE_PU_ADDR_CLK_CFG, PLL_READY | 0x8000);
        io.set(base + PCIE_RC_DONE_STATUS, 0);
        io.set(base + PCIE_PU_PLL_1, REF_100_WSSC | SSC_DEP_MASK | 0x1);
        io.set(base + PCIE_PU_PLL_2, 0);
    }

    let phy = K1PciePhy::new(&io);
    phy.init(rterm).unwrap();

    for lane in 0..PHY_LANE_COUNT {
        let base = lane * PHY_LANE_OFFSET;
        assert_eq!(
            io.get(base + PCIE_RX_REG1),
            0xF000_0003 | ((rterm.rx & 0xF) << 8) | EN_RTERM
        );
        assert_eq!(io.get(base + PCIE_RX_REG2), !RX_RTERM_SEL);
        assert_eq!(
            io.get(base + PCIE_TX_REG1),
            0x0200_0003 | ((rterm.tx & 0xF) << 12) | TX_RTERM_SEL
        );
        assert_eq!(io.get(base + PCIE_RC_CAL_REG2), 0x0000_0001 | CLKSEL_24M);
        assert_eq!(io.get(base + PCIE_LTSSM_DIS_ENTRY), OVRD_REFCLK_MODE | RFCLK_MODE_DRIVER);
        assert_eq!(
            io.get(base + PCIE_PU_ADDR_CLK_CFG),
            PLL_READY | 0x8000 | TIMER_ADJ_PCIE | CFG_SW_PHY_INIT_DONE
        );
        assert_eq!(io.get(base + PCIE_RC_DONE_STATUS), CFG_FORCE_RCV_RETRY);
        assert_eq!(io.get(base + PCIE_PU_PLL_1), 0x1 | FREF_24M);
        assert_eq!(io.get(base + PCIE_PU_PLL_2), GEN_REF100);
    }

    assert_eq!(AFE_RTERM_REG_MASK, 0xF << 8);
    assert_eq!(TX_RTERM_REG_MASK, 0xF << 12);
    assert_eq!(CLKSEL_24M, 3 << 29);
    assert_eq!(TIMER_ADJ_PCIE, 6 << 7);
    assert_eq!(CFG_SW_PHY_INIT_DONE, 1 << 11);

    let log = io.log();
    for lane in 0..PHY_LANE_COUNT {
        let cal = lane * PHY_LANE_OFFSET + PCIE_RC_CAL_REG2;
        let set_idx = log
            .iter()
            .position(|op| matches!(op, Op::Write(off, val) if *off == cal && *val & RC_CAL_TOGGLE != 0))
            .unwrap();
        let clear_idx = log
            .iter()
            .enumerate()
            .skip(set_idx + 1)
            .find(|(_, op)| matches!(op, Op::Write(off, val) if *off == cal && *val & RC_CAL_TOGGLE == 0))
            .map(|(i, _)| i)
            .unwrap();
        assert!(set_idx < clear_idx);

        let pll1_idx = log
            .iter()
            .position(|op| matches!(op, Op::Write(off, _) if *off == lane * PHY_LANE_OFFSET + PCIE_PU_PLL_1))
            .unwrap();
        let ready_idx = log
            .iter()
            .enumerate()
            .skip(pll1_idx + 1)
            .find(|(_, op)| **op == Op::Read(lane * PHY_LANE_OFFSET + PCIE_PU_ADDR_CLK_CFG))
            .map(|(i, _)| i)
            .unwrap();
        assert!(pll1_idx < ready_idx);
    }

    io.clear_log();
    assert!(phy.init_lane(2, rterm).is_err());
    assert!(io.log().is_empty());
}

#[test]
fn pcie_phy_pll_timeout_is_bounded_and_stops_lane_loop() {
    let io = MockMmio::new();
    let phy = K1PciePhy::new(&io);
    assert!(phy.init(RtermValues { rx: 1, tx: 2 }).is_err());
    let log = io.log();
    let ready_reads = log.iter().filter(|op| **op == Op::Read(PCIE_PU_ADDR_CLK_CFG)).count();
    assert_eq!(ready_reads, POLL_LIMIT + 1);
    assert!(!log.iter().any(|op| matches!(op, Op::Write(off, _) if *off >= PHY_LANE_OFFSET)));

    io.clear_log();
    assert!(phy.init_lane(1, RtermValues { rx: 3, tx: 4 }).is_err());
    let log = io.log();
    let lane1_ready_reads = log
        .iter()
        .filter(|op| **op == Op::Read(PHY_LANE_OFFSET + PCIE_PU_ADDR_CLK_CFG))
        .count();
    assert_eq!(lane1_ready_reads, POLL_LIMIT + 1);
    assert!(log.iter().any(|op| matches!(op, Op::Write(off, _) if *off == PHY_LANE_OFFSET + PCIE_RX_REG1)));
}

// ---------------------------------------------------------------------------
// dma-ranges
// ---------------------------------------------------------------------------

#[test]
fn dma_storage_low_2gib_only() {
    assert_eq!(cpu_to_dma(K1Bus::Storage, 0, 0).unwrap(), 0);
    assert_eq!(cpu_to_dma(K1Bus::Storage, 0x1234_5000, 0x1000).unwrap(), 0x1234_5000);
    assert_eq!(cpu_to_dma(K1Bus::Storage, 0x7FFF_F000, 0x1000).unwrap(), 0x7FFF_F000);
    assert_eq!(cpu_to_dma(K1Bus::Storage, 0x7FFF_FFFF, 1).unwrap(), 0x7FFF_FFFF);
    assert!(cpu_to_dma(K1Bus::Storage, 0x7FFF_F000, 0x1001).is_err());
    assert!(cpu_to_dma(K1Bus::Storage, 0x7FFF_FFFF, 2).is_err());
    assert!(cpu_to_dma(K1Bus::Storage, 0x8000_0000, 0).is_err());
    assert!(cpu_to_dma(K1Bus::Storage, 0x8000_0000, 1).is_err());
    assert!(cpu_to_dma(K1Bus::Storage, 0x1_0000_0000, 0).is_err());
    assert!(cpu_to_dma(K1Bus::Storage, 0x1_0000_0000, 0x1000).is_err());
    assert!(cpu_to_dma(K1Bus::Storage, u64::MAX - 7, 16).is_err());
    assert!(cpu_to_dma(K1Bus::Storage, 1, usize::MAX).is_err());
}

#[test]
fn dma_network_window_translation_and_spanning_rejection() {
    assert_eq!(DMA_HIGH_START, 0x1_0000_0000);
    assert_eq!(NETWORK_HIGH_END, 0x1_8000_0000);
    assert_eq!(cpu_to_dma(K1Bus::Network, 0x1000, 0x100).unwrap(), 0x1000);
    assert_eq!(cpu_to_dma(K1Bus::Network, 0x7FFF_FFFF, 1).unwrap(), 0x7FFF_FFFF);
    assert!(cpu_to_dma(K1Bus::Network, 0x7FFF_FFFF, 2).is_err());
    assert!(cpu_to_dma(K1Bus::Network, 0, 0x8000_0001).is_err());
    assert!(cpu_to_dma(K1Bus::Network, 0x8000_0000, 0).is_err());
    assert!(cpu_to_dma(K1Bus::Network, 0xFFFF_FFFF, 1).is_err());
    assert_eq!(cpu_to_dma(K1Bus::Network, 0x1_0000_0000, 0).unwrap(), 0x8000_0000);
    assert_eq!(cpu_to_dma(K1Bus::Network, 0x1_0000_0000, 1).unwrap(), 0x8000_0000);
    assert_eq!(cpu_to_dma(K1Bus::Network, 0x1_0000_0000, 0x8000_0000).unwrap(), 0x8000_0000);
    assert_eq!(cpu_to_dma(K1Bus::Network, 0x1_3800_0000, 0x1000).unwrap(), 0xB800_0000);
    assert_eq!(cpu_to_dma(K1Bus::Network, 0x1_7FFF_F000, 0x1000).unwrap(), 0xFFFF_F000);
    assert_eq!(cpu_to_dma(K1Bus::Network, 0x1_7FFF_FFFF, 1).unwrap(), 0xFFFF_FFFF);
    assert!(cpu_to_dma(K1Bus::Network, 0x1_7FFF_F000, 0x1001).is_err());
    assert!(cpu_to_dma(K1Bus::Network, 0x1_7FFF_FFFF, 2).is_err());
    assert!(cpu_to_dma(K1Bus::Network, 0x1_8000_0000, 0).is_err());
    assert!(cpu_to_dma(K1Bus::Network, 0x1_8000_0000, 1).is_err());
    assert!(cpu_to_dma(K1Bus::Network, 0x2_0000_0000, 0).is_err());
    assert!(cpu_to_dma(K1Bus::Network, 0x1_7FFF_FFFF, 0x1_0000_0000).is_err());
    assert!(cpu_to_dma(K1Bus::Network, 0x1_0000_0000, 0x8000_0001).is_err());
    assert!(cpu_to_dma(K1Bus::Network, u64::MAX - 7, 16).is_err());
}

#[test]
fn dma_pcie_blind_spot_and_high_window() {
    assert_eq!(PCIE_HIGH_START, 0x1_3800_0000);
    assert_eq!(PCIE_BLIND_SPOT_END, 0x1_3800_0000);
    assert_eq!(PCIE_HIGH_END, 0x4_8000_0000);
    assert_eq!(DMA_HIGH_OFFSET, 0x8000_0000);
    assert_eq!(PCIE_BLIND_SPOT_END - DMA_HIGH_START, 0x3800_0000);
    assert_eq!((PCIE_BLIND_SPOT_END - DMA_HIGH_START) / (1024 * 1024), 896);

    assert_eq!(cpu_to_dma(K1Bus::Pcie, 0, 0).unwrap(), 0);
    assert_eq!(cpu_to_dma(K1Bus::Pcie, 0x7FFF_FFFF, 1).unwrap(), 0x7FFF_FFFF);
    assert!(cpu_to_dma(K1Bus::Pcie, 0x7FFF_F000, 0x1001).is_err());
    assert!(cpu_to_dma(K1Bus::Pcie, 0x7FFF_FFFF, 2).is_err());
    assert!(cpu_to_dma(K1Bus::Pcie, 0x8000_0000, 0).is_err());
    assert!(cpu_to_dma(K1Bus::Pcie, 0x8000_0000, 1).is_err());

    for addr in [0x1_0000_0000u64, 0x1_0000_0001, 0x1_2000_0000, 0x1_37FF_FFFF] {
        assert!(cpu_to_dma(K1Bus::Pcie, addr, 0).is_err(), "blind spot zero len {addr:#x}");
        assert!(cpu_to_dma(K1Bus::Pcie, addr, 1).is_err(), "blind spot {addr:#x}");
        assert!(cpu_to_dma(K1Bus::Pcie, addr, 0x1000).is_err());
    }
    assert!(cpu_to_dma(K1Bus::Pcie, 0x1_37FF_F000, 0x2000).is_err());
    assert!(cpu_to_dma(K1Bus::Pcie, 0x1_3000_0000, 0x1000_0000).is_err());

    assert_eq!(cpu_to_dma(K1Bus::Pcie, PCIE_HIGH_START, 0).unwrap(), 0xB800_0000);
    assert_eq!(cpu_to_dma(K1Bus::Pcie, 0x1_3800_0000, 1).unwrap(), 0xB800_0000);
    assert_eq!(cpu_to_dma(K1Bus::Pcie, 0x1_3800_0000, 0x1000).unwrap(), 0xB800_0000);
    assert_eq!(cpu_to_dma(K1Bus::Pcie, 0x1_3800_0000, 0x3_4800_0000).unwrap(), 0xB800_0000);
    assert_eq!(cpu_to_dma(K1Bus::Pcie, 0x1_3800_0001, 4).unwrap(), 0xB800_0001);
    assert_eq!(cpu_to_dma(K1Bus::Pcie, 0x4_7FFF_F000, 0x1000).unwrap(), 0x3_FFFF_F000);
    assert_eq!(cpu_to_dma(K1Bus::Pcie, 0x4_7FFF_FFFF, 1).unwrap(), 0x3_FFFF_FFFF);
    assert!(cpu_to_dma(K1Bus::Pcie, 0x4_7FFF_F000, 0x1001).is_err());
    assert!(cpu_to_dma(K1Bus::Pcie, 0x4_7FFF_FFFF, 2).is_err());
    assert!(cpu_to_dma(K1Bus::Pcie, 0x4_8000_0000, 0).is_err());
    assert!(cpu_to_dma(K1Bus::Pcie, 0x4_8000_0000, 1).is_err());
    assert!(cpu_to_dma(K1Bus::Pcie, 0x5_0000_0000, 0).is_err());
    assert!(cpu_to_dma(K1Bus::Pcie, u64::MAX - 7, 16).is_err());
    assert!(cpu_to_dma(K1Bus::Pcie, 0x4_7FFF_FFFF, usize::MAX).is_err());
}

#[test]
fn dma_zero_length_succeeds_only_at_valid_window_start() {
    assert_eq!(cpu_to_dma(K1Bus::Storage, 0x7FFF_FFFF, 0).unwrap(), 0x7FFF_FFFF);
    assert!(cpu_to_dma(K1Bus::Storage, 0x8000_0000, 0).is_err());
    assert_eq!(cpu_to_dma(K1Bus::Network, 0x1_7FFF_FFFF, 0).unwrap(), 0xFFFF_FFFF);
    assert!(cpu_to_dma(K1Bus::Network, 0x1_8000_0000, 0).is_err());
    assert!(cpu_to_dma(K1Bus::Network, 0x8000_0000, 0).is_err());
    assert_eq!(cpu_to_dma(K1Bus::Pcie, 0x1_3800_0000, 0).unwrap(), 0xB800_0000);
    assert_eq!(cpu_to_dma(K1Bus::Pcie, 0x4_7FFF_FFFF, 0).unwrap(), 0x3_FFFF_FFFF);
    assert!(cpu_to_dma(K1Bus::Pcie, 0x4_8000_0000, 0).is_err());
    assert!(cpu_to_dma(K1Bus::Pcie, 0x1_37FF_FFFF, 0).is_err());
    assert!(cpu_to_dma(K1Bus::Pcie, 0x8000_0000, 0).is_err());
}
