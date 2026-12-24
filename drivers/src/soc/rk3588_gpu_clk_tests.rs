//! Host tests for the RK3588 GPU power/clock/reset helper.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use port::fdt::RegBlock;
use super::rk3588_accel::{AccelKind, AccelNode, PhandleRef};
use super::rk3588_gpu_clk::*;

#[derive(Clone, Debug, PartialEq, Eq)]
enum Event {
    CruRead(usize),
    CruWrite(usize),
    PmuRead(usize),
    PmuWrite(usize),
    Delay(u32),
}

#[derive(Clone, Default)]
struct Trace {
    events: Rc<RefCell<Vec<Event>>>,
}

impl Trace {
    fn push(&self, ev: Event) {
        self.events.borrow_mut().push(ev);
    }

    fn events(&self) -> Vec<Event> {
        self.events.borrow().clone()
    }
}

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
    trace: Trace,
}

impl MockCru {
    fn new(trace: &Trace) -> Self {
        Self { state: Rc::new(RefCell::new(CruState::default())), trace: trace.clone() }
    }

    fn init_gpu_gates_disabled(&self) {
        for &id in GPU_CLOCKS {
            let gate = gpu_clock_gate(id).expect("gpu gate");
            self.set_bits(gate.reg, gate.mask());
        }
    }

    fn set_reg(&self, off: usize, val: u32) {
        self.state.borrow_mut().regs.insert(off, val);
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
        self.trace.push(Event::CruRead(off));
        state.regs.get(&off).copied().unwrap_or(0)
    }

    fn write32(&self, off: usize, val: u32) {
        let mut state = self.state.borrow_mut();
        state.writes.push((off, val));
        self.trace.push(Event::CruWrite(off));
        if state.stuck.contains(&off) {
            return;
        }
        let data = val & 0xffff;
        let mask = val >> 16;
        let old = state.regs.get(&off).copied().unwrap_or(0);
        state.regs.insert(off, (old & !mask) | (data & mask));
    }
}

#[derive(Default)]
struct PmuState {
    regs: BTreeMap<usize, u32>,
    writes: Vec<(usize, u32)>,
    reads: Vec<usize>,
    stuck_ack: bool,
    stuck_idle: bool,
    stuck_power: bool,
}

#[derive(Clone)]
struct MockPmu {
    state: Rc<RefCell<PmuState>>,
    trace: Trace,
}

impl MockPmu {
    fn new_off(trace: &Trace) -> Self {
        let mock = Self { state: Rc::new(RefCell::new(PmuState::default())), trace: trace.clone() };
        // Off: PD_GPU power-down bit set, repair-status power-good bit clear.
        mock.set_bits(PMU_PWR_OFFSET, 1 << 0);
        mock.clear_bits(PMU_REPAIR_STATUS_OFFSET, 1 << 1);
        mock
    }

    fn new_on(trace: &Trace) -> Self {
        let mock = Self::new_off(trace);
        mock.clear_bits(PMU_PWR_OFFSET, 1 << 0);
        mock.set_bits(PMU_REPAIR_STATUS_OFFSET, 1 << 1);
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

    fn reg(&self, off: usize) -> u32 {
        self.state.borrow().regs.get(&off).copied().unwrap_or(0)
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
        self.trace.push(Event::PmuRead(off));
        state.regs.get(&off).copied().unwrap_or(0)
    }

    fn write32(&self, off: usize, val: u32) {
        let mut state = self.state.borrow_mut();
        state.writes.push((off, val));
        self.trace.push(Event::PmuWrite(off));
        let data = val & 0xffff;
        let mask = val >> 16;
        let old = state.regs.get(&off).copied().unwrap_or(0);
        let new = (old & !mask) | (data & mask);

        if off == PMU_PWR_OFFSET {
            state.regs.insert(off, new);
            if !state.stuck_power {
                let mut repair = state.regs.get(&PMU_REPAIR_STATUS_OFFSET).copied().unwrap_or(0);
                if mask & 1 != 0 {
                    if new & 1 != 0 {
                        repair &= !(1 << 1);
                    } else {
                        repair |= 1 << 1;
                    }
                }
                state.regs.insert(PMU_REPAIR_STATUS_OFFSET, repair);
            }
            return;
        }

        if off == PMU_REQ_OFFSET {
            state.regs.insert(off, new);
            if mask & 1 != 0 {
                let idle = new & 1 != 0;
                if !state.stuck_ack {
                    let mut ack = state.regs.get(PMU_ACK_OFFSET).copied().unwrap_or(0);
                    if idle {
                        ack |= 1;
                    } else {
                        ack &= !1;
                    }
                    state.regs.insert(PMU_ACK_OFFSET, ack);
                }
                if !state.stuck_idle {
                    let mut idle_reg = state.regs.get(PMU_IDLE_OFFSET).copied().unwrap_or(0);
                    if idle {
                        idle_reg |= 1;
                    } else {
                        idle_reg &= !1;
                    }
                    state.regs.insert(PMU_IDLE_OFFSET, idle_reg);
                }
            }
            return;
        }

        state.regs.insert(off, new);
    }
}

fn controller<'a>(
    cru: &'a MockCru,
    pmu: &'a MockPmu,
    delay: fn(u32),
) -> Rk3588GpuClk<'a, MockCru, MockPmu> {
    Rk3588GpuClk::new(cru, pmu).with_delay(delay, 4, 0)
}

fn no_delay(_us: u32) {}

fn cru_ref(cells: &[u32]) -> PhandleRef {
    PhandleRef {
        phandle: 2,
        controller_path: Some(String::from("/clock-controller@fd7c0000")),
        cells: cells.to_vec(),
    }
}

fn scmi_ref(cells: &[u32]) -> PhandleRef {
    PhandleRef {
        phandle: 9,
        controller_path: Some(String::from("/firmware/scmi/protocol@14")),
        cells: cells.to_vec(),
    }
}

fn power_ref(cells: &[u32]) -> PhandleRef {
    PhandleRef {
        phandle: 5,
        controller_path: Some(String::from("/power-management@fd8d8000/power-controller")),
        cells: cells.to_vec(),
    }
}

fn valid_gpu_node() -> AccelNode {
    AccelNode {
        kind: AccelKind::Mali,
        name: String::from("gpu@fb000000"),
        path: String::from("/gpu@fb000000"),
        compatible: vec![
            String::from("rockchip,rk3588-mali"),
            String::from("arm,mali-valhall-csf"),
        ],
        matched_compatible: String::from("rockchip,rk3588-mali"),
        status: Some(String::from("okay")),
        regs: vec![RegBlock { addr: 0xfb00_0000, len: Some(0x20_0000) }],
        interrupt_parent_phandle: Some(1),
        interrupt_parent_path: Some(String::from("/interrupt-controller@fe600000")),
        interrupt_cells: Some(3),
        raw_interrupts: vec![0, 150, 4, 0, 151, 4, 0, 152, 4],
        interrupts: Vec::new(),
        interrupt_names: vec![
            String::from("job"),
            String::from("mmu"),
            String::from("gpu"),
        ],
        clocks: vec![
            cru_ref(&[CLK_GPU]),
            cru_ref(&[CLK_GPU_COREGROUP]),
            cru_ref(&[CLK_GPU_STACKS]),
            scmi_ref(&[SCMI_CLK_GPU]),
        ],
        clock_names: vec![
            String::from("core"),
            String::from("coregroup"),
            String::from("stacks"),
            String::from("gpu"),
        ],
        resets: Vec::new(),
        reset_names: Vec::new(),
        power_domains: vec![power_ref(&[PD_GPU])],
        power_domain_names: vec![String::from("domain")],
        iommus: Vec::new(),
        iommu_names: Vec::new(),
        assigned_clocks: vec![scmi_ref(&[SCMI_CLK_GPU])],
        assigned_clock_parents: Vec::new(),
        assigned_clock_rates: vec![200_000_000],
        has_operating_points_v2: false,
        operating_points_v2: Vec::new(),
    }
}

#[test]
fn gpu_clock_reset_and_power_domain_tables_match_mainline_bits() {
    assert_eq!(cru_clkgate_con(66), 0x908);
    assert_eq!(cru_softrst_con(66), 0xB08);
    assert_eq!(cru_clksel_con(158), 0x578);
    assert_eq!(cru_clksel_con(159), 0x57C);

    let gpu = gpu_clock_gate(CLK_GPU).expect("CLK_GPU gate");
    assert_eq!((gpu.reg, gpu.bit), (0x908, 4));
    let src = gpu_clock_gate(CLK_GPU_SRC).expect("CLK_GPU_SRC gate");
    assert_eq!((src.reg, src.bit), (0x908, 1));
    let coregroup = gpu_clock_gate(CLK_GPU_COREGROUP).expect("CLK_GPU_COREGROUP gate");
    assert_eq!((coregroup.reg, coregroup.bit), (0x908, 6));
    let stacks = gpu_clock_gate(CLK_GPU_STACKS).expect("CLK_GPU_STACKS gate");
    assert_eq!((stacks.reg, stacks.bit), (0x908, 7));
    assert!(gpu_clock_gate(9999).is_none());

    assert_eq!(GPU_SRC_CLKSEL_REG, cru_clksel_con(158));
    assert_eq!(GPU_STACKS_CLKSEL_REG, cru_clksel_con(159));

    assert_eq!(
        gpu_reset_line(SRST_GPU).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(66), 4))
    );
    assert_eq!(
        gpu_reset_line(SRST_SYS_GPU).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(66), 5))
    );
    assert_eq!(
        gpu_reset_line(SRST_A_S_GPU_BIU).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(66), 8))
    );
    assert_eq!(
        gpu_reset_line(SRST_A_M3_GPU_BIU).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(66), 12))
    );
    assert_eq!(
        gpu_reset_line(SRST_P_GPU_BIU).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(66), 14))
    );
    assert_eq!(
        gpu_reset_line(SRST_GPU_PVTM).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(67), 0))
    );
    assert_eq!(
        gpu_reset_line(SRST_GPU_JTAG).map(|r| (r.reg, r.bit)),
        Some((cru_softrst_con(67), 4))
    );
    assert!(gpu_reset_line(9999).is_none());

    let pd = gpu_power_domain(PD_GPU).expect("PD_GPU");
    assert_eq!(pd.id, 12);
    assert_eq!(pd.name, "gpu");
    assert_eq!(pd.pwr_offset, 0);
    assert_eq!(pd.pwr_mask, 1 << 0);
    assert_eq!(pd.mem_status_mask, 0);
    assert_eq!(pd.repair_status_mask, 1 << 1);
    assert_eq!(pd.req_offset, 0);
    assert_eq!(pd.req_mask, 1 << 0);
    assert_eq!(pd.idle_mask, 1 << 0);
    assert_eq!(pd.ack_mask, 1 << 0);
    assert!(gpu_power_domain(13).is_none());

    for &id in GPU_FDT_CLOCKS {
        assert!(gpu_clock_gate(id).is_some(), "clock {id} missing gate");
    }
    assert_eq!(GPU_FDT_POWER_DOMAINS, &[PD_GPU]);
    assert_eq!(GPU_CLOCKS, &[CLK_GPU_SRC, CLK_GPU, CLK_GPU_COREGROUP, CLK_GPU_STACKS]);
}

#[test]
fn gpu_clock_gate_enable_disable_polls_and_is_idempotent() {
    let trace = Trace::default();
    let cru = MockCru::new(&trace);
    let pmu = MockPmu::new_off(&trace);
    cru.init_gpu_gates_disabled();
    let clk = controller(&cru, &pmu, no_delay);
    let gate = gpu_clock_gate(CLK_GPU).expect("gate");

    assert!(!clk.clock_is_enabled(CLK_GPU).unwrap());
    clk.clock_enable(CLK_GPU).unwrap();
    assert_eq!(cru.reg(gate.reg) & gate.mask(), 0);
    assert_eq!(cru.writes_at(gate.reg).last().copied(), Some(gate.mask() << 16));

    cru.clear_log();
    clk.clock_enable(CLK_GPU).unwrap();
    assert!(cru.writes_at(gate.reg).is_empty(), "already enabled gate must not rewrite");

    cru.clear_log();
    clk.clock_disable(CLK_GPU).unwrap();
    assert_eq!(cru.reg(gate.reg) & gate.mask(), gate.mask());
    assert_eq!(
        cru.writes_at(gate.reg).last().copied(),
        Some(gate.mask() | (gate.mask() << 16))
    );
    cru.clear_log();
    clk.clock_disable(CLK_GPU).unwrap();
    assert!(cru.writes_at(gate.reg).is_empty(), "already disabled gate must not rewrite");

    cru.clear_log();
    assert!(clk.clock_enable(9999).is_err());
    assert!(clk.clock_disable(9999).is_err());
    assert!(cru.writes().is_empty());
}

#[test]
fn gpu_clock_group_enable_rolls_back_and_timeout_is_bounded() {
    let trace = Trace::default();
    let cru = MockCru::new(&trace);
    let pmu = MockPmu::new_off(&trace);
    cru.init_gpu_gates_disabled();
    let clk = controller(&cru, &pmu, no_delay);

    let first = gpu_clock_gate(CLK_GPU_SRC).expect("src");
    let second = gpu_clock_gate(CLK_GPU).expect("core");
    cru.set_stuck(second.reg);

    let reads_before = cru.state.borrow().reads.len();
    let err = clk.enable_gpu_clocks().unwrap_err();
    assert!(err.contains("timeout"), "unexpected err: {err}");
    assert_eq!(cru.reg(first.reg) & first.mask(), first.mask(), "first gate rolled back off");
    assert_eq!(cru.reg(second.reg) & second.mask(), second.mask(), "stuck gate stays gated");
    let reads = cru.state.borrow().reads.len() - reads_before;
    assert!(reads <= 16, "gate polling must be bounded, read {reads} times");
    assert!(
        cru.writes().iter().all(|(off, _)| *off == first.reg || *off == second.reg),
        "no unrelated clock registers written on failure"
    );

    // Disabling the whole group is idempotent when already gated.
    cru.clear_log();
    clk.disable_gpu_clocks().unwrap();
    assert!(cru.writes().is_empty(), "all gates already disabled: no writes");
}

#[test]
fn gpu_power_domain_on_off_sequences_match_pmu_fields_and_poll_ack_idle() {
    let trace = Trace::default();
    let cru = MockCru::new(&trace);
    let pmu = MockPmu::new_off(&trace);
    let clk = controller(&cru, &pmu, no_delay);

    assert!(!clk.power_domain_is_on(PD_GPU).unwrap());
    clk.power_domain_on(PD_GPU).unwrap();
    assert!(clk.power_domain_is_on(PD_GPU).unwrap());
    assert_eq!(
        pmu.writes_at(PMU_PWR_OFFSET).last().copied(),
        Some(1 << 16),
        "power-on clears PD_GPU power-down bit via hiword mask"
    );
    assert_eq!(
        pmu.writes_at(PMU_REQ_OFFSET).last().copied(),
        Some(1 << 16),
        "power-on releases PD_GPU idle request"
    );
    assert!(
        pmu.state.borrow().reads.contains(&PMU_ACK_OFFSET)
            && pmu.state.borrow().reads.contains(&PMU_IDLE_OFFSET),
        "power-on must poll ack and idle status"
    );
    let order = pmu.write_order();
    let pwr_pos = order.iter().position(|&o| o == PMU_PWR_OFFSET).unwrap();
    let req_pos = order.iter().position(|&o| o == PMU_REQ_OFFSET).unwrap();
    assert!(pwr_pos < req_pos, "power-on precedes idle release: {order:?}");

    // Idempotent: already on -> no PMU writes.
    pmu.clear_log();
    clk_assert_idempotent(&clk, &pmu);

    clk.power_domain_off(PD_GPU).unwrap();
    assert!(!clk.power_domain_is_on(PD_GPU).unwrap());
    assert_eq!(
        pmu.writes_at(PMU_REQ_OFFSET).last().copied(),
        Some(1 | (1 << 16)),
        "power-off asserts PD_GPU idle request"
    );
    assert_eq!(
        pmu.writes_at(PMU_PWR_OFFSET).last().copied(),
        Some(1 | (1 << 16)),
        "power-off sets PD_GPU power-down bit"
    );
    let order = pmu.write_order();
    let req_pos = order.iter().position(|&o| o == PMU_REQ_OFFSET).unwrap();
    let pwr_pos = order.iter().position(|&o| o == PMU_PWR_OFFSET).unwrap();
    assert!(req_pos < pwr_pos, "idle request precedes power-off: {order:?}");

    // Idempotent off.
    pmu.clear_log();
    clk.power_domain_off(PD_GPU).unwrap();
    assert!(pmu.state.borrow().writes.is_empty(), "already off: no PMU writes");

    assert!(clk.power_domain_on(9999).is_err());
    assert!(clk.power_domain_off(9999).is_err());
    assert!(clk.power_domain_is_on(9999).is_err());
}

fn clk_assert_idempotent(clk: &Rk3588GpuClk<'_, MockCru, MockPmu>, pmu: &MockPmu) {
    clk.power_domain_on(PD_GPU).unwrap();
    assert!(pmu.state.borrow().writes.is_empty(), "already on: no PMU writes");
}

#[test]
fn gpu_power_domain_timeouts_are_bounded_and_clean_up() {
    // ACK timeout while powering off leaves power-down write untouched.
    let trace = Trace::default();
    let cru = MockCru::new(&trace);
    let pmu = MockPmu::new_on(&trace);
    let clk = controller(&cru, &pmu, no_delay);
    pmu.set_stuck_ack(true);
    let err = clk.power_domain_off(PD_GPU).unwrap_err();
    assert!(err.contains("ack") || err.contains("timeout"), "unexpected err: {err}");
    assert!(pmu.writes_at(PMU_PWR_OFFSET).is_empty());
    assert!(clk.power_domain_is_on(PD_GPU).unwrap());

    // Idle-status timeout also leaves power untouched.
    let trace = Trace::default();
    let cru = MockCru::new(&trace);
    let pmu = MockPmu::new_on(&trace);
    let clk = controller(&cru, &pmu, no_delay);
    pmu.set_stuck_idle(true);
    let err = clk.power_domain_off(PD_GPU).unwrap_err();
    assert!(err.contains("idle") || err.contains("timeout"), "unexpected err: {err}");
    assert!(pmu.writes_at(PMU_PWR_OFFSET).is_empty());

    // Power-good timeout on power-on never releases the idle request.
    let trace = Trace::default();
    let cru = MockCru::new(&trace);
    let pmu = MockPmu::new_off(&trace);
    let clk = controller(&cru, &pmu, no_delay);
    pmu.set_stuck_power(true);
    let err = clk.power_domain_on(PD_GPU).unwrap_err();
    assert!(err.contains("power") || err.contains("timeout"), "unexpected err: {err}");
    assert!(pmu.writes_at(PMU_REQ_OFFSET).is_empty(), "no idle release after failed power-on");
    assert!(!clk.power_domain_is_on(PD_GPU).unwrap());

    // Idle-release timeout after power-on rolls power back off.
    let trace = Trace::default();
    let cru = MockCru::new(&trace);
    let pmu = MockPmu::new_off(&trace);
    let clk = controller(&cru, &pmu, no_delay);
    pmu.set_stuck_ack(true);
    let err = clk.power_domain_on(PD_GPU).unwrap_err();
    assert!(err.contains("ack") || err.contains("timeout"), "unexpected err: {err}");
    assert!(!clk.power_domain_is_on(PD_GPU).unwrap(), "power must roll back off");
    assert_eq!(
        pmu.reg(PMU_PWR_OFFSET) & 1,
        1,
        "power-down bit restored after rollback"
    );

    // Timeout polling is bounded by poll_limit.
    let trace = Trace::default();
    let cru = MockCru::new(&trace);
    let pmu = MockPmu::new_off(&trace);
    let clk = Rk3588GpuClk::new(&cru, &pmu).with_delay(no_delay, 3, 0);
    pmu.set_stuck_power(true);
    let reads_before = pmu.state.borrow().reads.len();
    let err = clk.power_domain_on(PD_GPU).unwrap_err();
    assert!(err.contains("power") || err.contains("timeout"));
    let reads = pmu.state.borrow().reads.len() - reads_before;
    assert!(reads <= 8, "power poll bounded by poll_limit=3, read {reads} times");
}

#[test]
fn gpu_reset_lines_assert_deassert_and_timeout_are_bounded() {
    let trace = Trace::default();
    let cru = MockCru::new(&trace);
    let pmu = MockPmu::new_off(&trace);
    let clk = controller(&cru, &pmu, no_delay);

    let line = gpu_reset_line(SRST_GPU).expect("SRST_GPU");
    clk.reset_assert(SRST_GPU).unwrap();
    assert_eq!(cru.reg(line.reg) & line.mask(), line.mask());
    assert_eq!(
        cru.writes_at(line.reg).last().copied(),
        Some(line.mask() | (line.mask() << 16))
    );

    cru.clear_log();
    clk.reset_deassert(SRST_GPU).unwrap();
    assert_eq!(cru.reg(line.reg) & line.mask(), 0);
    assert_eq!(cru.writes_at(line.reg).last().copied(), Some(line.mask() << 16));

    cru.clear_log();
    let line = gpu_reset_line(SRST_SYS_GPU).expect("SRST_SYS_GPU");
    cru.set_stuck(line.reg);
    let err = clk.reset_assert(SRST_SYS_GPU).unwrap_err();
    assert!(err.contains("timeout"), "unexpected err: {err}");
    let reads = cru
        .state
        .borrow()
        .reads
        .iter()
        .filter(|&&off| off == line.reg)
        .count();
    assert!(reads <= 6, "reset poll bounded, read {reads} times");

    cru.clear_log();
    assert!(clk.reset_assert(9999).is_err());
    assert!(clk.reset_deassert(9999).is_err());
    assert!(cru.writes().is_empty());
}

#[test]
fn gpu_power_up_down_order_power_clocks_resets_and_roll_back_on_failure() {
    let trace = Trace::default();
    let cru = MockCru::new(&trace);
    let pmu = MockPmu::new_off(&trace);
    cru.init_gpu_gates_disabled();
    let clk = Rk3588GpuClk::new(&cru, &pmu).with_delay(no_delay, 4, 0);

    clk.power_up(&[SRST_GPU]).unwrap();
    assert!(clk.power_domain_is_on(PD_GPU).unwrap());
    for &id in GPU_CLOCKS {
        assert!(clk.clock_is_enabled(id).unwrap(), "clock {id} enabled");
    }
    let events = trace.events();
    let pos = |needle: Event| events.iter().position(|e| *e == needle);
    let pwr = pos(Event::PmuWrite(PMU_PWR_OFFSET)).expect("power write");
    let req = pos(Event::PmuWrite(PMU_REQ_OFFSET)).expect("idle release write");
    let gate = pos(Event::CruWrite(cru_clkgate_con(66))).expect("clock gate write");
    let rst = pos(Event::CruWrite(cru_softrst_con(66))).expect("reset write");
    assert!(pwr < req, "power before idle release");
    assert!(req < gate, "power before clocks");
    assert!(gate < rst, "clocks before reset deassert");
    let line = gpu_reset_line(SRST_GPU).expect("reset");
    assert_eq!(cru.reg(line.reg) & line.mask(), 0, "reset deasserted");

    // Power down: assert resets, gate clocks, idle, then power off.
    trace.events.borrow_mut().clear();
    cru.clear_log();
    pmu.clear_log();
    clk.power_down(&[SRST_GPU]).unwrap();
    assert_eq!(cru.reg(line.reg) & line.mask(), line.mask(), "reset asserted on down");
    for &id in GPU_CLOCKS {
        assert!(!clk.clock_is_enabled(id).unwrap(), "clock {id} disabled");
    }
    assert!(!clk.power_domain_is_on(PD_GPU).unwrap());
    let events = trace.events();
    let pos = |needle: Event| events.iter().position(|e| *e == needle);
    let rst = pos(Event::CruWrite(cru_softrst_con(66))).expect("reset assert");
    let gate = pos(Event::CruWrite(cru_clkgate_con(66))).expect("clock gate disable");
    let req = pos(Event::PmuWrite(PMU_REQ_OFFSET)).expect("idle request");
    let pwr = pos(Event::PmuWrite(PMU_PWR_OFFSET)).expect("power off");
    assert!(rst < gate, "reset assert before clocks off");
    assert!(gate < req, "clocks off before idle request");
    assert!(req < pwr, "idle request before power off");

    // Power-up failure at the clock step rolls power and partial clocks back.
    let trace = Trace::default();
    let cru = MockCru::new(&trace);
    let pmu = MockPmu::new_off(&trace);
    cru.init_gpu_gates_disabled();
    let clk = Rk3588GpuClk::new(&cru, &pmu).with_delay(no_delay, 4, 0);
    let stuck = gpu_clock_gate(CLK_GPU_COREGROUP).expect("coregroup");
    cru.set_stuck(stuck.reg);
    let err = clk.power_up(&[SRST_GPU]).unwrap_err();
    assert!(err.contains("timeout"), "unexpected err: {err}");
    assert!(!clk.power_domain_is_on(PD_GPU).unwrap(), "power rolled back off");
    for &id in GPU_CLOCKS {
        let gate = gpu_clock_gate(id).expect("gate");
        assert_eq!(cru.reg(gate.reg) & gate.mask(), gate.mask(), "clock {id} rolled back off");
    }

    // Power-up failure at the reset step rolls clocks and power back.
    let trace = Trace::default();
    let cru = MockCru::new(&trace);
    let pmu = MockPmu::new_off(&trace);
    cru.init_gpu_gates_disabled();
    let clk = Rk3588GpuClk::new(&cru, &pmu).with_delay(no_delay, 4, 0);
    let rst = gpu_reset_line(SRST_SYS_GPU).expect("reset");
    cru.set_stuck(rst.reg);
    let err = clk.power_up(&[SRST_GPU, SRST_SYS_GPU]).unwrap_err();
    assert!(err.contains("timeout"), "unexpected err: {err}");
    assert!(!clk.power_domain_is_on(PD_GPU).unwrap());
    for &id in GPU_CLOCKS {
        let gate = gpu_clock_gate(id).expect("gate");
        assert_eq!(cru.reg(gate.reg) & gate.mask(), gate.mask(), "clock {id} rolled back off");
    }
}

#[test]
fn gpu_fdt_validation_accepts_mainline_node_and_external_scmi_clock() {
    let node = valid_gpu_node();
    let resources = validate_gpu_fdt(&node).expect("valid mainline-like GPU node");
    assert!(resources.resets.is_empty());
    assert_eq!(resources.scmi_clock_rate_hz, Some(200_000_000));

    let mut plain = valid_gpu_node();
    plain.clocks.truncate(3);
    plain.clock_names.truncate(3);
    plain.assigned_clocks.clear();
    plain.assigned_clock_rates.clear();
    let resources = validate_gpu_fdt(&plain).expect("no assigned clocks");
    assert_eq!(resources.scmi_clock_rate_hz, None);

    let mut reset_node = valid_gpu_node();
    add_optional_resets(&mut reset_node);
    let resources = validate_gpu_fdt(&reset_node).expect("optional GPU reset");
    assert_eq!(resources.resets, vec![SRST_GPU, SRST_SYS_GPU]);
}

fn add_optional_resets(node: &mut AccelNode) {
    node.resets = vec![cru_ref(&[SRST_GPU]), cru_ref(&[SRST_SYS_GPU])];
    node.reset_names = vec![String::from("gpu"), String::from("sys")];
}

#[test]
fn gpu_fdt_validation_fails_closed_on_disabled_or_malformed_resources() {
    let mut node = valid_gpu_node();
    node.status = Some(String::from("disabled"));
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("disabled"));

    let mut node = valid_gpu_node();
    node.regs.clear();
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("no reg"));

    let mut node = valid_gpu_node();
    node.regs = vec![RegBlock { addr: 0, len: Some(0x20_0000) }];
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("reg malformed"));

    let mut node = valid_gpu_node();
    node.regs = vec![RegBlock { addr: 0xfb00_0000, len: Some(0) }];
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("reg malformed"));

    let mut node = valid_gpu_node();
    node.clock_names.truncate(3);
    node.clocks = cru_ref_only_clocks();
    assert!(validate_gpu_fdt(&node).is_ok());

    let mut node = valid_gpu_node();
    node.clocks.clear();
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("no clocks"));

    let mut node = valid_gpu_node();
    node.clocks[0].controller_path = None;
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("unresolved"));

    let mut node = valid_gpu_node();
    node.clocks[0].cells.clear();
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("malformed"));

    let mut node = valid_gpu_node();
    node.clocks.remove(1);
    node.clock_names.truncate(3);
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("missing required clock"));

    let mut node = valid_gpu_node();
    node.clocks[0].cells = vec![CLK_GPU, 0];
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("malformed"));

    let mut node = valid_gpu_node();
    node.power_domains.clear();
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("malformed FDT power-domain"));

    let mut node = valid_gpu_node();
    node.power_domains[0].controller_path = None;
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("malformed FDT power-domain"));

    let mut node = valid_gpu_node();
    node.power_domains[0].cells.clear();
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("malformed FDT power-domain"));

    let mut node = valid_gpu_node();
    node.power_domains = vec![power_ref(&[13])];
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("missing required power domain"));

    let mut node = valid_gpu_node();
    node.resets = vec![cru_ref(&[1])];
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("unsupported GPU reset"));

    let mut node = valid_gpu_node();
    node.resets = vec![PhandleRef {
        phandle: 2,
        controller_path: None,
        cells: vec![SRST_GPU],
    }];
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("malformed FDT reset"));

    let mut node = valid_gpu_node();
    node.resets = vec![cru_ref(&[SRST_GPU, 0])];
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("malformed FDT reset"));
}

fn cru_ref_only_clocks() -> Vec<PhandleRef> {
    vec![
        cru_ref(&[CLK_GPU]),
        cru_ref(&[CLK_GPU_COREGROUP]),
        cru_ref(&[CLK_GPU_STACKS]),
    ]
}

#[test]
fn gpu_fdt_validation_fails_closed_on_unsupported_cru_or_bad_assigned_clocks() {
    let mut node = valid_gpu_node();
    node.assigned_clocks = vec![cru_ref(&[CLK_GPU])];
    node.assigned_clock_rates = vec![200_000_000];
    let err = validate_gpu_fdt(&node).unwrap_err();
    assert!(err.contains("CRU"), "unexpected err: {err}");

    let mut node = valid_gpu_node();
    node.assigned_clocks = vec![cru_ref(&[CLK_GPU])];
    node.assigned_clock_rates.clear();
    assert!(validate_gpu_fdt(&node).is_err(), "CRU assigned clock source is unsupported");

    let mut node = valid_gpu_node();
    node.assigned_clocks[0].controller_path = None;
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("unresolved"));

    let mut node = valid_gpu_node();
    node.assigned_clocks[0].cells.clear();
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("malformed"));

    let mut node = valid_gpu_node();
    node.assigned_clock_rates = vec![200_000_000, 100_000_000];
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("assigned clock"));

    let mut node = valid_gpu_node();
    node.assigned_clocks = vec![PhandleRef {
        phandle: 12,
        controller_path: Some(String::from("/some-other-clock-provider")),
        cells: vec![SCMI_CLK_GPU],
    }];
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("assigned clock"));

    let mut node = valid_gpu_node();
    node.assigned_clocks = vec![scmi_ref(&[99])];
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("assigned clock"));

    let mut node = valid_gpu_node();
    node.assigned_clock_parents = vec![scmi_ref(&[SCMI_CLK_GPU])];
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("assigned clock parent"));

    let mut node = valid_gpu_node();
    node.assigned_clocks.push(scmi_ref(&[SCMI_CLK_GPU]));
    node.assigned_clock_rates.push(300_000_000);
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("assigned clock"));
}

#[test]
fn gpu_fdt_validation_uses_resolved_cru_controller_path() {
    let mut node = valid_gpu_node();
    // All required clocks must come from one resolved controller path.
    node.clocks[1].controller_path = Some(String::from("/other-clock-controller"));
    assert!(validate_gpu_fdt(&node).unwrap_err().contains("clock controller"));

    // An assigned consumer clock from SCMI is accepted regardless of the
    // controller node's path spelling as long as it is resolved.
    let mut node = valid_gpu_node();
    node.assigned_clocks[0].controller_path = Some(String::from("/firmware/scmi-clocks"));
    let resources = validate_gpu_fdt(&node).ok().expect("resolved non-CRU assigned clock");
    assert_eq!(resources.scmi_clock_rate_hz, Some(200_000_000));
}
