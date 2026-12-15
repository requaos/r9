// The qemu q35 platform module (Phase 13): the mb2 firmware-data parser
// and the ACPI static-table mini-parser (both host-testable, the
// port/fdt.rs discipline), the console glue, the LAPIC registry, and the
// MCFG-driven PCI/ECAM discovery; the later bring-up layers (ioapic,
// the virtio bind) grow here in execution-gated order.

pub mod acpi;
pub mod devcons;
/// The IOMMU the firmware reports (SCALE-AUDIT M12).
pub mod dmar;
pub mod ioapic;
pub mod lapic;
pub mod mb2;
// netgate's pure halves (the fixture frame, the reconcile shapes) are
// host-testable; run() itself is dev_ether-only, on the non-exec profile.
#[cfg(any(test, all(dev_ether, not(dev_exec))))]
pub mod netgate;
// churngate's pure halves (the slope logic, the marker shapes) are
// host-testable; the driver itself runs only on the non-bootchain churn
// profile (the boot-chain churn surface is the per-exit heap marker).
#[cfg(any(test, all(dev_churn, not(dev_bootchain))))]
pub mod churngate;
pub mod pci;
/// The mc146818 real-time clock: the epoch for `nsec()` and `#c/bintime`
/// (plan 09-04).
pub mod rtc;
pub mod timer;

use core::cell::SyncUnsafeCell;

#[cfg(not(test))]
use port::println;

/// The walked ACPI facts, published once for the later bring-up layers
/// (13-05's ioapic and virtio bind consume the MADT/MCFG facts without
/// a second walk).  Written in print_machine_info — boot context, long
/// before sti — and never written again.
static ACPI: SyncUnsafeCell<Option<acpi::Acpi>> = SyncUnsafeCell::new(None);

/// The published ACPI facts (the publish-once read): None only before
/// print_machine_info ran — every caller (ioapic init, the 13-05 bind)
/// runs later in boot, inside the arming window.
pub fn acpi_facts() -> Option<&'static acpi::Acpi> {
    // SAFETY: publish-once — written once in print_machine_info (boot
    // context, before the arming window and long before sti) and never
    // written again; this lock-free read runs after, from boot context.
    (unsafe { &*ACPI.get() }).as_ref()
}

/// Print mb2- and ACPI-derived machine information: the "what machine
/// am I on" slot q35 occupies (the aarch64 virt/mod.rs print_machine_info
/// doctrine).  One `q35: `-prefixed line per fact, loud-by-absence, no
/// hardcoded tables — everything below decodes from the firmware data
/// GRUB handed us or the ACPI tables it points at; the gates (not the
/// kernel) assert presence.
pub fn print_machine_info(facts: &mb2::Facts) {
    println!("Machine information:");
    // How the machine booted (SCALE-AUDIT M13): a loader run by EFI hands
    // the kernel EFI's system table, a BIOS boot hands none.  The table
    // and the name it points at are memory the loader left alone, read
    // as the ACPI walk reads its tables.
    match facts.efi {
        Some(table) => match mb2::efi_firmware(table, |pa, buf| acpi::PhysMem::read_phys(&acpi::IdentityMem, pa, buf)) {
            Some(firmware) => println!(
                "q35: boot: efi system table {:#x}, uefi {}.{}, firmware \"{}\"",
                table.address(),
                firmware.uefi_revision >> 16,
                firmware.uefi_revision & 0xff,
                core::str::from_utf8(firmware.vendor()).unwrap_or("?")
            ),
            None => println!("q35: boot: efi system table {:#x}, unreadable", table.address()),
        },
        None => println!("q35: boot: no efi system table (a bios boot)"),
    }
    for r in facts.ranges() {
        let kind = r.kind.name();
        println!(
            "q35: memory {:#x}..{:#x} ({:#x}) {kind}",
            r.base,
            r.base + r.len,
            r.len
        );
    }
    match facts.acpi_root {
        Some(root) => {
            let kind = if root.xsdt { "xsdt" } else { "rsdt" };
            println!("q35: acpi {kind} {:#x} (mb2 RSDP tag — 13-04 walks it)", root.table);
        }
        // No ACPI tag in the map: the EBDA/ROM scan inside the 13-04
        // walk is the fallback source.
        None => println!("q35: no ACPI RSDP tag in mb2 — acpi walk falls back to the EBDA scan"),
    }

    // The 13-04 ACPI walk: RSDP (mb2 hint first, EBDA/ROM scan as
    // fallback) -> root table -> MCFG/MADT/HPET, every table gated
    // signature + length + checksum before any fact is taken.  The
    // facts below are what 13-05's ioapic consumes; every absence and
    // every walk error prints loudly here.
    let acpi_facts = acpi::discover(&acpi::IdentityMem, facts.acpi_root);
    // SAFETY: publish-once — this write runs in print_machine_info
    // (boot context, before lapic/timer init and long before sti), and
    // the cell is never written again (the gic registry discipline).
    unsafe {
        *ACPI.get() = Some(acpi_facts);
    }
    match acpi_facts.root {
        Some(root) => {
            let kind = if root.xsdt { "xsdt" } else { "rsdt" };
            println!(
                "q35: acpi {kind} {:#x} via {} ({} entries)",
                root.table, root.via, root.nentries
            );
        }
        None => println!("q35: no acpi root walked (see the error lines below)"),
    }
    if let Some(m) = acpi_facts.mcfg {
        println!("q35: mcfg {:#x} buses {:#x}-{:#x} (seg {})", m.base, m.start_bus, m.end_bus, m.seg);
    }
    match &acpi_facts.madt {
        Some(madt) => {
            println!("q35: lapic {:#x} (madt local intc)", madt.local_intc);
            match madt.ioapic {
                Some(io) => println!("q35: ioapic {:#x} gsib {} (id {})", io.addr, io.gsib, io.id),
                None => println!("q35: no ioapic entry in madt"),
            }
            for s in &madt.intsrc[..madt.nintsrc] {
                println!("q35: intsrc bus {} source {} -> gsi {} flags {:#x}", s.bus, s.source, s.gsi, s.flags);
            }
        }
        None => println!("q35: no madt table (ioapic facts absent)"),
    }
    match acpi_facts.hpet {
        Some(h) => println!("q35: hpet {:#x}", h),
        None => println!("q35: no hpet table (timer calibrates without it)"),
    }
    // The IOMMU the firmware reports, and whether it is translating
    // (SCALE-AUDIT M12): the kernel programs none, and says so.
    dmar::report(&acpi_facts);
    for (label, err) in &acpi_facts.errors[..acpi_facts.nerrors] {
        println!("q35: acpi {label} error: {err:?}");
    }

    // The `nicbar=<address>` boot token (the leg that places the NIC's
    // BAR above the alias): malformed is loud, and firmware's placement
    // stands.
    let nic_bar = match pci::nic_bar_token(facts.cmdline()) {
        Ok(placed) => placed,
        Err(why) => {
            println!("q35: {why} — the NIC's BAR stays where firmware placed it");
            None
        }
    };
    // The `blkbar=<address>` boot token (plan 13-01: the same leg for the
    // disks' BARs), with the same rule.
    let blk_bar = match pci::blk_bar_token(facts.cmdline()) {
        Ok(placed) => placed,
        Err(why) => {
            println!("q35: {why} — the disks' BARs stay where firmware placed them");
            None
        }
    };

    // The PCI/ECAM discovery slot: PCIEXBAR programming + the recursive
    // bridge walk + the virtio-net find, all from the MCFG facts above.
    pci::discover_and_print(&acpi_facts, nic_bar, blk_bar);
}
