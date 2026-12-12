//! Host pins for the `#V` (`/dev/vm`) core (VM.1).
//!
//! The mock hypervisor scripts VM exits and owns sparse guest RAM, so the
//! tests exercise exactly what the r9sl client sees: the 64-byte wait
//! records, the architecture-tagged register records, `memmap` slot
//! validation, IRQ injection and the last-close teardown.

use port::dat::{Chan, ORDWR, OREAD, OWRITE};
use port::devvm::{
    Arm64Regs, CtlCommand, MAX_GSI, MAX_MEM_SLOTS, MAX_VCPUS, MEM_FLAG_READ, MEM_FLAG_RWX,
    MEM_SLOT_DEFAULT_SIZE, MemSlot, MockHypervisor, NODE_CLONE, NODE_CTL, NODE_IRQ, NODE_MEM,
    NODE_REGS, NODE_ROOT, NODE_VMDIR, NODE_WAIT, PAGE_SIZE, VM_SEGMENT_CLASS, VcpuRegs, VmDevice,
    VmExit, WAIT_RECORD_LEN, X86_RECORD_LEN, X86Regs, qid_node, qid_path, qid_vm,
};

fn device() -> VmDevice<MockHypervisor> {
    VmDevice::new(MockHypervisor::new())
}

fn open_clone(dev: &mut VmDevice<MockHypervisor>) -> (u32, Chan, Chan) {
    let root = dev.attach();
    let clone = dev.walk(&root, b"clone").expect("walk clone");
    let mut clone = dev.open(&clone, ORDWR).expect("open clone");
    let mut buf = [0u8; 32];
    let n = dev.read(&mut clone, &mut buf, 0).expect("read vm id");
    let text = String::from_utf8_lossy(&buf[..n as usize]);
    let id: u32 = text.trim().parse().expect("numeric vm id");
    assert_eq!(text, format!("{id}\n"));
    assert_eq!(qid_vm(clone.qid.path), id);
    (id, clone, root)
}

fn open_node(dev: &mut VmDevice<MockHypervisor>, vm: u32, name: &[u8], mode: u32) -> Chan {
    let root = dev.attach();
    let dir = dev.walk(&root, vm.to_string().as_bytes()).expect("walk vm");
    assert_eq!(qid_node(dir.qid.path), NODE_VMDIR);
    let node = dev.walk(&dir, name).expect("walk node");
    dev.open(&node, mode).expect("open node")
}

fn write_ctl(dev: &mut VmDevice<MockHypervisor>, ctl: &mut Chan, line: &str) {
    dev.write(ctl, line.as_bytes(), 0).expect("ctl write");
}

fn read_status(dev: &mut VmDevice<MockHypervisor>, ctl: &mut Chan) -> String {
    ctl.offset = 0;
    let mut buf = [0u8; 128];
    let n = dev.read(ctl, &mut buf, 0).expect("ctl read");
    String::from_utf8_lossy(&buf[..n as usize]).into_owned()
}

/// The wire record the r9sl client decodes, built independently here.
fn expected_exit(kind: u32, size: u32, addr: u64, value: u64) -> [u8; WAIT_RECORD_LEN] {
    let mut out = [0u8; WAIT_RECORD_LEN];
    out[0..4].copy_from_slice(&kind.to_le_bytes());
    out[4..8].copy_from_slice(&size.to_le_bytes());
    out[8..16].copy_from_slice(&addr.to_le_bytes());
    out[16..24].copy_from_slice(&value.to_le_bytes());
    out
}

fn expected_x86(regs: &X86Regs) -> Vec<u8> {
    let words = [
        regs.rax,
        regs.rbx,
        regs.rcx,
        regs.rdx,
        regs.rsi,
        regs.rdi,
        regs.rbp,
        regs.rsp,
        regs.r8,
        regs.r9,
        regs.r10,
        regs.r11,
        regs.r12,
        regs.r13,
        regs.r14,
        regs.r15,
        regs.rip,
        regs.rflags,
        regs.cr0,
        regs.cr2,
        regs.cr3,
        regs.cr4,
        regs.efer,
    ];
    let mut out = vec![0u8; X86_RECORD_LEN];
    out[0..4].copy_from_slice(&1u32.to_le_bytes());
    for (i, word) in words.iter().enumerate() {
        out[4 + i * 8..4 + i * 8 + 8].copy_from_slice(&word.to_le_bytes());
    }
    out
}

fn expected_arm64(regs: &Arm64Regs) -> Vec<u8> {
    let mut out = vec![0u8; 4 + 34 * 8];
    out[0..4].copy_from_slice(&2u32.to_le_bytes());
    for (i, word) in regs.x.iter().enumerate() {
        out[4 + i * 8..4 + i * 8 + 8].copy_from_slice(&word.to_le_bytes());
    }
    let at = 4 + 31 * 8;
    out[at..at + 8].copy_from_slice(&regs.sp.to_le_bytes());
    out[at + 8..at + 16].copy_from_slice(&regs.pc.to_le_bytes());
    out[at + 16..at + 24].copy_from_slice(&regs.pstate.to_le_bytes());
    out
}

#[test]
fn qid_paths_pack_every_node_of_the_tree() {
    assert_eq!(qid_path(0, NODE_ROOT), 0);
    assert_eq!(qid_path(0, NODE_CLONE), 1);
    assert_eq!(qid_path(0x1234_5678, 0xAA), ((0x0034_5678u64) << 8) | 0xAA);
    assert_eq!(qid_vm(qid_path(0x1234_5678, 7)), 0x0034_5678);
    assert_eq!(qid_node(qid_path(0x1234_5678, 7)), 7);

    let mut dev = device();
    let (vm, clone, _root) = open_clone(&mut dev);
    assert_eq!(clone.qid.path, qid_path(vm, NODE_CLONE));
    assert_eq!(clone.qid.typ, 0);

    let root = dev.attach();
    assert_eq!(root.qid.path, qid_path(0, NODE_ROOT));
    assert_eq!(root.qid.typ, 0x80);
    let dir = dev.walk(&root, vm.to_string().as_bytes()).expect("vm dir");
    assert_eq!(dir.qid.path, qid_path(vm, NODE_VMDIR));
    assert_eq!(dir.qid.typ, 0x80);
    for (name, node) in [
        (b"ctl".as_slice(), NODE_CTL),
        (b"mem".as_slice(), NODE_MEM),
        (b"regs".as_slice(), NODE_REGS),
        (b"wait".as_slice(), NODE_WAIT),
        (b"irq".as_slice(), NODE_IRQ),
    ] {
        let file = dev.walk(&dir, name).expect("node");
        assert_eq!(file.qid.path, qid_path(vm, node), "{}", String::from_utf8_lossy(name));
    }

    assert!(dev.walk(&root, b"bogus").is_err());
    assert!(dev.walk(&root, b"clone/").is_err());
    assert!(dev.walk(&root, b"9999").is_err());
    assert!(dev.open(&root, OWRITE).is_err());
    let clone = dev.walk(&root, b"clone").unwrap();
    assert!(dev.open(&clone, OWRITE).is_err());
}

#[test]
fn ctl_commands_match_the_r9sl_wire_exactly() {
    let cases = [
        (CtlCommand::Run, "run"),
        (CtlCommand::Pause, "pause"),
        (CtlCommand::VcpuCreate { id: 0 }, "vcpu create 0"),
        (CtlCommand::VcpuRun { id: 3 }, "vcpu run 3"),
        (CtlCommand::VcpuPause { id: 3 }, "vcpu pause 3"),
        (CtlCommand::Memmap { slot: 0, gpa: 0x1_0000_0000, flags: 7 }, "memmap 0 0x100000000 7"),
        (CtlCommand::Irq { gsi: 32 }, "irq 32"),
        (CtlCommand::IrqLine { vector: 48, level: 1 }, "irqline 48 1"),
        (CtlCommand::MmioRead { value: 0xfeed }, "mmio-read 0xfeed"),
        (CtlCommand::PioRead { value: 0x60 }, "pio-read 0x60"),
    ];
    for (command, line) in cases {
        assert_eq!(command.to_line(), line);
        assert_eq!(command.to_wire(), format!("{line}\n").into_bytes());
        assert_eq!(CtlCommand::parse(line).expect("parse"), command);
    }
    assert_eq!(
        CtlCommand::parse("memmap 1 0xabc 3"),
        Ok(CtlCommand::Memmap { slot: 1, gpa: 0xabc, flags: 3 })
    );
    for bad in [
        "",
        "mmap 0 1 2",
        "memmap x 1 2",
        "memmap 0 1",
        "memmap 0 1 2 extra",
        "memmap 0 -1 2",
        "vcpu run",
        "vcpu run 0 extra",
        "vcpu create 0x",
        "irqline 1 2 3",
    ] {
        assert!(CtlCommand::parse(bad).is_err(), "{bad:?} must be refused");
    }
}

#[test]
fn vm_exit_records_are_the_exact_64_byte_layout() {
    let cases = [
        (VmExit::MmioRead { gpa: 0x0a00_0000, size: 4 }, expected_exit(1, 4, 0x0a00_0000, 0)),
        (
            VmExit::MmioWrite { gpa: 0x0a00_0004, size: 8, value: 0xdead_beef_cafe_f00d },
            expected_exit(2, 8, 0x0a00_0004, 0xdead_beef_cafe_f00d),
        ),
        (VmExit::PioIn { port: 0x3f8, size: 1 }, expected_exit(3, 1, 0x3f8, 0)),
        (
            VmExit::PioOut { port: 0x3f8, size: 4, value: 0x4142_4344 },
            expected_exit(4, 4, 0x3f8, 0x4142_4344),
        ),
        (VmExit::Hlt, expected_exit(5, 0, 0, 0)),
        (VmExit::Shutdown, expected_exit(6, 0, 0, 0)),
    ];
    for (exit, bytes) in cases {
        let encoded = exit.encode();
        assert_eq!(encoded, bytes, "{exit:?}");
        assert_eq!(&encoded[24..], &[0u8; 40], "the tail stays zero");
        assert_eq!(VmExit::decode(&bytes), Ok(exit));
    }

    let mut unknown = VmExit::Hlt.encode();
    unknown[0..4].copy_from_slice(&99u32.to_le_bytes());
    assert!(VmExit::decode(&unknown).is_err());
    assert!(VmExit::decode(&VmExit::Hlt.encode()[..63]).is_err());

    let mut bad_size = VmExit::MmioRead { gpa: 0, size: 4 }.encode();
    bad_size[4..8].copy_from_slice(&3u32.to_le_bytes());
    assert!(VmExit::decode(&bad_size).is_err());

    let mut bad_port = VmExit::PioIn { port: 1, size: 1 }.encode();
    bad_port[8..16].copy_from_slice(&0x1_0000u64.to_le_bytes());
    assert!(VmExit::decode(&bad_port).is_err());

    let mut bad_value = VmExit::PioOut { port: 1, size: 1, value: 1 }.encode();
    bad_value[16..24].copy_from_slice(&0x1_0000_0000u64.to_le_bytes());
    assert!(VmExit::decode(&bad_value).is_err());
}

#[test]
fn register_records_are_the_exact_r9sl_layout() {
    let x86 = X86Regs::long_mode(0x0010_0200, 0x0009_0000, 0x0008_f000);
    let tagged = VcpuRegs::X86(x86);
    let bytes = tagged.encode();
    assert_eq!(bytes.len(), 196);
    assert_eq!(bytes, expected_x86(&x86));
    assert_eq!(VcpuRegs::decode(&bytes), Ok(tagged));
    assert!(VcpuRegs::decode(&bytes[..8]).is_err());
    assert!(VcpuRegs::decode(&[9, 0, 0, 0]).is_err());

    let arm = Arm64Regs::boot(0x4008_0000, 0x47fe_0000, 0x4800_0000);
    let tagged = VcpuRegs::Arm64(arm);
    let bytes = tagged.encode();
    assert_eq!(bytes.len(), 4 + 34 * 8);
    assert_eq!(bytes, expected_arm64(&arm));
    assert_eq!(VcpuRegs::decode(&bytes), Ok(tagged));
    assert!(VcpuRegs::decode(&bytes[..4 + 33 * 8]).is_err());
}

#[test]
fn lifecycle_clone_memmap_regs_mem_run_wait_irq_close() {
    let mut dev = device();
    let (vm, clone, _root) = open_clone(&mut dev);
    assert_eq!(dev.vm_count(), 1);
    assert_eq!(dev.backend().created_count(), 1);
    // The r9sl client closes the clone fd before opening the nodes.
    dev.close(&clone);
    assert_eq!(dev.vm_count(), 1, "an armed clone keeps the VM alive");

    let mut ctl = open_node(&mut dev, vm, b"ctl", ORDWR);
    let mut mem = open_node(&mut dev, vm, b"mem", ORDWR);
    let mut regs = open_node(&mut dev, vm, b"regs", ORDWR);
    let mut wait = open_node(&mut dev, vm, b"wait", OREAD);
    let mut irq = open_node(&mut dev, vm, b"irq", OWRITE);

    write_ctl(&mut dev, &mut ctl, "memmap 0 0x0 7\n");
    let backing = dev.mem_backing(vm, 0).expect("slot 0");
    assert_eq!(
        backing,
        port::devvm::MemBacking {
            vm_id: vm,
            slot: 0,
            gpa: 0,
            size: MEM_SLOT_DEFAULT_SIZE,
            flags: MEM_FLAG_RWX,
        }
    );
    assert_eq!(backing.segment_class(), VM_SEGMENT_CLASS);
    assert_eq!(VM_SEGMENT_CLASS, "vm");
    assert!(backing.page_aligned());
    assert_eq!(dev.backend().slots(vm).map(|s| s.len()), Some(1));
    assert!(read_status(&mut dev, &mut ctl).contains("slots 1"));

    write_ctl(&mut dev, &mut ctl, "vcpu create 0\n");
    let regs_in = VcpuRegs::X86(X86Regs::long_mode(0x0010_0200, 0x0009_0000, 0x0008_f000));
    let written = regs_in.encode();
    assert_eq!(dev.write(&mut regs, &written, 0).expect("regs write"), written.len() as u64);
    let mut regs_out = [0u8; 320];
    let n = dev.read(&mut regs, &mut regs_out, 0).expect("regs read");
    assert_eq!(&regs_out[..n as usize], &written[..]);
    assert_eq!(dev.backend().regs(vm), Some(regs_in));
    assert!(
        dev.write(&mut regs, &written[..X86_RECORD_LEN - 1], 0).is_err(),
        "a short register record is refused"
    );
    let mut long = written.clone();
    long.push(0);
    assert!(dev.write(&mut regs, &long, 0).is_err(), "a long record is refused");
    assert_eq!(dev.backend().regs(vm), Some(regs_in), "the refused writes changed nothing");

    dev.write(&mut mem, b"guest", 0x100).expect("mem write");
    let mut got = [0u8; 5];
    dev.read(&mut mem, &mut got, 0x100).expect("mem read");
    assert_eq!(&got, b"guest");
    let mut mock_got = [0u8; 5];
    dev.backend_mut().mem_read(vm, 0x100, &mut mock_got).expect("mock read");
    assert_eq!(&mock_got, b"guest");

    dev.backend_mut().push_exit(vm, VmExit::MmioRead { gpa: 0x0a00_0000, size: 4 }).unwrap();
    dev.backend_mut()
        .push_exit(
            vm,
            VmExit::MmioWrite { gpa: 0x0a00_0004, size: 8, value: 0xdead_beef_cafe_f00d },
        )
        .unwrap();
    dev.backend_mut().push_exit(vm, VmExit::PioIn { port: 0x3f8, size: 1 }).unwrap();
    dev.backend_mut().push_exit(vm, VmExit::Hlt).unwrap();
    dev.backend_mut().push_exit(vm, VmExit::Shutdown).unwrap();

    let mut short = [0u8; WAIT_RECORD_LEN - 1];
    assert!(dev.read(&mut wait, &mut short, 0).is_err(), "short wait buffer");
    assert!(dev.read(&mut wait, &mut [0u8; WAIT_RECORD_LEN], 0).is_err(), "nothing pending");

    write_ctl(&mut dev, &mut ctl, "run\n");
    let mut record = [0u8; WAIT_RECORD_LEN];
    let n = dev.read(&mut wait, &mut record, 0).expect("wait mmio read");
    assert_eq!(n as usize, WAIT_RECORD_LEN);
    assert_eq!(record, expected_exit(1, 4, 0x0a00_0000, 0));

    write_ctl(&mut dev, &mut ctl, "mmio-read 0xabcd\n");
    write_ctl(&mut dev, &mut ctl, "run\n");
    let n = dev.read(&mut wait, &mut record, 0).expect("wait mmio write");
    assert_eq!(n as usize, WAIT_RECORD_LEN);
    assert_eq!(record, expected_exit(2, 8, 0x0a00_0004, 0xdead_beef_cafe_f00d));

    write_ctl(&mut dev, &mut ctl, "run\n");
    let n = dev.read(&mut wait, &mut record, 0).expect("wait pio in");
    assert_eq!(n as usize, WAIT_RECORD_LEN);
    assert_eq!(record, expected_exit(3, 1, 0x3f8, 0));
    assert!(dev.write(&mut ctl, b"run\n", 0).is_err(), "the port read must be completed first");
    write_ctl(&mut dev, &mut ctl, "pio-read 0x60\n");

    write_ctl(&mut dev, &mut ctl, "run\n");
    dev.read(&mut wait, &mut record, 0).expect("wait hlt");
    assert_eq!(record, expected_exit(5, 0, 0, 0));

    write_ctl(&mut dev, &mut ctl, "run\n");
    dev.read(&mut wait, &mut record, 0).expect("wait shutdown");
    assert_eq!(record, expected_exit(6, 0, 0, 0));

    dev.write(&mut irq, b"32\n", 0).expect("irq node");
    write_ctl(&mut dev, &mut ctl, "irq 33\nirqline 48 1\nirqline 49 0\n");
    assert_eq!(
        dev.backend().irqs(vm),
        Some([(32, true), (33, true), (48, true), (49, false)].as_slice())
    );

    for chan in [ctl, mem, regs, wait, irq] {
        dev.close(&chan);
    }
    assert_eq!(dev.vm_count(), 0);
    assert!(!dev.backend().is_live(vm));
    assert_eq!(dev.backend().destroyed_count(), 1);
}

#[test]
fn memmap_rejects_overlap_alignment_bounds_and_slot_exhaustion() {
    let mut dev = device();
    let (vm, _clone, _root) = open_clone(&mut dev);
    let mut ctl = open_node(&mut dev, vm, b"ctl", ORDWR);

    // A parse failure applies no earlier line.
    assert!(dev.write(&mut ctl, b"memmap 0 0x0 7\nbogus\n", 0).is_err());
    assert!(dev.mem_backings(vm).unwrap().is_empty());

    write_ctl(&mut dev, &mut ctl, "memmap 0 0x0 7\n");
    assert!(dev.write(&mut ctl, b"memmap 0 0x0 7\n", 0).is_err(), "duplicate slot");
    assert!(dev.write(&mut ctl, b"memmap 1 0x1000 7\n", 0).is_err(), "overlapping slot");
    assert!(dev.write(&mut ctl, b"memmap 1 0x123456 7\n", 0).is_err(), "unaligned gpa");
    assert!(dev.write(&mut ctl, b"memmap 1 0x1_0000_0000 8\n", 0).is_err(), "unknown flag");
    assert!(dev.write(&mut ctl, b"memmap 1 0x1_0000_0000 0\n", 0).is_err(), "empty access flags");
    assert!(dev.map_mem(vm, 1, 0x1_0000_0000, PAGE_SIZE + 1, 7).is_err(), "unaligned length");
    assert!(dev.map_mem(vm, MAX_MEM_SLOTS as u32, 0x1_0000_0000, PAGE_SIZE, 7).is_err());

    for slot in 1..MAX_MEM_SLOTS as u32 {
        let gpa = u64::from(slot) * MEM_SLOT_DEFAULT_SIZE;
        dev.map_mem(vm, slot, gpa, MEM_SLOT_DEFAULT_SIZE, 7).expect("slot");
    }
    assert_eq!(dev.mem_backings(vm).unwrap().len(), MAX_MEM_SLOTS);
    assert!(
        dev.map_mem(vm, MAX_MEM_SLOTS as u32, 0x1000_0000_0000, PAGE_SIZE, 7).is_err(),
        "slot id bound"
    );
    assert_eq!(dev.backend().slots(vm).map(|s| s.len()), Some(MAX_MEM_SLOTS));
}

#[test]
fn mem_node_is_bounds_checked_against_the_mapped_slots() {
    let mut dev = device();
    let (vm, _clone, _root) = open_clone(&mut dev);
    let mut ctl = open_node(&mut dev, vm, b"ctl", ORDWR);
    let mut mem = open_node(&mut dev, vm, b"mem", ORDWR);

    let mut one = [0u8; 1];
    assert!(dev.read(&mut mem, &mut one, 0).is_err(), "no slot mapped");
    assert!(dev.write(&mut mem, &[1], 0).is_err(), "no slot mapped");

    write_ctl(&mut dev, &mut ctl, "memmap 0 0x0 7\n");
    let end = MEM_SLOT_DEFAULT_SIZE;
    assert!(dev.read(&mut mem, &mut one, end).is_err(), "read at the end");
    assert!(dev.write(&mut mem, &[0u8; 2], end - 1).is_err(), "write crosses the end");
    dev.write(&mut mem, &[0xAA; 4], end - 4).expect("last word");
    let mut tail = [0u8; 4];
    dev.read(&mut mem, &mut tail, end - 4).expect("last word read");
    assert_eq!(tail, [0xAA; 4]);

    assert!(dev.mem_read(vm, u64::MAX, &mut one).is_err(), "overflow");

    dev.map_mem(vm, 1, MEM_SLOT_DEFAULT_SIZE, PAGE_SIZE, MEM_FLAG_READ).expect("read-only slot");
    assert!(dev.write(&mut mem, &[1], MEM_SLOT_DEFAULT_SIZE).is_err(), "write denied");
    dev.read(&mut mem, &mut one, MEM_SLOT_DEFAULT_SIZE).expect("read allowed");
    assert_eq!(one, [0]);
    assert_eq!(qid_node(mem.qid.path), NODE_MEM);
}

#[test]
fn malformed_ctl_and_bad_irq_lines_are_refused() {
    let mut dev = device();
    let (vm, _clone, _root) = open_clone(&mut dev);
    let mut ctl = open_node(&mut dev, vm, b"ctl", ORDWR);
    let mut irq = open_node(&mut dev, vm, b"irq", OWRITE);

    for line in [
        "bogus\n",
        "vcpu create\n",
        "vcpu create x\n",
        "memmap 0 1\n",
        "run extra\n",
        "irqline 4 2\n",
        "irq 1024\n",
    ] {
        assert!(dev.write(&mut ctl, line.as_bytes(), 0).is_err(), "{line:?}");
    }
    for line in ["bogus\n", "irq\n", "irqline 4 2\n", "irq 1024\n", "48 1 extra\n"] {
        assert!(dev.write(&mut irq, line.as_bytes(), 0).is_err(), "{line:?}");
    }

    assert!(dev.write(&mut irq, b"irqline 48 1\n", 0).is_ok());
    assert!(dev.write(&mut irq, b"irq 49\n", 0).is_ok());
    assert_eq!(dev.backend().irqs(vm), Some([(48, true), (49, true)].as_slice()));
    assert_eq!(MAX_GSI, 1023);

    assert!(dev.open(&irq, OREAD).is_err(), "irq is write-only");
    let wait = {
        let root = dev.attach();
        let dir = dev.walk(&root, vm.to_string().as_bytes()).unwrap();
        dev.walk(&dir, b"wait").unwrap()
    };
    assert!(dev.open(&wait, OWRITE).is_err(), "wait is read-only");
}

#[test]
fn pause_vcpu_and_reset_controls_drive_execution() {
    let mut dev = device();
    let (vm, _clone, _root) = open_clone(&mut dev);
    let mut ctl = open_node(&mut dev, vm, b"ctl", ORDWR);

    assert!(dev.write(&mut ctl, b"run\n", 0).is_err(), "no vCPU yet");
    write_ctl(&mut dev, &mut ctl, "vcpu create 0\n");
    assert!(dev.write(&mut ctl, b"vcpu create 0\n", 0).is_err(), "duplicate vCPU");
    assert!(
        dev.write(&mut ctl, format!("vcpu create {MAX_VCPUS}\n").as_bytes(), 0).is_err(),
        "vCPU id bound"
    );
    write_ctl(&mut dev, &mut ctl, "vcpu create 1\n");
    assert!(dev.write(&mut ctl, b"vcpu run 9\n", 0).is_err(), "unknown vCPU");
    assert!(dev.write(&mut ctl, b"vcpu pause 9\n", 0).is_err(), "unknown vCPU");

    write_ctl(&mut dev, &mut ctl, "pause\n");
    assert!(read_status(&mut dev, &mut ctl).contains("paused"));
    write_ctl(&mut dev, &mut ctl, "vcpu pause 1\n");
    assert!(read_status(&mut dev, &mut ctl).contains("paused"));

    dev.backend_mut().push_exit(vm, VmExit::Hlt).unwrap();
    write_ctl(&mut dev, &mut ctl, "vcpu run 1\n");
    let mut wait = open_node(&mut dev, vm, b"wait", OREAD);
    let mut record = [0u8; WAIT_RECORD_LEN];
    dev.read(&mut wait, &mut record, 0).expect("hlt after resume");
    assert_eq!(record, expected_exit(5, 0, 0, 0));
    assert!(read_status(&mut dev, &mut ctl).contains("running"));

    write_ctl(&mut dev, &mut ctl, "pause\nreset\n");
    assert!(read_status(&mut dev, &mut ctl).contains("running"));
    dev.backend_mut().push_exit(vm, VmExit::Shutdown).unwrap();
    write_ctl(&mut dev, &mut ctl, "run\n");
    dev.read(&mut wait, &mut record, 0).expect("shutdown after reset");
    assert_eq!(record, expected_exit(6, 0, 0, 0));
}

#[test]
fn vms_are_isolated_memory_registers_irqs_and_lifecycle() {
    let mut dev = device();
    let (vm_a, clone_a, _root_a) = open_clone(&mut dev);
    let (vm_b, clone_b, _root_b) = open_clone(&mut dev);
    assert_ne!(vm_a, vm_b);
    assert_eq!(dev.vm_count(), 2);

    let mut ctl_a = open_node(&mut dev, vm_a, b"ctl", ORDWR);
    let mut mem_a = open_node(&mut dev, vm_a, b"mem", ORDWR);
    let mut regs_a = open_node(&mut dev, vm_a, b"regs", ORDWR);
    let mut irq_a = open_node(&mut dev, vm_a, b"irq", OWRITE);
    let mut ctl_b = open_node(&mut dev, vm_b, b"ctl", ORDWR);
    let mut mem_b = open_node(&mut dev, vm_b, b"mem", ORDWR);
    let mut regs_b = open_node(&mut dev, vm_b, b"regs", ORDWR);

    write_ctl(&mut dev, &mut ctl_a, "memmap 0 0x0 7\n");
    write_ctl(&mut dev, &mut ctl_b, "memmap 0 0x0 7\n");
    dev.write(&mut mem_a, b"only-a", 0x200).expect("A write");
    let mut got = [0u8; 6];
    dev.read(&mut mem_b, &mut got, 0x200).expect("B read");
    assert_eq!(got, [0u8; 6], "B never sees A's bytes");
    dev.read(&mut mem_a, &mut got, 0x200).expect("A read");
    assert_eq!(&got, b"only-a");
    assert_eq!(dev.backend().slots(vm_b).map(|s| s.len()), Some(1));

    let x86 = VcpuRegs::X86(X86Regs::long_mode(0x1000, 0x90000, 0x8f000));
    let arm = VcpuRegs::Arm64(Arm64Regs::boot(0x4008_0000, 0x47fe_0000, 0x4800_0000));
    dev.write(&mut regs_a, &x86.encode(), 0).unwrap();
    dev.write(&mut regs_b, &arm.encode(), 0).unwrap();
    assert_eq!(dev.backend().regs(vm_a), Some(x86));
    assert_eq!(dev.backend().regs(vm_b), Some(arm));

    dev.write(&mut irq_a, b"32\n", 0).unwrap();
    assert_eq!(dev.backend().irqs(vm_a), Some([(32, true)].as_slice()));
    assert_eq!(dev.backend().irqs(vm_b), Some([].as_slice()));

    dev.map_mem(vm_a, 1, MEM_SLOT_DEFAULT_SIZE, MEM_SLOT_DEFAULT_SIZE, 7).unwrap();
    let mut one = [0u8; 1];
    assert!(
        dev.mem_read(vm_b, MEM_SLOT_DEFAULT_SIZE, &mut one).is_err(),
        "A's second slot does not exist in B"
    );
    assert_eq!(dev.mem_backing(vm_b, 1), None);
    assert!(dev.mem_backing(vm_a, 1).is_some());

    for chan in [ctl_a, mem_a, regs_a, irq_a] {
        dev.close(&chan);
    }
    dev.close(&clone_a);
    assert!(!dev.backend().is_live(vm_a));
    assert!(dev.backend().is_live(vm_b), "B survives A's teardown");
    assert_eq!(dev.vm_count(), 1);

    dev.write(&mut mem_b, b"B", 0x300).unwrap();
    let mut b = [0u8; 1];
    dev.read(&mut mem_b, &mut b, 0x300).unwrap();
    assert_eq!(b, *b"B");

    for chan in [ctl_b, mem_b, regs_b] {
        dev.close(&chan);
    }
    dev.close(&clone_b);
    assert_eq!(dev.vm_count(), 0);
    assert_eq!(dev.backend().destroyed_count(), 2);
}

#[test]
fn last_close_destroys_and_clone_only_close_does_not_leak_live_vms() {
    let mut dev = device();

    // Reading clone arms the VM; closing the allocator fd alone leaves it
    // available for the lazy node opens the r9sl client performs.
    let (vm, clone, _root) = open_clone(&mut dev);
    dev.close(&clone);
    assert!(dev.backend().is_live(vm));
    let ctl = open_node(&mut dev, vm, b"ctl", ORDWR);
    dev.close(&ctl);
    assert!(!dev.backend().is_live(vm));
    assert_eq!(dev.vm_count(), 0);

    // A clone that is never read is a bare allocator handle.
    let root = dev.attach();
    let clone = dev.walk(&root, b"clone").unwrap();
    let clone = dev.open(&clone, ORDWR).unwrap();
    let vm = qid_vm(clone.qid.path);
    dev.close(&clone);
    assert!(!dev.backend().is_live(vm));
    assert_eq!(dev.vm_count(), 0);

    // While any node ref is open the VM stays up.
    let (vm, clone, _root) = open_clone(&mut dev);
    let ctl = open_node(&mut dev, vm, b"ctl", ORDWR);
    let mem = open_node(&mut dev, vm, b"mem", ORDWR);
    dev.close(&ctl);
    assert!(dev.backend().is_live(vm));
    dev.close(&clone);
    assert!(dev.backend().is_live(vm));
    dev.close(&mem);
    assert!(!dev.backend().is_live(vm));
}

#[test]
fn memslot_descriptor_is_ready_for_segattach_fd() {
    let mut dev = device();
    let (vm, _clone, _root) = open_clone(&mut dev);
    let backing = dev.map_mem(vm, 3, 0x2_0000_0000, 4 * PAGE_SIZE, 7).unwrap();
    assert_eq!(backing.segment_class(), "vm");
    assert_eq!(backing.vm_id, vm);
    assert_eq!(backing.slot, 3);
    assert_eq!(backing.gpa, 0x2_0000_0000);
    assert_eq!(backing.size, 4 * PAGE_SIZE);
    assert_eq!(backing.end(), 0x2_0000_4000);
    assert!(backing.page_aligned());
    assert_eq!(
        MemSlot { slot: 3, gpa: backing.gpa, size: backing.size, flags: backing.flags }
            .segment_class(),
        "vm"
    );
}
