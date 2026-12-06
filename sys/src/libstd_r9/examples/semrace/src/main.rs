//! `semrace` — semacquire(2) and semrelease(2) under contention (a raw
//! `#![no_std]` program for x86_64 and aarch64).
//!
//! Four processes share one semaphore word through `rfork(RFPROC|RFMEM)`
//! and each acquires it and releases it CYCLES times.  A releaser that
//! comes back for the word at once meets the process its own release just
//! woke — two readers of one unit, on two processors.  What the kernel
//! does in that meeting is not sampled: three counts are the whole run's
//! answer.
//!
//!   * the word: it starts at 1 and must end at 1.  One unit goes per
//!     release and one acquire takes one: a second process let through
//!     on the same unit leaves the word a unit richer, and an increment
//!     lost between two releases leaves it poorer.
//!   * who is inside: a counter raised after each acquire and lowered
//!     before each release.  Two processes between the two is `overlap`.
//!   * that everyone finishes: a process left asleep on a release meant
//!     for it is `not-finished`.
//!
//! Every line begins `semrace: `.  The last is `semrace: PASS` or
//! `semrace: FAIL <count>: <the kernel's words>` or `semrace: FAIL <what>
//! [<what>…]` (the counts that were wrong), and the exit message names a
//! failure.
//!
//!   semrace [cycles [processes]]     defaults: 2000 4
//!
//! A run's length is its handoffs: with exclusion holding, every pass of
//! the word from one process to another is a context switch — on the
//! TCG gate's two starved processors about a millisecond each, so the
//! default is a few seconds there and a blink under KVM.

#![no_std]
#![no_main]

use core::ffi::CStr;
use core::fmt::Write as _;
use core::sync::atomic::{AtomicI32, AtomicU32, Ordering};

/// Syscall numbers (Harvey sys/src/libc/9syscall/sys.h), as r9's `DISPATCH`
/// table indexes them.
mod nr {
    pub const EXITS: usize = 8;
    pub const RFORK: usize = 19;
    pub const ERRSTR: usize = 41;
    pub const PWRITE: usize = 51;
    pub const NSEC: usize = 53;
    pub const SEMACQUIRE: usize = 37;
    pub const SEMRELEASE: usize = 38;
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
}

/// What the program says to the kernel.
mod raw {
    use super::{nr, wire};
    use core::sync::atomic::AtomicI32;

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

    /// # Safety
    /// `rfork` returns in two processes.
    pub unsafe fn rfork(flag: usize) -> isize {
        unsafe { wire::sys1(nr::RFORK, flag) }
    }

    /// `semacquire(addr, 1)`: 1 once a unit is taken, -1 on an error.
    pub fn semacquire(word: &AtomicI32) -> isize {
        // SAFETY: SEMACQUIRE takes the word's address (four-aligned) and
        // the blocking flag.
        unsafe { wire::sys2(nr::SEMACQUIRE, word as *const AtomicI32 as usize, 1) }
    }

    /// `semrelease(addr, 1)`: the word's new value, -1 on an error.
    pub fn semrelease(word: &AtomicI32) -> isize {
        // SAFETY: SEMRELEASE takes the word's address (four-aligned) and
        // the delta.
        unsafe { wire::sys2(nr::SEMRELEASE, word as *const AtomicI32 as usize, 1) }
    }

    pub fn pwrite(fd: usize, buf: &[u8], offset: usize) -> isize {
        // SAFETY: PWRITE takes four words; the slice is readable for its
        // whole length.
        unsafe { wire::sys4(nr::PWRITE, fd, buf.as_ptr() as usize, buf.len(), offset) }
    }
}

use raw::{errstr, exits, nsec, pwrite, rfork, semacquire, semrelease};

const RFPROC: usize = 1 << 4;
const RFMEM: usize = 1 << 5;
const RFNOWAIT: usize = 1 << 6;

/// The most processes one run may have.
const MAX_PROCS: usize = 16;
/// How long the others may take after the parent's own cycles, at the
/// least (ns); above that the limit is a multiple of the parent's time,
/// since each of them has the same cycles to run.
const LIMIT_NS: i64 = 10_000_000_000;
/// Turns of the critical section: a few microseconds, long enough that a
/// second process let in meets the first there.
const SPIN: usize = 2_000;

/// The semaphore: one unit, in the data segment, shared under RFMEM.
static WORD: AtomicI32 = AtomicI32::new(1);
/// How many processes are between acquire and release.
static HELD: AtomicI32 = AtomicI32::new(0);
/// How often a process found another inside.
static OVERLAP: AtomicU32 = AtomicU32::new(0);
/// How many processes finished their cycles.
static DONE: AtomicU32 = AtomicU32::new(0);
/// Acquires and releases per process.
static ACQUIRES: [AtomicU32; MAX_PROCS] = const { [const { AtomicU32::new(0) }; MAX_PROCS] };
static RELEASES: [AtomicU32; MAX_PROCS] = const { [const { AtomicU32::new(0) }; MAX_PROCS] };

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
    exits(b"semrace panicked")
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

impl core::fmt::Write for Out {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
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

/// Say a failed call with the kernel's words (the caller names the count
/// it failed).
fn refused(out: &mut Out, what: &str) {
    let mut buf = [0u8; raw::ERRMAX];
    errstr(&mut buf);
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    // SAFETY: the kernel writes UTF-8 error strings, NUL-terminated.
    let words = unsafe { core::str::from_utf8_unchecked(&buf[..n]) };
    let _ = write!(out, "semrace: FAIL {what}: {words}\n");
    out.flush();
}

/// One process's cycles: take the word, count who is inside, give it back.
fn contender(me: usize, cycles: u32, out: &mut Out) -> bool {
    for _ in 0..cycles {
        match semacquire(&WORD) {
            1 => {}
            // With block set the kernel answers 1 or -1; a 0 is a refusal
            // without words.
            _ => {
                refused(out, "semacquire");
                return false;
            }
        }
        ACQUIRES[me].fetch_add(1, Ordering::Relaxed);
        if HELD.fetch_add(1, Ordering::SeqCst) != 0 {
            OVERLAP.fetch_add(1, Ordering::Relaxed);
        }
        for _ in 0..SPIN {
            core::hint::spin_loop();
        }
        HELD.fetch_sub(1, Ordering::SeqCst);
        if semrelease(&WORD) < 0 {
            refused(out, "semrelease");
            return false;
        }
        RELEASES[me].fetch_add(1, Ordering::Relaxed);
    }
    DONE.fetch_add(1, Ordering::SeqCst);
    true
}

/// A decimal argument, or `None`.
fn number(text: &[u8]) -> Option<u32> {
    let mut n: u32 = 0;
    if text.is_empty() {
        return None;
    }
    for &c in text {
        if !c.is_ascii_digit() {
            return None;
        }
        n = n.checked_mul(10)?.checked_add(u32::from(c - b'0'))?;
    }
    Some(n)
}

/// One argument's bytes, up to its NUL.
fn arg_text(p: usize) -> &'static [u8] {
    // SAFETY: the kernel's argument strings are NUL-terminated and live
    // for the program.
    unsafe { CStr::from_ptr(p as *const core::ffi::c_char) }.to_bytes()
}

/// The counts that were wrong, spaced, for the last line.
fn wrong(list: &mut [u8; 96], len: &mut usize, what: &str) {
    let words = what.as_bytes();
    if *len + 1 + words.len() > list.len() {
        return;
    }
    if *len > 0 {
        list[*len] = b' ';
        *len += 1;
    }
    list[*len..*len + words.len()].copy_from_slice(words);
    *len += words.len();
}

#[unsafe(no_mangle)]
extern "C" fn main(argc: usize, argv: *const usize) {
    let mut out = Out::new();
    // SAFETY: argument `i` is read only when argc says it exists, and the
    // kernel's argument array is live for the program.
    let arg = |i: usize| number(arg_text(unsafe { *argv.add(i) }));
    let cycles = if argc > 1 { arg(1) } else { None }.unwrap_or(2_000);
    let procs =
        if argc > 2 { arg(2) } else { None }.unwrap_or(4).clamp(2, MAX_PROCS as u32) as usize;

    let _ = write!(out, "semrace: {procs} processes, {cycles} cycles each, one word\n");
    out.flush();

    let start = nsec();
    for me in 1..procs {
        // SAFETY: the child takes the `pid == 0` branch and leaves without
        // returning across this call's frame.
        match unsafe { rfork(RFPROC | RFMEM | RFNOWAIT) } {
            0 => {
                if !contender(me, cycles, &mut Out::new()) {
                    exits(b"semrace failed");
                }
                exits(b"");
            }
            pid if pid < 0 => {
                refused(&mut out, "rfork");
                exits(b"semrace failed");
            }
            _ => {}
        }
    }
    if !contender(0, cycles, &mut out) {
        exits(b"semrace failed");
    }

    // Everyone else, one after the other at worst: each has the same
    // cycles as the parent ran, so eight times the parent's whole run
    // tells a process left asleep from a slow machine.
    let mine = nsec() - start;
    let limit = LIMIT_NS.max(8 * mine);
    let mut nanos = mine;
    while DONE.load(Ordering::SeqCst) < procs as u32 {
        nanos = nsec() - start;
        if nanos > limit {
            break;
        }
        core::hint::spin_loop();
    }

    let done = DONE.load(Ordering::SeqCst);
    let word = WORD.load(Ordering::SeqCst);
    let held = HELD.load(Ordering::SeqCst);
    let overlap = OVERLAP.load(Ordering::Relaxed);
    let acquires: u64 =
        ACQUIRES[..procs].iter().map(|c| u64::from(c.load(Ordering::Relaxed))).sum();
    let releases: u64 =
        RELEASES[..procs].iter().map(|c| u64::from(c.load(Ordering::Relaxed))).sum();

    let mut list = [0u8; 96];
    let mut len = 0usize;
    if done < procs as u32 {
        wrong(&mut list, &mut len, "not-finished");
    }
    if word != 1 {
        wrong(&mut list, &mut len, "word");
    }
    if held != 0 {
        wrong(&mut list, &mut len, "held");
    }
    if overlap != 0 {
        wrong(&mut list, &mut len, "overlap");
    }
    if acquires != u64::from(cycles) * procs as u64 {
        wrong(&mut list, &mut len, "acquires");
    }
    if releases != acquires {
        wrong(&mut list, &mut len, "releases");
    }

    let _ = write!(
        out,
        "semrace: word {word} held {held} overlap {overlap} acquires {acquires} releases {releases} \
         finished {done} of {procs} in {nanos} ns\n"
    );
    if len > 0 {
        // SAFETY: `wrong` copied UTF-8 text and nothing else into the list.
        let counts = unsafe { core::str::from_utf8_unchecked(&list[..len]) };
        let _ = write!(out, "semrace: FAIL {counts}\n");
        out.flush();
        exits(b"semrace failed");
    }
    let _ = write!(out, "semrace: PASS\n");
    out.flush();
    exits(b"");
}
