#![forbid(unsafe_code)]

//! Live migration of a running `r9sl` VM: multi-round `R9DIRTY1` pre-copy,
//! frozen final cutover, `R9VMSNP1` vCPU restore and VirtIO-MMIO queue
//! index continuity.

mod support;

use std::collections::BTreeSet;

use r9sl::mem::GuestMemory;
use r9sl::mig::{
    DIRTY_FLAG_CLEARED_ON_READ, DIRTY_FLAG_HAS_SHARED_SEG, MigArch, R9slMigrator, SEG_FLAG_READ,
    SEG_FLAG_SHARED, SEG_FLAG_WRITE, WireDirtySegment, WireError, decode_dirty_map,
    decode_vm_snapshot, encode_dirty_map, encode_vm_snapshot,
};
use r9sl::virtio::queue::{VIRTQ_DESC_F_NEXT, VIRTQ_DESC_F_WRITE};
use r9sl::virtio::{Blk, Console, MemBlock, VecConsole};
use r9sl::vm_dev::{Arm64Regs, VcpuRegs, VmBackend, X86Regs};

use support::{BASE, BASE2, Harness, QueueLayout};

const SECTOR: usize = 512;

fn setup(h: &mut Harness) -> (QueueLayout, QueueLayout) {
    h.add(BASE, Console::new(VecConsole::new()), 5);
    h.add(BASE2, Blk::new(MemBlock::new(8 * SECTOR)), 6);
    let (_, console) = h.handshake(BASE, &[8, 8]);
    let (_, blk) = h.handshake(BASE2, &[8]);
    (console[1], blk[0])
}

#[test]
fn multi_round_precopy_and_quiesced_cutover_restore_ram_regs_and_queues() {
    let mut src = Harness::new(1 << 20);
    let mut dst = Harness::new(1 << 20);
    let (console_tx, blk) = setup(&mut src);
    setup(&mut dst);

    let src_id = src.vm.clone_vm().unwrap();
    let dst_id = dst.vm.clone_vm().unwrap();
    src.vm.set_vcpu_count(2).unwrap();
    let vcpu0 = VcpuRegs::X86(X86Regs::long_mode(0x0010_0200, 0x0009_0000, 0x0008_f000));
    let vcpu1 = VcpuRegs::X86(X86Regs {
        rax: 0x1111_2222,
        rbx: 0x3333_4444,
        rip: 0x5555_6666,
        ..X86Regs::long_mode(0x10, 0x20, 0x30)
    });
    src.vm.set_vcpu_regs(0, &vcpu0).unwrap();
    src.vm.set_vcpu_regs(1, &vcpu1).unwrap();
    assert!(src.bus.queue_snapshot().iter().all(|state| state.queue.used_idx == 0));

    // A live console TX chain and a block OUT request move both indices.
    let text = b"live console before migration\n";
    let tx = src.buffer(text.len());
    src.vm.memory_mut().write_bytes(tx, text).unwrap();
    src.set_desc(&console_tx, 0, tx, text.len() as u32, 0, 0);
    src.push_avail(&console_tx, 0);
    src.notify(BASE, 1);

    let mut header = vec![0u8; 16];
    header[0..4].copy_from_slice(&1u32.to_le_bytes());
    header[8..16].copy_from_slice(&1u64.to_le_bytes());
    let header_at = src.buffer(16);
    src.vm.memory_mut().write_bytes(header_at, &header).unwrap();
    let data_at = src.buffer(SECTOR);
    src.vm.memory_mut().write_bytes(data_at, &[0x5A; SECTOR]).unwrap();
    let status_at = src.buffer(1);
    src.set_desc(&blk, 0, header_at, 16, VIRTQ_DESC_F_NEXT, 1);
    src.set_desc(&blk, 1, data_at, SECTOR as u32, VIRTQ_DESC_F_NEXT, 2);
    src.set_desc(&blk, 2, status_at, 1, VIRTQ_DESC_F_WRITE, 0);
    src.push_avail(&blk, 0);
    src.notify(BASE2, 0);
    assert_eq!(src.vm.memory().read_u8(status_at).unwrap(), 0);

    let source_queues = src.bus.queue_snapshot();
    assert!(source_queues.iter().any(|state| state.queue.used_idx == 1));

    // Guest CPU writes after dirty logging is armed become pre-copy rounds.
    src.vm.set_dirty_log(src_id, true).unwrap();
    src.vm.mem_write(src_id, 0x0002_0000, &[0xA5; 4096]).unwrap();
    src.vm.mem_write(src_id, 0x0003_1234, &[0x11, 0x22]).unwrap();
    src.vm.mem_write(src_id, 0x0008_0000, &[0xCC; 4096]).unwrap();

    let mut migrator = R9slMigrator::new(4, 0);
    let report = migrator
        .migrate(&mut src.vm, src_id, &src.bus, &mut dst.vm, dst_id, &mut dst.bus)
        .expect("migration succeeds");

    assert_eq!(
        src.vm.memory().as_slice(),
        dst.vm.memory().as_slice(),
        "guest RAM is byte-for-byte identical"
    );
    assert_eq!(dst.vm.vcpu_regs(0), Some(vcpu0));
    assert_eq!(dst.vm.vcpu_regs(1), Some(vcpu1));
    assert_eq!(dst.vm.arch(), MigArch::X86_64);
    assert_eq!(dst.vm.vcpu_count(), 2);
    assert!(!dst.vm.is_quiesced(), "destination resumed");
    assert_eq!(dst.vm.guest_clock(), report.paused_guest_clock);
    assert_eq!(dst.bus.queue_snapshot(), source_queues, "queue indices resumed");
    assert!(src.vm.is_quiesced(), "source stays frozen after cutover");

    assert!(report.pre_copy_rounds >= 2, "writes forced a second round");
    assert_eq!(report.final_dirty_pages, 0);
    assert_eq!(report.vcpu_count, 2);
    assert_eq!(report.queue_count, source_queues.len());
    assert!(report.pages_copied >= (1 << 20) / 4096, "the base pass copied RAM");
}

#[test]
fn dirty_and_snapshot_wire_codecs_round_trip_and_reject_corruption() {
    let segments = [
        WireDirtySegment {
            base_page: 0,
            page_count: 256,
            flags: SEG_FLAG_READ | SEG_FLAG_WRITE | SEG_FLAG_SHARED,
        },
        WireDirtySegment { base_page: 512, page_count: 16, flags: SEG_FLAG_READ },
    ];
    let pages = BTreeSet::from([0u64, 7, 9, 511, 512 + 3, 65_537]);
    let bytes = encode_dirty_map(
        MigArch::X86_64,
        DIRTY_FLAG_CLEARED_ON_READ | DIRTY_FLAG_HAS_SHARED_SEG,
        3,
        &segments,
        &pages,
    )
    .unwrap();
    let map = decode_dirty_map(&bytes).unwrap();
    assert_eq!(map.arch, MigArch::X86_64);
    assert_eq!(map.generation, 3);
    assert_eq!(map.dirty_page_count, pages.len() as u64);
    assert_eq!(map.segments.len(), 2);
    assert_eq!(map.pages, pages);

    let mut bad = bytes.clone();
    bad[0] = b'X';
    assert_eq!(decode_dirty_map(&bad), Err(WireError::BadMagic));
    let mut bad = bytes.clone();
    bad[24..32].copy_from_slice(&99u64.to_le_bytes());
    assert_eq!(decode_dirty_map(&bad), Err(WireError::LengthMismatch));
    assert_eq!(decode_dirty_map(&bytes[..63]), Err(WireError::ShortStream));

    let regs = [
        VcpuRegs::Arm64(Arm64Regs::boot(0x4008_0000, 0x47fe_0000, 0x4800_0000)),
        VcpuRegs::Arm64(Arm64Regs { pstate: 0x3c5, ..Arm64Regs::boot(0x10, 0x20, 0x30) }),
    ];
    let snap = encode_vm_snapshot(MigArch::Aarch64, 0x1234_5678, 262_144, &regs).unwrap();
    let decoded = decode_vm_snapshot(&snap).unwrap();
    assert_eq!(decoded.arch, MigArch::Aarch64);
    assert_eq!(decoded.vcpu_count, 2);
    assert_eq!(decoded.tsc_or_cntvoff, 0x1234_5678);
    assert_eq!(decoded.guest_ram_pages, 262_144);
    assert_eq!(decoded.regs, regs);

    let mut bad = snap.clone();
    bad[14..16].copy_from_slice(&1u16.to_le_bytes());
    assert!(decode_vm_snapshot(&bad).is_err());
    let mut bad = snap.clone();
    bad[12..14].copy_from_slice(&0u16.to_le_bytes());
    assert!(decode_vm_snapshot(&bad).is_err());
    assert!(decode_vm_snapshot(&snap[..63]).is_err());

    let x86 = [VcpuRegs::X86(X86Regs::long_mode(0x10, 0x20, 0x30))];
    assert!(encode_vm_snapshot(MigArch::Aarch64, 0, 1, &x86).is_err());
}

#[test]
fn a_destination_with_a_different_ram_size_is_refused() {
    let mut src = Harness::new(1 << 20);
    let mut dst = Harness::new(2 << 20);
    setup(&mut src);
    setup(&mut dst);
    let src_id = src.vm.clone_vm().unwrap();
    let dst_id = dst.vm.clone_vm().unwrap();
    src.vm.set_vcpu_regs(0, &VcpuRegs::X86(X86Regs::long_mode(0x10, 0x20, 0x30))).unwrap();

    let mut migrator = R9slMigrator::default();
    let error = migrator
        .migrate(&mut src.vm, src_id, &src.bus, &mut dst.vm, dst_id, &mut dst.bus)
        .unwrap_err();
    assert!(matches!(error, r9sl::mig::MigError::SizeMismatch));
    assert!(src.vm.dirty_pages().is_empty(), "nothing was harvested");
}
