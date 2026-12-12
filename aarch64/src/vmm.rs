//! vmm — the aarch64 hardware-virtualization probe and the safe
//! `VmHypervisor` scaffolding for `#V` (`/dev/vm`).
//!
//! The capability word comes from `CurrentEL` (the level this kernel
//! runs at), `ID_AA64PFR0_EL1.EL2` (whether EL2 exists at all) and
//! `ID_AA64MMFR1_EL1.VH` (whether the Virtualization Host Extensions are
//! implemented).  The three `mrs` reads are the only `unsafe` in this
//! module and each carries its `// SAFETY:` contract.  Guest RAM is one
//! demand-zero `sharedseg` per VM, so the five-argument
//! `segattach(SG_SHARED, "vm", va, len, mem_fd)` maps real pages.
//!
//! The execution methods are scaffolding: they own the state machine's
//! contract (slots, registers, dirty pages, quiesce) while stage-2 table
//! construction and EL2 entry remain the next phase's work.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;
use core::arch::asm;

use port::Result;
use port::attach::SharedId;
use port::devvm::{
    Arm64Regs, MAX_VCPUS, MemSlot, PAGE_SIZE, VcpuRegs, VmExit, VmHypervisor,
};

/// The CPU's hardware-virtualization capability word.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct VmCaps {
    /// The exception level the kernel is running at (1 in the normal
    /// EL1 kernel build, 2 for a bare-metal EL2 image).
    pub current_el: u8,
    /// `ID_AA64PFR0_EL1.EL2 != 0`: EL2 is implemented.
    pub el2_present: bool,
    /// `ID_AA64MMFR1_EL1.VH != 0`: the Virtualization Host Extensions exist.
    pub vhe: bool,
}

impl VmCaps {
    /// Is hardware-assisted virtualization available to this image?
    pub const fn supported(self) -> bool {
        self.el2_present || self.current_el >= 2
    }
}

/// Read `CurrentEL` and return the encoded exception level (0..3).
fn current_el() -> u8 {
    let value: u64;
    // SAFETY: CurrentEL is a read-only EL1-accessible system register;
    // the mrs writes exactly one register and touches no memory.
    unsafe {
        asm!("mrs {}, CurrentEL", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    ((value >> 2) & 0x3) as u8
}

/// Read `ID_AA64PFR0_EL1`.
fn id_aa64pfr0_el1() -> u64 {
    let value: u64;
    // SAFETY: ID_AA64PFR0_EL1 is a read-only EL1-accessible feature
    // register; the mrs writes exactly one register and touches no memory.
    unsafe {
        asm!("mrs {}, ID_AA64PFR0_EL1", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Read `ID_AA64MMFR1_EL1`.
fn id_aa64mmfr1_el1() -> u64 {
    let value: u64;
    // SAFETY: ID_AA64MMFR1_EL1 is a read-only EL1-accessible feature
    // register; the mrs writes exactly one register and touches no memory.
    unsafe {
        asm!("mrs {}, ID_AA64MMFR1_EL1", out(reg) value, options(nomem, nostack, preserves_flags));
    }
    value
}

/// Probe `CurrentEL`, `ID_AA64PFR0_EL1` and `ID_AA64MMFR1_EL1`.
pub fn detect() -> VmCaps {
    let pfr0 = id_aa64pfr0_el1();
    let mmfr1 = id_aa64mmfr1_el1();
    VmCaps {
        current_el: current_el(),
        el2_present: (pfr0 >> 8) & 0xF != 0,
        vhe: (mmfr1 >> 8) & 0xF != 0,
    }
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

/// The safe aarch64 backend `port::devvm` registers as the live `#V`.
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
        Ok(self.vm(vm_id)?.regs.get(&0).copied().unwrap_or(VcpuRegs::Arm64(Arm64Regs::default())))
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
            .unwrap_or(VcpuRegs::Arm64(Arm64Regs::default())))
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
        port::attach::ring_read_bytes(vm.segment, gpa, out)
            .map_err(|_| "vmm: guest memory is gone")
    }

    fn write_mem(&mut self, vm_id: u32, gpa: u64, data: &[u8]) -> Result<()> {
        let vm = self.vm_mut(vm_id)?;
        port::attach::ring_write_bytes(vm.segment, gpa, data)
            .map_err(|_| "vmm: guest memory is gone")?;
        vm.mark_dirty(gpa, data.len());
        Ok(())
    }

    fn mem_segment(&mut self, vm_id: u32) -> Option<SharedId> {
        self.vms.get(&vm_id).map(|vm| vm.segment)
    }
}

/// Probe the CPU and publish the backend as the live `#V`.  Boot context,
/// once; the print is the capability audit line.
pub fn probe_and_publish() {
    let caps = detect();
    let backend = ArchVmHypervisor::new(caps);
    port::println!(
        "vm: hypervisor probe el{} el2={} vhe={}",
        caps.current_el,
        u8::from(caps.el2_present),
        u8::from(caps.vhe)
    );
    port::println!("vm: hardware virtualization {}", if backend.caps().supported() { "present" } else { "absent" });
    match port::devvm::publish_live(alloc::boxed::Box::new(backend)) {
        Ok(()) => port::println!("vm: live backend published (#V)"),
        Err(msg) => port::println!("vm: publish failed: {msg}"),
    }
}
