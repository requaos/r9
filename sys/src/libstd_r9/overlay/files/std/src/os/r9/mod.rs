//! r9's own interface to Plan 9: the name space, a service posted, the
//! fork, and `std::fs`'s Plan 9 additions.
//!
//! `std` has no portable shape for what a Plan 9 program does first — it
//! binds a device, posts a service, mounts a file server, forks a server
//! to speak to it — and this module is r9's, as `std::os::unix` is
//! unix's.  Every call is the kernel's own, made through the floors and
//! nothing else; what the kernel refuses, it refuses with the kernel's
//! words.  Every function here is safe to call but [`fork`], which is
//! `unsafe` by what it asks of the caller and by nothing else.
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
//!     descriptor is unsupported.
//!   * [`rfork_self`] is `rfork(2)` on the caller alone.  [`Rfork`] has
//!     no `RFPROC`, so no process is forked and the call returns once:
//!     the caller's descriptor table, name space, environment group,
//!     note group or rendezvous group becomes a copy, or a new empty one.
//!   * [`post_service`] is the donor's `postfd`: a file of `/srv` naming
//!     a descriptor, at 0600; the entry goes when the file returned is
//!     dropped, and a clone of the file keeps it.
//!   * [`fork`] is `fork(2)` — the donor's `rfork(RFPROC | RFFDG | RFREND)`
//!     — as a closure: the child runs it and never returns, and the parent
//!     gets the child's pid.  It is `unsafe`, and its documentation says
//!     what the caller vouches for.  [`wait`] is `await(2)`: the child's
//!     pid and its exit message as a [`WaitMsg`], or `None` when no child
//!     is left.
//!   * [`fs`]: [`OpenOptionsExt`](fs::OpenOptionsExt) — a new file's
//!     permission bits, `open(2)`'s close-on-exec and remove-on-close —
//!     [`PermissionsExt`](fs::PermissionsExt), the mode word read back,
//!     [`DirBuilderExt`](fs::DirBuilderExt), a new directory's permission
//!     bits, and [`MetadataExt`](fs::MetadataExt), the stat(5) record's
//!     fields with its owners.
//!   * [`exit`] is `exits(2)`: the message is the process's status, where
//!     `std::process::exit` spells a code into one — the donor's `exits`,
//!     which a tool whose status is its words calls.
//!   * [`process`]: [`CommandExt::exec`](process::CommandExt) replaces
//!     this process with the command's program — no descriptor sweep, no
//!     note group of its own, the kernel's reason when it fails.
//!   * [`note`]: [`on_note`](note::on_note) is the process's one note
//!     handler — `notify(2)` and `noted(2)` — consulted after the std's
//!     own wake note and asked to go on or take the note's default.
//!
//! `fork` needs an `unsafe fn` signature for its caller obligations;
//! `forbid(unsafe_code)` would reject the declaration. The actual unsafe
//! operations belong in `sys::rt`. `deny(unsafe_op_in_unsafe_fn)` and
//! xtask's `overlay_lints` enforce that boundary.
//!
//! The example `srvtest` is every call's use: it is the std gate's leg.

#![stable(feature = "r9_ext", since = "1.95.0")]
#![deny(unsafe_op_in_unsafe_fn)]

use crate::fs::{File, OpenOptions};
use crate::io::{self, Write};
use crate::os::fd::{AsRawFd, BorrowedFd};
use crate::path::Path;
use crate::sys::{cvt, named, r9err, raw, rt};
use crate::vec::Vec;

pub mod fs;
pub mod note;
pub mod process;

/// A file-backed segment attached with `segattach_fd(2)`: the mapping is
/// alive for this value's lifetime and detaches on drop.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub struct MappedSegment {
    inner: crate::sys::MappedSegment,
}

#[stable(feature = "r9_ext", since = "1.95.0")]
impl MappedSegment {
    /// Attach `class` (NUL-terminated) over `fd` for `len` bytes.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub fn attach_fd(fd: BorrowedFd<'_>, class: &[u8], len: usize) -> io::Result<Self> {
        crate::sys::MappedSegment::attach_fd(fd, class, len).map(|inner| Self { inner })
    }

    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub fn len(&self) -> usize {
        self.inner.len()
    }

    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub fn as_slice(&self) -> &[u8] {
        self.inner.as_slice()
    }

    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        self.inner.as_mut_slice()
    }
}

use fs::OpenOptionsExt;

// Both `wait` and the process backend parse the same `await(2)` record.
#[path = "../../sys/process/r9/waitmsg.rs"]
mod waitmsg;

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
    /// mount(2) only: the kernel runs the 9P2000.aead bootstrap through the
    /// caller's `/mnt/factotum/rpc`; the aname is `[dom=<d>] [node=<n>] [aname=<a>]`.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const MAEAD: Self = Self::from_bits(raw::MAEAD as u32);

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
    /// The caller refuses every channel backed by the cleartext legacy
    /// gateway (walk, open, bind and mount answer `permission denied`).
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub const RFNOLEGACY: Self = Self::from_bits(raw::RFNOLEGACY as u32);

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

/// `unmount(2)` removes one binding or mount at `old`, or the whole mount
/// point for `None`. Name a binding by its source path and a posted 9P
/// service by the path that opens its server connection (e.g. `/srv/ramfs`).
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
/// The descriptor stays open. The kernel rejects an authentication fd
/// (`afd`), negotiates a version if needed and waits for the server's
/// attach reply. Use [`unmount`] with the posted service path to remove
/// this mount, or `None` to remove the entire mount point.
///
/// `aname` travels as bytes: a file server's attach name is the server's
/// own word, and an rc or a mount argument that is not UTF-8 reaches the
/// kernel unchanged (a string literal still does).
#[stable(feature = "r9_ext", since = "1.95.0")]
pub fn mount(
    fd: BorrowedFd<'_>,
    afd: Option<BorrowedFd<'_>>,
    old: &Path,
    flags: MountFlags,
    aname: impl AsRef<[u8]>,
) -> io::Result<()> {
    let aname = terminated(aname.as_ref())?;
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

/// `notify(2)`: hand this process's notes to the standard library's
/// handler.  The futex wake note is answered `NCONT` (the interrupted
/// code goes on); every other note takes its default action, which ends
/// the process with the note's text.
///
/// The kernel accepts a handler only from the program's executable text,
/// and it refuses to deliver a note unless the frame it would write rests
/// wholly in a writable stack.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub fn notify() -> io::Result<()> {
    if raw::notify() {
        Ok(())
    } else {
        cvt(-1).map(|_| ())
    }
}

/// `fork(2)`: the donor's — `rfork(RFPROC | RFFDG | RFREND)`
/// (libc/9sys/fork.c).  The child is a copy of this process, with a copy
/// of the descriptor table, in a rendezvous group of its own; its name
/// space, its environment group and its note group stay this process's.
/// In the child `child` runs, and it never returns — it exits, or execs;
/// to the parent comes the child's pid, to collect with [`wait`].
///
/// The child's arena is its own.  A large buffer — a layout of two
/// mebibytes or more — lives in a `shared` segment, which is one page map
/// for every process that forks with it attached, so the child takes
/// leave of its parent's at the fork and attaches its own at its first
/// large allocation: a large buffer of the parent's is not the child's to
/// read, write or drop.
///
/// # Safety
///
/// The child is the whole of this process's memory as it stood at the
/// call.  With another thread running, what it holds — a lock, the
/// allocator, a buffer half written — is held in the copy by nobody, and
/// nothing there is as `child`'s code expects.  The caller vouches that
/// no other thread is running, or that `child` touches nothing of the
/// parent's before it execs; and that `child` touches no large buffer the
/// parent made.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub unsafe fn fork(child: impl FnOnce() -> !) -> io::Result<u32> {
    rt::fork_under(rt::FORK, child)
}

/// What `await(2)` writes of a child that has gone: its pid, and the
/// message it exited with.
#[derive(Clone, Debug, PartialEq, Eq)]
#[stable(feature = "r9_ext", since = "1.95.0")]
pub struct WaitMsg {
    pid: u32,
    message: Vec<u8>,
}

#[stable(feature = "r9_ext", since = "1.95.0")]
impl WaitMsg {
    /// The pid of the child.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub fn pid(&self) -> u32 {
        self.pid
    }

    /// The message the child exited with — `exits(2)`'s, as a program
    /// wrote it: empty for a child that exited 0, a decimal for a code,
    /// anything else a program's own words.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub fn message(&self) -> &[u8] {
        &self.message
    }

    /// The code the message spells, where it spells one: empty is 0 and a
    /// decimal is its number; a message of words spells none.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    pub fn code(&self) -> Option<i32> {
        waitmsg::code(&self.message)
    }
}

/// `await(2)`: the next of this process's children that has gone, with
/// its exit message; `None` when it has none to wait for.
///
/// A child is awaited once, by the process that forked it.  A thread is
/// `RFNOWAIT`, its parent's no child to await; and a `Command`'s child is
/// forked and awaited by the thread the std starts for it.  So what is
/// left for this call is a child of [`fork`].
#[stable(feature = "r9_ext", since = "1.95.0")]
pub fn wait() -> io::Result<Option<WaitMsg>> {
    // A pid's digits, the three zeros, and a message twice its length
    // were every byte of it a quote.
    let mut buf = [0u8; 16 + 8 + 2 * raw::ERRMAX + 16];
    loop {
        let n = raw::await_child(&mut buf);
        if n >= 0 {
            if let Some((pid, quoted)) = waitmsg::split(&buf[..n as usize]) {
                // The kernel's quoting taken off; a text it does not
                // explain is kept as it came.
                let message = waitmsg::unquote(quoted).unwrap_or_else(|| quoted.to_vec());
                return Ok(Some(WaitMsg { pid, message }));
            }
            // Not a record: read past it.
            continue;
        }
        let error = cvt(n).expect_err("a negative count is an error");
        if error.is_interrupted() {
            continue;
        }
        if error.raw_os_error().is_some_and(|code| r9err::message(code) == "await: no children") {
            return Ok(None);
        }
        return Err(error);
    }
}

/// `exits(2)`: the calling process ends with `message` as its status — the
/// donor's `exits`, which a Plan 9 tool speaks its failures with.
///
/// The status is the message itself: `await(2)` hands the parent the same
/// bytes (cut by the kernel at `ERRMAX − 1`), where [`std::process::exit`]
/// spells a code into one.  A message that is no code is exactly what
/// [`ExitCode`](crate::process::ExitCode) cannot say.  No buffer of the
/// std's is flushed — the caller flushes what it wrote first.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub fn exit(message: &[u8]) -> ! {
    crate::sys::os::exit_with_message(message)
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
