//! Plan 9's additions to `std::fs`'s open options, permissions and
//! metadata: the permission bits a new file takes, `open(2)`'s two flags,
//! the mode word read back, and stat(5) fields including ownership.
//!
//! `std::fs::OpenOptions` asks for an access mode, a create and a
//! truncate; Plan 9's `open(2)` takes two bits more and `create(2)` a
//! permission word, and these are them.  A unix program knows the same
//! three as `std::os::unix::fs::OpenOptionsExt` and `PermissionsExt`, and
//! the record's fields as `std::os::unix::fs::MetadataExt`.
//!
//! Under `std::os::r9`, one of the overlay's signature directories, for
//! its parent's sake (`fork`'s `unsafe fn`): this file declares none, and
//! says both attributes — the directory's, and the `forbid` every other
//! file of the overlay says.

#![stable(feature = "r9_ext", since = "1.95.0")]
#![forbid(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

use crate::ffi::OsStr;
use crate::fs::{DirBuilder, Metadata, OpenOptions, Permissions};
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

/// Plan 9's addition to [`DirBuilder`](crate::fs::DirBuilder): the
/// permission word a new directory is created with.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub trait DirBuilderExt {
    /// Sets the permission bits `create(2)` is given with DMDIR; the
    /// default is `0o755`.  Plan 9 has no umask: the file server masks
    /// them by the parent directory's, as the donor's `mkdir` relies on.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn mode(&mut self, mode: u32) -> &mut Self;
}

#[stable(feature = "r9_ext", since = "1.95.0")]
impl DirBuilderExt for DirBuilder {
    fn mode(&mut self, mode: u32) -> &mut DirBuilder {
        self.as_inner_mut().set_mode(mode);
        self
    }
}

/// A file's qid — stat(5)'s identity of a file where unix keeps an inode
/// number: `path` names it, `vers` changes with its contents and `typ` is
/// its kind of file (`QTDIR` for a directory).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[stable(feature = "r9_ext", since = "1.95.0")]
pub struct Qid {
    /// The server's number for the file, unique on its device.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub path: u64,
    /// The version of the file's contents.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub vers: u32,
    /// The kind of file: `QTDIR`, or zero for a plain file (stat(5)).
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub typ: u8,
}

/// Plan 9's additions to [`Metadata`]: the stat(5) record's fields, as the
/// file server wrote it — the fixed part and the owners the record's
/// variable tail holds.
///
/// A unix program knows the same fields as `std::os::unix::fs::MetadataExt`;
/// Plan 9's owners are byte strings rather than numbers, and its identity
/// is a [`Qid`] rather than an inode.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub trait MetadataExt {
    /// The device the file is on: the stat(5) record's `dev`.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn dev(&self) -> u32;

    /// The file's qid: its server's name for it, its version and its kind.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn qid(&self) -> Qid;

    /// The mode word: the permission bits in its low nine, and the flags
    /// above them (`DMDIR`, `DMAPPEND`, `DMEXCL`).
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn mode(&self) -> u32;

    /// The file's length in bytes: the record's `length`.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn length(&self) -> u64;

    /// The last read, in seconds since the epoch — stat(5) keeps no
    /// nanoseconds.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn atime(&self) -> u32;

    /// The last write, in seconds since the epoch.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn mtime(&self) -> u32;

    /// The record's `type`: the server's word for the file, "for kernel
    /// use"; the kernel's own devices say zero.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn type_(&self) -> u16;

    /// The file's owner, a byte string rather than a uid.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn uid(&self) -> &OsStr;

    /// The file's group.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn gid(&self) -> &OsStr;

    /// The last writer of the file, which a server without one leaves its
    /// uid.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    fn muid(&self) -> &OsStr;
}

#[stable(feature = "r9_ext", since = "1.95.0")]
impl MetadataExt for Metadata {
    fn dev(&self) -> u32 {
        self.as_inner().dev()
    }

    fn qid(&self) -> Qid {
        let (typ, vers, path) = self.as_inner().qid();
        Qid { path, vers, typ }
    }

    fn mode(&self) -> u32 {
        self.as_inner().mode()
    }

    fn length(&self) -> u64 {
        self.as_inner().length()
    }

    fn atime(&self) -> u32 {
        self.as_inner().atime()
    }

    fn mtime(&self) -> u32 {
        self.as_inner().mtime()
    }

    fn type_(&self) -> u16 {
        self.as_inner().type_()
    }

    fn uid(&self) -> &OsStr {
        self.as_inner().uid()
    }

    fn gid(&self) -> &OsStr {
        self.as_inner().gid()
    }

    fn muid(&self) -> &OsStr {
        self.as_inner().muid()
    }
}
