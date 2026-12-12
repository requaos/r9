//! `std::process`'s r9 addition: `exec(2)` in the calling process (plan
//! 11-01), the donor's `exec` where a unix program has
//! `std::os::unix::process::CommandExt::exec`.
//!
//! A `Command` built here is not spawned: `exec` replaces this process's
//! image with the command's program and returns only on failure, with the
//! kernel's reason.  What the command carries is what is applied — the
//! streams the caller set, its directory, its environment changes — and
//! nothing else: the descriptors at 3 and above stay, as a shell's
//! redirections and its `/fd/N` names need, and the note group is this
//! process's still.  That is the difference from `Command::spawn`, whose
//! child closes every descriptor and forks in a note group of its own.
//!
//! Under `std::os::r9`, one of the overlay's signature directories, for
//! its parent's sake (`fork`'s `unsafe fn`): this file declares none, and
//! says both attributes — the directory's, and the `forbid` every other
//! file of the overlay says.

#![stable(feature = "r9_ext", since = "1.95.0")]
#![forbid(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

use crate::io;
use crate::process::Command;
use crate::sys::AsInnerMut;

/// Plan 9's additions to [`Command`](crate::process::Command).
#[stable(feature = "r9_ext", since = "1.95.0")]
pub trait CommandExt {
    /// Replaces the current process with the command's program, run with
    /// its arguments.
    ///
    /// Returns only on failure: the kernel's reason — a program that is
    /// not there, not executable, or refused — and this image intact.  The
    /// caller's descriptor table is its own: a descriptor at 3 or above is
    /// not closed, and the note group is unchanged, so a shell's
    /// redirections and its children's notes survive the exec.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn exec(&mut self) -> io::Error;
}

#[stable(feature = "r9_ext", since = "1.95.0")]
impl CommandExt for Command {
    fn exec(&mut self) -> io::Error {
        self.as_inner_mut().exec()
    }
}
