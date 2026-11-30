//! The r9 platform layer: Plan 9 syscalls through `raw`, the entry point
//! in `rt`, and the pieces of `std::sys::pal` every other backend module
//! reaches.  (The lock is `deny(undocumented_unsafe_code)`, not `forbid`:
//! `init` and `cleanup` are `unsafe fn` by std's signature, and their
//! bodies hold no unsafe operation.)

#![deny(undocumented_unsafe_code)]

pub mod os;
pub mod r9err;
pub mod raw;
pub(crate) mod rt;

use crate::io;
use crate::sync::atomic::{AtomicIsize, AtomicUsize, Ordering::Relaxed};

// The kernel's `[argc][argv…]` block, as `init` received it: the arguments
// are read once, lazily, by `rt::arguments`.
static ARGC: AtomicIsize = AtomicIsize::new(0);
static ARGV: AtomicUsize = AtomicUsize::new(0);

/// # Safety
///
/// Must be called only once, during runtime initialization.
pub unsafe fn init(argc: isize, argv: *const *const u8, _sigpipe: u8) {
    ARGC.store(argc, Relaxed);
    ARGV.store(argv as usize, Relaxed);
    r9err::init();
}

/// # Safety
///
/// Must be called only once, during runtime cleanup.
pub unsafe fn cleanup() {}

pub fn unsupported<T>() -> io::Result<T> {
    Err(unsupported_err())
}

pub fn unsupported_err() -> io::Error {
    io::Error::UNSUPPORTED_PLATFORM
}

/// Abort the process.  There is no trap to raise on r9: the message says
/// what happened, on the kernel's own terms.
pub fn abort_internal() -> ! {
    raw::exits(b"rust: abort")
}

/// A syscall's result as `std::io` has it: `-1` becomes the kernel's
/// message, interned, as an "os error" whose number is the table slot.
pub fn cvt(r: isize) -> io::Result<usize> {
    if r == -1 {
        let mut buf = [0u8; 128];
        raw::errstr(&mut buf);
        let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        Err(io::Error::from_raw_os_error(r9err::intern(&buf[..n])))
    } else {
        Ok(r as usize)
    }
}

/// The last error's table slot, for `io::Error::last_os_error()`.
pub fn errno() -> i32 {
    r9err::last()
}
