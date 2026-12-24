//! RISC-V process table, scheduler, address spaces and rfork.
//!
//! The kernel is single-CPU at this checkpoint.  A process owns an Sv39
//! user shadow root sharing the low identity kernel entries, a set of
//! eagerly loaded image/heap pages plus demand-zero stack and attached
//! segment pages, a channel fd table, namespace/environment/rendezvous
//! groups, and a kernel stack holding its TrapFrame.  Cooperative and
//! timer preemption switch through `swtch`; blocking syscalls park on the
//! same scheduler.

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::SyncUnsafeCell;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};

use port::Result;
use port::attach::AttachedSeg;
use port::dat::Chan;
use port::devenv::EnvGroup;
use port::fdgrp::FdGroup;
use port::mcslock::{IrqSpinLock, Lock, LockNode};
use port::mem::VirtRange;
use port::pgrp::Pgrp;
use port::rendez::RendezGroup;
use port::smp::LockRank;

use crate::dma;
use crate::exec;
use crate::fpu::{self, FpState, RvvState};
use crate::pagealloc;
use crate::rfork;
use crate::swtch::{Context, swtch};
use crate::trap::TrapFrame;
use crate::vm::{self, Flags, HeapMemory, PageSize, Sv39, Translation};

pub const KSTACK_SIZE: usize = 64 * 1024;
pub const MAX_PROCS: usize = 128;
pub const MAX_FDS: usize = port::fdgrp::FD_LIMIT;
pub const ERRMAX: usize = port::errstr::ERRMAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SegKind {
    Text,
    Rodata,
    Data,
    Bss,
    Stack,
    Tos,
    Attached,
    AttachedReadOnly,
}

impl SegKind {
    fn flags(self) -> Flags {
        match self {
            SegKind::Text => Flags::user_rx(),
            SegKind::Rodata | SegKind::AttachedReadOnly => Flags::user_ro(),
            SegKind::Data
            | SegKind::Bss
            | SegKind::Stack
            | SegKind::Tos
            | SegKind::Attached => Flags::user_rw(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct UserMapping {
    va: u64,
    pa: u64,
    flags: Flags,
    kind: SegKind,
}

/// A process address space: Sv39 root shadowing the kernel entries plus
/// owned user pages at high VA.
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

    pub fn map_new_page(&mut self, va: u64, flags: Flags, kind: SegKind) -> Result<u64> {
        if va & (vm::PAGE_SIZE_U64 - 1) != 0 {
            return Err("proc: unaligned user VA");
        }
        let pa = pagealloc::alloc_frame()?;
        let mut mem = HeapMemory;
        let mut pt = Sv39::from_root(self.root);
        if let Err(err) = pt.map(&mut mem, va, pa, PageSize::Page4K, flags) {
            pagealloc::free_frame(pa);
            return Err(err);
        }
        self.mappings.push(UserMapping { va, pa, flags, kind });
        Ok(pa)
    }

    pub fn translate(&self, va: u64) -> Option<Translation> {
        let mem = HeapMemory;
        Sv39::from_root(self.root).translate(&mem, va)
    }

    pub fn unmap_page(&mut self, va: u64) -> Option<u64> {
        let page = va & !(vm::PAGE_SIZE_U64 - 1);
        let idx = self.mappings.iter().position(|m| m.va == page)?;
        let m = self.mappings.remove(idx);
        let mut mem = HeapMemory;
        let mut pt = Sv39::from_root(self.root);
        let _ = pt.unmap(&mut mem, page);
        vm::flush_tlb_page(page);
        pagealloc::free_frame(m.pa);
        Some(m.pa)
    }

    pub fn unmap_range(&mut self, start: u64, end: u64) {
        let mut va = start & !(vm::PAGE_SIZE_U64 - 1);
        while va < end {
            let _ = self.unmap_page(va);
            va += vm::PAGE_SIZE_U64;
        }
    }

    pub fn clone_space_shared(&self, private_tos: bool) -> Result<UserSpace> {
        let mut out = UserSpace::new()?;
        for m in &self.mappings {
            if private_tos && m.kind == SegKind::Tos {
                let pa = out.map_new_page(m.va, m.flags, m.kind)?;
                for off in 0..vm::PAGE_SIZE {
                    let byte = dma::read_u8(m.pa + off as u64);
                    dma::write_u8(pa + off as u64, byte);
                }
            } else {
                pagealloc::retain_frame(m.pa);
                let mut mem = HeapMemory;
                let mut pt = Sv39::from_root(out.root);
                if let Err(err) = pt.map(&mut mem, m.va, m.pa, PageSize::Page4K, m.flags) {
                    pagealloc::free_frame(m.pa);
                    return Err(err);
                }
                out.mappings.push(UserMapping { va: m.va, pa: m.pa, flags: m.flags, kind: m.kind });
            }
        }
        Ok(out)
    }

    pub fn clone_space(&self) -> Result<UserSpace> {
        let mut out = UserSpace::new()?;
        for m in &self.mappings {
            let pa = out.map_new_page(m.va, m.flags, m.kind)?;
            for off in 0..vm::PAGE_SIZE {
                let byte = dma::read_u8(m.pa + off as u64);
                dma::write_u8(pa + off as u64, byte);
            }
        }
        Ok(out)
    }

    pub fn free_all(&mut self) {
        let mappings: Vec<UserMapping> = self.mappings.drain(..).collect();
        for m in mappings {
            let mut mem = HeapMemory;
            let mut pt = Sv39::from_root(self.root);
            let _ = pt.unmap(&mut mem, m.va);
            pagealloc::free_frame(m.pa);
        }
        vm::flush_tlb_page(0);
    }

    pub fn write_bytes(&self, va: u64, bytes: &[u8]) -> Result<()> {
        let mut done = 0usize;
        while done < bytes.len() {
            let at = va + done as u64;
            let page = at & !(vm::PAGE_SIZE_U64 - 1);
            let m = self
                .mappings
                .iter()
                .find(|m| m.va == page)
                .ok_or("proc: write to unmapped page")?;
            let off = (at - page) as usize;
            let n = (vm::PAGE_SIZE - off).min(bytes.len() - done);
            dma::write_bytes(m.pa, off, &bytes[done..done + n]);
            done += n;
        }
        Ok(())
    }

    pub fn read_bytes(&self, va: u64, out: &mut [u8]) -> Result<()> {
        let mut done = 0usize;
        while done < out.len() {
            let at = va + done as u64;
            let page = at & !(vm::PAGE_SIZE_U64 - 1);
            let m = self
                .mappings
                .iter()
                .find(|m| m.va == page)
                .ok_or("proc: read from unmapped page")?;
            let off = (at - page) as usize;
            let n = (vm::PAGE_SIZE - off).min(out.len() - done);
            dma::read_bytes(m.pa, off, &mut out[done..done + n]);
            done += n;
        }
        Ok(())
    }
}

/// A process's segment map: the ELF table, heap, stack window, Tos page
/// and attached segments.
#[derive(Clone, Debug)]
pub struct Segments {
    pub image: port::image::Image,
    pub heap: VirtRange,
    pub stack: VirtRange,
    pub tos: VirtRange,
    pub attached: Vec<AttachedSeg>,
}

impl Segments {
    pub fn classify(&self, va: usize) -> Option<SegKind> {
        match self.image.classify(va, &self.heap) {
            Some(port::image::ImageKind::Exec) => return Some(SegKind::Text),
            Some(port::image::ImageKind::Rodata) => return Some(SegKind::Rodata),
            Some(port::image::ImageKind::Data) => return Some(SegKind::Data),
            Some(port::image::ImageKind::Bss) => return Some(SegKind::Bss),
            None => {}
        }
        if self.tos.0.contains(&va) {
            return Some(SegKind::Tos);
        }
        if self.stack.0.contains(&va) {
            return Some(SegKind::Stack);
        }
        self.attached
            .iter()
            .find(|seg| seg.contains(va))
            .map(|seg| if seg.ronly { SegKind::AttachedReadOnly } else { SegKind::Attached })
    }

    pub fn attached_at(&self, va: usize) -> Option<AttachedSeg> {
        self.attached.iter().copied().find(|seg| seg.contains(va))
    }

    pub fn covers(&self, start: usize, end: usize) -> bool {
        if start >= end {
            return true;
        }
        let mut at = start;
        while at < end {
            let next = self
                .image
                .reach(at)
                .into_iter()
                .chain(
                    [&self.heap, &self.stack, &self.tos]
                        .into_iter()
                        .filter(|r| r.0.contains(&at))
                        .map(|r| r.0.end),
                )
                .chain(
                    self.attached
                        .iter()
                        .filter(|s| s.base <= at && at < s.top)
                        .map(|s| s.top),
                )
                .max();
            let Some(next) = next else { return false };
            if next <= at {
                return false;
            }
            at = next.min(end);
        }
        true
    }

    pub fn image_ranges(&self) -> Vec<VirtRange> {
        self.image.taken_ranges(&self.heap, &self.stack, &self.tos)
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

#[derive(Clone, Debug)]
pub struct WaitRecord {
    pub pid: u64,
    pub msg: [u8; ERRMAX],
    pub msg_len: usize,
}

#[derive(Clone, Copy)]
pub struct Note {
    pub msg: [u8; ERRMAX],
    pub len: usize,
}

pub struct Proc {
    pub pid: u64,
    pub ppid: u64,
    pub state: ProcState,
    pub exit_status: i64,
    pub context: Context,
    kstack: Vec<u128>,
    frame: *mut TrapFrame,
    pub space: UserSpace,
    pub segments: Option<Segments>,
    pub fd_group: Arc<Lock<FdGroup<MAX_FDS>>>,
    pub pgrp: Arc<Lock<Pgrp>>,
    pub env_group: Arc<Lock<EnvGroup>>,
    pub slash: Option<Chan>,
    pub dot: Option<Chan>,
    pub rgrp: Arc<Lock<RendezGroup>>,
    pub rendval: u64,
    pub wait_records: VecDeque<WaitRecord>,
    pub children_live: usize,
    pub nowait: bool,
    pub errstr: [u8; ERRMAX],
    pub note_queue: VecDeque<Note>,
    pub notify_handler: Option<u64>,
    pub notified: bool,
    pub note_saved: Option<TrapFrame>,
    pub noteid: u64,
    pub user: Vec<u8>,
    pub argv: Vec<u8>,
    pub no_legacy: bool,
    pub pri: u32,
    pub sleep_until: u64,
    pub alarm_at: u64,
    pub killed: bool,
    pub blocked: bool,
    pub fp: FpState,
    pub rvv: Option<Box<RvvState>>,
    vector_active: bool,
    pub vector_used: bool,
}

impl Proc {
    fn frame_addr(&self) -> u64 {
        if !self.frame.is_null() {
            return self.frame as u64;
        }
        (self.kstack.as_ptr() as u64) + (self.kstack.len() * 16) as u64
            - core::mem::size_of::<TrapFrame>() as u64
    }

    pub fn frame_ptr(&self) -> *mut TrapFrame {
        self.frame
    }

    pub fn set_frame_ptr(&mut self, frame: *mut TrapFrame) {
        self.frame = frame;
    }

    pub fn fd_take(&mut self, fd: u64) -> Option<Chan> {
        let node = LockNode::new();
        self.fd_group.lock(&node).take(fd)
    }

    pub fn fd_store(&mut self, fd: u64, c: Chan) {
        let node = LockNode::new();
        if let Some(evicted) = self.fd_group.lock(&node).store(fd, c) {
            port::namec::close_chan(&evicted);
        }
    }

    pub fn fd_ref_clone(&mut self, fd: u64) -> Option<Chan> {
        let node = LockNode::new();
        self.fd_group.lock(&node).ref_clone(fd)
    }

    pub fn fd_op_ref(&mut self, fd: u64) -> Option<Chan> {
        let node = LockNode::new();
        self.fd_group.lock(&node).op_ref(fd)
    }

    pub fn fd_op_done(&mut self, fd: u64, c: Chan) {
        let c = {
            let node = LockNode::new();
            self.fd_group.lock(&node).op_finish(fd, c)
        };
        c.release_op_open();
    }

    pub fn fd_path(&mut self, fd: u64) -> Option<Vec<u8>> {
        let node = LockNode::new();
        self.fd_group.lock(&node).get(fd).map(|c| c.path.clone())
    }

    pub fn fd_install_lowest(&mut self, c: Chan) -> Option<u64> {
        let mut c = Some(c);
        let fd = port::fdgrp::install_lowest(&self.fd_group, &mut c);
        if let Some(c) = c {
            port::namec::close_chan(&c);
        }
        fd
    }

    pub fn fd_install_at(&mut self, fd: u64, c: Chan) -> Option<Option<Chan>> {
        let mut c = Some(c);
        let out = port::fdgrp::install_at(&self.fd_group, fd, &mut c);
        if let Some(c) = c {
            port::namec::close_chan(&c);
        }
        out
    }

    pub fn fd_install_pair(&mut self, c0: Chan, c1: Chan) -> Option<(usize, usize)> {
        let (mut e0, mut e1) = (Some(c0), Some(c1));
        let pair = port::fdgrp::install_pair(&self.fd_group, &mut e0, &mut e1);
        if let Some(c) = e0.take() {
            port::namec::close_chan(&c);
        }
        if let Some(c) = e1.take() {
            port::namec::close_chan(&c);
        }
        pair
    }

    pub fn set_errstr(&mut self, msg: &str) {
        let bytes = msg.as_bytes();
        let n = bytes.len().min(ERRMAX - 1);
        self.errstr = [0; ERRMAX];
        self.errstr[..n].copy_from_slice(&bytes[..n]);
    }

    pub fn set_errstr_words(&mut self, words: &port::errstr::Words) {
        self.errstr = words.to_buf();
    }

    pub fn validate_user_range(&self, va: u64, len: u64, _writable: bool) -> Result<()> {
        let Some(end) = va.checked_add(len) else {
            return Err("user range overflows");
        };
        if len == 0 {
            return Ok(());
        }
        let Some(segs) = &self.segments else {
            return Err("proc has no segments");
        };
        if segs.covers(va as usize, end as usize) {
            Ok(())
        } else {
            Err("bad user address")
        }
    }

    pub fn translate(&self, va: u64) -> Option<Translation> {
        self.space.translate(va)
    }

    pub fn ensure_user_page(&mut self, va: u64, writable: bool) -> Result<()> {
        let page = va & !(vm::PAGE_SIZE_U64 - 1);
        if let Some(t) = self.space.translate(page) {
            if !t.flags.u {
                return Err("bad user address");
            }
            if writable && !t.flags.w {
                return Err("write to read-only user page");
            }
            return Ok(());
        }
        let Some(segs) = self.segments.as_ref() else {
            return Err("proc has no segments");
        };
        let kind = segs.classify(page as usize).ok_or("bad user address")?;
        if writable && matches!(kind, SegKind::Rodata | SegKind::AttachedReadOnly | SegKind::Text) {
            return Err("write to read-only user page");
        }
        // Only demand-zero kinds may be faulted in after exec; image pages
        // are loaded eagerly.
        if matches!(kind, SegKind::Text | SegKind::Rodata | SegKind::Data | SegKind::Bss) {
            return Err("missing image page");
        }
        let flags = kind.flags();
        let _ = self.space.map_new_page(page, flags, kind)?;
        Ok(())
    }

    pub fn release_pages(&mut self, start: u64, end: u64) {
        self.space.unmap_range(start, end);
    }

    pub fn free_user_mappings(&mut self) {
        self.space.free_all();
        self.segments = None;
    }

    pub fn record_argv(&mut self, args: &[&[u8]]) {
        self.argv.clear();
        for a in args {
            if self.argv.len() + a.len() + 1 > 256 {
                break;
            }
            self.argv.extend_from_slice(a);
            self.argv.push(0);
        }
    }
}

pub struct ProcGuard(*mut Proc);

impl Deref for ProcGuard {
    type Target = Proc;

    fn deref(&self) -> &Proc {
        // SAFETY: current() returns the stable Box-resident Proc for this
        // CPU; the table owns it for the process lifetime.
        unsafe { &*self.0 }
    }
}

impl DerefMut for ProcGuard {
    fn deref_mut(&mut self) -> &mut Proc {
        // SAFETY: as Deref; syscall code mutates only the calling proc with
        // IRQs masked.
        unsafe { &mut *self.0 }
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
static CURRENT_FRAME: AtomicPtr<TrapFrame> = AtomicPtr::new(core::ptr::null_mut());
static NEXT_PID: AtomicUsize = AtomicUsize::new(1);
static NEXT_NOTEID: AtomicU64 = AtomicU64::new(1);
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

fn current_ptr() -> Option<*mut Proc> {
    let ptr = CURRENT.load(Ordering::Acquire);
    (!ptr.is_null()).then_some(ptr)
}

pub fn current() -> Option<ProcGuard> {
    current_ptr().map(ProcGuard)
}

pub fn current_proc_raw() -> *mut Proc {
    CURRENT.load(Ordering::Acquire)
}

pub fn current_pid() -> Option<u64> {
    current_ptr().map(|p| {
        // SAFETY: CURRENT names a live Box-resident Proc.
        unsafe { (*p).pid }
    })
}

pub fn has_current() -> bool {
    current_ptr().is_some()
}

pub fn set_current_frame(frame: *mut TrapFrame) {
    CURRENT_FRAME.store(frame, Ordering::Release);
}

pub fn clear_current_frame() {
    CURRENT_FRAME.store(core::ptr::null_mut(), Ordering::Release);
}

pub fn request_resched() {
    RESCHED.store(true, Ordering::Relaxed);
}

fn make_proc(
    pid: u64,
    ppid: u64,
    space: UserSpace,
    segments: Option<Segments>,
    frame: TrapFrame,
    fp: FpState,
    rvv: Option<Box<RvvState>>,
    vector_active: bool,
    vector_used: bool,
) -> Proc {
    let kstack = vec![0u128; KSTACK_SIZE / 16];
    let top = (kstack.as_ptr() as u64) + (kstack.len() * 16) as u64;
    let frame_addr = top - core::mem::size_of::<TrapFrame>() as u64;
    // SAFETY: frame_addr is the 16-byte aligned TrapFrame slot at the top
    // of this proc's freshly allocated kernel stack; the Vec allocation
    // stays live after the Proc is boxed.
    unsafe { core::ptr::write(frame_addr as *mut TrapFrame, frame) };
    let mut context = Context::zero();
    context.set_stack_pointer(frame_addr);
    context.set_return(crate::trap::trap_restore_entry());
    let mut proc = Proc {
        pid,
        ppid,
        state: ProcState::Ready,
        exit_status: 0,
        context,
        kstack,
        frame: frame_addr as *mut TrapFrame,
        space,
        segments,
        fd_group: Arc::new(Lock::new("fdgrp", FdGroup::new())),
        pgrp: Arc::new(Lock::new("pgrp", Pgrp::new())),
        env_group: Arc::new(Lock::new("env", EnvGroup::new())),
        slash: None,
        dot: None,
        rgrp: Arc::new(Lock::new("rendez", RendezGroup::new())),
        rendval: 0,
        wait_records: VecDeque::new(),
        children_live: 0,
        nowait: false,
        errstr: [0; ERRMAX],
        note_queue: VecDeque::new(),
        notify_handler: None,
        notified: false,
        note_saved: None,
        noteid: NEXT_NOTEID.fetch_add(1, Ordering::Relaxed),
        user: b"glenda".to_vec(),
        argv: Vec::new(),
        no_legacy: false,
        pri: 0,
        sleep_until: 0,
        alarm_at: 0,
        killed: false,
        blocked: false,
        fp,
        rvv,
        vector_active,
        vector_used,
    };
    proc.preopen_cons_fds();
    proc
}

impl Proc {
    fn preopen_cons_fds(&mut self) {
        use port::dat::{DEV_CONS, OREAD, OWRITE, Qid};
        let cons_qid = Qid { path: 1, vers: 0, typ: 0 };
        let node = LockNode::new();
        let mut g = self.fd_group.lock(&node);
        for (slot, mode) in [(0u64, OREAD), (1, OWRITE), (2, OWRITE)] {
            let mut c = Chan::new(DEV_CONS, cons_qid, mode);
            c.mark_open();
            g.store(slot, c);
        }
    }
}

fn alloc_pid() -> Result<u64> {
    let pid = NEXT_PID.fetch_add(1, Ordering::Relaxed) as u64;
    if pid as usize > MAX_PROCS {
        NEXT_PID.store(MAX_PROCS + 1, Ordering::Relaxed);
        return Err("proc: process table full");
    }
    Ok(pid)
}

fn proc_slot(pid: u64) -> Option<usize> {
    let idx = usize::try_from(pid.checked_sub(1)?).ok()?;
    (idx < MAX_PROCS).then_some(idx)
}

fn debug_assert_eq_len(table: &ProcTable, pid: u64) {
    debug_assert_eq!(table.procs.len() + 1, pid as usize, "process slots are dense");
}

pub fn spawn_user(
    space: UserSpace,
    segments: Segments,
    frame: TrapFrame,
    argv: &[&[u8]],
    ppid: u64,
    nowait: bool,
) -> Result<u64> {
    let pid = alloc_pid()?;
    let mut proc = make_proc(
        pid,
        ppid,
        space,
        Some(segments),
        frame,
        FpState::ZERO,
        None,
        false,
        false,
    );
    proc.nowait = nowait;
    proc.record_argv(argv);
    if ppid != 0
        && let Some(parent) = proc_slot(ppid)
    {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        if let Some(p) = table.procs.get_mut(parent) {
            p.children_live += if nowait { 0 } else { 1 };
        }
    }
    {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        debug_assert_eq_len(&table, pid);
        table.procs.push(Box::new(proc));
        table.runq.push_back(pid as usize);
    }
    CREATED.fetch_add(1, Ordering::Relaxed);
    Ok(pid)
}

fn bind_default_namespaces(proc: &mut Proc) {
    use port::namec::{NamecMode, namec};
    use port::pgrp::MREPL;
    for (src, tgt) in [
        (&b"#p"[..], &b"/proc"[..]),
        (&b"#c"[..], &b"/dev"[..]),
        (&b"#e"[..], &b"/env"[..]),
        (&b"#d"[..], &b"/fd"[..]),
        (&b"#s"[..], &b"/srv"[..]),
    ] {
        let (Some(slash), Some(dot)) = (proc.slash.as_ref(), proc.dot.as_ref()) else {
            return;
        };
        let Ok(from) = namec(src, slash, dot, &proc.pgrp, NamecMode::BindSource) else {
            continue;
        };
        let Ok(to) = namec(tgt, slash, dot, &proc.pgrp, NamecMode::MountTarget) else {
            port::namec::close_chan(&from);
            continue;
        };
        let node = LockNode::new();
        let mut pg = proc.pgrp.lock(&node);
        let _ = pg.bind_reclaim(from, &to, MREPL);
        drop(pg);
        port::namec::close_chan(&to);
    }
}

pub fn install_root_namespace(proc: &mut Proc, slash: Chan, dot: Chan, env_group: Arc<Lock<EnvGroup>>) {
    proc.slash = Some(slash);
    proc.dot = Some(dot);
    proc.env_group = env_group;
}

/// Create pid 1 from an ELF image and enqueue it Ready with the root
/// namespace attached.
pub fn spawn_init(elf: &[u8], argv: &[&[u8]]) -> Result<u64> {
    let (space, segments, frame) = exec::load_program(elf, argv, None)?;
    let root = port::devroot::root().map(|r| {
        let slash = r.attach_root()?;
        let dot = r.attach_root()?;
        Ok::<_, &'static str>((slash, dot))
    });
    let (slash, dot) = match root {
        Some(Ok((s, d))) => (Some(s), Some(d)),
        Some(Err(e)) => return Err(e),
        None => (None, None),
    };
    let env = port::devenv::root_group()
        .unwrap_or_else(|| Arc::new(Lock::new("env", EnvGroup::new())));
    let pid = spawn_user(space, segments, frame, argv, 0, false)?;
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    if let Some(p) = table.procs.get_mut(0) {
        if let (Some(slash), Some(dot)) = (slash, dot) {
            install_root_namespace(p, slash, dot, env);
            bind_default_namespaces(p);
        }
    }
    Ok(pid)
}

fn switch_out(cur: *mut Proc, frame: Option<&mut TrapFrame>) {
    // SAFETY: cur is the Box-resident current proc in PROC_TABLE; only this
    // CPU mutates its saved state, with IRQs masked.
    unsafe {
        let p = &mut *cur;
        if let Some(frame) = frame {
            fpu::save_proc(&mut p.fp, &mut p.rvv, frame.sstatus, p.vector_active);
            frame.sstatus = fpu::prepare_frame_for_resume(frame.sstatus, p.rvv.is_some());
        }
    }
    vm::activate_kernel_root();
    CURRENT.store(core::ptr::null_mut(), Ordering::Release);
    // SAFETY: SCHED_CTX is only used by the boot CPU scheduler with IRQs
    // masked; the scheduler saved its context before entering this proc.
    let sched = unsafe { &*SCHED_CTX.get() };
    // SAFETY: both contexts are live and disjoint; cur's kernel stack is
    // owned by this CPU until the hand-off; IRQs are masked.
    unsafe { swtch(&mut (*cur).context, sched) };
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
        let Some(entry) = table.procs.get_mut(pid as usize - 1) else { return false };
        if entry.state == ProcState::Running {
            entry.state = ProcState::Ready;
            table.runq.push_back(pid as usize);
        } else {
            return false;
        }
    }
    switch_out(cur, Some(frame));
    true
}

pub fn block_current() {
    let Some(cur) = current_ptr() else { return };
    // SAFETY: cur is the stable Box-resident current proc.
    let pid = unsafe { (*cur).pid };
    {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        if let Some(p) = table.procs.get_mut(pid as usize - 1) {
            p.state = ProcState::Sleeping;
            p.blocked = true;
        }
    }
    let frame = CURRENT_FRAME.load(Ordering::Acquire);
    if frame.is_null() {
        switch_out(cur, None);
    } else {
        // SAFETY: CURRENT_FRAME is the live trap frame on this proc's own
        // kernel stack while its syscall is executing.
        switch_out(cur, Some(unsafe { &mut *frame }));
    }
}

pub fn sleep_current(until: u64) {
    let Some(cur) = current_ptr() else { return };
    // SAFETY: cur is the stable Box-resident current proc.
    let pid = unsafe { (*cur).pid };
    {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        if let Some(p) = table.procs.get_mut(pid as usize - 1) {
            p.sleep_until = until;
            p.state = ProcState::Sleeping;
        }
    }
    let frame = CURRENT_FRAME.load(Ordering::Acquire);
    if frame.is_null() {
        switch_out(cur, None);
    } else {
        // SAFETY: as block_current.
        switch_out(cur, Some(unsafe { &mut *frame }));
    }
}

pub fn wake_pid(pid: u64) {
    let Some(slot) = proc_slot(pid) else { return };
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    if let Some(p) = table.procs.get_mut(slot)
        && p.state == ProcState::Sleeping
    {
        p.state = ProcState::Ready;
        p.sleep_until = 0;
        p.blocked = false;
        table.runq.push_back(slot + 1);
    }
}

pub fn service_timers(now: u64) {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let mut wake = Vec::new();
    for (idx, p) in table.procs.iter_mut().enumerate() {
        if p.state == ProcState::Sleeping && p.sleep_until != 0 && now >= p.sleep_until {
            p.state = ProcState::Ready;
            p.sleep_until = 0;
            p.blocked = false;
            wake.push(idx + 1);
        }
    }
    for pid in wake {
        table.runq.push_back(pid);
    }
}

pub fn preempt_current() {
    if let Some(cur) = current_ptr() {
        // SAFETY: cur is the stable Box-resident current proc.
        let pid = unsafe { (*cur).pid };
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            if let Some(p) = table.procs.get_mut(pid as usize - 1)
                && p.state == ProcState::Running
            {
                p.state = ProcState::Ready;
                table.runq.push_back(pid as usize);
            }
        }
        let frame = CURRENT_FRAME.load(Ordering::Acquire);
        if frame.is_null() {
            switch_out(cur, None);
        } else {
            // SAFETY: CURRENT_FRAME is the live trap frame on this proc's
            // own kernel stack while the syscall is executing.
            switch_out(cur, Some(unsafe { &mut *frame }));
        }
    }
}

pub fn current_tick() -> u64 {
    let freq = crate::timer::timebase_hz().max(1);
    crate::timer::read_time().saturating_mul(1000) / freq
}

pub fn note_lazy_vector() {
    let Some(cur) = current_ptr() else { return };
    // SAFETY: cur is Box-resident; trap context is single-CPU with IRQs
    // masked, so the mutation cannot race.
    unsafe {
        let p = &mut *cur;
        p.vector_active = true;
        p.vector_used = true;
        if p.rvv.is_none() {
            p.rvv = Some(RvvState::new_zeroed());
        }
    }
}

pub fn handle_page_fault(frame: &mut TrapFrame, code: u64) -> bool {
    let Some(cur) = current_ptr() else { return false };
    let page = frame.stval & !(vm::PAGE_SIZE_U64 - 1);
    if code == 12 {
        return false;
    }
    let writable = code == 15;
    // SAFETY: cur is the calling proc; fault handling runs with IRQs masked.
    let p = unsafe { &mut *cur };
    if p.ensure_user_page(page, writable).is_ok() {
        return true;
    }
    FAULTS.fetch_add(1, Ordering::Relaxed);
    false
}

// ---------------------------------------------------------------------------
// Exit and wait.
// ---------------------------------------------------------------------------

fn write_wait_record(parent_pid: u64, child_pid: u64, msg: &[u8]) {
    let Some(slot) = proc_slot(parent_pid) else { return };
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    if let Some(p) = table.procs.get_mut(slot) {
        let mut rec = WaitRecord { pid: child_pid, msg: [0; ERRMAX], msg_len: msg.len().min(ERRMAX) };
        rec.msg[..rec.msg_len].copy_from_slice(&msg[..rec.msg_len]);
        p.wait_records.push_back(rec);
        if p.state == ProcState::Sleeping {
            p.state = ProcState::Ready;
            p.blocked = false;
            table.runq.push_back(slot + 1);
        }
    }
}

fn parse_exit_status(msg: &[u8]) -> i64 {
    let text = core::str::from_utf8(msg).unwrap_or("");
    let trimmed = text.trim();
    trimmed.parse::<i64>().unwrap_or(0)
}

/// Deliver a pending queued note at the syscall/return boundary.  A
/// process without a handler exits with the note's message; with one,
/// the handler runs on a small frame below the interrupted user SP and
/// NOTED(NCONT) restores the saved frame.
pub fn deliver_notes(frame: &mut TrapFrame) -> bool {
    let Some(mut proc) = current() else { return false };
    if proc.killed {
        proc.killed = false;
        drop(proc);
        // SAFETY: cur is the stable current proc, not borrowed elsewhere.
        exit_current(frame, b"sys: killed");
    }
    if proc.notify_handler.is_none() {
        let Some(note) = proc.note_queue.pop_front() else { return false };
        let msg = note.msg[..note.len].to_vec();
        drop(proc);
        // SAFETY: as above.
        exit_current(frame, &msg);
    }
    if proc.notified {
        return false;
    }
    let Some(note) = proc.note_queue.pop_front() else { return false };
    let handler = proc.notify_handler.unwrap();
    let in_text = handler & 3 == 0
        && proc.segments.as_ref().is_some_and(|s| s.image.is_exec(handler as usize));
    if !in_text {
        drop(proc);
        // SAFETY: as above.
        exit_current(frame, b"bad note handler");
    }
    let old_sp = frame.sp();
    let Some(new_sp) = old_sp.checked_sub(256).map(|v| v & !0xf) else {
        drop(proc);
        // SAFETY: as above.
        exit_current(frame, b"bad note stack");
    };
    let note_va = new_sp;
    let len = note.len;
    let mut bytes = [0u8; ERRMAX];
    bytes[..len].copy_from_slice(&note.msg[..len]);
    if crate::usermem::UserSliceMut::new(&mut proc, note_va, ERRMAX as u64).is_err() {
        drop(proc);
        // SAFETY: as above.
        exit_current(frame, b"bad note stack");
    }
    let _ = crate::usermem::UserSliceMut::new(&mut proc, note_va, ERRMAX as u64)
        .map(|mut w| w.as_slice_mut().copy_from_slice(&bytes));
    let saved = *frame;
    proc.note_saved = Some(saved);
    proc.notified = true;
    drop(proc);
    frame.set_a0(note_va);
    frame.set_sp(new_sp);
    frame.set_pc(handler);
    true
}

pub fn exit_current(frame: &mut TrapFrame, msg: &[u8]) -> ! {
    let Some(cur) = current_ptr() else {
        crate::trap::park_forever()
    };
    // SAFETY: cur is the stable current Proc; only this CPU mutates it.
    let (pid, ppid, nowait) = unsafe { ((*cur).pid, (*cur).ppid, (*cur).nowait) };
    // Release user mappings and fd table after copying the message.
    let mut fds = Vec::new();
    {
        // SAFETY: cur is Box-resident and exclusively current here.
        let p = unsafe { &mut *cur };
        fpu::save_proc(&mut p.fp, &mut p.rvv, frame.sstatus, p.vector_active);
        if Arc::strong_count(&p.fd_group) == 1 {
            let node = LockNode::new();
            let mut g = p.fd_group.lock(&node);
            fds = g.drain_all();
        }
        p.fd_group = Arc::new(Lock::new("fdgrp", FdGroup::new()));
        p.free_user_mappings();
        p.wait_records.clear();
        p.note_queue.clear();
        p.notified = false;
        p.note_saved = None;
        p.state = ProcState::Zombie;
        p.exit_status = parse_exit_status(msg);
    }
    for c in fds {
        port::namec::close_chan(&c);
    }
    if ppid != 0 && !nowait {
        write_wait_record(ppid, pid, msg);
    }
    EXITS.fetch_add(1, Ordering::Relaxed);
    vm::activate_kernel_root();
    CURRENT.store(core::ptr::null_mut(), Ordering::Release);
    // SAFETY: SCHED_CTX holds the scheduler context saved before this proc
    // ran; cur's kernel state is saved in its context.
    let sched = unsafe { &*SCHED_CTX.get() };
    // SAFETY: switching from the exiting proc to the scheduler; this proc
    // is never scheduled again, so the context switch does not return.
    unsafe { swtch(&mut (*cur).context, sched) };
    crate::trap::park_forever()
}

pub fn sys_exits(frame: &mut TrapFrame) -> ! {
    let msg_va = frame.a0();
    let msg = if msg_va == 0 {
        Vec::new()
    } else {
        let mut cur = current().expect("exits without current proc");
        match crate::usermem::UserString::copy_from(&mut cur, msg_va, ERRMAX) {
            Ok(msg) => msg,
            // Legacy smoke programs pass a small numeric status instead of
            // a message pointer; keep their status observable while real
            // userland passes a message string.
            Err(_) if msg_va < 4096 => alloc::format!("{msg_va}").into_bytes(),
            Err(_) => Vec::new(),
        }
    };
    exit_current(frame, &msg)
}

pub fn fault_exit(frame: &mut TrapFrame, code: i64) -> ! {
    FAULTS.fetch_add(1, Ordering::Relaxed);
    let msg = alloc::format!("fault {code}");
    exit_current(frame, msg.as_bytes())
}

fn quote_status(msg: &str) -> alloc::string::String {
    let needs_quote = msg.is_empty() || msg.bytes().any(|b| b <= b' ' || b == b'\'');
    if !needs_quote {
        return msg.into();
    }
    let mut out = alloc::string::String::with_capacity(msg.len() + 2);
    out.push('\'');
    for c in msg.chars() {
        if c == '\'' {
            out.push('\'');
        }
        out.push(c);
    }
    out.push('\'');
    out
}

pub fn sys_await(frame: &mut TrapFrame) -> i64 {
    let Some(cur) = current_ptr() else { return -1 };
    // SAFETY: cur is the stable Box-resident current proc.
    let pid = unsafe { (*cur).pid };
    let buf = frame.a0();
    let buflen = frame.a1() & 0xffff_ffff;
    if buflen == 0 {
        if let Some(mut c) = current() {
            c.set_errstr("await: zero-length buffer");
        }
        return -1;
    }
    loop {
        let rec = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let mut entry = table.procs.get_mut(pid as usize - 1);
            let rec = entry.as_mut().and_then(|p| p.wait_records.pop_front());
            if rec.is_none() {
                let has_children = entry.as_ref().is_some_and(|p| p.children_live > 0);
                if !has_children {
                    if let Some(p) = entry.as_mut() {
                        p.set_errstr("await: no children");
                    }
                    return -1;
                }
            }
            rec
        };
        if let Some(rec) = rec {
            if let Some(mut c) = current() {
                c.children_live = c.children_live.saturating_sub(1);
                let msg = core::str::from_utf8(&rec.msg[..rec.msg_len]).unwrap_or("?");
                let text = alloc::format!("{} 0 0 0 {}", rec.pid, quote_status(msg));
                let bytes = text.as_bytes();
                let cap = buflen as usize;
                let n = bytes.len().min(cap.saturating_sub(1));
                if let Ok(mut dst) = crate::usermem::UserSliceMut::new(&mut c, buf, buflen) {
                    let out = dst.as_slice_mut();
                    out[..n].copy_from_slice(&bytes[..n]);
                    out[n] = 0;
                    AWAITS.fetch_add(1, Ordering::Relaxed);
                    return n as i64;
                }
                c.set_errstr("await: bad user buffer");
                return -1;
            }
            return -1;
        }
        block_current();
    }
}

// ---------------------------------------------------------------------------
// rfork.
// ---------------------------------------------------------------------------

pub fn sys_rfork(frame: &mut TrapFrame) -> i64 {
    let flag = frame.a0() as u32;
    let plan = match rfork::parse(flag) {
        Ok(plan) => plan,
        Err(err) => {
            if let Some(mut c) = current() {
                c.set_errstr(err.message());
            }
            return -1;
        }
    };
    if !plan.new_proc {
        // Non-RFPROC splits act on the caller.
        let Some(mut c) = current() else { return -1 };
        if flag & u32::try_from(port::rfork::RFCFDG).unwrap_or(0) != 0 {
            let node = LockNode::new();
            let mut g = c.fd_group.lock(&node);
            let drained = g.drain_all();
            drop(g);
            for ch in drained {
                port::namec::close_chan(&ch);
            }
        } else if flag & u32::try_from(port::rfork::RFFDG).unwrap_or(0) != 0 {
            let node = LockNode::new();
            let copy = port::fdgrp::copy_of(&c.fd_group);
            drop(node);
            c.fd_group = Arc::new(Lock::new("fdgrp", copy));
        }
        if flag & u32::try_from(port::rfork::RFCFDG).unwrap_or(0) != 0 {
            c.fd_group = Arc::new(Lock::new("fdgrp", FdGroup::new()));
        }
        if flag & u32::try_from(port::rfork::RFCNAMEG).unwrap_or(0) != 0 {
            c.pgrp = Arc::new(Lock::new("pgrp", Pgrp::new()));
        } else if flag & u32::try_from(port::rfork::RFNAMEG).unwrap_or(0) != 0 {
            let node = LockNode::new();
            let copy = c.pgrp.lock(&node).deep_copy();
            drop(node);
            c.pgrp = Arc::new(Lock::new("pgrp", copy));
        }
        if flag & u32::try_from(port::rfork::RFCENVG).unwrap_or(0) != 0 {
            c.env_group = Arc::new(Lock::new("env", EnvGroup::new()));
        } else if flag & u32::try_from(port::rfork::RFENVG).unwrap_or(0) != 0 {
            let node = LockNode::new();
            let copy = c.env_group.lock(&node).deep_copy();
            drop(node);
            c.env_group = Arc::new(Lock::new("env", copy));
        }
        if plan.note_group {
            c.noteid = NEXT_NOTEID.fetch_add(1, Ordering::Relaxed);
        }
        if plan.rendez_group {
            c.rgrp = Arc::new(Lock::new("rendez", RendezGroup::new()));
        }
        if plan.no_legacy {
            c.no_legacy = true;
        }
        return 0;
    }
    let Some(cur) = current_ptr() else { return -1 };
    let child_sp = if plan.share_stack {
        let sp = frame.syscall_arg(1);
        if sp == 0 || sp >= vm::USTOP + vm::USTKSIZE || sp % 16 != 0 {
            if let Some(mut c) = current() {
                c.set_errstr("rfork: bad stack pointer");
            }
            return -1;
        }
        Some(sp)
    } else {
        None
    };
    // Save parent FPU state before copying.
    // SAFETY: cur is the stable Box-resident current proc; the syscall runs
    // with IRQs masked on the current hart.
    unsafe {
        let p = &mut *cur;
        fpu::save_proc(&mut p.fp, &mut p.rvv, frame.sstatus, p.vector_active);
        frame.sstatus = fpu::prepare_frame_for_resume(frame.sstatus, p.rvv.is_some());
    }
    let (
        parent_pid,
        parent_fp,
        parent_rvv,
        parent_vec_active,
        parent_vec_used,
        parent_fd,
        parent_pgrp,
        parent_env,
        parent_slash,
        parent_dot,
        parent_rgrp,
        parent_noteid,
        parent_user,
        parent_no_legacy,
        parent_pri,
    ) = unsafe {
        // SAFETY: as above; only reads the current proc fields.
        let p = &*cur;
        (
            p.pid,
            p.fp,
            p.rvv.as_deref().map(|s| s.clone_box()),
            p.vector_active,
            p.vector_used,
            p.fd_group.clone(),
            p.pgrp.clone(),
            p.env_group.clone(),
            p.slash.as_ref().map(Chan::dup),
            p.dot.as_ref().map(Chan::dup),
            p.rgrp.clone(),
            p.noteid,
            p.user.clone(),
            p.no_legacy,
            p.pri,
        )
    };
    // SAFETY: cur names the stable Box-resident current Proc, read under
    // the syscall's IRQ-masked context.
    let child_space = if plan.share_memory {
        // SAFETY: cur names the stable Box-resident current Proc.
        match unsafe { (*cur).space.clone_space_shared(true) } {
            Ok(s) => s,
            Err(_) => return -1,
        }
    } else {
        // SAFETY: as above.
        match unsafe { (*cur).space.clone_space() } {
            Ok(s) => s,
            Err(_) => return -1,
        }
    };
    // SAFETY: as above.
    let child_segments = unsafe { (*cur).segments.clone() };
    let child_fd = match plan.fd_group {
        rfork::GroupAction::Share => parent_fd.clone(),
        rfork::GroupAction::Copy => {
            let node = LockNode::new();
            let copy = port::fdgrp::copy_of(&parent_fd);
            drop(node);
            Arc::new(Lock::new("fdgrp", copy))
        }
        rfork::GroupAction::Empty => Arc::new(Lock::new("fdgrp", FdGroup::new())),
    };
    let child_pgrp = match plan.name_group {
        rfork::GroupAction::Share => parent_pgrp.clone(),
        rfork::GroupAction::Copy => {
            let node = LockNode::new();
            let copy = parent_pgrp.lock(&node).deep_copy();
            drop(node);
            Arc::new(Lock::new("pgrp", copy))
        }
        rfork::GroupAction::Empty => Arc::new(Lock::new("pgrp", Pgrp::new())),
    };
    let child_env = match plan.env_group {
        rfork::GroupAction::Share => parent_env.clone(),
        rfork::GroupAction::Copy => {
            let node = LockNode::new();
            let copy = parent_env.lock(&node).deep_copy();
            drop(node);
            Arc::new(Lock::new("env", copy))
        }
        rfork::GroupAction::Empty => Arc::new(Lock::new("env", EnvGroup::new())),
    };
    let child_rgrp = if plan.rendez_group {
        Arc::new(Lock::new("rendez", RendezGroup::new()))
    } else {
        parent_rgrp
    };
    let child_noteid = if plan.note_group {
        NEXT_NOTEID.fetch_add(1, Ordering::Relaxed)
    } else {
        parent_noteid
    };
    let mut child_frame = *frame;
    child_frame.set_a0(0);
    if let Some(sp) = child_sp {
        child_frame.set_sp(sp);
    }
    child_frame.sepc = frame.sepc.wrapping_add(4);
    child_frame.sstatus = fpu::prepare_frame_for_resume(child_frame.sstatus, parent_rvv.is_some());
    let child_pid = match alloc_pid() {
        Ok(pid) => pid,
        Err(_) => {
            let mut space = child_space;
            space.free_all();
            return -1;
        }
    };
    let mut child = make_proc(
        child_pid,
        parent_pid,
        child_space,
        child_segments,
        child_frame,
        parent_fp,
        parent_rvv,
        parent_vec_active,
        parent_vec_used,
    );
    child.fd_group = child_fd;
    child.pgrp = child_pgrp;
    child.env_group = child_env;
    child.rgrp = child_rgrp;
    child.noteid = child_noteid;
    child.user = parent_user;
    child.no_legacy = parent_no_legacy || plan.no_legacy;
    child.pri = parent_pri;
    child.nowait = plan.nowait;
    child.slash = parent_slash;
    child.dot = parent_dot;
    child.record_argv(&[]);
    {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        debug_assert_eq_len(&table, child_pid);
        table.procs.push(Box::new(child));
        table.runq.push_back(child_pid as usize);
        if let Some(p) = table.procs.get_mut(parent_pid as usize - 1) {
            if !plan.nowait {
                p.children_live += 1;
            }
        }
    }
    CREATED.fetch_add(1, Ordering::Relaxed);
    FORKED.fetch_add(1, Ordering::Relaxed);
    child_pid as i64
}

// ---------------------------------------------------------------------------
// Scheduler.
// ---------------------------------------------------------------------------

pub fn run_init(elf: &[u8]) -> Result<i64> {
    let pid = spawn_init(elf, &[b"/init"])?;
    debug_assert_eq!(pid, 1);
    run_scheduler()
}

pub fn run_scheduler() -> Result<i64> {
    loop {
        service_timers(current_tick());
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
            // SAFETY: SCHED_CTX is accessible only from the boot-CPU
            // scheduler with IRQs masked.
            let sched = unsafe { &mut *SCHED_CTX.get() };
            // SAFETY: scheduler context and proc context are live and
            // disjoint; the proc's stack is exclusively owned until it
            // switches back.
            unsafe {
                swtch_call(sched, &proc_ref.context);
            }
            CURRENT.store(core::ptr::null_mut(), Ordering::Release);
            vm::activate_kernel_root();
        } else {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            let init = table.procs.first();
            if let Some(init) = init {
                if init.state == ProcState::Zombie || init.state == ProcState::Reaped {
                    return Ok(init.exit_status);
                }
            }
            let sleeping = table.procs.iter().any(|p| p.state == ProcState::Sleeping);
            let live = table
                .procs
                .iter()
                .any(|p| matches!(p.state, ProcState::Ready | ProcState::Running | ProcState::Sleeping));
            if !live || !sleeping {
                return Err("proc: no runnable processes");
            }
            drop(table);
            // No runnable proc but at least one timed/blocked waiter.
            crate::timer::handle_interrupt();
            core::hint::spin_loop();
        }
    }
}

unsafe fn swtch_call(from: &mut Context, to: &Context) {
    // SAFETY: delegated to run_scheduler's call-site contract (live disjoint
    // contexts, IRQs masked, exclusive stacks).
    unsafe { swtch(from, to) };
}

// ---------------------------------------------------------------------------
// Hooks and proc introspection.
// ---------------------------------------------------------------------------

pub fn current_env_group() -> Option<Arc<Lock<EnvGroup>>> {
    current().map(|p| p.env_group.clone())
}

pub fn current_user() -> Vec<u8> {
    current().map(|p| p.user.clone()).unwrap_or_default()
}

pub fn set_current_user(user: Vec<u8>) {
    if let Some(mut p) = current() {
        p.user = user;
    }
}

pub fn rename_user(old: &[u8], new: &[u8]) {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    for p in table.procs.iter_mut() {
        if p.user == old {
            p.user = new.to_vec();
        }
    }
}

pub fn current_no_legacy() -> bool {
    current().is_some_and(|p| p.no_legacy)
}

pub fn current_fd_resolve(fd: u64) -> Option<Chan> {
    current()?.fd_ref_clone(fd)
}

pub fn current_fd_list() -> Vec<(u64, u32)> {
    let Some(p) = current() else { return Vec::new() };
    let node = LockNode::new();
    p.fd_group.lock(&node).list_open()
}

pub fn current_slash() -> Option<Chan> {
    current()?.slash.as_ref().map(Chan::dup)
}

pub fn current_dot() -> Option<Chan> {
    current()?.dot.as_ref().map(Chan::dup)
}

pub fn current_pgrp() -> Option<Arc<Lock<Pgrp>>> {
    current().map(|p| p.pgrp.clone())
}

pub fn current_pid_u64() -> u64 {
    current_pid().unwrap_or(0)
}

pub fn pipe_current_pid() -> u64 {
    current_pid().unwrap_or(0)
}

pub fn pipe_block_current() {
    block_current();
}

pub fn pipe_wake(pids: &[u64]) {
    for &pid in pids {
        wake_pid(pid);
    }
}

pub fn note_pending() -> bool {
    current().is_some_and(|p| !p.note_queue.is_empty())
}

pub fn post_note(pid: u64, msg: &[u8]) -> Result<()> {
    let Some(slot) = proc_slot(pid) else { return Err("proc: no such process") };
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.get_mut(slot) else { return Err("proc: no such process") };
    let mut n = Note { msg: [0; ERRMAX], len: msg.len().min(ERRMAX - 1) };
    n.msg[..n.len].copy_from_slice(&msg[..n.len]);
    if p.note_queue.len() < 8 {
        p.note_queue.push_back(n);
    }
    if p.state == ProcState::Sleeping {
        p.state = ProcState::Ready;
        p.sleep_until = 0;
        table.runq.push_back(slot + 1);
    }
    Ok(())
}

pub fn post_note_group(noteid: u64, msg: &[u8]) {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    for p in table.procs.iter_mut() {
        if p.noteid == noteid {
            let mut n = Note { msg: [0; ERRMAX], len: msg.len().min(ERRMAX - 1) };
            n.msg[..n.len].copy_from_slice(&msg[..n.len]);
            if p.note_queue.len() < 8 {
                p.note_queue.push_back(n);
            }
        }
    }
}

pub fn proc_noteid(pid: u64) -> Result<u64> {
    let Some(slot) = proc_slot(pid) else { return Err("proc: no such process") };
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    table.procs.get(slot).map(|p| p.noteid).ok_or("proc: no such process")
}

pub fn proc_list_live() -> Vec<u64> {
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    table
        .procs
        .iter()
        .filter(|p| !matches!(p.state, ProcState::Zombie | ProcState::Reaped))
        .map(|p| p.pid)
        .collect()
}

fn state_name(s: ProcState) -> &'static str {
    match s {
        ProcState::Ready | ProcState::Running => "run",
        ProcState::Sleeping => "sleep",
        ProcState::Zombie | ProcState::Reaped => "exit",
    }
}

pub fn proc_info(pid: u64, lend: &mut dyn FnMut(port::devproc::ProcInfo<'_>)) -> bool {
    let Some(slot) = proc_slot(pid) else { return false };
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.get(slot) else { return false };
    if matches!(p.state, ProcState::Zombie | ProcState::Reaped) {
        return false;
    }
    lend(port::devproc::ProcInfo {
        name: b"riscv64",
        user: &p.user,
        state: state_name(p.state),
        args: &p.argv,
        pri: p.pri,
    });
    true
}

pub fn proc_set_pri(pid: u64, pri: u32) -> Result<()> {
    let Some(slot) = proc_slot(pid) else { return Err("proc: no such process") };
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    if let Some(p) = table.procs.get_mut(slot) {
        p.pri = pri;
        Ok(())
    } else {
        Err("proc: no such process")
    }
}

pub fn proc_set_private(pid: u64) -> Result<()> {
    let Some(slot) = proc_slot(pid) else { return Err("proc: no such process") };
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    table.procs.get(slot).map(|_| ()).ok_or("proc: no such process")
}

pub fn proc_kill(pid: u64) -> Result<()> {
    let Some(slot) = proc_slot(pid) else { return Err("proc: no such process") };
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.get_mut(slot) else { return Err("proc: no such process") };
    p.killed = true;
    if p.state == ProcState::Sleeping {
        p.state = ProcState::Ready;
        p.sleep_until = 0;
        table.runq.push_back(slot + 1);
    }
    Ok(())
}

pub fn proc_wait_stop(pid: u64) -> Result<()> {
    // Poll the process state until it has exited; scheduler runs other procs.
    let Some(slot) = proc_slot(pid) else { return Err("proc: no such process") };
    loop {
        {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            match table.procs.get(slot) {
                Some(p) if matches!(p.state, ProcState::Zombie | ProcState::Reaped) => return Ok(()),
                Some(_) => {}
                None => return Err("proc: no such process"),
            }
        }
        if current_pid() == Some(pid) {
            return Ok(());
        }
        // Wake/block via a short sleep tick; scheduler services timers.
        let until = current_tick().saturating_add(1);
        sleep_current(until);
    }
}

pub fn proc_ns(pid: u64, lend: &mut dyn FnMut(&Pgrp, &[u8])) -> bool {
    let Some(slot) = proc_slot(pid) else { return false };
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    let Some(p) = table.procs.get(slot) else { return false };
    let node = LockNode::new();
    let pg = p.pgrp.lock(&node);
    let dot = p.dot.as_ref().map(|c| c.path.as_slice()).unwrap_or(b"");
    lend(&pg, dot);
    true
}

pub fn current_noteid() -> Option<u64> {
    current().map(|p| p.noteid)
}

pub fn rendez_wake(pid: u64, value: u64) {
    if let Some(slot) = proc_slot(pid) {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        if let Some(p) = table.procs.get_mut(slot) {
            p.rendval = value;
            if p.state == ProcState::Sleeping {
                p.state = ProcState::Ready;
                table.runq.push_back(slot + 1);
            }
        }
    }
}

pub fn rendez_remove(proc: &mut Proc) {
    let node = LockNode::new();
    proc.rgrp.lock(&node).remove_pid(proc.pid);
}

pub fn cons_block_current() {
    // Polled console input is not wired on RISC-V yet; a console read
    // parks briefly so the scheduler can run other processes.
    let until = current_tick().saturating_add(10);
    sleep_current(until);
}

pub fn post_note_group_of_members(readers: &[u64], msg: &[u8]) {
    let node = LockNode::new();
    let mut ids = Vec::new();
    {
        let table = PROC_TABLE.lock(&node);
        for &pid in readers {
            if let Some(slot) = proc_slot(pid)
                && let Some(p) = table.procs.get(slot)
            {
                ids.push(p.noteid);
            }
        }
    }
    for id in ids {
        post_note_group(id, msg);
    }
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
