//! The process boundary — the half of the donor that is the operating
//! system's: `open`, `creat`, `read`, `write`, `seek`, `dup`, `pipe`,
//! `close`, `unlink`, `chdir`, `rfork`, `exec`, `wait`, `getpid`,
//! `fd2path`, `/env` and `notify` (`plan9.c`, and `unix.c` for the
//! unix build).  The core owns the language and calls nothing below this
//! trait; the r9 shell (`main.rs`) implements it with `std::fs`,
//! `std::os::r9` and `CommandExt::exec`, and the host pins implement it
//! with a recorder, so every fork a command would make is a description
//! they can read.
//!
//! Three shapes here are deliberate, and each is a hazard the donor's
//! plan-9 build carries but a Rust shell must not:
//!
//! - [`Child`] is data, not a closure: `Exec { argv, redirs }` is what a
//!   command becomes, `Run { body, redirs }` what a subshell, a pipe's
//!   left side, an async child or a backquote becomes.  The shell forks
//!   and runs the description; the core's `run` callback (see
//!   [`Sys::fork`]) interprets it in the child's copy, because the
//!   interpreter — the variables, the frames, the functions — is the
//!   core's and cannot be reached from the shell.
//! - A [`Redir`] is one applied step of the donor's redirection stack:
//!   an open whose result is dup'd at exec time, a bare dup, a close.
//!   Applying the stack is the fork child's or the in-place `exec`'s,
//!   exactly as the donor's `doredir` runs in the process that execs.
//! - [`Sys::exits`] does not return, as `exits(2)` does not.  The host
//!   mock records the status and panics with [`Exit`], which a pin's
//!   harness catches; the r9 shell calls `std::os::r9::exit`.
//!
//! `form`/`path` are bytes: an rc name, a here file and a command word
//! are byte strings, never UTF-8 by assumption.

use std::io;

use crate::ast::Ast;

/// A descriptor number, the kernel's own.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fd(pub u32);

/// The standard input.
pub const STDIN: Fd = Fd(0);
/// The standard output.
pub const STDOUT: Fd = Fd(1);
/// The standard error; the donor's `err` (`openfd(2)`).
pub const STDERR: Fd = Fd(2);

/// `RFNAMEG` (`rfork(2)`): the child gets a new name space.
pub const RFNAMEG: u32 = 0x0001;
/// `RFENVG` (`rfork(2)`): the child gets a new environment group.
pub const RFENVG: u32 = 0x0002;
/// `RFFDG` (`rfork(2)`): the child gets a copy of the descriptor table.
pub const RFFDG: u32 = 0x0004;
/// `RFNOTEG` (`rfork(2)`): the calling process leaves its note group.
/// The numbers are the kernel's (`port/src/rfork.rs`); the core carries
/// them so a [`Child`] says "own note group" without naming the shell's
/// API, and the `rfork` builtin maps its letters to the same bits.
pub const RFNOTEG: u32 = 0x0008;
/// `RFCNAMEG` (`rfork(2)`): a new, empty name space.
pub const RFCNAMEG: u32 = 0x0400;
/// `RFCENVG` (`rfork(2)`): a new, empty environment group.
pub const RFCENVG: u32 = 0x0800;
/// `RFCFDG` (`rfork(2)`): a new, empty descriptor table.
pub const RFCFDG: u32 = 0x1000;
/// `RFNOMNT` (`rfork(2)`): defined by Harvey, not implemented by r9; the
/// `rfork` builtin refuses `m` by name rather than call it.
pub const RFNOMNT: u32 = 0x4000;

/// `DMDIR` (`stat(5)`): the mode's directory bit.
pub const DMDIR: u32 = 0x8000_0000;

/// The create mode the donor uses (`Creat`, `plan9.c:587-590`): `0666`,
/// as Plan 9 has no umask.
pub const CREAT_MODE: u32 = 0o666;

/// How a file is opened (`<`, `>`, `>>`, `<>`, `/dev/null`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpenMode {
    /// `OREAD`.
    Read,
    /// `OWRITE`.
    Write,
    /// `ORDWR`.
    ReadWrite,
}

/// What rc reads of a file's stat: its mode's directory and permission
/// bits (`stat(5)`'s `Dir.mode`; `plan9.c:439-506` reads `DMDIR` only,
/// `ls`'s `FileAttr` is that tool's own).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Stat {
    /// The `mode` field.
    pub mode: u32,
}

impl Stat {
    /// Whether the file is a directory (`DMDIR`).
    pub fn is_dir(&self) -> bool {
        self.mode & DMDIR != 0
    }

    /// The permission bits (`stat(5)`'s low nine).
    pub fn perm(&self) -> u32 {
        self.mode & 0o777
    }
}

/// What a note handler answers `noted(2)` with (`NCONT`/`NDFLT`); the
/// shell maps it to `std::os::r9::note::Action`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoteAction {
    /// Resume the interrupted code.
    Continue,
    /// The note's default action.
    Default,
}

/// One applied redirection (the donor's `redir` list; `exec.c:180-215`).
///
/// The donor's `pushredir(ROPEN, from, to)` is [`Redir::Open`]: the file
/// was opened when the redirection's word expanded, and the dup onto
/// `to` — with `from`'s close after it — happens where the command
/// execs.  The opened descriptor stays in the shell's table, so a child
/// forked under it inherits it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Redir {
    /// `ROPEN`: `dup(from, to)` then `close(from)`, unless they are one.
    Open {
        /// The opened descriptor.
        from: Fd,
        /// The command's descriptor.
        to: Fd,
    },
    /// `RDUP`: `dup(from, to)`; the `>[n=m]` form.
    Dup {
        /// The source.
        from: Fd,
        /// The target.
        to: Fd,
    },
    /// `RCLOSE`: `close(from)`; the `>[n=]` form.
    Close(Fd),
}

/// A forked child's work (`Xasync`, `Xpipe`, `Xsubshell`, `Xbackq`,
/// `Xpipefd`, `execforkexec`; `havefork.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Child {
    /// An external command: apply `redirs`, search `$path`, exec.
    Exec {
        /// The command's words, the program first.
        argv: Vec<Vec<u8>>,
        /// The redirection stack as it stood at the fork, in push order.
        redirs: Vec<Redir>,
    },
    /// A body the child interprets: a subshell, a pipe's side, an async
    /// command, a backquote's or a pipe-fd's brace.
    Run {
        /// The body.
        body: Ast,
        /// The frames the child starts with, in push order.
        redirs: Vec<Redir>,
        /// `RFNOTEG` in the child (`&`'s donor flags): the child is in a
        /// note group of its own.
        noteg: bool,
    },
}

/// The process, as the donor's core sees it.
///
/// The methods are the donor's system calls and nothing more; every one
/// is `&mut self` because a recorder must record, and the r9 shell's
/// descriptor table is the kernel's.
pub trait Sys {
    /// `open(name)` in `mode` (`openfd`; `plan9.c`).
    fn open(&mut self, name: &[u8], mode: OpenMode) -> io::Result<Fd>;

    /// `create(name, mode, perm)` (`Creat`, `plan9.c:587-590`).
    fn create(&mut self, name: &[u8], mode: OpenMode, perm: u32) -> io::Result<Fd>;

    /// `close(fd)`.
    fn close(&mut self, fd: Fd) -> io::Result<()>;

    /// `read(fd, buf)`; `Ok(0)` is end of file.
    fn read(&mut self, fd: Fd, buf: &mut [u8]) -> io::Result<usize>;

    /// `write(fd, buf)`.
    fn write(&mut self, fd: Fd, buf: &[u8]) -> io::Result<usize>;

    /// `seek(fd, off, base)`; base 0 is the start, 1 here, 2 the end.
    fn seek(&mut self, fd: Fd, off: i64, base: u32) -> io::Result<u64>;

    /// `dup(old, new)` — the donor's `Dup`.
    fn dup(&mut self, old: Fd, new: i32) -> io::Result<Fd>;

    /// `pipe()`: the reading and the writing end.
    fn pipe(&mut self) -> io::Result<(Fd, Fd)>;

    /// `remove(name)` (`Unlink`).
    fn remove(&mut self, name: &[u8]) -> io::Result<()>;

    /// `chdir(name)` (`dochdir`, `simple.c:158-171` without `/dev/wdir`).
    fn chdir(&mut self, name: &[u8]) -> io::Result<()>;

    /// Fork; in the child, `run(self, child)` is called, and the parent
    /// answers the child's pid.  `run` must not return (the child exits
    /// through [`Sys::exits`]); a shell that lets it return is a shell
    /// that runs on in the parent's place.
    ///
    /// The callback is the core's, not the shell's: a [`Child::Run`]
    /// body is interpreted in the child's copy by the same code that
    /// interprets the parent's, with the variables the fork carried, and
    /// the shell has none of that.  So the shell owns the fork and the
    /// core owns what runs after it.  The mock records `child` and never
    /// calls `run`.
    fn fork(&mut self, child: Child, run: impl FnOnce(&mut Self, Child)) -> io::Result<u32>;

    /// `exec(path, argv)` in this process; returns only on failure, with
    /// the kernel's reason (`Execute`, `plan9.c:358-407`).
    fn exec(&mut self, path: &[u8], argv: &[Vec<u8>]) -> io::Error;

    /// `await(2)`: the next child that has gone, or `None` when this
    /// process has no child to wait for.
    fn wait(&mut self) -> io::Result<Option<(u32, Vec<u8>)>>;

    /// `rfork(2)` on the calling process (`rfork_self`).
    fn rfork_self(&mut self, flags: u32) -> io::Result<()>;

    /// `getpid()`.
    fn getpid(&mut self) -> u32;

    /// `fd2path(fd)` (`Isatty`, `plan9.c:624-638`; and `9P`'s own).
    fn fd2path(&mut self, fd: Fd) -> io::Result<Vec<u8>>;

    /// Whether `fd` is a terminal, for `Isatty` when `fd2path` answers
    /// `Unsupported` (r9 has no public `fd2path` seam; the shell answers
    /// with `std::io::IsTerminal`).
    fn is_terminal(&mut self, _fd: Fd) -> bool {
        false
    }

    /// The variables of `/env`: names and their raw (NUL-separated)
    /// values, `fn#` entries included (`Vinit`, `plan9.c:128-180`).
    fn env_list(&mut self) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>>;

    /// One `/env` entry's raw bytes.
    fn env_get(&mut self, name: &[u8]) -> io::Result<Option<Vec<u8>>>;

    /// Write one `/env` entry, its words NUL-terminated (`addenv`).
    fn env_set(&mut self, name: &[u8], value: &[u8]) -> io::Result<()>;

    /// Remove one `/env` entry.
    fn env_remove(&mut self, name: &[u8]) -> io::Result<()>;

    /// `stat(name)`; `plan9.c`'s `Opendir`/`access` and the globber.
    fn stat(&mut self, name: &[u8]) -> io::Result<Stat>;

    /// A directory's entry names, in the file server's order
    /// (`readdir`; `plan9.c:439-506`).
    fn read_dir(&mut self, name: &[u8]) -> io::Result<Vec<Vec<u8>>>;

    /// `notify(2)`: install the process's one note handler.
    fn on_note(&mut self, handler: fn(&[u8]) -> NoteAction) -> io::Result<()>;

    /// `exits(2)`: end the process with `status` as its message.  Does
    /// not return.
    fn exits(&mut self, status: &[u8]) -> !;

    /// The last error's text (`errstr(2)`), for a diagnostic's `%r`.
    fn errstr(&mut self) -> Vec<u8>;
}

/// The marker a host mock panics with from [`Sys::exits`]; a pin's
/// harness catches it and reads the status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Exit {
    /// The message the process was to end with.
    pub status: Vec<u8>,
}

impl Exit {
    /// The marker a mock raises.
    pub fn raised(status: &[u8]) -> Self {
        Self { status: status.to_vec() }
    }
}

impl std::fmt::Display for Exit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "exit({})", String::from_utf8_lossy(&self.status))
    }
}
