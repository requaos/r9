// qemu `-M virt` platform (gic-version=2 or =3; the gic module dispatches on
// the DTB's compatible string, so one kernel boots both TCG gicv2 and
// TCG/hvf gicv3).

// churngate's pure halves (the slope logic, the marker shapes) are
// host-testable; the driver itself is dev_churn-only (20-09, the
// x86_64 q35 module gating).
// The DTB bootconf reader and pair parser (ARM-10): consumed only by
// the dev_exec exec prologue; the pure halves are host-testable.
#[cfg(any(test, dev_exec))]
pub mod bootconf;
#[cfg(any(test, dev_churn))]
pub mod churngate;
pub mod devcons;
pub mod gic;
pub mod pci;
pub mod pl011;
// The PL031 clock: consumed only by the dev_exec clock hooks (the lazy
// NSEC mapping, #c/bintime, the boot self-test); its pure halves are
// host-testable.
#[cfg(any(test, dev_exec))]
pub mod rtc;
pub mod timer;

use port::fdt::DeviceTree;
#[cfg(not(test))]
use port::println;

/// Print DTB-derived machine information: the "what machine am I
/// on" slot virt occupies instead of raspi's mailbox-driven print_board_info.
/// Discovery flows through port::fdt -- no hardcoded virt address tables
/// (PCI included: window, device, and interrupt route all decode from data).
pub fn print_machine_info(dt: &DeviceTree) {
    println!("Machine information:");
    if let Some(mem) = dt
        .find_device_type("memory")
        .flat_map(|m| dt.property_translated_reg_iter(m).flat_map(|r| r.regblock()))
        .next()
    {
        println!("  Memory:\t{:#x} .. +{:#x}", mem.addr, mem.len.unwrap_or(0));
    }
    // qemu 11.1.2's gicv2 machine reports the GIC as "arm,cortex-a15-gic",
    // the gicv3 machine as "arm,gic-v3" (the "arm,gic-400" entry legitimately
    // finds nothing on either -- all three are probed).
    for compat in ["arm,pl011", "arm,cortex-a15-gic", "arm,gic-v3", "arm,gic-400", "arm,armv8-timer"]
    {
        if dt.find_compatible(compat).next().is_some() {
            println!("  found: {compat}");
        }
    }
    // PCI discovery rides every aarch64 virt boot (NETDRV-01's D-10
    // staging): ECAM window, virtio-net device, and routed SPI — all
    // decoded from the DTB, all loud-by-absence.
    pci::discover_and_print(dt);
}
