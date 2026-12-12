//! Tier-0 proof for M8-C7: a running `r9SL` microVM with active
//! `virtio-console` and `virtio-blk` traffic live-migrates with `#V`
//! `R9DIRTY1` (`VmGuestPhys`) pre-copy rounds, an `R9VMSNP1` frozen cutover
//! and `R9slMigrator` queue-index continuity.  Guest RAM, vCPU registers and
//! VirtIO queue indices survive byte-for-byte and I/O resumes on `cpu02`.

#![forbid(unsafe_code)]

use mig_verify::cluster::Cluster;
use mig_verify::microvm::{
    ACTIVE_RAM, BLK_BASE, CONSOLE_BASE, MicroVmNode, VMSLOT_PAGES, bus_has_device,
    migrate_microvm, snapshot_regs,
};
use port::devvm::PAGE_SIZE;
use port::migration_wire::{IRQCHIP_X86_LAPIC_IOAPIC, MigArch};

const SECTOR: usize = 512;

#[test]
fn r9sl_microvm_precopy_preserves_ram_registers_and_queue_indices() {
    let mut src = MicroVmNode::boot();
    let mut dst = MicroVmNode::boot();
    let mut cluster = Cluster::new();

    // Describe the guest with a deterministic RAM pattern and live I/O.
    for page in 0..64u64 {
        let mut data = [0u8; PAGE_SIZE as usize];
        for (index, byte) in data.iter_mut().enumerate() {
            *byte = (page as u8).wrapping_mul(13).wrapping_add(index as u8);
        }
        src.write_guest(page * PAGE_SIZE, &data);
    }
    assert_eq!(src.bus.queue_ready(0, 1), Some(true), "console TX queue is ready");
    src.console_tx(b"r9sl: guest boot complete\n");
    src.blk_write(0, &[0x11; SECTOR]);

    let source_regs: Vec<Vec<u8>> = src.vcpu_regs().iter().map(|regs| regs.encode()).collect();
    let report = migrate_microvm(&mut src, &mut dst);
    cluster.account_vm_transfer(
        report.devvm_pages_copied * PAGE_SIZE,
        report.snapshot_bytes.len() as u64,
    );
    assert_eq!(
        cluster.counters.ram_bytes_sent,
        report.devvm_pages_copied * PAGE_SIZE,
        "every copied guest page is counted"
    );
    assert_eq!(
        cluster.counters.metadata_bytes_sent,
        report.snapshot_bytes.len() as u64
    );
    assert!(cluster.counters.zero_forbidden());

    // --------------------------------------------------------------
    // Pre-copy shape.
    // --------------------------------------------------------------
    assert_eq!(report.devvm_precopy_rounds, 2, "two dirty rounds before cutover");
    assert!(
        report.devvm_pages_copied > ACTIVE_RAM / PAGE_SIZE,
        "the pre-copy rounds carried pages beyond the base pass"
    );
    assert_eq!(report.devvm_final_dirty_pages, 0, "no page was written after quiesce");
    assert_eq!(report.devvm_snapshot.arch, MigArch::X86_64);
    assert_eq!(report.devvm_snapshot.vcpu_count, 2);
    assert_eq!(report.devvm_snapshot.irqchip_kind, IRQCHIP_X86_LAPIC_IOAPIC);
    assert_eq!(report.devvm_snapshot.guest_ram_pages, VMSLOT_PAGES);
    assert_eq!(report.devvm_snapshot.tsc_or_cntvoff, 0, "no guest exit elapsed");

    // --------------------------------------------------------------
    // Byte-identical guest RAM across all three views.
    // --------------------------------------------------------------
    let source_devvm_ram = src.devvm_ram();
    let destination_devvm_ram = dst.devvm_ram();
    let source_vmm_ram = src.vmm_ram();
    let destination_vmm_ram = dst.vmm_ram();
    assert_ram_equal("#V and the VMM agree on the source", &source_devvm_ram, &source_vmm_ram);
    assert_ram_equal(
        "the destination #V memory is byte-identical",
        &destination_devvm_ram,
        &source_devvm_ram,
    );
    assert_ram_equal(
        "the destination VMM memory is byte-identical",
        &destination_vmm_ram,
        &source_vmm_ram,
    );
    assert_eq!(destination_devvm_ram.len(), ACTIVE_RAM as usize);

    // --------------------------------------------------------------
    // vCPU registers survive both `R9VMSNP1` and the r9SL restore.
    // --------------------------------------------------------------
    let snapshot_regs = snapshot_regs(&report.snapshot_bytes);
    assert_eq!(snapshot_regs.len(), 2);
    for (index, regs) in snapshot_regs.iter().enumerate() {
        assert_eq!(regs.encode(), source_regs[index], "R9VMSNP1 vCPU{index} record");
    }
    for (index, regs) in src.vcpu_regs().iter().enumerate() {
        let restored = dst.vmm.vcpu_regs(index as u32).expect("destination vCPU");
        assert_eq!(restored.encode(), regs.encode(), "r9SL restored vCPU{index}");
    }
    assert_eq!(dst.vmm.vcpu_count(), 2);

    // --------------------------------------------------------------
    // VirtIO queue indices are the same on the destination.
    // --------------------------------------------------------------
    assert_eq!(report.source_queues.len(), 3, "two console queues and one block queue");
    assert_eq!(report.r9sl.queue_count, report.source_queues.len());
    assert_eq!(dst.queue_snapshot(), report.source_queues, "queue indices resumed");
    assert!(
        report.source_queues.iter().any(|state| state.queue.used_idx > 0),
        "live I/O moved a used index before the cutover"
    );
    assert_eq!(report.r9sl.paused_guest_clock, report.devvm_snapshot.tsc_or_cntvoff);
    assert!(bus_has_device(&src.bus, CONSOLE_BASE));
    assert!(bus_has_device(&src.bus, BLK_BASE));
    assert!(bus_has_device(&dst.bus, CONSOLE_BASE));
    assert!(bus_has_device(&dst.bus, BLK_BASE));

    // --------------------------------------------------------------
    // I/O resumes on cpu02.
    // --------------------------------------------------------------
    assert!(!dst.vmm.is_quiesced());
    assert!(src.vmm.is_quiesced(), "the source stays frozen after cutover");
    dst.console_tx(b"r9sl: resumed on cpu02\n");
    assert!(
        dst.console_backend.bytes().ends_with(b"r9sl: resumed on cpu02\n"),
        "console TX resumed on the destination"
    );
    dst.blk_write(2, &[0x77; SECTOR]);
    assert_eq!(dst.blk_read(2, SECTOR), vec![0x77; SECTOR], "block I/O resumed");
    assert_eq!(
        &dst.blk_backend.bytes()[2 * SECTOR..3 * SECTOR],
        &[0x77; SECTOR],
        "the destination block device holds the new sector"
    );
}

#[test]
fn a_destination_with_a_different_ram_window_is_refused() {
    let mut src = MicroVmNode::boot();
    // The two nodes share the fixture geometry; prove the migrator's size
    // guard with a backend of another size instead of mutating internals.
    let mut different = r9sl::vm_dev::MockVmBackend::new(ACTIVE_RAM / 2).expect("small backend");
    let mut bus = r9sl::mmio::MmioBus::new();
    let mut migrator = r9sl::mig::R9slMigrator::default();
    let error = migrator
        .migrate(&mut src.vmm, src.vm_id, &src.bus, &mut different, 0, &mut bus)
        .unwrap_err();
    assert!(matches!(error, r9sl::mig::MigError::SizeMismatch));
}

fn assert_ram_equal(label: &str, left: &[u8], right: &[u8]) {
    if left == right {
        return;
    }
    let at = left.iter().zip(right).position(|(a, b)| a != b).unwrap_or(0);
    let start = at & !63;
    let end = (start + 64).min(left.len());
    panic!(
        "{label}: first difference at {at:#x}\nleft  {:02x?}\nright {:02x?}",
        &left[start..end],
        &right[start..end]
    );
}
