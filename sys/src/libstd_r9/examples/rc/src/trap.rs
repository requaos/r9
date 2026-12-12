//! `trap.c` and `notifyf`: the note handler and `dotrap`.
//!
//! The split is Harvey's and it is a safety rule (T-11-34): the handler
//! runs on the interrupted stack, so it records — a fixed byte buffer, a
//! sequence, per-signal counters, all atomics — and answers `Continue`
//! for every note; the interpreter calls [`dotrap`] after each statement
//! to act.  The donor's handler answers `NDFLT` for an unknown note and
//! prints there; this one cannot (11-01's contract), so `dotrap` prints
//! the donor's `rc: note: NOTE` and exits with the note as the status one
//! loop later.  That is the recorded deviation: the answer, not the
//! status.

use crate::interp::{Flow, Interp};
use crate::sys::{NoteAction, Sys};
use crate::word::Vars;

/// The donor's `NSIG` (`rc.h:29`).
pub const NSIG: usize = 32;

/// `Signame[]` (`plan9.c:11-16`): the function a trap runs.
pub const SIGNAL_NAMES: [&[u8]; 8] = [
    b"sigexit",
    b"sighup",
    b"sigint",
    b"sigquit",
    b"sigalrm",
    b"sigkill",
    b"sigfpe",
    b"sigterm",
];

/// `syssigname[]` (`plan9.c:19-27`): the note prefixes the handler
/// matches, in the same slots as [`SIGNAL_NAMES`].
pub const SIGNAL_PREFIXES: [&[u8]; 8] = [
    b"exit",
    b"hangup",
    b"interrupt",
    b"quit",
    b"alarm",
    b"kill",
    b"sys: fp: ",
    b"term",
];

/// The fixed buffer the handler records the note's bytes in.
pub const NOTE_BYTES: usize = 128;

/// The recorded note: bytes, length and a sequence.
static NOTE: [std::sync::atomic::AtomicU8; NOTE_BYTES] = {
    #[allow(clippy::declare_interior_mutable_const)]
    const ZERO: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    [ZERO; NOTE_BYTES]
};

/// The handler's record of the last note.
pub fn recorded_note() -> Vec<u8> {
    unimplemented!("11-11 traps")
}

/// `Trapinit`: install the one note handler.
pub fn install<S: Sys>(sys: &mut S) -> std::io::Result<()> {
    let _ = sys;
    unimplemented!("11-11 traps")
}

/// `notifyf` (`plan9.c:522-552`): atomics only, always `Continue`.
pub fn note_handler(_note: &[u8]) -> NoteAction {
    unimplemented!("11-11 traps")
}

/// Whether a trap or an unknown note is waiting.
pub fn pending() -> bool {
    unimplemented!("11-11 traps")
}

/// `dotrap` (`trap.c:7-37`): run each pending trap's `Signame` function;
/// unwind `sigint`/`sigquit` to the interactive loop; exit otherwise.
pub fn dotrap<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>) -> Flow {
    let _ = interp;
    unimplemented!("11-11 traps")
}

/// The per-signal counters, for the pins.
pub fn trap_count(index: usize) -> usize {
    let _ = index;
    unimplemented!("11-11 traps")
}

/// The outstanding-trap total, for the pins.
pub fn ntrap() -> usize {
    unimplemented!("11-11 traps")
}

/// Whether the handler saw a note that is not `sys: `-prefixed.
pub fn interrupted() -> bool {
    unimplemented!("11-11 traps")
}

/// Zero the handler's record (the pins share one process).
#[cfg(test)]
pub fn reset() {
    unimplemented!("11-11 traps")
}

#[cfg(test)]
mod tests;
