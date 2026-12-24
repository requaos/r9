//! Supervisor trap entry/exit and synchronous/interrupt dispatch.

#[cfg(not(test))]
core::arch::global_asm!(include_str!("trap.S"));

pub const SSTATUS_SIE: u64 = 1 << 1;
pub const SSTATUS_SPIE: u64 = 1 << 5;
pub const SSTATUS_SPP: u64 = 1 << 8;
pub const SSTATUS_FS_SHIFT: u32 = 13;
pub const SSTATUS_FS_MASK: u64 = 3 << SSTATUS_FS_SHIFT;
pub const SSTATUS_SUM: u64 = 1 << 18;

pub const SIE_SSIE: u64 = 1 << 1;
pub const SIE_STIE: u64 = 1 << 5;
pub const SIE_SEIE: u64 = 1 << 9;

pub const SCAUSE_INTERRUPT: u64 = 1 << 63;
pub const SCAUSE_S_SOFT: u64 = 1;
pub const SCAUSE_S_TIMER: u64 = 5;
pub const SCAUSE_S_EXTERNAL: u64 = 9;
pub const SCAUSE_ILLEGAL_INSN: u64 = 2;
pub const SCAUSE_ECALL_U: u64 = 8;
pub const SCAUSE_ECALL_S: u64 = 9;
pub const NCONT: u64 = 0;
pub const NDFLT: u64 = 1;
pub const NRSTR: u64 = 2;
pub const NSAVE: u64 = 3;

/// Frame layout shared with trap.S: 32 GPR slots (x0..x31), then the
/// supervisor CSRs.  Total size 288 bytes (16-byte aligned).
#[derive(Clone, Copy)]
#[repr(C, align(16))]
pub struct TrapFrame {
    pub regs: [u64; 32],
    pub sepc: u64,
    pub sstatus: u64,
    pub scause: u64,
    pub stval: u64,
}

const _: () = assert!(core::mem::size_of::<TrapFrame>() == 288);
const _: () = assert!(core::mem::offset_of!(TrapFrame, sepc) == 256);
const _: () = assert!(core::mem::offset_of!(TrapFrame, sstatus) == 264);
const _: () = assert!(core::mem::offset_of!(TrapFrame, scause) == 272);
const _: () = assert!(core::mem::offset_of!(TrapFrame, stval) == 280);

pub const REG_RA: usize = 1;
pub const REG_SP: usize = 2;
pub const REG_TP: usize = 4;
pub const REG_A0: usize = 10;
pub const REG_A7: usize = 17;

impl TrapFrame {
    pub const fn zero() -> TrapFrame {
        TrapFrame { regs: [0; 32], sepc: 0, sstatus: 0, scause: 0, stval: 0 }
    }

    pub fn a0(&self) -> u64 {
        self.regs[REG_A0]
    }

    pub fn set_a0(&mut self, v: u64) {
        self.regs[REG_A0] = v;
    }

    pub fn a1(&self) -> u64 {
        self.regs[11]
    }

    pub fn a2(&self) -> u64 {
        self.regs[12]
    }

    pub fn syscall_nr(&self) -> u64 {
        self.regs[REG_A7]
    }

    pub fn syscall_arg(&self, n: usize) -> u64 {
        self.regs[REG_A0 + n]
    }

    pub fn set_syscall_ret(&mut self, v: i64) {
        self.regs[REG_A0] = v as u64;
    }

    pub fn from_user(&self) -> bool {
        self.sstatus & SSTATUS_SPP == 0
    }

    pub fn set_from_user(&mut self) {
        self.sstatus &= !SSTATUS_SPP;
    }

    pub fn set_from_kernel(&mut self) {
        self.sstatus |= SSTATUS_SPP;
    }

    pub fn sp(&self) -> u64 {
        self.regs[REG_SP]
    }

    pub fn set_sp(&mut self, v: u64) {
        self.regs[REG_SP] = v;
    }

    pub fn set_pc(&mut self, v: u64) {
        self.sepc = v;
    }

    /// Standard user-entry sstatus: SPP=U, SPIE=1 (SIE comes back on sret),
    /// FS=Initial when the FPU is present.  SUM is kept set so S-mode
    /// syscall and fault handlers can access validated user pages directly.
    pub fn seed_user_sstatus(fp_present: bool) -> u64 {
        let mut s = SSTATUS_SPIE | SSTATUS_SUM;
        if fp_present {
            s |= 1 << SSTATUS_FS_SHIFT;
        }
        s
    }
}

#[cfg(not(test))]
unsafe extern "C" {
    /// Shared restore tail in trap.S: expects sp = frame base, restores
    /// CSRs/GPRs and sret.  The scheduler enters a new proc with this.
    fn trap_restore();
}

pub fn trap_restore_entry() -> u64 {
    #[cfg(not(test))]
    {
        // SAFETY: the linker symbol address of trap.S's restore tail is a
        // valid kernel code address for a fresh proc's Context.ra.
        trap_restore as *const () as u64
    }
    #[cfg(test)]
    {
        0
    }
}

/// Install stvec and clear sscratch (kernel-mode contract).
pub fn init() {
    #[cfg(all(not(test), target_arch = "riscv64"))]
    // SAFETY: stvec is set to trap.S's aligned direct-mode entry and
    // sscratch zero is the kernel-mode invariant.
    unsafe {
        core::arch::asm!(
            "la t0, trap_entry",
            "csrw stvec, t0",
            "csrw sscratch, zero",
            "li t0, 1 << 18", // SSTATUS.SUM: S-mode may read/write U pages
            "csrs sstatus, t0",
            out("t0") _,
            options(nostack),
        );
    }
}

pub fn unmask_irq() {
    #[cfg(all(not(test), target_arch = "riscv64"))]
    // SAFETY: setting sstatus.SIE enables supervisor interrupts after all
    // handlers have been armed.
    unsafe {
        core::arch::asm!("csrsi sstatus, 2", options(nostack));
    }
}

pub fn mask_irq() {
    #[cfg(all(not(test), target_arch = "riscv64"))]
    // SAFETY: clearing sstatus.SIE masks supervisor interrupts.
    unsafe {
        core::arch::asm!("csrci sstatus, 2", options(nostack));
    }
}

pub fn enable_irq_source(bits: u64) {
    #[cfg(all(not(test), target_arch = "riscv64"))]
    // SAFETY: sie bits select delegated interrupt sources; the caller has
    // installed the matching trap handlers.
    unsafe {
        core::arch::asm!("csrs sie, {bits}", bits = in(reg) bits, options(nostack));
    }
    #[cfg(not(all(not(test), target_arch = "riscv64")))]
    let _ = bits;
}

pub fn idle_wait() {
    port::smp::enter_idle();
    #[cfg(all(not(test), target_arch = "riscv64"))]
    // SAFETY: an interrupt-enabled wfi window; IRQs are masked again on
    // return, the standard idle sequence.
    unsafe {
        core::arch::asm!("csrsi sstatus, 2", "wfi", "csrci sstatus, 2", options(nostack));
    }
    port::smp::exit_idle();
}

pub fn park_forever() -> ! {
    loop {
        #[cfg(all(not(test), target_arch = "riscv64"))]
        // SAFETY: wfi parks the hart with interrupts masked.
        unsafe {
            core::arch::asm!("wfi", options(nostack));
        }
    }
}

/// C entry from trap.S.  The pointer names the frame built on the current
/// kernel stack; it stays live for the whole call.
#[unsafe(no_mangle)]
pub extern "C" fn trap_rust(frame: *mut TrapFrame) {
    // SAFETY: trap.S passes the live TrapFrame on this hart's kernel stack.
    let frame = unsafe { &mut *frame };
    let scause = frame.scause;
    let interrupt = scause & SCAUSE_INTERRUPT != 0;
    let code = scause & !SCAUSE_INTERRUPT;

    if interrupt {
        match code {
            SCAUSE_S_SOFT => {
                crate::smp::clear_software_interrupt();
                port::smp::service_shootdown_ipi();
                crate::smp::note_software_ipi();
            }
            SCAUSE_S_TIMER => {
                crate::timer::handle_interrupt();
                crate::proc::request_resched();
            }
            SCAUSE_S_EXTERNAL => {
                port::console::enter_interrupt();
                crate::platform::handle_external_irq();
                port::console::leave_interrupt();
            }
            _ => {
                port::iprintln!("trap: unhandled interrupt cause={code}");
            }
        }
        crate::proc::maybe_preempt(frame);
        return;
    }

    match code {
        SCAUSE_ECALL_U | SCAUSE_ECALL_S => {
            crate::syscall::dispatch(frame);
        }
        SCAUSE_ILLEGAL_INSN => {
            if crate::fpu::handle_illegal_vector_trap(frame) {
                return;
            }
            fault(frame, code);
        }
        12 | 13 | 15 => {
            if frame.from_user() && crate::proc::handle_page_fault(frame, code) {
                crate::proc::maybe_preempt(frame);
                return;
            }
            fault(frame, code);
        }
        _ => fault(frame, code),
    }
    crate::proc::maybe_preempt(frame);
}

fn fault(frame: &mut TrapFrame, code: u64) -> ! {
    let from_user = frame.from_user();
    port::iprintln!(
        "trap: {} fault cause={} sepc={:#x} stval={:#x} sp={:#x} from={}",
        if from_user { "user" } else { "kernel" },
        code,
        frame.sepc,
        frame.stval,
        frame.sp(),
        if from_user { "U" } else { "S" }
    );
    if from_user && crate::proc::has_current() {
        crate::proc::fault_exit(frame, code as i64)
    }
    crate::trap::park_forever()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trap_frame_layout_matches_asm() {
        assert_eq!(core::mem::size_of::<TrapFrame>(), 288);
        assert_eq!(core::mem::offset_of!(TrapFrame, sepc), 256);
        assert_eq!(core::mem::offset_of!(TrapFrame, sstatus), 264);
        assert_eq!(core::mem::offset_of!(TrapFrame, scause), 272);
        assert_eq!(core::mem::offset_of!(TrapFrame, stval), 280);
    }

    #[test]
    fn accessors_and_user_mode_bits() {
        let mut f = TrapFrame::zero();
        f.regs[REG_A7] = 19;
        f.regs[REG_A0] = 0x10;
        f.regs[REG_A0 + 2] = 0x30;
        assert_eq!(f.syscall_nr(), 19);
        assert_eq!(f.syscall_arg(0), 0x10);
        assert_eq!(f.syscall_arg(2), 0x30);
        f.set_syscall_ret(-1);
        assert_eq!(f.a0(), u64::MAX);
        f.set_from_user();
        assert!(f.from_user());
        assert_eq!(f.sstatus & SSTATUS_SPP, 0);
        f.set_from_kernel();
        assert!(!f.from_user());
        assert!(f.sstatus & SSTATUS_SPP != 0);
        let s = TrapFrame::seed_user_sstatus(true);
        assert_eq!(s & SSTATUS_SPP, 0);
        assert_eq!(s & SSTATUS_SPIE, SSTATUS_SPIE);
        assert_eq(s & SSTATUS_FS_MASK, 1 << SSTATUS_FS_SHIFT);
    }

    fn assert_eq(a: u64, b: u64) {
        assert_eq!(a, b);
    }
}
