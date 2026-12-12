//! A process's note handler: `notify(2)` and `noted(2)` as one seam (plan
//! 11-01).
//!
//! Plan 9's notes are the system's signals: the kernel posts a text to a
//! process, and the process's one handler answers it — the code the note
//! found goes on (`NCONT`), or the note takes its default action, which
//! ends the process with the note as its exit message (`NDFLT`).
//! [`on_note`] installs the handler, once for the process: the first
//! handler installed is the one the process has, and there is no
//! uninstall — the std's own wake note must always find a handler.
//!
//! The handler runs on the interrupted thread's stack, with the note
//! already popped, and the seam answers the kernel when it returns.  It
//! must not take a `std` lock, allocate, call `noted` or write: what it
//! does is a few atomic stores, and the program's own loop reads them.  The
//! seam itself never prints; a tool that needs a line (rc's unknown-note
//! diagnostic) records the note in atomics and prints it in its loop.
//!
//! The std's own wake note (`r9std: wake`) is answered `NCONT` before the
//! handler is consulted: a timed park is never the handler's business.
//!
//! The handler is read from an `OnceLock` — a lock-free atomic load — and
//! the floor (`raw`) holds only the thunk below, a function of one fixed
//! type.  That is how a note handler stays free of locks and of any
//! allocation while remaining a safe call from the interrupted thread.
//!
//! Under `std::os::r9`, one of the overlay's signature directories, for
//! its parent's sake (`fork`'s `unsafe fn`): this file declares none, and
//! says both attributes — the directory's, and the `forbid` every other
//! file of the overlay says.

#![stable(feature = "r9_ext", since = "1.95.0")]
#![forbid(unsafe_code)]
#![deny(unsafe_op_in_unsafe_fn)]

use crate::sync::OnceLock;
use crate::sys::{cvt, raw};

/// What a note handler answers `noted(2)` with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[stable(feature = "r9_ext", since = "1.95.0")]
pub enum Action {
    /// `NCONT`: resume the interrupted code where the note found it.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    Continue,
    /// `NDFLT`: the note's default action — the process ends with it.
    #[stable(feature = "r9_ext", since = "1.95.0")]
    Default,
}

/// The process's handler: written by `on_note` before the floor is told,
/// read by the thunk.  An `OnceLock`'s read is one atomic load — no lock
/// is taken on the interrupted thread.
static HANDLER: OnceLock<fn(note: &[u8]) -> Action> = OnceLock::new();

/// The floor's handler: the action code `noted(2)` takes.  The floor
/// stores this function's address; the installed handler is its one
/// question.
fn thunk(note: &[u8]) -> usize {
    match HANDLER.get() {
        Some(handler) => match handler(note) {
            Action::Continue => raw::NCONT,
            Action::Default => raw::NDFLT,
        },
        None => raw::NDFLT,
    }
}

/// Installs the process's one note handler: the function the kernel's
/// notes are handed to.
///
/// The std's wake note is answered `NCONT` before `handler` is consulted.
/// Install-only: the first handler installed is the process's, a later
/// call is a no-op, and there is no uninstall (a wake note still on its
/// way must find one).  The call takes the kernel's `notify(2)`, so a
/// process that never parks still has its handler installed, and it
/// fails only when the kernel refuses the handler.
///
/// [`Action::Continue`] resumes the interrupted code where the note found
/// it; [`Action::Default`] ends the process with the note as its message.
/// What the handler may do is the module's rule: atomics, and nothing that
/// could take a lock, allocate, or write.
#[stable(feature = "r9_ext", since = "1.95.0")]
pub fn on_note(handler: fn(note: &[u8]) -> Action) -> crate::io::Result<()> {
    // The handler first, the floor's thunk after: a note that arrives
    // between the two finds the new handler through the thunk.
    let _ = HANDLER.set(handler);
    raw::set_note_handler(thunk);
    if raw::notify() {
        return Ok(());
    }
    // The kernel's reason, interned where the failed call left it.
    Err(cvt(-1).unwrap_err())
}
