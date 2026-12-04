//! `IsTerminal` for r9.  Plan 9 has no `isatty(2)`: a descriptor is the
//! console when `fd2path(2)` names it so.
//!
//! std gives the trait to seven types — `fs::File`, the three standard
//! streams and their locks — and hands each to this function as it is.  An
//! `AsFd` would be the way to a descriptor, and r9's std has no
//! `std::os::fd` yet: that comes with the plan that first needs `OwnedFd`,
//! when the pipe and socket types can take the fd module's impls with it.
//! Until then each of the seven names its descriptor through `Console`.

#![forbid(unsafe_code)]

use crate::fs;
use crate::io;
use crate::sys::AsInner;
use crate::sys::pal::fd2path;

/// The console's names, as the kernel gives them: `/dev/cons` after the
/// bind — the standard streams' (measured, plan 09-07) — and `/cons`,
/// which is what `fd2path(2)` says of a descriptor walked from the device
/// itself (`#c/cons`: the kernel keeps no device name in such a name, a
/// finding for the kernel).  `#c/cons` is the name the kernel would give
/// once it keeps the device.
const CONSOLE: [&[u8]; 3] = [b"/dev/cons", b"#c/cons", b"/cons"];

pub fn is_terminal<T: Console + ?Sized>(handle: &T) -> bool {
    fd2path(handle.descriptor())
        .is_ok_and(|path| CONSOLE.contains(&path.as_os_str().as_encoded_bytes()))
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
