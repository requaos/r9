//! vmm — the x86_64 hardware-virtualization probe and the safe
//! `VmHypervisor` scaffolding for `#V` (`/dev/vm`).
//!
//! CPUID supplies the virtualization capabilities: VMX (Intel) is
//! CPUID.1:ECX[5], SVM (AMD) is CPUID.80000001:ECX[2].  The audited
//! [`crate::cpu::cpuid`] wrapper owns the instruction's `unsafe`; this
//! module adds none.  Guest RAM is one demand-zero `sharedseg` per VM, so
//! the five-argument `segattach(SG_SHARED, "vm", va, len, mem_fd)` has a
//! real file-backed segment behind `<id>/mem`.
//!
//! The execution methods are scaffolding: they own the state machine's
//! contract (slots, registers, dirty pages, quiesce) while VMCS/VMCB
//! programming and `VMLAUNCH`/`VMRUN` remain the next phase's work.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use port::Result;
use port::attach::SharedId;
use port::devvm::{
    MAX_VCPUS, MemSlot, PAGE_SIZE, VcpuRegs, VmExit, VmHypervisor, X86Regs,
};

/// The CPU's hardware-virtualization capability word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VmCaps {
    /// Intel VMX (CPUID.1:ECX[5]).
    pub vmx: bool,
    /// AMD SVM (CPUID.80000001:ECX[2]).
    pub svm: bool,
}

impl VmCaps {
    /// Is either vendor's virtualization extension present?
    pub const fn supported(self) -> bool {
        self.vmx || self.svm
    }
}

/// Probe CPUID for VMX and SVM.  `cpu::cpuid` is the audited wrapper over
/// the instruction (its own `// SAFETY:` comment covers the asm).
pub fn detect() -> VmCaps {
    let (_, _, ecx1, _) = crate::cpu::cpuid(1, 0);
    let (max_extended, ..) = crate::cpu::cpuid(0x8000_0000, 0);
    let ecx_extended = if max_extended >= 0x8000_0001 {
        crate::cpu::cpuid(0x8000_0001, 0).2
    } else {
        0
    };
    VmCaps { vmx: ecx1 & (1 << 5) != 0, svm: ecx_extended & (1 << 2) != 0 }
}

struct ArchVm {
    slots: BTreeMap<u32, MemSlot>,
    regs: BTreeMap<u32, VcpuRegs>,
    dirty: BTreeSet<u64>,
    dirty_log: bool,
    quiesced: bool,
    segment: SharedId,
    irqs: u32,
}

impl ArchVm {
    fn new(segment: SharedId) -> Self {
        Self {
            slots: BTreeMap::new(),
            regs: BTreeMap::new(),
            dirty: BTreeSet::new(),
            dirty_log: false,
            quiesced: false,
            segment,
            irqs: 0,
        }
    }

    fn mark_dirty(&mut self, gpa: u64, len: usize) {
        if !self.dirty_log || len == 0 {
            return;
        }
        let Some(last) = (len as u64 - 1).checked_add(gpa) else {
            return;
        };
        let mut page = gpa / PAGE_SIZE * PAGE_SIZE;
        loop {
            self.dirty.insert(page);
            if page >= last / PAGE_SIZE * PAGE_SIZE {
                break;
            }
            page += PAGE_SIZE;
        }
    }
}

/// The safe x86_64 backend `port::devvm` registers as the live `#V`.
pub struct ArchVmHypervisor {
    caps: VmCaps,
    vms: BTreeMap<u32, ArchVm>,
}

impl ArchVmHypervisor {
    pub fn new(caps: VmCaps) -> Self {
        Self { caps, vms: BTreeMap::new() }
    }

    pub fn caps(&self) -> VmCaps {
        self.caps
    }

    fn vm(&self, vm_id: u32) -> Result<&ArchVm> {
        self.vms.get(&vm_id).ok_or("vmm: no such VM")
    }

    fn vm_mut(&mut self, vm_id: u32) -> Result<&mut ArchVm> {
        self.vms.get_mut(&vm_id).ok_or("vmm: no such VM")
    }
}

impl VmHypervisor for ArchVmHypervisor {
    fn create_vm(&mut self, vm_id: u32) -> Result<()> {
        if self.vms.contains_key(&vm_id) {
            return Err("vmm: VM already exists");
        }
        let segment = crate::sharedseg::vm_attach()
            .map_err(|_| "vmm: cannot allocate the guest memory segment")?;
        self.vms.insert(vm_id, ArchVm::new(segment));
        Ok(())
    }

    fn destroy_vm(&mut self, vm_id: u32) -> Result<()> {
        let vm = self.vms.remove(&vm_id).ok_or("vmm: no such VM")?;
        crate::sharedseg::release(vm.segment);
        Ok(())
    }

    fn map_mem_slot(&mut self, vm_id: u32, slot: &MemSlot) -> Result<()> {
        let vm = self.vm_mut(vm_id)?;
        if vm.slots.contains_key(&slot.slot) {
            return Err("vmm: memory slot already mapped");
        }
        if vm.slots.values().any(|other| other.overlaps(slot)) {
            return Err("vmm: overlapping guest memory slot");
        }
        vm.slots.insert(slot.slot, *slot);
        Ok(())
    }

    fn read_regs(&mut self, vm_id: u32) -> Result<VcpuRegs> {
        Ok(self.vm(vm_id)?.regs.get(&0).copied().unwrap_or(VcpuRegs::X86(X86Regs::default())))
    }

    fn write_regs(&mut self, vm_id: u32, regs: &VcpuRegs) -> Result<()> {
        self.vm_mut(vm_id)?.regs.insert(0, *regs);
        Ok(())
    }

    fn read_vcpu_regs(&mut self, vm_id: u32, vcpu: u32) -> Result<VcpuRegs> {
        if vcpu >= MAX_VCPUS {
            return Err("vmm: vCPU id out of range");
        }
        Ok(self
            .vm(vm_id)?
            .regs
            .get(&vcpu)
            .copied()
            .unwrap_or(VcpuRegs::X86(X86Regs::default())))
    }

    fn write_vcpu_regs(&mut self, vm_id: u32, vcpu: u32, regs: &VcpuRegs) -> Result<()> {
        if vcpu >= MAX_VCPUS {
            return Err("vmm: vCPU id out of range");
        }
        self.vm_mut(vm_id)?.regs.insert(vcpu, *regs);
        Ok(())
    }

    fn run_vcpu_until_exit(&mut self, vm_id: u32, vcpu: u32) -> Result<VmExit> {
        let vm = self.vm(vm_id)?;
        if vm.quiesced {
            return Err("vmm: vCPUs are quiesced");
        }
        if vcpu >= MAX_VCPUS {
            return Err("vmm: vCPU id out of range");
        }
        // Scaffolding: the guest halts on its first entry until VMCS/VMCB
        // programming lands.  The device's wait record is still exact.
        Ok(VmExit::Hlt)
    }

    fn inject_irq(&mut self, vm_id: u32, _gsi: u32, _level: bool) -> Result<()> {
        let vm = self.vm_mut(vm_id)?;
        vm.irqs = vm.irqs.saturating_add(1);
        Ok(())
    }

    fn enable_dirty_log(&mut self, vm_id: u32, on: bool) -> Result<()> {
        let vm = self.vm_mut(vm_id)?;
        vm.dirty_log = on;
        vm.dirty.clear();
        Ok(())
    }

    fn harvest_dirty_gpas(&mut self, vm_id: u32, clear: bool) -> Result<Vec<u64>> {
        let vm = self.vm_mut(vm_id)?;
        let pages: Vec<u64> = vm.dirty.iter().copied().collect();
        if clear {
            vm.dirty.clear();
        }
        Ok(pages)
    }

    fn quiesce_vcpus(&mut self, vm_id: u32) -> Result<()> {
        let vm = self.vm_mut(vm_id)?;
        if vm.quiesced {
            return Err("vmm: vCPUs are already quiesced");
        }
        vm.quiesced = true;
        Ok(())
    }

    fn resume_vcpus(&mut self, vm_id: u32) -> Result<()> {
        let vm = self.vm_mut(vm_id)?;
        if !vm.quiesced {
            return Err("vmm: vCPUs are not quiesced");
        }
        vm.quiesced = false;
        Ok(())
    }

    fn read_mem(&mut self, vm_id: u32, gpa: u64, out: &mut [u8]) -> Result<()> {
        let vm = self.vm(vm_id)?;
        read_segment(vm.segment, gpa, out)
    }

    fn write_mem(&mut self, vm_id: u32, gpa: u64, data: &[u8]) -> Result<()> {
        let vm = self.vm_mut(vm_id)?;
        write_segment(vm.segment, gpa, data)?;
        vm.mark_dirty(gpa, data.len());
        Ok(())
    }

    fn mem_segment(&mut self, vm_id: u32) -> Option<SharedId> {
        self.vms.get(&vm_id).map(|vm| vm.segment)
    }
}

fn read_segment(id: SharedId, gpa: u64, out: &mut [u8]) -> Result<()> {
    port::attach::ring_read_bytes(id, gpa, out).map_err(|_| "vmm: guest memory is gone")
}

fn write_segment(id: SharedId, gpa: u64, data: &[u8]) -> Result<()> {
    port::attach::ring_write_bytes(id, gpa, data).map_err(|_| "vmm: guest memory is gone")
}

/// Probe the CPU and publish the backend as the live `#V`.  Boot context,
/// once; the print is the capability audit line.
pub fn probe_and_publish() {
    let caps = detect();
    let backend = ArchVmHypervisor::new(caps);
    port::println!("vm: hypervisor probe vmx={} svm={}", u8::from(caps.vmx), u8::from(caps.svm));
    port::println!("vm: hardware virtualization {}", if backend.caps().supported() { "present" } else { "absent" });
    match port::devvm::publish_live(alloc::boxed::Box::new(backend)) {
        Ok(()) => port::println!("vm: live backend published (#V)"),
        Err(msg) => port::println!("vm: publish failed: {msg}"),
    }
}
