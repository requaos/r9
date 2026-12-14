//! Tier-2C audit tests for `port::devvm`:
//! - Streaming `read`/`write` with `offset == u64::MAX` (`sys_read` / `sys_write`
//!   convention from `namec`) works across `clone`, `ctl`, `mem`, `regs`,
//!   `dirty`, and `snap` without panicking on `u64::MAX + len`.
//! - `devvm::ref_open` ignores directory qids (`NODE_VMDIR`, `NODE_ROOT`) so
//!   `dup()` / `rfork()` on an open `/dev/vm/<id>` directory never leaks the VM.
//! - `snap_write` rolls back backend `quiesce_vcpus` when `write_vcpu_regs`
//!   fails on a fresh VM, and clears stale `pending` / `delivered` exit state.
//! - `dirty` refuses guest memory slots above the 16 TiB 32-bit `RoaringBitmap`
//!   page limit *before* clearing the backend's hardware dirty log.

use port::Result;
use port::dat::{ORDWR, OREAD};
use port::devvm::{
    self, MemSlot, MockHypervisor, PAGE_SIZE, VcpuRegs, VmDevice, VmExit, VmHypervisor, X86Regs,
};

fn x86_regs() -> VcpuRegs {
    VcpuRegs::X86(X86Regs::long_mode(0x0010_0000, 0x0009_0000, 0x0008_f000))
}

#[test]
fn streaming_u64_max_read_and_write_across_clone_ctl_mem_regs_dirty_and_snap() {
    let mut dev = VmDevice::new(MockHypervisor::new());
    let root = dev.attach();

    // 1. Streaming read on `clone` (`offset = u64::MAX`).
    let mut clone1 = dev.open(&dev.walk(&root, b"clone").unwrap(), ORDWR).unwrap();
    let mut buf = [0u8; 64];
    let n = dev.read(&mut clone1, &mut buf, u64::MAX).unwrap() as usize;
    let vm1: u32 = std::str::from_utf8(&buf[..n]).unwrap().trim().parse().unwrap();
    assert_eq!(dev.read(&mut clone1, &mut buf, u64::MAX).unwrap(), 0);

    let dir1 = dev.walk(&root, vm1.to_string().as_bytes()).unwrap();
    let mut ctl1 = dev.open(&dev.walk(&dir1, b"ctl").unwrap(), ORDWR).unwrap();
    dev.write(&mut ctl1, b"memmap 0 0x0 7\ndirtylog on\n", u64::MAX).unwrap();

    // 2. Streaming writes + streaming reads on `mem`.
    let mut mem1 = dev.open(&dev.walk(&dir1, b"mem").unwrap(), ORDWR).unwrap();
    dev.write(&mut mem1, b"hello-", u64::MAX).unwrap();
    dev.write(&mut mem1, b"guest!", u64::MAX).unwrap();

    let mut mem1_r = dev.open(&dev.walk(&dir1, b"mem").unwrap(), OREAD).unwrap();
    let mut gbuf1 = [0u8; 6];
    let mut gbuf2 = [0u8; 6];
    dev.read(&mut mem1_r, &mut gbuf1, u64::MAX).unwrap();
    dev.read(&mut mem1_r, &mut gbuf2, u64::MAX).unwrap();
    assert_eq!(&gbuf1, b"hello-");
    assert_eq!(&gbuf2, b"guest!");

    // 3. Configure vCPU 0 + regs, quiesce, and stream `ctl`, `regs`, `dirty`, `snap`.
    let mut regs1 = dev.open(&dev.walk(&dir1, b"regs").unwrap(), ORDWR).unwrap();
    let encoded_regs = x86_regs().encode();
    dev.write(&mut regs1, &encoded_regs, u64::MAX).unwrap();
    dev.write(&mut ctl1, b"vcpu create 0\nquiesce\n", u64::MAX).unwrap();

    let mut ctl1_r = dev.open(&dev.walk(&dir1, b"ctl").unwrap(), OREAD).unwrap();
    let nc = dev.read(&mut ctl1_r, &mut buf, u64::MAX).unwrap() as usize;
    assert!(nc > 0);

    let mut regs1_r = dev.open(&dev.walk(&dir1, b"regs").unwrap(), OREAD).unwrap();
    let mut rstream = Vec::new();
    let mut rchunk = [0u8; 32];
    loop {
        let nr = dev.read(&mut regs1_r, &mut rchunk, u64::MAX).unwrap() as usize;
        if nr == 0 {
            break;
        }
        rstream.extend_from_slice(&rchunk[..nr]);
    }
    assert_eq!(rstream, encoded_regs);

    let mut dirty1 = dev.open(&dev.walk(&dir1, b"dirty").unwrap(), OREAD).unwrap();
    let mut dstream = Vec::new();
    loop {
        let nd = dev.read(&mut dirty1, &mut rchunk, u64::MAX).unwrap() as usize;
        if nd == 0 {
            break;
        }
        dstream.extend_from_slice(&rchunk[..nd]);
    }
    assert!(dstream.len() >= 48, "streaming dirty read truncated: {} bytes", dstream.len());

    let mut snap1 = dev.open(&dev.walk(&dir1, b"snap").unwrap(), OREAD).unwrap();
    let mut snap_bytes = Vec::new();
    loop {
        let ns = dev.read(&mut snap1, &mut rchunk, u64::MAX).unwrap() as usize;
        if ns == 0 {
            break;
        }
        snap_bytes.extend_from_slice(&rchunk[..ns]);
    }
    assert!(!snap_bytes.is_empty());

    // 4. Streaming `sys_write` (`offset = u64::MAX`) to `snap` on VM 2 must NOT panic!
    let mut clone2 = dev.open(&dev.walk(&root, b"clone").unwrap(), ORDWR).unwrap();
    let n2 = dev.read(&mut clone2, &mut buf, u64::MAX).unwrap() as usize;
    let vm2: u32 = std::str::from_utf8(&buf[..n2]).unwrap().trim().parse().unwrap();
    let dir2 = dev.walk(&root, vm2.to_string().as_bytes()).unwrap();
    let mut snap2 = dev.open(&dev.walk(&dir2, b"snap").unwrap(), ORDWR).unwrap();
    let written = dev.write(&mut snap2, &snap_bytes, u64::MAX).unwrap() as usize;
    assert_eq!(written, snap_bytes.len());
}

#[test]
fn duping_open_vm_directory_does_not_leak_vm_on_close() {
    let _ = devvm::publish_live(Box::new(MockHypervisor::new()));
    let root = devvm::attach().unwrap();
    let clone_walk = devvm::walk(&root, b"clone").unwrap();
    let mut clone = devvm::open(&clone_walk, ORDWR).unwrap();

    let mut buf = [0u8; 32];
    let n = devvm::read(&mut clone, &mut buf, 0).unwrap() as usize;
    let vm_id: u32 = std::str::from_utf8(&buf[..n]).unwrap().trim().parse().unwrap();

    // Open `/dev/vm/<id>` directory and simulate `Chan::dup()` on an open directory chan
    // (`namec::open` sets `copen = true` and `Chan::dup()` calls `devvm::ref_open(qid.path)`).
    let dir_walk = devvm::walk(&root, vm_id.to_string().as_bytes()).unwrap();
    let dir = devvm::open(&dir_walk, OREAD).unwrap();
    devvm::ref_open(dir.qid.path);
    let dup_dir = dir.dup();

    // Also open and close one real VM node so `had_nodes` is true and last close destroys the VM.
    let ctl_walk = devvm::walk(&dir, b"ctl").unwrap();
    let ctl = devvm::open(&ctl_walk, ORDWR).unwrap();

    devvm::close(&ctl);
    devvm::close(&clone);
    devvm::close(&dir);
    devvm::close(&dup_dir);

    assert!(
        devvm::walk(&root, vm_id.to_string().as_bytes()).is_err(),
        "dup'd NODE_VMDIR incremented vm.refs without matching close decrement, leaking VM {vm_id}"
    );
}

struct FailRestoreHyp {
    inner: MockHypervisor,
    fail_write_vcpu_regs: bool,
    quiesced_now: bool,
}

impl VmHypervisor for FailRestoreHyp {
    fn create_vm(&mut self, vm_id: u32) -> Result<()> {
        self.inner.create_vm(vm_id)
    }
    fn destroy_vm(&mut self, vm_id: u32) -> Result<()> {
        self.inner.destroy_vm(vm_id)
    }
    fn map_mem_slot(&mut self, vm_id: u32, slot: &MemSlot) -> Result<()> {
        self.inner.map_mem_slot(vm_id, slot)
    }
    fn read_regs(&mut self, vm_id: u32) -> Result<VcpuRegs> {
        self.inner.read_regs(vm_id)
    }
    fn write_regs(&mut self, vm_id: u32, regs: &VcpuRegs) -> Result<()> {
        self.inner.write_regs(vm_id, regs)
    }
    fn run_vcpu_until_exit(&mut self, vm_id: u32, vcpu: u32) -> Result<VmExit> {
        self.inner.run_vcpu_until_exit(vm_id, vcpu)
    }
    fn inject_irq(&mut self, vm_id: u32, gsi: u32, level: bool) -> Result<()> {
        self.inner.inject_irq(vm_id, gsi, level)
    }
    fn enable_dirty_log(&mut self, vm_id: u32, on: bool) -> Result<()> {
        self.inner.enable_dirty_log(vm_id, on)
    }
    fn harvest_dirty_gpas(&mut self, vm_id: u32, clear: bool) -> Result<Vec<u64>> {
        self.inner.harvest_dirty_gpas(vm_id, clear)
    }
    fn quiesce_vcpus(&mut self, vm_id: u32) -> Result<()> {
        self.inner.quiesce_vcpus(vm_id)?;
        self.quiesced_now = true;
        Ok(())
    }
    fn resume_vcpus(&mut self, vm_id: u32) -> Result<()> {
        self.inner.resume_vcpus(vm_id)?;
        self.quiesced_now = false;
        Ok(())
    }
    fn read_vcpu_regs(&mut self, vm_id: u32, vcpu: u32) -> Result<VcpuRegs> {
        self.inner.read_vcpu_regs(vm_id, vcpu)
    }
    fn write_vcpu_regs(&mut self, vm_id: u32, vcpu: u32, regs: &VcpuRegs) -> Result<()> {
        if self.fail_write_vcpu_regs {
            return Err("mock: failed to load vCPU regs");
        }
        self.inner.write_vcpu_regs(vm_id, vcpu, regs)
    }
}

#[test]
fn snap_write_rolls_back_quiesce_on_error_and_clears_stale_pending_exit() {
    let mut src_dev = VmDevice::new(MockHypervisor::new());
    let root = src_dev.attach();
    let mut clone = src_dev.open(&src_dev.walk(&root, b"clone").unwrap(), ORDWR).unwrap();
    let mut buf = [0u8; 32];
    let n = src_dev.read(&mut clone, &mut buf, 0).unwrap() as usize;
    let src_vm: u32 = std::str::from_utf8(&buf[..n]).unwrap().trim().parse().unwrap();
    let src_dir = src_dev.walk(&root, src_vm.to_string().as_bytes()).unwrap();
    let mut src_ctl = src_dev.open(&src_dev.walk(&src_dir, b"ctl").unwrap(), ORDWR).unwrap();
    let mut src_regs = src_dev.open(&src_dev.walk(&src_dir, b"regs").unwrap(), ORDWR).unwrap();
    src_dev.write(&mut src_regs, &x86_regs().encode(), 0).unwrap();
    src_dev.write(&mut src_ctl, b"vcpu create 0\nquiesce\n", 0).unwrap();

    let mut src_snap = src_dev.open(&src_dev.walk(&src_dir, b"snap").unwrap(), OREAD).unwrap();
    let mut snap_blob = [0u8; 1024];
    let snap_len = src_dev.read(&mut src_snap, &mut snap_blob, 0).unwrap() as usize;
    let snap_bytes = &snap_blob[..snap_len];

    // Restore onto a fresh VM where `write_vcpu_regs` fails: backend quiesce must roll back!
    let mut dst_dev = VmDevice::new(FailRestoreHyp {
        inner: MockHypervisor::new(),
        fail_write_vcpu_regs: true,
        quiesced_now: false,
    });
    let dst_root = dst_dev.attach();
    let mut dst_clone = dst_dev.open(&dst_dev.walk(&dst_root, b"clone").unwrap(), ORDWR).unwrap();
    let n2 = dst_dev.read(&mut dst_clone, &mut buf, 0).unwrap() as usize;
    let dst_vm: u32 = std::str::from_utf8(&buf[..n2]).unwrap().trim().parse().unwrap();
    let dst_dir = dst_dev.walk(&dst_root, dst_vm.to_string().as_bytes()).unwrap();
    let mut dst_snap = dst_dev.open(&dst_dev.walk(&dst_dir, b"snap").unwrap(), ORDWR).unwrap();

    assert!(dst_dev.write(&mut dst_snap, snap_bytes, 0).is_err());
    assert!(
        !dst_dev.backend().quiesced_now,
        "failed snap_write left fresh VM backend wedged in quiesced state"
    );

    // Also verify restoring onto a paused VM clears any stale `pending` VM-exit.
    dst_dev.backend_mut().fail_write_vcpu_regs = false;
    dst_dev.backend_mut().inner.push_exit(dst_vm, VmExit::Hlt).unwrap();
    let mut dst_ctl = dst_dev.open(&dst_dev.walk(&dst_dir, b"ctl").unwrap(), ORDWR).unwrap();
    let mut dst_regs = dst_dev.open(&dst_dev.walk(&dst_dir, b"regs").unwrap(), ORDWR).unwrap();
    dst_dev.write(&mut dst_regs, &x86_regs().encode(), 0).unwrap();
    dst_dev.write(&mut dst_ctl, b"vcpu create 0\nvcpu run 0\nquiesce\n", 0).unwrap();
    // Now `dst_vm` has a pending Hlt exit from before restore; restore snapshot over it:
    dst_dev.write(&mut dst_snap, snap_bytes, 0).unwrap();
    let mut dst_wait = dst_dev.open(&dst_dev.walk(&dst_dir, b"wait").unwrap(), OREAD).unwrap();
    let mut wait_buf = [0u8; 64];
    assert!(
        dst_dev.read(&mut dst_wait, &mut wait_buf, 0).is_err(),
        "restoring a snapshot must clear stale pre-restore pending VM exits"
    );
}

#[test]
fn dirty_read_refuses_slots_above_16tib_before_clearing_backend_dirty_log() {
    let mut dev = VmDevice::new(MockHypervisor::new());
    let root = dev.attach();
    let mut clone = dev.open(&dev.walk(&root, b"clone").unwrap(), ORDWR).unwrap();
    let mut buf = [0u8; 32];
    let n = dev.read(&mut clone, &mut buf, 0).unwrap() as usize;
    let vm_id: u32 = std::str::from_utf8(&buf[..n]).unwrap().trim().parse().unwrap();

    let dir = dev.walk(&root, vm_id.to_string().as_bytes()).unwrap();
    let mut ctl = dev.open(&dev.walk(&dir, b"ctl").unwrap(), ORDWR).unwrap();

    // Slot 0 at GPA 0; Slot 1 at GPA 16 TiB (`(u32::MAX as u64 + 1) * PAGE_SIZE`),
    // whose dirty page index `1 << 32` cannot be represented in `RoaringBitmap` (`u32`).
    let high_gpa = (u64::from(u32::MAX) + 1) * PAGE_SIZE;
    let cmd = format!("memmap 0 0x0 7\nmemmap 1 {high_gpa:#x} 7\ndirtylog on\n");
    dev.write(&mut ctl, cmd.as_bytes(), 0).unwrap();

    let mut mem = dev.open(&dev.walk(&dir, b"mem").unwrap(), ORDWR).unwrap();
    dev.write(&mut mem, b"low!", 0).unwrap();
    dev.write(&mut mem, b"high", high_gpa).unwrap();

    let mut dirty = dev.open(&dev.walk(&dir, b"dirty").unwrap(), OREAD).unwrap();
    let mut dbuf = [0u8; 512];
    assert!(
        dev.read(&mut dirty, &mut dbuf, 0).is_err(),
        "dirty read must refuse slots >16 TiB rather than silently dropping high dirty GPAs"
    );

    // Crucially, the backend's hardware dirty log must NOT have been cleared on failure!
    let remaining = dev.backend_mut().harvest_dirty_gpas(vm_id, false).unwrap();
    assert!(
        remaining.contains(&0) && remaining.contains(&high_gpa),
        "failed dirty read destructively cleared the backend dirty log: {remaining:?}"
    );
}
