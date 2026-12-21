use core::cell::SyncUnsafeCell;

use crate::deviceutil::map_device_register;
use crate::regblock::RegBlock;
use crate::vm;
use port::Result;
use port::fdt::DeviceTree;
use port::mem::PhysRange;

#[cfg(not(test))]
use port::println;

pub const SPURIOUS_INTID: u32 = 1023;

pub const GICD_CTLR: usize = 0x000;
pub const GICD_ISENABLER0: usize = 0x100;
pub const GICD_IPRIORITYR0: usize = 0x400;
pub const GICD_ITARGETSR0: usize = 0x800;
pub const GICD_ICFGR0: usize = 0xC00;
pub const GICD_SGIR: usize = 0xF00;

pub const GICC_CTLR: usize = 0x000;
pub const GICC_PMR: usize = 0x004;
pub const GICC_IAR: usize = 0x00c;
pub const GICC_EOIR: usize = 0x010;

pub struct Gicv2 {
    gicd: RegBlock,
    gicc: RegBlock,
}

fn sgir_for_cpu(target_cpu: usize, sgi_id: u8) -> Option<u32> {
    if target_cpu >= 8 {
        return None;
    }
    Some(((1u32 << target_cpu) << 16) | (u32::from(sgi_id) & 0xF))
}

impl Gicv2 {
    pub fn new(dt: &DeviceTree) -> Result<Gicv2> {
        let node = dt
            .find_compatible("brcm,gic-400")
            .next()
            .or_else(|| dt.find_compatible("arm,gic-400").next())
            .or_else(|| dt.find_compatible("arm,cortex-a15-gic").next())
            .ok_or("can't find gic")?;

        let mut regs = dt.property_translated_reg_iter(node);
        let gicd_physrange = regs
            .next()
            .and_then(|reg| reg.regblock())
            .map(|reg| PhysRange::from(&reg))
            .ok_or("can't find gicd reg")?;
        let gicc_physrange = regs
            .next()
            .and_then(|reg| reg.regblock())
            .map(|reg| PhysRange::from(&reg))
            .ok_or("can't find gicc reg")?;

        let gicd = match map_device_register("gicd", gicd_physrange, vm::PageSize::Page4K) {
            Ok(gicd) => gicd,
            Err(msg) => {
                println!("can't map gicd {:?}", msg);
                return Err("can't create gic");
            }
        };
        let gicc = match map_device_register("gicc", gicc_physrange, vm::PageSize::Page4K) {
            Ok(gicc) => gicc,
            Err(msg) => {
                println!("can't map gicc {:?}", msg);
                return Err("can't create gic");
            }
        };

        let gic = Gicv2 { gicd: RegBlock::new(gicd), gicc: RegBlock::new(gicc) };

        gic.gicd.write(GICD_CTLR, 1);
        gic.gicc.write(GICC_PMR, 0xff);
        gic.gicc.write(GICC_CTLR, 1);

        Ok(gic)
    }

    pub fn enable(&self, intid: u32, prio: u8) {
        let intid = intid as usize;

        let icfgr_off = GICD_ICFGR0 + 4 * (intid / 16);
        let icfgr = self.gicd.read(icfgr_off);
        self.gicd.write(icfgr_off, icfgr & !(0b10 << (2 * (intid % 16))));

        let isenabler_off = GICD_ISENABLER0 + 4 * (intid / 32);
        let isenabler = self.gicd.read(isenabler_off);
        self.gicd.write(isenabler_off, isenabler | (1 << (intid % 32)));

        let byte_shift = (intid % 4) * 8;
        let ipriorityr_off = GICD_IPRIORITYR0 + 4 * (intid / 4);
        let ipriorityr = self.gicd.read(ipriorityr_off);
        self.gicd.write(
            ipriorityr_off,
            (ipriorityr & !(0xff << byte_shift)) | ((prio as u32) << byte_shift),
        );

        if intid >= 32 {
            let itargetsr_off = GICD_ITARGETSR0 + 4 * (intid / 4);
            let itargetsr = self.gicd.read(itargetsr_off);
            self.gicd
                .write(itargetsr_off, (itargetsr & !(0xff << byte_shift)) | (0x01 << byte_shift));
        }
    }

    pub fn ack(&self) -> u32 {
        self.gicc.read(GICC_IAR)
    }

    pub fn eoi(&self, intid: u32) {
        self.gicc.write(GICC_EOIR, intid);
    }

    pub fn send_sgi(&self, target_cpu: usize, sgi_id: u8) {
        let Some(val) = sgir_for_cpu(target_cpu, sgi_id) else {
            return;
        };
        // SAFETY: dsb ishst is a pure barrier with no memory operands.
        unsafe { core::arch::asm!("dsb ishst", options(nostack, preserves_flags)) };
        self.gicd.write(GICD_SGIR, val);
    }

    pub fn init_secondary_cpu(&self) {
        self.gicc.write(GICC_PMR, 0xff);
        self.gicc.write(GICC_CTLR, 1);
        self.enable(0, 0xA0);
        self.enable(1, 0xA0);
        self.enable(30, 0xA0);
    }
}

static GIC: SyncUnsafeCell<Option<Gicv2>> = SyncUnsafeCell::new(None);

pub fn init(dt: &DeviceTree) {
    match Gicv2::new(dt) {
        // SAFETY: publish-once at boot before IRQs are unmasked.
        Ok(gic) => unsafe { *GIC.get() = Some(gic) },
        Err(msg) => println!("can't initialise gic: {msg:?}"),
    }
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

#[cfg(test)]
mod tests {
    use super::sgir_for_cpu;

    #[test]
    fn gicv2_sgir_bounds() {
        assert_eq!(sgir_for_cpu(0, 1), Some((1 << 16) | 1));
        assert_eq!(sgir_for_cpu(7, 0), Some(0x80 << 16));
        assert_eq!(sgir_for_cpu(8, 1), None);
    }
}
