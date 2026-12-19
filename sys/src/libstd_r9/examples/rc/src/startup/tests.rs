//! `exec.c`'s `main`: the flags, the usage, `loadboot`, `Isatty` and the
//! interactive loop.

use super::*;
use crate::ast::Ast;
use crate::harness::{parse as parse_script, run_with, session};
use crate::interp::Flags;
use crate::sys::{Fd, STDERR};
use crate::word::{Env, Vars};

fn args(words: &[&str]) -> Vec<Vec<u8>> {
    words.iter().map(|word| word.as_bytes().to_vec()).collect()
}

#[test]
fn the_usage_line_is_the_donors() {
    assert_eq!(USAGE, b"Usage: rc [-srdiIlxepvV] [-c arg] [-m command] [file [arg ...]]\n");
    assert_eq!(RCMAIN, b"/rc/lib/rcmain");
}

#[test]
fn every_letter_parses() {
    let options = parse(b"rc", &args(&["-srdiIlxepvV"]), false).expect("the set parses");
    assert!(options.flags.s && options.flags.r && options.flags.d);
    assert!(options.flags.l && options.flags.x);
    assert!(options.flags.e && options.flags.p && options.flags.v);
    assert!(options.flags.big_i && options.flags.big_v);
    assert!(!options.flags.i, "-I clears -i");
}

#[test]
fn dash_c_and_dash_m_take_a_value() {
    let options =
        parse(b"rc", &args(&["-c", "echo hi", "-m", "/tmp/start"]), true).expect("values");
    assert_eq!(options.cflag.as_deref(), Some(&b"echo hi"[..]));
    assert_eq!(options.mflag.as_deref(), Some(&b"/tmp/start"[..]));
    assert_eq!(options.rcmain(), b"/tmp/start");
}

#[test]
fn an_attached_value_and_a_cluster_parse_as_argbegin_does() {
    let options = parse(b"rc", &args(&["-icfoo"]), false).expect("cluster");
    assert!(options.flags.i);
    assert_eq!(options.cflag.as_deref(), Some(&b"foo"[..]));
    let options = parse(b"rc", &args(&["-ci"]), false).expect("c takes the rest");
    assert_eq!(options.cflag.as_deref(), Some(&b"i"[..]));
}

#[test]
fn a_repeated_value_flag_is_the_usage() {
    assert!(parse(b"rc", &args(&["-c", "a", "-c", "b"]), false).is_err());
    assert!(parse(b"rc", &args(&["-m", "a", "-m", "b"]), false).is_err());
}

#[test]
fn a_bad_letter_is_the_usage() {
    assert!(parse(b"rc", &args(&["-z"]), false).is_err());
}

#[test]
fn a_missing_value_is_the_usage() {
    assert!(parse(b"rc", &args(&["-c"]), false).is_err());
}

#[test]
fn a_leading_dash_on_argv0_forces_login() {
    let options = parse(b"-rc", &[], false).expect("login");
    assert!(options.flags.l);
}

#[test]
fn an_absent_argv0_is_rc() {
    let options = parse(b"", &[], false).expect("default");
    assert_eq!(options.argv0, b"rc".to_vec());
}

#[test]
fn dash_capital_i_clears_interactive() {
    let options = parse(b"rc", &args(&["-iI"]), true).expect("flags");
    assert!(!options.flags.i);
}

#[test]
fn interactive_is_forced_with_no_operands_on_a_terminal() {
    let options = parse(b"rc", &[], true).expect("tty");
    assert!(options.flags.i);
    let options = parse(b"rc", &[], false).expect("not a tty");
    assert!(!options.flags.i);
    let options = parse(b"rc", &args(&["script"]), true).expect("an operand");
    assert!(!options.flags.i, "operands mean a script, never a prompt");
}

#[test]
fn dash_dash_ends_the_flags() {
    let options = parse(b"rc", &args(&["--", "-x"]), false).expect("--");
    assert!(!options.flags.x);
    assert_eq!(options.operands, args(&["-x"]));
}

#[test]
fn operands_are_the_script_and_its_arguments() {
    let options = parse(b"rc", &args(&["-x", "script", "a", "b"]), false).expect("operands");
    assert_eq!(options.operands, args(&["script", "a", "b"]));
}

#[test]
fn pid_cflag_and_rcname_are_set_as_the_donor_sets_them() {
    let options = parse(b"/bin/rcr", &args(&["-c", "echo hi"]), false).unwrap();
    let mut store = crate::env::EnvStore::new();
    set_startup_vars(&mut store, &options, 4242);
    assert_eq!(store.get(b"pid"), vec![b"4242".to_vec()]);
    assert_eq!(store.get(b"cflag"), vec![b"echo hi".to_vec()]);
    assert_eq!(store.get(b"rcname"), vec![b"/bin/rcr".to_vec()]);
    let options = parse(b"rc", &[], false).unwrap();
    let mut store = crate::env::EnvStore::new();
    set_startup_vars(&mut store, &options, 1);
    assert!(store.get(b"cflag").is_empty(), "no -c is an empty list");
}

#[test]
fn loadboot_fabricates_the_donors_text() {
    assert_eq!(loadboot(RCMAIN), b"* = $*; . /rc/lib/rcmain $*; exit\n".to_vec());
    assert_eq!(
        loadboot(b"/tmp/a b"),
        b"* = $*; . '/tmp/a b' $*; exit\n".to_vec(),
        "a -m word is a literal, so it is quoted when it needs it"
    );
    for rcmain in [RCMAIN, &b"/tmp/start"[..]] {
        crate::parse::parse_bytes(&loadboot(rcmain)).expect("loadboot parses as rc");
    }
}

#[test]
fn the_bootstrap_runs_rcmain_after_the_operands_are_star() {
    let options = parse(b"rc", &args(&["-c", "echo hi"]), false).unwrap();
    assert_eq!(options.rcmain(), RCMAIN, "-c still loads rcmain");
    let options = parse(b"rc", &args(&["-m", "/tmp/start"]), false).unwrap();
    assert_eq!(options.rcmain(), b"/tmp/start");
}

#[test]
fn isatty_is_the_console_name_test() {
    let (value, _log, _store) = session(
        Flags::default(),
        |log, _| {
            log.fd2path.insert(0, b"/dev/cons".to_vec());
        },
        |interp| isatty(interp.sys(), Fd(0)),
    );
    assert!(value);

    let (value, _log, _store) = session(
        Flags::default(),
        |log, _| {
            log.fd2path.insert(0, b"#c/cons".to_vec());
        },
        |interp| isatty(interp.sys(), Fd(0)),
    );
    assert!(value, "the boot console's name");

    let (value, _log, _store) = session(
        Flags::default(),
        |log, _| {
            log.fd2path.insert(0, b"/dev/echo".to_vec());
        },
        |interp| isatty(interp.sys(), Fd(0)),
    );
    assert!(!value);
}

#[test]
fn isatty_falls_back_to_is_terminal_when_fd2path_has_no_seam() {
    let (value, _log, _store) = session(
        Flags::default(),
        |log, _| {
            log.fd2path_unsupported = true;
            log.terminal = true;
        },
        |interp| isatty(interp.sys(), Fd(0)),
    );
    assert!(value);
    let (value, _log, _store) = session(
        Flags::default(),
        |log, _| {
            log.fd2path_unsupported = true;
            log.terminal = false;
        },
        |interp| isatty(interp.sys(), Fd(0)),
    );
    assert!(!value);
}

#[test]
fn dash_r_prints_a_step_line_per_statement() {
    let out = run_with("echo a", Flags { r: true, ..Flags::default() }, |_, _| {});
    assert_eq!(out.stderr(), b"echo a\n".to_vec());
}

#[test]
fn dash_s_prints_the_status_before_the_next_line() {
    let out = run_with("false\necho ok", Flags { s: true, ..Flags::default() }, |log, _| {
        log.waits.push_back((1, b"no match".to_vec()));
    });
    assert_eq!(out.stderr(), b"status=no match\n".to_vec());
}

#[test]
fn the_interactive_loop_prompts_and_runs_a_line() {
    let (flow, log, _store) = session(
        Flags { i: true, ..Flags::default() },
        |log, _| {
            log.reads.insert(3, b"echo hi\necho bye\n".to_vec());
        },
        |interp| interactive(interp, Fd(3), b"#d/0"),
    );
    assert_eq!(flow, Flow::Ok);
    let log = log.borrow();
    let called: Vec<Vec<Vec<u8>>> = log
        .forks
        .iter()
        .filter_map(|child| match child {
            crate::sys::Child::Exec { argv, .. } => Some(argv.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(
        called,
        vec![vec![b"echo".to_vec(), b"hi".to_vec()], vec![b"echo".to_vec(), b"bye".to_vec()],]
    );
    let stderr = log.stderr();
    assert_eq!(
        stderr,
        b"% % % ".to_vec(),
        "the first prompt is $prompt(1), later ones $prompt(2); the last one precedes EOF"
    );
}

#[test]
fn the_interactive_loop_uses_the_prompt_variable() {
    let (flow, log, store) = session(
        Flags { i: true, ..Flags::default() },
        |log, store| {
            store.set(b"prompt", vec![b"r9> ".to_vec(), b"..> ".to_vec()]);
            log.reads.insert(3, b"echo hi\n".to_vec());
        },
        |interp| interactive(interp, Fd(3), b"#d/0"),
    );
    assert_eq!(flow, Flow::Ok);
    assert_eq!(store.get(b"prompt"), vec![b"r9> ".to_vec(), b"..> ".to_vec()]);
    assert!(log.borrow().stderr().starts_with(b"r9> "));
}

#[test]
fn every_new_command_gets_the_first_prompt_again() {
    let (flow, log, _store) = session(
        Flags { i: true, ..Flags::default() },
        |log, store| {
            store.set(b"prompt", vec![b"r9> ".to_vec(), b"..> ".to_vec()]);
            log.reads.insert(3, b"echo hi\necho bye\n".to_vec());
        },
        |interp| interactive(interp, Fd(3), b"#d/0"),
    );
    assert_eq!(flow, Flow::Ok);
    assert_eq!(
        log.borrow().stderr(),
        b"r9> r9> r9> ".to_vec(),
        "Xrdcmds restarts promptstr at $prompt's first word per command (exec.c:955-963); \
         the last prompt precedes EOF"
    );
}

#[test]
fn a_continuation_line_gets_the_second_prompt() {
    let (flow, log, _store) = session(
        Flags { i: true, ..Flags::default() },
        |log, store| {
            store.set(b"prompt", vec![b"r9> ".to_vec(), b"..> ".to_vec()]);
            log.reads.insert(3, b"if(~ a a){\necho hi\n}\n".to_vec());
        },
        |interp| interactive(interp, Fd(3), b"#d/0"),
    );
    assert_eq!(flow, Flow::Ok);
    assert_eq!(
        log.borrow().stderr(),
        b"r9> ..> ..> r9> ".to_vec(),
        "the command's first line is $prompt(1), its continuation lines $prompt(2), the \
         next command's first line $prompt(1) again"
    );
}

#[test]
fn the_interactive_loop_reprompts_after_an_interrupt() {
    let (flow, log, _store) = session(
        Flags { i: true, ..Flags::default() },
        |log, _| {
            log.read_interrupts = 1;
            log.reads.insert(3, b"echo hi\n".to_vec());
        },
        |interp| interactive(interp, Fd(3), b"#d/0"),
    );
    assert_eq!(flow, Flow::Ok);
    let log = log.borrow();
    assert_eq!(log.stderr(), b"% \n% % ".to_vec(), "a newline, then the prompt again, then EOF's");
    assert_eq!(log.forks.len(), 1);
}

#[test]
fn the_interactive_loop_waits_for_an_unclosed_construct() {
    let (flow, log, _store) = session(
        Flags { i: true, ..Flags::default() },
        |log, _| {
            log.reads.insert(3, b"if(~ a a){\necho hi\n}\n".to_vec());
        },
        |interp| interactive(interp, Fd(3), b"#d/0"),
    );
    assert_eq!(flow, Flow::Ok);
    assert_eq!(log.borrow().forks.len(), 1, "all three lines made one command");
}

struct StepClock {
    step: u64,
    now: u64,
}

impl crate::prompt::Clock for StepClock {
    fn now_ms(&mut self) -> u64 {
        let value = self.now;
        self.now += self.step;
        value
    }
}

#[test]
fn fn_prompt_runs_before_primary_prompts_and_sets_cmd_ms() {
    let mut clock = StepClock { step: 5, now: 0 };
    let (flow, log, store) = session(
        Flags { i: true, ..Flags::default() },
        |log, store| {
            store.set(b"status", vec![b"keep".to_vec()]);
            store.set(b"prompt", vec![b"old> ".to_vec(), b"..> ".to_vec()]);
            let body = parse_script(
                "count=($count x); seen=($seen $r9_cmd_ms); prompt='hook> '; status=clobbered",
            );
            store.define_function(b"prompt", Some(Ast::Brace(body[0].clone())));
            log.reads.insert(3, b"echo hi\n".to_vec());
        },
        |interp| interactive_with_clock(interp, Fd(3), b"#d/0", &mut clock),
    );
    assert_eq!(flow, Flow::Ok);
    assert_eq!(log.borrow().stderr(), b"hook> hook> ".to_vec());
    assert_eq!(store.get(b"count").len(), 2, "one call per primary prompt");
    assert_eq!(store.get(b"seen"), vec![b"0".to_vec(), b"5".to_vec()]);
    assert_eq!(store.get(b"status"), vec![b"keep".to_vec()], "$status is preserved");
    assert_eq!(store.get(b"r9_cmd_ms"), vec![b"5".to_vec()]);
}

#[test]
fn fn_prompt_is_not_run_for_continuation_lines() {
    let mut clock = StepClock { step: 1, now: 0 };
    let (flow, log, store) = session(
        Flags { i: true, ..Flags::default() },
        |log, store| {
            store.set(b"prompt", vec![b"old> ".to_vec(), b"..> ".to_vec()]);
            let body = parse_script("count=($count x); prompt=('hook> ' '..> ')");
            store.define_function(b"prompt", Some(Ast::Brace(body[0].clone())));
            log.reads.insert(3, b"if(~ a a){\necho hi\n}\n".to_vec());
        },
        |interp| interactive_with_clock(interp, Fd(3), b"#d/0", &mut clock),
    );
    assert_eq!(flow, Flow::Ok);
    assert_eq!(
        log.borrow().stderr(),
        b"hook> ..> ..> hook> ".to_vec(),
        "continuation lines keep $prompt(2) and skip fn prompt; EOF prompts primary"
    );
    assert_eq!(store.get(b"count").len(), 2);
}

#[test]
fn a_prompt_goes_to_fd_two() {
    let (_flow, log, _store) = session(
        Flags { i: true, ..Flags::default() },
        |log, _| {
            log.reads.insert(3, b"echo hi\n".to_vec());
        },
        |interp| interactive(interp, Fd(3), b"#d/0"),
    );
    assert!(log.borrow().writes.iter().any(|(fd, bytes)| *fd == STDERR && bytes == b"% "));
}
