//! Host pins for the `#V` migration surface (M.7): the `dirty` and `snap`
//! nodes, dirty-GPA harvesting, vCPU quiescence and the `R9VMSNP1` state
//! transfer between two VMs.

use std::collections::BTreeSet;

use port::dat::{Chan, ORDWR, OREAD, OWRITE};
use port::devvm::{
    CtlCommand, MEM_SLOT_DEFAULT_SIZE, MockHypervisor, NODE_DIRTY, NODE_SNAP, PAGE_SIZE, VcpuRegs,
    VmDevice, VmExit, VmHypervisor, X86_RECORD_LEN, X86Regs, qid_node, qid_path,
};
use port::migration_wire::{
    DIRTY_FLAG_CLEARED_ON_READ, DIRTY_FLAG_FROZEN_FINAL, DIRTY_FLAG_HAS_SHARED_SEG, DirtyDomain,
    DirtyMapHeader, DirtySegmentDesc, IRQCHIP_AARCH64_VGICV3, IRQCHIP_X86_LAPIC_IOAPIC, MigArch,
    RoaringContainerHdr, RoaringContainerKind, VmStateHeader,
};

fn device() -> VmDevice<MockHypervisor> {
    VmDevice::new(MockHypervisor::new())
}

fn open_clone(dev: &mut VmDevice<MockHypervisor>) -> (u32, Chan) {
    let root = dev.attach();
    let clone = dev.walk(&root, b"clone").expect("walk clone");
    let mut clone = dev.open(&clone, ORDWR).expect("open clone");
    let mut buf = [0u8; 32];
    let n = dev.read(&mut clone, &mut buf, 0).expect("read vm id");
    let text = String::from_utf8_lossy(&buf[..n as usize]);
    let id: u32 = text.trim().parse().expect("numeric vm id");
    (id, clone)
}

fn open_node(dev: &mut VmDevice<MockHypervisor>, vm: u32, name: &[u8], mode: u32) -> Chan {
    let root = dev.attach();
    let dir = dev.walk(&root, vm.to_string().as_bytes()).expect("walk vm");
    let node = dev.walk(&dir, name).expect("walk node");
    dev.open(&node, mode).expect("open node")
}

fn write_ctl(dev: &mut VmDevice<MockHypervisor>, ctl: &mut Chan, line: &str) {
    dev.write(ctl, line.as_bytes(), 0).expect("ctl write");
}

fn read_all(dev: &mut VmDevice<MockHypervisor>, chan: &mut Chan) -> Vec<u8> {
    chan.offset = 0;
    let mut out = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        let offset = chan.offset;
        let n = dev.read(chan, &mut chunk, offset).expect("read") as usize;
        if n == 0 {
            break;
        }
        out.extend_from_slice(&chunk[..n]);
        if n < chunk.len() {
            break;
        }
    }
    out
}

fn x86() -> VcpuRegs {
    VcpuRegs::X86(X86Regs::long_mode(0x0010_0200, 0x0009_0000, 0x0008_f000))
}

fn decode_dirty(stream: &[u8]) -> (DirtyMapHeader, Vec<DirtySegmentDesc>, BTreeSet<u64>) {
    assert!(stream.len() >= DirtyMapHeader::LEN);
    let hdr = DirtyMapHeader::decode(&stream[..DirtyMapHeader::LEN]).expect("dirty header");
    let seg_end = DirtyMapHeader::LEN + hdr.segment_count as usize * DirtySegmentDesc::LEN;
    assert!(stream.len() >= seg_end);
    let mut segs = Vec::new();
    for i in 0..hdr.segment_count as usize {
        let at = DirtyMapHeader::LEN + i * DirtySegmentDesc::LEN;
        segs.push(
            DirtySegmentDesc::decode(&stream[at..at + DirtySegmentDesc::LEN])
                .expect("dirty segment"),
        );
    }

    let mut at = seg_end;
    let end = at + hdr.roaring_byte_len as usize;
    assert!(stream.len() >= end);
    let mut pages = BTreeSet::new();
    for _ in 0..hdr.container_count {
        let chdr = RoaringContainerHdr::decode(&stream[at..at + RoaringContainerHdr::LEN])
            .expect("container header");
        at += RoaringContainerHdr::LEN;
        let payload = &stream[at..at + chdr.payload_byte_len as usize];
        match chdr.kind {
            RoaringContainerKind::Array => {
                for low in payload.chunks_exact(2) {
                    let low = u16::from_le_bytes([low[0], low[1]]) as u64;
                    pages.insert((u64::from(chdr.high_key) << 16) | low);
                }
            }
            RoaringContainerKind::Bitmap => {
                for (i, byte) in payload.iter().enumerate() {
                    for bit in 0..8 {
                        if byte & (1 << bit) != 0 {
                            let low = (i * 8 + bit) as u64;
                            pages.insert((u64::from(chdr.high_key) << 16) | low);
                        }
                    }
                }
            }
            RoaringContainerKind::Run => {
                for pair in payload.chunks_exact(4) {
                    let start = u16::from_le_bytes([pair[0], pair[1]]) as u64;
                    let len = u16::from_le_bytes([pair[2], pair[3]]) as u64;
                    for low in start..=start + len {
                        pages.insert((u64::from(chdr.high_key) << 16) | low);
                    }
                }
            }
        }
        let padded = (chdr.payload_byte_len as usize + 7) & !7;
        at += padded;
    }
    assert_eq!(at, end, "the roaring stream length is exact");
    (hdr, segs, pages)
}

#[test]
fn dirty_and_snap_nodes_drive_the_ctl_language() {
    for (command, line) in [
        (CtlCommand::DirtyLog { on: true }, "dirtylog on"),
        (CtlCommand::DirtyLog { on: false }, "dirtylog off"),
        (CtlCommand::Quiesce, "quiesce"),
        (CtlCommand::Resume, "resume"),
    ] {
        assert_eq!(command.to_line(), line);
        assert_eq!(CtlCommand::parse(line), Ok(command));
    }
    assert!(CtlCommand::parse("dirtylog maybe").is_err());
    assert!(CtlCommand::parse("dirtylog").is_err());

    let mut dev = device();
    let (vm, _clone) = open_clone(&mut dev);
    let root = dev.attach();
    let dir = dev.walk(&root, vm.to_string().as_bytes()).unwrap();
    for (name, node) in [(b"dirty".as_slice(), NODE_DIRTY), (b"snap".as_slice(), NODE_SNAP)] {
        let file = dev.walk(&dir, name).expect("migration node");
        assert_eq!(file.qid.path, qid_path(vm, node));
        assert_eq!(qid_node(file.qid.path), node);
    }

    let dirty = dev.walk(&dir, b"dirty").unwrap();
    assert!(dev.open(&dirty, OWRITE).is_err());
    assert!(dev.open(&dirty, OREAD).is_ok());
    let snap = dev.walk(&dir, b"snap").unwrap();
    assert!(dev.open(&snap, ORDWR).is_ok());
}

#[test]
fn dirty_stream_is_the_canonical_vm_guest_phys_bitmap_and_clears_on_read() {
    let mut dev = device();
    let (vm, _clone) = open_clone(&mut dev);
    let mut ctl = open_node(&mut dev, vm, b"ctl", ORDWR);
    let mut mem = open_node(&mut dev, vm, b"mem", ORDWR);
    let mut regs = open_node(&mut dev, vm, b"regs", ORDWR);
    let mut dirty = open_node(&mut dev, vm, b"dirty", OREAD);

    write_ctl(&mut dev, &mut ctl, "memmap 0 0x0 7\n");
    write_ctl(&mut dev, &mut ctl, "memmap 1 0x100000000 7\n");
    write_ctl(&mut dev, &mut ctl, "vcpu create 0\n");
    dev.write(&mut regs, &x86().encode(), 0).expect("regs");

    assert!(dev.read(&mut dirty, &mut [0u8; 4096], 0).is_err(), "dirty logging must be armed");
    write_ctl(&mut dev, &mut ctl, "dirtylog on\n");

    dev.write(&mut mem, &[0xAA], 0x1000).expect("page 1");
    dev.write(&mut mem, &[0xBB; 8], 0x5abc).expect("page 5");
    dev.write(&mut mem, &[0xCC; 4096], 0x1_0000_3000).expect("slot 1 page 3");

    let stream = read_all(&mut dev, &mut dirty);
    let (hdr, segs, pages) = decode_dirty(&stream);
    assert_eq!(hdr.arch, MigArch::X86_64);
    assert_eq!(hdr.domain, DirtyDomain::VmGuestPhys);
    assert_eq!(hdr.flags, DIRTY_FLAG_CLEARED_ON_READ | DIRTY_FLAG_HAS_SHARED_SEG);
    assert_eq!(hdr.generation, 1);
    assert_eq!(hdr.dirty_page_count, 3);
    assert_eq!(hdr.segment_count, 2);
    assert_eq!(hdr.container_count, 2);
    assert_eq!(hdr.mm_epoch, 1);
    assert_eq!(hdr.proc_sec_flags, 0);
    assert_eq!(stream[0..8], *b"R9DIRTY1");

    assert_eq!(segs[0].base_page, 0);
    assert_eq!(segs[0].page_count, MEM_SLOT_DEFAULT_SIZE / PAGE_SIZE);
    assert_eq!(segs[1].base_page, MEM_SLOT_DEFAULT_SIZE / PAGE_SIZE);
    assert_eq!(segs[1].page_count, MEM_SLOT_DEFAULT_SIZE / PAGE_SIZE);
    assert_eq!(pages, BTreeSet::from([1, 5, (MEM_SLOT_DEFAULT_SIZE / PAGE_SIZE) + 3]));

    // The read atomically cleared the log; a second read is empty.
    let stream = read_all(&mut dev, &mut dirty);
    let (hdr, _segs, pages) = decode_dirty(&stream);
    assert_eq!(hdr.generation, 2);
    assert_eq!(hdr.dirty_page_count, 0);
    assert_eq!(hdr.container_count, 0);
    assert_eq!(hdr.roaring_byte_len, 0);
    assert!(pages.is_empty());

    // Quiesced harvests carry the frozen-final flag.
    dev.write(&mut mem, &[1], 0x9000).expect("page 9");
    write_ctl(&mut dev, &mut ctl, "quiesce\n");
    let stream = read_all(&mut dev, &mut dirty);
    let (hdr, _segs, pages) = decode_dirty(&stream);
    assert_eq!(
        hdr.flags,
        DIRTY_FLAG_CLEARED_ON_READ | DIRTY_FLAG_HAS_SHARED_SEG | DIRTY_FLAG_FROZEN_FINAL
    );
    assert_eq!(pages, BTreeSet::from([9]));

    write_ctl(&mut dev, &mut ctl, "resume\n");
    let stream = read_all(&mut dev, &mut dirty);
    let (hdr, _segs, _pages) = decode_dirty(&stream);
    assert_eq!(hdr.flags, DIRTY_FLAG_CLEARED_ON_READ | DIRTY_FLAG_HAS_SHARED_SEG);

    write_ctl(&mut dev, &mut ctl, "dirtylog off\n");
    assert!(dev.read(&mut dirty, &mut [0u8; 256], 0).is_err());
}

#[test]
fn mock_harvest_records_written_pages_and_clears_only_on_request() {
    let mut dev = device();
    let (vm, _clone) = open_clone(&mut dev);
    let mut ctl = open_node(&mut dev, vm, b"ctl", ORDWR);
    write_ctl(&mut dev, &mut ctl, "memmap 0 0x0 7\n");
    write_ctl(&mut dev, &mut ctl, "dirtylog on\n");

    dev.mem_write(vm, 0x2000, &[1]).unwrap();
    dev.mem_write(vm, 0x2abc, &[2, 3]).unwrap();
    dev.mem_write(vm, 0x3000, &[4]).unwrap();
    assert_eq!(dev.backend_mut().harvest_dirty_gpas(vm, false).unwrap(), vec![0x2000, 0x3000]);
    assert_eq!(dev.backend_mut().harvest_dirty_gpas(vm, false).unwrap(), vec![0x2000, 0x3000]);
    assert_eq!(dev.backend_mut().harvest_dirty_gpas(vm, true).unwrap(), vec![0x2000, 0x3000]);
    assert!(dev.backend_mut().harvest_dirty_gpas(vm, true).unwrap().is_empty());

    write_ctl(&mut dev, &mut ctl, "dirtylog off\n");
    dev.mem_write(vm, 0x4000, &[5]).unwrap();
    assert!(dev.backend_mut().harvest_dirty_gpas(vm, false).unwrap().is_empty());
}

#[test]
fn snap_requires_quiescence_and_restores_every_vcpu_onto_a_second_vm() {
    let mut dev = device();
    let (vm_a, _clone_a) = open_clone(&mut dev);
    let mut ctl_a = open_node(&mut dev, vm_a, b"ctl", ORDWR);
    let mut regs_a = open_node(&mut dev, vm_a, b"regs", ORDWR);
    let mut snap_a = open_node(&mut dev, vm_a, b"snap", ORDWR);

    write_ctl(&mut dev, &mut ctl_a, "memmap 0 0x0 7\n");
    write_ctl(&mut dev, &mut ctl_a, "vcpu create 0\n");
    write_ctl(&mut dev, &mut ctl_a, "vcpu create 1\n");
    dev.write(&mut regs_a, &x86().encode(), 0).unwrap();
    let vcpu1 =
        VcpuRegs::X86(X86Regs { rax: 0x1111, rip: 0x2222, ..X86Regs::long_mode(0x10, 0x20, 0x30) });
    dev.backend_mut().set_vcpu_regs(vm_a, 1, &vcpu1).unwrap();

    dev.backend_mut().push_exit(vm_a, VmExit::Hlt).unwrap();
    write_ctl(&mut dev, &mut ctl_a, "run\n");
    let mut wait = open_node(&mut dev, vm_a, b"wait", OREAD);
    let mut record = [0u8; 64];
    dev.read(&mut wait, &mut record, 0).unwrap();

    assert!(dev.read(&mut snap_a, &mut [0u8; 1024], 0).is_err(), "running VM");
    write_ctl(&mut dev, &mut ctl_a, "quiesce\n");

    let snap = read_all(&mut dev, &mut snap_a);
    let hdr = VmStateHeader::decode(&snap[..VmStateHeader::LEN]).expect("vm snapshot header");
    assert_eq!(snap[0..8], *b"R9VMSNP1");
    assert_eq!(hdr.arch, MigArch::X86_64);
    assert_eq!(hdr.irqchip_kind, IRQCHIP_X86_LAPIC_IOAPIC);
    assert_eq!(hdr.vcpu_count, 2);
    assert_eq!(hdr.guest_ram_pages, MEM_SLOT_DEFAULT_SIZE / PAGE_SIZE);
    assert_eq!(hdr.tsc_or_cntvoff, 1, "one guest exit elapsed");
    assert_eq!(hdr.vcpu_blob_bytes as usize, 2 * 200);
    assert_eq!(hdr.irqchip_blob_bytes, 0);
    assert_eq!(snap.len(), VmStateHeader::LEN + hdr.vcpu_blob_bytes as usize);
    assert_eq!(
        VcpuRegs::decode(&snap[VmStateHeader::LEN..VmStateHeader::LEN + X86_RECORD_LEN]).unwrap(),
        x86()
    );

    let (vm_b, _clone_b) = open_clone(&mut dev);
    let mut ctl_b = open_node(&mut dev, vm_b, b"ctl", ORDWR);
    let mut snap_b = open_node(&mut dev, vm_b, b"snap", ORDWR);
    write_ctl(&mut dev, &mut ctl_b, "memmap 0 0x0 7\n");
    assert!(dev.read(&mut snap_b, &mut [0u8; 1024], 0).is_err(), "fresh VM is not quiesced");

    assert_eq!(dev.write(&mut snap_b, &snap, 0).unwrap(), snap.len() as u64);
    assert_eq!(dev.backend().vcpu_regs(vm_b, 0), Some(x86()));
    assert_eq!(dev.backend().vcpu_regs(vm_b, 1), Some(vcpu1));
    assert_eq!(read_all(&mut dev, &mut snap_b), snap, "the restored image round-trips");

    write_ctl(&mut dev, &mut ctl_b, "resume\n");
    assert!(dev.read(&mut snap_b, &mut [0u8; 1024], 0).is_err(), "resumed VM");
    assert!(dev.write(&mut snap_b, &snap, 0).is_err(), "no restore over running vCPUs");
}

#[test]
fn snapshot_header_mismatches_fail_closed() {
    let mut dev = device();
    let (vm_a, _clone_a) = open_clone(&mut dev);
    let mut ctl_a = open_node(&mut dev, vm_a, b"ctl", ORDWR);
    let mut regs_a = open_node(&mut dev, vm_a, b"regs", ORDWR);
    let mut snap_a = open_node(&mut dev, vm_a, b"snap", ORDWR);
    write_ctl(&mut dev, &mut ctl_a, "memmap 0 0x0 7\n");
    write_ctl(&mut dev, &mut ctl_a, "vcpu create 0\n");
    dev.write(&mut regs_a, &x86().encode(), 0).unwrap();
    write_ctl(&mut dev, &mut ctl_a, "quiesce\n");
    let snap = read_all(&mut dev, &mut snap_a);

    let (vm_b, _clone_b) = open_clone(&mut dev);
    let mut snap_b = open_node(&mut dev, vm_b, b"snap", ORDWR);

    let mut bad_irqchip = snap.clone();
    bad_irqchip[14..16].copy_from_slice(&IRQCHIP_AARCH64_VGICV3.to_le_bytes());
    assert!(dev.write(&mut snap_b, &bad_irqchip, 0).is_err());

    let mut bad_count = snap.clone();
    bad_count[12..14].copy_from_slice(&0u16.to_le_bytes());
    assert!(dev.write(&mut snap_b, &bad_count, 0).is_err());
    bad_count[12..14].copy_from_slice(&65u16.to_le_bytes());
    assert!(dev.write(&mut snap_b, &bad_count, 0).is_err());

    let mut short = snap.clone();
    short.pop();
    assert!(dev.write(&mut snap_b, &short, 0).is_err());
    let mut long = snap.clone();
    long.push(0);
    assert!(dev.write(&mut snap_b, &long, 0).is_err());

    // A well-formed aarch64 header carrying x86 records is refused.
    let arm_hdr = VmStateHeader {
        arch: MigArch::Aarch64,
        vcpu_count: 1,
        irqchip_kind: IRQCHIP_AARCH64_VGICV3,
        guest_ram_pages: 1,
        tsc_or_cntvoff: 7,
        vcpu_blob_bytes: 200,
        irqchip_blob_bytes: 0,
    };
    let mut arm = vec![0u8; VmStateHeader::LEN];
    arm_hdr.encode(&mut arm).unwrap();
    arm.extend_from_slice(&snap[VmStateHeader::LEN..VmStateHeader::LEN + 200]);
    assert!(dev.write(&mut snap_b, &arm, 0).is_err());

    // The untouched image still restores.
    assert!(dev.write(&mut snap_b, &snap, 0).is_ok());
}

#[test]
fn quiesce_resume_require_vcpus_and_block_execution() {
    let mut dev = device();
    let (vm, _clone) = open_clone(&mut dev);
    let mut ctl = open_node(&mut dev, vm, b"ctl", ORDWR);

    assert!(dev.write(&mut ctl, b"quiesce\n", 0).is_err(), "no vCPUs");
    write_ctl(&mut dev, &mut ctl, "vcpu create 0\n");
    write_ctl(&mut dev, &mut ctl, "quiesce\n");
    assert!(dev.write(&mut ctl, b"quiesce\n", 0).is_err(), "already quiesced");
    assert!(dev.write(&mut ctl, b"run\n", 0).is_err(), "quiesced vCPUs do not run");
    assert!(dev.backend().is_quiesced(vm).unwrap_or(false));
    write_ctl(&mut dev, &mut ctl, "resume\n");
    assert!(dev.write(&mut ctl, b"resume\n", 0).is_err(), "already running");
    assert!(!dev.backend().is_quiesced(vm).unwrap_or(true));

    dev.backend_mut().push_exit(vm, VmExit::Hlt).unwrap();
    write_ctl(&mut dev, &mut ctl, "run\n");
}
