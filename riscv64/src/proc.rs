//! Minimal process table, exec/fork/await/exit and cooperative + timer
//! preemptive scheduling over `swtch` and Sv39 user address spaces.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::SyncUnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};

use port::Result;
use port::mcslock::{IrqSpinLock, LockNode};
use port::smp::LockRank;

use crate::dma;
use crate::exec;
use crate::fpu::{self, FpState, RvvState};
use crate::swtch::{Context, swtch};
use crate::trap::TrapFrame;
use crate::vm::{self, Flags, HeapMemory, PageSize, PtMemory, Sv39, Translation};

pub const KSTACK_SIZE: usize = 32 * 1024;
pub const MAX_PROCS: usize = 16;
const USER_STACK_PAGES: usize = 4;

#[derive(Clone, Copy)]
struct UserMapping {
    va: u64,
    pa: u64,
    flags: Flags,
}

/// A user Sv39 address space: a root shadowing all kernel root entries
/// plus owned user leaf pages at high VA.
pub struct UserSpace {
    root: u64,
    mappings: Vec<UserMapping>,
}

impl UserSpace {
    pub fn new() -> Result<UserSpace> {
        let mut mem = HeapMemory;
        let pt = Sv39::new_user_shadow(&mut mem, vm::kernel_root())?;
        Ok(UserSpace { root: pt.root(), mappings: Vec::new() })
    }

    pub fn root(&self) -> u64 {
        self.root
    }

    pub fn map_new_page(&mut self, va: u64, flags: Flags) -> Result<u64> {
        if va & (vm::PAGE_SIZE_U64 - 1) != 0 {
            return Err("proc: unaligned user VA");
        }
        let mut mem = HeapMemory;
        let pa = mem.alloc_frame().ok_or("proc: out of user frames")?;
        let mut pt = Sv39::from_root(self.root);
        pt.map(&mut mem, va, pa, PageSize::Page4K, flags)?;
        self.mappings.push(UserMapping { va, pa, flags });
        Ok(pa)
    }

    pub fn translate(&self, va: u64) -> Option<Translation> {
        let mem = HeapMemory;
        Sv39::from_root(self.root).translate(&mem, va)
    }

    /// Copy every user page into a fresh address space (RFPROC copy fork).
    pub fn clone_space(&self) -> Result<UserSpace> {
        let mut mem = HeapMemory;
        let pt = Sv39::new_user_shadow(&mut mem, vm::kernel_root())?;
        let mut out = UserSpace { root: pt.root(), mappings: Vec::new() };
        for m in &self.mappings {
            out.map_new_page(m.va, m.flags)?;
            let new_pa = out.mappings.last().unwrap().pa;
            for off in 0..vm::PAGE_SIZE {
                let byte = dma::read_u8(m.pa + off as u64);
                dma::write_u8(new_pa + off as u64, byte);
            }
        }
        Ok(out)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProcState {
    Ready,
    Running,
    Sleeping,
    Zombie,
    Reaped,
}

pub struct Proc {
    pub pid: usize,
    pub ppid: usize,
    pub state: ProcState,
    pub exit_status: i64,
    pub context: Context,
    kstack: Vec<u128>,
    pub space: UserSpace,
    pub fp: FpState,
    pub rvv: Option<Box<RvvState>>,
    vector_active: bool,
    pub vector_used: bool,
}

impl Proc {
    fn frame_addr(&self) -> u64 {
        (self.kstack.as_ptr() as u64) + (self.kstack.len() * 16) as u64
            - core::mem::size_of::<TrapFrame>() as u64
    }
}

struct ProcTable {
    procs: Vec<Box<Proc>>,
    runq: VecDeque<usize>,
}

static PROC_TABLE: IrqSpinLock<ProcTable> =
    IrqSpinLock::new("proc_table", LockRank::ProcTable, ProcTable {
        procs: Vec::new(),
        runq: VecDeque::new(),
    });

static CURRENT: AtomicPtr<Proc> = AtomicPtr::new(core::ptr::null_mut());
static NEXT_PID: AtomicUsize = AtomicUsize::new(1);
static SCHED_CTX: SyncUnsafeCell<Context> = SyncUnsafeCell::new(Context::zero());
static RESCHED: AtomicBool = AtomicBool::new(false);

static CREATED: AtomicU64 = AtomicU64::new(0);
static FORKED: AtomicU64 = AtomicU64::new(0);
static EXITS: AtomicU64 = AtomicU64::new(0);
static FAULTS: AtomicU64 = AtomicU64::new(0);
static AWAITS: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default)]
pub struct ProcStats {
    pub created: u64,
    pub forked: u64,
    pub exits: u64,
    pub faults: u64,
    pub awaits: u64,
}

pub fn stats() -> ProcStats {
    ProcStats {
        created: CREATED.load(Ordering::Relaxed),
        forked: FORKED.load(Ordering::Relaxed),
        exits: EXITS.load(Ordering::Relaxed),
        faults: FAULTS.load(Ordering::Relaxed),
        awaits: AWAITS.load(Ordering::Relaxed),
    }
}

pub fn current_pid() -> Option<usize> {
    let ptr = CURRENT.load(Ordering::Acquire);
    if ptr.is_null() {
        None
    } else {
        // SAFETY: CURRENT holds a pointer to a Box-resident Proc that stays
        // alive in PROC_TABLE for the kernel's lifetime.
        Some(unsafe { (*ptr).pid })
    }
}

pub fn has_current() -> bool {
    !CURRENT.load(Ordering::Acquire).is_null()
}

fn current_ptr() -> Option<*mut Proc> {
    let ptr = CURRENT.load(Ordering::Acquire);
    (!ptr.is_null()).then_some(ptr)
}

pub fn request_resched() {
    RESCHED.store(true, Ordering::Relaxed);
}

fn make_proc(
    pid: usize,
    ppid: usize,
    space: UserSpace,
    frame: TrapFrame,
    fp: FpState,
    rvv: Option<Box<RvvState>>,
    vector_active: bool,
    vector_used: bool,
) -> Proc {
    let kstack = vec![0u128; KSTACK_SIZE / 16];
    let top = (kstack.as_ptr() as u64) + (kstack.len() * 16) as u64;
    let frame_addr = top - core::mem::size_of::<TrapFrame>() as u64;
    // SAFETY: frame_addr is the 16-byte-aligned TrapFrame slot at the top
    // of this proc's freshly allocated kernel stack; the Vec allocation
    // stays live after the Proc is boxed.
    unsafe {
        core::ptr::write(frame_addr as *mut TrapFrame, frame);
    }
    let mut context = Context::zero();
    context.set_stack_pointer(frame_addr);
    context.set_return(crate::trap::trap_restore_entry());
    Proc {
        pid,
        ppid,
        state: ProcState::Ready,
        exit_status: 0,
        context,
        kstack,
        space,
        fp,
        rvv,
        vector_active,
        vector_used,
    }
}

fn alloc_pid() -> Result<usize> {
    let pid = NEXT_PID.fetch_add(1, Ordering::Relaxed);
    if pid > MAX_PROCS {
        NEXT_PID.store(MAX_PROCS + 1, Ordering::Relaxed);
        return Err("proc: process table full");
    }
    Ok(pid)
}

/// Create pid 1 from an ELF image and enqueue it Ready.
pub fn spawn_init(elf: &[u8]) -> Result<usize> {
    let image = exec::parse_elf(elf)?;
    let mut space = UserSpace::new()?;
    exec::load_into(&mut space, &image, elf)?;
    for i in 0..USER_STACK_PAGES {
        let va = vm::USER_STACK_TOP
            - ((USER_STACK_PAGES - i) as u64) * vm::PAGE_SIZE_U64;
        space.map_new_page(va, Flags::user_rw())?;
    }
    let mut frame = TrapFrame::zero();
    frame.set_pc(image.entry);
    frame.set_sp(vm::USER_STACK_TOP - 16);
    frame.sstatus = TrapFrame::seed_user_sstatus(fpu::fp_present());
    let pid = alloc_pid()?;
    let proc = make_proc(
        pid,
        0,
        space,
        frame,
        FpState::ZERO,
        None,
        false,
        false,
    );
    {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        table.procs.push(Box::new(proc));
        table.runq.push_back(pid);
    }
    CREATED.fetch_add(1, Ordering::Relaxed);
    Ok(pid)
}

fn switch_out(cur: *mut Proc, frame: &mut TrapFrame) {
    // SAFETY: cur is the Box-resident current proc in PROC_TABLE; only this
    // CPU mutates its saved state, with IRQs masked.
    unsafe {
        let p = &mut *cur;
        fpu::save_proc(&mut p.fp, &mut p.rvv, frame.sstatus, p.vector_active);
        frame.sstatus = fpu::prepare_frame_for_resume(frame.sstatus, p.rvv.is_some());
    }
    vm::activate_kernel_root();
    CURRENT.store(core::ptr::null_mut(), Ordering::Release);
    // SAFETY: SCHED_CTX is only used by the boot CPU scheduler with IRQs
    // masked; the scheduler saved its context before entering this proc.
    let sched = unsafe { &*SCHED_CTX.get() };
    // SAFETY: both contexts are live and disjoint; cur's kernel stack is
    // owned by this CPU until the hand-off; IRQs are masked.
    unsafe {
        swtch(&mut (*cur).context, sched);
    }
    // Resumed by the scheduler: it restored this proc's address space,
    // FPU/RVV state and CURRENT before switching back.
}

pub fn maybe_preempt(frame: &mut TrapFrame) -> bool {
    if !RESCHED.swap(false, Ordering::Relaxed) {
        return false;
    }
    let Some(cur) = current_ptr() else { return false };
    if !frame.from_user() {
        return false;
    }
    let pid = {
        // SAFETY: cur names a stable Box-resident Proc.
        unsafe { (*cur).pid }
    };
    {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let Some(entry) = table.procs.get_mut(pid - 1) else { return false };
        if entry.state == ProcState::Running {
            entry.state = ProcState::Ready;
            table.runq.push_back(pid);
        } else {
            return false;
        }
    }
    switch_out(cur, frame);
    true
}

fn yield_current(frame: &mut TrapFrame) {
    let Some(cur) = current_ptr() else { return };
    // SAFETY: cur is a stable Box-resident Proc owned by this CPU.
    let pid = unsafe { (*cur).pid };
    {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        if let Some(entry) = table.procs.get_mut(pid - 1)
            && entry.state == ProcState::Running
        {
            entry.state = ProcState::Ready;
            table.runq.push_back(pid);
        }
    }
    switch_out(cur, frame);
}

/// EXITS(status) — save state, mark Zombie, wake a sleeping parent, and
/// switch back to the scheduler forever.
pub fn sys_exits(frame: &mut TrapFrame) -> ! {
    let status = frame.a0() as i64;
    let Some(cur) = current_ptr() else {
        crate::trap::park_forever()
    };
    // SAFETY: cur is the stable current Proc; only this CPU mutates it.
    let (pid, ppid) = unsafe { ((*cur).pid, (*cur).ppid) };
    // SAFETY: cur is Box-resident and uniquely owned on this CPU with IRQs
    // masked, so the saved FPU/RVV slot is not aliased.
    unsafe {
        let p = &mut *cur;
        fpu::save_proc(&mut p.fp, &mut p.rvv, frame.sstatus, p.vector_active);
        frame.sstatus = fpu::prepare_frame_for_resume(frame.sstatus, p.rvv.is_some());
    }
    {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        if let Some(p) = table.procs.get_mut(pid - 1) {
            p.exit_status = status;
            p.state = ProcState::Zombie;
        }
        if ppid != 0
            && let Some(parent) = table.procs.get_mut(ppid - 1)
            && parent.state == ProcState::Sleeping
        {
            parent.state = ProcState::Ready;
            table.runq.push_back(ppid);
        }
    }
    EXITS.fetch_add(1, Ordering::Relaxed);
    vm::activate_kernel_root();
    CURRENT.store(core::ptr::null_mut(), Ordering::Release);
    // SAFETY: SCHED_CTX holds the boot scheduler context saved before this
    // proc ran; cur's kernel state is saved in its context.
    let sched = unsafe { &*SCHED_CTX.get() };
    // SAFETY: switching from the exiting proc to the scheduler; this proc
    // is never scheduled again, so the context switch does not return.
    unsafe {
        swtch(&mut (*cur).context, sched);
    }
    crate::trap::park_forever()
}

pub fn fault_exit(frame: &mut TrapFrame, code: i64) -> ! {
    FAULTS.fetch_add(1, Ordering::Relaxed);
    sys_exits_with_status(frame, -code)
}

fn sys_exits_with_status(frame: &mut TrapFrame, status: i64) -> ! {
    frame.set_a0(status as u64);
    sys_exits(frame)
}

/// RFORK(flags) — copy fork for RFPROC (basic Plan 9 fork); returns child
/// pid to the parent, child resumes after ecall with a0=0.
pub fn sys_rfork(frame: &mut TrapFrame) -> i64 {
    let flag = frame.a0() as u32;
    let plan = match crate::rfork::parse(flag) {
        Ok(plan) => plan,
        Err(err) => {
            let _ = err.message();
            return -1;
        }
    };
    if !plan.new_proc {
        return 0;
    }
    if plan.share_memory || plan.share_stack {
        return -1;
    }
    let Some(cur) = current_ptr() else { return -1 };
    // Flush parent's live FP/V state so the child inherits it.
    // SAFETY: cur is the stable current Proc; only this CPU mutates its
    // saved FPU/RVV slot with IRQs masked.
    unsafe {
        let p = &mut *cur;
        fpu::save_proc(&mut p.fp, &mut p.rvv, frame.sstatus, p.vector_active);
        frame.sstatus = fpu::prepare_frame_for_resume(frame.sstatus, p.rvv.is_some());
    }
    let (parent_pid, child_space, child_fp, child_rvv, child_vec_active, child_vec_used) = {
        // SAFETY: cur is stable; clone_space allocates new user frames.
        unsafe {
            let p = &*cur;
            (
                p.pid,
                match p.space.clone_space() {
                    Ok(s) => s,
                    Err(_) => return -1,
                },
                p.fp,
                p.rvv.as_deref().map(|s| s.clone_box()),
                p.vector_active,
                p.vector_used,
            )
        }
    };
    let mut child_frame = *frame;
    child_frame.set_a0(0);
    child_frame.sepc = frame.sepc.wrapping_add(4);
    child_frame.sstatus =
        fpu::prepare_frame_for_resume(child_frame.sstatus, child_rvv.is_some());
    let Ok(child_pid) = alloc_pid() else { return -1 };
    let child = make_proc(
        child_pid,
        parent_pid,
        child_space,
        child_frame,
        child_fp,
        child_rvv,
        child_vec_active,
        child_vec_used,
    );
    {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        table.procs.push(Box::new(child));
        table.runq.push_back(child_pid);
    }
    CREATED.fetch_add(1, Ordering::Relaxed);
    FORKED.fetch_add(1, Ordering::Relaxed);
    child_pid as i64
}

fn write_user_i32(space: &UserSpace, va: u64, val: i32) -> Result<()> {
    let bytes = val.to_le_bytes();
    for (i, b) in bytes.iter().copied().enumerate() {
        let t = space.translate(va + i as u64).ok_or("proc: await buffer unmapped")?;
        if !t.flags.u || !t.flags.w {
            return Err("proc: await buffer not writable");
        }
        dma::write_u8(t.pa, b);
    }
    Ok(())
}

/// AWAIT(buf, n) — reap one zombie child, writing its exit status to the
/// user buffer when non-null, or sleep until a child exits.
pub fn sys_await(frame: &mut TrapFrame) -> i64 {
    let Some(cur) = current_ptr() else { return -1 };
    // SAFETY: cur is a stable Box-resident Proc owned by this CPU.
    let pid = unsafe { (*cur).pid };
    loop {
        let (found, has_child) = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let mut found = None;
            let mut has_child = false;
            for p in table.procs.iter_mut() {
                if p.ppid != pid {
                    continue;
                }
                if p.state == ProcState::Zombie {
                    p.state = ProcState::Reaped;
                    found = Some((p.pid, p.exit_status));
                    break;
                }
                if matches!(p.state, ProcState::Ready | ProcState::Running | ProcState::Sleeping) {
                    has_child = true;
                }
            }
            if found.is_none()
                && has_child
                && let Some(p) = table.procs.get_mut(pid - 1)
            {
                p.state = ProcState::Sleeping;
            }
            (found, has_child)
        };
        if let Some((child_pid, status)) = found {
            let buf = frame.a0();
            if buf != 0 {
                // SAFETY: cur is stable; write_user_i32 walks the proc's
                // own page table and writes through the identity map.
                let space = unsafe { &(*cur).space };
                if write_user_i32(space, buf, status as i32).is_err() {
                    return -1;
                }
            }
            AWAITS.fetch_add(1, Ordering::Relaxed);
            return child_pid as i64;
        }
        if !has_child {
            return -1;
        }
        // Blocked as Sleeping: switch out; the child's exit wakes us.
        // SAFETY: cur is Box-resident and uniquely owned on this CPU with
        // IRQs masked; saving its FPU/RVV slot cannot alias.
        unsafe {
            let p = &mut *cur;
            fpu::save_proc(&mut p.fp, &mut p.rvv, frame.sstatus, p.vector_active);
            frame.sstatus = fpu::prepare_frame_for_resume(frame.sstatus, p.rvv.is_some());
        }
        vm::activate_kernel_root();
        CURRENT.store(core::ptr::null_mut(), Ordering::Release);
        // SAFETY: SCHED_CTX holds the scheduler context; this proc's
        // kernel stack and context are saved for wakeup.
        let sched = unsafe { &*SCHED_CTX.get() };
        // SAFETY: switching the sleeping proc out to the scheduler.
        unsafe {
            swtch(&mut (*cur).context, sched);
        }
    }
}

pub fn sys_sleep(frame: &mut TrapFrame) -> i64 {
    yield_current(frame);
    0
}

/// Lazy-RVV first-use trap: allocate the vector save slot and mark the
/// current proc as a vector user.
pub fn note_lazy_vector() {
    let Some(cur) = current_ptr() else { return };
    // SAFETY: cur is stable Box-resident; trap context is single-CPU with
    // IRQs masked, so the mutation cannot race.
    unsafe {
        let p = &mut *cur;
        p.vector_active = true;
        p.vector_used = true;
        if p.rvv.is_none() {
            p.rvv = Some(RvvState::new_zeroed());
        }
    }
}

/// Boot-CPU scheduler loop: run pid 1 (and its children) until pid 1
/// exits, returning its exit status.
pub fn run_init(elf: &[u8]) -> Result<i64> {
    let pid = spawn_init(elf)?;
    debug_assert_eq!(pid, 1);
    loop {
        let next: Option<*mut Proc> = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let mut picked = None;
            while let Some(pid) = table.runq.pop_front() {
                if let Some(entry) = table.procs.get_mut(pid - 1)
                    && entry.state == ProcState::Ready
                {
                    entry.state = ProcState::Running;
                    picked = Some(&mut **entry as *mut Proc);
                    break;
                }
            }
            picked
        };
        if let Some(ptr) = next {
            // SAFETY: ptr names a stable Box-resident Proc that is Running
            // and owned by this CPU per the on-CPU scheduling invariant.
            let proc_ref = unsafe { &*ptr };
            vm::activate(proc_ref.space.root());
            fpu::restore_proc(&proc_ref.fp, proc_ref.rvv.as_deref());
            CURRENT.store(ptr, Ordering::Release);
            // SAFETY: SCHED_CTX is accessible only from this boot-CPU
            // scheduler with IRQs masked.
            let sched = unsafe { &mut *SCHED_CTX.get() };
            // SAFETY: scheduler context and proc context are live and
            // disjoint; the proc's stack is exclusively owned until it
            // switches back.
            unsafe {
                swtch_call(sched, &proc_ref.context);
            }
            CURRENT.store(core::ptr::null_mut(), Ordering::Release);
        } else {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            if let Some(init) = table.procs.first() {
                if init.state == ProcState::Zombie {
                    return Ok(init.exit_status);
                }
                if init.state == ProcState::Sleeping {
                    return Err("proc: init sleeping with no runnable procs");
                }
            }
            return Err("proc: no runnable processes");
        }
    }
}

// Thin wrapper so the SAFETY contract sits at the call site above.
unsafe fn swtch_call(from: &mut Context, to: &Context) {
    // SAFETY: delegated to run_init's call-site contract (live disjoint
    // contexts, IRQs masked, exclusive stacks).
    unsafe { swtch(from, to) };
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn user_window_constants_are_in_sv39_lower_half() {
        assert!(vm::USER_BASE < vm::USER_STACK_TOP);
        assert!(vm::USER_STACK_TOP < vm::LOWER_VA_LIMIT);
        assert_eq!(vm::USER_BASE % vm::PAGE_SIZE_U64, 0);
        let mut mem = vm::VecMemory::new();
        let pt = Sv39::new(&mut mem).unwrap();
        let space = Sv39::from_root(pt.root());
        assert!(space.satp() != 0);
        assert_eq!(vm::USER_BASE / vm::PAGE_SIZE_1G, 128);
    }
}
