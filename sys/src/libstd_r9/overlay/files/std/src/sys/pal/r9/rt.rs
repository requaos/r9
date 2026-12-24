//! Runtime entry and the raw operations behind threads, process creation
//! and descriptor adoption. Linking `std` supplies the program entry point.
//!
//! A floor module: the entry point is module assembly,
//! and the seed block, the Tos page's slot and the packet are reached
//! through raw pointers.  Every `unsafe` is under its `SAFETY:` comment.

use crate::any::Any;
use crate::boxed::Box;
use crate::ffi::OsString;
use crate::io;
use crate::mem::ManuallyDrop;
use crate::os::fd::{BorrowedFd, FromRawFd, OwnedFd, RawFd};
use crate::ptr::{self, null_mut};
use crate::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use crate::sync::atomic::{AtomicU32, AtomicUsize};
use crate::thread::ThreadInit;
use crate::vec::Vec;

use super::family;
use super::os;
use super::raw;
use super::{ARGC, ARGV, cvt};
use crate::sys::thread_local::key;

// The ELF64 entry names `_start`. On x86_64 the kernel supplies the Tos
// pointer in AX and the `[argc][argv…]` block at SP.
// `main` is the C symbol rustc generates for `fn main` (`std::rt::lang_start`
// is private).  It comes back with `main`'s code: the runtime's start-up
// does not exit by itself, it hands the code to the C runtime on the
// targets that have one.  So `_start` gives the code to
// [`r9_main_returned`], which exits with it and never returns.
#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".section .text._start, \"ax\", @progbits",
    ".globl _start",
    ".type _start, @function",
    "_start:",
    "mov rdi, qword ptr [rsp]", // argc
    "lea rsi, [rsp + 8]",       // argv
    "and rsp, -16",
    "call main",
    // main's code is in AX, and the stack as the call left it, 16 bytes
    // aligned: the exit takes the code, and never returns.
    "mov edi, eax",
    "call r9_main_returned",
    ".size _start, . - _start",
);

// aarch64's entry, the same contract (`trap.rs::seed_el0_entry`): the
// kernel enters with x0 = the Tos address and SP on the seed page's
// `[argc][argv…]` block.  `main` is the C symbol rustc generates for
// `fn main`; the frame is 16-byte aligned for the call.  The kernel
// restores x30 (0 on entry) only if the program returns to it, which
// nothing does: `r9_main_returned` exits with main's code.
#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".section .text._start, \"ax\", %progbits",
    ".globl _start",
    ".type _start, %function",
    "_start:",
    "ldr x0, [sp]",       // argc
    "add x1, sp, #8",     // argv
    "mov x9, #-16",       // 16-byte align the stack for the call
    "mov x10, sp",
    "and x9, x10, x9",
    "mov sp, x9",
    "bl main",
    // main's code is in w0: the exit takes it, and never returns.
    "bl r9_main_returned",
    ".size _start, . - _start",
);

// riscv64's entry: the kernel enters with SP on the seed page's
// `[argc][argv…]` block and a0/a1 free for the C ABI.  `main` returns
// its code in a0; `r9_main_returned` exits with it and never returns.
#[cfg(target_arch = "riscv64")]
core::arch::global_asm!(
    ".section .text._start, \"ax\", @progbits",
    ".globl _start",
    ".type _start, @function",
    "_start:",
    "ld a0, 0(sp)",             // argc
    "addi a1, sp, 8",           // argv
    "andi sp, sp, -16",         // 16-byte align for the call
    "call main",
    "call r9_main_returned",
    ".size _start, . - _start",
);

/// Preserve `main`'s return code in the exit message. `exits(nil)` would
/// report success even for a nonzero `ExitCode`.
#[unsafe(no_mangle)]
extern "C" fn r9_main_returned(code: i32) -> ! {
    os::exit(code)
}

// RFMEM gives the thread and its joiner one heap packet. If `DONE` is
// absent, `os::wait_for_exit` uses the kernel's level-triggered `waitstop`:
// even a thread killed before join cannot lose the wakeup. Recheck `DONE`
// after the wait to distinguish normal completion from an abrupt exit.

/// The packet's state, one word the thread and its joiner exchange.
const RUNNING: usize = 0;
/// The thread ran its last step: nothing of it will touch the packet
/// again.
const DONE: usize = 2;
const DETACHED: usize = 3;

/// What a joiner is told whose thread ended without its last step.  Which
/// of the three it was is not the joiner's to know: a panic's message went
/// to the standard error from the thread, and a kill is the kernel's line.
const ENDED: &str =
    "the thread ended without its last step: a panic aborted it, or a fault or a note killed it";

/// What the spawning thread and the thread share for the join: the
/// thread's start-up box until the thread takes it (then null), its entry,
/// the state, and its pid.
struct Packet {
    state: AtomicUsize,
    /// The thread's pid, as the fork answered it.  The spawner writes it
    /// before any handle exists; a joiner reads it through the handle, and
    /// the thread at its last step — where it may still be `0`, a thread
    /// that out-ran its own fork's return.
    pid: AtomicU32,
    init: *mut ThreadInit,
    start: fn(JoinPacket) -> !,
}

/// A thread as its joiner holds it: the packet, opaque.  In the thread
/// itself, the same handle is its own — its entry's tail takes it.
pub(crate) struct JoinPacket(*mut Packet);

// SAFETY: the packet is the family's shared memory — every member reaches
// the same bytes — and holds nothing that belongs to the thread holding
// the handle: the start-up box is the spawned thread's, taken before any
// handle exists.
unsafe impl Send for JoinPacket {}

// SAFETY: as `Send`; a shared handle may mark the packet detached, and the
// state word is an atomic.
unsafe impl Sync for JoinPacket {}

impl Packet {
    /// The packet and the start-up box it still holds, back to the heap.
    ///
    /// # Safety
    ///
    /// `packet` came from `Box::into_raw` in `spawn`, and neither the
    /// thread nor a joiner will reach it again: the caller is the last of
    /// them, or the spawn never happened.  The start-up box is the
    /// thread's once the thread took it, and is not freed here.
    unsafe fn free(packet: *mut Packet) {
        // SAFETY: as the contract says.  The thread clears the field
        // before it takes the box, under the handshake the caller waited
        // for.
        unsafe {
            if !(*packet).init.is_null() {
                drop(Box::from_raw((*packet).init));
            }
            drop(Box::from_raw(packet));
        }
    }
}

/// The stack a thread gets when none is asked for: 2 MiB, the unix targets'.
pub const DEFAULT_MIN_STACK_SIZE: usize = 2 * 1024 * 1024;

/// No thread on less: the runtime's start-up and the kernel's own uses of
/// the stack come out of it before the closure's first frame.
const MIN_STACK_SIZE: usize = 16 * 1024;

/// The kernel's stack growth bound (`USTKSIZE`, `x86_64/src/exec.rs` and
/// `aarch64/src/exec.rs`): the most a thread's stack may ask for.
const MAX_STACK_SIZE: usize = 16 * 1024 * 1024;

/// The page-rounded stack for a request, refusing one past the limit or
/// whose rounding overflows.
fn rounded_stack_size(stack: usize) -> io::Result<usize> {
    let stack = stack.max(MIN_STACK_SIZE);
    let rounded = stack.checked_next_multiple_of(os::page_size()).ok_or_else(|| {
        io::const_error!(io::ErrorKind::InvalidInput, "the thread's stack size overflows")
    })?;
    if rounded > MAX_STACK_SIZE {
        return Err(io::const_error!(
            io::ErrorKind::InvalidInput,
            "the thread's stack size is larger than the 16 MiB limit"
        ));
    }
    Ok(rounded)
}

/// The thread backend's `Thread` (`sys::thread::r9` re-exports it): a
/// thread as its joiner holds it — the packet — and, dropped without a
/// join, detached.
pub struct Thread(JoinPacket);

impl Thread {
    /// # Safety
    ///
    /// unsafe: see `thread::Builder::spawn_unchecked` for the requirements
    /// — the closure is `Send` and lives for `'static`, and so is what it
    /// returns.  The fork returns into code built for both of its returns.
    pub unsafe fn new(stack: usize, init: Box<ThreadInit>) -> io::Result<Thread> {
        // Page-rounded: the stack's top is the base plus this, and a call
        // needs it 16-byte aligned.  (The kernel rounds the segment's end
        // up by itself; the top handed to the trampoline is this arithmetic.)
        let stack = rounded_stack_size(stack)?;
        Ok(Thread(spawn(stack, init, thread_start)?))
    }

    /// Wait for the thread to end, and free what the join shared: `Err`
    /// when the thread ended without its last step, the payload saying so.
    pub fn join(self) -> Result<(), Box<dyn Any + Send>> {
        self.0.join()
    }
}

/// The thread's body: the runtime's start-up on the thread's own
/// thread-locals, the closure, and the thread's last step — which never
/// returns.
fn thread_start(packet: JoinPacket) -> ! {
    let start = packet.enter();
    start();
    packet.exit()
}

/// A thread: the stack is a `memory` segment the kernel places (the first
/// hole below USTOP, the top of the heap's room) with a read-only page
/// attached below it, the guard; the fork is `rfork(RFPROC|RFMEM|RFNOWAIT|
/// RFSTACK)` — a new process, the data segment and bss shared, no wait
/// record to the parent, and (r9's `RFSTACK`) the spawning
/// thread's stack pages the child's too: a `thread::scope`'s thread reads
/// and writes the frame that lent it what it borrowed, as a thread of one
/// address space does, where a copy made at the fork left it a copy.  The
/// Tos page stays private for the child's thread-local pointer. The fork
/// copies the new stack and guard for the child. The spawner drops its
/// copies immediately; the kernel frees the child's at exit. Both carry
/// `SG_CEXEC`: a
/// process this family forks to exec — the child of a `Command` —
/// inherits a copy of every thread's stack with the address space, and
/// the exec releases them all, as it does not a segment attached without
/// the attribute.
///
/// To the caller, the child's handle.  In the child there is no return
/// from the fork: the kernel starts it on the new stack's top, entering
/// [`thread_entry`] with the packet, and `start` runs with the handle.
pub(crate) fn spawn(
    stack: usize,
    init: Box<ThreadInit>,
    start: fn(JoinPacket) -> !,
) -> io::Result<JoinPacket> {
    let page = os::page_size();
    // The family's table first: the exit ends the threads it
    // names, so one is named before there is a thread to miss.  A table
    // full of the gone — a thread a fault killed whose handle nobody
    // joined — lets them out; one full of the living is the kernel's own
    // limit, every thread being a process.
    let slot = match family::reserve() {
        Some(slot) => slot,
        None => {
            family::evict(&mut |pid| !os::thread_live(pid));
            family::reserve().ok_or_else(|| {
                // The kind a spawn's refusal has on unix, EAGAIN's.
                io::const_error!(
                    io::ErrorKind::WouldBlock,
                    "the family's threads fill the kernel's process table"
                )
            })?
        }
    };
    let packet = Box::into_raw(Box::new(Packet {
        state: AtomicUsize::new(RUNNING),
        pid: AtomicU32::new(0),
        init: Box::into_raw(init),
        start,
    }));
    let base = match cvt(raw::segattach(raw::SG_CEXEC, b"memory\0", 0, stack)) {
        Ok(base) => base,
        Err(err) => {
            // SAFETY: the spawn never happened: this process is the packet's last.
            unsafe { Packet::free(packet) };
            family::release(slot);
            return Err(err);
        }
    };
    let top = match base.checked_add(stack) {
        Some(top) => top,
        None => {
            // SAFETY: the segment was attached a line ago and nothing of
            // this process's is in it.
            unsafe { raw::segdetach(base) };
            // SAFETY: no thread was made: this process is the packet's last.
            unsafe { Packet::free(packet) };
            family::release(slot);
            return Err(io::const_error!(
                io::ErrorKind::InvalidInput,
                "the thread's stack top overflows the address space"
            ));
        }
    };
    let guard_base = match base.checked_sub(page) {
        Some(guard_base) if guard_base != 0 => guard_base,
        _ => {
            // SAFETY: the segment was attached a line ago and nothing of
            // this process's is in it.
            unsafe { raw::segdetach(base) };
            // SAFETY: no thread was made: this process is the packet's last.
            unsafe { Packet::free(packet) };
            family::release(slot);
            return Err(io::const_error!(
                io::ErrorKind::InvalidInput,
                "the thread's stack leaves no room for its guard page"
            ));
        }
    };
    let guard = raw::SG_RONLY | raw::SG_CEXEC;
    if raw::segattach(guard, b"memory\0", guard_base, page) != guard_base as isize {
        // SAFETY: the segment was attached a line ago and nothing of this
        // process's is in it.
        unsafe { raw::segdetach(base) };
        // SAFETY: no thread was made: this process is the packet's last.
        unsafe { Packet::free(packet) };
        family::release(slot);
        return Err(cvt(-1).unwrap_err());
    }
    // RFSTACK shares this thread's stack pages
    // with the child and starts it on the stack attached for it, so the
    // call returns here once, in this process, with the child's pid — the
    // child enters `thread_entry` on its own stack and never comes back.
    // SAFETY: the flag carries RFPROC, RFMEM and RFSTACK; `top` is the top
    // of a stack the fork maps for the child — its copy of the segment
    // attached above, which no other thread runs on — 16 bytes aligned
    // with the whole segment's room under it; `thread_entry` takes the
    // packet and never returns; and no lock is held across the call (the
    // allocator's and the standard streams' are free), so the child
    // inherits none taken.
    let pid = unsafe {
        raw::rfork_stack(
            raw::RFPROC | raw::RFMEM | raw::RFNOWAIT | raw::RFSTACK,
            top,
            thread_entry,
            packet.cast(),
        )
    };
    // The spawner's copies go: the child's are its own.
    // SAFETY: no pointer into the segment was taken on this side.
    unsafe { raw::segdetach(base) };
    // SAFETY: the guard was attached at this address a line ago and no
    // pointer into it was taken on this side.
    unsafe { raw::segdetach(guard_base) };
    if pid == -1 {
        // SAFETY: the spawn failed: this process is the packet's last.
        unsafe { Packet::free(packet) };
        family::release(slot);
        return Err(cvt(-1).unwrap_err());
    }
    let pid = pid as u32;
    family::fill(slot, pid);
    // SAFETY: the fork answered and no handle is out yet: the thread does
    // not write `pid` — it reads it once, at its last step, where it may
    // still find `0`, a thread that out-ran its own fork's return; its
    // leave is then its joiner's, or its handle's.
    unsafe { (*packet).pid.store(pid, Release) };
    Ok(JoinPacket(packet))
}

/// The thread's entry, which the fork starts it on: the thread's own
/// start, with its handle.
///
/// # Safety
///
/// The fork alone enters it, on the thread `spawn` forked, with the packet
/// `spawn` made for that thread.
unsafe extern "C" fn thread_entry(packet: *mut core::ffi::c_void) -> ! {
    let packet = packet.cast::<Packet>();
    // SAFETY: the packet is this thread's — `spawn` passed it in a
    // register from memory the fork made this process's own — and its
    // `start` is the function the spawner named, which takes the handle.
    unsafe { ((*packet).start)(JoinPacket(packet)) }
}

impl JoinPacket {
    /// The thread's start-up, before its first thread-local: the table the
    /// fork's copy of the Tos page names is the spawner's, so the thread's
    /// starts empty; then the runtime's entry, which the thread calls once.
    pub(crate) fn enter(&self) -> Box<dyn FnOnce() + Send> {
        key::reset();
        // SAFETY: the start-up box is this thread's, taken here once: the
        // field says so before it is.
        unsafe { Box::from_raw(ptr::replace(&mut (*self.0).init, null_mut())).init() }
    }

    /// The thread's last step, after its last code: its thread-locals'
    /// destructors, the join's last word, its leave of the family, and
    /// `exits` — with the empty message, as a thread that ended has
    /// nothing to say.
    pub(crate) fn exit(self) -> ! {
        // The handle is consumed without its drop: the packet is freed
        // here, once, if at all.
        let this = ManuallyDrop::new(self);
        // SAFETY: the handle is this thread's, and no joiner frees the
        // packet before the state says `DONE` — the lines below are the
        // last that read it, and `pid` is read first.
        unsafe {
            key::destroy_tls();
            let pid = (*this.0).pid.load(Acquire);
            let pid = match (*this.0).state.swap(DONE, AcqRel) {
                DETACHED => {
                    let pid = (*this.0).pid.load(Acquire);
                    Packet::free(this.0);
                    pid
                }
                _ => pid,
            };
            // Out of the family: no exit will end this thread now.
            family::leave(pid);
            raw::exits(b"");
        }
    }

    /// Wait for the thread to end, and free what the join shared: `Err`
    /// when the thread ended without its last step.
    ///
    /// The handle is consumed without its drop: the packet is freed here,
    /// once.
    pub(crate) fn join(self) -> Result<(), Box<dyn Any + Send>> {
        let this = ManuallyDrop::new(self);
        // SAFETY: the handle is consumed here, so no other joiner exists,
        // and the packet is this one's to free: a thread that said `DONE`
        // never reads it again, and one that did not is out of the kernel
        // once `wait_for_exit` answers `Ok`.  A wait refused frees nothing
        // and leaves the family as it was: its thread may be alive.
        unsafe {
            let packet = this.0;
            let pid = (*packet).pid.load(Relaxed);
            let mut ended = (*packet).state.load(Acquire) == DONE;
            if ended {
                Packet::free(packet);
            } else {
                // The thread is alive, or it died without its last step:
                // the kernel's answer ends the wait, and the state is read
                // once more.
                match os::wait_for_exit(pid) {
                    Ok(()) => {
                        ended = (*packet).state.load(Acquire) == DONE;
                        Packet::free(packet);
                    }
                    Err(e) => {
                        return Err(Box::new(format!(
                            "the thread's end could not be waited for: {e}"
                        )));
                    }
                }
            }
            // The thread is gone: nobody's to end.
            family::leave(pid);
            if ended { Ok(()) } else { Err(Box::new(ENDED)) }
        }
    }
}

impl Drop for JoinPacket {
    fn drop(&mut self) {
        // SAFETY: the handle is being dropped; the packet is live until
        // the thread's last step or this one, whichever comes last, frees
        // it — the state word decides which — and `pid` is read first.
        unsafe {
            let pid = (*self.0).pid.load(Relaxed);
            if (*self.0).state.swap(DETACHED, AcqRel) == DONE {
                // Past its last word: out of the family, whatever its own
                // leave found.
                family::leave(pid);
                Packet::free(self.0);
            }
        }
    }
}

/// `sleep(2)` for the thread backend: at most `ms` milliseconds.  A note
/// ends a sleep early, and nothing of `std`'s waits on one.
pub(crate) fn sleep_ms(ms: u32) {
    let _ = raw::sleep(ms);
}

/// `yield`: the kernel's `sleep(0)`.
pub(crate) fn yield_now() {
    let _ = raw::sleep(0);
}

/// The bytes of the NUL-terminated string at `p`, without the NUL.
///
/// # Safety
///
/// `p` must point to a NUL-terminated string that stays readable until its
/// terminator is reached.
unsafe fn c_str(p: *const u8) -> &'static [u8] {
    let mut n = 0;
    // SAFETY: the caller guarantees the terminator is reached.
    while unsafe { p.add(n).read() } != 0 {
        n += 1;
    }
    // SAFETY: `p` is valid for the `n` bytes before the terminator.
    unsafe { crate::slice::from_raw_parts(p, n) }
}

// Processes.  What is raw in a spawn lives here, as
// the thread's does; `sys::process::r9` holds the rest and no `unsafe`.

/// The flags a child is forked under (`port/src/rfork.rs`): a process of
/// its own, with a copy of the descriptor table (what it dup's onto 0, 1
/// and 2 is its own doing), of the name space (its directory) and of the
/// environment group (the variables it writes), in a note group and a
/// rendezvous group of its own.
const PROCESS_FORK: usize =
    raw::RFPROC | raw::RFFDG | raw::RFNAMEG | raw::RFENVG | raw::RFNOTEG | raw::RFREND;

/// The image an `exec(2)` replaces this process with: the program and its
/// arguments, each NUL-terminated, and the kernel's array over them — a
/// NULL-terminated array of pointers, one to each argument's own bytes
/// (`x86_64/src/syscall.rs`: `copy_exec_args`).  Made here, where every
/// pointer is into the block it names and nothing moves afterwards, so
/// that the exec below is safe to call.
pub(crate) struct Exec {
    program: Vec<u8>,
    /// Read through `argv` alone: every pointer there names a string here.
    #[expect(dead_code, reason = "the strings `argv` points into: keeping them is what it is for")]
    args: Vec<Vec<u8>>,
    argv: Vec<usize>,
}

impl Exec {
    /// The program and the arguments as a spawn spells them.  A name the
    /// kernel could not read whole is refused here, before any fork: one
    /// too long, or one with a NUL inside — where the kernel would stop.
    pub(crate) fn new<'a>(
        program: &[u8],
        args: impl IntoIterator<Item = &'a [u8]>,
    ) -> io::Result<Exec> {
        if program.len() >= raw::PATHMAX {
            return Err(io::const_error!(
                io::ErrorKind::InvalidInput,
                "the program's name is too long"
            ));
        }
        let program = terminated(program)?;
        let args: Vec<Vec<u8>> = args.into_iter().map(terminated).collect::<io::Result<_>>()?;
        let mut argv = Vec::with_capacity(args.len() + 1);
        argv.extend(args.iter().map(|arg| arg.as_ptr() as usize));
        argv.push(0);
        Ok(Exec { program, args, argv })
    }

    /// `exec(2)`: this process becomes the image.  It returns only when
    /// the exec failed — `false`, the reason in `errstr(2)`, the old image
    /// intact; on success nothing here returns, the process being the new
    /// image's from the kernel's own return.
    pub(crate) fn exec(&self) -> bool {
        // SAFETY: EXEC takes the program and the argv.  `program` ends in
        // one NUL and holds no other, as every name the kernel takes does;
        // `argv` is this image's own array — every element but the last a
        // pointer into a string of this image's, alive here and unmoved
        // since they were made, each NUL-terminated, and the last NULL.
        unsafe { raw::exec(&self.program, self.argv.as_ptr() as *const *const u8) == 0 }
    }
}

/// The bytes with one NUL after them, or the error of a NUL inside.
fn terminated(bytes: &[u8]) -> io::Result<Vec<u8>> {
    if bytes.contains(&0) {
        return Err(io::const_error!(
            io::ErrorKind::InvalidInput,
            "a name or an argument of the spawn holds a NUL"
        ));
    }
    let mut out = Vec::with_capacity(bytes.len() + 1);
    out.extend_from_slice(bytes);
    out.push(0);
    Ok(out)
}

/// The fork of a process spawn: the parent gets the child's pid, and the
/// child — a copy of this process, in the groups `PROCESS_FORK` names —
/// runs `child`, which never returns: the spawn's dup's its streams, sets
/// its directory and its environment, and execs.
///
/// What crosses is a closure, and it runs in the child's copy: a lock
/// another thread held at the fork is held by nobody there, so the child
/// must touch no lock and no heap of the parent's.  That is a discipline
/// and not a safety property — the copy is a whole address space, and
/// nothing safe in it is made unsafe by being a copy.
pub(crate) fn fork_child(child: impl FnOnce() -> !) -> io::Result<u32> {
    // SAFETY: RFORK returns twice under RFPROC — in the parent with the
    // child's pid, in the child with 0, on a copy of this stack — and the
    // child's return goes into `child`, which never returns.
    let pid = unsafe { raw::rfork(PROCESS_FORK) };
    if pid == 0 {
        child();
    }
    if pid == -1 {
        return Err(cvt(pid).unwrap_err());
    }
    Ok(pid as u32)
}

/// The flags `std::os::r9::fork` forks under: the donor's `fork(2)`
/// (libc/9sys/fork.c) — a process of its own, with a copy of the
/// descriptor table, in a rendezvous group of its own.  Its name space,
/// its environment group and its note group stay its parent's.
pub(crate) const FORK: usize = raw::RFPROC | raw::RFFDG | raw::RFREND;

/// `std::os::r9::fork`: the parent gets the
/// child's pid, and the child — a copy of this process under the flags
/// `flag` names — runs `child`, which never returns.  Unlike a spawn's,
/// this child stays in the image, so it takes leave of its parent's arena
/// first (the allocator's `left_the_parent`): a `shared` segment is one
/// page map for every process that forks with it attached, and the
/// child's copy of the allocator's bookkeeping would describe the
/// parent's pages.  The discipline of `fork_child` stands: the child
/// touches no lock of the parent's — a lock another thread held at the
/// fork is held by nobody there.
pub(crate) fn fork_under(flag: usize, child: impl FnOnce() -> !) -> io::Result<u32> {
    // SAFETY: RFORK returns twice under RFPROC — in the parent with the
    // child's pid, in the child with 0, on a copy of this stack — and the
    // child's return goes into `child`, which never returns.
    let pid = unsafe { raw::rfork(flag) };
    if pid == 0 {
        // This child stays in the image, and its copy of the family's
        // threads names the parent's: its exit must not end
        // them.
        family::clear();
        crate::sys::alloc::left_the_parent();
        child();
    }
    if pid == -1 {
        return Err(cvt(pid).unwrap_err());
    }
    Ok(pid as u32)
}

/// The arguments of the process, from the `[argc][argv…]` block the kernel
/// seeded at the top of the stack and `init` remembered.
pub(crate) fn arguments() -> Vec<OsString> {
    let argc = ARGC.load(crate::sync::atomic::Ordering::Relaxed);
    let argv = ARGV.load(crate::sync::atomic::Ordering::Relaxed);
    let mut out = Vec::with_capacity(argc.max(0) as usize);
    for i in 0..argc {
        // SAFETY: the kernel seeded `argc` pointers behind `argv`, each to
        // a NUL-terminated string, in the top page of the seed stack —
        // which stays mapped for the process's life (it holds the Tos, and
        // nothing unmaps it).  `i` is below `argc`.  r9's `OsStr` is bytes,
        // any bytes.
        unsafe {
            out.push(OsString::from_encoded_bytes_unchecked(c_str(argv.offset(i).read()).to_vec()));
        }
    }
    out
}

// Descriptors (`std::os::fd`).  A handle of the r9 backends
// keeps its descriptor as a number (`sys::fs::File`, a pipe's end, a
// socket's conversation), and these three are where a number becomes one
// of `std::os::fd`'s types.  Each takes the caller's word for what no
// signature can carry — that the descriptor is open, and who closes it — so
// each is here, in the floor, and nowhere else: the overlay's other files
// reach a descriptor only through them and `raw`'s wrappers.

/// A descriptor adopted: the `OwnedFd` that closes it when dropped.  The
/// caller hands over a descriptor nobody else will close — one the kernel
/// has just returned (`dup(2)`), or one taken out of a handle that is not
/// dropped after (`sys::fs::File`'s and a pipe's `into_inner`).
pub(crate) fn adopt(fd: usize) -> OwnedFd {
    // SAFETY: the caller hands over the descriptor's one ownership, and it
    // is open — a number the kernel gave, or one a closing handle held.
    unsafe { OwnedFd::from_raw_fd(fd as RawFd) }
}

/// A handle's descriptor, borrowed for as long as the handle is: the
/// handle keeps it open and is the one that closes it.
pub(crate) fn borrowed<T: ?Sized>(_holder: &T, fd: usize) -> BorrowedFd<'_> {
    // SAFETY: the holder's type keeps `fd` open until it is dropped, and
    // the borrow ends before that — the caller's word, which is why this
    // is the floor's.
    unsafe { BorrowedFd::borrow_raw(fd as RawFd) }
}

/// A standard stream's descriptor as `AsFd` gives it — 0, 1 or 2, the
/// three the kernel preopens for every process (`x86_64/src/proc.rs`:
/// `preopen_cons_fds`) and nothing in this std closes.  Another number is
/// a caller's mistake, and panics.
pub(crate) fn stdio_fd(stream: u8) -> BorrowedFd<'static> {
    assert!(stream <= 2, "r9 rt::stdio_fd: not a standard stream");
    // SAFETY: the kernel preopened the three before the program ran and
    // the std never closes them, so the borrow outlives every caller.
    unsafe { BorrowedFd::borrow_raw(stream as RawFd) }
}
