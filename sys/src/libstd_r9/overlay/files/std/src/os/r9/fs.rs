//! Plan 9's additions to `std::fs`'s open options and permissions: the
//! permission bits a new file takes, `open(2)`'s two flags, and the mode
//! word read back (plan 09-19).
//!
//! `std::fs::OpenOptions` asks for an access mode, a create and a
//! truncate; Plan 9's `open(2)` takes two bits more and `create(2)` a
//! permission word, and these are them.  A unix program knows the same
//! three as `std::os::unix::fs::OpenOptionsExt` and `PermissionsExt`.
//!
//! Under `std::os::r9`, one of the overlay's signature directories, for
//! its parent's sake (`fork`'s `unsafe fn`): this file declares none, and
//! says both attributes — the directory's, and the `forbid` every other
//! file of the overlay says.

#![stable(feature = "r9_ext", since = "1.95.0")]
#![forbid(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

use crate::fs::{OpenOptions, Permissions};
use crate::sys::{AsInner, AsInnerMut, FromInner};

/// Plan 9's additions to [`OpenOptions`](crate::fs::OpenOptions).
#[stable(feature = "r9_ext", since = "1.95.0")]
pub trait OpenOptionsExt {
    /// Sets the permission bits that a new file is created with.
    ///
    /// If a new file is created as part of an `OpenOptions::open` call
    /// then these bits are the file's mode.  If none are set, the default
    /// of `0o666` is used.  Plan 9 has no umask: the bits are the file's
    /// as asked — and a file server keeps what it keeps of them (the
    /// donor's ramfs masks a new file's by its parent directory's; a file
    /// of its root, asked 0666, is 0664).
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn mode(&mut self, mode: u32) -> &mut Self;

    /// `open(2)`'s `OCEXEC`: the descriptor leaves the table at `exec(2)`.
    ///
    /// The mark is the open's, and a descriptor dup'd from it carries it:
    /// a file opened this way and given as a child's standard stream is
    /// gone at the child's exec.  That is how a parent learns that an
    /// exec took (the donor's libthread `procexec`: the status pipe's one
    /// end is opened this way, and its end of file says the exec did).
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn close_on_exec(&mut self, yes: bool) -> &mut Self;

    /// `open(2)`'s `ORCLOSE`: the file goes when the last reference to
    /// this open does.
    ///
    /// The kernel's devices honour it — a service posted in `#s`, a file
    /// of `#e` — and so does a dup of the descriptor, the last of them
    /// to go; what a file server answers to the bit is the server's.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn remove_on_close(&mut self, yes: bool) -> &mut Self;
}

#[stable(feature = "r9_ext", since = "1.95.0")]
impl OpenOptionsExt for OpenOptions {
    fn mode(&mut self, mode: u32) -> &mut OpenOptions {
        self.as_inner_mut().mode(mode);
        self
    }

    fn close_on_exec(&mut self, yes: bool) -> &mut OpenOptions {
        self.as_inner_mut().close_on_exec(yes);
        self
    }

    fn remove_on_close(&mut self, yes: bool) -> &mut OpenOptions {
        self.as_inner_mut().remove_on_close(yes);
        self
    }
}

/// The mode word of a file, as stat(5) gives it.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub trait PermissionsExt {
    /// Returns the mode word: the permission bits in its low nine, and
    /// the flags above them — `DMDIR` (0x8000_0000) for a directory,
    /// `DMAPPEND` (0x4000_0000), `DMEXCL` (0x2000_0000).
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn mode(&self) -> u32;

    /// Sets the mode word.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn set_mode(&mut self, mode: u32);

    /// A set of permissions from a mode word.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn from_mode(mode: u32) -> Self;
}

#[stable(feature = "r9_ext", since = "1.95.0")]
impl PermissionsExt for Permissions {
    fn mode(&self) -> u32 {
        self.as_inner().mode()
    }

    fn set_mode(&mut self, mode: u32) {
        *self = Self::from_mode(mode);
    }

    fn from_mode(mode: u32) -> Permissions {
        Permissions::from_inner(FromInner::from_inner(mode))
    }
}
