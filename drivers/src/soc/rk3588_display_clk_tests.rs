//! Host tests for the RK3588 display clock/reset/PMU helper.

use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use port::fdt::{DeviceTree, FDT_HEADER_SIZE};
use port::Result;

use super::rk3588_accel::inventory;
use super::rk3588_display_clk::*;
use crate::display::edid::Mode;

#[derive(Default)]
struct CruState {
    regs: BTreeMap<usize, u32>,
    writes: Vec<(usize, u32)>,
    reads: Vec<usize>,
    stuck: BTreeSet<usize>,
}

#[derive(Clone)]
struct MockCru {
    state: Rc<RefCell<CruState>>,
}

impl MockCru {
    fn new() -> Self {
        Self { state: Rc::new(RefCell::new(CruState::default())) }
    }

    fn set_reg(&self, off: usize, val: u32) {
        self.state.borrow_mut().regs.insert(off, val);
    }

    fn set_bits(&self, off: usize, mask: u32) {
        let mut state = self.state.borrow_mut();
        let old = state.regs.get(&off).copied().unwrap_or(0);
        state.regs.insert(off, old | mask);
    }

    fn set_stuck(&self, off: usize) {
        self.state.borrow_mut().stuck.insert(off);
    }

    fn reg(&self, off: usize) -> u32 {
        self.state.borrow().regs.get(&off).copied().unwrap_or(0)
    }

    fn writes(&self) -> Vec<(usize, u32)> {
        self.state.borrow().writes.clone()
    }

    fn writes_at(&self, off: usize) -> Vec<u32> {
        self.state
            .borrow()
            .writes
            .iter()
            .filter(|(o, _)| *o == off)
            .map(|(_, v)| *v)
            .collect()
    }

    fn clear_log(&self) {
        let mut state = self.state.borrow_mut();
        state.writes.clear();
        state.reads.clear();
    }
}

impl RegMmio for MockCru {
    fn read32(&self, off: usize) -> u32 {
        let mut state = self.state.borrow_mut();
        state.reads.push(off);
        state.regs.get(&off).copied().unwrap_or(0)
    }

    fn write32(&self, off: usize, val: u32) {
        let mut state = self.state.borrow_mut();
        state.writes.push((off, val));
        if state.stuck.contains(&off) {
            return;
        }
        let data = val & 0xffff;
        let mask = val >> 16;
        let old = state.regs.get(&off).copied().unwrap_or(0);
        let new = (old & !mask) | (data & mask);
        state.regs.insert(off, new);
        let con1 = cru_pll_con(88) + 4;
        if off == con1 && mask & (1 << 13) != 0 {
            let con6 = cru_pll_con(88) + 24;
            if !state.stuck.contains(&con6) {
                let mut lock = state.regs.get(&con6).copied().unwrap_or(0);
                if new & (1 << 13) != 0 {
                    lock &= !(1 << 15);
                } else {
                    lock |= 1 << 15;
                }
                state.regs.insert(con6, lock);
            }
        }
    }
}

struct PmuState {
    regs: BTreeMap<usize, u32>,
    writes: Vec<(usize, u32)>,
    reads: Vec<usize>,
    stuck_ack: bool,
    stuck_idle: bool,
    stuck_power: bool,
}

impl Default for PmuState {
    fn default() -> Self {
        Self {
            regs: BTreeMap::new(),
            writes: Vec::new(),
            reads: Vec::new(),
            stuck_ack: false,
            stuck_idle: false,
            stuck_power: false,
        }
    }
}

#[derive(Clone)]
struct MockPmu {
    state: Rc<RefCell<PmuState>>,
}

impl MockPmu {
    fn new_off() -> Self {
        let mock = Self { state: Rc::new(RefCell::new(PmuState::default())) };
        // Off: power bits set, memory status bits set (memory off), repair clear.
        for (pwr_mask, repair_bit, mem_bit) in
            [(1u32 << 1, 16u32, 25u32), (1 << 2, 17, 26), (1 << 3, 18, 27)]
        {
            mock.set_bits(PMU_PWR_OFFSET + 4, pwr_mask);
            mock.set_bits(PMU_MEM_STATUS_OFFSET, 1 << mem_bit);
            mock.set_bits(PMU_REPAIR_STATUS_OFFSET, 1 << repair_bit);
        }
        mock.clear_bits(PMU_REPAIR_STATUS_OFFSET, (1 << 16) | (1 << 17) | (1 << 18));
        mock
    }

    fn new_on() -> Self {
        let mock = Self::new_off();
        mock.clear_bits(PMU_PWR_OFFSET + 4, 0xE);
        mock.set_bits(PMU_REPAIR_STATUS_OFFSET, (1 << 16) | (1 << 17) | (1 << 18));
        mock
    }

    fn set_bits(&self, off: usize, mask: u32) {
        let mut state = self.state.borrow_mut();
        let old = state.regs.get(&off).copied().unwrap_or(0);
        state.regs.insert(off, old | mask);
    }

    fn clear_bits(&self, off: usize, mask: u32) {
        let mut state = self.state.borrow_mut();
        let old = state.regs.get(&off).copied().unwrap_or(0);
        state.regs.insert(off, old & !mask);
    }

    fn set_stuck_ack(&self, stuck: bool) {
        self.state.borrow_mut().stuck_ack = stuck;
    }

    fn set_stuck_idle(&self, stuck: bool) {
        self.state.borrow_mut().stuck_idle = stuck;
    }

    fn set_stuck_power(&self, stuck: bool) {
        self.state.borrow_mut().stuck_power = stuck;
    }

    fn writes_at(&self, off: usize) -> Vec<u32> {
        self.state
            .borrow()
            .writes
            .iter()
            .filter(|(o, _)| *o == off)
            .map(|(_, v)| *v)
            .collect()
    }

    fn write_order(&self) -> Vec<usize> {
        self.state.borrow().writes.iter().map(|(o, _)| *o).collect()
    }

    fn clear_log(&self) {
        let mut state = self.state.borrow_mut();
        state.writes.clear();
        state.reads.clear();
    }
}

impl RegMmio for MockPmu {
    fn read32(&self, off: usize) -> u32 {
        let mut state = self.state.borrow_mut();
        state.reads.push(off);
        state.regs.get(&off).copied().unwrap_or(0)
    }

    fn write32(&self, off: usize, val: u32) {
        let mut state = self.state.borrow_mut();
        state.writes.push((off, val));
        let data = val & 0xffff;
        let mask = val >> 16;

        if off == PMU_PWR_OFFSET + 4 {
            let old = state.regs.get(&off).copied().unwrap_or(0);
            let new = (old & !mask) | (data & mask);
            state.regs.insert(off, new);
            if !state.stuck_power {
                let mut repair = state.regs.get(&PMU_REPAIR_STATUS_OFFSET).copied().unwrap_or(0);
                for (pwr_mask, repair_bit) in
                    [(1u32 << 1, 16u32), (1 << 2, 17), (1 << 3, 18)]
                {
                    if mask & pwr_mask != 0 {
                        if new & pwr_mask != 0 {
                            repair &= !(1 << repair_bit);
                        } else {
                            repair |= 1 << repair_bit;
                        }
                    }
                }
                state.regs.insert(PMU_REPAIR_STATUS_OFFSET, repair);
            }
            return;
        }

        if off == PMU_REQ_OFFSET || off == PMU_REQ_OFFSET + 4 {
            let old = state.regs.get(&off).copied().unwrap_or(0);
            let new = (old & !mask) | (data & mask);
            state.regs.insert(off, new);
            let candidates: [(u32, u32); 2] = if off == PMU_REQ_OFFSET {
                [(0x6000, 0x6000), (0x8000, 0x8000)]
            } else {
                [(0x1, 1 << 16), (0, 0)]
            };
            for (req_bits, status_bits) in candidates {
                if req_bits != 0 && mask & req_bits != 0 {
                    let idle = data & req_bits != 0;
                    if !state.stuck_ack {
                        let mut ack = state.regs.get(&PMU_ACK_OFFSET).copied().unwrap_or(0);
                        if idle {
                            ack |= status_bits;
                        } else {
                            ack &= !status_bits;
                        }
                        state.regs.insert(PMU_ACK_OFFSET, ack);
                    }
                    if !state.stuck_idle {
                        let mut idle_reg = state.regs.get(&PMU_IDLE_OFFSET).copied().unwrap_or(0);
                        if idle {
                            idle_reg |= status_bits;
                        } else {
                            idle_reg &= !status_bits;
                        }
                        state.regs.insert(PMU_IDLE_OFFSET, idle_reg);
                    }
                }
            }
            return;
        }

        if off == PMU_MEM_PWR_OFFSET + 4 {
            let old = state.regs.get(&off).copied().unwrap_or(0);
            let new = (old & !mask) | (data & mask);
            state.regs.insert(off, new);
            let mut mem = state.regs.get(&PMU_MEM_STATUS_OFFSET).copied().unwrap_or(0);
            for (pwr_mask, mem_bit) in
                [(1u32 << 1, 25u32), (1 << 2, 26), (1 << 3, 27)]
            {
                if mask & pwr_mask != 0 {
                    if new & pwr_mask != 0 {
                        mem |= 1 << mem_bit;
                    } else {
                        mem &= !(1 << mem_bit);
                    }
                }
            }
            state.regs.insert(PMU_MEM_STATUS_OFFSET, mem);
            return;
        }

        // Generic hiword-masked register write (memory status/chain/repair setup).
        let old = state.regs.get(&off).copied().unwrap_or(0);
        let new = (old & !mask) | (data & mask);
        state.regs.insert(off, new);
    }
}

fn no_delay(_us: u32) {}

fn controller<'a>(cru: &'a MockCru, pmu: &'a MockPmu) -> Rk3588DisplayClk<'a, MockCru, MockPmu> {
    Rk3588DisplayClk::new(cru, pmu).with_delay(no_delay, 4, 0)
}

#[test]
fn display_clock_and_reset_tables_match_mainline_bits() {
    let aclk_vop = display_clock_gate(ACLK_VOP).expect("ACLK_VOP gate");
    assert_eq!(aclk_vop.reg, cru_clkgate_con(52));
    assert_eq!(aclk_vop.reg, 0x8d0);
    assert_eq!(aclk_vop.bit, 9);

    let hclk_vop = display_clock_gate(HCLK_VOP).expect("HCLK_VOP gate");
    assert_eq!((hclk_vop.reg, hclk_vop.bit), (0x8d0, 8));
    let pclk_vop_root = display_clock_gate(PCLK_VOP_ROOT).expect("PCLK_VOP_ROOT gate");
    assert_eq!((pclk_vop_root.reg, pclk_vop_root.bit), (0x8d0, 3));
    let dclk_vop0 = display_clock_gate(DCLK_VOP0).expect("DCLK_VOP0 gate");
    assert_eq!((dclk_vop0.reg, dclk_vop0.bit), (0x8d0, 13));
    assert_eq!(
        display_clock_gate(PCLK_HDMITX0).map(|g| (g.reg, g.bit)),
        Some((0x8f0, 11))
    );
    assert_eq!(
        display_clock_gate(CLK_HDMITX0_REF).map(|g| (g.reg, g.bit)),
        Some((0x8f4, 0))
    );
    assert_eq!(
        display_clock_gate(CLK_HDMIHDP0).map(|g| (g.reg, g.bit)),
        Some((0x924, 12))
    );
    assert_eq!(
        display_clock_gate(PCLK_HDPTX0).map(|g| (g.reg, g.bit)),
        Some((0x920, 5))
    );
    assert_eq!(
        display_clock_gate(CLK_USB2PHY_HDPTXRXPHY_REF).map(|g| (g.reg, g.bit)),
        Some((0x30810, 7))
    );

    assert_eq!(
        display_reset_line(SRST_A_VOP).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(52), 9))
    );
    assert_eq!(
        display_reset_line(SRST_H_VOP).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(52), 8))
    );
    assert_eq!(
        display_reset_line(SRST_D_VOP0).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(52), 13))
    );
    assert_eq!(
        display_reset_line(SRST_HDMITX0_REF).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(61), 0))
    );
    assert_eq!(
        display_reset_line(SRST_HDMIHDP0).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(73), 12))
    );
    assert_eq!(
        display_reset_line(SRST_P_HDPTX0).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(72), 5))
    );
    assert_eq!(
        display_reset_line(SRST_HDPTX0_INIT).map(|r| (r.reg, r.bit)),
        Some((pmu1_cru_softrst_con(3), 11))
    );
    assert_eq!(
        display_reset_line(SRST_HDPTX0_CMN).map(|r| (r.reg, r.bit)),
        Some((pmu1_cru_softrst_con(3), 12))
    );
    assert_eq!(
        display_reset_line(SRST_HDPTX0_LANE).map(|r| (r.reg, r.bit)),
        Some((pmu1_cru_softrst_con(3), 13))
    );

    let vop = display_power_domain(PD_VOP).expect("PD_VOP");
    assert_eq!(vop.pwr_offset, 4);
    assert_eq!(vop.pwr_mask, 1 << 1);
    assert_eq!(vop.repair_status_mask, 1 << 16);
    assert_eq!(vop.mem_status_mask, 1 << 25);
    assert_eq!(vop.req_offset, 0);
    assert_eq!(vop.req_mask, (1 << 13) | (1 << 14));
    assert_eq!(vop.idle_mask, (1 << 13) | (1 << 14));
    assert_eq!(vop.ack_mask, vop.idle_mask);

    let vo0 = display_power_domain(PD_VO0).expect("PD_VO0");
    assert_eq!(vo0.pwr_mask, 1 << 2);
    assert_eq!(vo0.repair_status_mask, 1 << 17);
    assert_eq!(vo0.mem_status_mask, 1 << 26);
    assert_eq!(vo0.req_mask, 1 << 15);

    let vo1 = display_power_domain(PD_VO1).expect("PD_VO1");
    assert_eq!(vo1.pwr_mask, 1 << 3);
    assert_eq!(vo1.repair_status_mask, 1 << 18);
    assert_eq!(vo1.mem_status_mask, 1 << 27);
    assert_eq!(vo1.req_offset, 4);
    assert_eq!(vo1.req_mask, 1);
    assert_eq!(vo1.idle_mask, 1 << 16);
    assert_eq!(vo1.ack_mask, 1 << 16);

    for &id in DISPLAY_CLOCKS {
        assert!(display_clock_gate(id).is_some(), "clock id {id} missing gate");
    }
}

#[test]
fn clock_gate_enable_disable_uses_hiword_mask_and_polls() {
    let cru = MockCru::new();
    let pmu = MockPmu::new_off();
    let clk = controller(&cru, &pmu);
    let gate = display_clock_gate(ACLK_VOP).expect("gate");
    cru.set_bits(gate.reg, gate.mask());
    assert!(!clk.clock_is_enabled(ACLK_VOP).unwrap());

    clk.clock_enable(ACLK_VOP).unwrap();
    assert_eq!(cru.reg(gate.reg) & gate.mask(), 0);
    assert_eq!(cru.writes_at(gate.reg).last().copied(), Some(gate.mask() << 16));

    cru.clear_log();
    clk.clock_disable(ACLK_VOP).unwrap();
    assert_eq!(cru.reg(gate.reg) & gate.mask(), gate.mask());
    assert_eq!(
        cru.writes_at(gate.reg).last().copied(),
        Some(gate.mask() | (gate.mask() << 16))
    );
    // Idempotent calls do not rewrite an already-settled gate.
    cru.clear_log();
    clk.clock_disable(ACLK_VOP).unwrap();
    clk.clock_enable(DCLK_VOP0).unwrap();
    assert!(cru.writes_at(gate.reg).is_empty());

    cru.clear_log();
    assert!(clk.clock_enable(9999).is_err());
    assert!(clk.clock_disable(9999).is_err());
    assert!(cru.writes().is_empty());
}

#[test]
fn clock_gate_timeout_is_bounded_and_enable_group_rolls_back() {
    let cru = MockCru::new();
    let pmu = MockPmu::new_off();
    let clk = controller(&cru, &pmu);

    let first = display_clock_gate(ACLK_VOP).expect("clock");
    let second = display_clock_gate(PCLK_HDMITX0).expect("clock");
    cru.set_bits(first.reg, first.mask());
    cru.set_bits(second.reg, second.mask());
    cru.set_stuck(second.reg);

    let err = clk.enable_clocks(&[ACLK_VOP, PCLK_HDMITX0]).unwrap_err();
    assert!(err.contains("timeout"), "unexpected err: {err}");
    // The first clock was enabled and then rolled back; the second stayed gated.
    assert_eq!(cru.reg(first.reg) & first.mask(), first.mask());
    assert_eq!(cru.reg(second.reg) & second.mask(), second.mask());
    let first_writes = cru.writes_at(first.reg);
    assert_eq!(first_writes.len(), 2, "enable then rollback disable: {first_writes:?}");
    assert_eq_enable_disable(first_writes[0], first_writes[1], first.mask());
    let second_reads = cru
        .state
        .borrow()
        .reads
        .iter()
        .filter(|&&off| off == second.reg)
        .count();
    assert!(second_reads <= 6, "gate poll must be bounded, read {second_reads} times");
    assert!(
        cru.writes().iter().all(|(off, _)| *off == first.reg || *off == second.reg),
        "no unrelated clock registers written on failure"
    );

    cru.clear_log();
    cru.set_reg(first.reg, cru.reg(first.reg) & !first.mask());
    cru.set_stuck(first.reg);
    let err = clk.clock_disable(ACLK_VOP).unwrap_err();
    assert!(err.contains("timeout"), "unexpected err: {err}");
}

fn assert_eq_enable_disable(enable: u32, disable: u32, mask: u32) {
    assert_eq!(enable, mask << 16);
    assert_eq!(disable, mask | (mask << 16));
}

#[test]
fn reset_assert_deassert_and_timeout_sequences() {
    let cru = MockCru::new();
    let pmu = MockPmu::new_off();
    let clk = controller(&cru, &pmu);

    let line = display_reset_line(SRST_A_VOP).expect("reset");
    clk.reset_assert(SRST_A_VOP).unwrap();
    assert_eq!(cru.reg(line.reg) & line.mask(), line.mask());
    assert_eq!(
        cru.writes_at(line.reg).last().copied(),
        Some(line.mask() | (line.mask() << 16))
    );

    cru.clear_log();
    clk.reset_deassert(SRST_A_VOP).unwrap();
    assert_eq!(cru.reg(line.reg) & line.mask(), 0);
    assert_eq!(cru.writes_at(line.reg).last().copied(), Some(line.mask() << 16));

    // HDPTX0 init/cmn/lane live in the PMU1CRU soft-reset bank.
    let lane = display_reset_line(SRST_HDPTX0_LANE).expect("reset");
    assert!(lane.reg >= PMU1_CRU_OFFSET);
    clk.reset_assert(SRST_HDPTX0_LANE).unwrap();
    assert_eq!(cru.reg(lane.reg) & lane.mask(), lane.mask());
    clk.reset_deassert(SRST_HDPTX0_LANE).unwrap();
    assert_eq!(cru.reg(lane.reg) & lane.mask(), 0);

    cru.clear_log();
    let cmn = display_reset_line(SRST_HDPTX0_CMN).expect("reset");
    cru.set_stuck(cmn.reg);
    let err = clk.reset_assert(SRST_HDPTX0_CMN).unwrap_err();
    assert!(err.contains("timeout"), "unexpected err: {err}");
    assert_eq!(cru.reg(cmn.reg) & cmn.mask(), 0);
    let reads = cru
        .state
        .borrow()
        .reads
        .iter()
        .filter(|&&off| off == cmn.reg)
        .count();
    assert!(reads <= 6, "reset poll bounded, read {reads} times");

    cru.clear_log();
    assert!(clk.reset_assert(9999).is_err());
    assert!(clk.reset_deassert(9999).is_err());
    assert!(cru.writes().is_empty());
}

#[test]
fn power_domain_on_off_ack_sequences_match_pmu_fields() {
    let cru = MockCru::new();
    let pmu = MockPmu::new_off();
    let clk = controller(&cru, &pmu);

    assert!(!clk.power_domain_is_on(PD_VOP).unwrap());
    clk.power_domain_on(PD_VOP).unwrap();
    assert!(clk.power_domain_is_on(PD_VOP).unwrap());
    assert_eq!(
        pmu.writes_at(PMU_PWR_OFFSET + 4).last().copied(),
        Some(1 << (1 + 16)),
        "power-on clears the PD_VOP power-down bit via hiword mask"
    );
    assert_eq!(
        pmu.writes_at(PMU_REQ_OFFSET).last().copied(),
        Some(((1 << 13) | (1 << 14)) << 16),
        "power-on releases PD_VOP idle request"
    );
    assert!(!pmu.writes_at(PMU_REQ_OFFSET).is_empty());
    assert_eq!(
        pmu.writes_at(PMU_ACK_OFFSET),
        Vec::new(),
        "ack/idle registers are polled only"
    );

    pmu.clear_log();
    clk.power_domain_off(PD_VOP).unwrap();
    assert!(!clk.power_domain_is_on(PD_VOP).unwrap());
    let req_mask = (1 << 13) | (1 << 14);
    assert_eq!(
        pmu.writes_at(PMU_REQ_OFFSET).last().copied(),
        Some(req_mask | (req_mask << 16))
    );
    assert_eq!(
        pmu.writes_at(PMU_PWR_OFFSET + 4).last().copied(),
        Some((1 << 1) | (1 << (1 + 16)))
    );
    let order = pmu.write_order();
    let idle_pos = order.iter().position(|&o| o == PMU_REQ_OFFSET).unwrap();
    let pwr_pos = order.iter().position(|&o| o == PMU_PWR_OFFSET + 4).unwrap();
    assert!(idle_pos < pwr_pos, "idle request must precede power-off: {order:?}");
    assert!(
        pmu.state.borrow().reads.contains(&PMU_ACK_OFFSET)
            && pmu.state.borrow().reads.contains(&PMU_IDLE_OFFSET)
    );

    // PD_VO1 uses req_offset=4 (PMU_REQ+4) and bit 16 for ack/idle.
    let pmu = MockPmu::new_off();
    let clk = controller(&cru, &pmu);
    clk.power_domain_on(PD_VO1).unwrap();
    assert!(clk.power_domain_is_on(PD_VO1).unwrap());
    assert_eq!(
        pmu.writes_at(PMU_PWR_OFFSET + 4).last().copied(),
        Some(1 << (3 + 16))
    );
    assert_eq!(pmu.writes_at(PMU_REQ_OFFSET + 4).last().copied(), Some(1 << 16));
    pmu.clear_log();
    clk.power_domain_off(PD_VO1).unwrap();
    assert_eq!(
        pmu.writes_at(PMU_REQ_OFFSET + 4).last().copied(),
        Some(1 | (1 << 16))
    );
    assert_eq!(
        pmu.writes_at(PMU_PWR_OFFSET + 4).last().copied(),
        Some((1 << 3) | (1 << (3 + 16)))
    );
}

#[test]
fn power_domain_timeouts_do_not_take_later_steps() {
    // ACK timeout while powering off leaves the power-down write untouched.
    let cru = MockCru::new();
    let pmu = MockPmu::new_on();
    let clk = controller(&cru, &pmu);
    pmu.set_stuck_ack(true);
    let err = clk.power_domain_off(PD_VOP).unwrap_err();
    assert!(err.contains("ack") || err.contains("timeout"), "unexpected err: {err}");
    assert!(pmu.writes_at(PMU_PWR_OFFSET + 4).is_empty());
    assert!(clk.power_domain_is_on(PD_VOP).unwrap());

    // Idle-status timeout also leaves power untouched.
    let pmu = MockPmu::new_on();
    let clk = controller(&cru, &pmu);
    pmu.set_stuck_idle(true);
    let err = clk.power_domain_off(PD_VOP).unwrap_err();
    assert!(err.contains("idle") || err.contains("timeout"), "unexpected err: {err}");
    assert!(pmu.writes_at(PMU_PWR_OFFSET + 4).is_empty());

    // Power-good timeout on power-on never releases the idle request.
    let pmu = MockPmu::new_off();
    let clk = controller(&cru, &pmu);
    pmu.set_stuck_power(true);
    let err = clk.power_domain_on(PD_VOP).unwrap_err();
    assert!(err.contains("power") || err.contains("timeout"), "unexpected err: {err}");
    assert!(pmu.writes_at(PMU_REQ_OFFSET).is_empty());
    assert!(!clk.power_domain_is_on(PD_VOP).unwrap());
}

#[test]
fn tmds_dclk_plans_cover_1080p60_1440p60_4k60_and_reject_8k_frl() {
    let cases = [
        (Mode::MODE_1080P60, 148_500_000u32, 148_500_000u64, false),
        (Mode::MODE_1440P60, 241_500_000, 241_500_000, false),
        (Mode::MODE_4K60, 594_000_000, 594_000_000, true),
    ];
    for (mode, pixel_hz, char_hz, scrambler) in cases {
        let tmds = validate_tmds_mode(&mode, 8).expect("TMDS mode");
        assert_eq!(tmds.pixel_clock_hz, pixel_hz);
        assert_eq!(tmds.char_rate_hz, char_hz);
        assert_eq!(tmds.bpc, 8);
        assert_eq!(tmds.scrambler_required, scrambler);

        let plan = plan_hdmi_tmds(&mode, 8).expect("clock plan");
        assert_eq!(plan.tmds, tmds);
        assert_eq!(plan.dclk_rate_hz, pixel_hz);
        assert_eq!(plan.dclk_core_div_log2, 2);
        assert_eq!(plan.dclk_out_div_log2, 0);
        assert_eq!(plan.if_pixclk_div_log2, 1);
        assert_eq!(plan.if_dclk_div_log2, 2);
        assert_eq!(pll_rate_hz(plan.pll), u64::from(pixel_hz));
        assert!(plan.pll.s <= 7);
        assert!(plan.pll.p >= 1 && plan.pll.p <= 63);
        assert!(plan.pll.m >= 20 && plan.pll.m <= 1023);
    }

    let mut bad_bpc = Mode::MODE_4K60;
    bad_bpc.hactive = 3840;
    assert!(plan_hdmi_tmds(&bad_bpc, 10).is_err(), "4K60 10bpc exceeds TMDS 600MHz");
    assert!(plan_hdmi_tmds(&Mode::MODE_1080P60, 9).is_err());

    let mut eight_k = Mode::MODE_4K60;
    eight_k.hactive = 7680;
    eight_k.vactive = 4320;
    eight_k.pixel_clock_khz = 2_376_000;
    let err = plan_hdmi_tmds(&eight_k, 8).unwrap_err();
    assert!(err.contains("8K") || err.contains("TMDS"), "unexpected err: {err}");

    let mut interlaced = Mode::MODE_1080P60;
    interlaced.interlaced = true;
    assert!(plan_hdmi_tmds(&interlaced, 8).is_err());

    let mut zero_clock = Mode::MODE_1080P60;
    zero_clock.pixel_clock_khz = 0;
    assert!(plan_hdmi_tmds(&zero_clock, 8).is_err());
}

#[test]
fn set_dclk_programs_v0pll_and_dclk_vop0_mux() {
    let cru = MockCru::new();
    let pmu = MockPmu::new_off();
    let clk = controller(&cru, &pmu);
    let dclk_gate = display_clock_gate(DCLK_VOP0).expect("DCLK gate");
    let src_gate = display_clock_gate(DCLK_VOP0_SRC).expect("DCLK src gate");
    // Start with DCLK gates off, as after reset/bootloader gating.
    cru.set_bits(dclk_gate.reg, dclk_gate.mask() | src_gate.mask());

    clk.set_dclk_khz(148_500).expect("set 1080p60 dclk");
    assert_eq!(cru.reg(dclk_gate.reg) & dclk_gate.mask(), 0);
    assert_eq!(cru.reg(src_gate.reg) & src_gate.mask(), 0);

    let clksel111 = cru_clksel_con(111);
    assert_eq!((cru.reg(clksel111) >> 7) & 0x3, 2, "DCLK_VOP0_SRC parent = v0pll");
    assert_eq!(cru.reg(clksel111) & 0x7f, 0, "DCLK_VOP0_SRC div = /1");
    let clksel112 = cru_clksel_con(112);
    assert_eq!((cru.reg(clksel112) >> 7) & 0x3, 0, "DCLK_VOP0 parent = src");

    let plan = plan_hdmi_tmds(&Mode::MODE_1080P60, 8).unwrap();
    let con0 = cru_pll_con(88);
    assert_eq!(cru.reg(con0) & 0x3ff, u32::from(plan.pll.m));
    assert_eq!(cru.reg(con0 + 4) & 0x3f, u32::from(plan.pll.p));
    assert_eq!((cru.reg(con0 + 4) >> 6) & 0x7, u32::from(plan.pll.s));
    assert_eq!(cru.reg(con0 + 4) & (1 << 13), 0, "PLL powered up");
    assert_ne!(cru.reg(con0 + 24) & (1 << 15), 0, "V0PLL locked");
    assert_eq!((cru.reg(MODE_CON0) >> 4) & 0x3, 1, "V0PLL mode NORM");
    let mode_writes = cru.writes_at(MODE_CON0);
    assert_eq!(mode_writes.first().copied().map(|v| (v >> 4) & 3), Some(0));
    assert_eq!(mode_writes.last().copied().map(|v| (v >> 4) & 3), Some(1));
}

#[test]
fn set_dclk_rejects_bad_rates_without_side_effects_and_times_out_cleanly() {
    let cru = MockCru::new();
    let pmu = MockPmu::new_off();
    let clk = controller(&cru, &pmu);

    for khz in [0, 600_001] {
        cru.clear_log();
        assert!(clk.set_dclk_khz(khz).is_err());
        assert!(cru.writes().is_empty(), "invalid rate must not touch CRU");
    }

    // Lock timeout: DCLK stays gated and PLL mode is left slow.
    let cru = MockCru::new();
    let con6 = cru_pll_con(88) + 24;
    cru.set_stuck(con6);
    let clk = controller(&cru, &pmu);
    let dclk_gate = display_clock_gate(DCLK_VOP0).expect("DCLK gate");
    let err = clk.set_dclk_khz(148_500).unwrap_err();
    assert!(err.contains("lock") || err.contains("timeout"), "unexpected err: {err}");
    assert_eq!(cru.reg(dclk_gate.reg) & dclk_gate.mask(), dclk_gate.mask());
    assert_eq!((cru.reg(MODE_CON0) >> 4) & 0x3, 0);
    let dclk_writes = cru.writes_at(dclk_gate.reg);
    assert_eq!(
        dclk_writes.last().copied().map(|v| (v & 0xffff) & dclk_gate.mask()),
        Some(dclk_gate.mask()),
        "no DCLK enable after PLL lock timeout"
    );
}

#[test]
fn display_clock_group_failure_rolls_back_and_leaves_no_display_side_effects() {
    let cru = MockCru::new();
    let pmu = MockPmu::new_off();
    for &id in DISPLAY_CLOCKS {
        let gate = display_clock_gate(id).unwrap();
        cru.set_bits(gate.reg, gate.mask());
    }
    // Fail on the first HDMITX clock gate (register 60).
    let failed = display_clock_gate(PCLK_HDMITX0).unwrap();
    cru.set_stuck(failed.reg);

    let clk = controller(&cru, &pmu);
    let err = clk.enable_display_clocks().unwrap_err();
    assert!(err.contains("timeout"), "unexpected err: {err}");

    // Every clock touched before the timeout was rolled back; later banks
    // (HDMI ref/HPD, HDPTX PHY, PMU) were never written.
    for &id in DISPLAY_CLOCKS {
        let gate = display_clock_gate(id).unwrap();
        if gate.reg != failed.reg {
            assert_eq!(
                cru.reg(gate.reg) & gate.mask(),
                gate.mask(),
                "clock id {id} was not rolled back"
            );
        }
    }
    // Only clocks up to the first gate on the stuck register can have been
    // written (and rolled back); later clock banks remain untouched.
    let failure_index = DISPLAY_CLOCKS
        .iter()
        .position(|&id| display_clock_gate(id).unwrap().reg == failed.reg)
        .unwrap();
    let mut allowed_regs = BTreeSet::new();
    allowed_regs.insert(failed.reg);
    for &id in &DISPLAY_CLOCKS[..failure_index] {
        allowed_regs.insert(display_clock_gate(id).unwrap().reg);
    }
    assert!(
        cru.writes().iter().all(|(off, _)| allowed_regs.contains(off)),
        "unexpected writes: {:?}",
        cru.writes()
    );
    assert!(cru.writes_at(0x8f4).is_empty());
    assert!(cru.writes_at(0x924).is_empty());
    assert!(cru.writes_at(0x30810).is_empty());
    assert!(pmu.writes_at(PMU_PWR_OFFSET + 4).is_empty());
}

// ---------------------------------------------------------------------------
// Minimal DTB builder for FDT resource validation tests.
// ---------------------------------------------------------------------------

fn push_bytes(words: &mut Vec<u32>, bytes: &[u8]) {
    for chunk in bytes.chunks(4) {
        let mut word = [0u8; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        words.push(u32::from_be_bytes(word));
    }
}

struct DtbBuilder {
    words: Vec<u32>,
    strings: Vec<u8>,
}

impl DtbBuilder {
    fn new() -> Self {
        Self { words: Vec::new(), strings: Vec::new() }
    }

    fn intern(&mut self, name: &str) -> u32 {
        self.strings.extend_from_slice(name.as_bytes());
        self.strings.push(0);
        (self.strings.len() - name.len() - 1) as u32
    }

    fn begin_node(&mut self, name: &str) {
        self.words.push(0x1);
        let mut bytes = name.as_bytes().to_vec();
        bytes.push(0);
        push_bytes(&mut self.words, &bytes);
    }

    fn end_node(&mut self) {
        self.words.push(0x2);
    }

    fn prop_bytes(&mut self, name: &str, value: &[u8]) {
        let nameoff = self.intern(name);
        self.words.push(0x3);
        self.words.push(value.len() as u32);
        self.words.push(nameoff);
        push_bytes(&mut self.words, value);
    }

    fn prop_u32(&mut self, name: &str, value: u32) {
        self.prop_bytes(name, &value.to_be_bytes());
    }

    fn prop_u32s(&mut self, name: &str, values: &[u32]) {
        let mut bytes = Vec::with_capacity(values.len() * 4);
        for value in values {
            bytes.extend_from_slice(&value.to_be_bytes());
        }
        self.prop_bytes(name, &bytes);
    }

    fn prop_string(&mut self, name: &str, value: &str) {
        let mut bytes = value.as_bytes().to_vec();
        bytes.push(0);
        self.prop_bytes(name, &bytes);
    }

    fn prop_strings(&mut self, name: &str, values: &[&str]) {
        let mut bytes = Vec::new();
        for value in values {
            bytes.extend_from_slice(value.as_bytes());
            bytes.push(0);
        }
        self.prop_bytes(name, &bytes);
    }

    fn prop_regs(&mut self, regs: &[(u64, u64)], addr_cells: usize, size_cells: usize) {
        let mut bytes = Vec::new();
        let push_cells = |bytes: &mut Vec<u8>, value: u64, cells: usize| {
            if cells == 2 {
                bytes.extend_from_slice(&((value >> 32) as u32).to_be_bytes());
            }
            bytes.extend_from_slice(&(value as u32).to_be_bytes());
        };
        for &(addr, size) in regs {
            push_cells(&mut bytes, addr, addr_cells);
            push_cells(&mut bytes, size, size_cells);
        }
        self.prop_bytes("reg", &bytes);
    }

    fn finish(mut self) -> Vec<u8> {
        self.words.push(0x9);
        let rsv_off = FDT_HEADER_SIZE;
        let rsv_len = 16usize;
        let struct_off = rsv_off + rsv_len;
        let struct_len = self.words.len() * 4;
        let strings_off = struct_off + struct_len;
        let total = strings_off + self.strings.len();
        let mut out = vec![0u8; total];
        let mut put = |off: usize, value: u32| {
            out[off..off + 4].copy_from_slice(&value.to_be_bytes());
        };
        put(0, 0xd00d_feed);
        put(4, total as u32);
        put(8, struct_off as u32);
        put(12, strings_off as u32);
        put(16, rsv_off as u32);
        put(20, 17);
        put(24, 16);
        put(28, 0);
        put(32, self.strings.len() as u32);
        put(36, struct_len as u32);
        for (i, &word) in self.words.iter().enumerate() {
            put(struct_off + i * 4, word);
        }
        out[strings_off..].copy_from_slice(&self.strings);
        out
    }
}

const PHANDLE_GIC: u32 = 1;
const PHANDLE_CRU: u32 = 2;
const PHANDLE_POWER: u32 = 3;

struct DtbSpec {
    vop_status: &'static str,
    hdmi_status: &'static str,
    phy_status: &'static str,
    vop_clocks: Vec<u32>,
    vop_resets: Vec<u32>,
    vop_power_domains: Vec<u32>,
    hdmi_clocks: Vec<u32>,
    hdmi_resets: Vec<u32>,
    hdmi_power_domains: Vec<u32>,
    phy_clocks: Vec<u32>,
    phy_resets: Vec<u32>,
    vop_reg: Option<(u64, u64)>,
    phy_reg: Option<(u64, u64)>,
}

fn flatten_resources(cru_pairs: &[u32], power_ids: &[u32]) -> (Vec<u32>, Vec<u32>) {
    let mut clocks = Vec::new();
    for &id in cru_pairs {
        clocks.extend_from_slice(&[PHANDLE_CRU, id]);
    }
    let mut pds = Vec::new();
    for &pd in power_ids {
        pds.extend_from_slice(&[PHANDLE_POWER, pd]);
    }
    (clocks, pds)
}

impl Default for DtbSpec {
    fn default() -> Self {
        let (vop_clocks, vop_power_domains) = flatten_resources(VOP_FDT_CLOCKS, VOP_FDT_POWER_DOMAINS);
        let (hdmi_clocks, hdmi_power_domains) =
            flatten_resources(HDMI_FDT_CLOCKS, HDMI_FDT_POWER_DOMAINS);
        let mut vop_resets = Vec::new();
        for &id in VOP_FDT_RESETS {
            vop_resets.extend_from_slice(&[PHANDLE_CRU, id]);
        }
        let mut hdmi_resets = Vec::new();
        for &id in HDMI_FDT_RESETS {
            hdmi_resets.extend_from_slice(&[PHANDLE_CRU, id]);
        }
        let mut phy_clocks = Vec::new();
        for &id in &[CLK_USB2PHY_HDPTXRXPHY_REF, PCLK_HDPTX0] {
            phy_clocks.extend_from_slice(&[PHANDLE_CRU, id]);
        }
        let mut phy_resets = Vec::new();
        for &id in &[
            SRST_HDPTX0,
            SRST_P_HDPTX0,
            SRST_HDPTX0_INIT,
            SRST_HDPTX0_CMN,
            SRST_HDPTX0_LANE,
            SRST_HDPTX0_ROPLL,
            SRST_HDPTX0_LCPLL,
        ] {
            phy_resets.extend_from_slice(&[PHANDLE_CRU, id]);
        }
        Self {
            vop_status: "okay",
            hdmi_status: "okay",
            phy_status: "okay",
            vop_clocks,
            vop_resets,
            vop_power_domains,
            hdmi_clocks,
            hdmi_resets,
            hdmi_power_domains,
            phy_clocks,
            phy_resets,
            vop_reg: Some((0xfdd9_0000, 0x4200)),
            phy_reg: Some((0xfed6_0000, 0x2000)),
        }
    }
}

fn build_display_dtb(spec: &DtbSpec) -> Vec<u8> {
    let mut b = DtbBuilder::new();
    b.begin_node("");
    b.prop_u32("#address-cells", 2);
    b.prop_u32("#size-cells", 2);
    b.prop_u32("interrupt-parent", PHANDLE_GIC);

    b.begin_node("interrupt-controller@fe600000");
    b.prop_strings("compatible", &["arm,gic-v3"]);
    b.prop_u32("#interrupt-cells", 3);
    b.prop_u32("phandle", PHANDLE_GIC);
    b.end_node();

    b.begin_node("clock-controller@fd7c0000");
    b.prop_strings("compatible", &["rockchip,rk3588-cru"]);
    b.prop_u32("#clock-cells", 1);
    b.prop_u32("#reset-cells", 1);
    b.prop_u32("phandle", PHANDLE_CRU);
    b.end_node();

    b.begin_node("power-management@fd8d8000");
    b.prop_strings("compatible", &["rockchip,rk3588-pmu", "syscon", "simple-mfd"]);
    b.prop_u32("#power-domain-cells", 1);
    b.prop_u32("phandle", PHANDLE_POWER);
    b.end_node();

    b.begin_node("vop@fdd90000");
    b.prop_strings("compatible", &["rockchip,rk3588-vop"]);
    if let Some((addr, len)) = spec.vop_reg {
        b.prop_regs(&[(addr, len)], 2, 2);
    }
    b.prop_u32s("clocks", &spec.vop_clocks);
    b.prop_u32s("resets", &spec.vop_resets);
    b.prop_u32s("power-domains", &spec.vop_power_domains);
    b.prop_string("status", spec.vop_status);
    b.end_node();

    b.begin_node("hdmi@fde80000");
    b.prop_strings("compatible", &["rockchip,rk3588-dw-hdmi-qp"]);
    b.prop_regs(&[(0xfde8_0000, 0x20000)], 2, 2);
    b.prop_u32s("clocks", &spec.hdmi_clocks);
    b.prop_u32s("resets", &spec.hdmi_resets);
    b.prop_u32s("power-domains", &spec.hdmi_power_domains);
    b.prop_string("status", spec.hdmi_status);
    b.end_node();

    b.begin_node("phy@fed60000");
    b.prop_strings("compatible", &["rockchip,rk3588-hdptx-phy"]);
    if let Some((addr, len)) = spec.phy_reg {
        b.prop_regs(&[(addr, len)], 2, 2);
    }
    b.prop_u32s("clocks", &spec.phy_clocks);
    b.prop_u32s("resets", &spec.phy_resets);
    b.prop_string("status", spec.phy_status);
    b.end_node();

    b.end_node();
    b.finish()
}

fn validate_dtb(spec: &DtbSpec) -> Result<()> {
    let blob = build_display_dtb(spec);
    let dt = DeviceTree::new(&blob).expect("dtb");
    let inv = inventory(&dt);
    let vop = inv.vop2().expect("vop2");
    let hdmi = inv.hdmi().expect("hdmi");
    validate_display_fdt(vop, hdmi)?;
    let phy = dt
        .find_compatible("rockchip,rk3588-hdptx-phy")
        .next()
        .expect("phy");
    validate_hdptx_phy_node(&dt, &phy)
}

#[test]
fn fdt_validation_accepts_full_resources_and_rejects_disabled_or_malformed() {
    assert!(validate_dtb(&DtbSpec::default()).is_ok());

    let mut disabled_vop = DtbSpec::default();
    disabled_vop.vop_status = "disabled";
    assert!(validate_dtb(&disabled_vop).is_err());

    let mut disabled_hdmi = DtbSpec::default();
    disabled_hdmi.hdmi_status = "disabled";
    assert!(validate_dtb(&disabled_hdmi).is_err());

    let mut missing_clock = DtbSpec::default();
    // Remove the DCLK_VOP0 pair (last clock in VOP_FDT_CLOCKS).
    missing_clock.vop_clocks.truncate(missing_clock.vop_clocks.len() - 2);
    assert!(validate_dtb(&missing_clock).is_err());

    let mut unresolved_clock = DtbSpec::default();
    unresolved_clock.vop_clocks[0] = 0xdead;
    assert!(validate_dtb(&unresolved_clock).is_err());

    let mut missing_reset = DtbSpec::default();
    missing_reset.hdmi_resets.truncate(2);
    assert!(validate_dtb(&missing_reset).is_err());

    let mut wrong_power_domain = DtbSpec::default();
    wrong_power_domain.hdmi_power_domains = vec![PHANDLE_POWER, PD_VO0];
    assert!(validate_dtb(&wrong_power_domain).is_err());

    let mut malformed_pd = DtbSpec::default();
    malformed_pd.vop_power_domains = vec![PHANDLE_POWER];
    assert!(validate_dtb(&malformed_pd).is_err());

    let mut vop_without_reg = DtbSpec::default();
    vop_without_reg.vop_reg = None;
    assert!(validate_dtb(&vop_without_reg).is_err());

    let mut disabled_phy = DtbSpec::default();
    disabled_phy.phy_status = "disabled";
    assert!(validate_dtb(&disabled_phy).is_err());

    let mut phy_without_resets = DtbSpec::default();
    phy_without_resets.phy_resets.clear();
    assert!(validate_dtb(&phy_without_resets).is_err());

    let mut phy_without_reg = DtbSpec::default();
    phy_without_reg.phy_reg = None;
    assert!(validate_dtb(&phy_without_reg).is_err());
}
