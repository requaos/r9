//! `segtest` — the segattach family's leg (plan 09-05, STD-K03), a RAW
//! program: no `std`, its own `_start`, and its syscalls from the
//! overlay's floor (`raw.rs`, included by path).  A std thread's stacks
//! will be attached segments with a read-only guard page at the foot, so
//! the leg is what a thread will do:
//!
//! - a stack — a `memory` segment the kernel places (`va` 0) — with a
//!   one-page `SG_RONLY` segment attached at its foot: the guard reads,
//!   the stack's first page takes a write and keeps it (`SG_RONLY` is the
//!   segment's, whole: a read-only segment has no writable page, so a
//!   guarded stack is two segments);
//! - a child that writes the guard page dies by name — the kernel's line
//!   names a write to a read-only segment — and the parent reaps it;
//! - `segfree` gives a page's frame back, and the page fills with zeros at
//!   its next touch;
//! - a `shared` segment shows one process the other's write;
//! - the refusals the page names;
//! - `segdetach`, and exit 0.
//!
//! Its lines are what the gate requires:
//!
//!   segtest: a stack of 4 pages at 0x…, a read-only guard below it
//!   segtest: the guard page reads 0, the stack's first page keeps 0x5a5a1234
//!   segtest: the child on the guard page: <pid> 0 0 0 fault
//!   segtest: segfree's page fills with zeros
//!   segtest: a shared segment shows the child's write
//!   segtest: refusals: bad arg in system call | segments overlap | bad arg in system call
//!   segtest: detached
//!
//! The floor is x86_64's alone until plan 09-14 (the entry below is the
//! overlay's `rt.rs` without the runtime).

#![no_std]
#![no_main]

use core::fmt::Write as _;
use core::{fmt, ptr};

// The floor names every syscall; this program calls its share of them.
// Its deny of an undocumented unsafe block is a lint only the compiler's
// own crates know, unknown here.
#[allow(dead_code, unknown_lints)]
#[path = "../../../overlay/files/std/src/sys/pal/r9/raw.rs"]
mod raw;

/// `SG_RONLY` (segattach(2)): the segment maps read-only.
const SG_RONLY: usize = 0o40;
/// `RFPROC` (Harvey libc.h; `port/src/rfork.rs`): a new process.
const RFPROC: usize = 1 << 4;
const PAGE: usize = 4096;

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".section .text._start, \"ax\", @progbits",
    ".globl _start",
    ".type _start, @function",
    "_start:",
    "and rsp, -16",
    "call main",
    // main never returns; if it did: exits(nil), number 8 in BP with a
    // zero pointer in the first argument slot.
    "xor esi, esi",
    "push rsi",
    "push rsi",
    "mov ebp, 8",
    "syscall",
    ".size _start, . - _start",
);

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    raw::exits(b"segtest panicked")
}

/// The output: a line at a time to the standard output.
struct Out {
    buf: [u8; 256],
    len: usize,
}

impl Out {
    const fn new() -> Self {
        Self { buf: [0; 256], len: 0 }
    }

    fn line(&mut self) {
        let _ = raw::pwrite(1, &self.buf[..self.len], raw::STREAM);
        self.len = 0;
    }
}

impl fmt::Write for Out {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        for byte in s.bytes() {
            self.buf[self.len] = byte;
            self.len += 1;
            if byte == b'\n' || self.len == self.buf.len() {
                self.line();
            }
        }
        Ok(())
    }
}

/// The last error, as the kernel tells it: the message, a slice of the
/// caller's buffer.
fn errstr(buf: &mut [u8; raw::ERRMAX]) -> &str {
    buf[0] = 0;
    raw::errstr(buf);
    let n = buf.iter().position(|&byte| byte == 0).unwrap_or(buf.len());
    // SAFETY: the kernel writes the message NUL-terminated inside `buf`,
    // and it is the kernel's own text — UTF-8 by construction.
    unsafe { core::str::from_utf8_unchecked(&buf[..n]) }
}

/// The C `main` `_start` calls: the program's whole run.
#[unsafe(no_mangle)]
extern "C" fn main(_argc: i32, _argv: *const *const u8) {
    let mut out = Out::new();

    // A thread's stack, as the kernel will be asked for it: the kernel
    // places the writable stack (va 0: the first hole below the process's
    // own), and the guard is asked for by address, the page below it.
    let got = raw::segattach(0, b"memory\0", 0, 4 * PAGE);
    if got == -1 {
        let mut why = [0u8; raw::ERRMAX];
        let _ = write!(out, "segtest: the stack's segattach failed: {}\n", errstr(&mut why));
        out.line();
        raw::exits(b"segattach failed");
    }
    let stack = got as usize;
    let base = stack - PAGE;
    let guard = raw::segattach(SG_RONLY, b"memory\0", base, PAGE);
    if guard != base as isize {
        let mut why = [0u8; raw::ERRMAX];
        let _ = write!(out, "segtest: the guard's segattach gave {guard}: {}\n", errstr(&mut why));
        out.line();
        raw::exits(b"segattach failed");
    }
    let _ = write!(out, "segtest: a stack of 4 pages at {stack:#x}, a read-only guard below it\n");
    out.line();
    // SAFETY: the guard reads; the stack's first page is the process's to write.
    let (read, written) = unsafe {
        let read = ptr::read_volatile(base as *const u8);
        ptr::write_volatile(stack as *mut u64, 0x5a5a_1234);
        (read, ptr::read_volatile(stack as *const u64))
    };
    let _ = write!(
        out,
        "segtest: the guard page reads {read}, the stack's first page keeps {written:#x}\n"
    );
    out.line();

    // A child that writes the guard page: the kernel names its death.
    // SAFETY: the call returns in two processes, and this program is
    // built for that: the child takes the branch below and exits.
    let child = unsafe { raw::rfork(RFPROC) };
    if child == 0 {
        // SAFETY: a write the segment refuses — the point of the leg.
        unsafe { ptr::write_volatile(base as *mut u8, 1) };
        raw::exits(b"the guard page took a write");
    }
    if child == -1 {
        let mut why = [0u8; raw::ERRMAX];
        let _ = write!(out, "segtest: rfork failed: {}\n", errstr(&mut why));
        out.line();
        raw::exits(b"rfork failed");
    }
    let mut msg = [0u8; raw::ERRMAX];
    let n = raw::await_child(&mut msg);
    let text = core::str::from_utf8(&msg[..n.max(0) as usize]).unwrap_or("?");
    let _ = write!(out, "segtest: the child on the guard page: {text}\n");
    out.line();

    // segfree: the page's frame goes back, and the page fills with zeros
    // at its next touch (the stack's second page).
    // SAFETY: nothing live stands in the stack's second page; the span is
    // the segment's own.
    let freed = unsafe { raw::segfree(stack + PAGE, PAGE) };
    // SAFETY: the freed page is still the segment's; its next touch maps
    // a fresh zero page.
    let after = unsafe { ptr::read_volatile((stack + PAGE) as *const u64) };
    let _ = write!(
        out,
        "segtest: segfree answered {freed}, its page fills with zeros: reads {after}\n"
    );
    out.line();

    // A shared segment: the child's write is the parent's to read.
    let shared = raw::segattach(0, b"shared\0", 0, PAGE);
    if shared == -1 {
        let mut why = [0u8; raw::ERRMAX];
        let _ = write!(out, "segtest: the shared segattach failed: {}\n", errstr(&mut why));
        out.line();
        raw::exits(b"segattach shared failed");
    }
    // SAFETY: as the first fork: the child writes the shared word and exits.
    let other = unsafe { raw::rfork(RFPROC) };
    if other == 0 {
        // SAFETY: the shared segment's first word, writable in both.
        unsafe { ptr::write_volatile(shared as usize as *mut u64, 0xfeed_face) };
        raw::exits(b"written");
    }
    let mut done = [0u8; raw::ERRMAX];
    let _ = raw::await_child(&mut done);
    // SAFETY: the word the child wrote into the frame both map.
    let seen = unsafe { ptr::read_volatile(shared as usize as *const u64) };
    let _ = write!(out, "segtest: a shared segment shows the child's write: {seen:#x}\n");
    out.line();

    // The refusals the page names.
    let class = raw::segattach(0, b"lock\0", 0, PAGE);
    let (mut a, mut b, mut c) = ([0u8; raw::ERRMAX], [0u8; raw::ERRMAX], [0u8; raw::ERRMAX]);
    let first = errstr(&mut a);
    let overlap = raw::segattach(0, b"memory\0", stack, PAGE);
    let second = errstr(&mut b);
    // SAFETY: the address is in no attached segment — the call is meant
    // to be refused.
    let nowhere = unsafe { raw::segdetach(shared as usize + 0x1000_0000) };
    let third = errstr(&mut c);
    let _ = write!(
        out,
        "segtest: refusals {class} {overlap} {nowhere}: {first} | {second} | {third}\n"
    );
    out.line();

    // SAFETY: nothing live stands in either segment once the leg is done;
    // neither is touched again below.
    let gone = unsafe { raw::segdetach(base) };
    // SAFETY: as the guard's.
    let gone_shared = unsafe { raw::segdetach(shared as usize) };
    let _ = write!(out, "segtest: detached {gone} {gone_shared}\n");
    out.line();
    raw::exits(b"");
}
