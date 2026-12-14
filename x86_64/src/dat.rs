pub use crate::seg::{Gdt, Idt, Tss};

use core::cell::SyncUnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64};

use bitstruct::bitstruct;
use zerocopy::FromZeros;

pub const KCPUZERO: usize = 0xffff_ff00_0000_0000;
pub const KMACH: usize = KCPUZERO + 0x0010_0000;

// Slot indices into the 184-byte Ureg (the D-01 frozen layout):
// the 15 GP qwords occupy slots 0-14, the packed u16 segment
// quartet shares slot 15 (one qword at byte 120), and `type`
// sits at slot 16 (byte 128) with cs at slot 19 (byte 152).
pub const UREG_TRAPNO_OFFSET: usize = 16 * core::mem::size_of::<u64>();
pub const UREG_CS_OFFSET: usize = 19 * core::mem::size_of::<u64>();

// The SYSCALL entry asm's remaining slot offsets (trap.rs, 14-02) —
// computed from the struct like the two above, so the asm's literals
// are witnessed against the layout itself, not a restated number.
pub const UREG_BP_OFFSET: usize = core::mem::offset_of!(Ureg, bp);
pub const UREG_DS_OFFSET: usize = core::mem::offset_of!(Ureg, ds);
pub const UREG_SP_OFFSET: usize = core::mem::offset_of!(Ureg, sp);

/// The user register and trap frame structure.
///
/// This stores both user state during system calls, and
/// and trap frames for any kind of interrupt, exception,
/// or fault.
///
/// Phase 14 D-01: this layout is byte-verbatim Harvey's
/// `amd64/include/ureg.h` (published as `amd64/ABI.md`) —
/// 184 bytes, no translation anywhere, so the same 6.outs
/// run on both the 9k and r9 kernels.  Drift between this
/// struct and the header is a build failure (the const
/// asserts below plus the xtask ureg-check), never a
/// runtime mystery.
///
/// Warning: The format of this structure is (necessarily)
/// known to assembly language.  Caveat emptor.
#[derive(Clone, Debug)]
#[repr(C)]
pub struct Ureg {
    // Pushed by software.  ax/bp/sp are pub(crate) — the SYSCALL wire
    // slots the dispatch reads/writes (result in ax, the number in bp,
    // the argument block at sp+8 — amd64/ABI.md's contract).
    pub(crate) ax: u64,
    bx: u64,
    cx: u64,
    dx: u64,
    si: u64,
    di: u64,
    pub(crate) bp: u64,
    r8: u64,
    r9: u64,
    r10: u64,
    r11: u64,
    r12: u64,
    r13: u64,
    r14: u64,
    r15: u64,

    // The x86 segmentation registers.  Aside from %fs and
    // %gs these are effectively unused in long mode, but
    // they exist, so we save and restore them (some kernels
    // do this, some do not; %fs and %gs are special).
    //
    // ureg.h declares them u16, packed into ONE qword at
    // offset 120 — ds@120, es@122, fs@124, gs@126 — with
    // no padding before `type` (120+8 == 128).
    ds: u16,
    es: u16,
    fs: u16,
    gs: u16,

    // ureg.h names this field `type`; it carries the trap
    // vector (the stub-encoded return address on the IDT
    // path).  `type` is a Rust keyword, so the field is
    // `type_` here — the ABI table uses the header's name.
    type_: u64,

    // Sometimes pushed by hardware.
    pub ecode: u64,

    // Pushed by hardware.  pc/cs/flags/ss are pub(crate) for the note
    // machinery (the handler redirect rewrites pc; the post-restore
    // privilege force rewrites cs/ss/flags — syscall.rs's
    // force_user_return).
    pub pc: u64,
    pub(crate) cs: u64,
    pub(crate) flags: u64,
    pub(crate) sp: u64,
    pub(crate) ss: u64,
}

// Pinned byte offsets from Harvey's amd64/include/ureg.h, the
// D-01 frozen source of truth (published as amd64/ABI.md).
// Always on — any layout drift fails `cargo build`, no Harvey checkout
// needed (the xtask ureg-check covers the header itself).
const _: () = assert!(core::mem::offset_of!(Ureg, ax) == 0);
const _: () = assert!(core::mem::offset_of!(Ureg, bp) == 48);
const _: () = assert!(core::mem::offset_of!(Ureg, r15) == 112);
const _: () = assert!(core::mem::offset_of!(Ureg, ds) == 120);
const _: () = assert!(core::mem::offset_of!(Ureg, es) == 122);
const _: () = assert!(core::mem::offset_of!(Ureg, fs) == 124);
const _: () = assert!(core::mem::offset_of!(Ureg, gs) == 126);
const _: () = assert!(core::mem::offset_of!(Ureg, type_) == 128);
const _: () = assert!(core::mem::offset_of!(Ureg, ecode) == 136);
const _: () = assert!(core::mem::offset_of!(Ureg, pc) == 144);
const _: () = assert!(core::mem::offset_of!(Ureg, cs) == 152);
const _: () = assert!(core::mem::offset_of!(Ureg, flags) == 160);
const _: () = assert!(core::mem::offset_of!(Ureg, sp) == 168);
const _: () = assert!(core::mem::offset_of!(Ureg, ss) == 176);
const _: () = assert!(core::mem::size_of::<Ureg>() == 184);

impl Ureg {
    /// The all-zero frame (the aarch64 TrapFrame::zeroed idiom — the
    /// exec seed's starting state before the entry fields are planted).
    pub const fn zeroed() -> Ureg {
        Ureg {
            ax: 0,
            bx: 0,
            cx: 0,
            dx: 0,
            si: 0,
            di: 0,
            bp: 0,
            r8: 0,
            r9: 0,
            r10: 0,
            r11: 0,
            r12: 0,
            r13: 0,
            r14: 0,
            r15: 0,
            ds: 0,
            es: 0,
            fs: 0,
            gs: 0,
            type_: 0,
            ecode: 0,
            pc: 0,
            cs: 0,
            flags: 0,
            sp: 0,
            ss: 0,
        }
    }

    /// Seed the exec entry state — the 9k donor's sysexecregs (k10
    /// syscall.c: `ureg->sp`, `ureg->ip`, `ureg->type = 64` — the
    /// "fiction for acid"; the returned Tos address rides ax — the
    /// exec-return contract: the donor's sysexecregs RETURNS the Tos
    /// pointer and syscallreturn writes ar0.p into AX, and main9.s
    /// stores exactly that AX into _tos.  The 14-03 seed planted it in
    /// bp instead (a mis-reading of RARG: bp is 6c's FIRST-ARG
    /// register, and main9 reads AX, not bp) — invisible until the
    /// 14-06 chain, whose boot(8) main (6l fuses a main9 prologue:
    /// `mov %rax, _tos` at the entry) deref'd a zero _tos in
    /// malloc's plock and fault-killed at addr 0x40.  bp stays zero —
    /// the fused/main9 prologue reloads argc from the stack, and the
    /// exec syscall path lands the same tos in ax via the dispatch
    /// result writeback (sys_exec returns exec_replace's tos_va).
    /// Plus the ring-3 context fields 14-02's touser/syscallreturn
    /// consume on entry: the flat user selectors (cs/ss =
    /// utext/udata|RPL3, the packed quartet = udata|RPL3) and flags =
    /// If — the user enters with IF=1, the unmask-at-handoff
    /// discipline.  Everything else stays zeroed.
    pub fn seed_exec_entry(&mut self, tos_va: u64, user_sp: u64, entry: u64) {
        const IF: u64 = 0x200; // If — touser's R11 plant
        self.ax = tos_va;
        self.sp = user_sp;
        self.pc = entry;
        self.flags = IF;
        self.cs = crate::trap::USER_TEXT_SEL as u64;
        self.ss = crate::trap::USER_DATA_SEL as u64;
        self.ds = crate::trap::USER_DATA_SEL;
        self.es = crate::trap::USER_DATA_SEL;
        self.fs = crate::trap::USER_DATA_SEL;
        self.gs = crate::trap::USER_DATA_SEL;
        self.type_ = 64;
    }

    /// The note-delivery frame push: the live frame's whole 184 bytes
    /// (the ABI sizeof — on amd64 the kernel frame IS the wire frame,
    /// no stride mismatch like aarch64's 280-vs-288) into the
    /// validated, resident user window.  Homed on the frame's own
    /// module so callers carry no frame-reinterpretation unsafe.
    pub(crate) fn copy_to_saved(&self, dst: &mut [u8]) {
        assert_eq!(dst.len(), core::mem::size_of::<Ureg>(), "saved ureg size");
        // SAFETY: self is a live Ureg; exactly 184 bytes are read;
        // dst is validated + resident (usermem's constructor
        // invariant).  Overlap is impossible (src kernel, dst user).
        unsafe {
            core::ptr::copy_nonoverlapping(
                self as *const Ureg as *const u8,
                dst.as_mut_ptr(),
                core::mem::size_of::<Ureg>(),
            );
        }
    }

    /// NOTED's NCONT/NRSTR restore: overwrite the live frame with the
    /// saved Ureg's 184 bytes — the whole frame, since the sizes agree
    /// on amd64.
    pub(crate) fn restore_from_saved(&mut self, src: &[u8]) {
        assert_eq!(src.len(), core::mem::size_of::<Ureg>(), "saved ureg size");
        // SAFETY: self is a live Ureg; the copy writes exactly 184
        // bytes inside it; src is validated + resident and read for
        // exactly its length.  Overlap is impossible.
        unsafe {
            core::ptr::copy_nonoverlapping(
                src.as_ptr(),
                self as *mut Ureg as *mut u8,
                core::mem::size_of::<Ureg>(),
            );
        }
    }

    /// Force the restored return state to user privilege — the amd64
    /// side of aarch64's user_return_psr.  The saved frame crosses from
    /// USER-WRITABLE memory (the notejmp contract lets a handler edit
    /// it), and NOTED leaves through IRETQ, which loads CS, SS and
    /// RFLAGS from it: force the flat user selectors, clear IOPL (an
    /// IRETQ from CPL0 would grant the user I/O privilege), and set IF
    /// (the unmask-at-handoff discipline).  The other bits a handler can
    /// write — TF, DF, NT, AC, RF, ID — are the user's own flags (a CPL3
    /// POPFQ sets them as well) and stay: they act in ring 3 only,
    /// because every way back into the kernel clears the ones it cannot
    /// run with (SYSCALL through IA32_FMASK, cpu::fmask; the interrupt
    /// gates TF and NT, intrcommon DF), and IRETQ's NT check reads the
    /// kernel's live RFLAGS, never this image.  VM, VIF and VIP are inert
    /// in IA-32e mode without CR4.VME/PVI.
    pub(crate) const fn is_canonical_va(va: u64) -> bool {
        let top = (va as i64) >> 47;
        top == 0 || top == -1
    }

    pub(crate) const fn is_canonical_user_va(va: u64) -> bool {
        (va >> 47) == 0
    }

    const fn sanitize_user_data_sel(sel: u16) -> u16 {
        if sel == 0 || sel == crate::trap::USER_DATA_SEL {
            sel
        } else {
            crate::trap::USER_DATA_SEL
        }
    }

    pub(crate) fn force_user_return(&mut self) {
        const IF: u64 = 0x200;
        const IOPL: u64 = 3 << 12;
        self.ds = Self::sanitize_user_data_sel(self.ds);
        self.es = Self::sanitize_user_data_sel(self.es);
        self.fs = Self::sanitize_user_data_sel(self.fs);
        self.gs = Self::sanitize_user_data_sel(self.gs);
        self.cs = crate::trap::USER_TEXT_SEL as u64;
        self.ss = crate::trap::USER_DATA_SEL as u64;
        self.flags = (self.flags & !IOPL) | IF;
        if !Self::is_canonical_va(self.pc) {
            self.pc = 0xffff_8000_0000_0000;
        }
    }
}

/// A structured representation of a trap, as derived
/// from a trap number.
#[derive(Clone, Copy, Debug)]
#[repr(u8)]
pub enum Trap {
    DE,
    DB,
    NMI,
    BP,
    OF,
    BR,
    UD,
    NM,
    DF,
    CoSegOvr,
    TS,
    NP,
    SS,
    GP,
    PF,
    Res15,
    MF,
    AC,
    MC,
    XM,
    VE,
    CP,
    #[allow(unused)]
    Reserved(u8),
    #[allow(unused)] // XXX: remove soon.
    Intr(u8),
}

impl From<u8> for Trap {
    fn from(trapno: u8) -> Trap {
        match trapno {
            0 => Trap::DE,
            1 => Trap::DB,
            2 => Trap::NMI,
            3 => Trap::BP,
            4 => Trap::OF,
            5 => Trap::BR,
            6 => Trap::UD,
            7 => Trap::NM,
            8 => Trap::DF,
            9 => Trap::CoSegOvr,
            10 => Trap::TS,
            11 => Trap::NP,
            12 => Trap::SS,
            13 => Trap::GP,
            14 => Trap::PF,
            15 => Trap::Res15,
            16 => Trap::MF,
            17 => Trap::AC,
            18 => Trap::MC,
            19 => Trap::XM,
            20 => Trap::VE,
            21 => Trap::CP,
            22..=31 => Trap::Reserved(trapno),
            _ => Trap::Intr(trapno),
        }
    }
}

/// A label is a place where we can `swtch` to.
///
/// This is essentially a structured representation
/// of the ABI-defined callee-saved general purpose
/// registers.
///
/// Floating-point state is maintained separately.
#[derive(Clone, Debug, Default, FromZeros)]
#[repr(C)]
pub struct Label {
    pub pc: u64,
    pub sp: u64,
    pub fp: u64,
    /// The remaining callee-saved registers — pub(crate): the swtch
    /// module's naked asm addresses these slots and witnesses the
    /// offsets against the struct (swtch.rs's const asserts).
    pub(crate) rbx: u64,
    pub(crate) r12: u64,
    pub(crate) r13: u64,
    pub(crate) r14: u64,
    pub(crate) r15: u64,
}

impl Label {
    pub const fn new() -> Label {
        Label { pc: 0, sp: 0, fp: 0, rbx: 0, r12: 0, r13: 0, r14: 0, r15: 0 }
    }
}

/// The machine structure, which describes a CPU.
///
/// The per-CPU identity block comes FIRST (SMP-02): `me` MUST sit at
/// offset 0 — every kernel CPU's IA32_GS_BASE names its own Mach, so
/// `%gs:0` reads the self-pointer word and mach_ptr()/this_mach()
/// resolve the calling CPU's Mach.  The CPU identity (cpu_id/apic_id),
/// the online flag the BSP polls during INIT-SIPI-SIPI bring-up, the
/// shootdown flag, and the trap/scheduler slots (cur_frame/
/// current_proc/sched_context/sched_seeded — proc.rs's single-CPU
/// statics migrate to these in 05-12; 05-24 adds the kstack-ownership
/// triple: cur_kstack/sched_from/moribund_reap) ride beside it, before
/// the stacks.
///
/// The small stacks, for specific exceptions, come next.  These have
/// guard pages immediately _after_ their data areas, which serve as
/// guards for the subsequent data.  Since the Mach is mapped in a
/// per-CPU portion of virtual address space that is offset from a
/// 2MiB boundary, we know that the first stack is de facto guarded.
///
/// The main kstack for the scheduler comes next, and occupies
/// 64KiB.  It is guarded by the NMI stack's guard page.
///
/// Next, we have the smaller Mach data itself; this includes the
/// space required for the structures used in the pseudo-recursive
/// page table implementation.
///
/// Warning: the layout of this structure is known to assembly
/// language (l.S's stack-top arithmetic, the trap entry's gs-relative
/// scratch/rsp0 reads) — every consumer computes offsets from the
/// struct, never hand-pinned numbers; the const asserts below pin the
/// two offsets the boot contract cares about.
///
/// No `FromZeros` derive: `SyncUnsafeCell` does not implement it, and
/// no caller needs the bound — the BSP's Mach is l.S-zeroed memory
/// initialized by `Mach::init`, and an AP's Mach comes from
/// `alloc_zeroed` (every field is zero-valid by construction: atomics,
/// raw pointers, and integer arrays) plus `init_ap_identity`.
#[repr(C, align(65536))]
pub struct Mach {
    /// %gs:0 — the per-CPU self-reference word (SMP-02).  Every kernel
    /// Mach VA is a canonical kernel-half address (bit 63 set — the
    /// intrspecial sign test's truth); mach_ptr() reads this word
    /// (`mov %gs:0`) to name the calling CPU's Mach.
    me: u64,
    /// This CPU's logical index (0..MAX_CPUS).
    pub(crate) cpu_id: u32,
    /// This CPU's LAPIC/x2APIC ID (the ICR destination name).
    pub(crate) apic_id: u32,
    /// This CPU completed bring-up (the BSP polls it in start_aps; the
    /// AP sets it in ap_main).
    pub(crate) online: AtomicBool,
    /// The AP has reached `ap_main` (set first thing there).  The BSP's
    /// INIT-SIPI-SIPI retry keys on this: a second SIPI is only safe
    /// BEFORE the AP starts executing -- delivered to an AP already in
    /// long mode it restarts it at the real-mode vector with paging on
    /// and triple-faults the machine (observed under KVM, where the AP
    /// reaches ap_main well inside the SDM's 200 us retry window).
    pub(crate) started: AtomicBool,
    /// A TLB shootdown request is pending for this CPU (SMP-07).
    pub(crate) pending_shootdown: AtomicBool,
    /// The live trap frame record (05-12 migrates proc.rs's CURFRAME
    /// static here).
    pub(crate) cur_frame: AtomicU64,
    /// The proc currently running on this CPU, null when none (05-12
    /// migrates proc.rs's CURRENT_PROC here).
    pub(crate) current_proc: AtomicPtr<crate::proc::Proc>,
    /// This CPU's scheduler context (the sched_loop swtch target; 05-12
    /// migrates proc.rs's SCHED_CONTEXT here).
    pub(crate) sched_context: SyncUnsafeCell<Label>,
    /// Whether sched_context has been seeded (05-12's SCHED_SEEDED).
    pub(crate) sched_seeded: AtomicBool,
    /// This CPU's one-way park slot (05-12's BOOT_CTX): the boot/AP
    /// context swtch'es OUT of it into the seeded scheduler context and
    /// never resumes — the save is write-once, never read.
    pub(crate) park_context: SyncUnsafeCell<Label>,
    /// The kstack-ownership record (05-24, the aarch64
    /// `PerCpu.cur_kstack` port): the identity (top page PA — chosen so
    /// it never depends on how stacks are mapped) of the proc kstack
    /// this CPU currently owns — written beside every TSS rsp0 re-point
    /// in the switch paths (activate_first/pick_next), cleared by this
    /// CPU's sched-loop `release_left_proc` when the CPU leaves the
    /// proc's kstack.  pick_next's debug tripwire reads it cross-CPU to
    /// prove no two CPUs name one proc's kstack; the TSS rsp0 itself
    /// can never serve (it is not retracted on the park into the
    /// scheduler, so it would stale-name a released proc).  0 = this
    /// CPU owns no proc kstack.
    pub(crate) cur_kstack: AtomicU64,
    /// The pid `pick_next`'s `sched: switch` marker reports as the
    /// switch source (05-24, the aarch64 `PerCpu.sched_from` port):
    /// `release_left_proc` (the sched loop's publish step) stores the
    /// preempted proc's pid here when it re-enqueues it; pick_next
    /// consumes it for the one marker line.  Owned by this CPU (written
    /// and swapped only from its own sched loop, IRQ-masked).  0 = no
    /// pending preemption.
    pub(crate) sched_from: AtomicU64,
    /// Deferred reap slot (05-24, the aarch64 05-22 `PerCpu.moribund_reap`
    /// port): an exiting proc's PML4 PA + kstack PAs + kstack table PAs
    /// sit here from exit_tail (`defer_root_kstack_reap`) until THIS
    /// CPU's sched loop frees them after the moribund hand-off swtch.
    /// The exit path's old "nothing allocates until the hand-off"
    /// invariant was single-CPU: with a sibling allocating concurrently,
    /// a kstack page freed at exit can be re-handed-out and written
    /// while this CPU still runs on it up to the swtch (and CR3 still
    /// names the dead PML4 until the next pick).  Owned by this CPU:
    /// written in exit_tail and drained in sched_loop, both IRQ-masked
    /// contexts on the owning CPU.
    pub(crate) moribund_reap: SyncUnsafeCell<Option<crate::proc::MoribundReap>>,

    pub debug_stack: ExStack, // Stack for debug exceptions
    pub bp_stack: ExStack,    // Stack for breakpoint exceptions
    pub df_stack: ExStack,    // Stack for double faults
    pub nmi_stack: ExStack,   // Stack for NMIs
    pub zero: Page,           // Mapped to (per-node) read-only zeroed page
    pub stack: KStack,        // Kernel stack for scheduler

    scratch: usize,           // A scratch word used on entry to kernel
    splpc: usize,             // PC of last caller to ` k`.  Cleared by `spllo`.

    cpuhz: u64,

    // Various stats that the kernel keeps track of
    ticks: u64,
    tlbfaults: u64,
    ulbpurges: u64,
    pfaults: u64,
    syscalls: u64,
    mmuflushes: u64,

    sched: Label,

    /// This CPU's FP bookkeeping (fpu.rs's CpuFp: the owner of the live
    /// FPU/SSE registers, the open kernel-SIMD section) — per CPU because
    /// each CPU has its own register file.
    pub(crate) fpu: crate::fpu::CpuFp,

    // All preceding data after the stack fits within a single 4KiB page.
    // Paging structures that follow are sized in page multiples and aligned.
    pml4: PTable,  // PML4 root page table for this Mach
    pml3: PTable,  // PML3 for rec 512GiB (root of all subtrees)
    pml2: PTable,  // PML2 for rec 1GiB
    pml1: PTable,  // PML1 for rec 2MiB (PML4 and all PML3s)
    mpml3: PTable, // PML3 for mapping region
    mpml2: PTable, // PML2 for mapping region
    mpml1: PTable, // PML1 for mapping region

    // Architecturally defined data.
    pub tss: Tss, // Truly per-CPU
    pub idt: Idt, // Mapped to per-node IDT
    pub gdt: Gdt, // Mapped to per-CPU GDT; padded to 64k with zeros
}
// The SMP-02 self-pointer contract is compile-time-pinned: a layout
// drift fails the build, never a silent %gs:0 read of the wrong word
// (T-05-20's class).
const _: () = assert!(core::mem::offset_of!(Mach, me) == 0);
static_assertions::const_assert_eq!(core::mem::offset_of!(Mach, pml4), 65536 * 2 + 4096);
static_assertions::const_assert_eq!(core::mem::offset_of!(Mach, stack), 65536);

/// The byte offset of the Mach's entry scratch word — the SYSCALL
/// entry's user-sp stash (the field's documented purpose: "a scratch
/// word used on entry to kernel"; the 14-02 entry asm addresses it
/// gs-relative, and the field is private, so the computed offset is
/// exported instead of the pin).
pub(crate) const MACH_SCRATCH_OFFSET: usize = core::mem::offset_of!(Mach, scratch);

impl Mach {
    pub unsafe fn init(&mut self) {
        use crate::trap;
        self.me = self as *mut Mach as u64;
        // The FP bookkeeping starts empty (no owner, no section) before
        // any FP hook can run; written whole, never read first (the Mach
        // page's prior contents are not assumed).
        // SAFETY: `fpu` is a field of this exclusively borrowed Mach.
        unsafe { core::ptr::write(&mut self.fpu, crate::fpu::CpuFp::new()) };
        // The deferred moribund reap slot starts empty (05-24).  Written
        // whole, never read first: an Option's zeroed-bytes encoding is
        // not a contract this struct relies on (the l.S-zeroed BSS /
        // alloc_zeroed AP blocks make the atomics fine, but the Option
        // gets the explicit write the same way `fpu` does).
        // SAFETY: `moribund_reap` is a field of this exclusively
        // borrowed Mach.
        unsafe {
            core::ptr::write(&mut self.moribund_reap, SyncUnsafeCell::new(None));
        }
        self.tss.init(&mut [
            (0, &mut self.stack),
            (trap::NMI_TRAPNO, &mut self.nmi_stack),
            (trap::DEBUG_TRAPNO, &mut self.debug_stack),
            (trap::BREAKPOINT_TRAPNO, &mut self.bp_stack),
            (trap::DOUBLE_FAULT_TRAPNO, &mut self.df_stack),
        ]);
        // SAFETY: self is the exclusively borrowed Mach (the &mut self
        // receiver of this unsafe fn), so gdt/idt/tss name valid,
        // aligned, live tables for the Mach's whole lifetime; init()
        // above has populated all three, and lgdt/lidt/ltr are CPL 0
        // instructions whose own contracts require exactly the
        // architecturally valid tables they are handed here.
        unsafe {
            self.gdt.load();
            self.idt.load();
            self.tss.load();
        }
    }

    /// Initialize a freshly zeroed AP Mach's identity words (SMP-01):
    /// the %gs:0 self-pointer and the CPU identity (smp.rs's start_aps
    /// writes them before the mailbox publish, so the AP lands with its
    /// own Mach already named).  `online` stays clear until the AP's own
    /// bring-up tail sets it (the handshake the BSP polls).
    pub(crate) fn init_ap_identity(&mut self, cpu_id: u32, apic_id: u32) {
        self.me = self as *mut Mach as u64;
        self.cpu_id = cpu_id;
        self.apic_id = apic_id;
    }
}

/// The calling CPU's Mach pointer, read through %gs:0 (SMP-02): the
/// Mach's `me` word (offset 0) is the self-pointer that every kernel
/// CPU's IA32_GS_BASE resolves through.
///
/// # Safety contract
///
/// Every kernel CPU initializes `IA32_GS_BASE = &mach` with
/// `mach.me = &mach` before any trap or Rust entry — l.S's `warp64`
/// (plus main's `arm_syscall_entry`) on the BSP, the SIPI trampoline's
/// mailbox + `ap_main` on secondaries.  The register never changes on a
/// given CPU afterwards (trap/syscall entries swap it to the user base
/// and back across ring transitions only).  A call before that arming
/// is a boot-order bug.
#[inline]
pub fn mach_ptr() -> *const Mach {
    let ptr: usize;
    // SAFETY: the contract above — %gs:0 holds this CPU's live Mach
    // self-pointer whenever kernel Rust runs.  The asm reads one word
    // of memory (no `nomem` claim: the compiler must not cache or
    // reorder the read across entry/exit asm boundaries); nothing is
    // written, no flags change.
    unsafe {
        core::arch::asm!(
            "movq %gs:0, {ptr}",
            ptr = out(reg) ptr,
            options(att_syntax, nostack, preserves_flags),
        );
    }
    ptr as *const Mach
}

/// The calling CPU's Mach as a shared reference — [`mach_ptr`]'s
/// contract, borrowed (SMP-02).  Shared reads are sound because the
/// post-bring-up mutable fields are atomics or SyncUnsafeCell with
/// their own disciplines.
pub fn this_mach() -> &'static Mach {
    // SAFETY: mach_ptr's contract — the pointer names this CPU's live,
    // aligned Mach for the kernel's lifetime.
    unsafe { &*mach_ptr() }
}

#[repr(u8)]
pub enum MachMode {
    Kernel,
    Ring1,
    Ring2,
    User,
}

impl From<u8> for MachMode {
    fn from(raw: u8) -> Self {
        match raw {
            0b00 => MachMode::Kernel,
            0b01 => MachMode::Ring1,
            0b10 => MachMode::Ring2,
            0b11 => MachMode::User,
            _ => panic!("invalid machine mode: {raw:x}"),
        }
    }
}

impl From<MachMode> for u8 {
    fn from(mode: MachMode) -> u8 {
        match mode {
            MachMode::Kernel => 0b00,
            MachMode::Ring1 => 0b01,
            MachMode::Ring2 => 0b10,
            MachMode::User => 0b11,
        }
    }
}

bitstruct! {
    #[derive(Clone, Copy, Debug)]
    #[repr(transparent)]
    pub struct Flags(u64) {
        pub carry: bool = 0;
        mb1: bool = 1;
        pub parity: bool = 2;
        pub aux_carry: bool = 4;
        pub zero: bool = 6;
        pub sign: bool = 7;
        pub trap: bool = 8;
        pub intr: bool = 9;
        pub dir: bool = 10;
        pub overflow: bool = 11;
        pub iopl: MachMode = 12..=13;
        pub nestedt: bool = 14;
        pub resume: bool = 16;
        pub virt8086: bool = 17;
        pub access: bool = 18;
        pub virt_intr: bool = 19;
        pub virt_intr_pending: bool = 20;
        pub id_flag: bool = 21;
    }
}

impl Flags {
    // empty/bits feed cpu::fmask (the Phase-14 syscall FMASK value); the
    // family rides the pre-existing dead spl/syscall chains until
    // 13-03/14 re-arm them.
    #[allow(dead_code)]
    pub fn empty() -> Self {
        Self(0)
    }

    pub fn new(raw: u64) -> Self {
        Self(raw).with_mb1(true)
    }

    #[allow(dead_code)]
    pub fn bits(self) -> u64 {
        self.0
    }
}

#[derive(FromZeros)]
#[repr(C, align(4096))]
pub struct PTable([u64; 512]);

impl PTable {
    pub fn array_mut(&mut self) -> &mut [u64; 512] {
        &mut self.0
    }
}

/// The smallest basic page type.
#[derive(FromZeros)]
#[repr(C, align(4096))]
pub struct Page([u8; 4096]);

impl Page {
    pub const fn empty() -> Page {
        Page([0; 4096])
    }

    pub const fn as_ptr(&self) -> *const u8 {
        self.0.as_ptr()
    }

    pub const fn as_mut_ptr(&mut self) -> *mut u8 {
        self.0.as_mut_ptr()
    }

    pub const fn len(&self) -> usize {
        self.0.len()
    }
}

impl Default for Page {
    fn default() -> Page {
        Page::empty()
    }
}

/// A trait for retrieving the top of various kinds of stacks.
pub trait Stack {
    fn len(&self) -> usize;
    fn top(&self) -> *const u8;
    fn top_mut(&mut self) -> *mut u8;
}

/// A small stack that we can use for exception handlers
/// that require their own stack (NMI, Breakpoint, Debug,
/// and Double Fault).
#[derive(FromZeros)]
#[repr(C, align(8192))]
pub struct ExStack(Page);

impl Stack for ExStack {
    fn top_mut(&mut self) -> *mut u8 {
        self.0.as_mut_ptr().wrapping_add(self.0.len())
    }

    fn top(&self) -> *const u8 {
        self.0.as_ptr().wrapping_add(self.0.len())
    }

    fn len(&self) -> usize {
        self.0.len()
    }
}

/// A kernel stack for a proc.
#[derive(FromZeros)]
#[repr(C, align(65536))]
pub struct KStack([Page; 16]);

impl Stack for KStack {
    fn top_mut(&mut self) -> *mut u8 {
        let lastpage = &mut self.0[self.0.len() - 1];
        lastpage.as_mut_ptr().wrapping_add(lastpage.len())
    }

    fn top(&self) -> *const u8 {
        let lastpage = &self.0[self.0.len() - 1];
        lastpage.as_ptr().wrapping_add(lastpage.len())
    }

    fn len(&self) -> usize {
        self.0.len() * self.0[0].len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trap::{USER_DATA_SEL, USER_TEXT_SEL};

    #[test]
    fn force_user_return_sanitizes_data_selectors_flags_and_noncanonical_pc() {
        let mut frame = Ureg::zeroed();
        frame.ds = 0xdead;
        frame.es = 0x0010; // kernel data selector
        frame.fs = 0x0030; // TSS selector
        frame.gs = 0x0013; // kernel data | RPL3
        frame.cs = 0x0008;
        frame.ss = 0x0010;
        frame.flags = 3 << 12; // IOPL=3, IF=0
        frame.pc = 0x0000_8000_0000_0000; // non-canonical
        frame.force_user_return();

        assert_eq!(frame.ds, USER_DATA_SEL);
        assert_eq!(frame.es, USER_DATA_SEL);
        assert_eq!(frame.fs, USER_DATA_SEL);
        assert_eq!(frame.gs, USER_DATA_SEL);
        assert_eq!(frame.cs, USER_TEXT_SEL as u64);
        assert_eq!(frame.ss, USER_DATA_SEL as u64);
        assert_eq!(frame.flags & (3 << 12), 0);
        assert_ne!(frame.flags & 0x200, 0);
        assert!(Ureg::is_canonical_va(frame.pc));

        // Null selectors (0) are valid in 64-bit mode and preserved.
        let mut null_sels = Ureg::zeroed();
        null_sels.pc = 0x20_0028;
        null_sels.force_user_return();
        assert_eq!((null_sels.ds, null_sels.es, null_sels.fs, null_sels.gs), (0, 0, 0, 0));
        assert_eq!(null_sels.pc, 0x20_0028);
    }

    #[test]
    fn canonical_va_predicates_pin_48bit_split() {
        assert!(Ureg::is_canonical_user_va(0));
        assert!(Ureg::is_canonical_user_va(0x0000_7fff_ffff_ffff));
        assert!(!Ureg::is_canonical_user_va(0x0000_8000_0000_0000));
        assert!(!Ureg::is_canonical_user_va(0xffff_8000_0000_0000));

        assert!(Ureg::is_canonical_va(0x0000_7fff_ffff_ffff));
        assert!(!Ureg::is_canonical_va(0x0000_8000_0000_0000));
        assert!(!Ureg::is_canonical_va(0xffff_7fff_ffff_ffff));
        assert!(Ureg::is_canonical_va(0xffff_8000_0000_0000));
        assert!(Ureg::is_canonical_va(u64::MAX));
    }
}
