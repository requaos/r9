//! The entry point of every r9 user program, and the kernel's seed block
//! read back.  It lives in `std`, so a program links nothing but `std` and
//! its own code.  (The thread backend's first instructions join it here.)
//!
//! A floor module (Phase 9's D-08): the entry point is module assembly,
//! and the seed block is read through raw pointers.

#![deny(undocumented_unsafe_blocks)]

use crate::ffi::OsString;

use super::{ARGV, ARGC};

// The entry point, the first byte of the text segment (0x200028, the
// kernel's INITTEXT), alone in its section: `.text` is 16-byte aligned
// and the entry must be the segment's very first byte.  The kernel
// enters with the Tos pointer in AX and the `[argc][argv…]` block at SP;
// `main` is the C symbol rustc generates for `fn main`, which runs the
// runtime's start-up (`std::rt::lang_start` is private) and never
// returns.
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
    // main never returns (the runtime exits); if it did: exits(nil),
    // number 8 in BP with a zero pointer in the first argument slot.
    "xor esi, esi",
    "push rsi",
    "push rsi",
    "mov ebp, 8",
    "syscall",
    ".size _start, . - _start",
);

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

/// The arguments of the process, from the `[argc][argv…]` block the kernel
/// seeded at the top of the stack and `init` remembered.
pub(crate) fn arguments() -> Vec<OsString> {
    let argc = ARGC.load(crate::sync::atomic::Ordering::Relaxed);
    let argv = ARGV.load(crate::sync::atomic::Ordering::Relaxed) as *const *const u8;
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
