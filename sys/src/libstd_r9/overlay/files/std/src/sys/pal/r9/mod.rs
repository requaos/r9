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

use crate::ffi::OsString;
use crate::io;
use crate::path::{Path, PathBuf};
use crate::sync::atomic::{AtomicIsize, AtomicUsize, Ordering::Relaxed};
use crate::sys::FromInner;
use crate::sys::os_str::Buf;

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

/// `f` over a path's bytes NUL-terminated, the form every syscall that
/// takes a name wants (`raw`'s wrappers check it); a NUL inside the path is
/// the error it is on every platform.
pub(crate) fn named<T>(path: &Path, f: &dyn Fn(&[u8]) -> io::Result<T>) -> io::Result<T> {
    crate::sys::helpers::run_path_with_cstr(path, &|name| f(name.to_bytes_with_nul()))
}

/// The name `fd2path(2)` gives descriptor `fd`: what the kernel opened —
/// after the unions and the mounts — written back NUL-terminated into a
/// buffer of the kernel's longest name, and kept as the kernel keeps it,
/// `..` elements included (`fs::resolved` resolves those).  The kernel's
/// name for the root is the empty string: to this crate's callers it is `/`.
pub(crate) fn fd2path(fd: usize) -> io::Result<PathBuf> {
    let mut buf = [0u8; raw::PATHMAX];
    cvt(raw::fd2path(fd, &mut buf))?;
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    // r9's `OsStr` is bytes without restriction, so the name is an encoding by construction.
    let name = PathBuf::from(OsString::from_inner(Buf::from_inner(buf[..n].to_vec())));
    Ok(if name.as_os_str().is_empty() { PathBuf::from("/") } else { name })
}
