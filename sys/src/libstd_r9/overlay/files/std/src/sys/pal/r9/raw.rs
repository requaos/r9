//! r9's syscall wire form, raw (amd64) — the overlay's floor for the kernel.
//!
//! The contract r9's kernel freezes (x86_64/src/syscall.rs; Harvey
//! amd64/ABI.md, "Wire contract"): the syscall number rides in BP, the
//! arguments sit in 8-byte slots at user SP+8 upward (SP+0 is the stub's
//! return-address slot), the trap is `SYSCALL`, and the result returns in
//! AX — -1 with a message for `errstr(2)` on failure.  `SYSCALL` clobbers
//! RCX and R11 and the kernel reloads BP with the number, so a wrapper
//! written against the C ABI moves its register arguments onto the stack
//! itself: every wrapper is a naked function.
//!
//! This is the one module that names a syscall.  Everything it offers the
//! rest of the overlay is safe to call — the buffers are slices, the path
//! is checked here — except the four that change what an address means:
//! `brk`, which moves the break under live memory and is the allocator's
//! to reason about; `rfork`, which returns in two processes; and
//! `segdetach` and `segfree`, which take mappings and their contents away
//! (Phase 9's D-08: the floor modules are `raw`, `rt` and the allocator's).
//!
//! The kernel masks int-width arguments to 32 bits itself; a count wider
//! than that would be truncated, so the wrappers refuse it.

#![deny(undocumented_unsafe_blocks)]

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
}

/// Plan 9 ERRMAX: the most an error or exit message carries, NUL included.
pub const ERRMAX: usize = 128;

// The wire itself.  Each wrapper pushes its arguments below a copy of its
// return address, so that at the `syscall` the kernel finds the
// return-address slot at [rsp] and the arguments from [rsp+8] upward; BP,
// which carries the number, is saved and restored around it.

/// The trap with no argument.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with no arguments.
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

/// The trap with four arguments.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with four arguments.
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
    debug_assert!(
        path.last() == Some(&0) && !path[..path.len().saturating_sub(1)].contains(&0),
        "r9 raw::open: the path must end in one NUL and hold no other"
    );
    // SAFETY: OPEN takes two arguments, the path in this process's memory
    // (NUL-terminated, as checked) and the mode.
    unsafe { sys2(nr::OPEN, path.as_ptr() as usize, mode) }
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

/// `segattach(2)`: a new segment of `class` — `memory` or `shared`,
/// given NUL-terminated as `open`'s path is — in the calling process,
/// `len` bytes at `va` (0 lets the kernel place it); its base, or -1
/// with `errstr` set.  The pages fill with zeros at their first touch.
pub fn segattach(attr: usize, class: &[u8], va: usize, len: usize) -> isize {
    debug_assert!(
        class.last() == Some(&0) && !class[..class.len().saturating_sub(1)].contains(&0),
        "r9 raw::segattach: the class must end in one NUL and hold no other"
    );
    debug_assert!(len <= u32::MAX as usize, "r9 raw::segattach: a length past 32 bits");
    // SAFETY: SEGATTACH takes four arguments; the class is in this
    // process's memory, NUL-terminated as checked.
    unsafe { sys4(nr::SEGATTACH, attr, class.as_ptr() as usize, va, len) }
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
    debug_assert!(len <= u32::MAX as usize, "r9 raw::segfree: a length past 32 bits");
    // SAFETY: SEGFREE takes two arguments, the address and the length;
    // what the span's losing its contents means is the caller's.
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
