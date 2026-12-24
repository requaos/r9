//! RK3588S GPU power-domain, clock-gate and optional reset sequencing for the
//! Orange Pi 5 Pro Mali-G610 (Panthor CSF) path.
//!
//! Derived from mainline Linux:
//! - `arch/arm64/boot/dts/rockchip/rk3588-base.dtsi`: `gpu@fb000000` node
//!   (`clocks = <&cru CLK_GPU>, <&cru CLK_GPU_COREGROUP>, <&cru CLK_GPU_STACKS>`,
//!   `power-domains = <&power RK3588_PD_GPU>`, `assigned-clocks =
//!   <&scmi_clk SCMI_CLK_GPU>`, no CRU resets).
//! - `drivers/clk/rockchip/clk-rk3588.c`: GPU composite/gates and GFLAGS
//!   (HIWORD_MASK | SET_TO_DISABLE).
//! - `drivers/clk/rockchip/rst-rk3588.c`: SRST_GPU family in SOFTRST_CON66/67.
//! - `drivers/pmdomain/rockchip/pm-domains.c`: rk3588 PMU offsets and
//!   `DOMAIN_RK3588("gpu", ...)` PMU bit layout for RK3588_PD_GPU.
//! - `include/dt-bindings/{clock,reset}/rockchip,rk3588-cru.h`,
//!   `include/dt-bindings/power/rk3588-power.h`.
//!
//! GPU frequency/voltage scaling is owned by firmware through SCMI
//! (`SCMI_CLK_GPU`; the GPU node only assigns that external clock).  The CRU
//! exposes the `CLK_GPU_SRC` mux/divider (CLKSEL_CON158) and the
//! `CLK_GPU_STACKS` divider (CLKSEL_CON159), but this driver does not write
//! SCMI or reprogram the GPU source PLL.  It enables the mainline CRU gate
//! tree (`CLK_GPU_SRC`, `CLK_GPU`, `CLK_GPU_COREGROUP`, `CLK_GPU_STACKS`) and
//! fails closed if the FDT asks it to apply a CRU-assigned GPU clock rate
//! instead of delegating to SCMI.
//!
//! All hardware access goes through the 32-bit [`RegMmio`] trait; this core
//! is host-testable and `#![forbid(unsafe_code)]`.

#![forbid(unsafe_code)]

use alloc::string::String;
use alloc::vec::Vec;

use port::Result;

use super::rk3588_accel::AccelNode;

/// 32-bit MMIO window implemented by the platform mapping layer or a mock.
pub trait RegMmio {
    fn read32(&self, off: usize) -> u32;
    fn write32(&self, off: usize, val: u32);
}

impl<T: RegMmio + ?Sized> RegMmio for &T {
    fn read32(&self, off: usize) -> u32 {
        (**self).read32(off)
    }
    fn write32(&self, off: usize, val: u32) {
        (**self).write32(off, val);
    }
}

/// Rockchip write-mask-16 encoding: lower 16 bits data, upper 16 mask.
pub const fn hiword_update(val: u32, mask: u32, shift: u32) -> u32 {
    ((val & mask) << shift) | (mask << (shift + 16))
}

// CRU at 0xFD7C0000 (rk3588-base.dtsi cru reg 0x5c000); PMU at 0xFD8D8000
// (rk3588-base.dtsi power-management@fd8d8000 reg 0x400).
pub const CRU_BASE: u64 = 0xFD7C_0000;
pub const CRU_SIZE: usize = 0x5C000;
pub const PMU_BASE: u64 = 0xFD8D_8000;
pub const PMU_SIZE: usize = 0x400;

// drivers/clk/rockchip/clk.h RK3588_* register offsets.
pub const fn cru_clksel_con(n: usize) -> usize {
    0x300 + n * 4
}
pub const fn cru_clkgate_con(n: usize) -> usize {
    0x800 + n * 4
}
pub const fn cru_softrst_con(n: usize) -> usize {
    0xA00 + n * 4
}

// GPU composite source/divider fields (clk-rk3588.c CLK_GPU_SRC, CLK_GPU_STACKS):
// CLK_GPU_SRC: CLKSEL_CON(158), mux shift 5 width 3, div shift 0 width 5.
// CLK_GPU_STACKS: CLKSEL_CON(159), div shift 0 width 5.
pub const GPU_SRC_CLKSEL_REG: usize = cru_clksel_con(158);
pub const GPU_SRC_MUX_SHIFT: u32 = 5;
pub const GPU_SRC_MUX_MASK: u32 = 0x7;
pub const GPU_SRC_DIV_SHIFT: u32 = 0;
pub const GPU_SRC_DIV_MASK: u32 = 0x1F;
pub const GPU_STACKS_CLKSEL_REG: usize = cru_clksel_con(159);
pub const GPU_STACKS_DIV_SHIFT: u32 = 0;
pub const GPU_STACKS_DIV_MASK: u32 = 0x1F;

// Clock IDs (include/dt-bindings/clock/rockchip,rk3588-cru.h).
pub const CLK_GPU_SRC: u32 = 261;
pub const CLK_GPU: u32 = 262;
pub const CLK_GPU_COREGROUP: u32 = 263;
pub const CLK_GPU_STACKS: u32 = 264;
pub const SCMI_CLK_GPU: u32 = 5;

// Reset IDs (include/dt-bindings/reset/rockchip,rk3588-cru.h).  The mainline
// GPU node has no `resets` property; these are mapped for FDTs that describe
// the GPU reset lines (rst-rk3588.c SOFTRST_CON66/67).
pub const SRST_GPU: u32 = 496;
pub const SRST_SYS_GPU: u32 = 497;
pub const SRST_A_S_GPU_BIU: u32 = 498;
pub const SRST_A_M0_GPU_BIU: u32 = 499;
pub const SRST_A_M1_GPU_BIU: u32 = 500;
pub const SRST_A_M2_GPU_BIU: u32 = 501;
pub const SRST_A_M3_GPU_BIU: u32 = 502;
pub const SRST_P_GPU_BIU: u32 = 503;
pub const SRST_P_GPU_PVTM: u32 = 504;
pub const SRST_GPU_PVTM: u32 = 505;
pub const SRST_P_GPU_GRF: u32 = 506;
pub const SRST_GPU_PVTPLL: u32 = 507;
pub const SRST_GPU_JTAG: u32 = 508;

// Power domain IDs (include/dt-bindings/power/rk3588-power.h).
pub const PD_GPU: u32 = 12;

// PMU register offsets (drivers/pmdomain/rockchip/pm-domains.c rk3588_pmu).
pub const PMU_PWR_OFFSET: usize = 0x14C;
pub const PMU_REQ_OFFSET: usize = 0x10C;
pub const PMU_ACK_OFFSET: usize = 0x118;
pub const PMU_IDLE_OFFSET: usize = 0x120;
pub const PMU_MEM_PWR_OFFSET: usize = 0x1A0;
pub const PMU_CHAIN_STATUS_OFFSET: usize = 0x1F0;
pub const PMU_MEM_STATUS_OFFSET: usize = 0x1F8;
pub const PMU_REPAIR_STATUS_OFFSET: usize = 0x290;

pub const GPU_FDT_CLOCKS: &[u32] = &[CLK_GPU, CLK_GPU_COREGROUP, CLK_GPU_STACKS];
pub const GPU_FDT_POWER_DOMAINS: &[u32] = &[PD_GPU];
/// All CRU gates needed for the GPU clock tree, parent first.
pub const GPU_CLOCKS: &[u32] =
    &[CLK_GPU_SRC, CLK_GPU, CLK_GPU_COREGROUP, CLK_GPU_STACKS];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClockGate {
    pub id: u32,
    pub reg: usize,
    pub bit: u8,
}

impl ClockGate {
    pub const fn new(id: u32, reg: usize, bit: u8) -> Self {
        Self { id, reg, bit }
    }
    pub const fn mask(&self) -> u32 {
        1u32 << self.bit
    }
}

/// Map a GPU clock ID to its CRU gate register/bit.  Gates are
/// CLK_GATE_SET_TO_DISABLE with HIWORD_MASK (clk-rk3588.c GFLAGS).
pub const fn gpu_clock_gate(id: u32) -> Option<ClockGate> {
    let (con, bit) = match id {
        CLK_GPU_SRC => (66, 1),
        CLK_GPU => (66, 4),
        CLK_GPU_COREGROUP => (66, 6),
        CLK_GPU_STACKS => (66, 7),
        _ => return None,
    };
    Some(ClockGate::new(id, cru_clkgate_con(con), bit))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ResetLine {
    pub id: u32,
    pub reg: usize,
    pub bit: u8,
}

impl ResetLine {
    pub const fn new(id: u32, reg: usize, bit: u8) -> Self {
        Self { id, reg, bit }
    }
    pub const fn mask(&self) -> u32 {
        1u32 << self.bit
    }
}

/// Map a GPU reset ID to its SOFTRST register/bit (rst-rk3588.c).
pub const fn gpu_reset_line(id: u32) -> Option<ResetLine> {
    let (con, bit) = match id {
        SRST_GPU => (66, 4),
        SRST_SYS_GPU => (66, 5),
        SRST_A_S_GPU_BIU => (66, 8),
        SRST_A_M0_GPU_BIU => (66, 9),
        SRST_A_M1_GPU_BIU => (66, 10),
        SRST_A_M2_GPU_BIU => (66, 11),
        SRST_A_M3_GPU_BIU => (66, 12),
        SRST_P_GPU_BIU => (66, 14),
        SRST_P_GPU_PVTM => (66, 15),
        SRST_GPU_PVTM => (67, 0),
        SRST_P_GPU_GRF => (67, 2),
        SRST_GPU_PVTPLL => (67, 3),
        SRST_GPU_JTAG => (67, 4),
        _ => return None,
    };
    Some(ResetLine::new(id, cru_softrst_con(con), bit))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PowerDomain {
    pub id: u32,
    pub name: &'static str,
    pub pwr_offset: usize,
    pub pwr_mask: u32,
    pub mem_offset: usize,
    pub mem_status_mask: u32,
    pub repair_status_mask: u32,
    pub req_offset: usize,
    pub req_mask: u32,
    pub idle_mask: u32,
    pub ack_mask: u32,
}

/// Map a GPU power domain ID to the rk3588_pm_domains[] bit layout
/// (drivers/pmdomain/rockchip/pm-domains.c; DOMAIN_RK3588).
pub const fn gpu_power_domain(id: u32) -> Option<PowerDomain> {
    match id {
        PD_GPU => Some(PowerDomain {
            id,
            name: "gpu",
            pwr_offset: 0x0,
            pwr_mask: 1 << 0,
            mem_offset: 0x0,
            mem_status_mask: 0,
            repair_status_mask: 1 << 1,
            req_offset: 0x0,
            req_mask: 1 << 0,
            idle_mask: 1 << 0,
            ack_mask: 1 << 0,
        }),
        _ => None,
    }
}

/// Validated GPU FDT resources needed after inventory parsing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GpuResources {
    /// Optional GPU reset lines (none in the mainline `gpu@fb000000` node).
    pub resets: Vec<u32>,
    /// Requested SCMI GPU clock rate, if the FDT assigns `SCMI_CLK_GPU`.
    /// The rate is owned by SCMI firmware, not programmed here.
    pub scmi_clock_rate_hz: Option<u32>,
}

fn clock_controller_path(node: &AccelNode) -> Result<String> {
    if node.clocks.is_empty() {
        return Err("rk3588-gpu-clk: gpu FDT has no clocks");
    }
    if node
        .clocks
        .iter()
        .any(|r| r.controller_path.is_none())
    {
        return Err("rk3588-gpu-clk: unresolved FDT clock reference");
    }
    if node.clocks.iter().any(|r| r.cells.len() != 1) {
        return Err("rk3588-gpu-clk: malformed FDT clock resources");
    }
    for &id in GPU_FDT_CLOCKS {
        if !node
            .clocks
            .iter()
            .any(|r| r.cells.len() == 1 && r.cells[0] == id)
        {
            return Err("rk3588-gpu-clk: gpu FDT missing required clock");
        }
    }
    let first = node
        .clocks
        .iter()
        .find(|r| r.cells.len() == 1 && r.cells[0] == CLK_GPU)
        .and_then(|r| r.controller_path.clone())
        .ok_or("rk3588-gpu-clk: gpu FDT missing required clock")?;
    for &id in GPU_FDT_CLOCKS {
        let Some(reference) = node
            .clocks
            .iter()
            .find(|r| r.cells.len() == 1 && r.cells[0] == id)
        else {
            return Err("rk3588-gpu-clk: gpu FDT missing required clock");
        };
        if reference.controller_path.as_deref() != Some(first.as_str()) {
            return Err("rk3588-gpu-clk: inconsistent FDT clock controller for GPU clocks");
        }
    }
    Ok(first)
}

fn validate_resets(node: &AccelNode) -> Result<Vec<u32>> {
    if node.resets.is_empty() {
        return Ok(Vec::new());
    }
    if node.resets.iter().any(|r| r.controller_path.is_none() || r.cells.len() != 1) {
        return Err("rk3588-gpu-clk: malformed FDT reset resources");
    }
    let mut ids = Vec::with_capacity(node.resets.len());
    for reference in &node.resets {
        let id = reference.cells[0];
        if gpu_reset_line(id).is_none() {
            return Err("rk3588-gpu-clk: unsupported GPU reset id");
        }
        ids.push(id);
    }
    Ok(ids)
}

fn validate_power_domain(node: &AccelNode) -> Result<()> {
    if node.power_domains.is_empty()
        || node
            .power_domains
            .iter()
            .any(|r| r.controller_path.is_none() || r.cells.len() != 1)
    {
        return Err("rk3588-gpu-clk: malformed FDT power-domain resources");
    }
    for &id in GPU_FDT_POWER_DOMAINS {
        if !node
            .power_domains
            .iter()
            .any(|r| r.cells.len() == 1 && r.cells[0] == id)
        {
            return Err("rk3588-gpu-clk: gpu FDT missing required power domain");
        }
    }
    Ok(())
}

fn validate_assigned_clocks(
    node: &AccelNode,
    cru_path: &str,
) -> Result<Option<u32>> {
    if !node.assigned_clock_parents.is_empty() {
        return Err("rk3588-gpu-clk: unsupported assigned clock parent on GPU node");
    }
    if node.assigned_clocks.is_empty() {
        if !node.assigned_clock_rates.is_empty() {
            return Err("rk3588-gpu-clk: assigned clock rates without assigned clocks");
        }
        return Ok(None);
    }
    if node.assigned_clocks.len() > 1 {
        return Err("rk3588-gpu-clk: multiple assigned clocks on GPU node unsupported");
    }
    if !node.assigned_clock_rates.is_empty()
        && node.assigned_clock_rates.len() != node.assigned_clocks.len()
    {
        return Err("rk3588-gpu-clk: malformed assigned clock rates");
    }
    let reference = &node.assigned_clocks[0];
    let Some(controller_path) = reference.controller_path.as_deref() else {
        return Err("rk3588-gpu-clk: unresolved assigned clock reference");
    };
    if reference.cells.len() != 1 {
        return Err("rk3588-gpu-clk: malformed assigned clock reference");
    }
    if controller_path == cru_path {
        return Err(
            "rk3588-gpu-clk: CRU GPU clock rate programming unsupported; SCMI_CLK_GPU manages the GPU clock",
        );
    }
    let lower = controller_path.to_ascii_lowercase();
    let is_scmi = lower.contains("scmi") || lower.contains("protocol@14");
    if !is_scmi || reference.cells[0] != SCMI_CLK_GPU {
        return Err("rk3588-gpu-clk: unsupported assigned clock provider for GPU");
    }
    Ok(node.assigned_clock_rates.first().copied())
}

/// Validate the Mali GPU FDT node's clocks, resets, power domain and assigned
/// clock plumbing before mapping MMIO or touching clocks/power.  Fails closed
/// on disabled nodes, missing/malformed phandle refs, unknown GPU resets and
/// unsupported CRU-assigned GPU clock rates.
pub fn validate_gpu_fdt(node: &AccelNode) -> Result<GpuResources> {
    if node.is_disabled() {
        return Err("rk3588-gpu-clk: gpu FDT node disabled");
    }
    let Some(reg) = node.regs.first() else {
        return Err("rk3588-gpu-clk: gpu FDT node has no reg");
    };
    if reg.addr == 0 || reg.len.unwrap_or(0) == 0 {
        return Err("rk3588-gpu-clk: gpu FDT reg malformed");
    }
    let cru_path = clock_controller_path(node)?;
    let resets = validate_resets(node)?;
    validate_power_domain(node)?;
    let scmi_clock_rate_hz = validate_assigned_clocks(node, &cru_path)?;
    Ok(GpuResources { resets, scmi_clock_rate_hz })
}

/// Driver-facing CRU/PMU controller with bounded polling.
pub struct Rk3588GpuClk<'a, C: RegMmio + ?Sized, P: RegMmio + ?Sized> {
    cru: &'a C,
    pmu: &'a P,
    poll_limit: usize,
    poll_delay_us: u32,
    delay: fn(u32),
}

impl<'a, C: RegMmio + ?Sized, P: RegMmio + ?Sized> Rk3588GpuClk<'a, C, P> {
    pub fn new(cru: &'a C, pmu: &'a P) -> Self {
        Self { cru, pmu, poll_limit: 1000, poll_delay_us: 10, delay: |_| {} }
    }

    pub fn with_delay(mut self, delay: fn(u32), poll_limit: usize, poll_delay_us: u32) -> Self {
        self.delay = delay;
        self.poll_limit = poll_limit.max(1);
        self.poll_delay_us = poll_delay_us;
        self
    }

    fn poll_cru(&self, reg: usize, mask: u32, expected: u32, err: &'static str) -> Result<()> {
        for _ in 0..self.poll_limit {
            if self.cru.read32(reg) & mask == expected {
                return Ok(());
            }
            (self.delay)(self.poll_delay_us);
        }
        Err(err)
    }

    fn poll_pmu(&self, reg: usize, mask: u32, expected: u32, err: &'static str) -> Result<()> {
        for _ in 0..self.poll_limit {
            if self.pmu.read32(reg) & mask == expected {
                return Ok(());
            }
            (self.delay)(self.poll_delay_us);
        }
        Err(err)
    }

    pub fn clock_is_enabled(&self, id: u32) -> Result<bool> {
        let gate = gpu_clock_gate(id)
            .ok_or("rk3588-gpu-clk: unsupported GPU clock id")?;
        Ok(self.cru.read32(gate.reg) & gate.mask() == 0)
    }

    pub fn clock_enable(&self, id: u32) -> Result<()> {
        let gate = gpu_clock_gate(id)
            .ok_or("rk3588-gpu-clk: unsupported GPU clock id")?;
        let mask = gate.mask();
        if self.cru.read32(gate.reg) & mask == 0 {
            return Ok(());
        }
        self.cru.write32(gate.reg, hiword_update(0, mask, 0));
        self.poll_cru(gate.reg, mask, 0, "rk3588-gpu-clk: clock gate enable timeout")
    }

    pub fn clock_disable(&self, id: u32) -> Result<()> {
        let gate = gpu_clock_gate(id)
            .ok_or("rk3588-gpu-clk: unsupported GPU clock id")?;
        let mask = gate.mask();
        if self.cru.read32(gate.reg) & mask == mask {
            return Ok(());
        }
        self.cru.write32(gate.reg, hiword_update(mask, mask, 0));
        self.poll_cru(gate.reg, mask, mask, "rk3588-gpu-clk: clock gate disable timeout")
    }

    /// Enable a group of clocks; on failure roll back only clocks enabled by
    /// this call and return the original error.
    pub fn enable_clocks(&self, ids: &[u32]) -> Result<()> {
        if ids.len() > 64 {
            return Err("rk3588-gpu-clk: too many clocks in group");
        }
        let mut newly_enabled = 0u64;
        for (index, &id) in ids.iter().enumerate() {
            match self.clock_is_enabled(id) {
                Ok(true) => continue,
                Ok(false) => {
                    if let Err(err) = self.clock_enable(id) {
                        self.rollback_clocks(ids, newly_enabled);
                        return Err(err);
                    }
                    newly_enabled |= 1u64 << index;
                }
                Err(err) => {
                    self.rollback_clocks(ids, newly_enabled);
                    return Err(err);
                }
            }
        }
        Ok(())
    }

    fn rollback_clocks(&self, ids: &[u32], mask: u64) {
        for (index, &id) in ids.iter().enumerate().rev() {
            if mask & (1u64 << index) != 0 {
                let _ = self.clock_disable(id);
            }
        }
    }

    pub fn disable_clocks(&self, ids: &[u32]) -> Result<()> {
        let mut first_err = None;
        for &id in ids.iter().rev() {
            if let Err(err) = self.clock_disable(id)
                && first_err.is_none()
            {
                first_err = Some(err);
            }
        }
        match first_err {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    fn enable_gpu_clocks_tracked(&self) -> Result<u64> {
        let mut newly_enabled = 0u64;
        for (index, &id) in GPU_CLOCKS.iter().enumerate() {
            match self.clock_is_enabled(id) {
                Ok(true) => continue,
                Ok(false) => {
                    if let Err(err) = self.clock_enable(id) {
                        self.rollback_clocks(GPU_CLOCKS, newly_enabled);
                        return Err(err);
                    }
                    newly_enabled |= 1u64 << index;
                }
                Err(err) => {
                    self.rollback_clocks(GPU_CLOCKS, newly_enabled);
                    return Err(err);
                }
            }
        }
        Ok(newly_enabled)
    }

    pub fn enable_gpu_clocks(&self) -> Result<()> {
        self.enable_gpu_clocks_tracked().map(|_| ())
    }

    pub fn disable_gpu_clocks(&self) -> Result<()> {
        self.disable_clocks(GPU_CLOCKS)
    }

    pub fn reset_assert(&self, id: u32) -> Result<()> {
        let line = gpu_reset_line(id)
            .ok_or("rk3588-gpu-clk: unsupported GPU reset id")?;
        let mask = line.mask();
        self.cru.write32(line.reg, hiword_update(mask, mask, 0));
        self.poll_cru(line.reg, mask, mask, "rk3588-gpu-clk: reset assert timeout")
    }

    pub fn reset_deassert(&self, id: u32) -> Result<()> {
        let line = gpu_reset_line(id)
            .ok_or("rk3588-gpu-clk: unsupported GPU reset id")?;
        let mask = line.mask();
        self.cru.write32(line.reg, hiword_update(0, mask, 0));
        self.poll_cru(line.reg, mask, 0, "rk3588-gpu-clk: reset deassert timeout")
    }

    pub fn power_domain_is_on(&self, id: u32) -> Result<bool> {
        let pd = gpu_power_domain(id)
            .ok_or("rk3588-gpu-clk: unsupported GPU power domain")?;
        Ok(self.pmu.read32(PMU_REPAIR_STATUS_OFFSET) & pd.repair_status_mask != 0)
    }

    fn pmu_set_idle_request(&self, pd: &PowerDomain, idle: bool) -> Result<()> {
        let w_mask = pd.req_mask << 16;
        let value = if idle { pd.req_mask | w_mask } else { w_mask };
        self.pmu.write32(PMU_REQ_OFFSET + pd.req_offset, value);
        let ack_target = if idle { pd.ack_mask } else { 0 };
        self.poll_pmu(
            PMU_ACK_OFFSET,
            pd.ack_mask,
            ack_target,
            "rk3588-gpu-clk: power-domain idle ack timeout",
        )?;
        let idle_target = if idle { pd.idle_mask } else { 0 };
        self.poll_pmu(
            PMU_IDLE_OFFSET,
            pd.idle_mask,
            idle_target,
            "rk3588-gpu-clk: power-domain idle status timeout",
        )
    }

    pub fn power_domain_on(&self, id: u32) -> Result<()> {
        let pd = gpu_power_domain(id)
            .ok_or("rk3588-gpu-clk: unsupported GPU power domain")?;
        if self.power_domain_is_on(id)? {
            return Ok(());
        }
        let pwr_reg = PMU_PWR_OFFSET + pd.pwr_offset;
        self.pmu.write32(pwr_reg, pd.pwr_mask << 16);
        self.poll_pmu(
            PMU_REPAIR_STATUS_OFFSET,
            pd.repair_status_mask,
            pd.repair_status_mask,
            "rk3588-gpu-clk: power-domain power-on timeout",
        )?;
        if let Err(err) = self.pmu_set_idle_request(&pd, false) {
            let _ = self.pmu_set_idle_request(&pd, true);
            self.pmu.write32(pwr_reg, pd.pwr_mask | (pd.pwr_mask << 16));
            let _ = self.poll_pmu(
                PMU_REPAIR_STATUS_OFFSET,
                pd.repair_status_mask,
                0,
                "rk3588-gpu-clk: power-domain rollback power-off timeout",
            );
            return Err(err);
        }
        Ok(())
    }

    pub fn power_domain_off(&self, id: u32) -> Result<()> {
        let pd = gpu_power_domain(id)
            .ok_or("rk3588-gpu-clk: unsupported GPU power domain")?;
        if !self.power_domain_is_on(id)? {
            return Ok(());
        }
        self.pmu_set_idle_request(&pd, true)?;
        let pwr_reg = PMU_PWR_OFFSET + pd.pwr_offset;
        self.pmu.write32(pwr_reg, pd.pwr_mask | (pd.pwr_mask << 16));
        self.poll_pmu(
            PMU_REPAIR_STATUS_OFFSET,
            pd.repair_status_mask,
            0,
            "rk3588-gpu-clk: power-domain power-off timeout",
        )
    }

    /// Power on PD_GPU, enable the GPU CRU clock gates, then deassert any
    /// optional GPU reset lines.  On failure, steps performed by this call
    /// are rolled back in reverse order, leaving power/clocks/resets off.
    pub fn power_up(&self, resets: &[u32]) -> Result<()> {
        let power_was_on = self.power_domain_is_on(PD_GPU)?;
        if !power_was_on {
            self.power_domain_on(PD_GPU)?;
        }
        let newly_enabled = match self.enable_gpu_clocks_tracked() {
            Ok(mask) => mask,
            Err(err) => {
                if !power_was_on {
                    let _ = self.power_domain_off(PD_GPU);
                }
                return Err(err);
            }
        };
        for (index, &id) in resets.iter().enumerate() {
            if let Err(err) = self.reset_deassert(id) {
                for &prev in &resets[..index] {
                    let _ = self.reset_assert(prev);
                }
                self.rollback_clocks(GPU_CLOCKS, newly_enabled);
                if !power_was_on {
                    let _ = self.power_domain_off(PD_GPU);
                }
                return Err(err);
            }
        }
        Ok(())
    }

    /// Reverse of [`Self::power_up`]: assert optional resets, gate clocks,
    /// then power off PD_GPU.
    pub fn power_down(&self, resets: &[u32]) -> Result<()> {
        for &id in resets {
            self.reset_assert(id)?;
        }
        self.disable_gpu_clocks()?;
        self.power_domain_off(PD_GPU)
    }
}
