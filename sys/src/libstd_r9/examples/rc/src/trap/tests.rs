//! `notifyf` and `dotrap`: the atomics-only handler and the donor's
//! trap dispatch.

use std::sync::{Mutex, MutexGuard};

use super::*;
use crate::harness::{run, run_with};
use crate::interp::Flags;
use crate::sys::{NoteAction, Sys};
use crate::word::Env;

/// The handler's statics are shared by the test process; the pins that
/// touch them take this one lock.
static LOCK: Mutex<()> = Mutex::new(());

fn guard() -> MutexGuard<'static, ()> {
    let guard = LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    reset();
    guard
}

#[test]
fn the_trap_tables_are_the_donors() {
    let _guard = guard();
    assert_eq!(
        SIGNAL_NAMES,
        [
            &b"sigexit"[..],
            b"sighup",
            b"sigint",
            b"sigquit",
            b"sigalrm",
            b"sigkill",
            b"sigfpe",
            b"sigterm"
        ]
    );
    assert_eq!(
        SIGNAL_PREFIXES,
        [
            &b"exit"[..],
            b"hangup",
            b"interrupt",
            b"quit",
            b"alarm",
            b"kill",
            b"sys: fp: ",
            b"term"
        ]
    );
}

#[test]
fn the_handler_records_and_always_answers_continue() {
    let _guard = guard();
    assert_eq!(note_handler(b"interrupt"), NoteAction::Continue);
    assert_eq!(recorded_note(), b"interrupt".to_vec());
    assert!(interrupted());
    assert_eq!(trap_count(2), 1);
    assert_eq!(ntrap(), 1);
    assert!(pending());
}

#[test]
fn a_repeat_interrupt_while_one_is_pending_counts_once() {
    let _guard = guard();
    note_handler(b"interrupt");
    note_handler(b"interrupt");
    assert_eq!(trap_count(2), 1);
    assert_eq!(ntrap(), 1);
}

#[test]
fn a_sys_prefixed_note_does_not_set_interrupted() {
    let _guard = guard();
    assert_eq!(note_handler(b"sys: fp: trap"), NoteAction::Continue);
    assert!(!interrupted());
    assert_eq!(trap_count(6), 1);
}

#[test]
fn the_handler_aborts_after_32() {
    let _guard = guard();
    for _ in 0..32 {
        note_handler(b"interrupt");
    }
    assert_eq!(ntrap(), 32);
    let out = run("echo hi");
    assert_eq_exit(&out.exit, b"aborting");
    assert!(
        String::from_utf8_lossy(&out.stderr()).contains("rc: Too many traps (trap interrupt), aborting"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr())
    );
}

fn assert_eq_exit(exit: &Option<Vec<u8>>, want: &[u8]) {
    assert_eq!(exit.as_deref(), Some(want));
}

#[test]
fn an_unknown_note_is_recorded_but_not_printed_by_the_handler() {
    let _guard = guard();
    assert_eq!(note_handler(b"weird note"), NoteAction::Continue);
    assert_eq!(recorded_note(), b"weird note".to_vec());
    assert_eq!(ntrap(), 0);
    assert!(pending(), "dotrap still has work");
}

#[test]
fn dotrap_runs_the_signame_function_with_star_saved() {
    let _guard = guard();
    let out = run("fn sigint { echo trapped $* }; *=(a b); echo one");
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"trapped".to_vec(), b"a".to_vec(), b"b".to_vec()]]);
    assert_eq!(
        out.store.get(b"*"),
        vec![b"a".to_vec(), b"b".to_vec()],
        "$* is restored after the trap body"
    );
}

#[test]
fn dotrap_unwinds_sigint_with_no_function_to_the_interactive_loop() {
    let _guard = guard();
    // The note is pending before the first statement.
    note_handler(b"interrupt");
    let out = run_with("echo one\necho two", Flags { i: true, ..Flags::default() }, |_, _| {});
    assert_eq!(
        out.argv(),
        vec![vec![b"echo".to_vec(), b"one".to_vec()], vec![b"echo".to_vec(), b"two".to_vec()]],
        "interactive: the interrupt unwinds the line and the loop goes on"
    );
}

#[test]
fn dotrap_ends_a_non_interactive_run_on_sigint_with_no_function() {
    let _guard = guard();
    note_handler(b"interrupt");
    let out = run("echo one\necho two");
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"one".to_vec()]]);
}

#[test]
fn dotrap_exits_for_a_known_note_with_no_function() {
    let _guard = guard();
    note_handler(b"term");
    let out = run("echo hi");
    assert_eq!(out.exit.as_deref(), Some(&b""[..]));
    assert!(out.argv().is_empty(), "the shell exited before the command");
}

#[test]
fn dotrap_prints_an_unknown_note_and_exits_with_it_as_the_status() {
    let _guard = guard();
    note_handler(b"weird note");
    let out = run("echo hi");
    assert_eq!(out.stderr(), b"rc: note: weird note\n".to_vec());
    assert_eq!(out.exit.as_deref(), Some(&b"weird note"[..]));
}

#[test]
fn install_sets_the_process_note_handler() {
    let _guard = guard();
    let log = std::rc::Rc::new(std::cell::RefCell::new(crate::harness::Log::default()));
    let mut sys = crate::harness::Mock { log: log.clone() };
    install(&mut sys).expect("install");
    assert_eq!(log.borrow().provided_note, Some(note_handler as fn(&[u8]) -> NoteAction));
}
