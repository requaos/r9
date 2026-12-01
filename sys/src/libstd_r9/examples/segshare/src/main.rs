//! `segshare` — the lazily shared segment's leg (plan 09-05b, STD-K03), a
//! RAW program as `segtest` is: no `std`, its own `_start`, its syscalls
//! from the overlay's floor (`raw.rs`, included by path).
//!
//! A `shared` segment twice the gate guest's memory is attached and
//! forked.  The fork must cost the pages resident in the parent — two —
//! never the segment's size: until this plan the kernel materialised the
//! whole segment at the fork, and on a 1 GiB guest a 2 GiB segment could
//! not be forked at all.  Then, across the two:
//!
//! - the child's writes, to a page the parent touched and to one neither
//!   had, are the parent's to read;
//! - the child's `segfree` frees the page for the parent too;
//! - the parent's `segdetach` leaves the child's pages where they are, and
//!   the child detaches after.
//!
//! The two wait for each other on words of a second, one-page shared
//! segment that stands for the signals alone: the big one's page 0 would do
//! until the parent detaches, and a detached page takes no write.
//!
//! Its lines are what the gate requires:
//!
//!   segshare: a shared segment of 2147483648 bytes at 0x…
//!   segshare: forked
//!   segshare: the child's page 1 reads 0xfeedface, its page 700 reads 0xbeef700
//!   segshare: the child freed page 1: the parent reads 0
//!   segshare: the parent detached 0
//!   segshare: the child freed page 1 (0) and reads 0; after the parent's detach its page 700 reads 0xbeef700; detached 0

#![no_std]
#![no_main]

use core::fmt::Write as _;
use core::{fmt, hint, ptr};

// The floor names every syscall; this program calls its share of them.
// Its deny of an undocumented unsafe block is a lint only the compiler's
// own crates know, unknown here.
#[allow(dead_code, unknown_lints)]
#[path = "../../../overlay/files/std/src/sys/pal/r9/raw.rs"]
mod raw;

/// `RFPROC` (Harvey libc.h; `port/src/rfork.rs`): a new process.
const RFPROC: usize = 1 << 4;
const PAGE: usize = 4096;
/// The segment's length: 2 GiB, twice the std gate guest's memory.
const LEN: usize = 0x8000_0000;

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
    raw::exits(b"segshare panicked")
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

/// Read a word of the segment as it stands in memory, not as the compiler
/// might remember it.
///
/// SAFETY: `va` is a word inside a segment this process holds.
unsafe fn word(va: usize) -> u64 {
    // SAFETY: the caller names the word, and its contract.
    unsafe { ptr::read_volatile(va as *const u64) }
}

/// Write a word of the segment in memory.
///
/// SAFETY: `va` is a word inside a segment this process holds, writable.
unsafe fn put(va: usize, value: u64) {
    // SAFETY: the caller names the word, and its contract.
    unsafe { ptr::write_volatile(va as *mut u64, value) }
}

/// Wait until a word of the segment leaves zero.
///
/// SAFETY: `va` is a word inside a segment this process holds.
unsafe fn await_word(va: usize) -> u64 {
    loop {
        // SAFETY: `va` is a word inside a segment this process holds.
        let seen = unsafe { word(va) };
        if seen != 0 {
            return seen;
        }
        hint::spin_loop();
    }
}

/// The C `main` `_start` calls: the program's whole run.
#[unsafe(no_mangle)]
extern "C" fn main(_argc: i32, _argv: *const *const u8) {
    let mut out = Out::new();

    let got = raw::segattach(0, b"shared\0", 0, LEN);
    if got == -1 {
        let mut why = [0u8; raw::ERRMAX];
        let _ = write!(out, "segshare: the segattach failed: {}\n", errstr(&mut why));
        out.line();
        raw::exits(b"segattach failed");
    }
    let seg = got as usize;
    let _ = write!(out, "segshare: a shared segment of {LEN} bytes at {seg:#x}\n");
    out.line();
    let got = raw::segattach(0, b"shared\0", 0, PAGE);
    if got == -1 {
        let mut why = [0u8; raw::ERRMAX];
        let _ = write!(out, "segshare: the signals' segattach failed: {}\n", errstr(&mut why));
        out.line();
        raw::exits(b"segattach failed");
    }
    let flags = got as usize;
    let last = seg + LEN - PAGE;
    // The signals: word 0, the parent has read the child's writes; word 1,
    // the child has freed page 1; word 2, the parent has detached.
    // SAFETY: the big segment's first and last pages, and the signals'
    // three words, which the kernel gives zeroed.
    unsafe {
        put(seg, 0x5a5a_0000);
        put(last, 0x5a5a_ffff);
        let _ = (word(flags), word(flags + 8), word(flags + 16));
    }

    // SAFETY: the call returns in two processes, and this program is built
    // for that: the child takes the branch below and exits.
    let child = unsafe { raw::rfork(RFPROC) };
    if child == -1 {
        let mut why = [0u8; raw::ERRMAX];
        let _ = write!(out, "segshare: rfork failed: {}\n", errstr(&mut why));
        out.line();
        raw::exits(b"rfork failed");
    }

    if child == 0 {
        // The child: a page the parent never touched, and one more; then
        // the parent's word that it has read them.
        // SAFETY: pages 1 and 700 of the segment, writable in both; the
        // signals' segment, held to the end.
        unsafe {
            put(seg + PAGE, 0xfeed_face);
            put(seg + 700 * PAGE, 0xbeef_0700);
            await_word(flags);
            let freed = raw::segfree(seg + PAGE, PAGE);
            let after = word(seg + PAGE);
            put(flags + 8, 1);
            await_word(flags + 16);
            let kept = word(seg + 700 * PAGE);
            let gone = raw::segdetach(seg);
            let _ = write!(
                out,
                "segshare: the child freed page 1 ({freed}) and reads {after}; after the parent's detach its page 700 reads {kept:#x}; detached {gone}\n"
            );
            let _ = raw::segdetach(flags);
        }
        out.line();
        raw::exits(b"");
    }

    let _ = write!(out, "segshare: forked\n");
    out.line();

    // The parent: the child's two writes, then its word that it has them.
    // SAFETY: the child's pages, mapped in both by the segment; the
    // signals' segment, held until the child is done.
    unsafe {
        let one = await_word(seg + PAGE);
        let seven_hundred = await_word(seg + 700 * PAGE);
        let _ = write!(out, "segshare: the child's page 1 reads {one:#x}, its page 700 reads {seven_hundred:#x}\n");
        out.line();
        put(flags, 1);
        await_word(flags + 8);
        let after = word(seg + PAGE);
        let _ = write!(out, "segshare: the child freed page 1: the parent reads {after}\n");
        out.line();
        let gone = raw::segdetach(seg);
        let _ = write!(out, "segshare: the parent detached {gone}\n");
        out.line();
        put(flags + 16, 1);
    }
    let mut done = [0u8; raw::ERRMAX];
    let _ = raw::await_child(&mut done);
    // SAFETY: the signals' segment, the parent's own handle.
    let _ = unsafe { raw::segdetach(flags) };
    raw::exits(b"");
}
