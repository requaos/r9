//! The entry point of every r9 user program, the kernel's seed block read
//! back, and — since plan 09-08 — the raw half of the thread backend: the
//! fork, the packet a join is made of, and the entry the thread runs on
//! the stack of its own; and — since plan 09-11 — the raw half of the
//! process backend: the fork a child is made by and the exec that makes
//! it its own image; and — since plan 09-19 — the three ways a raw
//! descriptor number becomes one of `std::os::fd`'s types.  It lives in
//! `std`, so a program links nothing but `std` and its own code.
//!
//! A floor module (Phase 9's D-08): the entry point is module assembly,
//! and the seed block, the Tos page's slot and the packet are reached
//! through raw pointers.  Every `unsafe` is under its `SAFETY:` comment.

use crate::boxed::Box;
use crate::ffi::OsString;
use crate::io;
use crate::mem::ManuallyDrop;
use crate::os::fd::{BorrowedFd, FromRawFd, OwnedFd, RawFd};
use crate::ptr::{self, null_mut};
use crate::sync::atomic::AtomicUsize;
use crate::sync::atomic::Ordering::AcqRel;
use crate::thread::ThreadInit;
use crate::vec::Vec;

use super::os;
use super::raw;
use super::{ARGC, ARGV, cvt};
use crate::sys::thread_local::key;

// The entry point, alone in its section: `.text` is 16-byte aligned, and
// `_start` is the image's first byte (0x200000, the linker script's
// `.entry`), as it was the a.out text's first byte (0x200028) until the
// kernel loaded ELF64 by its header, which names the entry wherever it
// is (plan 09-18).  The kernel enters with the Tos pointer in AX and the `[argc][argv…]` block at SP;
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

/// `_start`'s last call, with what the C `main` returned: `main`'s code,
/// which the runtime's start-up hands back.  `exit` spells it in the exit
/// message.  Never returns.
///
/// Until 2026-12-06 the entry fell through to `exits(nil)` here, whatever
/// `main` had returned: a program whose `main` returned — `fn main() ->
/// ExitCode` — exited with the empty message, which reads as success.  No
/// program had returned its code before `wc`'s port, the first written as
/// a core and a shell.
#[unsafe(no_mangle)]
extern "C" fn r9_main_returned(code: i32) -> ! {
    os::exit(code)
}

// Threads (plan 09-08, Phase 9's D-03).  A thread is a process the std
// forks with RFMEM: the family shares its heap and its statics, so a
// packet on the heap is one object in the spawning thread and the thread.
// What is raw in it lives here; `sys::thread::r9` holds the rest and no
// `unsafe`.

/// The packet's state, one word the thread and its joiner exchange.
const RUNNING: usize = 0;
const WAITING: usize = 1;
const DONE: usize = 2;
const DETACHED: usize = 3;

/// What the spawning thread and the thread share for the join: the
/// thread's start-up box until the thread takes it (then null), its entry,
/// and the state.
struct Packet {
    state: AtomicUsize,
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
        let stack = stack.max(MIN_STACK_SIZE).next_multiple_of(os::page_size());
        Ok(Thread(spawn(stack, init, thread_start)?))
    }

    /// Wait for the thread to end, and free what the join shared.
    pub fn join(self) {
        self.0.join();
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
/// record to the parent, and (r9's `RFSTACK`, plan 09-16) the spawning
/// thread's stack pages the child's too: a `thread::scope`'s thread reads
/// and writes the frame that lent it what it borrowed, as a thread of one
/// address space does, where a copy made at the fork left it a copy.  The
/// Tos page stays the child's own (a thread-local pointer of its own,
/// Phase 9's D-03), and the fork copies the two segments attached here for
/// the child, the spawner letting its own copies go at once; the kernel
/// frees the child's at its exit.  Both carry `SG_CEXEC` (plan 09-11): a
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
    let packet = Box::into_raw(Box::new(Packet {
        state: AtomicUsize::new(RUNNING),
        init: Box::into_raw(init),
        start,
    }));
    let base = match cvt(raw::segattach(raw::SG_CEXEC, b"memory\0", 0, stack)) {
        Ok(base) => base,
        Err(err) => {
            // SAFETY: the spawn never happened: this process is the packet's last.
            unsafe { Packet::free(packet) };
            return Err(err);
        }
    };
    let guard = raw::SG_RONLY | raw::SG_CEXEC;
    if raw::segattach(guard, b"memory\0", base - page, page) != (base - page) as isize {
        // SAFETY: the segment was attached a line ago and nothing of this
        // process's is in it.
        unsafe { raw::segdetach(base) };
        // SAFETY: no thread was made: this process is the packet's last.
        unsafe { Packet::free(packet) };
        return Err(cvt(-1).unwrap_err());
    }
    // The fork (plan 09-16): RFSTACK shares this thread's stack pages
    // with the child and starts it on the stack attached for it, so the
    // call returns here once, in this process, with the child's pid — the
    // child enters `thread_entry` on its own stack and never comes back.
    // SAFETY: the flag carries RFPROC, RFMEM and RFSTACK; `base + stack`
    // is the top of a stack the fork maps for the child — its copy of the
    // segment attached above, which no other thread runs on — 16 bytes
    // aligned with the whole segment's room under it; `thread_entry`
    // takes the packet and never returns; and no lock is held across the
    // call (the allocator's and the standard streams' are free), so the
    // child inherits none taken.
    let pid = unsafe {
        raw::rfork_stack(
            raw::RFPROC | raw::RFMEM | raw::RFNOWAIT | raw::RFSTACK,
            base + stack,
            thread_entry,
            packet.cast(),
        )
    };
    // The spawner's copies go: the child's are its own.
    // SAFETY: no pointer into the segment was taken on this side.
    unsafe { raw::segdetach(base) };
    // SAFETY: as above.
    unsafe { raw::segdetach(base - page) };
    if pid == -1 {
        // SAFETY: the spawn failed: this process is the packet's last.
        unsafe { Packet::free(packet) };
        return Err(cvt(-1).unwrap_err());
    }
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
    /// destructors, the join's last word, and `exits` — with the empty
    /// message, as a thread that ended has nothing to say.
    pub(crate) fn exit(self) -> ! {
        // The handle is consumed without its drop: the packet is freed
        // here, once, if at all.
        let this = ManuallyDrop::new(self);
        // SAFETY: the handle is this thread's, and no joiner frees the
        // packet before the state says `DONE` — the line below is the
        // last that reads it.
        unsafe {
            key::destroy_tls();
            match (*this.0).state.swap(DONE, AcqRel) {
                WAITING => {
                    raw::rendezvous(this.0 as usize, 0);
                }
                DETACHED => Packet::free(this.0),
                _ => {}
            }
            raw::exits(b"");
        }
    }

    /// Wait for the thread to end, and free what the join shared.
    ///
    /// The handle is consumed without its drop: the packet is freed here,
    /// once.
    pub(crate) fn join(self) {
        let this = ManuallyDrop::new(self);
        // SAFETY: the handle is consumed here, so no other joiner exists;
        // the packet is live until the last line frees it — the thread
        // leaves it alone once the state says `DONE`.
        unsafe {
            let packet = this.0;
            if (*packet).state.swap(WAITING, AcqRel) == RUNNING {
                // The thread has not ended: it finds `WAITING` and
                // rendezvouses.  (It may have parked first: the kernel's
                // rendezvous is symmetric.)
                raw::rendezvous(packet as usize, 0);
            }
            Packet::free(packet);
        }
    }
}

impl Drop for JoinPacket {
    fn drop(&mut self) {
        // SAFETY: the handle is being dropped; the packet is live until
        // the thread's last step or this one, whichever comes last, frees
        // it — the state word decides which.
        unsafe {
            if (*self.0).state.swap(DETACHED, AcqRel) == DONE {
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

// Processes (plan 09-11, STD-05).  What is raw in a spawn lives here, as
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

/// The fork of `std::os::r9::fork` (plan 09-19): the parent gets the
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

// Descriptors (plan 09-19, `std::os::fd`).  A handle of the r9 backends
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
