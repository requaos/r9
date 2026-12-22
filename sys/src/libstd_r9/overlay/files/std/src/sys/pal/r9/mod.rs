//! The r9 platform layer: Plan 9 syscalls through `raw`, the entry point
//! in `rt`, and the pieces of `std::sys::pal` every other backend module
//! reaches.
//!
//! The overlay follows the kernel's unsafe policy. Rustc's lints are enforced by
//! `std_build`, which lifts cargo's lint cap for the crate `std`: a file
//! that may hold no `unsafe` says `#![forbid(unsafe_code)]`, and std's own
//! crate attributes (`#![deny(fuzzy_provenance_casts)]` among them) reach
//! the overlay.  The kernel's other rule — every `unsafe` under a
//! `SAFETY:` comment — is clippy's lint, which no clippy run reads in a
//! crate cargo rebuilds: `xtask`'s `overlay_lints` holds the overlay to it
//! by reading the files, in `cargo xtask test`.  `init` and `cleanup` are
//! `unsafe fn` by std's signature, and their bodies hold no unsafe
//! operation.  The one unsafe thing in this file is `Locked`, the spin
//! lock the sync backend's waiter table stands on: no lock of `std` can
//! be under `std`'s own locks.

pub mod futex;
// The family table has no syscall dependencies, so xtask tests it on the host.
mod family;
pub mod os;
pub mod r9err;
pub mod raw;
pub(crate) mod rt;
// The futex's waiter queue: plain memory, and so tested on the host too
// (`xtask`'s `futex_waiters`, which compiles the file by path).
mod waiters;

use crate::cell::UnsafeCell;
use crate::ffi::{OsStr, OsString};
use crate::io;
use crate::path::{Path, PathBuf};
use crate::ptr::null_mut;
use crate::sync::atomic::{
    AtomicBool, AtomicIsize, AtomicPtr, Ordering::Acquire, Ordering::Relaxed, Ordering::Release,
};
use crate::sys::FromInner;
use crate::sys::env;
use crate::sys::os_str::Buf;

// The kernel's `[argc][argv…]` block, as `init` received it: the arguments
// are read once, lazily, by `rt::arguments`.  The pointer is kept a
// pointer, not an address: no integer stands between `init` and the read.
static ARGC: AtomicIsize = AtomicIsize::new(0);
static ARGV: AtomicPtr<*const u8> = AtomicPtr::new(null_mut());

/// # Safety
///
/// Must be called only once, during runtime initialization.
pub unsafe fn init(argc: isize, argv: *const *const u8, _sigpipe: u8) {
    ARGC.store(argc, Relaxed);
    ARGV.store(argv.cast_mut(), Relaxed);
    r9err::init();
}

/// # Safety
///
/// Must be called only once, during runtime cleanup.
pub unsafe fn cleanup() {}

/// `std::env::set_var`'s and `remove_var`'s backend half: `unsafe fn` by
/// std's signature, as `init` and `cleanup` are — the unix backend's
/// writes an array every thread may be reading.  Here a variable is a file
/// the environment's own lock serialises, and neither body holds an unsafe
/// operation; the work is `sys::env::r9`'s, which forbids `unsafe`.
///
/// # Safety
///
/// Nothing of the caller's: the signature is std's, and the file is the
/// kernel's to write.
pub unsafe fn setenv(key: &OsStr, value: &OsStr) -> io::Result<()> {
    env::set(key, value)
}

/// # Safety
///
/// Nothing of the caller's, as `setenv`'s: a removal is a file the kernel
/// removes.
pub unsafe fn unsetenv(name: &OsStr) -> io::Result<()> {
    env::unset(name)
}

pub fn unsupported<T>() -> io::Result<T> {
    Err(unsupported_err())
}

pub fn unsupported_err() -> io::Error {
    io::Error::UNSUPPORTED_PLATFORM
}

/// Abort the process.  There is no trap to raise on r9: the message says
/// what happened, on the kernel's own terms.  The family's threads end
/// with it, as they do with an exit — unless the caller is one of them,
/// which aborts alone (its joiner gets `Err`). If a thread cannot be
/// interrupted, close the program's descriptors as at exit.
pub fn abort_internal() -> ! {
    if os::end_unless_thread() {
        os::release();
    }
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

/// A file-backed segment attached with `segattach_fd(2)`: the mapping is
/// alive for this value's lifetime and detaches on drop.
pub struct MappedSegment {
    base: usize,
    len: usize,
}

impl MappedSegment {
    /// Attach `class` (NUL-terminated) over `fd` for `len` bytes.
        pub fn attach_fd(
        fd: crate::os::fd::BorrowedFd<'_>,
        class: &[u8],
        len: usize,
    ) -> io::Result<Self> {
        use crate::os::fd::AsRawFd;
        if len == 0 || len > isize::MAX as usize {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "segattach: invalid length"));
        }
        if class.last() != Some(&0) || class[..class.len().saturating_sub(1)].contains(&0) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "segattach: class must be NUL-terminated",
            ));
        }
        let base = cvt(raw::segattach_fd(0, class, 0, len, fd.as_raw_fd() as usize))?;
        Ok(Self { base, len })
    }

        pub fn len(&self) -> usize {
        self.len
    }

        pub fn is_empty(&self) -> bool {
        self.len == 0
    }

        pub fn as_slice(&self) -> &[u8] {
        // SAFETY: `attach_fd` validated a non-zero range `[base, base+len)`
        // and the mapping stays valid until this value's `Drop`; `&self`
        // keeps that borrow alive across the returned slice.
        unsafe {
            crate::slice::from_raw_parts(
                crate::ptr::with_exposed_provenance::<u8>(self.base),
                self.len,
            )
        }
    }

        pub fn as_mut_slice(&mut self) -> &mut [u8] {
        // SAFETY: as in `as_slice`; `&mut self` gives exclusive access to
        // the mapping for the returned slice's lifetime.
        unsafe {
            crate::slice::from_raw_parts_mut(
                crate::ptr::with_exposed_provenance_mut::<u8>(self.base),
                self.len,
            )
        }
    }
}

impl Drop for MappedSegment {
    fn drop(&mut self) {
        // SAFETY: `self.base` is the live attachment from `attach_fd` and no
        // borrow of its bytes can outlive `&mut self` here.
        let _ = unsafe { raw::segdetach(self.base) };
    }
}

/// A spin lock over `T`, for the platform layer's own tables (`futex`'s
/// waiter table): a spin, because the table is what `std`'s locks sleep
/// through — nothing here can wait on one of them — and its sections hold
/// no syscall and no other lock, only memory.  A spinner yields the
/// processor now and then, so a holder that was descheduled gets it back.
pub(crate) struct Locked<T> {
    held: AtomicBool,
    data: UnsafeCell<T>,
}

/// How many spins a waiter for `Locked` takes between two yields.
const YIELDS: u32 = 1024;

// SAFETY: `data` is reached only between `lock`'s acquire and the release
// after its closure returns — one thread at a time — and `T: Send` keeps
// what crosses that way fit to cross threads.
unsafe impl<T: Send> Sync for Locked<T> {}

impl<T> Locked<T> {
    pub const fn new(data: T) -> Locked<T> {
        Locked { held: AtomicBool::new(false), data: UnsafeCell::new(data) }
    }

    /// `f` over the data, alone: every other caller of `lock` waits
    /// outside until it returns.
    pub fn lock<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut spins = 0u32;
        while self.held.swap(true, Acquire) {
            core::hint::spin_loop();
            spins = spins.wrapping_add(1);
            if spins % YIELDS == 0 {
                crate::sys::thread::yield_now();
            }
        }
        struct Held<'a, T>(&'a Locked<T>);
        impl<T> Drop for Held<'_, T> {
            fn drop(&mut self) {
                self.0.held.store(false, Release);
            }
        }
        let _held = Held(self);
        // SAFETY: the lock is held and is released only after `f` returns
        // (on unwind too), so this is the one reach of `data` there is.
        f(unsafe { &mut *self.data.get() })
    }
}
