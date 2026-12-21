//! `plan9.c`'s and `simple.c`'s builtins, read against the donor's exact
//! words and statuses.

use super::*;
use crate::harness::{run, run_to_exit, run_with};
use crate::interp::Flags;
use crate::sys::{RFCENVG, RFCFDG, RFCNAMEG, RFENVG, RFFDG, RFNAMEG, RFNOTEG};
use crate::word::Env;

// ----- cd (`simple.c:190-238`) -----

#[test]
fn the_builtin_table_is_the_donors_eleven() {
    assert_eq!(
        BUILTIN_NAMES,
        [
            &b"cd"[..],
            b"whatis",
            b"eval",
            b"exec",
            b"exit",
            b"shift",
            b"wait",
            b".",
            b"finit",
            b"flag",
            b"rfork"
        ]
    );
}

#[test]
fn cd_with_no_argument_uses_home() {
    let out = run_with("cd; echo $status", Flags::default(), |_, store| {
        store.set(b"home", vec![b"/tmp".to_vec()]);
    });
    assert_eq!(out.log().chdirs, vec![b"/tmp".to_vec()]);
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), Vec::new()]]);
}

#[test]
fn cd_with_an_empty_home_says_so() {
    let out = run("cd; echo $status");
    assert_eq!(out.stderr(), b"Can't cd -- $home empty\n".to_vec());
    assert_eq!(out.status(), b"can't cd".to_vec());
}

#[test]
fn cd_searches_cdpath_and_prints_a_resolved_non_dot_component() {
    let out = run_with("cd x; echo $status", Flags::default(), |_, store| {
        store.set(b"cdpath", vec![b"/a".to_vec(), b"/b".to_vec()]);
    });
    assert_eq!(out.log().chdirs, vec![b"/a/x".to_vec(), b"/b/x".to_vec()]);
    assert_eq!(out.stderr(), b"/b/x\n".to_vec());
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), Vec::new()]]);
}

#[test]
fn cd_does_not_print_a_dot_or_empty_component() {
    let out = run_with("cd x", Flags::default(), |_, store| {
        store.set(b"cdpath", vec![b".".to_vec(), Vec::new()]);
    });
    assert_eq!(out.log().chdirs, vec![b"./x".to_vec()]);
    assert!(out.stderr().is_empty(), "stderr: {:?}", String::from_utf8_lossy(&out.stderr()));
}

#[test]
fn cd_with_a_leading_slash_skips_cdpath() {
    let out = run_with("cd /tmp", Flags::default(), |_, store| {
        store.set(b"cdpath", vec![b"/a".to_vec()]);
    });
    assert_eq!(out.log().chdirs, vec![b"/tmp".to_vec()]);
}

#[test]
fn cd_failure_is_the_donors_cant_cd() {
    let out = run("cd /nope; echo $status");
    assert_eq!(out.stderr(), b"Can't cd /nope: file does not exist\n".to_vec());
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"can't cd".to_vec()]]);
    assert_eq!(out.status(), b"can't cd".to_vec());
}

#[test]
fn cd_usage_leaves_cant_cd() {
    let out = run("cd a b");
    assert_eq!(out.stderr(), b"Usage: cd [directory]\n".to_vec());
    assert_eq!(out.status(), b"can't cd".to_vec());
}

#[test]
fn cd_writes_dev_wdir_only_when_it_opens() {
    let flags = Flags { i: true, ..Flags::default() };
    let out = run_with("cd /tmp", flags, |_, _| {});
    assert_eq!(out.log().opens[0].0, b"/dev/wdir".to_vec());
    assert!(
        !out.log().writes.iter().any(|(_, bytes)| bytes == b"/tmp"),
        "a failed open writes nothing"
    );
    assert_eq!(out.status(), Vec::<u8>::new());
}

#[test]
fn cd_writes_dev_wdir_when_the_file_opens() {
    let flags = Flags { i: true, ..Flags::default() };
    let out = run_with("cd /tmp", flags, |log, _| log.wdir_open = true);
    assert!(
        out.log().writes.iter().any(|(_, bytes)| bytes == b"/tmp"),
        "the resolved directory is written when the device opens"
    );
}

// ----- whatis (`simple.c:457-528`) -----

#[test]
fn whatis_prints_a_variable_in_both_forms() {
    let out = run_with("whatis x y", Flags::default(), |_, store| {
        store.set(b"x", vec![b"1".to_vec()]);
        store.set(b"y", vec![b"a".to_vec(), b"b".to_vec()]);
    });
    assert_eq!(out.stdout(), b"x=1\ny=(a b)\n".to_vec());
}

#[test]
fn whatis_quotes_a_variable_value() {
    let out = run_with("whatis x", Flags::default(), |_, store| {
        store.set(b"x", vec![b"a b".to_vec()]);
    });
    assert_eq!(out.stdout(), b"x='a b'\n".to_vec());
}

#[test]
fn whatis_prints_a_function_and_a_builtin() {
    let out = run("fn f {echo hi}; whatis f cd");
    assert_eq!(out.stdout(), b"fn f {echo hi}\nbuiltin cd\n".to_vec());
}

#[test]
fn whatis_finds_an_executable_on_path() {
    let out = run_with("whatis ls", Flags::default(), |log, _| {
        log.stat.insert(b"/bin/ls".to_vec(), crate::sys::Stat { mode: 0o755 });
    });
    assert_eq!(out.stdout(), b"/bin/ls\n".to_vec());
}

#[test]
fn whatis_reports_not_found_and_sets_the_status() {
    let out = run("whatis nope; echo $status");
    assert_eq!(out.stderr(), b"nope: not found\n".to_vec());
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"not found".to_vec()]]);
}

#[test]
fn whatis_usage_is_an_error_and_unwinds() {
    let out = run("whatis; echo after");
    assert_eq!(out.stderr(), b"rc: Usage: whatis name ...\n".to_vec());
    assert_eq!(out.status(), b"error".to_vec());
    assert!(out.argv().is_empty(), "the run unwinds");
}

// ----- eval (`simple.c:305-340`) -----

#[test]
fn eval_joins_its_words_and_runs_the_text() {
    let out = run("eval echo a b");
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"a".to_vec(), b"b".to_vec()]]);
}

#[test]
fn eval_runs_a_variable_holding_a_command() {
    let out = run_with("x='echo hi'; eval $x", Flags::default(), |_, _| {});
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"hi".to_vec()]]);
}

#[test]
fn eval_usage_is_an_error() {
    let out = run("eval; echo after");
    assert_eq!(out.stderr(), b"rc: Usage: eval cmd ...\n".to_vec());
    assert_eq!(out.status(), b"error".to_vec());
    assert!(out.argv().is_empty());
}

// ----- exec (`simple.c:96-140`) -----

#[test]
fn exec_runs_in_the_current_process() {
    let out = run("exec echo hi");
    assert_eq!(
        out.log().execs,
        vec![(b"/bin/echo".to_vec(), vec![b"echo".to_vec(), b"hi".to_vec()])]
    );
    assert!(out.log().forks.is_empty(), "no child: the shell was replaced");
}

#[test]
fn builtin_exec_is_the_same_builtin() {
    let out = run("fn exec { echo fn }; builtin exec echo hi");
    assert_eq!(out.log().execs.len(), 1);
    assert!(out.argv().is_empty(), "the function was bypassed");
}

#[test]
fn exec_with_no_words_is_an_error() {
    let out = run("exec");
    assert_eq!(out.stderr(), b"rc: empty argument list\n".to_vec());
    assert_eq!(out.status(), b"error".to_vec());
}

// ----- exit (`simple.c:240-250`) -----

#[test]
fn exit_with_a_status_sets_it() {
    let out = run_to_exit("exit 5", Flags::default(), |_, _| {});
    assert_eq!(out.exit, Some(b"5".to_vec()));
}

#[test]
fn exit_with_no_status_keeps_the_current_one() {
    let out = run_to_exit("false; exit", Flags::default(), |log, _| {
        log.waits.push_back((1, b"no match".to_vec()));
    });
    assert_eq!(out.exit, Some(b"no match".to_vec()));
}

#[test]
fn exit_with_too_many_words_prints_the_usage_and_exits() {
    let out = run_to_exit("exit 7 8", Flags::default(), |_, _| {});
    assert_eq!(out.stderr(), b"Usage: exit [status]\nExiting anyway\n".to_vec());
    assert_eq!(out.exit, Some(b"7".to_vec()));
}

// ----- shift (`simple.c:252-281`) -----

#[test]
fn shift_drops_one_by_default_and_the_count_when_given() {
    let out = run("*=(a b c); shift; echo $*; shift 2; echo $#*");
    assert_eq!(
        out.argv(),
        vec![
            vec![b"echo".to_vec(), b"b".to_vec(), b"c".to_vec()],
            vec![b"echo".to_vec(), b"0".to_vec()],
        ]
    );
}

#[test]
fn shift_past_the_end_empties_star() {
    let out = run("*=(a b); shift 9; echo $#*");
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"0".to_vec()]]);
}

#[test]
fn shift_with_too_many_words_is_the_donors_usage() {
    let out = run("*=(a b); shift 1 2; echo $status");
    assert_eq!(out.stderr(), b"Usage: shift [n]\n".to_vec());
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"shift usage".to_vec()]]);
}

#[test]
fn shift_sets_an_empty_status() {
    let out = run("*=(a b); false; shift; echo $status");
    assert_eq!(out.argv(), vec![vec![b"false".to_vec()], vec![b"echo".to_vec(), Vec::new()]]);
}

// ----- wait (`simple.c:531-545`) -----

#[test]
fn wait_with_a_pid_waits_for_it() {
    let out = run_with("true & wait 1; echo $status", Flags::default(), |log, _| {
        log.waits.push_back((1, b"done".to_vec()));
    });
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"done".to_vec()]]);
}

#[test]
fn wait_with_no_pid_waits_for_any() {
    // `Waitfor(-1, 0)` never sets `$status`: the status of a child no one
    // waited for is not the shell's.
    let out = run_with("true & wait; echo $status", Flags::default(), |log, _| {
        log.waits.push_back((1, b"gone".to_vec()));
    });
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec()]]);
    assert!(out.log.borrow().waits.is_empty(), "the child was drained");
}

#[test]
fn wait_with_a_bad_word_is_the_donors_usage() {
    let out = run("wait x");
    assert_eq!(out.stderr(), b"rc: Usage: wait [pid]\n".to_vec());
    assert_eq!(out.status(), b"error".to_vec());
}

// ----- . (`simple.c:345-427`) -----

#[test]
fn dot_runs_the_file_with_zero_and_star() {
    let out = run_with("0=z; *=(s); . /tmp/s a b; echo $0 $*", Flags::default(), |log, _| {
        log.files.insert(b"/tmp/s".to_vec(), b"echo $0 $*\n".to_vec());
    });
    assert_eq!(
        out.argv(),
        vec![
            vec![b"echo".to_vec(), b"/tmp/s".to_vec(), b"a".to_vec(), b"b".to_vec()],
            vec![b"echo".to_vec(), b"z".to_vec(), b"s".to_vec()],
        ]
    );
}

#[test]
fn dot_finds_the_file_on_path() {
    let out = run_with(". s", Flags::default(), |log, _| {
        log.files.insert(b"/bin/s".to_vec(), b"echo found\n".to_vec());
    });
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"found".to_vec()]]);
}

#[test]
fn dot_missing_file_is_the_donors_two_lines() {
    let out = run(". /nope");
    assert_eq!(
        out.stderr(),
        b"/nope: rc: .: can't open: file does not exist\n".to_vec(),
        "the name, then Xerror's line"
    );
    assert_eq!(out.status(), b"error".to_vec());
}

#[test]
fn dot_usage_is_an_error() {
    let out = run(".");
    assert_eq!(out.stderr(), b"rc: Usage: . [-i] file [arg ...]\n".to_vec());
    assert_eq!(out.status(), b"error".to_vec());
}

// ----- finit (`plan9.c:184-235`) -----

#[test]
fn finit_runs_every_fn_entry() {
    let out = run_with("finit; f", Flags::default(), |log, _| {
        log.env.insert(b"fn#f".to_vec(), b"fn f { echo hi }\n".to_vec());
    });
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"hi".to_vec()]]);
}

// ----- flag (`simple.c:429-455`) -----

#[test]
fn flag_tests_sets_and_clears() {
    let out =
        run("flag l; echo $status; flag l +; flag l; echo $status; flag l -; flag l; echo $status");
    assert_eq!(
        out.argv(),
        vec![
            vec![b"echo".to_vec(), b"flag not set".to_vec()],
            vec![b"echo".to_vec(), Vec::new()],
            vec![b"echo".to_vec(), b"flag not set".to_vec()],
        ]
    );
}

#[test]
fn flag_reads_the_interpreter_flags() {
    let flags = Flags { x: true, ..Flags::default() };
    let out = run_with("flag x; echo $status", flags, |_, _| {});
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), Vec::new()]]);
}

#[test]
fn flag_with_a_bad_form_is_the_usage() {
    let out = run("flag zz +");
    assert_eq!(out.stderr(), b"rc: Usage: flag [letter] [+-]\n".to_vec());
    assert_eq!(out.status(), b"error".to_vec());
}

// ----- rfork (`plan9.c:50-98`) -----

#[test]
fn rfork_with_no_argument_is_the_donors_three() {
    let out = run("rfork; echo $status");
    assert_eq!(out.log().rforks, vec![RFENVG | RFNAMEG | RFNOTEG]);
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), Vec::new()]]);
}

#[test]
fn rfork_maps_each_letter() {
    for (letter, bit) in [
        ("n", RFNAMEG),
        ("N", RFCNAMEG),
        ("e", RFENVG),
        ("E", RFCENVG),
        ("s", RFNOTEG),
        ("f", RFFDG),
        ("F", RFCFDG),
    ] {
        let out = run(&format!("rfork {letter}; echo $status"));
        assert_eq!(out.log().rforks, vec![bit], "rfork {letter}");
        assert_eq!(out.status(), Vec::<u8>::new(), "rfork {letter}");
    }
}

#[test]
fn rfork_a_bad_letter_is_the_donors_usage() {
    let out = run("rfork z");
    assert_eq!(out.stderr(), b"Usage: rfork [fnesFNEm]\n".to_vec());
    assert_eq!(out.status(), b"rfork usage".to_vec());
    assert!(out.log().rforks.is_empty(), "no syscall");
}

#[test]
fn rfork_m_is_refused_by_name_with_no_syscall() {
    let out = run("rfork m");
    assert_eq!(out.stderr(), b"rc: rfork m: RFNOMNT is not implemented this era\n".to_vec());
    assert_eq!(out.status(), b"rfork failed".to_vec());
    assert!(out.log().rforks.is_empty(), "RFNOMNT is never attempted");
}

#[test]
fn rfork_failure_is_the_donors_two_lines() {
    let out = run_with("rfork n", Flags::default(), |log, _| log.fail_rfork = true);
    assert_eq!(out.stderr(), b"rc: rfork failed\n".to_vec());
    assert_eq!(out.status(), b"rfork failed".to_vec());
}

#[test]
fn the_builtin_prefix_bypasses_a_function() {
    let out = run("fn cd { echo fn-cd }; builtin cd /tmp; echo $status");
    assert_eq!(out.log().chdirs, vec![b"/tmp".to_vec()]);
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), Vec::new()]]);
}

#[test]
fn builtins_and_diagnostics_route_through_active_redirections() {
    let out = run_with("whatis x >/tmp/out", Flags::default(), |_, store| {
        store.set(b"x", vec![b"1".to_vec()]);
    });
    assert!(out.stdout().is_empty(), "raw fd 1 was bypassed: {:?}", out.stdout());
    assert_eq!(out.log().writes, vec![(Fd(3), b"x=1\n".to_vec())]);

    let out = run("whatis nope >out >[2=1]");
    assert!(out.stderr().is_empty());
    assert_eq!(out.log().writes, vec![(Fd(3), b"nope: not found\n".to_vec())]);

    let out = run("whatis nope >[2=1] >out");
    assert!(out.stderr().is_empty());
    assert_eq!(out.stdout(), b"nope: not found\n".to_vec());

    let out = run("cd /nope >[2=]; whatis >[2=]");
    assert!(out.log().writes.is_empty(), "closed fd 2 drops writes: {:?}", out.log().writes);
}

#[test]
fn a_bare_2_before_a_redirection_is_an_argument_and_a_second_stdout_redirect() {
    // `cmd >f 2>g` in rc is the argument `2` and a second stdout redirect;
    // the stderr redirect is `>[2]g` or `>[2=1]`.
    let out = run("echo hi >f 2>g");
    assert_eq!(
        out.argv(),
        vec![vec![b"echo".to_vec(), b"hi".to_vec(), b"2".to_vec()]],
        "2 is an argument of the command, not a descriptor"
    );
    let log = out.log();
    let redirs = log
        .forks
        .iter()
        .find_map(|child| match child {
            crate::sys::Child::Exec { redirs, .. } => Some(redirs.clone()),
            crate::sys::Child::Run { .. } => None,
        })
        .expect("the command forked");
    assert_eq!(redirs.len(), 2, "two redirects: {redirs:?}");
    for redir in &redirs {
        assert!(
            matches!(redir, crate::sys::Redir::Open { to, .. } if *to == crate::sys::Fd(1)),
            "each redirect opens onto stdout: {redir:?}"
        );
    }
}

#[test]
fn nested_dot_scripts_preserve_outer_heredoc_handles_and_distinct_files() {
    let (_, log, store) = crate::harness::session(
        Flags::default(),
        |log, _| {
            log.files.insert(
                b"/tmp/outer".to_vec(),
                b". /tmp/inner\n. /tmp/plain\ncat <<EOF\nouter\nEOF\n".to_vec(),
            );
            log.files.insert(b"/tmp/inner".to_vec(), b"cat <<END\ninner\nEND\n".to_vec());
            log.files.insert(b"/tmp/plain".to_vec(), b"x=1\n".to_vec());
        },
        |interp| {
            let lines = interp.parse_with_heres(b". /tmp/outer\n").expect("parses");
            interp.run_lines(&lines);
        },
    );
    let log = log.borrow();
    assert_eq!(
        store.get(b"status").into_iter().next().unwrap_or_default(),
        Vec::<u8>::new(),
        "stderr: {:?}",
        String::from_utf8_lossy(&log.stderr())
    );
    assert_eq!(
        log.creates,
        vec![
            (b"/tmp/here03e8.0000".to_vec(), 0o666),
            (b"/tmp/here03e8.0001".to_vec(), 0o666),
        ],
        "nested parse_with_heres allocates distinct serials"
    );
    assert_eq!(log.forks.len(), 2, "both cat commands ran with their own heredoc");
}
