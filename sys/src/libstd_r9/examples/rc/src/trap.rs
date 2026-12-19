//! `trap.c` and `notifyf`: the note handler and `dotrap`.
//!
//! The split is a safety rule: the handler
//! runs on the interrupted stack, so it records — a fixed byte buffer, a
//! sequence, per-signal counters, all atomics — and answers `Continue`
//! for every note; the interpreter calls [`dotrap`] after each statement
//! to act.  The donor's handler answers `NDFLT` for an unknown note and
//! prints there; this one cannot perform I/O, so `dotrap` prints
//! the donor's `rc: note: NOTE` and exits with the note as the status one
//! loop later.  That is the recorded deviation: the answer, not the
//! status.

use std::sync::atomic::{AtomicBool, AtomicU8, AtomicUsize, Ordering};

use crate::interp::{Flow, Interp};
use crate::sys::{NoteAction, STDERR, Sys};
use crate::word::Vars;

/// The donor's `NSIG` (`rc.h:29`).
pub const NSIG: usize = 32;

/// `Signame[]` (`plan9.c:11-16`): the function a trap runs.
pub const SIGNAL_NAMES: [&[u8]; 8] =
    [b"sigexit", b"sighup", b"sigint", b"sigquit", b"sigalrm", b"sigkill", b"sigfpe", b"sigterm"];

/// `syssigname[]` (`plan9.c:19-27`): the note prefixes the handler
/// matches, in the same slots as [`SIGNAL_NAMES`].
pub const SIGNAL_PREFIXES: [&[u8]; 8] =
    [b"exit", b"hangup", b"interrupt", b"quit", b"alarm", b"kill", b"sys: fp: ", b"term"];

/// `SIGINT` and `SIGQUIT` (`rc.h:30-31`): the two that unwind to the
/// interactive loop when no function is defined.
const SIGINT: usize = 2;
const SIGQUIT: usize = 3;

/// The fixed buffer the handler records the note's bytes in.
pub const NOTE_BYTES: usize = 128;

#[allow(clippy::declare_interior_mutable_const)]
const ZERO_BYTE: AtomicU8 = AtomicU8::new(0);

/// The recorded note: bytes, length and a sequence.
static NOTE: [AtomicU8; NOTE_BYTES] = [ZERO_BYTE; NOTE_BYTES];
static NOTE_LEN: AtomicUsize = AtomicUsize::new(0);
static SEQUENCE: AtomicUsize = AtomicUsize::new(0);

#[allow(clippy::declare_interior_mutable_const)]
const ZERO_TRAP: AtomicUsize = AtomicUsize::new(0);

/// `trap[NSIG]` (`exec.h:63`): outstanding notes per signal.
static TRAPS: [AtomicUsize; NSIG] = [ZERO_TRAP; NSIG];
/// `ntrap`: the outstanding total.
static NTRAP: AtomicUsize = AtomicUsize::new(0);
/// A note the tables do not name: `dotrap` prints it and exits.
static UNKNOWN: AtomicUsize = AtomicUsize::new(0);
/// `interrupted` (`plan9.c:520`): a note that is not `sys: `-prefixed.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
/// `ntrap >= 32`: rc is probably in a trap loop.
static ABORT: AtomicBool = AtomicBool::new(false);

/// The handler's record of the last note.
pub fn recorded_note() -> Vec<u8> {
    let len = NOTE_LEN.load(Ordering::SeqCst).min(NOTE_BYTES);
    (0..len).map(|at| NOTE[at].load(Ordering::SeqCst)).collect()
}

/// `Trapinit`: install the one note handler.
pub fn install<S: Sys>(sys: &mut S) -> std::io::Result<()> {
    sys.on_note(note_handler)
}

/// `notifyf` (`plan9.c:522-552`): atomics only, always `Continue`.
pub fn note_handler(note: &[u8]) -> NoteAction {
    record(note);
    let Some(index) = known_index(note) else {
        UNKNOWN.fetch_add(1, Ordering::SeqCst);
        return NoteAction::Continue;
    };
    if !note.starts_with(b"sys: ") {
        INTERRUPTED.store(true, Ordering::SeqCst);
    }
    if note != b"interrupt" || TRAPS[index].load(Ordering::SeqCst) == 0 {
        TRAPS[index].fetch_add(1, Ordering::SeqCst);
        let total = NTRAP.fetch_add(1, Ordering::SeqCst) + 1;
        if total >= 32 {
            ABORT.store(true, Ordering::SeqCst);
        }
    }
    NoteAction::Continue
}

fn record(note: &[u8]) {
    let len = note.len().min(NOTE_BYTES);
    for (at, byte) in note.iter().take(len).enumerate() {
        NOTE[at].store(*byte, Ordering::SeqCst);
    }
    NOTE_LEN.store(len, Ordering::SeqCst);
    SEQUENCE.fetch_add(1, Ordering::SeqCst);
}

fn known_index(note: &[u8]) -> Option<usize> {
    SIGNAL_PREFIXES.iter().position(|prefix| note.starts_with(prefix))
}

/// Whether a trap or an unknown note is waiting.
pub fn pending() -> bool {
    NTRAP.load(Ordering::SeqCst) > 0
        || UNKNOWN.load(Ordering::SeqCst) > 0
        || ABORT.load(Ordering::SeqCst)
}

/// `dotrap` (`trap.c:7-37`): run each pending trap's `Signame` function;
/// unwind `sigint`/`sigquit` to the interactive loop; exit otherwise.
pub fn dotrap<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>) -> Flow {
    if ABORT.load(Ordering::SeqCst) {
        let note = recorded_note();
        let mut line = b"rc: Too many traps (trap ".to_vec();
        line.extend_from_slice(&note);
        line.extend_from_slice(b"), aborting\n");
        write(interp, &line);
        interp.set_status(b"aborting");
        interp.exit();
    }
    if UNKNOWN.load(Ordering::SeqCst) > 0 {
        UNKNOWN.fetch_sub(1, Ordering::SeqCst);
        let note = recorded_note();
        let mut line = b"rc: note: ".to_vec();
        line.extend_from_slice(&note);
        line.push(b'\n');
        write(interp, &line);
        interp.set_status(&note);
        interp.exit();
    }
    while NTRAP.load(Ordering::SeqCst) > 0 {
        let mut drained = false;
        for index in 0..NSIG {
            while TRAPS[index].load(Ordering::SeqCst) > 0 {
                TRAPS[index].fetch_sub(1, Ordering::SeqCst);
                NTRAP.fetch_sub(1, Ordering::SeqCst);
                drained = true;
                if interp.sys().getpid() != interp.mypid() {
                    interp.exit();
                }
                if let Some(body) = interp.vars().function(SIGNAL_NAMES[index]).cloned() {
                    let star = interp.vars().get_n(0);
                    interp.run_trap_body(body, star);
                } else if index == SIGINT || index == SIGQUIT {
                    // Xreturn down to the command-reading loop; the
                    // interactive loop goes on, a script ends.
                    return Flow::Stop;
                } else {
                    interp.exit();
                }
            }
        }
        if !drained {
            break;
        }
    }
    Flow::Ok
}

fn write<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        match interp.sys().write(STDERR, bytes) {
            Ok(0) => break,
            Ok(count) => bytes = &bytes[count..],
            Err(_) => break,
        }
    }
}

/// `trap[i]`, for the pins.
pub fn trap_count(index: usize) -> usize {
    TRAPS.get(index).map(|cell| cell.load(Ordering::SeqCst)).unwrap_or(0)
}

/// `ntrap`, for the pins.
pub fn ntrap() -> usize {
    NTRAP.load(Ordering::SeqCst)
}

/// `interrupted`, for the pins.
pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::SeqCst)
}

/// The handler's sequence, for the pins.
pub fn sequence() -> usize {
    SEQUENCE.load(Ordering::SeqCst)
}

/// Zero the handler's record (the pins share one process).
#[cfg(test)]
pub fn reset() {
    for cell in &NOTE {
        cell.store(0, Ordering::SeqCst);
    }
    NOTE_LEN.store(0, Ordering::SeqCst);
    SEQUENCE.store(0, Ordering::SeqCst);
    for cell in &TRAPS {
        cell.store(0, Ordering::SeqCst);
    }
    NTRAP.store(0, Ordering::SeqCst);
    UNKNOWN.store(0, Ordering::SeqCst);
    INTERRUPTED.store(false, Ordering::SeqCst);
    ABORT.store(false, Ordering::SeqCst);
}

#[cfg(test)]
mod tests;
