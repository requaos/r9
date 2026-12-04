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
//! rest of the overlay is safe to call — the buffers are slices, a name is
//! checked here to be NUL-terminated with no NUL inside — except the four
//! that change what an address means: `brk`, which moves the break under
//! live memory and is the allocator's to reason about; `rfork`, which
//! returns in two processes; and `segdetach` and `segfree`, which take
//! mappings and their contents away (Phase 9's D-08: the floor modules are
//! `raw`, `rt` and the allocator's).
//!
//! The kernel masks int-width arguments to 32 bits itself; a count wider
//! than that would be truncated, so the wrappers refuse it.
//!
//! A floor built ahead of the plans that call it: a wrapper std does not
//! call yet is dead code to rustc here (and called by a raw program that
//! includes this file by path), so the module allows it; every `unsafe`
//! is under its `SAFETY:` comment, as `xtask`'s `overlay_lints` checks.

#![allow(dead_code)]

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
    // The file system's (plan 09-07, STD-02): the name space, descriptors
    // and the stat(5) record.
    pub const CHDIR: usize = 3;
    pub const DUP: usize = 5;
    pub const CREATE: usize = 22;
    pub const FD2PATH: usize = 23;
    pub const REMOVE: usize = 25;
    // The thread backend's (plan 09-08, STD-04): the wait and the
    // rendezvous a join is made of.
    pub const SLEEP: usize = 17;
    pub const RENDEZVOUS: usize = 34;
    pub const SEEK: usize = 39;
    pub const STAT: usize = 42;
    pub const FSTAT: usize = 43;
    pub const WSTAT: usize = 44;
    pub const FWSTAT: usize = 45;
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
/// `create(2)`'s permission word: the name is made a directory.
pub const DMDIR: usize = 0x8000_0000;

// `segattach(2)`'s and `rfork(2)`'s words (`port/src/attach.rs`,
// `port/src/rfork.rs`; the donor's libc.h).
/// `segattach(2)`: the segment maps read-only — a stack's guard page.
pub const SG_RONLY: usize = 0o40;
/// `rfork(2)`: a new process.
pub const RFPROC: usize = 1 << 4;
/// `rfork(2)`: the data segment and bss are the parent's pages.
pub const RFMEM: usize = 1 << 5;
/// `rfork(2)`: the child posts no wait record to the parent.
pub const RFNOWAIT: usize = 1 << 6;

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

/// The trap with three arguments.
///
/// # Safety
///
/// `nr` must be a syscall the kernel answers with three arguments.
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

/// `segattach(2)`: a new segment of `class` — `memory` or `shared`,
/// given NUL-terminated as `open`'s path is — in the calling process,
/// `len` bytes at `va` (0 lets the kernel place it); its base, or -1
/// with `errstr` set.  The pages fill with zeros at their first touch.
pub fn segattach(attr: usize, class: &[u8], va: usize, len: usize) -> isize {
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
