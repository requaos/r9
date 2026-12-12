//! The shell's startup: `exec.c`'s `main` — the flag set, the usage, the
//! `$pid`/`$cflag`/`$rcname` variables, `loadboot`'s fabricated text and
//! `Isatty` — and the interactive command loop `rcmain`'s `. -i '#d/0'`
//! enters.

use crate::interp::{Flags, Flow, Interp};
use crate::sys::{Fd, Sys};
use crate::word::Vars;

/// `Rcmain` (`plan9.c:28`).
pub const RCMAIN: &[u8] = b"/rc/lib/rcmain";

/// `usage` (`exec.c:121-126`): the exact line, then `Exit("bad flags")`.
pub const USAGE: &[u8] = b"Usage: rc [-srdiIlxepvV] [-c arg] [-m command] [file [arg ...]]\n";

/// What `main` read off the command line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// The option letters.
    pub flags: Flags,
    /// `-c`'s value: `$cflag`.
    pub cflag: Option<Vec<u8>>,
    /// `-m`'s value: the startup script instead of [`RCMAIN`].
    pub mflag: Option<Vec<u8>>,
    /// `file [arg ...]`: `$*`.
    pub operands: Vec<Vec<u8>>,
    /// `argv0` (`$rcname`), `"rc"` when absent.
    pub argv0: Vec<u8>,
}

impl Options {
    /// The startup script: `-m`'s value or [`RCMAIN`].
    pub fn rcmain(&self) -> &[u8] {
        self.mflag.as_deref().unwrap_or(RCMAIN)
    }
}

/// `ARGBEGIN`'s set and `main`'s post-conditions (`exec.c:158-214`):
/// `Err(())` is the usage and `bad flags`.
pub fn parse(
    argv0: &[u8],
    args: &[Vec<u8>],
    isatty: bool,
) -> Result<Options, ()> {
    let _ = (argv0, args, isatty);
    unimplemented!("11-11 startup")
}

/// `loadboot` (`exec.c:130-156`): `* = $*; . <rcmain> $*; exit`.
pub fn loadboot(rcmain: &[u8]) -> Vec<u8> {
    let _ = rcmain;
    unimplemented!("11-11 startup")
}

/// `$pid`, `$cflag`, `$rcname` (`exec.c:211-214`).
pub fn set_startup_vars<V: Vars>(vars: &mut V, options: &Options, pid: u32) {
    let _ = (vars, options, pid);
    unimplemented!("11-11 startup")
}

/// `Isatty` (`plan9.c:624-638`): `fd2path`'s console name test, or the
/// shell's `is_terminal` when `fd2path` has no seam.
pub fn isatty<S: Sys>(sys: &mut S, fd: Fd) -> bool {
    let _ = (sys, fd);
    unimplemented!("11-11 startup")
}

/// The interactive loop `Xrdcmds` runs (`exec.c:950-998`): prompt, read a
/// line, parse it, run it; EOF returns, an interrupt re-prompts.
pub fn interactive<S: Sys, V: Vars>(
    interp: &mut Interp<'_, S, V>,
    fd: Fd,
    file: &[u8],
) -> Flow {
    let _ = (interp, fd, file);
    unimplemented!("11-11 startup")
}

#[cfg(test)]
mod tests;
