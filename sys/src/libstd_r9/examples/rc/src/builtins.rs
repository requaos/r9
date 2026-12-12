//! `plan9.c`'s `Builtin[]` and `simple.c`'s builtins: `cd`, `whatis`,
//! `eval`, `exec`, `exit`, `shift`, `wait`, `.`, `finit`, `flag` and
//! `rfork`, installed as 11-10's [`BuiltinHook`](crate::interp::BuiltinHook).
//!
//! The donor splits the eleven across two files: `simple.c` has the ones
//! that act on the interpreter's own state (`exec`, `wait`), `plan9.c`
//! the ones that are the operating system's (`cd`'s `/dev/wdir`,
//! `finit`'s `/env`, `rfork`'s call).  Here the whole table is one
//! `dispatch`, so a command is a builtin in one place and the pins read
//! it as one table.
//!
//! The exact words are the donor's, because a script or a gate reads
//! them: `Can't cd`, `NAME: not found`, `Usage: rfork [fnesFNEm]`,
//! `rc: rfork failed`, `rc: note: ...`.  A usage line the donor prints
//! with `pfmt(err, ...)` has no `rc: ` prefix; a `Xerror1` has one and
//! its status is `error`.

use crate::interp::{Flow, Interp};
use crate::sys::Sys;
use crate::word::Vars;

/// The donor's `Builtin[]` (`plan9.c:35-48`), in its order.
pub const BUILTIN_NAMES: [&[u8]; 11] = [
    b"cd",
    b"whatis",
    b"eval",
    b"exec",
    b"exit",
    b"shift",
    b"wait",
    b".",
    b"finit",
    b"flag",
    b"rfork",
];

/// The builtin table's hook: `Some(flow)` when `words[0]` is one of the
/// eleven, `None` when the command is external.
pub fn dispatch<S: Sys, V: Vars>(
    interp: &mut Interp<'_, S, V>,
    words: &[Vec<u8>],
) -> Option<Flow> {
    let _ = (interp, words);
    unimplemented!("11-11 builtins")
}

#[cfg(test)]
mod tests;
