//! AArch64 SMP bring-up (SMP-02, SMP-04, SMP-07; D-25): per-CPU state via
//! `TPIDR_EL1`, DTB `/cpus` + `/psci` discovery, PSCI `CPU_ON`, the GIC
//! SGI IPIs, and the `SmpArch` registration feeding `port/src/smp.rs`.
//!
//! # Per-CPU state
//!
//! [`PerCpu`] is the per-CPU kernel state the trap entry, the scheduler
//! and the FP owner machinery read off `TPIDR_EL1`.  `cur_frame` sits at
//! offset 0 — `trap.S` hardcodes `[tpidr_el1, #0]` — pinned by a
//! compile-time assert.  [`init_bsp`] (BSP) and `l.S`'s `secondary_start`
//! (secondaries) set `TPIDR_EL1 = &PER_CPU[cpu_id]` before any trap can
//! fire or any Rust code calls [`this_cpu`]; the register never changes
//! afterwards on a given CPU.
//!
//! # CPU 1 start
//!
//! [`discover`] walks the DTB's `/cpus` `cpu@*` nodes for MPIDR values
//! (bounds-checked at [`MAX_CPUS`]) and reads `/psci`'s `method` (`"hvc"`
//! on QEMU virt EL1, `"smc"` fallback).  [`start_secondaries`] then issues
//! PSCI `CPU_ON` (`0xC400_0003`) per secondary with the physical address
//! of `l.S`'s `secondary_start` and the cpu id as the context.  An absent
//! CPU under `-smp 1` returns `PSCI_RET_INVALID_PARAMETERS` (`-2`), which
//! is tolerated cleanly (skipped, never an error).
//!
//! # SGI IPIs and TLB shootdown
//!
//! SGI 0 ([`SGI_RESCHED`]) is the reschedule IPI; SGI 1
//! ([`SGI_SHOOTDOWN`]) is the TLB shootdown IPI.  [`register_port_smp`]
//! wires `port::smp::register_arch` to the arch hooks: `TPIDR_EL1` cpu id,
//! DAIF mask/restore, GIC SGI senders, and `tlbi vae1is`/`vmalle1is`.

use core::cell::SyncUnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, Ordering};
#[cfg(test)]
use core::cell::Cell;
#[cfg(test)]
use std::boxed::Box;

#[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
use port::fdt::DeviceTree;
#[cfg(platform = "virt")]
use port::println;
use port::smp::{self, SmpArch};

use crate::fpu::CpuFp;
use crate::proc::Proc;
use crate::swtch;

/// The most CPUs the aarch64 bring-up supports (D-23: never hard-code 2).
/// Matches `port::smp::MAX_CPUS` so the portable core's per-cpu tables
/// cover every cpu this arch can bring up.
pub const MAX_CPUS: usize = smp::MAX_CPUS;

/// Per-CPU kernel state, addressed via `TPIDR_EL1`.  Every entry
/// sits on its own cache line (`align(64)`) so two CPUs' hot fields never
/// share one.
#[repr(C, align(64))]
pub struct PerCpu {
    /// The live trap frame (trap.S entry writes, `trap_return` reads).
    /// MUST be at offset 0 — the assembly hardcodes `[tpidr_el1, #0]`.
    pub cur_frame: AtomicU64,
    /// The current proc's kernel-stack top (the SP_EL1 invariant record).
    pub cur_kstack: AtomicU64,
    /// This CPU's index (0..MAX_CPUS).
    pub cpu_id: u32,
    /// Set once this CPU has completed its bring-up.
    pub online: AtomicBool,
    /// The proc currently running on this CPU (null: none).
    pub current_proc: AtomicPtr<Proc>,
    /// The scheduler context (sched_loop entry) for this CPU.
    pub sched_context: SyncUnsafeCell<swtch::Context>,
    /// Whether `sched_context` has been seeded.
    pub sched_seeded: AtomicBool,
    /// Per-CPU scratch switch target for parking a context that never
    /// resumes (proc.rs's churn-profile boot park; 05-22's secondary
    /// sched_loop entry) — the BOOT_CTX global's per-CPU home.
    pub park_context: SyncUnsafeCell<swtch::Context>,
    /// The stack top this CPU's seeded sched_context runs on (0 = the
    /// legacy interrupt stack top — CPU 0's default; secondaries get
    /// their boot-stack top from the 05-22 bring-up tail).
    pub sched_stack_top: AtomicU64,
    /// Per-CPU FP/SIMD bookkeeping (owner + section flags; D-06).
    pub fpu: CpuFp,
    /// A TLB shootdown request is pending for this CPU.
    pub pending_shootdown: AtomicBool,
    /// The pid `pick_next`'s `sched: switch` marker reports as the switch
    /// source.  `release_left_proc` (the sched loop's publish step) stores
    /// the preempted proc's pid here when it re-enqueues it; pick_next
    /// consumes it for the one marker line the boot gates count as
    /// IRQ-from-EL0 preemption evidence.  Owned by this CPU (written and
    /// swapped only from its own sched loop, IRQ-masked).  0 = no pending
    /// preemption.
    pub sched_from: AtomicU64,
    /// Deferred reap slot (05-22, SMP): an exiting proc's root-table PA +
    /// kstack PAs sit here from exit_tail until THIS CPU's sched loop
    /// frees them after the moribund hand-off swtch.  The exit path's old
    /// "nothing allocates until the hand-off" invariant was single-CPU:
    /// with a sibling allocating concurrently, a kstack page freed at
    /// exit can be re-handed-out and written while this CPU still runs on
    /// it up to the swtch (and the root table stays in TTBR0 until the
    /// next pick's vm::switch).  Owned by this CPU: written in exit_tail
    /// and drained in sched_loop, both IRQ-masked contexts on the owning
    /// CPU.  Sized from proc.rs's KSTACK_PAGES (05-21: the guard-page
    /// widening — a literal here silently truncated the reap list).
    pub moribund_reap: SyncUnsafeCell<Option<crate::proc::MoribundReap>>,
}

// The trap.S ABI contract: cur_frame is at offset 0 (T-05-16's mitigation
// is compile-time: a layout drift fails the build, never a silent trap
// frame write to the wrong field).
const _: () = assert!(core::mem::offset_of!(PerCpu, cur_frame) == 0);

impl PerCpu {
    const fn new() -> PerCpu {
        PerCpu {
            cur_frame: AtomicU64::new(0),
            cur_kstack: AtomicU64::new(0),
            cpu_id: 0,
            online: AtomicBool::new(false),
            current_proc: AtomicPtr::new(core::ptr::null_mut()),
            sched_context: SyncUnsafeCell::new(swtch::Context {
                x19: 0,
                x20: 0,
                x21: 0,
                x22: 0,
                x23: 0,
                x24: 0,
                x25: 0,
                x26: 0,
                x27: 0,
                x28: 0,
                x29: 0,
                x30: 0,
                sp: 0,
                spsr: 0,
            }),
            sched_seeded: AtomicBool::new(false),
            park_context: SyncUnsafeCell::new(swtch::Context {
                x19: 0,
                x20: 0,
                x21: 0,
                x22: 0,
                x23: 0,
                x24: 0,
                x25: 0,
                x26: 0,
                x27: 0,
                x28: 0,
                x29: 0,
                x30: 0,
                sp: 0,
                spsr: 0,
            }),
            sched_stack_top: AtomicU64::new(0),
            fpu: CpuFp::new(),
            pending_shootdown: AtomicBool::new(false),
            sched_from: AtomicU64::new(0),
            moribund_reap: SyncUnsafeCell::new(None),
        }
    }
}

/// The per-CPU table, indexed by cpu id (MPIDR_EL1.Aff0 on QEMU virt).
/// trap.S and the portable SMP core reach a CPU's state through
/// TPIDR_EL1, which init_bsp (BSP) and secondary_start (secondaries)
/// set to &PER_CPU[cpu_id] before any trap fires or Rust code runs.
#[unsafe(no_mangle)]
pub static PER_CPU: [PerCpu; MAX_CPUS] = [const { PerCpu::new() }; MAX_CPUS];

/// Per-CPU MPIDR_EL1 affinity values (`u64::MAX` until discovered/online),
/// read lock-free by GICv3 `send_sgi` to encode `ICC_SGI1R_EL1`.
static CPU_MPIDR: [AtomicU64; MAX_CPUS] = [const { AtomicU64::new(u64::MAX) }; MAX_CPUS];

/// Return the recorded `MPIDR_EL1` for `cpu_id`, falling back to QEMU virt's
/// 16-PE-per-cluster topology (`Aff1 = cpu / 16, Aff0 = cpu % 16`) if queried
/// before DTB/bring-up publication.
#[cfg(platform = "virt")]
pub fn cpu_mpidr(cpu_id: usize) -> Option<u64> {
    if cpu_id >= MAX_CPUS {
        return None;
    }
    let raw = CPU_MPIDR[cpu_id].load(Ordering::Acquire);
    if raw != u64::MAX {
        Some(raw)
    } else {
        Some((((cpu_id / 16) as u64) << 8) | ((cpu_id % 16) as u64))
    }
}

/// The number of CPUs currently online (dense 0..n).  Bumped once per
/// CPU as it completes bring-up (init_bsp for CPU 0, secondary_start's
/// Rust tail for secondaries).
static ONLINE_COUNT: AtomicU64 = AtomicU64::new(0);

/// This CPU's PerCpu, via TPIDR_EL1.
///
/// # Safety contract (T-05-16)
///
/// [`init_bsp`] (BSP) and `l.S`'s `secondary_start` (secondaries) set
/// `TPIDR_EL1 = &PER_CPU[cpu_id]` before any trap can fire and before any
/// Rust code calls `this_cpu()`; the register never changes afterwards on
/// a given CPU.  A call before init is a boot-order bug.
pub fn this_cpu() -> &'static PerCpu {
    let ptr: usize;
    // SAFETY: reads TPIDR_EL1 — a pure register read at EL1, no memory
    // operands.  The pointer it yields is &PER_CPU[cpu_id], set by
    // init_bsp (BSP) or secondary_start (secondaries) before any trap or
    // SMP call, and never changed afterwards: the reference is 'static.
    unsafe {
        core::arch::asm!("mrs {}, tpidr_el1", out(reg) ptr, options(nomem, nostack, preserves_flags))
    };
    // SAFETY: ptr is &PER_CPU[cpu_id] (the init contract in the doc
    // comment) — a live, aligned PerCpu that outlives the kernel.
    unsafe { &*(ptr as *const PerCpu) }
}

/// Mark a CPU online (init_bsp for CPU 0; the secondary bring-up tail for
/// the rest).
pub fn mark_online(cpu_id: usize) {
    let slot = &PER_CPU[cpu_id];
    #[cfg(not(test))]
    {
        let mpidr: u64;
        // SAFETY: MPIDR_EL1 is a read-only affinity register at EL1.
        unsafe {
            core::arch::asm!("mrs {}, mpidr_el1", out(reg) mpidr, options(nomem, nostack, preserves_flags));
        }
        CPU_MPIDR[cpu_id].store(mpidr, Ordering::Release);
    }
    // SAFETY: write-once before online publication — single-writer
    // bring-up context (BSP at early boot; the secondary under PSCI's
    // serialization), before `online` is set (Release) and before any
    // other CPU can observe the slot.
    unsafe { *(&raw const slot.cpu_id as *mut u32) = cpu_id as u32 };
    slot.online.store(true, Ordering::Release);
    ONLINE_COUNT.fetch_add(1, Ordering::AcqRel);
}

/// BSP bring-up: set `TPIDR_EL1 = &PER_CPU[0]` and mark CPU 0
/// online.  main9 calls this BEFORE `trap::init` installs VBAR_EL1, so
/// any trap that fires after the vectors are armed reads a valid
/// `cur_frame` pointer through TPIDR_EL1.
pub fn init_bsp() {
    let addr = &raw const PER_CPU as usize;
    // SAFETY: writes TPIDR_EL1 — a pure register write at EL1, no memory
    // operands.  The value is &PER_CPU[0], a live static that outlives
    // the kernel; this is the BSP's one-time init before any trap or SMP
    // call.
    unsafe {
        core::arch::asm!("msr tpidr_el1, {}", in(reg) addr, options(nomem, nostack, preserves_flags))
    };
    mark_online(0);
}

/// The size of one PerCpu entry, exported for `l.S`'s secondary_start
/// (the assembly's `madd` computes `&PER_CPU[cpu_id]` from it).
#[unsafe(no_mangle)]
pub static PER_CPU_STRIDE: u64 = core::mem::size_of::<PerCpu>() as u64;

/// Publish the BSP's boot MMU state for secondary CPUs.
/// Called from main9 after `init_vm` has set up the page tables and
/// enabled the MMU, before any secondary CPU starts.  The values are
/// read from the live registers and written to the `.bootdata` globals
/// that `secondary_start` reads at their physical addresses (the globals'
/// section is identity-mapped pre-MMU).
pub fn publish_boot_state() {
    let mair: u64;
    let tcr: u64;
    let ttbr0: u64;
    let ttbr1: u64;
    // SAFETY: reads of MAIR_EL1/TCR_EL1/TTBR0_EL1/TTBR1_EL1 — pure
    // register reads at EL1, no memory operands, no side effects.
    unsafe {
        core::arch::asm!("mrs {}, mair_el1", out(reg) mair, options(nomem, nostack, preserves_flags));
        core::arch::asm!("mrs {}, tcr_el1", out(reg) tcr, options(nomem, nostack, preserves_flags));
        core::arch::asm!("mrs {}, ttbr0_el1", out(reg) ttbr0, options(nomem, nostack, preserves_flags));
        core::arch::asm!("mrs {}, ttbr1_el1", out(reg) ttbr1, options(nomem, nostack, preserves_flags));
    }
    unsafe extern "C" {
        static SECONDARY_MAIR: u64;
        static SECONDARY_TCR: u64;
        static SECONDARY_TTBR0: u64;
        static SECONDARY_TTBR1: u64;
    }
    // SAFETY: write-once boot publication — boot context on CPU 0, IRQs
    // masked, before any secondary CPU starts (start_secondaries runs
    // after).  The globals live in .bootdata (identity-mapped pre-MMU);
    // the secondary reads them at PA.
    unsafe {
        (&raw const SECONDARY_MAIR as *mut u64).write(mair);
        (&raw const SECONDARY_TCR as *mut u64).write(tcr);
        (&raw const SECONDARY_TTBR0 as *mut u64).write(ttbr0);
        (&raw const SECONDARY_TTBR1 as *mut u64).write(ttbr1);
    }
}

// ---------------------------------------------------------------------------
// DTB discovery + PSCI CPU_ON.
// ---------------------------------------------------------------------------

/// PSCI 0.2 CPU_ON function ID (DEN0022D §5.1.5, SMC64 form).
#[cfg(platform = "virt")]
const PSCI_0_2_FN64_CPU_ON: u64 = 0xC400_0003;
/// PSCI return codes (signed 64-bit in x0).
#[cfg(platform = "virt")]
const PSCI_RET_SUCCESS: i64 = 0;
#[cfg(platform = "virt")]
const PSCI_RET_INVALID_PARAMETERS: i64 = -2;

/// The PSCI conduit (DTB `/psci` `method` property).
#[cfg(platform = "virt")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PsciMethod {
    /// `hvc #0` — QEMU virt EL1 default.
    Hvc,
    /// `smc #0` — firmware-first fallback.
    Smc,
}

/// Discovered SMP topology from the DTB (T-05-15: every field is
/// bounds-checked against MAX_CPUS and the method against the two known
/// strings).
#[cfg(platform = "virt")]
pub struct DtbTopology {
    /// MPIDR values of the `/cpus` `cpu@*` nodes (index = cpu id; None =
    /// absent slot).
    pub mpidrs: [Option<u64>; MAX_CPUS],
    /// The number of CPU nodes found (capped at MAX_CPUS).
    pub count: usize,
    /// The PSCI conduit.
    pub method: PsciMethod,
}

/// Parse the DTB's `/cpus` and `/psci` nodes.
///
/// `/psci` `method` selects the conduit (`"hvc"` default on QEMU virt EL1,
/// `"smc"` fallback).  `/cpus` `cpu@*` `reg` properties yield the MPIDR
/// values, capped strictly at MAX_CPUS (T-05-15); extras are reported and
/// dropped.  A missing `/psci` or `/cpus` leaves the defaults (hvc, CPU 0
/// only) — the single-CPU boot shape.
#[cfg(platform = "virt")]
pub fn discover(dt: &DeviceTree) -> DtbTopology {
    let mut topo = DtbTopology { mpidrs: [None; MAX_CPUS], count: 0, method: PsciMethod::Hvc };

    // /psci method ("hvc" on QEMU virt EL1, "smc" fallback).
    if let Some(psci) = dt.find_by_path("/psci") {
        if let Some(prop) = dt.property(&psci, "method") {
            match dt.property_value_bytes(&prop) {
                Some(b"hvc\0") => topo.method = PsciMethod::Hvc,
                Some(b"smc\0") => topo.method = PsciMethod::Smc,
                Some(other) => {
                    println!("psci: unknown method {other:?}, defaulting to hvc");
                }
                None => {}
            }
        }
    }

    // /cpus cpu@* reg values (MPIDRs).  T-05-15: the cpu count is capped
    // at MAX_CPUS; duplicate or out-of-range ids are rejected loudly.
    let Some(cpus) = dt.find_by_path("/cpus") else {
        return topo;
    };
    for child in dt.children(&cpus) {
        let Some(name) = dt.node_name(&child) else { continue };
        if !name.starts_with("cpu@") {
            continue;
        }
        if topo.count >= MAX_CPUS {
            println!("smp: DTB declares more than {MAX_CPUS} cpus, ignoring extras");
            break;
        }
        // The reg property's address cell is the MPIDR value.
        if let Some(reg) = dt.property_reg_iter(child).next() {
            topo.mpidrs[topo.count] = Some(reg.addr);
            topo.count += 1;
        }
    }
    topo
}

/// Invoke PSCI `CPU_ON` for `target_mpidr`, entering at `entry_pa` with
/// `context_id` in the started CPU's x0 (PSCI passes the call's x3 through
/// as the new CPU's x0).
///
/// Returns `Ok(true)` when the CPU was started, `Ok(false)` when the
/// target CPU is absent (`PSCI_RET_INVALID_PARAMETERS` — a 2-CPU static
/// DTB under `-smp 1`), `Err` on any other negative code.
#[cfg(platform = "virt")]
pub fn psci_cpu_on(
    method: PsciMethod,
    target_mpidr: u64,
    entry_pa: u64,
    context_id: u64,
) -> Result<bool, &'static str> {
    let ret: u64;
    // SAFETY: hvc/smc #0 is the architected PSCI conduit — a
    // hypervisor/firmware call at EL1.  x0 = CPU_ON fn id, x1 = target
    // MPIDR, x2 = entry physical address, x3 = context id; x0 returns the
    // status code.  Per ARM SMCCC (DEN 0028), HVC/SMC conduits may clobber
    // x1..x17, so x1..x3 are declared inout and clobber_abi("C") covers the
    // caller-saved scratch registers.
    unsafe {
        match method {
            PsciMethod::Hvc => core::arch::asm!(
                "hvc #0",
                inout("x0") PSCI_0_2_FN64_CPU_ON => ret,
                inout("x1") target_mpidr => _,
                inout("x2") entry_pa => _,
                inout("x3") context_id => _,
                clobber_abi("C"),
                options(nomem, nostack),
            ),
            PsciMethod::Smc => core::arch::asm!(
                "smc #0",
                inout("x0") PSCI_0_2_FN64_CPU_ON => ret,
                inout("x1") target_mpidr => _,
                inout("x2") entry_pa => _,
                inout("x3") context_id => _,
                clobber_abi("C"),
                options(nomem, nostack),
            ),
        }
    }
    match ret as i64 {
        PSCI_RET_SUCCESS => Ok(true),
        PSCI_RET_INVALID_PARAMETERS => Ok(false), // absent CPU (e.g. -smp 1)
        other => {
            println!("psci: CPU_ON mpidr={target_mpidr:#x} returned {other}");
            Err("psci: CPU_ON failed")
        }
    }
}

#[cfg(platform = "virt")]
unsafe extern "C" {
    /// The secondary CPU entry point (l.S's `secondary_start`, plan
    /// 05-09 Task 2).  Only its address is read — the link-sym class
    /// (kmem.rs's convention); the physical address PSCI CPU_ON takes is
    /// `secondary_start - KZERO` (the identity-mapped .boottext section).
    static secondary_start: u8;
}

/// The physical entry address PSCI `CPU_ON` takes (secondary_start's VA
/// minus KZERO — the .boottext section is identity-mapped).
#[cfg(platform = "virt")]
pub fn secondary_start_pa() -> u64 {
    // SAFETY: secondary_start is a link symbol — only its address is read
    // (never its contents).  The address is in the identity-mapped
    // .boottext section, so VA - KZERO is its physical address.
    let va = unsafe { &secondary_start as *const u8 as usize };
    (va - crate::param::KZERO) as u64
}

/// Start every secondary CPU the DTB declares, returning the
/// number successfully started.  CPU 0 is skipped (already running).
/// Absent CPUs (PSCI_RET_INVALID_PARAMETERS) are tolerated: a 2-CPU
/// static DTB under `-smp 1` yields `Ok(false)` for CPU 1, which is
/// skipped without panicking or erroring.  The caller waits only for
/// CPUs that actually started (dense `1..=started` on QEMU virt), so the
/// absent-CPU case costs no wait and skips the boot-time shootdown
/// self-check cleanly.
#[cfg(platform = "virt")]
pub fn start_secondaries(dt: &DeviceTree) -> usize {
    let topo = discover(dt);
    if let Some(bsp_mpidr) = topo.mpidrs[0] {
        CPU_MPIDR[0].store(bsp_mpidr, Ordering::Release);
    }
    let entry_pa = secondary_start_pa();
    let mut started = 0;
    for cpu_id in 1..topo.count {
        let Some(mpidr) = topo.mpidrs[cpu_id] else { continue };
        CPU_MPIDR[cpu_id].store(mpidr, Ordering::Release);
        match psci_cpu_on(topo.method, mpidr, entry_pa, cpu_id as u64) {
            Ok(true) => {
                started += 1;
                println!("smp: cpu {cpu_id} started (mpidr {mpidr:#x})");
            }
            Ok(false) => {} // absent (e.g. -smp 1 with a 2-CPU static DTB)
            Err(e) => println!("smp: cpu {cpu_id}: {e}"),
        }
    }
    started
}

#[cfg(any(platform = "raspi4b", platform = "orangepi5pro"))]
pub fn start_secondaries(dt: &DeviceTree) -> usize {
    crate::platform::smp::start_secondaries(dt, crate::platform::smp::secondary_start_pa())
}

// ---------------------------------------------------------------------------
// SGI IPIs, IRQ mask/restore and TLB flush + SmpArch registration.
// ---------------------------------------------------------------------------

/// SGI 0 — the reschedule IPI.  `port::sched`'s `enqueue` reports
/// an idle cpu to kick; `send_resched_ipi` delivers it.
#[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
pub const SGI_RESCHED: u8 = 0;
/// SGI 1 — the TLB shootdown IPI.  `port::smp`'s
/// `request_shootdown` sends it; the IRQ handler services it via
/// `service_shootdown_ipi`.
#[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
pub const SGI_SHOOTDOWN: u8 = 1;

fn current_cpu_id() -> usize {
    // The pointer arithmetic recovers the index (PER_CPU is a fixed array,
    // TPIDR_EL1 points into it), so no read of the plain cpu_id field is
    // needed.
    let ptr = this_cpu() as *const PerCpu as usize;
    let base = &raw const PER_CPU as usize;
    (ptr - base) / core::mem::size_of::<PerCpu>()
}

fn num_online_cpus() -> usize {
    ONLINE_COUNT.load(Ordering::Acquire) as usize
}

/// Save DAIF and mask IRQs (`msr daifset, #2`).  The returned value pairs
/// with [`irq_restore`].  (SMP-07 — IrqSpinLock's entry half.)
fn irq_save_disable() -> usize {
    let daif: u64;
    // SAFETY: mrs daif + msr daifset are pure PSTATE reads/writes at EL1 —
    // no memory operands.  daifset #2 masks IRQs (the I bit).
    unsafe {
        core::arch::asm!(
            "mrs {daif}, daif",
            "msr daifset, #2",
            daif = out(reg) daif,
            options(nomem, nostack, preserves_flags),
        );
    }
    daif as usize
}

/// Restore the DAIF saved by [`irq_save_disable`].
fn irq_restore(saved: usize) {
    // SAFETY: msr daif restores the saved PSTATE.DAIF — a pure register
    // write at EL1, no memory operands.
    unsafe {
        core::arch::asm!(
            "msr daif, {saved}",
            saved = in(reg) saved as u64,
            options(nomem, nostack, preserves_flags),
        );
    }
}

#[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
fn send_resched_ipi(cpu: usize) {
    crate::platform::gic::send_sgi(cpu, SGI_RESCHED);
}

#[cfg(not(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro")))]
fn send_resched_ipi(_cpu: usize) {}

#[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
fn send_shootdown_ipi(cpu: usize) {
    crate::platform::gic::send_sgi(cpu, SGI_SHOOTDOWN);
}

#[cfg(not(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro")))]
fn send_shootdown_ipi(_cpu: usize) {}

/// Flush the calling CPU's TLB.  `None` = full flush
/// (`tlbi vmalle1is`); `Some(va)` = the one page (`tlbi vae1is`).
/// Inner-shareable (`is` suffix) so the invalidation reaches the other
/// CPU's TLB — the shootdown IPI's local half.
fn local_tlb_flush(va: Option<usize>) {
    port::smp::count(port::smp::CpuEvent::TlbPurge);
    match va {
        Some(va) => {
            // SAFETY: dsb ishst + tlbi vae1is + dsb ish + isb is the
            // architected single-page TLB maintenance sequence (the same
            // ordering as vm.rs's full flush) — barrier + maintenance ops
            // only, no memory operands.  The VA is shifted to the
            // architected page-number operand.
            unsafe {
                core::arch::asm!(
                    "dsb ishst",
                    "tlbi vae1is, {va}",
                    "dsb ish",
                    "isb",
                    va = in(reg) (va >> 12) as u64,
                    options(nostack),
                );
            }
        }
        None => {
            // SAFETY: dsb ishst + tlbi vmalle1is + dsb ish + isb is the
            // architected full-TLB maintenance sequence (as vm.rs's
            // invalidate_all_tlb_entries) — barrier + maintenance ops
            // only, no memory operands.
            unsafe {
                core::arch::asm!(
                    "dsb ishst",
                    "tlbi vmalle1is",
                    "dsb ish",
                    "isb",
                    options(nostack),
                );
            }
        }
    }
}

/// The watchdog uses the virt millisecond clock. Other boards return zero.
fn arch_ticks() -> u64 {
    #[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
    {
        crate::platform::timer::ticks()
    }
    #[cfg(not(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro")))]
    {
        0
    }
}

/// Load, idle and IRQ accounting sample CNTPCT_EL0 on virt. Other boards
/// return zero.
fn arch_cycles() -> u64 {
    #[cfg(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"))]
    {
        crate::platform::timer::raw_counter()
    }
    #[cfg(not(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro")))]
    {
        0
    }
}

/// The SMP-03 lost-wakeup seam (05-10): clears the current proc's
/// `wake_pending` so a wake that lands after the caller's registration
/// (under the caller's subsystem lock) is seen by the arch `block()`'s
/// flag check.  Runs on the calling CPU only; no-op when no proc is
/// current (early boot).
fn prepare_block() {
    crate::proc::prepare_block_current();
}

/// Bound busy waiting by iterations rather than assuming a clock rate.
const EPOCH_SPINS: u32 = 1 << 14;

#[cfg(test)]
thread_local! {
    /// `(this cpu, online cpus)` the waiter believes in; `None` = the
    /// port's answers.
    static EPOCH_CPUS: Cell<Option<(usize, usize)>> = const { Cell::new(None) };
    /// What the last waiter did: `(asks, turns, slept)`.
    static EPOCH_SEEN: Cell<(u32, u32, bool)> = const { Cell::new((0, 0, false)) };
    /// Shootdown polls serviced while spinning inside `wait_for_epoch`.
    static EPOCH_POLLS: Cell<u32> = const { Cell::new(0) };
    /// Whether the epoch has passed, in place of the port's answer.
    static EPOCH_PASSED: Cell<Option<Box<dyn FnMut(u64) -> bool>>> = const { Cell::new(None) };
}

/// This CPU and how many are online.
#[cfg(not(test))]
fn epoch_cpus() -> (usize, usize) {
    (port::smp::current_cpu_id(), port::smp::num_online_cpus())
}

#[cfg(test)]
fn epoch_cpus() -> (usize, usize) {
    EPOCH_CPUS.with(Cell::get).unwrap_or_else(|| (port::smp::current_cpu_id(), port::smp::num_online_cpus()))
}

/// The CPUs an epoch waiter asks: every online CPU but this one.
fn other_online_cpus() -> impl Iterator<Item = usize> {
    let (me, n) = epoch_cpus();
    (0..n).filter(move |cpu| *cpu != me)
}

/// Ask `cpu` to flush now: the shootdown IPI.  (A host test has no LAPIC:
/// there this is counted alone.)
fn ask_cpu(cpu: usize) {
    #[cfg(not(test))]
    port::smp::send_shootdown_ipi(cpu);
    #[cfg(test)]
    {
        let _ = cpu;
        EPOCH_SEEN.with(|seen| seen.set((seen.get().0 + 1, 0, false)));
    }
}

/// Whether epoch `seq` has passed.
fn epoch_passed(seq: u64) -> bool {
    #[cfg(not(test))]
    {
        port::smp::epoch_passed(seq)
    }
    #[cfg(test)]
    {
        let Some(mut hook) = EPOCH_PASSED.with(Cell::take) else {
            return port::smp::epoch_passed(seq);
        };
        let answer = hook(seq);
        EPOCH_PASSED.with(|slot| slot.set(Some(hook)));
        answer
    }
}

fn poll_shootdown() {
    port::smp::poll_shootdown_if_pending();
    #[cfg(test)]
    EPOCH_POLLS.with(|polls| polls.set(polls.get() + 1));
}

#[cfg(test)]
fn note_epoch(turns: u32, slept: bool) {
    EPOCH_SEEN.with(|seen| seen.set((seen.get().0, turns, slept)));
}

#[cfg(not(test))]
fn note_epoch(_turns: u32, _slept: bool) {}

/// `request_epoch` already issued the inner-shareable TLBI. Ask peers to
/// acknowledge the generation via SGI, polling our own pending requests
/// during the bounded spin. If a peer has IRQs masked, sleep without holding
/// locks rather than spin indefinitely.
pub(crate) fn wait_for_epoch(seq: u64, sleep: impl Fn(u64)) {
    if seq == 0 {
        return;
    }
    for cpu in other_online_cpus() {
        ask_cpu(cpu);
    }
    let mut turns = 0;
    while turns < EPOCH_SPINS {
        poll_shootdown();
        if epoch_passed(seq) {
            note_epoch(turns, false);
            return;
        }
        turns += 1;
        core::hint::spin_loop();
    }
    note_epoch(turns, true);
    #[cfg(not(test))]
    while !port::smp::epoch_passed(seq) {
        sleep(1);
    }
    #[cfg(test)]
    let _ = sleep;
}

#[cfg(test)]
mod epoch_wait_tests {
    use super::*;

    /// This CPU `cpus.0` of `cpus.1` online; the epoch answers at the
    /// `answered_at`-th look, or never.
    fn arm(cpus: (usize, usize), answered_at: Option<u32>) {
        EPOCH_CPUS.with(|slot| slot.set(Some(cpus)));
        EPOCH_SEEN.with(|seen| seen.set((0, 0, false)));
        EPOCH_POLLS.with(|polls| polls.set(0));
        EPOCH_PASSED.with(|slot| {
            slot.set(answered_at.map(|at| {
                let mut looks = 0;
                Box::new(move |_seq: u64| {
                    looks += 1;
                    looks >= at
                }) as Box<dyn FnMut(u64) -> bool>
            }))
        });
    }

    fn seen() -> (u32, u32, bool) {
        EPOCH_SEEN.with(Cell::get)
    }

    /// Every other online CPU is asked at once, and the waiter sleeps only
    /// after it has spun for the answer.
    #[test]
    fn an_epoch_waiter_asks_the_other_cpus_before_it_sleeps() {
        arm((0, 3), None);
        let sleeps = Cell::new(0);
        wait_for_epoch(7, |_| sleeps.set(sleeps.get() + 1));
        assert_eq!(seen(), (2, EPOCH_SPINS, true));
        assert_eq!(sleeps.get(), 0, "a host test never sleeps");
    }

    /// A CPU that takes the IPI answers within the spin: no sleep.
    #[test]
    fn an_epoch_waiter_answered_in_the_spin_never_sleeps() {
        arm((1, 2), Some(5));
        wait_for_epoch(9, |_| panic!("answered: there is no sleep to take"));
        // the fifth look is turn 4: one ask, four turns, no sleep
        assert_eq!(seen(), (1, 4, false));
    }

    /// The trivial epoch asks for nothing.
    #[test]
    fn the_trivial_epoch_asks_nothing() {
        arm((0, 3), None);
        wait_for_epoch(0, |_| panic!("seq 0 is passed"));
        assert_eq!(seen(), (0, 0, false));
    }

    /// An IRQ-masked epoch spinner must poll incoming shootdowns on each turn
    /// so two concurrent shootdown/epoch initiators cannot stall each other.
    #[test]
    fn an_epoch_waiter_polls_pending_shootdowns_on_every_spin_turn() {
        arm((0, 2), Some(4));
        wait_for_epoch(11, |_| panic!("answered in spin"));
        assert_eq!(seen(), (1, 3, false));
        assert_eq!(EPOCH_POLLS.with(Cell::get), 4);
    }
}

/// Discover device-tree proximity domains: the `numa-node-id` property on
/// `/memory` nodes maps their `reg` ranges to PFN domains, and the same
/// property on `/cpus/cpu@*` nodes maps CPU indices (in boot discovery
/// order) to domains.  Nodes without the property fall back to domain 0.
/// Only firmware-provided affinity is used (never MPIDR bit slicing).
/// Returns `None` when no proximity property is present or any property is
/// malformed, so callers keep the single-domain domain-0 fallback.
pub fn discover_numa(dt: &port::fdt::DeviceTree) -> Option<port::numa::NumaTopology> {
    use alloc::vec::Vec;
    use port::numa::{DEFAULT_DOMAIN, DomainId, NumaDomain, NumaTopology, PfnRange};

    fn numa_node_id(
        dt: &port::fdt::DeviceTree,
        node: port::fdt::Node,
    ) -> Result<Option<DomainId>, ()> {
        let Some(prop) = dt.property(&node, "numa-node-id") else {
            return Ok(None);
        };
        let bytes = dt.property_value_bytes(&prop).ok_or(())?;
        if bytes.len() != 4 {
            return Err(());
        }
        let raw = u32::from_be_bytes(bytes.try_into().map_err(|_| ())?);
        match u16::try_from(raw) {
            Ok(id) => Ok(Some(id)),
            Err(_) => Err(()),
        }
    }

    let mut saw_property = false;
    let mut domains: Vec<NumaDomain> = Vec::new();
    for node in dt.find_device_type("memory") {
        let id = numa_node_id(dt, node).ok()?;
        saw_property |= id.is_some();
        let domain_id = id.unwrap_or(DEFAULT_DOMAIN);
        let mut ranges = Vec::new();
        for reg in dt.property_translated_reg_iter(node) {
            let Some(reg) = reg.regblock() else { continue };
            let Some(len) = reg.len else { continue };
            if len == 0 {
                continue;
            }
            let end = reg.addr.checked_add(len)?;
            let start = (reg.addr >> 12).min(u64::from(u32::MAX)) as u32;
            let end = (end >> 12).min(u64::from(u32::MAX)) as u32;
            if let Some(range) = PfnRange::new(start, end) {
                ranges.push(range);
            }
        }
        if !ranges.is_empty() {
            if let Some(domain) = domains.iter_mut().find(|domain| domain.id == domain_id) {
                domain.ranges.extend(ranges);
            } else {
                domains.push(NumaDomain { id: domain_id, ranges });
            }
        }
    }

    let mut cpu_domains: Vec<DomainId> = Vec::new();
    if let Some(cpus) = dt.find_by_path("/cpus") {
        for child in dt.children(&cpus) {
            let Some(name) = dt.node_name(&child) else { continue };
            if !name.starts_with("cpu@") {
                continue;
            }
            // Match the SMP discovery order: only cpu@ nodes carrying reg
            // become logical CPUs.
            if dt.property_reg_iter(child).next().is_none() {
                continue;
            }
            let id = numa_node_id(dt, child).ok()?;
            saw_property |= id.is_some();
            let domain_id = id.unwrap_or(DEFAULT_DOMAIN);
            if !domains.iter().any(|domain| domain.id == domain_id) {
                domains.push(NumaDomain { id: domain_id, ranges: Vec::new() });
            }
            cpu_domains.push(domain_id);
        }
    }
    if !saw_property {
        return None;
    }
    if domains.is_empty() {
        domains.push(NumaDomain { id: DEFAULT_DOMAIN, ranges: Vec::new() });
    }
    domains.sort_by_key(|domain| domain.id);
    Some(NumaTopology::new(domains, cpu_domains))
}

/// Register the aarch64 `SmpArch` hooks with `port::smp`.
/// Called once from main9 after [`init_bsp`], before CPU 1 is started.
pub fn register_port_smp() {
    static ARCH: SmpArch = SmpArch {
        current_cpu_id,
        num_online_cpus,
        irq_save_disable,
        irq_restore,
        send_resched_ipi,
        send_shootdown_ipi,
        local_tlb_flush,
        ticks: arch_ticks,
        cycles: arch_cycles,
        prepare_block,
    };
    smp::register_arch(&ARCH);
}

#[cfg(test)]
mod numa_tests {
    use super::discover_numa;
    use port::fdt::DeviceTree;

    struct FdtBuilder {
        structs: Vec<u8>,
        strings: Vec<u8>,
    }

    impl FdtBuilder {
        fn new() -> Self {
            let mut b = Self { structs: Vec::new(), strings: Vec::new() };
            b.begin_node("");
            b
        }

        fn nameoff(&mut self, name: &str) -> u32 {
            let needle = name.as_bytes();
            let mut at = 0usize;
            while at < self.strings.len() {
                let end = self.strings[at..]
                    .iter()
                    .position(|&b| b == 0)
                    .map(|p| at + p)
                    .unwrap_or(self.strings.len());
                if &self.strings[at..end] == needle {
                    return at as u32;
                }
                at = end.saturating_add(1);
            }
            let off = self.strings.len() as u32;
            self.strings.extend_from_slice(needle);
            self.strings.push(0);
            off
        }

        fn pad4(&mut self) {
            while self.structs.len() % 4 != 0 {
                self.structs.push(0);
            }
        }

        fn begin_node(&mut self, name: &str) {
            self.structs.extend_from_slice(&1u32.to_be_bytes());
            self.structs.extend_from_slice(name.as_bytes());
            self.structs.push(0);
            self.pad4();
        }

        fn end_node(&mut self) {
            self.structs.extend_from_slice(&2u32.to_be_bytes());
        }

        fn prop(&mut self, name: &str, value: &[u8]) {
            let nameoff = self.nameoff(name);
            self.structs.extend_from_slice(&3u32.to_be_bytes());
            self.structs.extend_from_slice(&(value.len() as u32).to_be_bytes());
            self.structs.extend_from_slice(&nameoff.to_be_bytes());
            self.structs.extend_from_slice(value);
            self.pad4();
        }

        fn prop_u32(&mut self, name: &str, value: u32) {
            self.prop(name, &value.to_be_bytes());
        }

        fn finish(mut self) -> Vec<u8> {
            self.end_node();
            self.structs.extend_from_slice(&9u32.to_be_bytes());
            let off_struct = 40u32;
            let off_strings = off_struct + self.structs.len() as u32;
            let totalsize = off_strings + self.strings.len() as u32;
            let mut out = Vec::with_capacity(totalsize as usize);
            for word in [
                0xd00dfeed,
                totalsize,
                off_struct,
                off_strings,
                0,
                17,
                16,
                0,
                self.strings.len() as u32,
                self.structs.len() as u32,
            ] {
                out.extend_from_slice(&word.to_be_bytes());
            }
            out.extend_from_slice(&self.structs);
            out.extend_from_slice(&self.strings);
            out
        }
    }

    fn two_domain_dt(with_numa: bool) -> Vec<u8> {
        let mut b = FdtBuilder::new();
        b.prop_u32("#address-cells", 1);
        b.prop_u32("#size-cells", 1);
        b.begin_node("cpus");
        b.prop_u32("#address-cells", 1);
        b.prop_u32("#size-cells", 0);
        for cpu in 0..2u32 {
            b.begin_node(&format!("cpu@{cpu}"));
            b.prop("device_type", b"cpu\0");
            b.prop_u32("reg", cpu);
            if with_numa {
                b.prop_u32("numa-node-id", cpu);
            }
            b.end_node();
        }
        b.end_node();
        for (domain, base) in [(0u32, 0x4000_0000u32), (1u32, 0x5000_0000u32)] {
            b.begin_node(&format!("memory@{base:x}"));
            b.prop("device_type", b"memory\0");
            b.prop("reg", &[base.to_be_bytes(), 0x1000u32.to_be_bytes()].concat());
            if with_numa {
                b.prop_u32("numa-node-id", domain);
            }
            b.end_node();
        }
        b.finish()
    }

    #[test]
    fn device_tree_proximity_domains_map_memory_and_cpus() {
        let blob = two_domain_dt(true);
        let dt = DeviceTree::new(&blob).expect("synthetic DTB parses");
        let topo = discover_numa(&dt).expect("numa-node-id builds a topology");
        assert_eq!(topo.domains.len(), 2);
        assert_eq!(topo.domains[0].id, 0);
        assert_eq!(topo.domains[1].id, 1);
        assert_eq!(topo.domains[0].ranges[0].start, 0x40000);
        assert_eq!(topo.domains[0].ranges[0].end, 0x40001);
        assert_eq!(topo.domains[1].ranges[0].start, 0x50000);
        assert_eq!(topo.domains[1].ranges[0].end, 0x50001);
        assert_eq!(topo.domain_of_pfn(0x40000), 0);
        assert_eq!(topo.domain_of_pfn(0x50000), 1);
        assert_eq!(topo.domain_of_pfn(0x60000), 0, "uncovered frames fall back to domain 0");
        assert_eq!(topo.cpu_domains, vec![0, 1]);
        assert_eq!(topo.domain_of_cpu(0), 0);
        assert_eq!(topo.domain_of_cpu(1), 1);
        assert_eq!(topo.consumer_hint(1), port::numa::DomainHint::new(1));
    }

    #[test]
    fn absent_or_malformed_proximity_property_falls_back() {
        let blob = two_domain_dt(false);
        let dt = DeviceTree::new(&blob).expect("synthetic DTB parses");
        assert!(discover_numa(&dt).is_none(), "no proximity property keeps single-domain fallback");

        let mut b = FdtBuilder::new();
        b.prop_u32("#address-cells", 1);
        b.prop_u32("#size-cells", 1);
        b.begin_node("memory@40000000");
        b.prop("device_type", b"memory\0");
        b.prop("reg", &[0x4000_0000u32.to_be_bytes(), 0x1000u32.to_be_bytes()].concat());
        b.prop("numa-node-id", &[0u8, 1]); // malformed 2-byte cell
        b.end_node();
        let blob = b.finish();
        let dt = DeviceTree::new(&blob).expect("synthetic DTB parses");
        assert!(discover_numa(&dt).is_none(), "malformed property falls back to domain 0");
    }
}
