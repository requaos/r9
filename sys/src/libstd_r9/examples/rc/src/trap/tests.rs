//! `notifyf` and `dotrap`: the atomics-only handler and the donor's
//! trap dispatch.

use super::*;
use crate::harness::{Log, Mock, run_trap, run_trap_with, with_trap};
use crate::interp::Flags;
use crate::sys::NoteAction;
use crate::word::Env;

fn assert_exit(exit: &Option<Vec<u8>>, want: &[u8]) {
    assert_eq!(exit.as_deref(), Some(want));
}

#[test]
fn the_trap_tables_are_the_donors() {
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
        [&b"exit"[..], b"hangup", b"interrupt", b"quit", b"alarm", b"kill", b"sys: fp: ", b"term"]
    );
}

#[test]
fn the_handler_records_and_always_answers_continue() {
    with_trap(|| {
        assert_eq!(note_handler(b"interrupt"), NoteAction::Continue);
        assert_eq!(recorded_note(), b"interrupt".to_vec());
        assert!(interrupted());
        assert_eq!(trap_count(2), 1);
        assert_eq!(ntrap(), 1);
        assert!(pending());
        assert_eq!(sequence(), 1);
    });
}

#[test]
fn a_repeat_interrupt_while_one_is_pending_counts_once() {
    with_trap(|| {
        note_handler(b"interrupt");
        note_handler(b"interrupt");
        assert_eq!(trap_count(2), 1);
        assert_eq!(ntrap(), 1);
    });
}

#[test]
fn a_sys_prefixed_note_does_not_set_interrupted() {
    with_trap(|| {
        assert_eq!(note_handler(b"sys: fp: trap"), NoteAction::Continue);
        assert!(!interrupted());
        assert_eq!(trap_count(6), 1);
    });
}

#[test]
fn the_handler_aborts_after_32() {
    let notes: Vec<&[u8]> = vec![b"term"; 32];
    let out = run_trap("echo hi", Flags::default(), &notes);
    assert_exit(&out.exit, b"aborting");
    assert!(
        String::from_utf8_lossy(&out.stderr()).contains("rc: Too many traps (trap term), aborting"),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr())
    );
}

#[test]
fn an_unknown_note_is_recorded_but_not_printed_by_the_handler() {
    with_trap(|| {
        assert_eq!(note_handler(b"weird note"), NoteAction::Continue);
        assert_eq!(recorded_note(), b"weird note".to_vec());
        assert_eq!(ntrap(), 0);
        assert!(pending(), "dotrap still has work");
    });
}

#[test]
fn dotrap_runs_the_signame_function_with_star_saved() {
    let out = run_trap_with(
        "fn sigint { echo trapped $* }; echo one",
        Flags::default(),
        &[b"interrupt"],
        |_, store| store.set_n(0, vec![b"a".to_vec(), b"b".to_vec()]),
    );
    assert_eq!(
        out.argv(),
        vec![
            vec![b"echo".to_vec(), b"trapped".to_vec(), b"a".to_vec(), b"b".to_vec()],
            vec![b"echo".to_vec(), b"one".to_vec()],
        ],
        "the trap body runs after the assignment; $* is its copy"
    );
    assert_eq!(out.store.get(b"*"), vec![b"a".to_vec(), b"b".to_vec()]);
}

#[test]
fn dotrap_unwinds_sigint_with_no_function_to_the_interactive_loop() {
    let out =
        run_trap("echo one\necho two", Flags { i: true, ..Flags::default() }, &[b"interrupt"]);
    assert_eq!(
        out.argv(),
        vec![vec![b"echo".to_vec(), b"one".to_vec()], vec![b"echo".to_vec(), b"two".to_vec()]],
        "interactive: the interrupt unwinds the line and the loop goes on"
    );
}

#[test]
fn dotrap_ends_a_non_interactive_run_on_sigint_with_no_function() {
    let out = run_trap("echo one\necho two", Flags::default(), &[b"interrupt"]);
    assert_eq!(
        out.argv(),
        vec![vec![b"echo".to_vec(), b"one".to_vec()]],
        "the first statement ran, then the interrupt ended the run"
    );
}

#[test]
fn dotrap_exits_for_a_known_note_with_no_function() {
    let out = run_trap("echo one\necho two", Flags::default(), &[b"term"]);
    assert_eq!(
        out.argv(),
        vec![vec![b"echo".to_vec(), b"one".to_vec()]],
        "the note is acted on after the first statement"
    );
    assert_exit(&out.exit, b"");
}

#[test]
fn dotrap_prints_an_unknown_note_and_exits_with_it_as_the_status() {
    let out = run_trap("echo one\necho two", Flags::default(), &[b"weird note"]);
    assert_eq!(out.stderr(), b"rc: note: weird note\n".to_vec());
    assert_exit(&out.exit, b"weird note");
}

#[test]
fn install_sets_the_process_note_handler() {
    let log = std::rc::Rc::new(std::cell::RefCell::new(Log::default()));
    let mut sys = Mock { log: log.clone() };
    install(&mut sys).expect("install");
    assert!(
        log.borrow()
            .provided_note
            .is_some_and(|provided| std::ptr::fn_addr_eq(provided, note_handler as fn(&[u8]) -> NoteAction))
    );
}
