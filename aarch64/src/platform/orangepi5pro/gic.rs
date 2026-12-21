//! RK3588S ARM GIC-600 (GICv3) distributor/redistributor + ITS0 bring-up.
//!
//! GICD lives at 0xFE60_0000 and the eight 128 KiB redistributor frames at
//! 0xFE68_0000; ITS0 is at 0xFE64_0000 and is driven through the shared,
//! non-coherent `drivers::gicv3_its` core (GIC-600 ITS/LPI tables are marked
//! `dma-noncoherent` in the RK3588 DTs).

#![allow(dead_code)]

use core::arch::asm;
use core::cell::SyncUnsafeCell;

use aarch64_cpu::registers::{MPIDR_EL1, Readable};

use port::Result;
use port::fdt::DeviceTree;
use port::mem::PhysRange;

use super::drivers::{map_block, Mmio};
#[cfg(any(test, feature = "drv-gicv3-its"))]
use super::drivers::{alloc_contig_dma, ContigDma};

#[cfg(not(test))]
use port::println;

pub const SPURIOUS_INTID: u32 = 1023;

pub const GICD_FALLBACK_BASE: u64 = 0xFE60_0000;
pub const GICR_FALLBACK_BASE: u64 = 0xFE68_0000;
pub const ITS0_FALLBACK_BASE: u64 = 0xFE64_0000;
pub const GICD_SIZE: usize = 0x1_0000;
pub const GICR_SIZE: usize = 0x10_0000;

// Distributor (GICD) register offsets.
pub const GICD_CTLR: usize = 0x000;
pub const GICD_TYPER: usize = 0x004;
pub const GICD_IGROUPR0: usize = 0x080;
pub const GICD_ISENABLER0: usize = 0x100;
pub const GICD_IPRIORITYR0: usize = 0x400;
pub const GICD_ICFGR0: usize = 0xC00;
pub const GICD_IROUTER0: usize = 0x6000;

const GICD_CTLR_ENABLE_GRP1NS: u32 = 1 << 1;
const GICD_CTLR_ARE_NS: u32 = 1 << 5;
const GICD_CTLR_RWP: u32 = 1 << 31;

// Redistributor RD-frame register offsets.
pub const GICR_TYPER: usize = 0x008;
pub const GICR_WAKER: usize = 0x014;
const GICR_TYPER_LAST: u64 = 1 << 4;
const GICR_WAKER_PROCESSOR_SLEEP: u32 = 1 << 1;
const GICR_WAKER_CHILDREN_ASLEEP: u32 = 1 << 2;

// SGI-frame offsets (the SGI frame follows each RD frame at +64 KiB).
pub const GICR_IGROUPR0: usize = 0x080;
pub const GICR_ISENABLER0: usize = 0x100;
pub const GICR_IPRIORITYR0: usize = 0x400;
pub const GICR_ICFGR0: usize = 0xC00;

const GICR_RD_FRAME_SIZE: usize = 0x10000;
const GICR_REDIST_STRIDE: usize = 2 * GICR_RD_FRAME_SIZE;
const GICR_SCAN_MAX: usize = 8;

struct Gicv3 {
    gicd: Mmio,
    gicr: Mmio,
    /// The boot CPU's affinity in GICD_IROUTER form.
    routing: u64,
    /// Offset of the boot CPU's SGI frame within `gicr`.
    sgi_base: usize,
    /// Number of redistributor frames mapped.
    frames: usize,
    /// Physical base of GICR (for ITS MAPC target addressing).
    gicr_base: u64,
}

fn sgi1r_for_mpidr(mpidr: u64, sgi_id: u8) -> u64 {
    let aff0 = mpidr & 0xff;
    let aff1 = (mpidr >> 8) & 0xff;
    let aff2 = (mpidr >> 16) & 0xff;
    let aff3 = (mpidr >> 32) & 0xff;
    let rs = (aff0 >> 4) & 0xf;
    let target_list = 1u64 << (aff0 & 0xf);
    target_list
        | (aff1 << 16)
        | ((u64::from(sgi_id) & 0xF) << 24)
        | (aff2 << 32)
        | (rs << 44)
        | (aff3 << 48)
}

fn active_sgi_frame_base(frames: usize, mpidr: u64) -> Option<usize> {
    let linear_cpu = (((mpidr >> 8) & 0xff) << 4) | (mpidr & 0xff);
    if frames == 0 {
        return None;
    }
    if linear_cpu != 0 && (linear_cpu as usize) >= frames {
        return None;
    }
    Some(linear_cpu as usize)
}

/// Configure one SGI/PPI (intid < 32) in the given SGI frame.
fn configure_sgi_or_ppi(gicr: &Mmio, sgi_base: usize, intid: usize, prio: u8) {
    if intid >= 32 {
        return;
    }
    let byte_shift = (intid % 4) * 8;
    let icfgr_bit = 0b10 << (2 * (intid % 16));
    let icfgr_off = sgi_base + GICR_ICFGR0 + 4 * (intid / 16);
    let icfgr = gicr.read32(icfgr_off);
    gicr.write32(icfgr_off, icfgr & !icfgr_bit);
    let iprio_off = sgi_base + GICR_IPRIORITYR0 + 4 * (intid / 4);
    let iprio = gicr.read32(iprio_off);
    gicr.write32(
        iprio_off,
        (iprio & !(0xff << byte_shift)) | (u32::from(prio) << byte_shift),
    );
    let isenabler = gicr.read32(sgi_base + GICR_ISENABLER0);
    gicr.write32(sgi_base + GICR_ISENABLER0, isenabler | (1 << (intid % 32)));
}

fn configure_sgi_frame(gicr: &Mmio, sgi_base: usize) {
    gicr.write32(sgi_base + GICR_IGROUPR0, !0);
    configure_sgi_or_ppi(gicr, sgi_base, 0, 0xA0);
    configure_sgi_or_ppi(gicr, sgi_base, 1, 0xA0);
    configure_sgi_or_ppi(gicr, sgi_base, 30, 0xA0);
}

fn wake_redistributor(gicr: &Mmio, rd_base: usize) -> bool {
    let waker = gicr.read32(rd_base + GICR_WAKER);
    gicr.write32(rd_base + GICR_WAKER, waker & !GICR_WAKER_PROCESSOR_SLEEP);
    for _ in 0..1_000_000 {
        if gicr.read32(rd_base + GICR_WAKER) & GICR_WAKER_CHILDREN_ASLEEP == 0 {
            return true;
        }
        core::hint::spin_loop();
    }
    false
}

fn typer_matches(typer: u64, mpidr: u64) -> bool {
    (typer >> 32) & 0xff == mpidr & 0xff
        && (typer >> 40) & 0xff == (mpidr >> 8) & 0xff
        && (typer >> 48) & 0xff == (mpidr >> 16) & 0xff
        && (typer >> 56) & 0xff == (mpidr >> 32) & 0xff
}

fn find_redistributor(gicr: &Mmio, frames: usize, mpidr: u64) -> Option<usize> {
    let linear_cpu = (((mpidr >> 8) & 0xff) << 4) | (mpidr & 0xff);
    for i in 0..frames {
        let base = i * GICR_REDIST_STRIDE;
        let typer = gicr.read64(base + GICR_TYPER);
        let selected = if typer != 0 {
            typer_matches(typer, mpidr)
        } else {
            i as u64 == linear_cpu
        };
        if selected {
            return Some(i);
        }
        if typer & GICR_TYPER_LAST != 0 {
            break;
        }
    }
    None
}

fn wait_rwp(gicd: &Mmio) {
    for _ in 0..1_000_000 {
        if gicd.read32(GICD_CTLR) & GICD_CTLR_RWP == 0 {
            return;
        }
        core::hint::spin_loop();
    }
    println!("orangepi5pro: gicd rwp stuck: register write never completed");
}

fn mpidr_routing(mpidr: u64) -> u64 {
    (mpidr & 0xff)
        | (((mpidr >> 8) & 0xff) << 8)
        | (((mpidr >> 16) & 0xff) << 16)
        | (((mpidr >> 32) & 0xff) << 32)
}

impl Gicv3 {
    pub fn new(dt: &DeviceTree) -> Result<Gicv3> {
        let node = dt.find_compatible("arm,gic-v3").next();
        let mut gicd_range = None;
        let mut gicr_range = None;
        if let Some(node) = node {
            let mut regs = dt.property_translated_reg_iter(node);
            gicd_range = regs
                .next()
                .and_then(|reg| reg.regblock())
                .map(|reg| PhysRange::from(&reg));
            gicr_range = regs
                .next()
                .and_then(|reg| reg.regblock())
                .map(|reg| PhysRange::from(&reg));
        }
        let gicd_range = gicd_range
            .unwrap_or_else(|| PhysRange::with_len(GICD_FALLBACK_BASE, GICD_SIZE));
        let gicr_range = gicr_range
            .unwrap_or_else(|| PhysRange::with_len(GICR_FALLBACK_BASE, GICR_SIZE));
        let gicr_base = gicr_range.start().addr();
        let gicr_len = gicr_range.size();

        let gicd = map_block("gicd", gicd_range.start().addr(), gicd_range.size().max(GICD_SIZE))?;
        let gicr = map_block("gicr", gicr_base, gicr_len.max(GICR_REDIST_STRIDE))?;

        let mpidr = MPIDR_EL1.get();
        let frames = (gicr_len / GICR_REDIST_STRIDE).clamp(1, GICR_SCAN_MAX);
        let Some(frame) = find_redistributor(&gicr, frames, mpidr) else {
            println!("orangepi5pro: gicr: no redistributor matches mpidr {mpidr:#x}");
            return Err("can't find redistributor");
        };
        let rd_base = frame * GICR_REDIST_STRIDE;
        if !wake_redistributor(&gicr, rd_base) {
            println!("orangepi5pro: gicr waker stuck: ChildrenAsleep never cleared");
            return Err("gicr stays asleep");
        }
        let sgi_base = rd_base + GICR_RD_FRAME_SIZE;

        // Distributor: disable while configuring, mark all SPIs Group-1,
        // then enable affinity routing + Group-1.
        gicd.write32(GICD_CTLR, 0);
        wait_rwp(&gicd);
        let itlines = ((gicd.read32(GICD_TYPER) & 0x1f) + 1) as usize;
        for n in 1..itlines {
            gicd.write32(GICD_IGROUPR0 + 4 * n, !0);
        }
        gicd.write32(GICD_CTLR, GICD_CTLR_ARE_NS | GICD_CTLR_ENABLE_GRP1NS);
        wait_rwp(&gicd);

        configure_sgi_frame(&gicr, sgi_base);

        icc_sre_el1_write(icc_sre_el1_read() | 1);
        isb();
        icc_pmr_el1_write(0xff);
        icc_igrpen1_el1_write(1);
        isb();

        Ok(Gicv3 {
            gicd,
            gicr,
            routing: mpidr_routing(mpidr),
            sgi_base,
            frames,
            gicr_base,
        })
    }

    pub fn enable(&self, intid: u32, prio: u8) {
        let intid = intid as usize;
        let byte_shift = (intid % 4) * 8;
        let icfgr_bit = 0b10 << (2 * (intid % 16));
        if intid < 32 {
            configure_sgi_or_ppi(&self.gicr, self.sgi_base, intid, prio);
            return;
        }
        let icfgr_off = GICD_ICFGR0 + 4 * (intid / 16);
        let icfgr = self.gicd.read32(icfgr_off);
        self.gicd.write32(icfgr_off, icfgr & !icfgr_bit);
        let isenabler_off = GICD_ISENABLER0 + 4 * (intid / 32);
        let isenabler = self.gicd.read32(isenabler_off);
        self.gicd.write32(isenabler_off, isenabler | (1 << (intid % 32)));
        let iprio_off = GICD_IPRIORITYR0 + 4 * (intid / 4);
        let iprio = self.gicd.read32(iprio_off);
        self.gicd.write32(
            iprio_off,
            (iprio & !(0xff << byte_shift)) | ((prio as u32) << byte_shift),
        );
        let irouter_off = GICD_IROUTER0 + 8 * intid;
        self.gicd.write64(irouter_off, self.routing);
        wait_rwp(&self.gicd);
    }

    pub fn ack(&self) -> u32 {
        icc_iar1_el1_read() & 0x00ff_ffff
    }

    pub fn eoi(&self, intid: u32) {
        icc_eoir1_el1_write(intid);
    }

    pub fn send_sgi(&self, target_cpu: usize, sgi_id: u8) {
        let Some(mpidr) = super::smp::cpu_mpidr(target_cpu) else {
            return;
        };
        let val = sgi1r_for_mpidr(mpidr, sgi_id);
        // SAFETY: dsb ishst is a pure barrier with no memory operands.
        unsafe { asm!("dsb ishst", options(nostack, preserves_flags)) };
        icc_sgi1r_el1_write(val);
        // SAFETY: isb serializes the SGI emission.
        unsafe { asm!("isb", options(nostack, preserves_flags)) };
    }

    pub fn init_secondary_cpu(&self) {
        let mpidr = MPIDR_EL1.get();
        let Some(frame) = find_redistributor(&self.gicr, self.frames, mpidr) else {
            println!("orangepi5pro: gicr: no redistributor matches secondary mpidr {mpidr:#x}");
            return;
        };
        let rd_base = frame * GICR_REDIST_STRIDE;
        if !wake_redistributor(&self.gicr, rd_base) {
            println!("orangepi5pro: gicr: secondary waker stuck");
            return;
        }
        let sgi_base = rd_base + GICR_RD_FRAME_SIZE;
        configure_sgi_frame(&self.gicr, sgi_base);
        icc_sre_el1_write(icc_sre_el1_read() | 1);
        isb();
        icc_pmr_el1_write(0xff);
        icc_igrpen1_el1_write(1);
        isb();
    }
}

static GIC: SyncUnsafeCell<Option<Gicv3>> = SyncUnsafeCell::new(None);

pub fn init(dt: &DeviceTree) {
    match Gicv3::new(dt) {
        // SAFETY: publish-once at boot before IRQs are unmasked.
        Ok(gic) => unsafe { *GIC.get() = Some(gic) },
        Err(msg) => println!("orangepi5pro: can't initialise gic: {msg:?}"),
    }
    init_its(dt);
}

pub fn enable(intid: u32, prio: u8) {
    // SAFETY: GIC is written once at init before unmask; readers run lock-free.
    if let Some(g) = unsafe { &*GIC.get() }.as_ref() {
        g.enable(intid, prio);
    }
}

pub fn ack() -> u32 {
    // SAFETY: GIC is written once at init; IRQ-context reads are lock-free.
    unsafe { &*GIC.get() }.as_ref().map_or(SPURIOUS_INTID, |g| g.ack())
}

pub fn eoi(intid: u32) {
    debug_assert!(intid != SPURIOUS_INTID);
    // SAFETY: GIC is written once at init; IRQ-context reads are lock-free.
    if let Some(g) = unsafe { &*GIC.get() }.as_ref() {
        g.eoi(intid);
    }
}

pub fn send_sgi(target_cpu: usize, sgi_id: u8) {
    // SAFETY: GIC is written once at init; send_sgi runs lock-free.
    if let Some(g) = unsafe { &*GIC.get() }.as_ref() {
        g.send_sgi(target_cpu, sgi_id);
    }
}

pub fn init_secondary_cpu() {
    // SAFETY: GIC is published by the BSP before secondaries start.
    if let Some(g) = unsafe { &*GIC.get() }.as_ref() {
        g.init_secondary_cpu();
    }
}

fn bsp_gicr_base() -> u64 {
    // SAFETY: GIC is published at BSP init before ITS setup reads it.
    unsafe { &*GIC.get() }
        .as_ref()
        .map_or(GICR_FALLBACK_BASE, |g| g.gicr_base)
}

// ---------------------------------------------------------------------------
// GICv3 system-register CPU interface helpers
// ---------------------------------------------------------------------------

fn isb() {
    // SAFETY: instruction barrier with no memory operands.
    unsafe { asm!("isb") };
}

fn icc_sre_el1_read() -> u64 {
    let val: u64;
    // SAFETY: ICC_SRE_EL1 is EL1-accessible; the read has no side effects.
    unsafe { asm!("mrs {val}, ICC_SRE_EL1", val = out(reg) val) };
    val
}

fn icc_sre_el1_write(val: u64) {
    // SAFETY: enables system-register access to the CPU interface (SRE).
    unsafe { asm!("msr ICC_SRE_EL1, {val}", val = in(reg) val) };
}

fn icc_pmr_el1_write(val: u64) {
    // SAFETY: ICC_PMR_EL1 is EL1-writable; 0xff accepts all priorities.
    unsafe { asm!("msr ICC_PMR_EL1, {val}", val = in(reg) val) };
}

fn icc_igrpen1_el1_write(val: u64) {
    // SAFETY: ICC_IGRPEN1_EL1 is EL1-writable; enables Group-1 signaling.
    unsafe { asm!("msr ICC_IGRPEN1_EL1, {val}", val = in(reg) val) };
}

fn icc_iar1_el1_read() -> u32 {
    let val: u64;
    // SAFETY: the interrupt acknowledge read is valid from EL1 IRQ context.
    unsafe { asm!("mrs {val}, ICC_IAR1_EL1", val = out(reg) val) };
    val as u32
}

fn icc_eoir1_el1_write(val: u32) {
    // SAFETY: one end-of-interrupt write per acked interrupt from IRQ context.
    unsafe { asm!("msr ICC_EOIR1_EL1, {val}", val = in(reg) val as u64) };
}

fn icc_sgi1r_el1_write(val: u64) {
    // SAFETY: ICC_SGI1R_EL1 emits one Group-1 SGI once SRE is set.
    unsafe { asm!("msr ICC_SGI1R_EL1, {val}", val = in(reg) val) };
}

// ---------------------------------------------------------------------------
// Non-coherent GIC-600 ITS0 (drivers::gicv3_its)
// ---------------------------------------------------------------------------

/// ITS table layout inside one 2 MiB contiguous DMA block (512 KiB mapped).
const ITS_CMDQ_OFF: u64 = 0x00000;
const ITS_DEVICE_TABLE_OFF: u64 = 0x10000;
const ITS_COLLECTION_TABLE_OFF: u64 = 0x50000;
const ITS_LPI_CONFIG_OFF: u64 = 0x60000;
const ITS_LPI_PENDING_OFF: u64 = 0x70000;
const ITS_DMA_MAP_LEN: usize = 0x80000;
const ITS0_MAP_LEN: usize = 0x2_0000;

#[cfg(any(test, feature = "drv-gicv3-its"))]
struct OpiItsDma {
    tables: ContigDma,
    cmdq_base: u64,
    device_table_base: u64,
    collection_table_base: u64,
    lpi_table_base: u64,
}

#[cfg(any(test, feature = "drv-gicv3-its"))]
impl drivers::gicv3_its::ItsDma for OpiItsDma {
    fn cmdq_base(&self) -> u64 {
        self.cmdq_base
    }
    fn device_table_base(&self) -> u64 {
        self.device_table_base
    }
    fn collection_table_base(&self) -> u64 {
        self.collection_table_base
    }
    fn lpi_table_base(&self) -> u64 {
        self.lpi_table_base
    }
    fn write64(&self, phys: u64, word: u64) {
        let _ = self.tables.write_u64(phys, word);
    }
    fn sync_for_device(&self, phys: u64, len: usize) {
        self.tables.sync_for_device(phys, len);
    }
}

#[cfg(any(test, feature = "drv-gicv3-its"))]
type OpiIts = drivers::gicv3_its::Its<Mmio, OpiItsDma>;

#[cfg(any(test, feature = "drv-gicv3-its"))]
static ITS: SyncUnsafeCell<Option<OpiIts>> = SyncUnsafeCell::new(None);

#[cfg(any(test, feature = "drv-gicv3-its"))]
fn find_its0_base(dt: &DeviceTree) -> u64 {
    for node in dt.find_compatible("arm,gic-v3-its") {
        for reg in dt.property_translated_reg_iter(node) {
            if let Some(reg) = reg.regblock() {
                let start = reg.addr;
                if start == ITS0_FALLBACK_BASE {
                    return start;
                }
            }
        }
    }
    ITS0_FALLBACK_BASE
}

#[cfg(any(test, feature = "drv-gicv3-its"))]
fn init_its(dt: &DeviceTree) {
    let base = find_its0_base(dt);
    let regs = match map_block("its0", base, ITS0_MAP_LEN) {
        Ok(r) => r,
        Err(e) => {
            println!("orangepi5pro: gicv3_its: map failed: {e}");
            return;
        }
    };
    let tables = match alloc_contig_dma("its0-tables", ITS_DMA_MAP_LEN) {
        Ok(t) => t,
        Err(e) => {
            println!("orangepi5pro: gicv3_its: DMA block failed: {e}");
            return;
        }
    };
    let base_pa = tables.base_pa;
    let dma = OpiItsDma {
        tables,
        cmdq_base: base_pa + ITS_CMDQ_OFF,
        device_table_base: base_pa + ITS_DEVICE_TABLE_OFF,
        collection_table_base: base_pa + ITS_COLLECTION_TABLE_OFF,
        lpi_table_base: base_pa + ITS_LPI_CONFIG_OFF,
    };
    let pending_base = base_pa + ITS_LPI_PENDING_OFF;
    match OpiIts::new(regs, dma, base, true) {
        Ok(mut its) => {
            let typer = its.typer();
            let dev_slot = its.device_slot().slot;
            let coll_slot = its.collection_slot().slot;
            let rd_base = bsp_gicr_base();
            if let Err(e) = its.mapc(0, rd_base, true) {
                println!("orangepi5pro: gicv3_its: MAPC failed: {e}");
            }
            // SAFETY: publish-once at boot before any MSI-X user runs.
            unsafe { *ITS.get() = Some(its) };
            println!(
                "orangepi5pro: gicv3_its: ITS0 ready @ {base:#x} typer={typer:#x} dev_slot={dev_slot} coll_slot={coll_slot} lpi_cfg={:#x} lpi_pending={:#x}",
                base_pa + ITS_LPI_CONFIG_OFF,
                pending_base
            );
        }
        Err(e) => println!("orangepi5pro: gicv3_its: init failed: {e}"),
    }
}

#[cfg(any(test, feature = "drv-gicv3-its"))]
pub fn its_ready() -> bool {
    // SAFETY: ITS is publish-once at boot; reads are lock-free.
    unsafe { &*ITS.get() }.is_some()
}

/// MSI-X doorbell address/event-id for ITS0 (for the WAVE2 MSI-X wiring).
#[cfg(any(test, feature = "drv-gicv3-its"))]
pub fn its_msix_doorbell(event_id: u32) -> Option<(u64, u32)> {
    // SAFETY: ITS is publish-once at boot; reads are lock-free.
    unsafe { &*ITS.get() }.as_ref().map(|its| its.msix_doorbell(event_id))
}

#[cfg(not(any(test, feature = "drv-gicv3-its")))]
pub fn its_ready() -> bool {
    false
}

#[cfg(not(any(test, feature = "drv-gicv3-its")))]
pub fn its_msix_doorbell(_event_id: u32) -> Option<(u64, u32)> {
    None
}

#[cfg(test)]
mod tests {
    use super::{active_sgi_frame_base, sgi1r_for_mpidr, typer_matches};

    #[test]
    fn sgi1r_encodes_rk3588_affinities() {
        assert_eq!(sgi1r_for_mpidr(0x01, 1), 0x0100_0002);
        assert_eq!(sgi1r_for_mpidr(0x400, 1), 0x0104_0001);
    }

    #[test]
    fn gicr_typer_affinity_match() {
        // GICR_TYPER affinity: Aff0 at [39:32], Aff1 at [47:40].
        let typer = 0x0000_0400_0000_0000u64;
        assert!(typer_matches(typer, 0x400));
        assert!(!typer_matches(typer, 0x500));
    }

    #[test]
    fn sgi_frame_fallback_bounds() {
        assert_eq!(active_sgi_frame_base(8, 0), Some(0));
        assert_eq!(active_sgi_frame_base(8, 0x7), Some(7));
        assert_eq!(active_sgi_frame_base(8, 0x400), None);
    }
}
