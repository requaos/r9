//! `IsTerminal` for r9.  Plan 9 has no `isatty(2)`: a descriptor is the
//! console when `fd2path(2)` names it so.
//!
//! std gives the trait to nine types — `fs::File`, the three standard
//! streams and their locks, and (plan 09-19) `std::os::fd`'s `OwnedFd` and
//! `BorrowedFd` — and hands each to this function as it is.  Each of the
//! nine names its descriptor through `Console`, this backend's own trait,
//! and the two fd types name theirs as every other type does.

#![forbid(unsafe_code)]

use crate::fs;
use crate::io;
use crate::os::fd::AsRawFd;
use crate::sys::AsInner;
use crate::sys::fs as sys_fs;
use crate::sys::pal::fd2path;

/// The console's names, as the kernel gives them: `/dev/cons` after the
/// bind — the standard streams' (measured, plan 09-07) — and `/cons`,
/// which is what `fd2path(2)` says of a descriptor walked from the device
/// itself (`#c/cons`: the kernel keeps no device name in such a name, a
/// finding for the kernel).  `#c/cons` is the name the kernel would give
/// once it keeps the device.
const CONSOLE: [&[u8]; 3] = [b"/dev/cons", b"#c/cons", b"/cons"];

pub fn is_terminal<T: Console + ?Sized>(handle: &T) -> bool {
    let descriptor = handle.descriptor();
    if fd2path(descriptor).is_ok_and(|path| CONSOLE.contains(&path.as_os_str().as_encoded_bytes()))
    {
        return true;
    }
    // The kernel's preopen: fd 0/1/2 are devcons chans with no path.
    sys_fs::console_descriptor(descriptor)
}

/// The descriptor a type std gives `IsTerminal` stands on.
pub trait Console {
    fn descriptor(&self) -> usize;
}

impl Console for fs::File {
    fn descriptor(&self) -> usize {
        self.as_inner().descriptor()
    }
}

impl Console for crate::os::fd::OwnedFd {
    fn descriptor(&self) -> usize {
        self.as_raw_fd() as usize
    }
}

impl Console for crate::os::fd::BorrowedFd<'_> {
    fn descriptor(&self) -> usize {
        self.as_raw_fd() as usize
    }
}

impl Console for io::Stdin {
    fn descriptor(&self) -> usize {
        0
    }
}

impl Console for io::Stdout {
    fn descriptor(&self) -> usize {
        1
    }
}

impl Console for io::Stderr {
    fn descriptor(&self) -> usize {
        2
    }
}

// A lock is of its stream: the same descriptor.
impl Console for io::StdinLock<'_> {
    fn descriptor(&self) -> usize {
        0
    }
}

impl Console for io::StdoutLock<'_> {
    fn descriptor(&self) -> usize {
        1
    }
}

impl Console for io::StderrLock<'_> {
    fn descriptor(&self) -> usize {
        2
    }
}
