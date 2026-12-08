//! r9's own interface to Plan 9: the name space, a service posted, the
//! fork, and `std::fs`'s Plan 9 additions (plan 09-19).
//!
//! `std` has no portable shape for what a Plan 9 program does first — it
//! binds a device, posts a service, mounts a file server, forks a server
//! to speak to it — and this module is r9's, as `std::os::unix` is
//! unix's.  Every call is the kernel's own, made through the floors and
//! nothing else, so every function here is safe to call; what the kernel
//! refuses, it refuses with the kernel's words.
//!
//!   * [`bind`] and [`unmount`] change the caller's name space under the
//!     flags of [`MountFlags`].  A process shares its name space with the
//!     process that forked it unless one of the two took `RFNAMEG`, as
//!     rc's children share rc's: what a program binds, it unbinds.
//!   * [`mount`] mounts a file server's conversation at a point of the
//!     name space.  The descriptor stays open — the kernel keeps the
//!     conversation by it — and the call speaks to the server (a version
//!     if the conversation has none, then an attach), so it answers when
//!     the server does, in the server's words.  An authentication
//!     descriptor is refused this era.
//!   * [`rfork_self`] is `rfork(2)` on the caller alone.  [`Rfork`] has
//!     no `RFPROC`, so no process is forked and the call returns once:
//!     the caller's descriptor table, name space, environment group,
//!     note group or rendezvous group becomes a copy, or a new empty one.
//!   * [`post_service`] is the donor's `postfd`: a file of `/srv` naming
//!     a descriptor, at 0600; the entry goes when the file returned is
//!     dropped, and a clone of the file keeps it.
//!   * [`fs`]: [`OpenOptionsExt`](fs::OpenOptionsExt) — a new file's
//!     permission bits, `open(2)`'s close-on-exec and remove-on-close —
//!     and [`PermissionsExt`](fs::PermissionsExt), the mode word read back.
//!
//! The example `srvtest` is every call's use: it is the std gate's leg.

#![stable(feature = "r9_ext", since = "1.95.0")]
#![forbid(unsafe_code)]

use crate::fs::{File, OpenOptions};
use crate::io::{self, Write};
use crate::os::fd::{AsRawFd, BorrowedFd};
use crate::path::Path;
use crate::sys::{cvt, named, raw};

pub mod fs;

use fs::OpenOptionsExt;

/// The flags of `bind(2)` and `mount(2)` (`port/src/dat.rs`; the donor's
/// bits): where what is bound stands among what was there.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[stable(feature = "r9_ext", since = "1.95.0")]
pub struct MountFlags(u32);

#[stable(feature = "r9_ext", since = "1.95.0")]
impl MountFlags {
    /// What is bound takes the place of what was there.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const MREPL: Self = Self::from_bits(raw::MREPL as u32);
    /// What is bound goes before what was there: a union, this tried
    /// first.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const MBEFORE: Self = Self::from_bits(raw::MBEFORE as u32);
    /// What is bound goes after what was there: a union, this tried after
    /// it.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const MAFTER: Self = Self::from_bits(raw::MAFTER as u32);
    /// A create in a union reaches what is bound.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const MCREATE: Self = Self::from_bits(raw::MCREATE as u32);
    /// A mount's cache is kept: the donor's flag for a disk, as the
    /// kernel takes it.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const MCACHE: Self = Self::from_bits(raw::MCACHE as u32);

    /// The kernel's word: these flags as the kernel's bits.
    #[inline]
    #[stable(feature = "r9_ext", since = "1.95.0")]
    #[rustc_const_stable(feature = "r9_ext", since = "1.95.0")]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Whether every flag of `other` is set.
    #[inline]
    #[stable(feature = "r9_ext", since = "1.95.0")]
    #[rustc_const_stable(feature = "r9_ext", since = "1.95.0")]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether no flag is set — `MREPL`, which is no flag.
    #[inline]
    #[stable(feature = "r9_ext", since = "1.95.0")]
    #[rustc_const_stable(feature = "r9_ext", since = "1.95.0")]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    /// The union.
    #[inline]
    #[stable(feature = "r9_ext", since = "1.95.0")]
    #[rustc_const_stable(feature = "r9_ext", since = "1.95.0")]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// A word as the kernel's flags, whatever bits it holds: the kernel
    /// refuses what it does not know (`bind: bad flags`).
    const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }
}

#[stable(feature = "r9_ext", since = "1.95.0")]
impl core::ops::BitOr for MountFlags {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

#[stable(feature = "r9_ext", since = "1.95.0")]
impl core::ops::BitOrAssign for MountFlags {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        *self = self.union(rhs);
    }
}

/// The flags of `rfork(2)` as [`rfork_self`] takes them (`port/src/rfork.rs`;
/// the donor's bits) — the five that give a copy and the three that give
/// a new, empty one, and no `RFPROC`: no process is forked.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[stable(feature = "r9_ext", since = "1.95.0")]
pub struct Rfork(u32);

#[stable(feature = "r9_ext", since = "1.95.0")]
impl Rfork {
    /// The caller's descriptor table becomes a copy, its own from here on.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const RFFDG: Self = Self::from_bits(raw::RFFDG as u32);
    /// The caller's name space becomes a copy.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const RFNAMEG: Self = Self::from_bits(raw::RFNAMEG as u32);
    /// The caller's environment group becomes a copy.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const RFENVG: Self = Self::from_bits(raw::RFENVG as u32);
    /// The caller is in a note group of its own.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const RFNOTEG: Self = Self::from_bits(raw::RFNOTEG as u32);
    /// The caller is in a rendezvous group of its own.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const RFREND: Self = Self::from_bits(raw::RFREND as u32);
    /// The caller's name space becomes a new, empty one: nothing resolves
    /// in it until something is bound.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const RFCNAMEG: Self = Self::from_bits(raw::RFCNAMEG as u32);
    /// The caller's environment group becomes a new, empty one.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const RFCENVG: Self = Self::from_bits(raw::RFCENVG as u32);
    /// The caller's descriptor table becomes a new, empty one — the
    /// standard streams go with it, and nothing can be written after.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const RFCFDG: Self = Self::from_bits(raw::RFCFDG as u32);

    /// The kernel's word: these flags as the kernel's bits.
    #[inline]
    #[stable(feature = "r9_ext", since = "1.95.0")]
    #[rustc_const_stable(feature = "r9_ext", since = "1.95.0")]
    pub const fn bits(self) -> u32 {
        self.0
    }

    /// Whether every flag of `other` is set.
    #[inline]
    #[stable(feature = "r9_ext", since = "1.95.0")]
    #[rustc_const_stable(feature = "r9_ext", since = "1.95.0")]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// The union.  A copy's flag and its empty one together are refused
    /// by the kernel (`rfork: bad flags`).
    #[inline]
    #[stable(feature = "r9_ext", since = "1.95.0")]
    #[rustc_const_stable(feature = "r9_ext", since = "1.95.0")]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// A word as the kernel's flags, whatever bits it holds: the kernel
    /// refuses what it does not know or take alone (`rfork: unsupported
    /// flags`, `rfork: bad flags for non-RFPROC`).
    const fn from_bits(bits: u32) -> Self {
        Self(bits)
    }
}

#[stable(feature = "r9_ext", since = "1.95.0")]
impl core::ops::BitOr for Rfork {
    type Output = Self;

    #[inline]
    fn bitor(self, rhs: Self) -> Self::Output {
        self.union(rhs)
    }
}

#[stable(feature = "r9_ext", since = "1.95.0")]
impl core::ops::BitOrAssign for Rfork {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        *self = self.union(rhs);
    }
}

/// `bind(2)`: `name` — a file, a directory or a device — bound over `old`
/// under `flags`.
///
/// `MREPL` takes the place of what was there; `MBEFORE` and `MAFTER` put
/// the binding in a union with it, and a lookup in the union tries the
/// members in their order; `MCREATE` lets a create in the union reach
/// what is bound.  The source is walked once, as it stands: `#S` names
/// the kernel's storage device itself.
///
/// A process shares its name space with the process that forked it unless
/// one of the two took `RFNAMEG`, so what a program binds, it unbinds —
/// [`unmount`] with the same name.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub fn bind(name: &Path, old: &Path, flags: MountFlags) -> io::Result<()> {
    named(name, &|name| {
        named(old, &|old| cvt(raw::bind(name, old, flags.bits() as usize)).map(drop))
    })
}

/// `unmount(2)`: what `name` bound or mounted at `old` goes; a `name` of
/// `None` takes everything at `old`.
///
/// The kernel matches a binding by the channel the name resolves to, so a
/// bound device or file leaves by its name.  What is mounted is the
/// kernel's own channel to a file server — kept by the conversation the
/// descriptor names, not by a name — and leaves by `None`.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub fn unmount(name: Option<&Path>, old: &Path) -> io::Result<()> {
    named(old, &|old| match name {
        Some(name) => named(name, &|name| cvt(raw::unmount(Some(name), old)).map(drop)),
        None => cvt(raw::unmount(None, old)).map(drop),
    })
}

/// `mount(2)`: the 9P conversation at `fd` mounted at `old` under
/// `flags`, the file server's `aname` attached.
///
/// The descriptor stays open, and the kernel keeps the conversation by
/// it.  `afd` names an authentication descriptor: the kernel refuses one
/// this era (Phase 6), in its words.  The call is the file server's to
/// answer — a version negotiated if the conversation has none, then an
/// attach — so it blocks until the server replies, and it fails in the
/// server's words.  What is mounted leaves by [`unmount`] with no name.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub fn mount(
    fd: BorrowedFd<'_>,
    afd: Option<BorrowedFd<'_>>,
    old: &Path,
    flags: MountFlags,
    aname: &str,
) -> io::Result<()> {
    let aname = terminated(aname.as_bytes())?;
    named(old, &|old| {
        cvt(raw::mount(
            fd.as_raw_fd() as usize,
            afd.map_or(-1, |afd| afd.as_raw_fd()),
            old,
            flags.bits() as usize,
            &aname,
        ))
        .map(drop)
    })
}

/// `rfork(2)` on the calling process alone, under the flags of [`Rfork`]:
/// a copy of what the caller has, or a new, empty one.
///
/// No process is forked, so the call returns once.  A thread is a process
/// of the family, sharing the family's descriptor table and name space:
/// `rfork_self(Rfork::RFFDG)` there makes the thread's table its own, and
/// what it opens from there is not its parent's.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub fn rfork_self(flags: Rfork) -> io::Result<()> {
    cvt(raw::rfork_here(flags.bits() as usize)).map(drop)
}

/// Posts `fd` as the service `/srv/<name>`: the donor's `postfd`
/// (lib9p/srv.c).
///
/// The file is made at 0600, close-on-exec and remove-on-close, and its
/// text is the descriptor's decimal number — the kernel's service device
/// takes digits alone.  The file returned is the posting's: a client that
/// opens `/srv/<name>` gets that descriptor's file, until the posting is
/// dropped and the entry goes with it — a dup of the file keeps the entry,
/// the last of them to go takes it.
///
/// A name already posted is refused in the kernel's words (`devsrv: name
/// exists`); a name that is not one component under `/srv` is refused
/// here.  `/srv` is the kernel's `#s` where the name space binds it, as
/// the boot namespace does.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub fn post_service(name: &str, fd: BorrowedFd<'_>) -> io::Result<File> {
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return Err(io::const_error!(
            io::ErrorKind::InvalidInput,
            "a service's name is one component under /srv"
        ));
    }
    let mut posting = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .close_on_exec(true)
        .remove_on_close(true)
        .open(Path::new("/srv").join(name))?;
    write!(posting, "{}", fd.as_raw_fd())?;
    Ok(posting)
}

/// A name that is not a path as the kernel takes it: its bytes and a NUL,
/// with none inside — refused as a path's NUL is, in the same words.
fn terminated(name: &[u8]) -> io::Result<Vec<u8>> {
    if name.contains(&0) {
        return Err(io::const_error!(
            io::ErrorKind::InvalidInput,
            "file name contained an unexpected NUL byte"
        ));
    }
    let mut name = name.to_vec();
    name.push(0);
    Ok(name)
}
