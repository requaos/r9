//! `perfbench` — what a fault and a syscall cost on r9 (a raw
//! `#![no_std]` program for x86_64 and aarch64).
//!
//! What each measurement isolates:
//!
//! 1. `nsec`: a syscall that takes no user pointer — the floor.
//! 2. `rfork`, the child's `exits`, the parent's `await` — while the parent
//!    is this program alone.
//! 3. `pwrite`/`pread` of 100 bytes, one page and three pages: the
//!    user-buffer path (residency, pin, unpin) per call and per page.
//! 4. A first touch of 4096 pages by kind — a `shared` segment, a `memory`
//!    segment — and what releasing them costs (`segfree`); then `pwrite`
//!    of 100 bytes from a page of the `shared` segment: the same syscall
//!    path over an attached shared page.
//! 5. `brk` grown over 4096 pages (mapped eagerly) and shrunk back.
//! 6. `segattach` + `segdetach` of one page, private and shared.
//!
//! Every line is `perf: <name> n=<count> ns=<total> per=<total/count>`.  The
//! page-touch and `brk` measurements print two rounds (the second is the
//! measured one: the first carries whatever the system had not warmed).
//! Everything else runs twice and prints the second.
//!
//! Run it through a gate's driver (`gates/*/perfbench-r9.expect`, and
//! `perfbench-std-r9.expect` on x86_64 for a tree with no swap gate):
//! the driver boots to rc's prompt and runs this program `R9_PERF_RUNS`
//! times.

#![no_std]
#![no_main]

use core::fmt::Write as _;
use core::{fmt, ptr};

/// Syscall numbers (Harvey sys/src/libc/9syscall/sys.h), as r9's `DISPATCH`
/// table indexes them.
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
    pub const NSEC: usize = 53;
}

/// The wire itself: each wrapper puts its arguments in 8-byte slots below a
/// copy of its return address, where the kernel finds them (x86_64: the
/// number in BP, the slots at user SP+8 upward; aarch64: `svc #0`, the slots
/// at SP+8 upward).
#[cfg(target_arch = "x86_64")]
mod wire {
    #[unsafe(naked)]
    pub unsafe extern "C" fn sys0(n: usize) -> isize {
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

    #[unsafe(naked)]
    pub unsafe extern "C" fn sys1(n: usize, a0: usize) -> isize {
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

    #[unsafe(naked)]
    pub unsafe extern "C" fn sys2(n: usize, a0: usize, a1: usize) -> isize {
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

    #[unsafe(naked)]
    pub unsafe extern "C" fn sys4(n: usize, a0: usize, a1: usize, a2: usize, a3: usize) -> isize {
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

    /// The trap with five arguments (the kernel's widest).
    ///
    /// # Safety
    ///
    /// `n` must be a syscall the kernel answers with five arguments.
    #[unsafe(naked)]
    pub unsafe extern "C" fn sys5(
        n: usize,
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
}

#[cfg(target_arch = "aarch64")]
mod wire {
    #[unsafe(naked)]
    pub unsafe extern "C" fn sys0(n: usize) -> isize {
        core::arch::naked_asm!("svc #0", "ret")
    }

    #[unsafe(naked)]
    pub unsafe extern "C" fn sys1(n: usize, a0: usize) -> isize {
        core::arch::naked_asm!(
            "sub sp, sp, #16",
            "str x1, [sp, #8]",
            "svc #0",
            "add sp, sp, #16",
            "ret",
        )
    }

    #[unsafe(naked)]
    pub unsafe extern "C" fn sys2(n: usize, a0: usize, a1: usize) -> isize {
        core::arch::naked_asm!(
            "sub sp, sp, #32",
            "str x1, [sp, #8]",
            "str x2, [sp, #16]",
            "svc #0",
            "add sp, sp, #32",
            "ret",
        )
    }

    #[unsafe(naked)]
    pub unsafe extern "C" fn sys4(n: usize, a0: usize, a1: usize, a2: usize, a3: usize) -> isize {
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

    /// The trap with five arguments (the kernel's widest): the reserved
    /// LR slot and five arguments are 48 bytes exactly.
    ///
    /// # Safety
    ///
    /// `n` must be a syscall the kernel answers with five arguments.
    #[unsafe(naked)]
    pub unsafe extern "C" fn sys5(
        n: usize,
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
}

/// What the program says to the kernel, with slices for buffers.
#[allow(dead_code)]
mod raw {
    use super::{nr, wire};

    pub const ERRMAX: usize = 128;
    pub const STREAM: usize = usize::MAX;

    pub fn nsec() -> i64 {
        // SAFETY: NSEC takes no argument.
        unsafe { wire::sys0(nr::NSEC) as i64 }
    }

    pub fn exits(msg: &[u8]) -> ! {
        let mut buf = [0u8; ERRMAX];
        let n = msg.len().min(ERRMAX - 1);
        buf[..n].copy_from_slice(&msg[..n]);
        // SAFETY: EXITS takes the message's address; the buffer outlives the
        // call (the kernel does not return from it).
        unsafe {
            wire::sys1(nr::EXITS, buf.as_ptr() as usize);
        }
        let _ = &buf;
        unreachable!("exits returned")
    }

    pub fn errstr(buf: &mut [u8]) {
        // SAFETY: ERRSTR takes the buffer's address and length.
        unsafe {
            wire::sys2(nr::ERRSTR, buf.as_mut_ptr() as usize, buf.len());
        }
    }

    pub fn open(path: &[u8], mode: usize) -> isize {
        // SAFETY: OPEN takes the path's address (NUL-terminated by the
        // caller) and the mode.
        unsafe { wire::sys2(nr::OPEN, path.as_ptr() as usize, mode) }
    }

    pub fn close(fd: usize) -> isize {
        // SAFETY: CLOSE takes the fd.
        unsafe { wire::sys1(nr::CLOSE, fd) }
    }

    /// # Safety
    /// `brk` moves the break under live memory.
    pub unsafe fn brk(addr: usize) -> isize {
        unsafe { wire::sys1(nr::BRK, addr) }
    }

    /// # Safety
    /// `rfork` returns in two processes.
    pub unsafe fn rfork(flag: usize) -> isize {
        unsafe { wire::sys1(nr::RFORK, flag) }
    }

    pub fn await_child(buf: &mut [u8]) -> isize {
        // SAFETY: AWAIT takes the buffer's address and length.
        unsafe { wire::sys2(nr::AWAIT, buf.as_mut_ptr() as usize, buf.len()) }
    }

    pub fn segattach(attr: usize, class: &[u8], va: usize, len: usize) -> isize {
        // SAFETY: SEGATTACH takes five arguments; the class's address
        // (NUL-terminated by the caller) and the anonymous classes' -1
        // for the descriptor.
        unsafe {
            wire::sys5(nr::SEGATTACH, attr, class.as_ptr() as usize, va, len, -1isize as usize)
        }
    }

    /// # Safety
    /// `segdetach` takes the segment's mappings away.
    pub unsafe fn segdetach(addr: usize) -> isize {
        unsafe { wire::sys1(nr::SEGDETACH, addr) }
    }

    /// # Safety
    /// `segfree` discards the span's contents.
    pub unsafe fn segfree(va: usize, len: usize) -> isize {
        unsafe { wire::sys2(nr::SEGFREE, va, len) }
    }

    pub fn pread(fd: usize, buf: &mut [u8], offset: usize) -> isize {
        // SAFETY: PREAD takes four words; the slice is writable for its
        // whole length.
        unsafe { wire::sys4(nr::PREAD, fd, buf.as_mut_ptr() as usize, buf.len(), offset) }
    }

    pub fn pwrite(fd: usize, buf: &[u8], offset: usize) -> isize {
        // SAFETY: PWRITE takes four words; the slice is readable for its
        // whole length.
        unsafe { wire::sys4(nr::PWRITE, fd, buf.as_ptr() as usize, buf.len(), offset) }
    }
}

use raw::{await_child, brk, close, errstr, exits, nsec, open, pread, pwrite, rfork, segattach, segdetach, segfree};

const RFPROC: usize = 1 << 4;
const OREAD: usize = 0;
const OWRITE: usize = 1;
const PAGE: usize = 4096;

/// The syscall buffers: three pages of bss, written before any read of
/// them (the first act of `main`).
static mut BUF: [u8; 3 * PAGE] = [0; 3 * PAGE];

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".section .text._start, \"ax\", @progbits",
    ".globl _start",
    ".type _start, @function",
    "_start:",
    "mov rdi, [rsp]",
    "lea rsi, [rsp + 8]",
    "and rsp, -16",
    "call main",
    "xor esi, esi",
    "push rsi",
    "push rsi",
    "mov ebp, 8",
    "syscall",
    ".size _start, . - _start",
);

#[cfg(target_arch = "aarch64")]
core::arch::global_asm!(
    ".section .text._start, \"ax\", @progbits",
    ".globl _start",
    ".type _start, @function",
    "_start:",
    "ldr x0, [sp]",
    "add x1, sp, #8",
    "mov x2, sp",
    "bic x2, x2, #15",
    "mov sp, x2",
    "bl main",
    "sub sp, sp, #16",
    "str xzr, [sp, #8]",
    "mov x0, #8",
    "svc #0",
    ".size _start, . - _start",
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    exits(b"perfbench panicked")
}

struct Out {
    buf: [u8; 256],
    len: usize,
}

impl Out {
    const fn new() -> Self {
        Self { buf: [0; 256], len: 0 }
    }

    fn flush(&mut self) {
        if self.len > 0 {
            let _ = pwrite(1, &self.buf[..self.len], raw::STREAM);
            self.len = 0;
        }
    }
}

impl fmt::Write for Out {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            self.buf[self.len] = byte;
            self.len += 1;
            if byte == b'\n' || self.len == self.buf.len() {
                self.flush();
            }
        }
        Ok(())
    }
}

fn errstr_of(buf: &mut [u8; raw::ERRMAX]) -> &str {
    buf[0] = 0;
    errstr(buf);
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    // SAFETY: the kernel writes UTF-8 error strings, NUL-terminated.
    unsafe { core::str::from_utf8_unchecked(&buf[..n]) }
}

/// The first `len` bytes of `BUF`.
fn buf(len: usize) -> &'static [u8] {
    // SAFETY: `len` is within the buffer, and `main` writes it before any
    // read; the slice is read-only and the buffer is never moved.
    unsafe { core::slice::from_raw_parts(core::ptr::addr_of!(BUF) as *const u8, len) }
}

/// All of `BUF`, writable.
fn buf_mut() -> &'static mut [u8] {
    // SAFETY: the buffer is this program's alone, and no other reference to
    // it is live while this one is.
    unsafe { &mut *core::ptr::addr_of_mut!(BUF) }
}

/// Run `body` twice and print the second run's time per iteration.
fn bench(out: &mut Out, name: &str, n: u64, mut body: impl FnMut()) {
    body();
    let t0 = nsec();
    body();
    let total = (nsec() - t0).max(0) as u64;
    let _ = write!(out, "perf: {name} n={n} ns={total} per={}\n", total / n.max(1));
    out.flush();
}

/// Two rounds of "touch `pages` pages, then release them": each round
/// prints its touch time per page and its release time.
fn bench_pages(
    out: &mut Out,
    name: &str,
    pages: usize,
    mut touch: impl FnMut(usize),
    mut release: impl FnMut(),
) {
    for round in 1..=2 {
        let t0 = nsec();
        for page in 0..pages {
            touch(page);
        }
        let total = (nsec() - t0).max(0) as u64;
        let r0 = nsec();
        release();
        let rel = (nsec() - r0).max(0) as u64;
        let _ = write!(
            out,
            "perf: {name} round={round} n={pages} ns={total} per={} release_ns={rel}\n",
            total / pages as u64
        );
        out.flush();
    }
}

/// Say what failed and why, and leave.
fn fail(what: &str) -> ! {
    let mut out = Out::new();
    let mut why = [0u8; raw::ERRMAX];
    let _ = write!(out, "perf: {what} failed: {}\n", errstr_of(&mut why));
    out.flush();
    exits(b"perfbench failed");
}

const SEG: usize = 0x3000_0000;
const PRIV: usize = 0x4000_0000;
/// Where `brk` grows: a little above the image (its bss ends below 4 MiB),
/// well below every segment.  (`brk(addr)` maps every page between the
/// old break and `addr` at once: a break moved 512 MiB costs 512 MiB of
/// eager mapping.)
const BRK: usize = 0x800_000;

#[unsafe(no_mangle)]
extern "C" fn main() {
    let mut out = Out::new();

    const N_SYS: u64 = 100_000;
    const N_BUF: u64 = 20_000;
    const N_SEG: u64 = 2_000;
    const PAGES: usize = 4096;
    const N_FORK: u64 = 200;

    // The buffers, written before any read of them.
    for (i, byte) in buf_mut().iter_mut().enumerate() {
        *byte = i as u8;
    }

    let _ = write!(out, "perf: begin\n");
    out.flush();

    // 1. The floor.
    bench(&mut out, "nsec", N_SYS, || {
        for _ in 0..N_SYS {
            core::hint::black_box(nsec());
        }
    });

    // 2. `rfork`, the child's `exits`, the parent's `await` — first,
    // while this process is one image and nothing else: a fork copies
    // every page the parent has mapped.
    bench(&mut out, "fork_exit_await", N_FORK, || {
        for _ in 0..N_FORK {
            // SAFETY: the child takes the `pid == 0` branch and exits.
            let pid = unsafe { rfork(RFPROC) };
            if pid < 0 {
                fail("rfork");
            }
            if pid == 0 {
                exits(b"");
            }
            let mut wbuf = [0u8; raw::ERRMAX];
            if await_child(&mut wbuf) < 0 {
                fail("await");
            }
        }
    });

    let null = open(b"/dev/null\0", OWRITE);
    if null < 0 {
        fail("open /dev/null");
    }
    let src = open(b"/adm/timezone/local\0", OREAD);
    if src < 0 {
        fail("open /adm/timezone/local");
    }

    // 3. The user-buffer path.
    bench(&mut out, "pwrite_100", N_BUF, || {
        for _ in 0..N_BUF {
            core::hint::black_box(pwrite(null as usize, buf(100), raw::STREAM));
        }
    });
    bench(&mut out, "pwrite_4k", N_BUF, || {
        for _ in 0..N_BUF {
            core::hint::black_box(pwrite(null as usize, buf(PAGE), raw::STREAM));
        }
    });
    bench(&mut out, "pwrite_12k", N_BUF, || {
        for _ in 0..N_BUF {
            core::hint::black_box(pwrite(null as usize, buf(3 * PAGE), raw::STREAM));
        }
    });
    bench(&mut out, "pread_12k", N_BUF, || {
        for _ in 0..N_BUF {
            core::hint::black_box(pread(src as usize, buf_mut(), 0));
        }
    });

    // 4. A shared segment: its first touch, and a syscall from its page.
    let seg_len = PAGES * PAGE;
    if segattach(0, b"shared\0", SEG, seg_len) < 0 {
        fail("segattach shared");
    }
    bench_pages(
        &mut out,
        "touch_shared",
        PAGES,
        |page| {
            // SAFETY: the page is inside the attached segment; the write is
            // its first touch.
            unsafe { ptr::write_volatile((SEG + page * PAGE) as *mut u64, page as u64) };
        },
        || {
            // SAFETY: the whole segment is this process's to free.
            let _ = unsafe { segfree(SEG, seg_len) };
        },
    );
    bench(&mut out, "pwrite_100_shared", N_BUF, || {
        for _ in 0..N_BUF {
            // SAFETY: a slice of the segment's first page, which the touch
            // above mapped.
            let shared = unsafe { core::slice::from_raw_parts(SEG as *const u8, 100) };
            core::hint::black_box(pwrite(null as usize, shared, raw::STREAM));
        }
    });
    // SAFETY: the segment this process attached.
    if unsafe { segdetach(SEG) } < 0 {
        fail("segdetach shared");
    }

    // 5. A private segment.
    if segattach(0, b"memory\0", PRIV, seg_len) < 0 {
        fail("segattach memory");
    }
    bench_pages(
        &mut out,
        "touch_private",
        PAGES,
        |page| {
            // SAFETY: inside the attached segment; the first touch.
            unsafe { ptr::write_volatile((PRIV + page * PAGE) as *mut u64, page as u64) };
        },
        || {
            // SAFETY: the whole segment is this process's to free.
            let _ = unsafe { segfree(PRIV, seg_len) };
        },
    );
    // SAFETY: the segment this process attached.
    if unsafe { segdetach(PRIV) } < 0 {
        fail("segdetach memory");
    }

    // 6. `brk` grown over 4096 pages (mapped eagerly) and shrunk back.
    // The break starts above the image's bss; a warm-up moves it to BRK
    // first (untimed: it crosses whatever gap the image left), so each
    // timed round grows exactly PAGES pages from BRK.
    if unsafe { brk(BRK) } < 0 {
        fail("brk warm-up");
    }
    for round in 1..=2 {
        let t0 = nsec();
        // SAFETY: the break moves over untouched room.
        if unsafe { brk(BRK + PAGES * PAGE) } < 0 {
            fail("brk grow");
        }
        let grow = (nsec() - t0).max(0) as u64;
        let r0 = nsec();
        // SAFETY: as above; the pages released are untouched.
        if unsafe { brk(BRK) } < 0 {
            fail("brk shrink");
        }
        let shrink = (nsec() - r0).max(0) as u64;
        let _ = write!(
            out,
            "perf: brk round={round} n={PAGES} grow_per={} shrink_per={}\n",
            grow / PAGES as u64,
            shrink / PAGES as u64
        );
        out.flush();
    }

    // 7. Attach and detach one page.
    bench(&mut out, "attach_detach", N_SEG, || {
        for _ in 0..N_SEG {
            if segattach(0, b"memory\0", PRIV, PAGE) < 0 {
                fail("segattach loop");
            }
            // SAFETY: the page just attached.
            let _ = unsafe { segdetach(PRIV) };
        }
    });
    bench(&mut out, "attach_detach_shared", N_SEG, || {
        for _ in 0..N_SEG {
            if segattach(0, b"shared\0", SEG, PAGE) < 0 {
                fail("segattach shared loop");
            }
            // SAFETY: the page just attached.
            let _ = unsafe { segdetach(SEG) };
        }
    });

    let _ = close(null as usize);
    let _ = close(src as usize);
    let _ = write!(out, "perf: done\n");
    out.flush();
    exits(b"");
}
