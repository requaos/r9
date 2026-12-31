//! Raw r9 syscall ABI for x86_64, aarch64 and riscv64.
//!
//! The contracts r9's kernel freezes (x86_64/src/syscall.rs and
//! aarch64/src/syscall.rs; Harvey amd64/ABI.md and arm64/ABI.md, "Wire
//! contract"): on x86_64 the syscall number rides in BP, the arguments sit
//! in 8-byte slots at user SP+8 upward (SP+0 is the stub's return-address
//! slot), the trap is `SYSCALL`, and the result returns in AX — -1 with a
//! message for `errstr(2)` on failure.  On aarch64 the number rides in x0,
//! the arguments at user SP+8 upward (SP+0 is the reserved LR slot), the
//! trap is `SVC #0`, and the result returns in x0.  Neither ABI takes the
//! arguments in registers, so a wrapper written against the C ABI moves
//! its register arguments onto the stack itself: every wrapper is a naked
//! function.
//!
//! This is the one module that names a syscall.  Everything it offers the
//! rest of the overlay is safe to call — the buffers are slices, a name is
//! checked here to be NUL-terminated with no NUL inside — except the six
//! that change what an address means or who is running: `brk`, which moves
//! the break under live memory and is the allocator's to reason about;
//! `rfork` and `rfork_stack`, which return in two processes (`rfork_here`
//! is the call without `RFPROC`, and returns once); `exec`, which
//! takes an array of pointers the kernel reads in this process's memory;
//! and `segdetach` and `segfree`, which take mappings and their contents
//! away.
//!
//! The kernel masks int-width arguments to 32 bits itself; a count wider
//! than that would be truncated, so the wrappers refuse it.
//!
//! Two things in here name no syscall: the clocks — the
//! processor's counter and the rate the kernel writes in the Tos — which
//! are the floor's because they are what the kernel hands the process,
//! read at addresses and instructions only a floor should name.
//!
//! Some wrappers are used only by `no_std` programs that include this
//! file by path, so they appear unused in `std`. The `overlay_lints` check
//! in xtask verifies `SAFETY:` comments in this file.

#![allow(dead_code)]

use core::sync::atomic::{AtomicUsize, Ordering};

/// Syscall numbers (Harvey sys/src/libc/9syscall/sys.h), as r9's
/// `DISPATCH` table indexes them.
mod nr {
    pub const CLOSE: usize = 4;
    pub const EXITS: usize = 8;
    pub const OPEN: usize = 14;
    pub const RFORK: usize = 19;
    pub const BRK: usize = 24;
    pub const SEGATTACH: usize = 30;
    pub const SEGDETACH: usize = 31;
    pub const SEGFREE: usize = 32;
    pub const ERRSTR: usize = 41;
    pub const AWAIT: usize = 47;
    pub const PREAD: usize = 50;
    pub const PWRITE: usize = 51;
    pub const SYNC: usize = 52;
    pub const CHDIR: usize = 3;
    pub const DUP: usize = 5;
    pub const CREATE: usize = 22;
    pub const FD2PATH: usize = 23;
    pub const REMOVE: usize = 25;
    // Untimed parks use rendezvous; joins use `waitstop` on `#p`.
    pub const SLEEP: usize = 17;
    pub const RENDEZVOUS: usize = 34;
    // A timed park wakes on a note.
    pub const NOTIFY: usize = 28;
    pub const NOTED: usize = 29;
    pub const SEEK: usize = 39;
    pub const STAT: usize = 42;
    pub const FSTAT: usize = 43;
    pub const WSTAT: usize = 44;
    pub const FWSTAT: usize = 45;
    pub const EXEC: usize = 7;
    pub const PIPE: usize = 21;
    // Mount argument order: fd, afd, mount point, flags, attach name.
    pub const BIND: usize = 2;
    pub const UNMOUNT: usize = 35;
    pub const MOUNT: usize = 46;
}

/// Plan 9 ERRMAX: the most an error or exit message carries, NUL included.
pub const ERRMAX: usize = 128;

/// The kernel's longest name (`PATHMAX`, `port/src/namec.rs`): no path
/// reaches further, and no name `fd2path(2)` writes back does either.
pub const PATHMAX: usize = 16 * 1024;

// Open modes (`port/src/dat.rs`, the donor's): three access modes, then the
// bits that change what an open or a create does.
pub const OREAD: usize = 0;
pub const OWRITE: usize = 1;
pub const ORDWR: usize = 2;
/// An existing file is opened emptied.
pub const OTRUNC: usize = 16;
/// `create(2)`: the name must not exist — it is refused, not opened.
pub const OEXCL: usize = 4096;
/// `open(2)`: the descriptor leaves the table at `exec(2)` — Plan 9's
/// close-on-exec.  The kernel keeps the mark on the chan and sweeps it in
/// the exec (`x86_64/src/exec.rs`: `close_on_exec_fds`).
pub const OCEXEC: usize = 32;
/// `open(2)`, `create(2)`: the name goes when the last reference to this
/// open does — a service posted in `#s`, a file of `#e` (the kernel keeps
/// the open's references; a file server's answer to the bit is its own).
pub const ORCLOSE: usize = 64;
/// `create(2)`'s permission word: the name is made a directory.
pub const DMDIR: usize = 0x8000_0000;

// `bind(2)`'s and `mount(2)`'s flags (`port/src/dat.rs`, the donor's): a
// position in a union, in two bits, and the rest.
/// What is bound takes the place of what was there.
pub const MREPL: usize = 0;
/// What is bound goes before what was there: tried first in a union.
pub const MBEFORE: usize = 1;
/// What is bound goes after what was there: tried after it in a union.
pub const MAFTER: usize = 2;
/// A create in a union reaches what is bound.
pub const MCREATE: usize = 4;
/// A mount's cache is kept (the donor's flag for a disk; what the kernel
/// makes of it is the kernel's).
pub const MCACHE: usize = 0x10;
/// mount(2) only: seal the session with 9P2000.aead through factotum.
pub const MAEAD: usize = 0x40;

// `segattach(2)`'s and `rfork(2)`'s words (`port/src/attach.rs`,
// `port/src/rfork.rs`; the donor's libc.h).
/// `segattach(2)`: the segment maps read-only — a stack's guard page.
pub const SG_RONLY: usize = 0o40;
/// `segattach(2)`: the segment is detached when the process execs — a
/// thread's stack and its guard, which an exec'd image has no thread for
/// (`port/src/attach.rs`; released in `x86_64/src/exec.rs`).
pub const SG_CEXEC: usize = 0o100;
/// `rfork(2)`: a new process.
pub const RFPROC: usize = 1 << 4;
/// `rfork(2)`: the data segment and bss are the parent's pages.
pub const RFMEM: usize = 1 << 5;
/// `rfork(2)`: the child posts no wait record to the parent.
pub const RFNOWAIT: usize = 1 << 6;
/// r9 `rfork(2)` flag: the process refuses every
/// channel backed by the cleartext legacy gateway — walk, open, bind and
/// mount answer `permission denied`.
pub const RFNOLEGACY: usize = 1 << 18;
/// r9 `rfork(2)` flag: with `RFPROC | RFMEM` the child is a
/// thread of the parent's address space — the parent's stack pages are
/// the child's (x86_64's Tos page excepted, and the attached segment the
/// parent runs on shared from then on), and the child starts on the stack
/// pointer that is the call's second argument (`rfork_stack`).
pub const RFSTACK: usize = 1 << 19;
// The rest of the flag set (`port/src/rfork.rs`; Harvey's bits): a set bit
// gives the child a group of its own, a clear one shares the parent's.
/// `rfork(2)`: the child's descriptor table is a copy.
pub const RFFDG: usize = 1 << 2;
/// `rfork(2)`: the child's name space is a copy.
pub const RFNAMEG: usize = 1 << 0;
/// `rfork(2)`: the child's environment group is a copy.
pub const RFENVG: usize = 1 << 1;
/// `rfork(2)`: the child is in a note group of its own.
pub const RFNOTEG: usize = 1 << 3;
/// `rfork(2)`: the child is in a rendezvous group of its own.
pub const RFREND: usize = 1 << 13;
// The three that take a copy away instead of making one: the caller's —
// or, under `RFPROC`, the child's — group is a new, empty one.
/// `rfork(2)`: no copy of the name space is made.
pub const RFCNAMEG: usize = 1 << 10;
/// `rfork(2)`: no copy of the environment group is made.
pub const RFCENVG: usize = 1 << 11;
/// `rfork(2)`: no copy of the descriptor table is made.
pub const RFCFDG: usize = 1 << 12;

// `noted(2)`'s actions (the donor's libc.h).
/// `noted(2)`: the code the note found goes on.
pub const NCONT: usize = 0;
/// `noted(2)`: the note's default action — the process ends with it.
pub const NDFLT: usize = 1;
/// The note a timed park's waker posts to the waiter: the one
/// `note_handler` answers `NCONT`.
pub const WAKE_NOTE: &[u8] = b"r9std: wake";

// The wire itself.  The kernel's two shapes:
//
// - x86_64 (`x86_64/src/syscall.rs`): the number rides in BP, the
//   arguments sit in 8-byte slots at user SP+8 upward (SP+0 is the
//   stub's return-address slot), the trap is `SYSCALL`, and the result
//   returns in AX.  Each x86_64 wrapper pushes its arguments below a copy
//   of its return address, so that at the `syscall` the kernel finds the
//   return-address slot at [rsp] and the arguments from [rsp+8] upward;
//   BP, which carries the number, is saved and restored around it.
// - aarch64 (`aarch64/src/syscall.rs`, Harvey `arm64/ABI.md`): the
//   number rides in x0, the arguments sit at user SP+8 upward (SP+0 is
//   the reserved LR slot), the trap is `SVC #0`, and the result returns
//   in x0.  Each aarch64 wrapper lowers SP by a 16-byte-aligned frame and
//   stores its C-ABI argument registers at [sp+8] upward; x0 already
//   carries the number.  The kernel restores x30 from the trap frame, so
//   the stub's `ret` goes back where its caller left it.
// - riscv64 (`riscv64/src/syscall.rs`): the number rides in a7, the
//   arguments in a0..a4, the trap is `ecall`, and the result returns in
//   a0.  Each wrapper moves its C-ABI register arguments into the wire
//   registers and returns with `ret`; no stack argument block is used.

/// The trap with no argument.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with no arguments.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn sys0(nr: usize) -> isize {
    core::arch::naked_asm!(
        "push rbp",
        "push qword ptr [rsp + 8]",
        "mov rbp, rdi",
        "syscall",
        "add rsp, 8",
        "pop rbp",
        "ret",
    )
}

/// The trap with one argument.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with one argument.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn sys1(nr: usize, a0: usize) -> isize {
    core::arch::naked_asm!(
        "push rbp",
        "push rsi",
        "push qword ptr [rsp + 16]",
        "mov rbp, rdi",
        "syscall",
        "add rsp, 16",
        "pop rbp",
        "ret",
    )
}

/// The trap with two arguments.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with two arguments.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn sys2(nr: usize, a0: usize, a1: usize) -> isize {
    core::arch::naked_asm!(
        "push rbp",
        "push rdx",
        "push rsi",
        "push qword ptr [rsp + 24]",
        "mov rbp, rdi",
        "syscall",
        "add rsp, 24",
        "pop rbp",
        "ret",
    )
}

/// The trap with three arguments.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with three arguments.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn sys3(nr: usize, a0: usize, a1: usize, a2: usize) -> isize {
    core::arch::naked_asm!(
        "push rbp",
        "push rcx",
        "push rdx",
        "push rsi",
        "push qword ptr [rsp + 32]",
        "mov rbp, rdi",
        "syscall",
        "add rsp, 32",
        "pop rbp",
        "ret",
    )
}

/// The trap with four arguments.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with four arguments.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn sys4(nr: usize, a0: usize, a1: usize, a2: usize, a3: usize) -> isize {
    core::arch::naked_asm!(
        "push rbp",
        "push r8",
        "push rcx",
        "push rdx",
        "push rsi",
        "push qword ptr [rsp + 40]",
        "mov rbp, rdi",
        "syscall",
        "add rsp, 40",
        "pop rbp",
        "ret",
    )
}

/// The trap with five arguments — `mount(2)`'s, the kernel's widest
/// (`sargs` reads at most five).
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with five arguments.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn sys5(
    nr: usize,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
) -> isize {
    core::arch::naked_asm!(
        "push rbp",
        "push r9",
        "push r8",
        "push rcx",
        "push rdx",
        "push rsi",
        "push qword ptr [rsp + 48]",
        "mov rbp, rdi",
        "syscall",
        "add rsp, 48",
        "pop rbp",
        "ret",
    )
}

/// The aarch64 trap with no argument.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with no arguments.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn sys0(nr: usize) -> isize {
    core::arch::naked_asm!(
        "sub sp, sp, #16",
        "svc #0",
        "add sp, sp, #16",
        "ret",
    )
}

/// The aarch64 trap with one argument (the frame holds the reserved LR
/// slot and the one argument).
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with one argument.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn sys1(nr: usize, a0: usize) -> isize {
    core::arch::naked_asm!(
        "sub sp, sp, #16",
        "str x1, [sp, #8]",
        "svc #0",
        "add sp, sp, #16",
        "ret",
    )
}

/// The aarch64 trap with two arguments.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with two arguments.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn sys2(nr: usize, a0: usize, a1: usize) -> isize {
    core::arch::naked_asm!(
        "sub sp, sp, #32",
        "str x1, [sp, #8]",
        "str x2, [sp, #16]",
        "svc #0",
        "add sp, sp, #32",
        "ret",
    )
}

/// The aarch64 trap with three arguments.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with three arguments.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn sys3(nr: usize, a0: usize, a1: usize, a2: usize) -> isize {
    core::arch::naked_asm!(
        "sub sp, sp, #32",
        "str x1, [sp, #8]",
        "str x2, [sp, #16]",
        "str x3, [sp, #24]",
        "svc #0",
        "add sp, sp, #32",
        "ret",
    )
}

/// The aarch64 trap with four arguments.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with four arguments.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn sys4(nr: usize, a0: usize, a1: usize, a2: usize, a3: usize) -> isize {
    core::arch::naked_asm!(
        "sub sp, sp, #48",
        "str x1, [sp, #8]",
        "str x2, [sp, #16]",
        "str x3, [sp, #24]",
        "str x4, [sp, #32]",
        "svc #0",
        "add sp, sp, #48",
        "ret",
    )
}

/// The aarch64 trap with five arguments — `mount(2)`'s, the kernel's
/// widest (`sargs` reads at most five): the reserved LR slot and five
/// arguments are 48 bytes exactly.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with five arguments.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn sys5(
    nr: usize,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
) -> isize {
    core::arch::naked_asm!(
        "sub sp, sp, #48",
        "str x1, [sp, #8]",
        "str x2, [sp, #16]",
        "str x3, [sp, #24]",
        "str x4, [sp, #32]",
        "str x5, [sp, #40]",
        "svc #0",
        "add sp, sp, #48",
        "ret",
    )
}

/// The riscv64 trap with no argument.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with no arguments.
#[cfg(target_arch = "riscv64")]
#[unsafe(naked)]
unsafe extern "C" fn sys0(nr: usize) -> isize {
    core::arch::naked_asm!("mv a7, a0", "ecall", "ret")
}

/// The riscv64 trap with one argument.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with one argument.
#[cfg(target_arch = "riscv64")]
#[unsafe(naked)]
unsafe extern "C" fn sys1(nr: usize, a0: usize) -> isize {
    core::arch::naked_asm!("mv a7, a0", "mv a0, a1", "ecall", "ret")
}

/// The riscv64 trap with two arguments.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with two arguments.
#[cfg(target_arch = "riscv64")]
#[unsafe(naked)]
unsafe extern "C" fn sys2(nr: usize, a0: usize, a1: usize) -> isize {
    core::arch::naked_asm!(
        "mv t0, a0",
        "mv a0, a1",
        "mv a1, a2",
        "mv a7, t0",
        "ecall",
        "ret",
    )
}

/// The riscv64 trap with three arguments.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with three arguments.
#[cfg(target_arch = "riscv64")]
#[unsafe(naked)]
unsafe extern "C" fn sys3(nr: usize, a0: usize, a1: usize, a2: usize) -> isize {
    core::arch::naked_asm!(
        "mv t0, a0",
        "mv t1, a1",
        "mv t2, a2",
        "mv a0, t1",
        "mv a1, t2",
        "mv a2, a3",
        "mv a7, t0",
        "ecall",
        "ret",
    )
}

/// The riscv64 trap with four arguments.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with four arguments.
#[cfg(target_arch = "riscv64")]
#[unsafe(naked)]
unsafe extern "C" fn sys4(nr: usize, a0: usize, a1: usize, a2: usize, a3: usize) -> isize {
    core::arch::naked_asm!(
        "mv t0, a0",
        "mv t1, a1",
        "mv t2, a2",
        "mv t3, a3",
        "mv a0, t1",
        "mv a1, t2",
        "mv a2, t3",
        "mv a3, a4",
        "mv a7, t0",
        "ecall",
        "ret",
    )
}

/// The riscv64 trap with five arguments — `mount(2)`'s, the kernel's
/// widest (`sargs` reads at most five).
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with five arguments.
#[cfg(target_arch = "riscv64")]
#[unsafe(naked)]
unsafe extern "C" fn sys5(
    nr: usize,
    a0: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
) -> isize {
    core::arch::naked_asm!(
        "mv t0, a0",
        "mv t1, a1",
        "mv t2, a2",
        "mv t3, a3",
        "mv t4, a4",
        "mv t5, a5",
        "mv a0, t1",
        "mv a1, t2",
        "mv a2, t3",
        "mv a3, t4",
        "mv a4, t5",
        "mv a7, t0",
        "ecall",
        "ret",
    )
}

/// A name as the kernel takes it: NUL-terminated, with no NUL inside.
fn name(path: &[u8]) -> &[u8] {
    debug_assert!(
        path.last() == Some(&0) && !path[..path.len().saturating_sub(1)].contains(&0),
        "r9 raw: a name must end in one NUL and hold no other"
    );
    path
}

/// A buffer's size as the kernel takes it: an int, so at most 32 bits.
fn size(buf: &[u8]) -> usize {
    let n = buf.len().min(u32::MAX as usize);
    debug_assert!(n == buf.len(), "r9 raw: a size past 32 bits");
    n
}

/// The offset that means "streaming": use and advance the file offset.
pub const STREAM: usize = usize::MAX;

/// `exits(2)`: never returns.  The message reaches the kernel NUL-terminated
/// and at most ERRMAX − 1 bytes long (a longer one is cut).
pub fn exits(msg: &[u8]) -> ! {
    let mut buf = [0u8; ERRMAX];
    let n = msg.len().min(ERRMAX - 1);
    buf[..n].copy_from_slice(&msg[..n]);
    // SAFETY: EXITS takes one argument, the message; `buf` is alive
    // through the call (the borrow after it says so), and it never returns.
    unsafe {
        sys1(nr::EXITS, buf.as_ptr() as usize);
    }
    let _ = &buf;
    unreachable!("exits returned")
}

/// `errstr(2)`: the last error message into `buf`, NUL-terminated by the
/// kernel, at most `buf.len() − 1` bytes of it.
pub fn errstr(buf: &mut [u8]) {
    // SAFETY: ERRSTR takes two arguments, a writable buffer and its size;
    // the slice is writable for exactly its length.
    unsafe {
        sys2(nr::ERRSTR, buf.as_mut_ptr() as usize, buf.len());
    }
}

/// `open(2)` of a path given NUL-terminated, with no NUL inside.
pub fn open(path: &[u8], mode: usize) -> isize {
    // SAFETY: OPEN takes two arguments, the name in this process's memory
    // (NUL-terminated, as checked) and the mode.
    unsafe { sys2(nr::OPEN, name(path).as_ptr() as usize, mode) }
}

/// `close(2)`.
pub fn close(fd: usize) -> isize {
    // SAFETY: CLOSE takes one argument, the descriptor.
    unsafe { sys1(nr::CLOSE, fd) }
}

/// `brk(2)`: the break set absolutely (the `sbrk` arithmetic is the
/// allocator's).
///
/// # Safety
///
/// The break is the end of the heap.  A caller that lowers it under live
/// data, or raises it past what the process may address, has undefined
/// behaviour; the allocator is the one caller that holds those invariants.
pub unsafe fn brk(addr: usize) -> isize {
    // SAFETY: BRK takes one argument, the new break; the caller owns the
    // heap's invariants.
    unsafe { sys1(nr::BRK, addr) }
}

/// `rfork(2)`: the calling process and, under `RFPROC`, a new one — the
/// child's pid to the parent, 0 in the child, -1 with `errstr` set.
///
/// # Safety
///
/// Under `RFPROC` the call returns twice, once in each process, and the
/// child continues from here in a copy of the address space: a caller
/// not built for that has undefined behaviour.
pub unsafe fn rfork(flag: usize) -> isize {
    debug_assert!(flag <= u32::MAX as usize, "r9 raw::rfork: a flag past 32 bits");
    // SAFETY: RFORK takes one argument, the flags; what returning in two
    // processes means is the caller's.
    unsafe { sys1(nr::RFORK, flag) }
}

/// `rfork(2)` for a thread (r9's `RFSTACK`): the trap with the
/// flag and the stack pointer the child starts on — on the stack after the
/// return address, where the kernel reads its arguments — and, in two
/// registers the kernel hands the child as they stood at the call, the
/// entry the child runs and its one argument.  The parent gets the child's
/// pid, or -1 with `errstr` set; the child does not return from here: it
/// calls `entry(packet)` on the stack `sp` names, and `entry` never
/// returns.
///
/// # Safety
///
/// `flag` must carry `RFPROC | RFMEM | RFSTACK`.  `sp` must be the top of
/// a stack the child may write and no other thread runs on, 16 bytes
/// aligned, with room for one call under it: the child's first return
/// address lands at `sp - 8`.  `entry` must never return, and takes one
/// pointer argument.  The child's stack pointer is `sp` before its first
/// instruction — nothing of the caller's own stack is the child's to use.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
pub unsafe extern "C" fn rfork_stack(
    flag: usize,
    sp: usize,
    entry: unsafe extern "C" fn(*mut core::ffi::c_void) -> !,
    packet: *mut core::ffi::c_void,
) -> isize {
    core::arch::naked_asm!(
        "push rbp",
        "push r12",
        "push r13",
        "push rsi",                   // the second argument: the child's stack pointer
        "push rdi",                   // the first: the flag
        "push qword ptr [rsp + 40]",  // the return address, over the two arguments
        "mov rbp, {rfork}",           // the trap's number, as `sys1` loads it
        "mov r12, rdx",               // the entry, for the child
        "mov r13, rcx",               // the packet, for the child
        "syscall",
        "test rax, rax",
        "jz 2f",
        // The parent.
        "add rsp, 24",
        "pop r13",
        "pop r12",
        "pop rbp",
        "ret",
        // The child: its stack is `sp` already, by the kernel.
        "2:",
        "mov rdi, r13",
        "call r12",                   // never returns
        "ud2",
        rfork = const nr::RFORK,
    )
}

/// `rfork(2)` for a thread, aarch64's wire: the flag and the child's
/// stack pointer go into the kernel's two argument slots; the entry
/// (x2) and the packet (x3) stay in the registers the trap restores, so
/// the child finds them as the caller left them.  The parent returns
/// with the child's pid; the child never returns from here — it calls
/// `entry(packet)` on the stack `sp` names.
///
/// # Safety
///
/// As the x86_64 twin: `flag` must carry `RFPROC | RFMEM | RFSTACK`;
/// `sp` must be the top of a stack the child may write and no other
/// thread runs on, 16 bytes aligned, with room for one call under it;
/// `entry` must never return, and takes one pointer argument.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
pub unsafe extern "C" fn rfork_stack(
    flag: usize,
    sp: usize,
    entry: unsafe extern "C" fn(*mut core::ffi::c_void) -> !,
    packet: *mut core::ffi::c_void,
) -> isize {
    core::arch::naked_asm!(
        "sub sp, sp, #32",
        "str x0, [sp, #8]",   // the first wire argument: the flags
        "str x1, [sp, #16]",  // the second: the child's stack pointer
        "mov x0, {rfork}",    // the trap's number
        "svc #0",
        "cbnz x0, 2f",
        // The child: its stack is `sp` already, by the kernel.
        "mov x0, x3",
        "blr x2",             // never returns
        "brk #0",
        // The parent.
        "2:",
        "add sp, sp, #32",
        "ret",
        rfork = const nr::RFORK,
    )
}

/// `rfork(2)` for a thread, riscv64's wire: a0/a1 carry the flag and
/// the child's stack pointer to the kernel, a2/a3 hold the entry and
/// packet across the trap, and the child starts on the new stack with
/// a0 = 0.
///
/// # Safety
///
/// As the x86_64 twin: `flag` must carry `RFPROC | RFMEM | RFSTACK`;
/// `sp` must be the top of a stack the child may write and no other
/// thread runs on, 16 bytes aligned, with room for one call under it;
/// `entry` must never return, and takes one pointer argument.
#[cfg(target_arch = "riscv64")]
#[unsafe(naked)]
pub unsafe extern "C" fn rfork_stack(
    flag: usize,
    sp: usize,
    entry: unsafe extern "C" fn(*mut core::ffi::c_void) -> !,
    packet: *mut core::ffi::c_void,
) -> isize {
    core::arch::naked_asm!(
        "li a7, {rfork}",
        "ecall",
        "bnez a0, 2f",
        "mv a0, a3",
        "jalr ra, a2, 0",
        "2:",
        "ret",
        rfork = const nr::RFORK,
    )
}

/// `await(2)`: the wait message of the next child that has gone, into
/// `buf`, NUL-terminated by the kernel; the count is the message's
/// length, or -1 with `errstr` set when there is none.
pub fn await_child(buf: &mut [u8]) -> isize {
    let n = buf.len().min(u32::MAX as usize);
    debug_assert!(n == buf.len(), "r9 raw::await: a count past 32 bits");
    // SAFETY: AWAIT takes two arguments, a writable buffer and its size;
    // the slice is writable for exactly `n` bytes.
    unsafe { sys2(nr::AWAIT, buf.as_mut_ptr() as usize, n) }
}

// Processes, pipes and the environment.

/// `exec(2)`: this process becomes `path`, run with `argv` — a NULL-terminated
/// array of pointers, each to a NUL-terminated string: a real argv, as the
/// kernel reads it (`x86_64/src/syscall.rs`: `copy_exec_args`).  Returns only
/// on failure: -1 with `errstr` set, the old image intact.
///
/// # Safety
///
/// `path` is checked here as every name is; `argv` is the caller's to
/// vouch for — it must point into this process's memory, at an array whose
/// every element but the last points at a NUL-terminated string in this
/// process's memory and whose last is NULL, all of it alive at the call —
/// and the kernel reads through every one of them.
pub unsafe fn exec(path: &[u8], argv: *const *const u8) -> isize {
    // SAFETY: EXEC takes two arguments: the name in this process's memory,
    // NUL-terminated as checked, and the array the caller vouches for.
    unsafe { sys2(nr::EXEC, name(path).as_ptr() as usize, argv as usize) }
}

/// `pipe(2)`: a fresh pipe, its two descriptors into `fds` — `[0]` the end
/// read, `[1]` the end written; 0, or -1 with `errstr` set.  The kernel
/// writes two 32-bit words through the one pointer it takes, and the array
/// is exactly that long.
pub fn pipe(fds: &mut [u32; 2]) -> isize {
    // SAFETY: PIPE takes one argument, a writable array of two 32-bit
    // descriptors; the array is writable for exactly its 8 bytes.
    unsafe { sys1(nr::PIPE, fds.as_mut_ptr() as usize) }
}

/// `sleep(2)`: at most `ms` milliseconds, and a yield when it is 0.  A
/// note that arrives while the caller sleeps ends it early: -1 with
/// `errstr` set; 0 at the deadline.
pub fn sleep(ms: u32) -> isize {
    // SAFETY: SLEEP takes one argument, the count in milliseconds as the
    // int it is.
    unsafe { sys1(nr::SLEEP, ms as usize) }
}

/// `rendezvous(2)`: a process of the caller's rendezvous group parked on
/// `tag` is handed `value` and its own stored value returns; with nobody
/// parked there the caller parks on the tag until a peer comes, and the
/// value the peer left returns.  The kernel's one refusal is a bad
/// argument block, which this wrapper never gives it.
pub fn rendezvous(tag: usize, value: usize) -> usize {
    // SAFETY: RENDEZVOUS takes two arguments, both full-width words; the
    // result is the peer's value, never -1 (see above).
    unsafe { sys2(nr::RENDEZVOUS, tag, value) as usize }
}

// Timed parks and `os::r9::note::on_note` share the note handler.

/// The program's note handler, as a fn pointer (0: none): the one
/// `set_note_handler` stores, read by `note_taken`.  A fn pointer has no
/// captures and no state, so it is a word.
static USER_NOTE: AtomicUsize = AtomicUsize::new(0);

/// Installs the program's note handler: a function that answers the
/// `noted(2)` action — `NCONT` to go on, `NDFLT` for the note's default.
/// The one `note_taken` asks after the std's own wake note; a second call
/// replaces the first, and there is no uninstall (a wake note still on its
/// way must find a handler).
pub fn set_note_handler(handler: fn(&[u8]) -> usize) {
    USER_NOTE.store(handler as usize, Ordering::Release);
}

/// The installed handler's answer for `note`, or the note's default action
/// when none is installed.
fn user_action(note: &[u8]) -> usize {
    let handler = USER_NOTE.load(Ordering::Acquire);
    if handler == 0 {
        return NDFLT;
    }
    // SAFETY: the only store of this word is `set_note_handler`'s, and the
    // value it stores is a fn pointer of exactly this type (a `fn` has no
    // captures and no state); a fn pointer of this program's text is
    // valid for the program's life, and the word is never cleared.
    let handler: fn(&[u8]) -> usize = unsafe { core::mem::transmute(handler) };
    handler(note)
}

/// `notify(2)`: this process's notes are handed to `note_handler`, the
/// floor's one — the sync backend's own wake note is answered "go on", the
/// installed handler's answer is taken for every other (its default action
/// when none is), and a handler is never taken back: a wake note still on
/// its way must find one.  Whether the kernel took it.
pub fn notify() -> bool {
    // SAFETY: NOTIFY takes one argument, the handler's address — a
    // function of this program's text, which is what the kernel asks.
    unsafe { sys1(nr::NOTIFY, note_handler as *const () as usize) == 0 }
}

/// `noted(2)`: how the handler answers the note it was given — `NCONT` to
/// go on where the note found the code, `NDFLT` for the note's default
/// action.  Neither returns to a handler in the kernel's keeping: the
/// frame the handler runs on has no return.  A refusal (-1) does return.
fn noted(action: usize) -> isize {
    // SAFETY: NOTED takes one argument, the action as the int it is.
    unsafe { sys1(nr::NOTED, action) }
}

/// The handler in the kernel's call form (`deliver_notes`): Plan 9's, not
/// the C ABI's — the first argument (the saved registers) rides in BP, and
/// the second argument's home is at SP+16.  So the note's address goes
/// where the C ABI keeps its first argument, the stack is aligned as that
/// ABI wants it, and the Rust half is called; it never returns.
///
/// # Safety
///
/// Never called from Rust: the kernel enters it with the frame
/// `deliver_notes` built — the note's address at SP+16, and the stack
/// below it the thread's own to run a call on.
#[cfg(target_arch = "x86_64")]
#[unsafe(naked)]
unsafe extern "C" fn note_handler() -> ! {
    core::arch::naked_asm!(
        "mov rdi, qword ptr [rsp + 16]", // the note's text: the second argument
        "and rsp, -16",
        // The call never returns: what stands after it is only for form.
        "call {}",
        "ud2",
        sym note_taken,
    );
}

/// aarch64's handler frame (`trap.rs::deliver_notes`): x0 is the saved
/// Ureg's address, the note's text's home is at SP+16 (the second
/// argument's home per the arm64 ABI), and the stack is 8-aligned by the
/// builder — so it is aligned to 16 here before the call.  The Rust half
/// never returns.
///
/// # Safety
///
/// Never called from Rust: the kernel enters it with the frame
/// `deliver_notes` built — the note's address at SP+16, and the stack
/// below it the thread's own to run a call on.
#[cfg(target_arch = "aarch64")]
#[unsafe(naked)]
unsafe extern "C" fn note_handler() -> ! {
    core::arch::naked_asm!(
        "mov x10, sp",       // copy sp before any load (safe even if sp were 8-byte aligned)
        "ldr x0, [x10, #16]", // the note's text: the second argument
        "and x9, x10, #-16", // 16-byte align the stack for the call
        "mov sp, x9",
        // The call never returns: what stands after it is only for form.
        "bl {}",
        "brk #0",
        sym note_taken,
    );
}

/// riscv64's handler frame: the kernel enters with a0 naming the note
/// text on the handler's stack; tail-call the C-ABI Rust half.
///
/// # Safety
///
/// Never called from Rust: the kernel enters it with a0 pointing at the
/// NUL-terminated note text and a valid handler stack.
#[cfg(target_arch = "riscv64")]
#[unsafe(naked)]
unsafe extern "C" fn note_handler() -> ! {
    core::arch::naked_asm!("tail {}", sym note_taken);
}

/// What the handler does with a note: the sync backend's wake note is
/// answered `NCONT` before anything else is asked — the code the note
/// found goes on, and nothing else happens — and any other note is the
/// installed handler's (its default action when none is), which ends the
/// process with the note's message when the answer is `NDFLT`.
extern "C" fn note_taken(note: *const u8) -> ! {
    // SAFETY: the kernel wrote the note at this address before it entered
    // the handler — `ERRMAX` bytes, ending in a NUL (`deliver_notes`).
    let bytes = unsafe { core::slice::from_raw_parts(note, ERRMAX) };
    let end = bytes.iter().position(|&b| b == 0).unwrap_or(ERRMAX);
    let action = if &bytes[..end] == WAKE_NOTE { NCONT } else { user_action(&bytes[..end]) };
    if noted(action) != 0 {
        // NOTED refused (the kernel's "not notified": the handler called
        // from nowhere it knows).  The frame has no return, so this is
        // the only way on.
        exits(b"r9std: note handler: noted refused");
    }
    unreachable!("noted(NCONT) resumes the interrupted code and does not return")
}

// `Instant` uses the TSC on x86_64 and CNTVCT_EL0 on aarch64, at the
// frequency the kernel publishes in the Tos.

/// The top of the user stack, the kernel's own (`USTACKTOP`,
/// `x86_64/src/exec.rs`): exclusive, so the stack's top page is the one
/// below it.
#[cfg(target_arch = "x86_64")]
const USTACKTOP: usize = 0x0000_7fff_ffff_f000;

/// aarch64's `USTACKTOP` (`aarch64/src/exec.rs`). The Tos page sits above
/// the seed page, outside the stack's downward growth path.
#[cfg(target_arch = "aarch64")]
const USTACKTOP: usize = 0x0000_8000_0000_0000;

/// riscv64's user stack top (`riscv64/src/vm.rs`), in the Sv39 lower
/// half above the kernel's low identity map.
#[cfg(target_arch = "riscv64")]
const USTACKTOP: usize = 0x0000_0020_4000_0000;

/// `tos->cyclefreq`: where the kernel writes the counter's rate at every
/// exec.  Harvey's `Tos` is 88 bytes, placed 16-aligned at the top of the
/// stack's top page, and `cyclefreq` follows its 40-byte `prof` struct —
/// `USTACKTOP - 96 + 40` on both architectures (`exec.rs`:
/// `seed_tos_va`/`seed_user_pages`).  The time leg's rate check against
/// `sleep` is what holds this address to the kernel's.
const TOS_CYCLEFREQ: usize = USTACKTOP - 96 + 40;

/// The processor's counter, for `Instant`: it counts at the rate
/// `cyclefreq` names, on every processor alike.
#[cfg(target_arch = "x86_64")]
pub fn rdtsc() -> u64 {
    // SAFETY: RDTSC needs no privilege and touches no memory — the kernel
    // never sets CR4.TSD (`cpu::rdtsc`'s contract, x86_64/src/cpu.rs).
    unsafe { core::arch::x86_64::_rdtsc() }
}

/// aarch64's counter: CNTVCT_EL0, the virtual count at `CNTFRQ_EL0`'s
/// rate.  EL0 may read it because the kernel clears CNTKCTL_EL1's traps
/// at bring-up (`platform/virt/timer.rs`); the read touches
/// no memory and changes nothing.
#[cfg(target_arch = "aarch64")]
pub fn rdtsc() -> u64 {
    let count: u64;
    // SAFETY: `mrs` of a counter register has no side effect; the trap is
    // cleared by the kernel as above.
    unsafe {
        core::arch::asm!(
            "mrs {}, cntvct_el0",
            out(reg) count,
            options(nomem, nostack, preserves_flags),
        );
    }
    count
}

/// riscv64's counter: the `time` CSR at the rate the kernel publishes in
/// the Tos.  OpenSBI enables U-mode time access (`mcounteren.TM`).
#[cfg(target_arch = "riscv64")]
pub fn rdtsc() -> u64 {
    let count: u64;
    // SAFETY: rdtime reads the architected time CSR with no memory operand.
    unsafe {
        core::arch::asm!("rdtime {count}", count = out(reg) count, options(nomem, nostack));
    }
    count
}

/// `tos->cyclefreq`: the counter's rate in Hz as the kernel resolved it at
/// boot — x86_64's CPUID answer only while a PIT measurement agrees with
/// it, so it is trusted under TCG too (`timer::tsc_hz`); aarch64's
/// CNTFRQ_EL0, the generic timer's runtime frequency — or 0 when the
/// kernel has none.  The kernel writes it at exec and never again.
pub fn cyclefreq() -> u64 {
    // SAFETY: the kernel maps the Tos page for the process's life and
    // writes these eight bytes at every exec, before the program runs
    // (`exec.rs`: `write_stack_bytes(…, tos_va + TOS_CYCLEFREQ, …)` on
    // x86_64; aarch64's `seed_user_pages`): the word is aligned,
    // initialised, and this process's own.
    unsafe { core::ptr::with_exposed_provenance::<u64>(TOS_CYCLEFREQ).read() }
}

/// `segattach(2)`: a new segment of `class` — `memory` or `shared`,
/// given NUL-terminated as `open`'s path is — in the calling process,
/// `len` bytes at `va` (0 lets the kernel place it); its base, or -1
/// with `errstr` set.  `len` is the whole 64-bit slot, so a segment at
/// or past 4 GiB attaches.  The anonymous classes take no descriptor;
/// `segattach_fd` is the file-backed form.  The pages fill with zeros at
/// their first touch.
pub fn segattach(attr: usize, class: &[u8], va: usize, len: usize) -> isize {
    segattach_at(attr, class, va, len, -1isize as usize)
}

/// `segattach(2)` over `fd`: the same call for a file-backed class
/// (`#M`'s ring, `#G`'s blobs), whose descriptor names the segment's
/// backing store.
pub fn segattach_fd(attr: usize, class: &[u8], va: usize, len: usize, fd: usize) -> isize {
    segattach_at(attr, class, va, len, fd)
}

fn segattach_at(attr: usize, class: &[u8], va: usize, len: usize, fd: usize) -> isize {
    // SAFETY: SEGATTACH takes five arguments; the class is in this
    // process's memory, NUL-terminated as checked, and `fd` is -1 for
    // the anonymous classes or the caller's descriptor.
    unsafe { sys5(nr::SEGATTACH, attr, name(class).as_ptr() as usize, va, len, fd) }
}

/// `segdetach(2)`: the attached segment containing `addr` goes.
///
/// # Safety
///
/// Every address into the segment stops mapping: a caller that keeps one
/// alive has undefined behaviour.
pub unsafe fn segdetach(addr: usize) -> isize {
    // SAFETY: SEGDETACH takes one argument, the address; what the
    // segment's going means is the caller's.
    unsafe { sys1(nr::SEGDETACH, addr) }
}

/// `segfree(2)`: the frames of `len` bytes at `va` go back; the range
/// stays valid and fills with zeros at its next touch.
///
/// # Safety
///
/// The span's contents are discarded under it: a caller that keeps live
/// data there has undefined behaviour.
pub unsafe fn segfree(va: usize, len: usize) -> isize {
    // SAFETY: SEGFREE takes two arguments, the address and the length
    // (the whole 64-bit slot, symmetric with segattach's); what the
    // span's losing its contents means is the caller's.
    unsafe { sys2(nr::SEGFREE, va, len) }
}

/// `pread(2)`: the kernel reads into `buf` and returns the count.
pub fn pread(fd: usize, buf: &mut [u8], off: usize) -> isize {
    let n = buf.len().min(u32::MAX as usize);
    debug_assert!(n == buf.len(), "r9 raw::pread: a count past 32 bits");
    // SAFETY: PREAD takes four arguments; the slice is writable for `n`
    // bytes, exactly the length passed.
    unsafe { sys4(nr::PREAD, fd, buf.as_mut_ptr() as usize, n, off) }
}

/// `pwrite(2)`: the kernel takes `buf` and returns the count written.
pub fn pwrite(fd: usize, buf: &[u8], off: usize) -> isize {
    let n = buf.len().min(u32::MAX as usize);
    debug_assert!(n == buf.len(), "r9 raw::pwrite: a count past 32 bits");
    // SAFETY: PWRITE takes four arguments; the slice is readable for `n`
    // bytes, exactly the length passed.
    unsafe { sys4(nr::PWRITE, fd, buf.as_ptr() as usize, n, off) }
}

/// `sync(2)`: complete the durable barrier for the open descriptor `fd`.
pub fn sync(fd: usize) -> isize {
    // SAFETY: SYNC takes one argument, the descriptor.
    unsafe { sys1(nr::SYNC, fd) }
}

// The file system's.

/// `chdir(2)`: the working directory set to `path`.
pub fn chdir(path: &[u8]) -> isize {
    // SAFETY: CHDIR takes one argument, the name in this process's memory,
    // NUL-terminated as checked.
    unsafe { sys1(nr::CHDIR, name(path).as_ptr() as usize) }
}

/// `dup(2)`: descriptor `old` open again at `new`, which is -1 for the
/// lowest free slot; `new`, or -1 with `errstr` set.
pub fn dup(old: usize, new: i32) -> isize {
    // SAFETY: DUP takes two arguments, two descriptors; the second goes as
    // the int it is.
    unsafe { sys2(nr::DUP, old, new as u32 as usize) }
}

/// `create(2)`: `path` opened — made first if nothing is there — in `mode`,
/// a new name taking `perm` as its mode (DMDIR making it a directory); its
/// descriptor, or -1 with `errstr` set.  A name that exists is opened
/// emptied, unless `mode` carries OEXCL: then it is refused.
pub fn create(path: &[u8], mode: usize, perm: usize) -> isize {
    debug_assert!(
        mode <= u32::MAX as usize && perm <= u32::MAX as usize,
        "r9 raw::create: an int past 32 bits"
    );
    // SAFETY: CREATE takes three arguments: the name in this process's
    // memory, NUL-terminated as checked, and two ints.
    unsafe { sys3(nr::CREATE, name(path).as_ptr() as usize, mode, perm) }
}

/// `fd2path(2)`: the name of descriptor `fd` into `buf`, NUL-terminated by
/// the kernel and cut to `buf.len() − 1` bytes of it; 0, or -1 with
/// `errstr` set.
pub fn fd2path(fd: usize, buf: &mut [u8]) -> isize {
    // SAFETY: FD2PATH takes three arguments: the descriptor, a writable
    // buffer and its size; the slice is writable for exactly `size` bytes.
    unsafe { sys3(nr::FD2PATH, fd, buf.as_mut_ptr() as usize, size(buf)) }
}

/// `remove(2)`: `path` goes — a file, or a directory that is empty.
pub fn remove(path: &[u8]) -> isize {
    // SAFETY: REMOVE takes one argument, the name in this process's memory,
    // NUL-terminated as checked.
    unsafe { sys1(nr::REMOVE, name(path).as_ptr() as usize) }
}

/// `seek(2)`: the descriptor's offset set to `off` from `base` — 0 the
/// start, 1 the current offset, 2 the end — and the new offset written
/// through `rv`; 0, or -1 with `errstr` set.
pub fn seek(rv: &mut u64, fd: usize, off: i64, base: usize) -> isize {
    // SAFETY: SEEK takes four arguments: the slot the new offset is written
    // through — `rv` is exactly those 8 bytes — the descriptor, the offset
    // and the base.
    unsafe { sys4(nr::SEEK, rv as *mut u64 as usize, fd, off as usize, base) }
}

/// `stat(2)`: the stat(5) record of `path` into `buf`; its length, or -1
/// with `errstr` set.
pub fn stat(path: &[u8], buf: &mut [u8]) -> isize {
    // SAFETY: STAT takes three arguments: the name in this process's
    // memory, NUL-terminated as checked, a writable buffer and its size.
    unsafe { sys3(nr::STAT, name(path).as_ptr() as usize, buf.as_mut_ptr() as usize, size(buf)) }
}

/// `fstat(2)`: the same, of an open descriptor.
pub fn fstat(fd: usize, buf: &mut [u8]) -> isize {
    // SAFETY: FSTAT takes three arguments: the descriptor, a writable
    // buffer and its size.
    unsafe { sys3(nr::FSTAT, fd, buf.as_mut_ptr() as usize, size(buf)) }
}

/// `wstat(2)`: the stat(5) record `stat` — whole, as `stat(2)` wrote it
/// and edited — applied to `path`: its name, mode and times are what may
/// change; the device's count, or -1 with `errstr` set.  r9's kernel
/// refuses it for every device today.
pub fn wstat(path: &[u8], stat: &[u8]) -> isize {
    // SAFETY: WSTAT takes three arguments: the name in this process's
    // memory, NUL-terminated as checked, and the record, readable for
    // exactly the length passed.
    unsafe { sys3(nr::WSTAT, name(path).as_ptr() as usize, stat.as_ptr() as usize, size(stat)) }
}

/// `fwstat(2)`: the same, of an open descriptor.
pub fn fwstat(fd: usize, stat: &[u8]) -> isize {
    // SAFETY: FWSTAT takes three arguments: the descriptor and the record,
    // readable for exactly the length passed.
    unsafe { sys3(nr::FWSTAT, fd, stat.as_ptr() as usize, size(stat)) }
}

// Namespace operations.

/// `bind(2)`: `src` — a file, a directory or a device — bound over `old`
/// under `flag`; 0, or -1 with `errstr` set.  The kernel validates the
/// flag (`bind: bad flags`), resolves the source through a union's head
/// and the target as it stands.
pub fn bind(src: &[u8], old: &[u8], flag: usize) -> isize {
    // SAFETY: BIND takes three arguments: two names in this process's
    // memory, NUL-terminated as checked, and the flag.
    unsafe { sys3(nr::BIND, name(src).as_ptr() as usize, name(old).as_ptr() as usize, flag) }
}

/// `unmount(2)` matches `src` by channel identity or, for a posted 9P
/// service, by the session its path opens. `None` removes the whole mount
/// point at `old`. Returns 0, or -1 with `errstr` set.
pub fn unmount(src: Option<&[u8]>, old: &[u8]) -> isize {
    let src = src.map_or(0, |src| name(src).as_ptr() as usize);
    // SAFETY: UNMOUNT takes two arguments: the mounted source — a name in
    // this process's memory, NUL-terminated as checked, or a null word —
    // and the mount point.
    unsafe { sys2(nr::UNMOUNT, src, name(old).as_ptr() as usize) }
}

/// `mount(2)`: the 9P conversation at `fd` — its authentication
/// descriptor `afd`, or -1 — mounted at `old` under `flag`, the file
/// server's `aname` attached; 0, or -1 with `errstr` set.  The descriptor
/// stays open.  A conversation not yet versioned is versioned by the
/// call, and the attach is its own message: both block until the file
/// server answers.
pub fn mount(fd: usize, afd: i32, old: &[u8], flag: usize, aname: &[u8]) -> isize {
    // SAFETY: MOUNT takes five arguments: two descriptors as the ints
    // they are, the mount point and the attach name in this process's
    // memory, NUL-terminated as checked, and the flag.
    unsafe {
        sys5(
            nr::MOUNT,
            fd,
            afd as u32 as usize,
            name(old).as_ptr() as usize,
            flag,
            name(aname).as_ptr() as usize,
        )
    }
}

/// `rfork(2)` on the calling process alone: `RFPROC` is cleared here, so
/// the call cannot return twice — the caller's descriptor table, name
/// space, environment group, note group or rendezvous group becomes a
/// copy or a new empty one, as the flags say; 0, or -1 with `errstr` set.
pub fn rfork_here(flag: usize) -> isize {
    // SAFETY: RFORK takes one argument, the flags; without `RFPROC` it
    // returns once, in this process.
    unsafe { sys1(nr::RFORK, flag & !RFPROC) }
}
