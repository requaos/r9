use core::fmt;

#[cfg(platform = "virt")]
use crate::platform;
use crate::fault;
use crate::proc;
use crate::registers::EsrEl1;
use crate::syscall;
use aarch64_cpu::registers::FAR_EL1;
use aarch64_cpu::registers::Readable;
use port::iprintln;
use port::println;

#[cfg(not(test))]
core::arch::global_asm!(include_str!("trap.S"));

unsafe extern "C" {
    /// exec's first EL0 entry — eret into EL0 with the seeded
    /// forkret-shaped frame (the ONLY way EL0 is ever entered; swtch never
    /// enters EL0).  Defined in trap.S (symbol trap_return_exec): moves the
    /// frame pointer into sp and rides the shared restore tail, so the
    /// seeded frame's psr=0 (EL0t) selects the SP_EL0 write.
    #[link_name = "trap_return_exec"]
    pub fn trap_return(frame: *mut TrapFrame) -> !;

    /// The note-pending resume trampoline (WINDOWS #70): x0 names the
    /// picked proc's live trap frame.  Defined in trap.S: moves SP onto
    /// that proc's own kernel stack below the frame, then branches to
    /// [`resume_el0_with_notes`].  The caller must own the proc's kstack
    /// (pick_next's on_cpu token) and run IRQ-masked; the scheduler stack
    /// is abandoned.
    #[link_name = "resume_el0_notes_exec"]
    pub fn resume_el0_notes_exec(frame: *mut TrapFrame) -> !;
}

pub fn init() {
    #[cfg(not(test))]
    // SAFETY: installing VBAR_EL1 with the address of trap.S's
    // exception_vectors (a valid, aligned vector table in kernel text) is
    // the trap-interface floor — a pure register write at EL1.
    unsafe {
        // Set up a vector table for any exception that is taken to EL1
        core::arch::asm!(
            "adr {tmp}, exception_vectors",
            "msr vbar_el1, {tmp}",
            tmp = out(reg) _,
        );
    }
}

/// Unmask IRQs (DAIFClr #2).  Must only be called once the platform has armed
/// its interrupt handlers: an IRQ taken before then hits the "Unhandled
/// interrupt" spin in trap() and wedges the kernel.  main9 calls
/// this immediately after init() on raspi — the point where the combined
/// trap::init always unmasked — while virt defers it until its GIC, timer and
/// UART RX handlers are armed.
pub fn unmask_irq() {
    #[cfg(not(test))]
    // SAFETY: clearing DAIF.I is a PSTATE write — the caller contract
    // (handlers armed first, the doc comment) is the ordering discipline;
    // the instruction itself is always executable at EL1.
    unsafe {
        core::arch::asm!("msr DAIFClr, #2");
    }
}

/// Mask IRQs (DAIFSet #2) — the scheduler loop's entry discipline: its
/// `pick_next`→`trap_return` handoff writes PerCpu.cur_frame and then
/// relies on the tail's reload, so an IRQ taken inside that window would
/// stash an EL1h frame from the scheduler stack and the tail would
/// restore IT instead of the picked proc's frame (SP_EL1 then lands
/// inside a kstack this CPU does not own).  Entry points are normally
/// already masked (a trap entry, block()'s syscall context); this makes
/// the contract hold for a secondary CPU that arrived through
/// `secondary_main`.  The idle arm's `idle_wait` is the one deliberate
/// unmask window.
pub fn mask_irq() {
    #[cfg(not(test))]
    // SAFETY: setting DAIF.I is a PSTATE write — always executable at
    // EL1, no memory operands.
    unsafe {
        core::arch::asm!("msr DAIFSet, #2");
    }
}

/// Park the CPU forever (the clean-halt stop — the ONE wfi-halt home;
/// fault.rs's no-current-process park, syscall.rs's all-exited halt,
/// main.rs's pre-exec idle loop and trap()'s dump-and-halt all converge
/// here).
pub fn park_forever() -> ! {
    loop {
        // SAFETY: wfi parks the CPU until an interrupt; with IRQs masked
        // (trap/syscall context) this is a wedge-free stop.
        unsafe { core::arch::asm!("wfi") };
    }
}

/// The scheduler's idle wait (proc.rs's
/// sched_loop idle arm): briefly UNMASK IRQs, wfi (the tick fires and
/// re-arms), re-mask.  The sequence is atomic in intent: nothing else runs
/// between the unmask and the wfi on this CPU.
pub fn idle_wait() {
    // SMP-14: the idle window's edges, around the halt — its cycles are
    // this CPU's idle time.
    port::smp::enter_idle();
    // SAFETY: the DAIFClr/wfi/DAIFSet sequence is the sched idle arm's
    // sleep shape — a pure PSTATE + halt-until-interrupt sequence, no
    // memory operands.
    unsafe { core::arch::asm!("msr DAIFClr, #2", "wfi", "msr DAIFSet, #2") };
    port::smp::exit_idle();
}

/// Read the calling CPU's current stack pointer (SMP-04).  main.rs's
/// secondary_main seeds the secondary's sched_stack_top from it: the
/// secondary's own boot-stack slot becomes its scheduler stack, with the
/// bring-up tail's abandoned frames above the seed point (park_context,
/// the swtch source, never resumes — the slot is free).
pub fn current_sp() -> u64 {
    let sp: u64;
    // SAFETY: mov-from-sp is a pure register read at EL1 — no memory
    // operands, no side effects, no stack touch.
    unsafe { core::arch::asm!("mov {}, sp", out(reg) sp, options(nomem, nostack, preserves_flags)) };
    sp
}

/// The deliberate sync exception (the dev_panic config's hook) —
/// raises a brk #0 through the REAL trap path.
#[cfg(dev_panic)]
pub fn debug_sync_trap() {
    // SAFETY: brk #0 raises a synchronous exception routed through the
    // real trap path — the deliberate debug trigger (never a memory
    // hazard).
    unsafe { core::arch::asm!("brk #0") };
}

/// Register frame at the time the trap was taken.  This struct IS Harvey's
/// `Ureg` (`arm64/include/ureg.h`) field-for-field — the layout is the
/// published Harvey↔r9 trap-frame ABI (aarch64/ABI.md's kernel-side
/// enforcement appendix), pinned by the const asserts below
/// (always-on) and the xtask `ureg-check` cross-repo gate.
///
/// ESR_EL1/FAR_EL1 are deliberately NOT frame fields: trap() reads them live
/// at entry and passes them to dispatchers as arguments — a
/// stale-frame syndrome read cannot silently corrupt fault decode.
#[repr(C, align(16))]
pub struct TrapFrame {
    /// Syscall access: syscall.rs reads the wire number and
    /// writes the result here (`frame.x0`), per the published ABI (result
    /// in R0).  pub(crate) — the const asserts still pin the layout.
    pub(crate) x0: u64,
    x1: u64,
    x2: u64,
    x3: u64,
    x4: u64,
    x5: u64,
    x6: u64,
    x7: u64,
    x8: u64,
    x9: u64,
    x10: u64,
    x11: u64,
    x12: u64,
    x13: u64,
    x14: u64,
    x15: u64,
    x16: u64,
    x17: u64,
    x18: u64,
    x19: u64,
    x20: u64,
    x21: u64,
    x22: u64,
    x23: u64,
    x24: u64,
    x25: u64,
    x26: u64,
    x27: u64,
    x28: u64,
    frame_pointer: u64, // x29
    link_register: u64, // x30
    /// Interrupted context's stack pointer (SP_EL0 on EL0 traps, entry-sp on
    /// EL1 traps).  pub(crate) for the syscall arg-read formula
    /// (`frame.sp + 8` — aarch64/ABI.md).
    pub(crate) sp: u64,
    pc: u64, // ELR_EL1 — interrupted address
    psr: u64, // SPSR_EL1
    interrupt_type: u64, // Harvey ureg->type: r9 stores the vector index 0-15 (kernel-side informational)
}

// Pinned byte offsets from aarch64/ABI.md's kernel-side enforcement
// appendix.
// Always on — any layout drift fails `cargo build`, no Harvey checkout
// needed (the xtask ureg-check covers the header itself).
const _: () = assert!(core::mem::offset_of!(TrapFrame, x0) == 0);
const _: () = assert!(core::mem::offset_of!(TrapFrame, x28) == 224);
const _: () = assert!(core::mem::offset_of!(TrapFrame, link_register) == 240);
const _: () = assert!(core::mem::offset_of!(TrapFrame, sp) == 248);
const _: () = assert!(core::mem::offset_of!(TrapFrame, pc) == 256);
const _: () = assert!(core::mem::offset_of!(TrapFrame, psr) == 264);
const _: () = assert!(core::mem::offset_of!(TrapFrame, interrupt_type) == 272);
const _: () = assert!(core::mem::size_of::<TrapFrame>() == 288);

/// The frozen `sizeof(Ureg)` (Harvey aarch64/ABI.md, field-for-field with
/// ureg.h): 35 × u64 = 280 bytes — NOT r9's 288 frame stride (only FIELD
/// OFFSETS cross the ABI).  The note-delivery path pushes/copies exactly
/// this many bytes.
pub(crate) const UREG_SIZE: usize = 280;

impl TrapFrame {
    /// deliver_notes's frame push: the live frame's 35
    /// fields (280 bytes, the frozen sizeof(Ureg)) into the validated,
    /// resident user window.  Homed here with
    /// restore_from_saved so trap.rs carries no frame-reinterpretation
    /// unsafe at its call sites.
    pub(crate) fn copy_to_saved(&self, dst: &mut [u8]) {
        assert_eq!(dst.len(), UREG_SIZE, "saved ureg size");
        // SAFETY: self is a live 288-byte TrapFrame (288 > 280 — exactly
        // 280 bytes are read, never overrunning); dst is validated +
        // resident (usermem's constructor invariant).  Overlap is
        // impossible (src is kernel, dst is user).
        unsafe {
            core::ptr::copy_nonoverlapping(
                self as *const TrapFrame as *const u8,
                dst.as_mut_ptr(),
                UREG_SIZE,
            );
        }
    }

    /// NOTED's restore (NCONT, NRSTR, NSAVE): overwrite the live frame
    /// with the saved Ureg's 280 bytes (the frozen sizeof(Ureg), NOT r9's
    /// 288 stride — the frame's own stride is untouched).  Homed here so
    /// syscall.rs carries no frame-reinterpretation unsafe; the source is
    /// a usermem-validated resident slice.
    ///
    /// The saved Ureg is USER-WRITABLE (the notejmp contract lets a
    /// handler edit it) and trap.S writes the frame's psr straight to
    /// SPSR_EL1 before the eret, so the psr is rebuilt here, the one place
    /// user bytes enter a frame: see user_return_psr.
    pub(crate) fn restore_from_saved(&mut self, src: &[u8]) {
        assert_eq!(src.len(), UREG_SIZE, "saved ureg size");
        let live_psr = self.psr;
        // SAFETY: self is a live 288-byte TrapFrame (288 > 280 — the copy
        // writes exactly 280 bytes, never overflowing the frame); src is
        // validated + resident (usermem's constructor invariant) and read
        // for exactly its length.  Overlap is impossible (src is user
        // memory, dst is kernel).
        unsafe {
            core::ptr::copy_nonoverlapping(
                src.as_ptr(),
                self as *mut TrapFrame as *mut u8,
                UREG_SIZE,
            );
        }
        self.psr = user_return_psr(self.psr, live_psr);
    }
}

/// SPSR bits a note handler may set through the saved Ureg: the
/// condition flags N, Z, C, V (bits 31..28).
const USER_PSR: u64 = 0xF000_0000;

/// SPSR bits that must be clear on a return to EL0t, whatever their
/// source: M[4:0] (AArch64, EL0t), D A I F (bits 9..6), IL (20), SS (21).
const EL0T_RETURN_CLEAR: u64 = 0x1F | (0xF << 6) | (1 << 20) | (1 << 21);

/// The SPSR NOTED returns to EL0 with: the condition flags from the
/// user-writable saved Ureg (`saved`), every other bit from `live` — the
/// SPSR the NOTED syscall itself entered with, captured by the hardware
/// — and the privileged bits forced to a plain EL0t return.  The donor
/// rule is "don't let user change system flags" (9k noted() keeps only
/// the arithmetic flags of the user's Ureg and takes the rest from the
/// kernel's frame).  A handler that set I or F would otherwise run its
/// process at EL0 with interrupts masked, where the tick can never
/// preempt it; M would steer the eret to EL1 or AArch32, and IL or SS
/// would raise an illegal-state or single-step exception on return.
fn user_return_psr(saved: u64, live: u64) -> u64 {
    ((saved & USER_PSR) | (live & !USER_PSR)) & !EL0T_RETURN_CLEAR
}

/// Plan 9 note actions (Harvey sys/include/libc.h — frozen values).
pub(crate) const NCONT: u64 = 0;
pub(crate) const NDFLT: u64 = 1;
pub(crate) const NSAVE: u64 = 2;
pub(crate) const NRSTR: u64 = 3;

impl TrapFrame {
    /// A zeroed frame — the exec seed base (exec.rs fills x0/sp/pc
    /// via seed_el0_entry; everything else stays zero).
    pub const fn zeroed() -> TrapFrame {
        TrapFrame {
            x0: 0,
            x1: 0,
            x2: 0,
            x3: 0,
            x4: 0,
            x5: 0,
            x6: 0,
            x7: 0,
            x8: 0,
            x9: 0,
            x10: 0,
            x11: 0,
            x12: 0,
            x13: 0,
            x14: 0,
            x15: 0,
            x16: 0,
            x17: 0,
            x18: 0,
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
            frame_pointer: 0,
            link_register: 0,
            sp: 0,
            pc: 0,
            psr: 0,
            interrupt_type: 0,
        }
    }

    /// Seed the EL0-entry shape (9front execregs + touser: R0 = tos pointer,
    /// SP → the seeded user stack [argc][argv0]…[nil], PC = entry, PSR = 0
    /// (EL0t), LR = 0).  trap.S's restore path writes SP_EL0/ELR/SPSR from
    /// exactly these slots on the EL0-bound return (psr & 0xF == 0), so the
    /// seeded frame erets into EL0 with no special-case asm.
    pub fn seed_el0_entry(&mut self, tos_va: u64, user_sp: u64, entry: u64) {
        self.x0 = tos_va;
        self.sp = user_sp;
        self.pc = entry;
        self.psr = 0;
        self.link_register = 0;
    }

    /// The interrupted/interrupted-to-be PC — the fault handler prints it in
    /// its unresolvable marker.
    pub fn pc(&self) -> u64 {
        self.pc
    }

    /// The interrupted context's stack pointer (SP_EL0 on EL0 traps) — the
    /// exec entry-evidence print mirrors pc().
    pub fn sp(&self) -> u64 {
        self.sp
    }

    /// The saved program status (SPSR_EL1) — the origin EL lives in the low
    /// nibble (0 = EL0t), which the kernel-context-fault panic prints.
    pub fn psr(&self) -> u64 {
        self.psr
    }
}

impl fmt::Debug for TrapFrame {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TrapFrame")
            .field("x0", &format_args!("{:#018x}", self.x0))
            .field("x1", &format_args!("{:#018x}", self.x1))
            .field("x2", &format_args!("{:#018x}", self.x2))
            .field("x3", &format_args!("{:#018x}", self.x3))
            .field("x4", &format_args!("{:#018x}", self.x4))
            .field("x5", &format_args!("{:#018x}", self.x5))
            .field("x6", &format_args!("{:#018x}", self.x6))
            .field("x7", &format_args!("{:#018x}", self.x7))
            .field("x8", &format_args!("{:#018x}", self.x8))
            .field("x9", &format_args!("{:#018x}", self.x9))
            .field("x10", &format_args!("{:#018x}", self.x10))
            .field("x11", &format_args!("{:#018x}", self.x11))
            .field("x12", &format_args!("{:#018x}", self.x12))
            .field("x13", &format_args!("{:#018x}", self.x13))
            .field("x14", &format_args!("{:#018x}", self.x14))
            .field("x15", &format_args!("{:#018x}", self.x15))
            .field("x16", &format_args!("{:#018x}", self.x16))
            .field("x17", &format_args!("{:#018x}", self.x17))
            .field("x18", &format_args!("{:#018x}", self.x18))
            .field("x19", &format_args!("{:#018x}", self.x19))
            .field("x20", &format_args!("{:#018x}", self.x20))
            .field("x21", &format_args!("{:#018x}", self.x21))
            .field("x22", &format_args!("{:#018x}", self.x22))
            .field("x23", &format_args!("{:#018x}", self.x23))
            .field("x24", &format_args!("{:#018x}", self.x24))
            .field("x25", &format_args!("{:#018x}", self.x25))
            .field("x26", &format_args!("{:#018x}", self.x26))
            .field("x27", &format_args!("{:#018x}", self.x27))
            .field("x28", &format_args!("{:#018x}", self.x28))
            // Bare register names, not "x29 (frame_pointer)": the boot-test
            // panic profile counts dump rows by the `x<N>:` shape and must
            // see all of x0..x30 (the roles live on the struct fields).
            .field("x29", &format_args!("{:#018x}", self.frame_pointer))
            .field("x30", &format_args!("{:#018x}", self.link_register))
            .field("sp", &format_args!("{:#018x}", self.sp))
            .field("pc", &format_args!("{:#018x}", self.pc))
            .field("psr", &format_args!("{:#018x}", self.psr))
            .field("interrupt_type", &format_args!("{}", self.interrupt_type))
            .finish()
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn trap_unsafe(frame: *mut TrapFrame) {
    // SAFETY: trap.S (the only caller) passes the saved frame on the
    // current kstack — a live, 288-byte TrapFrame by the entry
    // construction; the unwrap is the ABI proof.
    unsafe { trap(frame.as_mut().unwrap()) }
}

// Interrupt-type constants, matching the .equ block in trap.S (lines 17-35).
#[cfg(platform = "virt")]
const IRQ_INVALID_EL1T: u64 = 1;
#[cfg(platform = "virt")]
const IRQ_INVALID_EL1H: u64 = 5;
/// IRQ while at EL0 (64-bit) — arrives once a process runs under dev_exec
/// (the timer tick preempts userland).  Inert elsewhere: with no EL0 in
/// existence the vector never fires.
#[cfg(platform = "virt")]
const IRQ_INVALID_EL0_64: u64 = 9;

/// IRQ dispatch (virt): ack via the GIC, dispatch, EOI, and RETURN -- trap.S's
/// shared trap_return tail erets back to the interrupted context (the wfi
/// idle loop at EL1, or userland at EL0 under dev_exec — the unified frame
/// save/restore makes both correct).  The spurious INTID 1023 is acked but
/// never EOI'd; any other unknown INTID is logged once and still EOI'd so a
/// stray interrupt can't wedge the kernel.  The INTID 33 (PL011 RX) arm
/// lands with its handler.
#[cfg(platform = "virt")]
fn dispatch_irq(frame: &TrapFrame) -> bool {
    if frame.interrupt_type != IRQ_INVALID_EL1T
        && frame.interrupt_type != IRQ_INVALID_EL1H
        && frame.interrupt_type != IRQ_INVALID_EL0_64
    {
        return false;
    }

    // Inside the handler (port::console): from here to the EOI a `print!`
    // would wait on the print lock against a CPU wedged inside one — it
    // is a panic, and the path here is `iprint!`.  A depth, not a flag:
    // an EL1h entry leaves the interrupt mask as it found it, so one
    // handler can be taken inside another.
    // SMP-14: the interrupt window's outer edge (a nested handler only
    // raises the depth).  Closed before preempt() may switch away.
    port::smp::enter_irq();
    port::console::enter_interrupt();
    let raw = platform::gic::ack();
    // GICv2's GICC_IAR carries an SGI's SOURCE CPUID at [12:10] — an SGI 0
    // sent by CPU 1 reads raw 0x400, not 0 — so dispatch on the masked
    // INTID field [9:0].  GICv3's ICC_IAR_EL1 has no source field (the
    // mask is a no-op there).  The EOI below writes the RAW value: a
    // GICv2 EOIR must echo the IAR's CPUID bits for an SGI to complete.
    let intid = raw & 0x3ff;
    // EL0t origin (psr M[3:0] == 0) — preempt() only acts on a user-mode
    // interruption of THIS CPU (its stale-current guard); an EL1h entry
    // (the sched loop's idle wfi window) re-pops after the eret instead.
    let user_interrupted = frame.psr & 0xF == 0;
    // Preemption is deferred until AFTER the EOI below: reschedule() now
    // parks this CPU into its sched loop (swtch) instead of returning to
    // this frame, so the interrupt must already be retired — an active
    // GIC line would gate this CPU's interrupts for as long as the
    // preempted proc stays off-CPU.
    let mut resched = false;
    match intid {
        // SGI 0 (smp::SGI_RESCHED, SMP-07): the reschedule IPI — a waker
        // enqueued onto this CPU's run queue (possibly while it sat in
        // the sched loop's idle wfi).  preempt() re-considers a Running
        // proc (an EL0 interruption); an idle CPU's loop simply re-pops
        // after the eret.  EOI below.
        i if i == crate::smp::SGI_RESCHED as u32 => resched = true,
        // SGI 1 (smp::SGI_SHOOTDOWN, SMP-07): the TLB shootdown IPI —
        // service the pending request (local flush + generation ack)
        // through the port coordinator.  EOI below.
        i if i == crate::smp::SGI_SHOOTDOWN as u32 => port::smp::service_shootdown_ipi(),
        // ARM generic timer CNTP (PPI 14 -> INTID 16+14): re-arm, sweep,
        // heartbeat/watchdog — then the preemption check below.
        30 => {
            platform::timer::tick();
            resched = true;
        }
        // PL011 UART RX (SPI 1 -> INTID 32+1): the devcons read-buffer
        // feed under dev_exec
        33 => platform::pl011::rx_irq(),
        // virtio-net (dev_ether configs): keyed on the INTID pci.rs
        // published at bind (0 = unbound — the guard never matches, so a
        // stray line falls to the unhandled print); zero hardcoded
        // interrupt numbers (NETDRV-01).  The handler's ISR-byte read
        // deasserts the level line before the EOI below.
        #[cfg(dev_ether)]
        i if i == platform::virt::pci::virtio_irq_intid() && i != 0 => {
            platform::virt::pci::virtio_net_irq()
        }
        // virtio-blk (dev_sd configs): each disk has its own INTID, the
        // one the walk decoded from the DTB and the bind published before
        // it armed the line — the handler resolves the unit from it, so a
        // stray line falls to the unhandled print.  The handler's ISR-byte
        // read deasserts the level line before the EOI below.
        #[cfg(dev_sd)]
        i if platform::virt::pci::is_blk_intid(i) => platform::virt::pci::virtio_blk_irq(i),
        platform::gic::SPURIOUS_INTID => {} // spurious: acked, no EOI
        _ => iprintln!("unhandled IRQ {intid} (raw {raw:#x})"),
    }
    if intid != platform::gic::SPURIOUS_INTID {
        platform::gic::eoi(raw);
    }
    // Cleared before anything that may leave the handler: preempt() may
    // switch away, and the scheduler's continuation is thread context —
    // its prints take the print lock like any other.
    port::console::leave_interrupt();
    // SMP-14: close the interrupt window before preempt() (it may not
    // return here; a window left open would count all later time as irq).
    port::smp::exit_irq();
    if resched {
        crate::proc::preempt(user_interrupted);
    }
    true
}

/// Raspi arms no interrupt handlers this phase, so every IRQ keeps the
/// historical dump-and-spin behavior below.
#[cfg(not(platform = "virt"))]
fn dispatch_irq(_frame: &TrapFrame) -> bool {
    false
}

/// Note delivery at the return-to-EL0 boundary.  Called on
/// every return to EL0 from a trap — after syscall dispatch, after a
/// resolved demand fault, and after a handled IRQ — with the frame the
/// shared trap_return tail is about to restore (the caller resolved
/// CURFRAME and checked the frame is EL0t-bound).  Pops
/// the current proc's pending note and redirects the frame into the
/// notify()-installed handler, donor notify() verbatim (9front@350266104f
/// sys/src/9/arm64/trap.c:209-238):
///
///   sp = ureg->sp - 256 (debug preserve) - sizeof(Ureg), aligned ~7
///   nureg = (Ureg*)sp; memmove(nureg, ureg, sizeof(Ureg));
///   sp -= BY2WD+ERRMAX; memmove((char*)sp, msg, ERRMAX);
///   sp -= 3*BY2WD;
///   [sp+16] = &msg (arg1 home); [sp+8] = nureg (arg0 home);
///   ureg->r0 = nureg; ureg->sp = sp; ureg->pc = handler; ureg->link = 0;
///
/// The pushed Ureg copy is the frozen sizeof(Ureg)=280 bytes — NOT r9's
/// 288 frame stride (only field offsets cross the ABI).
/// libc's handler signature void f(void *ureg, char *msg) is satisfied
/// exactly: R0 + the two stack arg homes per the arm64 convention.
///
/// The donor okaddr port: the WHOLE write window
/// [final_sp, nureg+280) is validated user-writable BEFORE any write and
/// its pages are forced resident (an in-segment-but-unmapped page would
/// EL1h-abort mid-delivery); an unwritable/misaligned target kills the
/// process loudly with the note printed — never a partial write, never a
/// kernel write to a bad user VA.  No handler installed → print the note
/// + kill via the exits path (the donor donotify pexit shape).
///
/// In-handler guard (the donor donotify `up->notified` check): a
/// second note is NOT delivered while a note handler is running — the
/// note stays queued; noted() clears `notified` and the next
/// return-to-EL0 boundary retries.  After noted(NSAVE) notes are enabled
/// again inside the trampoline, so a note may nest: the word just below
/// each saved Ureg holds the previous saved-Ureg VA (the donor notify's
/// `*(Ureg**)(nureg-BY2WD) = up->noteureg`), and NOTED pops back
/// through it.
pub(crate) fn deliver_notes(frame: &mut TrapFrame) {
    let Some(mut proc) = proc::current() else {
        return;
    };
    // Leave the note queued while a handler is active.
    if proc.notified {
        return;
    }
    let Some(note) = proc.note_queue.pop_front() else { return };
    proc.last_note = note.buf;
    proc.last_note_len = note.len;
    let buf = note.buf; // owned NUL-padded copy (the kill paths borrow proc)
    let msg = &buf[..note.len];

    let Some(handler) = proc.notify_handler else {
        println!("note: pid {} has no notify handler", proc.pid);
        syscall::exit_tail(&mut proc, msg);
    };
    // The handler must be an aligned byte of executable text NOW, not
    // just when notify(2) stored it: a stale or forged PC never becomes
    // an EL0 return address (PROC-04).
    let in_text = handler & 3 == 0
        && proc.segments.as_ref().is_some_and(|s| s.image.is_exec(handler as usize));
    let stacks = proc
        .segments
        .as_ref()
        .map(proc::notes::StackSet::of)
        .unwrap_or_else(proc::notes::StackSet::empty);
    // The donor stack construction, in checked arithmetic and validated
    // WHOLE before any write: sp = ureg->sp - 256 (debug preserve) -
    // sizeof(Ureg), aligned ~7; then the note text and the three
    // arg-home slots below it.  [final_sp, sp) must lie in ONE writable
    // stack — never a guard, the Tos page, the heap, text, or an
    // unmapped or kernel address.
    let plan = match proc::notes::plan_delivery(
        frame.sp,
        proc::notes::FRAME_SIZE,
        proc::ERRMAX as u64,
        in_text,
        &stacks,
    ) {
        Ok(plan) => plan,
        Err(why) => {
            println!("note: pid {} refused: {}", proc.pid, why.message());
            syscall::exit_tail(&mut proc, why.message().as_bytes());
        }
    };
    // Only now force the plan's stack pages resident; a failure is the
    // same refusal (never an EL1h abort mid-delivery).
    if let Err(fault) =
        fault::ensure_stack_resident(&mut proc, plan.final_sp as usize, plan.window_end as usize)
    {
        println!("note: pid {} refused: {} ({fault})", proc.pid, proc::notes::BAD_STACK);
        syscall::exit_tail(&mut proc, proc::notes::BAD_STACK.as_bytes());
    }

    let proc::notes::NoteFrame { final_sp, nureg, msg_va, window_end, stack } = plan;

    // The three user-memory writes ride a single usermem
    // window over [final_sp, window_end) — the constructor re-runs the
    // fused validate+resident discipline (a no-op second walk here, the
    // explicit checks above carry the kill paths' messages).
    let prev_ureg = proc.note_ureg;
    let mut window = crate::usermem::UserSliceMut::new(&mut proc, final_sp, window_end - final_sp)
        .expect("note window validated + resident above");
    let w = window.as_slice_mut();
    // The live frame's 35 fields into the user nureg (280 bytes).
    let nureg_off = (nureg - final_sp) as usize;
    frame.copy_to_saved(&mut w[nureg_off..nureg_off + UREG_SIZE]);
    // The note bytes at nureg - (8+128): the full ERRMAX buffer
    // (NUL-padded — the handler prints the string).
    let msg_off = (msg_va - final_sp) as usize;
    w[msg_off..msg_off + proc::ERRMAX].copy_from_slice(&buf);
    // The arg homes: [sp+8] = nureg (arg0), [sp+16] = &msg (arg1).
    window.write_u64(8, nureg);
    window.write_u64(16, msg_va);
    // The chain word just below the saved Ureg (between it and the note
    // bytes): the previous saved Ureg, popped by NOTED NCONT/NRSTR.
    window.write_u64((nureg - 8 - final_sp) as usize, prev_ureg);
    frame.x0 = nureg;
    frame.sp = final_sp;
    frame.pc = handler;
    frame.link_register = 0;
    // The donor's up->noteureg: NOTED's restore source, with its exact
    // writable stack band for NOTED's membership check.
    proc.note_ureg = nureg;
    proc.note_stack = Some(stack);
    proc.notified = true;
    // ... and the donor's fpunotify: record the interrupted code's
    // FP/SIMD state; the handler runs on a copy of it (the live
    // registers stay as they are) and NOTED gives this one back.
    proc.note_fpsave = crate::fpu::snapshot(&proc.fpsave);
}

/// The note-pending resume trampoline's Rust half (WINDOWS #70), entered
/// by trap.S's `resume_el0_notes_exec`: that shim has already moved SP
/// from the scheduler stack onto the picked proc's own kernel stack, just
/// below `frame`, so everything here runs where a trap's unwind would —
/// `PROC_TABLE` is released, the proc is current and Running, and IRQs
/// are masked (sched_loop's entry discipline; every other
/// `deliver_notes` call site is likewise IRQ-masked trap context).
///
/// Why the kstack matters: `deliver_notes` can take `PROC_TABLE`, page in
/// the user stack, or kill the process (`exit_tail` swtches back to
/// `sched_context()` from this stack).  None of that may run on the
/// scheduler stack, whose frames belong to `sched_loop`.
///
/// # Safety
///
/// `frame` names the live `TrapFrame` on the calling proc's own kernel
/// stack (at `kstack_top - 288`), which this CPU exclusively owns
/// (`Proc::on_cpu` was taken under `PROC_TABLE` before the lock was
/// released), and the caller abandoned the scheduler stack.
#[unsafe(no_mangle)]
pub(crate) unsafe extern "C" fn resume_el0_with_notes(frame: *mut TrapFrame) -> ! {
    // SAFETY: the caller's contract above — frame is a live, uniquely
    // owned TrapFrame on this CPU's current kstack; no other reference to
    // it exists (the proc is Running here and its kstack token is held).
    let frame = unsafe { &mut *frame };
    // Defensive parity with trap()'s boundaries: only an EL0t-bound frame
    // takes a note (a kernel-context resume never reaches this path —
    // pick_next routes blocked procs through Resume::Switch).
    if frame.psr & 0xF == 0 {
        deliver_notes(frame);
    }
    // SAFETY: frame is the same live kstack frame, still uniquely owned;
    // trap_return reloads the base from this CPU's cur_frame, restores
    // it, and erets into EL0 without returning.  deliver_notes left the
    // frame EL0t-bound (a handler frame, the unchanged frame, or a
    // diverging kill).
    unsafe { trap_return(frame) }
}

/// Where trap() sends a synchronous exception, from ESR_EL1.EC and the
/// interrupted context's SPSR mode bits (M[3:0] = 0 is EL0t).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SyncRoute {
    /// EC 0x15, SVC: syscall::dispatch.
    Syscall,
    /// EC 0x20/0x24, instruction/data abort from EL0: fault::user_fault
    /// (resolves the fault, or kills the process and never returns).
    DemandFault,
    /// Any other EL0-origin exception: named, then the process is killed.
    UserKill,
    /// Anything else (an EL1-origin exception): dump and halt.
    KernelHalt,
}

impl SyncRoute {
    fn of(ec: u8, psr: u64) -> SyncRoute {
        match ec {
            0x15 => SyncRoute::Syscall,
            0x20 | 0x24 => SyncRoute::DemandFault,
            _ if psr & 0xF == 0 => SyncRoute::UserKill,
            _ => SyncRoute::KernelHalt,
        }
    }

    /// The routes that come back to trap() and return to the interrupted
    /// context.  Each is a note boundary when that context is EL0 — the
    /// donor runs notify() at the end of trap() for every user trap
    /// (9front@350266104f sys/src/9/arm64/trap.c), so a note pending when
    /// a demand fault returns is delivered there, not at the next tick or
    /// syscall.
    fn returns(self) -> bool {
        matches!(self, SyncRoute::Syscall | SyncRoute::DemandFault)
    }
}

fn trap(frame: &mut TrapFrame) {
    // ESR_EL1/FAR_EL1 are read LIVE at trap entry and flow as
    // arguments to the dispatchers — never frame fields.  The fault
    // handler receives them as fault::user_fault(frame, esr, far); the IRQ
    // path never needs them.
    let esr = EsrEl1::read();
    let far = FAR_EL1.get();

    let irq = dispatch_irq(frame);
    if irq {
        // An interrupt taken (`#c/sysstat`).
        port::smp::count(port::smp::CpuEvent::Interrupt);
        // Note-delivery boundary (IRQ return path): the tick may
        // have preempted mid-trap — the proc about to return to EL0 is the
        // CURRENT one and its frame is this CPU's PerCpu cur_frame's, not
        // necessarily the frame this entry built.  Deliver ITS pending
        // notes into the frame the tail actually restores (guarded:
        // EL0t-bound only).
        let cf = proc::current_frame();
        if !cf.is_null() {
            // SAFETY: this CPU's PerCpu cur_frame names the live frame on
            // the returning proc's kstack (written by trap.S at entry on
            // this CPU, or by this CPU's locked scheduler swap); read in
            // IRQ-masked trap context on the owning CPU — no cross-CPU
            // access is possible.
            let cf = unsafe { &mut *cf };
            if cf.psr & 0xF == 0 {
                deliver_notes(cf);
            }
        }
        return;
    }

    let route = SyncRoute::of(esr.ec(), frame.psr);
    match route {
        // SVC: the real dispatch.  The WIRE syscall number is R0
        // (frame.x0), args sit at user SP+8 in 8-byte slots, and the result
        // is written back to frame.x0 (aarch64/ABI.md).  Dispatch itself
        // prints `syscall N unimplemented` + returns -1 for numbers outside
        // the measured set + named core — loud, never wedged.  EXITS
        // diverges (parks); every other path returns here and the shared
        // trap_return tail erets back into EL0.
        SyncRoute::Syscall => crate::syscall::dispatch(frame),
        // EC 0x20/0x24: lower-EL instruction/data abort — the demand-paging
        // path.  Returns with the fault resolved and the restore path
        // erets back into EL0; an unresolvable fault kills the process and
        // never returns.
        SyncRoute::DemandFault => fault::user_fault(frame, esr, far),
        SyncRoute::UserKill => {
            // Other EL0-origin sync (EL0t psr) — the donor faultnote shape:
            // name it, then kill the process loudly (a handlerless process
            // dies, never hangs).
            println!(
                "user trap: unhandled ec={:#04x} addr={far:#018x} pc={:#018x}",
                esr.ec(),
                frame.pc
            );
            fault::kill_current_process();
        }
        SyncRoute::KernelHalt => {
            // Every line is an `iprint!` (2026-12-06): this CPU may hold
            // the print lock itself — a fault inside a `print!` — where a
            // `print!` would wait for its own holder and the dump never
            // reach the wire.
            iprintln!("{:#?}", frame);
            // ESR/FAR print from the live trap() locals — outside the
            // frame — so the panic profile's x0..x30 row-count gate is
            // untouched.
            iprintln!("esr_el1: {esr:#?}");
            iprintln!("far_el1: {far:#018x}");
            iprintln!("boot stage={}", port::exportfs::boot_stage());
            iprintln!("Unhandled interrupt");
            // Deterministic clean halt: the full register state is on
            // the console, then the marker, then park in wfi -- a
            // wedge-free stop that doesn't burn the host on a spin.
            // Applies to every platform; raspi's dump path gains the same
            // marker.
            iprintln!("kernel halted");
            // The dump-and-halt parks via the consolidated primitive.
            park_forever()
        }
    }
    // Note-delivery boundary (synchronous return path): the demand pager
    // never switches procs, but syscall dispatch CAN — sys_sleep's yield
    // runs preempt(), and a switch moves this CPU's cur_frame to the NEXT
    // proc mid-dispatch — so the frame to deliver into is THIS CPU's
    // cur_frame (the frame the shared trap tail actually restores), not
    // the entry frame.  Delivering into the entry frame after a switch
    // would write the CURRENT proc's note context (handler pc/sp, the
    // saved-ureg copy, the note bytes) over a proc that is no longer
    // current — and through a UserSliceMut over the WRONG proc's address
    // space besides.  (The IRQ return path above has always reloaded
    // cur_frame for exactly this reason.)  A note can be pending at a
    // fault return when the return to EL0 before the fault skipped the
    // boundary (the sched loop resumes a preempted or new proc with a
    // bare trap_return) or, with more than one CPU, when another CPU
    // posts it during the fault.
    if route.returns() {
        let cf = proc::current_frame();
        if !cf.is_null() {
            // SAFETY: cur_frame names the live frame on the returning
            // proc's kstack — the IRQ path's discipline: written by
            // trap.S at entry on this CPU, or by this CPU's locked
            // scheduler swap; read in IRQ-masked trap context on the
            // owning CPU, so no cross-CPU access is possible.
            let cf = unsafe { &mut *cf };
            if cf.psr & 0xF == 0 {
                deliver_notes(cf);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{SyncRoute, TrapFrame, UREG_SIZE, user_return_psr};

    const EL0T: u64 = 0x8000_0000; // N set, M[3:0] = 0
    const EL1H: u64 = 0x3c5;

    #[test]
    fn every_returning_el0_trap_is_a_note_boundary() {
        // SVC and both lower-EL aborts come back to trap() and return to
        // EL0: each must run the note boundary.
        for (ec, want) in [
            (0x15, SyncRoute::Syscall),
            (0x20, SyncRoute::DemandFault),
            (0x24, SyncRoute::DemandFault),
        ] {
            let r = SyncRoute::of(ec, EL0T);
            assert_eq!(r, want, "ec {ec:#x}");
            assert!(r.returns(), "ec {ec:#x} ({r:?}) must be a note boundary");
        }
    }

    #[test]
    fn diverging_routes_are_not_boundaries() {
        // Other EL0-origin classes kill the process; EL1-origin ones halt.
        for ec in [0x00, 0x07, 0x0e, 0x22, 0x26, 0x2f, 0x3c] {
            assert_eq!(SyncRoute::of(ec, EL0T), SyncRoute::UserKill, "ec {ec:#x}");
            assert_eq!(SyncRoute::of(ec, EL1H), SyncRoute::KernelHalt, "ec {ec:#x}");
        }
        assert!(!SyncRoute::UserKill.returns());
        assert!(!SyncRoute::KernelHalt.returns());
    }

    const DAIF: u64 = 0xF << 6;
    const IL: u64 = 1 << 20;
    const SS: u64 = 1 << 21;
    const SSBS: u64 = 1 << 12;
    const DIT: u64 = 1 << 24;

    #[test]
    fn noted_psr_takes_only_the_condition_flags_from_the_saved_ureg() {
        // Everything privileged a handler could write: DAIF, AArch32,
        // EL1h, IL, SS — none of it may reach SPSR_EL1.
        let hostile = 0xF000_0000 | DAIF | 0x10 | 0x5 | IL | SS;
        assert_eq!(user_return_psr(hostile, 0), 0xF000_0000);
        // The condition flags are the user's: cleared ones stay cleared.
        assert_eq!(user_return_psr(DAIF, 0xF000_0000), 0);
        assert_eq!(user_return_psr(0x6000_0000, 0x9000_0000), 0x6000_0000);
    }

    #[test]
    fn noted_psr_keeps_the_live_frames_other_bits_but_never_a_mask() {
        // Unprivileged PSTATE the process set itself (SSBS, DIT) rides
        // the live frame; even a live frame's mask/mode bits are dropped.
        assert_eq!(user_return_psr(0, SSBS | DIT), SSBS | DIT);
        assert_eq!(user_return_psr(DAIF, SSBS | DAIF | 0x5 | IL | SS), SSBS);
    }

    #[test]
    fn restore_from_saved_rebuilds_the_psr() {
        let mut saved = TrapFrame::zeroed();
        saved.x0 = 0x1234;
        saved.pc = 0x20_0000;
        saved.sp = 0x7fff_f000;
        saved.psr = 0x8000_0000 | DAIF | 0x5 | IL;
        let mut bytes = [0u8; UREG_SIZE];
        saved.copy_to_saved(&mut bytes);

        let mut live = TrapFrame::zeroed();
        live.psr = 0x2000_0000 | SSBS;
        live.restore_from_saved(&bytes);
        assert_eq!(live.x0, 0x1234);
        assert_eq!(live.pc, 0x20_0000);
        assert_eq!(live.sp, 0x7fff_f000);
        assert_eq!(live.psr, 0x8000_0000 | SSBS);
    }
}
