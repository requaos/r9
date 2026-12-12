//! A simulated `r9SL` microVM over both `#V` and the r9SL VMM core.
//!
//! Each node owns three views of one guest:
//!
//! * `port::devvm::VmDevice<MockHypervisor>` — the kernel `#V` surface that
//!   exports `R9DIRTY1` (`VmGuestPhys`) pre-copy rounds and the `R9VMSNP1`
//!   architectural snapshot;
//! * `r9sl::vm_dev::MockVmBackend` — the VMM's guest memory and registers;
//! * `r9sl::mmio::MmioBus` — the VirtIO-MMIO transport with an active
//!   `virtio-console` and `virtio-blk`.
//!
//! Guest writes go through [`MicroVmNode::write_guest`], which keeps all
//! three in lockstep, so "byte-identical guest RAM" is a claim about the same
//! bytes the guest, the `#V` device and the migrator all saw.

#![forbid(unsafe_code)]

use std::collections::BTreeSet;

use port::dat::{Chan, ORDWR, OREAD};
use port::devvm::{
    ARM64_RECORD_LEN, MEM_SLOT_DEFAULT_SIZE, MockHypervisor, NODE_DIRTY, NODE_SNAP, PAGE_SIZE,
    VcpuRegs as PortVcpuRegs, VmDevice, X86_RECORD_LEN, X86Regs as PortX86Regs, qid_node,
};
use port::migration_wire::{
    DirtyDomain, IRQCHIP_X86_LAPIC_IOAPIC, MigArch, VmStateHeader,
};
use r9sl::mem::GuestMemory;
use r9sl::mig::{MigrationReport, R9slMigrator};
use r9sl::mmio::{
    DEVICE_FEATURES, DEVICE_FEATURES_SEL, DRIVER_FEATURES, DRIVER_FEATURES_SEL, INTERRUPT_ACK,
    INTERRUPT_STATUS, MmioBus, MmioQueueState, QUEUE_DESC_HIGH, QUEUE_DESC_LOW, QUEUE_DEVICE_HIGH,
    QUEUE_DEVICE_LOW, QUEUE_DRIVER_HIGH, QUEUE_DRIVER_LOW, QUEUE_NOTIFY, QUEUE_NUM, QUEUE_NUM_MAX,
    QUEUE_READY, QUEUE_SEL, STATUS, STATUS_ACKNOWLEDGE, STATUS_DRIVER, STATUS_DRIVER_OK,
    STATUS_FAILED, STATUS_FEATURES_OK,
};
use r9sl::virtio::queue::{VIRTQ_DESC_F_NEXT, VIRTQ_DESC_F_WRITE};
use r9sl::virtio::{Blk, Console, MemBlock, VecConsole};
use r9sl::vm_dev::{
    MockVmBackend, VcpuRegs, VmBackend, VmExit, X86Regs,
};

use crate::proc_wire::{DecodedDirty, decode_dirty};

/// The console's MMIO window.
pub const CONSOLE_BASE: u64 = 0x0A00_0000;
/// The block device's MMIO window.
pub const BLK_BASE: u64 = CONSOLE_BASE + 0x1000;
/// The active guest RAM window both views share (the `#V` slot is 4 GiB but
/// only the first MiB is populated for the fixture).
pub const ACTIVE_RAM: u64 = 1 << 20;
const SECTOR: usize = 512;

#[derive(Clone, Copy, Debug)]
pub struct QueueLayout {
    pub index: u16,
    pub size: u16,
    pub desc: u64,
    pub driver: u64,
    pub device: u64,
}

/// The r9SL `MockVmBackend` id (the device-side `#V` id is assigned by `#V`).
pub const VMM_ID: u32 = 0;

/// One simulated microVM node.
pub struct MicroVmNode {
    pub devvm: VmDevice<MockHypervisor>,
    pub vm_id: u32,
    pub clone: Chan,
    pub vmm: MockVmBackend,
    pub bus: MmioBus,
    pub bump: u64,
    pub console: QueueLayout,
    pub blk: QueueLayout,
    pub console_backend: VecConsole,
    pub blk_backend: MemBlock,
    regs: [VcpuRegs; 2],
}

impl MicroVmNode {
    /// Boot a two-vCPU guest with a console and a block device attached.
    pub fn boot() -> Self {
        let mut devvm = VmDevice::new(MockHypervisor::new());
        let (vm_id, clone) = open_clone(&mut devvm);
        let root = devvm.attach();
        let dir = devvm.walk(&root, vm_id.to_string().as_bytes()).expect("walk vm");
        let ctl = devvm.walk(&dir, b"ctl").expect("walk ctl");
        let mut ctl = devvm.open(&ctl, ORDWR).expect("open ctl");
        let regs_node = devvm.walk(&dir, b"regs").expect("walk regs");
        let mut regs_node = devvm.open(&regs_node, ORDWR).expect("open regs");
        write_ctl(&mut devvm, &mut ctl, "memmap 0 0x0 7\n");
        write_ctl(&mut devvm, &mut ctl, "vcpu create 0\n");
        write_ctl(&mut devvm, &mut ctl, "vcpu create 1\n");

        let dev_vcpu0 =
            PortVcpuRegs::X86(PortX86Regs::long_mode(0x0010_0200, 0x0009_0000, 0x0008_f000));
        let dev_vcpu1 = PortVcpuRegs::X86(PortX86Regs {
            rax: 0x1111_2222,
            rbx: 0x3333_4444,
            rip: 0x5555_6666,
            ..PortX86Regs::long_mode(0x10, 0x20, 0x30)
        });
        devvm.write(&mut regs_node, &dev_vcpu0.encode(), 0).expect("write vcpu0 regs");
        devvm.backend_mut().set_vcpu_regs(vm_id, 1, &dev_vcpu1).expect("write vcpu1 regs");

        let vcpu0 = VcpuRegs::X86(X86Regs::long_mode(0x0010_0200, 0x0009_0000, 0x0008_f000));
        let vcpu1 = VcpuRegs::X86(X86Regs {
            rax: 0x1111_2222,
            rbx: 0x3333_4444,
            rip: 0x5555_6666,
            ..X86Regs::long_mode(0x10, 0x20, 0x30)
        });
        let mut vmm = MockVmBackend::new(ACTIVE_RAM).expect("allocate guest RAM");
        vmm.set_vcpu_count(2).expect("two vCPUs");
        vmm.set_vcpu_regs(0, &vcpu0).expect("vmm vcpu0");
        vmm.set_vcpu_regs(1, &vcpu1).expect("vmm vcpu1");

        let console_backend = VecConsole::new();
        let blk_backend = MemBlock::new(64 * SECTOR);
        let mut bus = MmioBus::new();
        bus.add(CONSOLE_BASE, Console::new(console_backend.clone()), 5).expect("console");
        bus.add(BLK_BASE, Blk::new(blk_backend.clone()), 6).expect("blk");

        let mut node = Self {
            devvm,
            vm_id,
            clone,
            vmm,
            bus,
            bump: 0x80_000,
            console: QueueLayout { index: 0, size: 0, desc: 0, driver: 0, device: 0 },
            blk: QueueLayout { index: 0, size: 0, desc: 0, driver: 0, device: 0 },
            console_backend,
            blk_backend,
            regs: [vcpu0, vcpu1],
        };
        let (_, console_queues) = node.handshake(CONSOLE_BASE, &[8, 8]);
        let (_, blk_queues) = node.handshake(BLK_BASE, &[8]);
        node.console = console_queues[1];
        node.blk = blk_queues[0];
        node
    }

    pub fn vcpu_regs(&self) -> [VcpuRegs; 2] {
        self.regs
    }

    /// Write guest RAM through both views and record the page in the VMM's
    /// dirty set (the `#V` device records its own when `dirtylog` is armed).
    pub fn write_guest(&mut self, gpa: u64, data: &[u8]) {
        self.devvm.mem_write(self.vm_id, gpa, data).expect("#V mem write");
        self.vmm.mem_write(VMM_ID, gpa, data).expect("VMM mem write");
    }

    pub fn read_guest(&mut self, gpa: u64, len: usize) -> Vec<u8> {
        let mut out = vec![0u8; len];
        self.devvm.backend_mut().mem_read(self.vm_id, gpa, &mut out).expect("#V mem read");
        out
    }

    /// Arm the `#V` dirty log.
    pub fn arm_dirtylog(&mut self, on: bool) {
        let line = if on { "dirtylog on\n" } else { "dirtylog off\n" };
        let mut ctl = self.open_ctl();
        write_ctl(&mut self.devvm, &mut ctl, line);
    }

    /// Read one pre-copy `R9DIRTY1` (`VmGuestPhys`) round.
    pub fn devvm_dirty_round(&mut self) -> DecodedDirty {
        let mut dirty = self.open_node(b"dirty", OREAD);
        let bytes = self.read_all(&mut dirty);
        let decoded = decode_dirty(&bytes).expect("decode R9DIRTY1");
        assert_eq!(decoded.header.domain, DirtyDomain::VmGuestPhys);
        assert_eq!(decoded.header.arch, MigArch::X86_64);
        decoded
    }

    /// Quiesce the `#V` vCPUs.
    pub fn quiesce(&mut self) {
        let mut ctl = self.open_ctl();
        write_ctl(&mut self.devvm, &mut ctl, "quiesce\n");
        assert_eq!(self.devvm.backend().is_quiesced(self.vm_id), Some(true));
    }

    pub fn resume(&mut self) {
        let mut ctl = self.open_ctl();
        write_ctl(&mut self.devvm, &mut ctl, "resume\n");
        assert_eq!(self.devvm.backend().is_quiesced(self.vm_id), Some(false));
    }

    /// Read the frozen `R9VMSNP1` architectural snapshot.
    pub fn devvm_snapshot(&mut self) -> Vec<u8> {
        let mut snap = self.open_node(b"snap", ORDWR);
        self.read_all(&mut snap)
    }

    /// Install a snapshot on this node and assert the `#V` device accepts it.
    pub fn install_snapshot(&mut self, bytes: &[u8]) {
        let mut snap = self.open_node(b"snap", ORDWR);
        let written = self.devvm.write(&mut snap, bytes, 0).expect("install R9VMSNP1");
        assert_eq!(written, bytes.len() as u64);
    }

    pub fn queue_snapshot(&self) -> Vec<MmioQueueState> {
        self.bus.queue_snapshot()
    }

    /// Copy one 4 KiB page from `src` into this node's guest RAM.
    pub fn copy_page_from(&mut self, src: &mut MicroVmNode, vpage: u64) {
        let gpa = vpage * PAGE_SIZE;
        if gpa >= ACTIVE_RAM {
            return;
        }
        let mut page = [0u8; PAGE_SIZE as usize];
        src.devvm.backend_mut().mem_read(src.vm_id, gpa, &mut page).expect("#V page read");
        self.write_guest(gpa, &page);
    }

    /// Copy the active guest RAM window from `src`.
    pub fn copy_ram_from(&mut self, src: &mut MicroVmNode) {
        for vpage in 0..ACTIVE_RAM / PAGE_SIZE {
            self.copy_page_from(src, vpage);
        }
    }

    /// Every active page, read through the `#V` device.
    pub fn devvm_ram(&mut self) -> Vec<u8> {
        let mut out = vec![0u8; ACTIVE_RAM as usize];
        for vpage in 0..ACTIVE_RAM / PAGE_SIZE {
            let gpa = vpage * PAGE_SIZE;
            let at = gpa as usize;
            let page = &mut out[at..at + PAGE_SIZE as usize];
            self.devvm.backend_mut().mem_read(self.vm_id, gpa, page).expect("#V RAM read");
        }
        out
    }

    pub fn vmm_ram(&self) -> Vec<u8> {
        self.vmm.memory().as_slice().to_vec()
    }

    /// The console TX chain the guest would queue.
    pub fn console_tx(&mut self, text: &[u8]) {
        let buffer = self.buffer(text.len());
        self.write_guest_preserving(buffer, text);
        let layout = self.console;
        self.set_desc(&layout, 0, buffer, text.len() as u32, 0, 0);
        self.push_avail(&layout, 0);
        self.notify(CONSOLE_BASE, 1);
    }

    /// A block OUT request (guest → host).
    pub fn blk_write(&mut self, sector: u64, data: &[u8]) {
        let mut header = vec![0u8; 16];
        header[0..4].copy_from_slice(&1u32.to_le_bytes());
        header[8..16].copy_from_slice(&sector.to_le_bytes());
        let header_at = self.buffer(16);
        self.write_guest_preserving(header_at, &header);
        let data_at = self.buffer(data.len());
        self.write_guest_preserving(data_at, data);
        let status_at = self.buffer(1);
        self.write_guest_preserving(status_at, &[0u8; 1]);
        let layout = self.blk;
        self.set_desc(&layout, 0, header_at, 16, VIRTQ_DESC_F_NEXT, 1);
        self.set_desc(
            &layout,
            1,
            data_at,
            data.len() as u32,
            VIRTQ_DESC_F_NEXT,
            2,
        );
        self.set_desc(&layout, 2, status_at, 1, VIRTQ_DESC_F_WRITE, 0);
        self.push_avail(&layout, 0);
        self.notify(BLK_BASE, 0);
        assert_eq!(self.read_guest(status_at, 1)[0], 0, "block OUT status");
    }

    /// A block IN request (host → guest).
    pub fn blk_read(&mut self, sector: u64, len: usize) -> Vec<u8> {
        let mut header = vec![0u8; 16];
        header[0..4].copy_from_slice(&0u32.to_le_bytes());
        header[8..16].copy_from_slice(&sector.to_le_bytes());
        let header_at = self.buffer(16);
        self.write_guest_preserving(header_at, &header);
        let data_at = self.buffer(len);
        let status_at = self.buffer(1);
        let layout = self.blk;
        self.set_desc(&layout, 0, header_at, 16, VIRTQ_DESC_F_NEXT, 1);
        self.set_desc(
            &layout,
            1,
            data_at,
            len as u32,
            VIRTQ_DESC_F_NEXT | VIRTQ_DESC_F_WRITE,
            2,
        );
        self.set_desc(&layout, 2, status_at, 1, VIRTQ_DESC_F_WRITE, 0);
        self.push_avail(&layout, 0);
        self.notify(BLK_BASE, 0);
        assert_eq!(self.read_guest(status_at, 1)[0], 0, "block IN status");
        self.read_guest(data_at, len)
    }

    fn open_ctl(&mut self) -> Chan {
        self.open_node(b"ctl", ORDWR)
    }

    fn open_node(&mut self, name: &[u8], mode: u32) -> Chan {
        let root = self.devvm.attach();
        let dir = self.devvm.walk(&root, self.vm_id.to_string().as_bytes()).expect("walk vm");
        let node = self.devvm.walk(&dir, name).expect("walk node");
        if name == b"dirty" {
            assert_eq!(qid_node(node.qid.path), NODE_DIRTY);
        }
        if name == b"snap" {
            assert_eq!(qid_node(node.qid.path), NODE_SNAP);
        }
        self.devvm.open(&node, mode).expect("open node")
    }

    fn read_all(&mut self, chan: &mut Chan) -> Vec<u8> {
        chan.offset = 0;
        let mut out = Vec::new();
        let mut chunk = [0u8; 4096];
        loop {
            let offset = chan.offset;
            let n = self.devvm.read(chan, &mut chunk, offset).expect("read") as usize;
            if n == 0 {
                return out;
            }
            out.extend_from_slice(&chunk[..n]);
            if n < chunk.len() {
                return out;
            }
        }
    }

    fn alloc(&mut self, len: u64, align: u64) -> u64 {
        let at = (self.bump + align - 1) & !(align - 1);
        self.bump = at + len + 0x1000;
        at
    }

    fn buffer(&mut self, len: usize) -> u64 {
        self.alloc(len as u64, 8)
    }

    /// Write a descriptor buffer to the VMM view only: queue memory is not
    /// guest architectural state and must not perturb the RAM comparison.
    fn write_guest_preserving(&mut self, gpa: u64, data: &[u8]) {
        self.vmm.memory_mut().write_bytes(gpa, data).expect("VMM descriptor write");
        self.devvm.backend_mut().mem_write(self.vm_id, gpa, data).expect("#V descriptor write");
    }

    fn service(&mut self) -> Option<u64> {
        let before = self.vmm.memory().as_slice().to_vec();
        let exit = self.vmm.pop_exit().unwrap_or_else(|| panic!("no exit queued"));
        let value = match exit {
            VmExit::MmioWrite { gpa, size, value } => {
                self.bus
                    .write(gpa, size, value, self.vmm.memory_mut())
                    .unwrap_or_else(|e| panic!("MMIO write {gpa:#x}: {e}"));
                None
            }
            VmExit::MmioRead { gpa, size } => Some(
                self.bus
                    .read(gpa, size, self.vmm.memory_mut())
                    .unwrap_or_else(|e| panic!("MMIO read {gpa:#x}: {e}")),
            ),
            other => panic!("unexpected exit {other:?}"),
        };
        let after = self.vmm.memory().as_slice().to_vec();
        for (index, (old, new)) in before.chunks(4096).zip(after.chunks(4096)).enumerate() {
            if old != new {
                let gpa = index as u64 * PAGE_SIZE;
                self.devvm
                    .backend_mut()
                    .mem_write(self.vm_id, gpa, new)
                    .expect("#V device write mirror");
            }
        }
        for irq in self.bus.take_irqs() {
            self.vmm.note_irq(irq);
        }
        value
    }

    fn write_reg(&mut self, gpa: u64, value: u32) {
        self.vmm.push_exit(VmExit::MmioWrite { gpa, size: 4, value: u64::from(value) });
        self.service();
    }

    fn read_reg(&mut self, gpa: u64) -> u32 {
        self.vmm.push_exit(VmExit::MmioRead { gpa, size: 4 });
        self.service().expect("MMIO read produced no value") as u32
    }

    fn setup_queue(&mut self, index: u16, size: u16) -> QueueLayout {
        let desc = self.alloc(u64::from(size) * 16, 16);
        let driver = self.alloc(6 + u64::from(size) * 2, 4);
        let device = self.alloc(6 + u64::from(size) * 8, 4);
        self.vmm.memory_mut().write_u16(driver, 0).unwrap();
        self.vmm.memory_mut().write_u16(driver + 2, 0).unwrap();
        self.vmm.memory_mut().write_u16(device, 0).unwrap();
        self.vmm.memory_mut().write_u16(device + 2, 0).unwrap();
        QueueLayout { index, size, desc, driver, device }
    }

    fn configure_queue(&mut self, base: u64, layout: &QueueLayout) {
        self.write_reg(base + QUEUE_SEL, u32::from(layout.index));
        assert!(self.read_reg(base + QUEUE_NUM_MAX) >= u32::from(layout.size));
        self.write_reg(base + QUEUE_NUM, u32::from(layout.size));
        self.write_reg(base + QUEUE_DESC_LOW, layout.desc as u32);
        self.write_reg(base + QUEUE_DESC_HIGH, (layout.desc >> 32) as u32);
        self.write_reg(base + QUEUE_DRIVER_LOW, layout.driver as u32);
        self.write_reg(base + QUEUE_DRIVER_HIGH, (layout.driver >> 32) as u32);
        self.write_reg(base + QUEUE_DEVICE_LOW, layout.device as u32);
        self.write_reg(base + QUEUE_DEVICE_HIGH, (layout.device >> 32) as u32);
        self.write_reg(base + QUEUE_READY, 1);
        assert_eq!(self.read_reg(base + QUEUE_READY), 1);
    }

    fn handshake(&mut self, base: u64, sizes: &[u16]) -> (u64, Vec<QueueLayout>) {
        self.write_reg(base + STATUS, 0);
        assert_eq!(self.read_reg(base + STATUS), 0);
        self.write_reg(base + STATUS, u32::from(STATUS_ACKNOWLEDGE));
        self.write_reg(
            base + STATUS,
            u32::from(STATUS_ACKNOWLEDGE | STATUS_DRIVER),
        );
        self.write_reg(base + DEVICE_FEATURES_SEL, 0);
        let low = u64::from(self.read_reg(base + DEVICE_FEATURES));
        self.write_reg(base + DEVICE_FEATURES_SEL, 1);
        let high = u64::from(self.read_reg(base + DEVICE_FEATURES));
        let features = low | (high << 32);
        assert_ne!(features & (1u64 << 32), 0, "VIRTIO_F_VERSION_1 offered");
        self.write_reg(base + DRIVER_FEATURES_SEL, 0);
        self.write_reg(base + DRIVER_FEATURES, low as u32);
        self.write_reg(base + DRIVER_FEATURES_SEL, 1);
        self.write_reg(base + DRIVER_FEATURES, high as u32);
        let status = STATUS_ACKNOWLEDGE | STATUS_DRIVER | STATUS_FEATURES_OK;
        self.write_reg(base + STATUS, u32::from(status));
        let got = self.read_reg(base + STATUS) as u8;
        assert_eq!(got & STATUS_FEATURES_OK, STATUS_FEATURES_OK);
        assert_eq!(got & STATUS_FAILED, 0);

        let mut layouts = Vec::new();
        for (index, &size) in sizes.iter().enumerate() {
            let layout = self.setup_queue(index as u16, size);
            self.configure_queue(base, &layout);
            layouts.push(layout);
        }
        let status = status | STATUS_DRIVER_OK;
        self.write_reg(base + STATUS, u32::from(status));
        assert_eq!(self.read_reg(base + STATUS), u32::from(status));
        (features, layouts)
    }

    fn set_desc(
        &mut self,
        layout: &QueueLayout,
        slot: u16,
        addr: u64,
        len: u32,
        flags: u16,
        next: u16,
    ) {
        let at = layout.desc + u64::from(slot) * 16;
        self.write_guest_preserving(at, &addr.to_le_bytes());
        self.write_guest_preserving(at + 8, &len.to_le_bytes());
        self.write_guest_preserving(at + 12, &flags.to_le_bytes());
        self.write_guest_preserving(at + 14, &next.to_le_bytes());
    }

    fn push_avail(&mut self, layout: &QueueLayout, head: u16) {
        let idx = self.vmm.memory().read_u16(layout.driver + 2).unwrap();
        let slot = idx % layout.size;
        self.write_guest_preserving(layout.driver + 4 + u64::from(slot) * 2, &head.to_le_bytes());
        self.write_guest_preserving(layout.driver + 2, &idx.wrapping_add(1).to_le_bytes());
    }

    fn notify(&mut self, base: u64, queue: u16) {
        self.write_reg(base + QUEUE_NOTIFY, u32::from(queue));
    }

    #[allow(dead_code)]
    fn used(&self, layout: &QueueLayout) -> (u16, u32, u32) {
        let idx = self.vmm.memory().read_u16(layout.device + 2).unwrap();
        let slot = idx.wrapping_sub(1) % layout.size;
        let at = layout.device + 4 + u64::from(slot) * 8;
        let id = self.vmm.memory().read_u32(at).unwrap();
        let len = self.vmm.memory().read_u32(at + 4).unwrap();
        (idx, id, len)
    }

    #[allow(dead_code)]
    fn ack_interrupt(&mut self, base: u64, bits: u32) {
        self.write_reg(base + INTERRUPT_ACK, bits);
    }

    #[allow(dead_code)]
    fn interrupt_status(&mut self, base: u64) -> u32 {
        self.read_reg(base + INTERRUPT_STATUS)
    }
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

fn write_ctl(dev: &mut VmDevice<MockHypervisor>, ctl: &mut Chan, line: &str) {
    dev.write(ctl, line.as_bytes(), 0).expect("ctl write");
}

/// What one `#V` + `R9slMigrator` run moved and preserved.
pub struct MicroVmReport {
    pub devvm_precopy_rounds: usize,
    pub devvm_pages_copied: u64,
    pub devvm_final_dirty_pages: u64,
    pub devvm_snapshot: VmStateHeader,
    pub snapshot_bytes: Vec<u8>,
    pub r9sl: MigrationReport,
    pub source_queues: Vec<MmioQueueState>,
}

/// Migrate `src` into `dst`: a base pass, `#V` dirty pre-copy rounds with a
/// live guest writing between them, the `#V` quiesce + `R9VMSNP1` cutover,
/// and the `R9slMigrator` queue/register restore.
pub fn migrate_microvm(src: &mut MicroVmNode, dst: &mut MicroVmNode) -> MicroVmReport {
    // Base pass over the active window, through `#V`.
    dst.copy_ram_from(src);
    src.arm_dirtylog(true);
    let mut pages_copied = ACTIVE_RAM / PAGE_SIZE;

    // Round 1: the guest touches console and block queues and RAM.
    src.console_tx(b"pre-copy console round 1\n");
    src.blk_write(1, &[0x5A; SECTOR]);
    for page in 0..8u64 {
        src.write_guest(0x0002_0000 + page * PAGE_SIZE, &[0xA5; PAGE_SIZE as usize]);
    }
    let round = src.devvm_dirty_round();
    let mut seen: BTreeSet<u64> = BTreeSet::new();
    for vpage in &round.dirty_vpages {
        dst.copy_page_from(src, *vpage);
        seen.insert(*vpage);
        pages_copied += 1;
    }
    assert!(!seen.is_empty(), "round 1 harvested dirty guest pages");

    // Round 2: more guest RAM writes while the target holds round 1.
    for page in 0..4u64 {
        src.write_guest(0x0003_0000 + page * PAGE_SIZE, &[0x3C; PAGE_SIZE as usize]);
    }
    src.console_tx(b"pre-copy console round 2\n");
    let round = src.devvm_dirty_round();
    let mut second = 0u64;
    for vpage in &round.dirty_vpages {
        dst.copy_page_from(src, *vpage);
        second += 1;
        pages_copied += 1;
    }
    assert!(second > 0, "round 2 harvested dirty guest pages");

    // Cutover: quiesce the source, copy the final delta, snapshot, then
    // restore the destination vCPUs.
    src.quiesce();
    let final_round = src.devvm_dirty_round();
    assert_ne!(final_round.header.flags & port::migration_wire::DIRTY_FLAG_FROZEN_FINAL, 0);
    for vpage in &final_round.dirty_vpages {
        dst.copy_page_from(src, *vpage);
        pages_copied += 1;
    }
    let snapshot_bytes = src.devvm_snapshot();
    let devvm_snapshot =
        VmStateHeader::decode(&snapshot_bytes[..VmStateHeader::LEN]).expect("R9VMSNP1 header");
    assert_eq!(devvm_snapshot.irqchip_kind, IRQCHIP_X86_LAPIC_IOAPIC);
    dst.quiesce();
    dst.install_snapshot(&snapshot_bytes);
    dst.resume();

    // The r9SL VMM leg: RAM re-copy, `R9VMSNP1` restore, queue indices.
    let source_queues = src.queue_snapshot();
    let mut migrator = R9slMigrator::new(4, 0);
    let report = migrator
        .migrate(
            &mut src.vmm,
            VMM_ID,
            &src.bus,
            &mut dst.vmm,
            VMM_ID,
            &mut dst.bus,
        )
        .expect("r9sl migration succeeds");

    MicroVmReport {
        devvm_precopy_rounds: 2,
        devvm_pages_copied: pages_copied,
        devvm_final_dirty_pages: final_round.header.dirty_page_count,
        devvm_snapshot,
        snapshot_bytes,
        r9sl: report,
        source_queues,
    }
}

/// The vCPU register records one `R9VMSNP1` image carries.
pub fn snapshot_regs(bytes: &[u8]) -> Vec<PortVcpuRegs> {
    let header = VmStateHeader::decode(&bytes[..VmStateHeader::LEN]).expect("R9VMSNP1 header");
    let mut regs = Vec::with_capacity(header.vcpu_count as usize);
    let mut at = VmStateHeader::LEN;
    for _ in 0..header.vcpu_count {
        let tag = u32::from_le_bytes(
            bytes[at..at + 4].try_into().expect("four tag bytes"),
        );
        let len = match tag {
            1 => X86_RECORD_LEN,
            2 => ARM64_RECORD_LEN,
            other => panic!("unknown register record tag {other}"),
        };
        let record = PortVcpuRegs::decode(&bytes[at..at + len]).expect("vcpu record");
        at = (at + len + 7) & !7;
        regs.push(record);
    }
    assert_eq!(at, bytes.len(), "R9VMSNP1 length is exact");
    regs
}

/// The `guest_ram_pages` the `#V` memmap slot exports.
pub const VMSLOT_PAGES: u64 = MEM_SLOT_DEFAULT_SIZE / PAGE_SIZE;

/// A VirtIO device added at a known base must be reported by the bus.
pub fn bus_has_device(bus: &MmioBus, base: u64) -> bool {
    bus.queue_snapshot().iter().any(|state| state.base == base)
}
