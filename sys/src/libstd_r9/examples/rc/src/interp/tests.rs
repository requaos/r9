//! The interpreter's host pins: `exec.c`, `simple.c` and `havefork.c`
//! read with a process that records every call and forks nothing.

use std::cell::RefCell;
use std::collections::{BTreeMap, VecDeque};
use std::io;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;

use super::*;
use crate::ast::{Ast, WordExpr, deglob};
use crate::here::{Here, HereFiles};
use crate::lex::Bytes;
use crate::parse::Parser;
use crate::sys::{Child, Exit, Fd, NoteAction, OpenMode, Redir, Stat, Sys};
use crate::word::Env;

/// The pins' variable store (`var.c`).
#[derive(Clone, Default)]
struct Store {
    vars: BTreeMap<Vec<u8>, Vec<Vec<u8>>>,
    fns: BTreeMap<Vec<u8>, Ast>,
}

impl Store {
    fn with(pairs: &[(&[u8], &[&[u8]])]) -> Self {
        let mut store = Self::default();
        for (name, words) in pairs {
            store.vars.insert(name.to_vec(), words.iter().map(|word| word.to_vec()).collect());
        }
        store
    }
}

impl Env for Store {
    fn get(&self, name: &[u8]) -> Vec<Vec<u8>> {
        self.vars.get(name).cloned().unwrap_or_default()
    }

    fn get_n(&self, n: usize) -> Vec<Vec<u8>> {
        if n == 0 {
            return self.get(b"*");
        }
        self.get(b"*").get(n - 1).cloned().into_iter().collect()
    }

    fn count(&self) -> usize {
        self.get(b"*").len()
    }
}

impl Vars for Store {
    fn set(&mut self, name: &[u8], words: Vec<Vec<u8>>) {
        self.vars.insert(name.to_vec(), words);
    }

    fn set_n(&mut self, n: usize, words: Vec<Vec<u8>>) {
        let mut star = self.get(b"*");
        if n == 0 {
            star = words;
        } else {
            while star.len() < n {
                star.push(Vec::new());
            }
            star[n - 1] = words.into_iter().next().unwrap_or_default();
        }
        self.vars.insert(b"*".to_vec(), star);
    }

    fn unset(&mut self, name: &[u8]) {
        self.vars.remove(name);
    }

    fn function(&self, name: &[u8]) -> Option<&Ast> {
        self.fns.get(name)
    }

    fn define_function(&mut self, name: &[u8], body: Option<Ast>) {
        match body {
            Some(body) => {
                self.fns.insert(name.to_vec(), body);
            }
            None => {
                self.fns.remove(name);
            }
        }
    }
}

/// What the mock process saw.
#[derive(Default)]
struct Log {
    forks: Vec<Child>,
    execs: Vec<(Vec<u8>, Vec<Vec<u8>>)>,
    opens: Vec<(Vec<u8>, OpenMode)>,
    creates: Vec<(Vec<u8>, u32)>,
    dups: Vec<(Fd, i32)>,
    closes: Vec<Fd>,
    pipes: Vec<(Fd, Fd)>,
    writes: Vec<(Fd, Vec<u8>)>,
    reads: BTreeMap<u32, Vec<u8>>,
    removes: Vec<Vec<u8>>,
    /// For each remove, how many forks the log had seen: a here file's
    /// unlink is after its command's fork (the frame's pop).
    forks_at_remove: Vec<usize>,
    seeks: Vec<(Fd, i64, u32)>,
    waits: VecDeque<(u32, Vec<u8>)>,
    stat: BTreeMap<Vec<u8>, Stat>,
    dirs: BTreeMap<Vec<u8>, Vec<Vec<u8>>>,
    rforks: Vec<u32>,
    exits: Vec<Vec<u8>>,
    env: BTreeMap<Vec<u8>, Vec<u8>>,
    next_fd: u32,
    next_pid: u32,
    errstr: Vec<u8>,
    exec_reasons: VecDeque<String>,
    fail_dup: Option<(Fd, i32)>,
    wait_interrupted: usize,
}

impl Log {
    fn new() -> Self {
        Self { next_fd: 3, next_pid: 1, ..Self::default() }
    }

    fn stderr(&self) -> Vec<u8> {
        let mut out = Vec::new();
        for (fd, bytes) in &self.writes {
            if *fd == STDERR {
                out.extend_from_slice(bytes);
            }
        }
        out
    }
}

struct Mock {
    log: Rc<RefCell<Log>>,
}

impl Sys for Mock {
    fn open(&mut self, name: &[u8], mode: OpenMode) -> io::Result<Fd> {
        let mut log = self.log.borrow_mut();
        log.opens.push((name.to_vec(), mode));
        if name == b"/nope" {
            log.errstr = b"file does not exist".to_vec();
            return Err(io::Error::other("file does not exist"));
        }
        log.next_fd += 1;
        Ok(Fd(log.next_fd - 1))
    }

    fn create(&mut self, name: &[u8], mode: OpenMode, perm: u32) -> io::Result<Fd> {
        let mut log = self.log.borrow_mut();
        let _ = mode;
        log.creates.push((name.to_vec(), perm));
        log.next_fd += 1;
        Ok(Fd(log.next_fd - 1))
    }

    fn close(&mut self, fd: Fd) -> io::Result<()> {
        self.log.borrow_mut().closes.push(fd);
        Ok(())
    }

    fn read(&mut self, fd: Fd, buf: &mut [u8]) -> io::Result<usize> {
        let mut log = self.log.borrow_mut();
        let mut bytes = log.reads.remove(&fd.0).unwrap_or_default();
        let n = bytes.len().min(buf.len());
        buf[..n].copy_from_slice(&bytes[..n]);
        bytes.drain(..n);
        log.reads.insert(fd.0, bytes);
        Ok(n)
    }

    fn write(&mut self, fd: Fd, buf: &[u8]) -> io::Result<usize> {
        self.log.borrow_mut().writes.push((fd, buf.to_vec()));
        Ok(buf.len())
    }

    fn seek(&mut self, fd: Fd, off: i64, base: u32) -> io::Result<u64> {
        self.log.borrow_mut().seeks.push((fd, off, base));
        Ok(0)
    }

    fn dup(&mut self, old: Fd, new: i32) -> io::Result<Fd> {
        let mut log = self.log.borrow_mut();
        log.dups.push((old, new));
        if log.fail_dup == Some((old, new)) {
            log.errstr = b"bad file descriptor".to_vec();
            return Err(io::Error::other("bad file descriptor"));
        }
        Ok(Fd(new as u32))
    }

    fn pipe(&mut self) -> io::Result<(Fd, Fd)> {
        let mut log = self.log.borrow_mut();
        let read = Fd(log.next_fd);
        let write = Fd(log.next_fd + 1);
        log.next_fd += 2;
        log.pipes.push((read, write));
        Ok((read, write))
    }

    fn remove(&mut self, name: &[u8]) -> io::Result<()> {
        let mut log = self.log.borrow_mut();
        let forks = log.forks.len();
        log.forks_at_remove.push(forks);
        log.removes.push(name.to_vec());
        Ok(())
    }

    fn chdir(&mut self, name: &[u8]) -> io::Result<()> {
        if name == b"/nope" {
            return Err(io::Error::other("file does not exist"));
        }
        Ok(())
    }

    fn fork(&mut self, child: Child, _run: impl FnOnce(&mut Self, Child)) -> io::Result<u32> {
        let mut log = self.log.borrow_mut();
        log.forks.push(child);
        let pid = log.next_pid;
        log.next_pid += 1;
        Ok(pid)
    }

    fn exec(&mut self, path: &[u8], argv: &[Vec<u8>]) -> io::Error {
        let mut log = self.log.borrow_mut();
        log.execs.push((path.to_vec(), argv.to_vec()));
        let reason = log.exec_reasons.pop_front().unwrap_or_else(|| "file does not exist".into());
        log.errstr = reason.clone().into_bytes();
        io::Error::other(reason)
    }

    fn wait(&mut self) -> io::Result<Option<(u32, Vec<u8>)>> {
        let mut log = self.log.borrow_mut();
        if log.wait_interrupted > 0 {
            log.wait_interrupted -= 1;
            return Err(io::Error::other("interrupted"));
        }
        Ok(log.waits.pop_front())
    }

    fn rfork_self(&mut self, flags: u32) -> io::Result<()> {
        self.log.borrow_mut().rforks.push(flags);
        Ok(())
    }

    fn getpid(&mut self) -> u32 {
        1000
    }

    fn fd2path(&mut self, fd: Fd) -> io::Result<Vec<u8>> {
        Ok(format!("/fd/{}", fd.0).into_bytes())
    }

    fn env_list(&mut self) -> io::Result<Vec<(Vec<u8>, Vec<u8>)>> {
        Ok(self.log.borrow().env.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
    }

    fn env_get(&mut self, name: &[u8]) -> io::Result<Option<Vec<u8>>> {
        Ok(self.log.borrow().env.get(name).cloned())
    }

    fn env_set(&mut self, name: &[u8], value: &[u8]) -> io::Result<()> {
        self.log.borrow_mut().env.insert(name.to_vec(), value.to_vec());
        Ok(())
    }

    fn env_remove(&mut self, name: &[u8]) -> io::Result<()> {
        self.log.borrow_mut().env.remove(name);
        Ok(())
    }

    fn stat(&mut self, name: &[u8]) -> io::Result<Stat> {
        self.log.borrow().stat.get(name).copied().ok_or_else(|| io::Error::other("no file"))
    }

    fn read_dir(&mut self, name: &[u8]) -> io::Result<Vec<Vec<u8>>> {
        Ok(self.log.borrow().dirs.get(name).cloned().unwrap_or_default())
    }

    fn on_note(&mut self, _handler: fn(&[u8]) -> NoteAction) -> io::Result<()> {
        Ok(())
    }

    fn exits(&mut self, status: &[u8]) -> ! {
        self.log.borrow_mut().exits.push(status.to_vec());
        std::panic::panic_any(Exit::raised(status))
    }

    fn errstr(&mut self) -> Vec<u8> {
        self.log.borrow().errstr.clone()
    }
}

/// What a run left.
struct Outcome {
    log: Rc<RefCell<Log>>,
    store: Store,
    exit: Option<Vec<u8>>,
}

impl Outcome {
    fn log(&self) -> std::cell::Ref<'_, Log> {
        self.log.borrow()
    }

    fn status(&self) -> Vec<u8> {
        self.store.get(b"status").into_iter().next().unwrap_or_default()
    }

    fn stderr(&self) -> Vec<u8> {
        self.log.borrow().stderr()
    }

    fn argv(&self) -> Vec<Vec<Vec<u8>>> {
        self.log
            .borrow()
            .forks
            .iter()
            .filter_map(|child| match child {
                Child::Exec { argv, .. } => Some(argv.clone()),
                Child::Run { .. } => None,
            })
            .collect()
    }
}

/// The lines a script parses to; the parser wants a final newline.
fn parse(script: &str) -> Vec<Vec<Ast>> {
    let mut bytes = script.as_bytes().to_vec();
    if bytes.last() != Some(&b'\n') {
        bytes.push(b'\n');
    }
    crate::parse::parse_bytes(&bytes).expect("the script parses")
}

fn store_default() -> Store {
    Store::with(&[(b"path", &[b"/bin"]), (b"ifs", &[b" \t\n"])])
}

fn run_with(script: &str, flags: Flags, setup: impl FnOnce(&mut Log, &mut Store)) -> Outcome {
    let log = Rc::new(RefCell::new(Log::new()));
    let mut store = store_default();
    {
        let mut borrowed = log.borrow_mut();
        setup(&mut borrowed, &mut store);
    }
    let lines = parse(script);
    let mut sys = Mock { log: log.clone() };
    let mut state = State::new(store);
    state.flags = flags;
    state.mypid = 1000;
    let hooks = Hooks::default();
    let caught = catch_unwind(AssertUnwindSafe(|| {
        let mut interp = Interp::new(&mut sys, &mut state, &hooks);
        interp.run_lines(&lines);
    }));
    let exit = caught
        .err()
        .and_then(|payload| payload.downcast::<Exit>().ok().map(|exit| exit.status.clone()));
    Outcome { log, store: state.vars, exit }
}

#[test]
fn a_scripts_here_body_is_written_through_the_process() {
    let log = Rc::new(RefCell::new(Log::new()));
    let mut sys = Mock { log: log.clone() };
    let mut state = State::new(Store::with(&[(b"x", &[b"ok"])]));
    state.mypid = 0x1234;
    let hooks = Hooks::default();
    let lines = {
        let mut interp = Interp::new(&mut sys, &mut state, &hooks);
        interp
            .parse_with_heres(b"cat <<TAG\necho r9-here-ok-$x\nTAG\necho done\n")
            .expect("the script parses")
    };
    assert_eq!(lines.len(), 2, "the here body is not a command of its own");
    let log = log.borrow();
    assert_eq!(
        log.creates,
        vec![(b"/tmp/here1234.0000".to_vec(), 0o666)],
        "readhere creates the donor's name at Creat's 0666"
    );
    assert!(
        log.writes.iter().any(|(_, bytes)| bytes == b"echo r9-here-ok-ok\n"),
        "the body is written with $x substituted: {:?}",
        log.writes
    );
    assert_eq!(state.heres, vec![b"/tmp/here1234.0000".to_vec()], "the handle names the file");
}

fn run(script: &str) -> Outcome {
    run_with(script, Flags::default(), |_, _| {})
}

/// One command, as a body a child would run.
fn body(script: &str) -> Ast {
    let mut lines = parse(script);
    let mut line = lines.remove(0);
    if line.len() == 1 { line.remove(0) } else { Ast::Brace(line) }
}

fn run_child_with(child: Child, setup: impl FnOnce(&mut Log, &mut Store)) -> Outcome {
    let log = Rc::new(RefCell::new(Log::new()));
    let mut store = store_default();
    {
        let mut borrowed = log.borrow_mut();
        setup(&mut borrowed, &mut store);
    }
    let hooks = Hooks::default();
    let mut sys = Mock { log: log.clone() };
    let mut state = State::new(store);
    state.mypid = 1000;
    let caught = catch_unwind(AssertUnwindSafe(|| {
        run_child(&mut sys, &mut state, &hooks, child);
    }));
    let exit = caught
        .err()
        .and_then(|payload| payload.downcast::<Exit>().ok().map(|exit| exit.status.clone()));
    Outcome { log, store: state.vars, exit }
}

fn exec_child(script: &str) -> Child {
    Child::Exec { argv: words_of(script), redirs: Vec::new() }
}

/// The words a simple command's expansion yields, without running it.
fn words_of(script: &str) -> Vec<Vec<u8>> {
    match body(script) {
        Ast::Simple { words, .. } => words
            .iter()
            .map(|word| match word {
                WordExpr::Literal(bytes) => deglob(bytes),
                WordExpr::Quoted(bytes) => bytes.clone(),
                other => panic!("a word that needs expansion: {other:?}"),
            })
            .collect(),
        other => panic!("expected a simple command, got {other:?}"),
    }
}

// ----- the statement engine (11-10, task 1) -----

#[test]
fn a_sequence_runs_in_order() {
    let out = run("echo a; echo b");
    assert_eq!(
        out.argv(),
        vec![vec![b"echo".to_vec(), b"a".to_vec()], vec![b"echo".to_vec(), b"b".to_vec()],]
    );
}

#[test]
fn an_empty_word_list_is_an_error() {
    let out = run("$empty");
    assert_eq!(out.status(), b"error".to_vec());
    assert_eq!(out.stderr(), b"rc: empty argument list\n".to_vec());
}

#[test]
fn a_function_runs_in_this_process_and_its_assignments_land() {
    let out = run_with(
        "fn svc_waitport { n=$d; svcportfound=$d }; svc_waitport; echo $n $svcportfound",
        Flags::default(),
        |_, store| store.set(b"d", vec![b"tcp".to_vec()]),
    );
    let argv = out.argv();
    assert_eq!(argv.len(), 1, "the function forked nothing: {argv:?}");
    assert_eq!(argv[0], vec![b"echo".to_vec(), b"tcp".to_vec(), b"tcp".to_vec()]);
    assert_eq!(out.store.get(b"n"), vec![b"tcp".to_vec()]);
}

#[test]
fn fn_with_no_body_removes_the_function() {
    let out = run("fn g { echo gg }; fn g; g");
    let argv = out.argv();
    assert_eq!(argv.len(), 1);
    assert_eq!(argv[0][0], b"g".to_vec(), "g is an external command again");
}

#[test]
fn builtin_bypasses_a_function() {
    fn hook<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, words: &[Vec<u8>]) -> Option<Flow> {
        if words[0] == b"f" {
            interp.set_status(b"the builtin");
            return Some(Flow::Ok);
        }
        None
    }
    let log = Rc::new(RefCell::new(Log::new()));
    let mut sys = Mock { log: log.clone() };
    let mut state = State::new(store_default());
    state.mypid = 1000;
    let hooks = Hooks::default().with_builtin(hook);
    let lines = parse("fn f { echo fn }; builtin f");
    {
        let mut interp = Interp::new(&mut sys, &mut state, &hooks);
        interp.run_lines(&lines);
        assert_eq!(interp.status(), b"the builtin".to_vec());
    }
    assert!(log.borrow().forks.is_empty(), "builtin bypasses the function");
}

#[test]
fn exit_next_execs_the_last_command_in_place() {
    let out = run_child_with(
        Child::Run { body: body("echo hi"), redirs: Vec::new(), noteg: false },
        |_, _| {},
    );
    let log = out.log();
    assert!(log.forks.is_empty(), "no grandchild");
    assert_eq!(log.execs.len(), 1);
    assert_eq!(log.execs[0].0, b"/bin/echo".to_vec());
    assert_eq!(out.exit, Some(Vec::new()), "Xexit keeps the previous status");
}

#[test]
fn path_search_is_the_donors_and_keeps_the_first_failure() {
    let out = run_child_with(exec_child("cmd arg"), |log, store| {
        store.set(b"path", vec![b"/a".to_vec(), b"/b".to_vec()]);
        log.exec_reasons.push_back("first reason".into());
        log.exec_reasons.push_back("second reason".into());
    });
    let log = out.log();
    let tried: Vec<Vec<u8>> = log.execs.iter().map(|(path, _)| path.clone()).collect();
    assert_eq!(tried, vec![b"/a/cmd".to_vec(), b"/b/cmd".to_vec()]);
    assert_eq!(out.stderr(), b"cmd: first reason\n".to_vec());
    assert_eq!(
        out.exit.as_deref(),
        Some(&b"can't exec: second reason"[..]),
        "the status is the kernel's last reason"
    );
}

#[test]
fn a_word_starting_with_a_slash_is_not_prefixed() {
    let out = run_child_with(exec_child("/bin/ls x"), |_, store| {
        store.set(b"path", vec![b"/a".to_vec()]);
    });
    assert_eq!(out.log().execs[0].0, b"/bin/ls".to_vec());
}

#[test]
fn the_status_truth_table_is_the_donors() {
    for (status, truth) in [
        (&b""[..], true),
        (b"0", true),
        (b"0|0", true),
        (b"|", true),
        (b"no match", false),
        (b"false", false),
    ] {
        assert_eq!(true_status(status), truth, "{:?}", String::from_utf8_lossy(status));
    }
}

#[test]
fn e_flag_exits_after_a_false_command() {
    let flags = Flags { e: true, ..Flags::default() };
    let out = run_with("false; echo after", flags, |log, _| {
        log.waits.push_back((1, b"no match".to_vec()));
    });
    assert_eq!(out.exit.as_deref(), Some(&b"no match"[..]));
    assert_eq!(out.argv().len(), 1, "the second command did not run");
}

#[test]
fn x_flag_prints_the_words_to_fd_two() {
    let flags = Flags { x: true, ..Flags::default() };
    let out = run_with("echo a b", flags, |_, _| {});
    assert_eq!(out.stderr(), b"echo a b\n".to_vec());
}

#[test]
fn dotrap_runs_after_each_statement() {
    use std::sync::atomic::{AtomicUsize, Ordering};
    static CALLS: AtomicUsize = AtomicUsize::new(0);
    fn hook<S: Sys, V: Vars>(_interp: &mut Interp<'_, S, V>) -> Flow {
        CALLS.fetch_add(1, Ordering::SeqCst);
        Flow::Ok
    }
    let log = Rc::new(RefCell::new(Log::new()));
    let mut sys = Mock { log: log.clone() };
    let mut state = State::new(store_default());
    state.mypid = 1000;
    let hooks = Hooks::default().with_dotrap(hook);
    let lines = parse("echo a; echo b");
    let mut interp = Interp::new(&mut sys, &mut state, &hooks);
    interp.run_lines(&lines);
    assert_eq!(CALLS.load(Ordering::SeqCst), 2);
}

#[test]
fn if_not_runs_after_a_false_if() {
    let out = run("if(~ a b) echo yes; if not echo no");
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"no".to_vec()]]);
}

#[test]
fn if_not_after_a_true_if_does_not_run() {
    let out = run("if(~ a a) echo yes; if not echo no");
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"yes".to_vec()]]);
}

#[test]
fn a_true_ifs_body_leaves_if_not_false_again() {
    // Xwastrue (`exec.c:507-510`): the nested false `if` must not leak
    // into the next `if not`, or rcmain's -c branch would fall through to
    // the interactive one.
    let out = run("if(~ a a){ if(~ a b) echo no }; if not echo wrong");
    assert!(out.argv().is_empty(), "neither body ran: {:?}", out.argv());
}

#[test]
fn switch_runs_the_first_matching_case_and_leaves() {
    let out = run("switch(a){case b; echo no; case a; echo one; echo two; case *; echo def}");
    assert_eq!(
        out.argv(),
        vec![vec![b"echo".to_vec(), b"one".to_vec()], vec![b"echo".to_vec(), b"two".to_vec()]]
    );
}

#[test]
fn switch_runs_the_default_when_no_case_matches() {
    let out = run("switch(c){case a; echo no; case *; echo def}");
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"def".to_vec()]]);
}

#[test]
fn a_for_loop_binds_each_word_and_restores_the_variable() {
    let out = run("i=outer; for(i in a b) echo $i; echo $i");
    assert_eq!(
        out.argv(),
        vec![
            vec![b"echo".to_vec(), b"a".to_vec()],
            vec![b"echo".to_vec(), b"b".to_vec()],
            vec![b"echo".to_vec(), b"outer".to_vec()],
        ]
    );
    assert_eq!(out.store.get(b"i"), vec![b"outer".to_vec()]);
}

#[test]
fn a_for_loop_without_in_walks_star() {
    let out = run_with("for(i) echo $i", Flags::default(), |_, store| {
        store.set(b"*", vec![b"x".to_vec(), b"y".to_vec()]);
    });
    assert_eq!(
        out.argv(),
        vec![vec![b"echo".to_vec(), b"x".to_vec()], vec![b"echo".to_vec(), b"y".to_vec()]]
    );
}

#[test]
fn a_for_loop_over_a_glob_walks_the_directory() {
    let out = run_with("for(d in /net/tcp/[0-9]*) echo $d", Flags::default(), |log, _| {
        log.dirs.insert(b"/net/tcp".to_vec(), vec![b"0".to_vec(), b"1".to_vec(), b"abc".to_vec()]);
        for name in [&b"/net/tcp/0"[..], b"/net/tcp/1", b"/net/tcp/abc"] {
            log.stat.insert(name.to_vec(), Stat { mode: 0o644 });
        }
    });
    assert_eq!(
        out.argv(),
        vec![
            vec![b"echo".to_vec(), b"/net/tcp/0".to_vec()],
            vec![b"echo".to_vec(), b"/net/tcp/1".to_vec()],
        ]
    );
}

#[test]
fn a_while_loop_tests_its_condition_again() {
    let out = run("i=(); while(! ~ $#i 1){ i=x; echo w }");
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"w".to_vec()]]);
}

#[test]
fn twiddle_sets_the_status_and_has_no_dot_rule() {
    let out = run("~ a a; echo $status; ~ a b; echo $status; ~ . *; echo $status");
    assert_eq!(
        out.argv(),
        vec![
            vec![b"echo".to_vec(), Vec::new()],
            vec![b"echo".to_vec(), b"no match".to_vec()],
            vec![b"echo".to_vec(), Vec::new()],
        ]
    );
}

#[test]
fn the_cpurc_twiddle_shape_holds() {
    let out = run_with("~ $\"loc *!^$2; echo $status", Flags::default(), |_, store| {
        store.set(b"loc", vec![b"127.0.0.1!564".to_vec()]);
        store.set(b"*", vec![b"unused".to_vec(), b"564".to_vec()]);
    });
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), Vec::new()]]);
}

#[test]
fn and_and_or_short_circuit_on_the_status() {
    let out = run("~ a b && echo no; ~ a a && echo yes; ~ a a || echo no; ~ a b || echo yes");
    assert_eq!(
        out.argv(),
        vec![vec![b"echo".to_vec(), b"yes".to_vec()], vec![b"echo".to_vec(), b"yes".to_vec()]]
    );
}

#[test]
fn a_brace_group_has_no_scope() {
    let out = run("{ x=1 }; echo $x");
    assert_eq!(out.argv(), vec![vec![b"echo".to_vec(), b"1".to_vec()]]);
    assert_eq!(out.store.get(b"x"), vec![b"1".to_vec()]);
}

#[test]
fn a_dot_script_sets_zero_and_star_and_restores_them() {
    let log = Rc::new(RefCell::new(Log::new()));
    let mut sys = Mock { log: log.clone() };
    let mut state = State::new(store_default());
    state.mypid = 1000;
    let hooks = Hooks::default();
    let script = body("echo $0 $*");
    {
        let mut interp = Interp::new(&mut sys, &mut state, &hooks);
        let flow = interp.run_script(&[script], vec![b"a".to_vec()], b"file".to_vec());
        assert_eq!(flow, Flow::Ok);
    }
    assert_eq!(
        log.borrow().forks[0],
        Child::Exec {
            argv: vec![b"echo".to_vec(), b"file".to_vec(), b"a".to_vec()],
            redirs: Vec::new(),
        }
    );
    assert!(state.vars.get(b"0").is_empty());
    assert!(state.vars.get_n(0).is_empty());
}

#[test]
fn subscripts_and_counts_expand_before_the_command_runs() {
    let out = run_with("n=(a); n=($n x); echo $#n $n(1) $man(1)", Flags::default(), |_, store| {
        store.set(b"man", vec![b"m1".to_vec(), b"m2".to_vec()]);
    });
    assert_eq!(
        out.argv(),
        vec![vec![b"echo".to_vec(), b"2".to_vec(), b"a".to_vec(), b"m1".to_vec()]]
    );
}

#[test]
fn exec_replaces_this_process() {
    fn hook<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, words: &[Vec<u8>]) -> Option<Flow> {
        if words[0] == b"exec" {
            return Some(interp.exec_builtin(&words[1..]));
        }
        None
    }
    let log = Rc::new(RefCell::new(Log::new()));
    let mut store = store_default();
    let _ = &mut store;
    let lines = parse("exec echo hi");
    let mut sys = Mock { log: log.clone() };
    let mut state = State::new(store);
    state.mypid = 1000;
    let hooks = Hooks::default().with_builtin(hook);
    log.borrow_mut().exec_reasons.push_back("it failed".into());
    {
        let mut interp = Interp::new(&mut sys, &mut state, &hooks);
        interp.run_lines(&lines);
    }
    let log = log.borrow();
    assert!(log.forks.is_empty(), "exec does not fork");
    assert_eq!(log.execs.len(), 1);
    assert_eq!(log.execs[0].0, b"/bin/echo".to_vec());
}

#[test]
fn the_exit_status_is_the_last_one() {
    let log = Rc::new(RefCell::new(Log::new()));
    let mut sys = Mock { log: log.clone() };
    let mut state = State::new(store_default());
    state.mypid = 1000;
    let hooks = Hooks::default();
    let lines = parse("~ a b");
    let caught = catch_unwind(AssertUnwindSafe(|| {
        let mut interp = Interp::new(&mut sys, &mut state, &hooks);
        interp.run(&lines);
    }));
    let status = caught
        .err()
        .and_then(|payload| payload.downcast::<Exit>().ok().map(|exit| exit.status.clone()));
    assert_eq!(status.as_deref(), Some(&b"no match"[..]));
}

// ----- the process shapes (11-10, task 2) -----

#[test]
fn redirections_apply_in_source_order() {
    let out = run_child_with(
        Child::Exec {
            argv: vec![b"cmd".to_vec()],
            redirs: vec![
                Redir::Open { from: Fd(5), to: STDOUT },
                Redir::Dup { from: Fd(6), to: Fd(2) },
                Redir::Close(Fd(7)),
            ],
        },
        |_, _| {},
    );
    let log = out.log();
    assert_eq!(log.dups, vec![(Fd(5), 1), (Fd(6), 2)]);
    assert_eq!(log.closes, vec![Fd(5), Fd(7)]);
}

#[test]
fn a_dup_failure_is_fatal() {
    let out = run_child_with(
        Child::Exec {
            argv: vec![b"cmd".to_vec()],
            redirs: vec![Redir::Dup { from: Fd(9), to: Fd(2) }],
        },
        |log, _| log.fail_dup = Some((Fd(9), 2)),
    );
    assert_eq!(out.stderr(), b"rc: can't dup 9 to 2: bad file descriptor\n".to_vec());
    assert_eq!(out.exit.as_deref(), Some(&b"error"[..]));
    assert!(out.log().execs.is_empty(), "never exec against a broken redirect");
}

#[test]
fn a_pipe_left_forks_and_the_right_runs_here() {
    let out = run_with("echo a | cat", Flags::default(), |log, _| {
        log.waits.push_back((1, Vec::new()));
        log.waits.push_back((2, Vec::new()));
    });
    let log = out.log();
    let pipe = log.pipes[0];
    assert_eq!(log.forks.len(), 2);
    assert_eq!(
        log.forks[0],
        Child::Run {
            body: body("echo a"),
            redirs: vec![Redir::Open { from: pipe.1, to: STDOUT }],
            noteg: false,
        },
        "the left side is a body the child runs; its own last command execs there"
    );
    assert_eq!(
        log.forks[1],
        Child::Exec {
            argv: vec![b"cat".to_vec()],
            redirs: vec![Redir::Open { from: pipe.0, to: STDIN }],
        },
        "the right side runs in the shell, its commands inheriting the pipe"
    );
    assert!(log.closes.contains(&pipe.1), "the parent lets go of the write end");
    assert_eq!(out.status(), b"|".to_vec(), "left | right; both empty");
}

#[test]
fn an_async_child_gets_dev_null_and_its_own_note_group() {
    let out = run("sleep 0 &");
    let log = out.log();
    assert_eq!(log.opens[0], (b"/dev/null".to_vec(), OpenMode::Read));
    match &log.forks[0] {
        Child::Run { body, redirs, noteg } => {
            assert!(*noteg, "RFNOTEG in the child");
            assert_eq!(redirs, &vec![Redir::Open { from: Fd(3), to: STDIN }]);
            assert!(matches!(body, Ast::Simple { .. }));
        }
        other => panic!("expected an async Run child, got {other:?}"),
    }
    assert_eq!(out.store.get(b"apid"), vec![b"1".to_vec()]);
}

#[test]
fn an_at_subshell_forks_and_waits() {
    let out = run_with("@ { echo s }", Flags::default(), |log, _| {
        log.waits.push_back((1, Vec::new()));
    });
    let log = out.log();
    assert_eq!(log.forks.len(), 1);
    assert!(matches!(log.forks[0], Child::Run { noteg: false, .. }));
    assert_eq!(out.status(), Vec::new());
}

#[test]
fn a_backquote_forks_reads_and_splits() {
    let out = run_with("x=`{echo a b}; echo $#x $x(1) $x(2)", Flags::default(), |log, _| {
        log.reads.insert(3, b"a b\n".to_vec());
        log.waits.push_back((1, Vec::new()));
    });
    let log = out.log();
    assert_eq!(log.pipes.len(), 1);
    match &log.forks[0] {
        Child::Run { redirs, .. } => {
            assert_eq!(redirs, &vec![Redir::Open { from: Fd(4), to: STDOUT }]);
        }
        other => panic!("expected the backquote's child, got {other:?}"),
    }
    assert_eq!(out.argv()[0], vec![b"echo".to_vec(), b"2".to_vec(), b"a".to_vec(), b"b".to_vec()]);
}

#[test]
fn a_pipefd_pushes_the_fd_word_and_keeps_the_descriptor() {
    let out = run("cmp <{echo a}");
    let log = out.log();
    assert_eq!(log.pipes[0], (Fd(3), Fd(4)));
    match &log.forks[0] {
        Child::Run { redirs, .. } => {
            assert_eq!(redirs, &vec![Redir::Open { from: Fd(4), to: STDOUT }])
        }
        other => panic!("expected the brace's child, got {other:?}"),
    }
    assert_eq!(out.argv()[0], vec![b"cmp".to_vec(), b"/fd/3".to_vec()]);
    assert!(log.closes.contains(&Fd(3)), "the parent's copy goes after the command");
}

#[test]
fn wait_drains_any_child_and_wait_pid_records_the_others() {
    fn hook<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, words: &[Vec<u8>]) -> Option<Flow> {
        if words[0] != b"wait" {
            return None;
        }
        match words.len() {
            1 => interp.wait_any(),
            2 => {
                let pid = String::from_utf8_lossy(&words[1]).parse().expect("a pid");
                interp.wait_pid(pid);
            }
            _ => panic!("usage"),
        }
        Some(Flow::Ok)
    }
    let log = Rc::new(RefCell::new(Log::new()));
    let mut sys = Mock { log: log.clone() };
    let mut state = State::new(store_default());
    state.mypid = 1000;
    state.waitpids.push(7);
    state.waitpids.push(9);
    let hooks = Hooks::default().with_builtin(hook);
    let lines = parse("wait 9");
    log.borrow_mut().waits.push_back((7, b"seven".to_vec()));
    log.borrow_mut().waits.push_back((9, b"nine".to_vec()));
    {
        let mut interp = Interp::new(&mut sys, &mut state, &hooks);
        interp.run_lines(&lines);
        assert_eq!(interp.status(), b"nine".to_vec());
    }
}

#[test]
fn a_redirection_scope_is_restored_after_its_command() {
    let out = run("echo a >out; echo b");
    let log = out.log();
    assert_eq!(log.creates[0].0, b"out".to_vec());
    assert_eq!(
        log.forks[0],
        Child::Exec {
            argv: vec![b"echo".to_vec(), b"a".to_vec()],
            redirs: vec![Redir::Open { from: Fd(3), to: STDOUT }],
        }
    );
    assert_eq!(
        log.forks[1],
        Child::Exec { argv: vec![b"echo".to_vec(), b"b".to_vec()], redirs: Vec::new() },
        "the popped frame's open was closed and the next command is unredirected"
    );
    assert!(log.closes.contains(&Fd(3)));
}

#[test]
fn a_wait_retries_on_interrupted() {
    let out = run_with("@ { echo s }", Flags::default(), |log, _| {
        log.wait_interrupted = 1;
        log.waits.push_back((1, b"done".to_vec()));
    });
    assert_eq!(out.status(), b"done".to_vec());
}

// ----- the udp discovery loop's empty-word idiom -----

/// `sport=''` stores one empty word, so `~ $sport ''` is `~ '' ''`: a
/// true match.  The netip-loopback udp leg's `while (~ $sport '')`
/// depends on it; a zero-word expansion would skip the loop and send
/// `connect 127.0.0.1!` (the empty port), which devip rejects at the
/// first data write.
#[test]
fn an_empty_quoted_assignment_is_one_empty_word() {
    let out = run("sport=''; ~ $sport '' && echo matched; echo $#sport");
    assert_eq!(
        out.argv(),
        vec![vec![b"echo".to_vec(), b"matched".to_vec()], vec![b"echo".to_vec(), b"1".to_vec()],],
        "`~ '' ''` matches and `$#sport` is one"
    );
}

/// The discovery loop's body with a failing `cat` must leave `sport` as
/// the one empty word it started with.  A zero-word `p` that the
/// `! ~ $p '' 0` guard lets through would overwrite `sport` with zero
/// words and end the `while` before the server announces.
#[test]
fn a_failed_discovery_cat_does_not_empty_the_sport_word() {
    let out = run("sport=''; n=0; \
         while (~ $sport '' && ~ $n 0) { \
             loc=`{cat /nope}; \
             if (~ $loc *!*) { \
                 p=`{echo $loc | sed 's/.*!//'}; \
                 if (! ~ $p '' 0) { sport=$p } \
             }; \
             n=1 \
         }; \
         echo DONE $#sport");
    assert_eq!(
        out.argv().last(),
        Some(&vec![b"echo".to_vec(), b"DONE".to_vec(), b"1".to_vec()]),
        "sport is still one empty word after the failed cat"
    );
}

/// `$x!$y` is one word: `!` reads as a word token inside a word, and
/// adjacency concatenates even though the lexer's lastword reset made
/// no free caret between `!` and `$y`.  The netip-loopback udp leg's
/// `connect $lo_guestv4!$sport` depends on it; without the join devip
/// receives `connect 127.0.0.1!` (an empty port) and the first data
/// write is "unaddressable endpoint".
#[test]
fn a_keyword_inside_a_word_joins_across_no_space() {
    let out = run("x=127.0.0.1; y=53026; echo $x!$y");
    assert_eq!(
        out.argv()[0],
        vec![b"echo".to_vec(), b"127.0.0.1!53026".to_vec()],
        "no space: one word"
    );

    let out = run("x=127.0.0.1; y=53026; echo $x !$y");
    assert_eq!(
        out.argv()[0],
        vec![b"echo".to_vec(), b"127.0.0.1".to_vec(), b"!53026".to_vec()],
        "space before `!` only: two words, the second starts with `!`"
    );

    let out = run("x=127.0.0.1; y=53026; echo $x ! $y");
    assert_eq!(
        out.argv()[0],
        vec![b"echo".to_vec(), b"127.0.0.1".to_vec(), b"!".to_vec(), b"53026".to_vec()],
        "spaces both sides: three words"
    );
}

// ----- dup redirections name the donor's source and target -----

/// The donor's `>[fd0=fd1]` makes `fd0` a copy of `fd1` (`rc(1)`:
/// "fd0 becomes a new copy (in the sense of dup(3)) of it").  `lex.c`
/// stores the written pair as `fd1=fd0`, so `Xdup` emits
/// `Dup(t->fd0, t->fd1)`: the udp-echo gate's `>[1=4]` is fd 1 from
/// fd 4, not fd 4 from fd 1.
#[test]
fn a_dup_redirection_copies_its_source_onto_its_target() {
    for (script, from, to) in [("echo hi >[1=2]", Fd(2), STDOUT), ("cat <[0=4]", Fd(4), STDIN)] {
        let out = run(script);
        match &out.log().forks[0] {
            Child::Exec { redirs, .. } => {
                assert_eq!(redirs, &vec![Redir::Dup { from, to }], "{script}");
            }
            other => panic!("{script}: expected the command's child, got {other:?}"),
        }
    }
}

/// `>[3=]` is a close: `lex.c`'s CLOSE leaves `fd1` at 0, and
/// `Xclose` pushes the target alone.
#[test]
fn a_close_redirection_stays_a_close() {
    let out = run("echo hi >[3=]");
    match &out.log().forks[0] {
        Child::Exec { redirs, .. } => {
            assert_eq!(redirs, &vec![Redir::Close(Fd(3))]);
        }
        other => panic!("expected the command's child, got {other:?}"),
    }
}

/// The netip-loopback shape: `{ cat <[0=4] } <>[4]tmpfile` holds the
/// clone file on fd 4, and the body's `<[0=4]` copies fd 4 onto stdin.
/// The outer open is fd 3 (the mock's first free), applied first.
#[test]
fn an_outer_dup_fd_scopes_each_command() {
    let out = run("{ cat <[0=4] } <>[4]tmpfile");
    let log = out.log();
    let redirs = match &log.forks[0] {
        Child::Exec { redirs, .. } => redirs,
        other => panic!("expected cat's child, got {other:?}"),
    };
    assert_eq!(
        redirs,
        &vec![Redir::Open { from: Fd(3), to: Fd(4) }, Redir::Dup { from: Fd(4), to: STDIN },],
        "the clone file is on fd 4 when `<[0=4]` is applied"
    );
}

/// The backquote's pipe is created while the outer `<>[5]` frame is
/// pending, so its write end can be fd 5, the outer frame's target
/// (`{ x=`{cat <[0=5]}; echo $x } <>[5]tmpfile`).  The child receives
/// both frames; applying the outer one first must not destroy the pipe.
#[test]
fn a_backquote_pipe_is_inside_the_outer_fd_scope() {
    let out = run("{ x=`{cat <[0=5]}; echo $x } <>[5]tmpfile");
    let log = out.log();
    let redirs = match &log.forks[0] {
        Child::Run { redirs, .. } => redirs,
        other => panic!("expected the backquote's child, got {other:?}"),
    };
    assert_eq!(
        redirs,
        &vec![Redir::Open { from: Fd(3), to: Fd(5) }, Redir::Open { from: Fd(5), to: STDOUT },],
        "the pipe's write end is fd 5, the outer redirection's target"
    );
}

/// `doredir` applies the stack in source order, but the donor would let
/// frame 1's `dup(3, 5)` clobber frame 2's source if `pipe()` handed it
/// fd 5.  A source another frame still needs is copied to a free
/// descriptor first; `10` here is the mock's next free (`next_fd`).
#[test]
fn apply_frames_keeps_a_later_source_across_a_target_collision() {
    let out = run_child_with(
        Child::Exec {
            argv: vec![b"cmd".to_vec()],
            redirs: vec![
                Redir::Open { from: Fd(3), to: Fd(5) },
                Redir::Open { from: Fd(5), to: STDOUT },
            ],
        },
        |log, _| log.next_fd = 10,
    );
    let log = out.log();
    assert_eq!(
        log.dups,
        vec![(Fd(5), 10), (Fd(3), 5), (Fd(10), 1)],
        "fd 5 is saved before `dup(3, 5)` overwrites it"
    );
    assert_eq!(log.closes, vec![Fd(3), Fd(10)], "both opens close their source");
}

/// A later `Open` source can also collide with a pending close.
#[test]
fn apply_frames_keeps_a_later_source_across_a_close() {
    let out = run_child_with(
        Child::Exec {
            argv: vec![b"cmd".to_vec()],
            redirs: vec![Redir::Close(Fd(5)), Redir::Open { from: Fd(5), to: STDIN }],
        },
        |log, _| log.next_fd = 10,
    );
    let log = out.log();
    assert_eq!(log.dups, vec![(Fd(5), 10), (Fd(10), 0)]);
}

/// `|[fd0=fd1]` connects output to fd1 of the left and input to fd0 of
/// the right (`rc(1)`); `lex.c` stores fd1=fd0 = the left's descriptor
/// and fd0=fd1 = the right's.  `|[2=1]` is therefore left fd 1, right
/// fd 2, not the other way around.
#[test]
fn a_decorated_pipe_names_the_left_fd_then_the_right_fd() {
    let out = run("echo hi |[2=1] cat");
    let log = out.log();
    assert_eq!(log.pipes[0], (Fd(3), Fd(4)));
    match &log.forks[0] {
        Child::Run { redirs, .. } => {
            assert_eq!(redirs, &vec![Redir::Open { from: Fd(4), to: STDOUT }]);
        }
        other => panic!("expected the left side's child, got {other:?}"),
    }
    assert_eq!(
        log.forks[1],
        Child::Exec {
            argv: vec![b"cat".to_vec()],
            redirs: vec![Redir::Open { from: Fd(3), to: Fd(2) }],
        }
    );
}

/// `|[fd]` decorates the left command's descriptor (`Xpipe`'s `lfd`).
#[test]
fn a_single_pipe_decoration_names_the_left_fd() {
    let out = run("echo hi |[2] cat");
    let log = out.log();
    match &log.forks[0] {
        Child::Run { redirs, .. } => {
            assert_eq!(redirs, &vec![Redir::Open { from: Fd(4), to: Fd(2) }]);
        }
        other => panic!("expected the left side's child, got {other:?}"),
    }
    assert_eq!(
        log.forks[1],
        Child::Exec {
            argv: vec![b"cat".to_vec()],
            redirs: vec![Redir::Open { from: Fd(3), to: STDIN }],
        }
    );
}

#[test]
fn a_here_file_is_unlinked_when_its_redirection_ends() {
    #[derive(Clone, Default)]
    struct Files {
        creates: Rc<RefCell<Vec<(Vec<u8>, u32)>>>,
    }
    impl HereFiles for Files {
        fn create(&mut self, name: &[u8], mode: u32) -> io::Result<()> {
            self.creates.borrow_mut().push((name.to_vec(), mode));
            Ok(())
        }
        fn write(&mut self, _name: &[u8], _bytes: &[u8]) -> io::Result<()> {
            Ok(())
        }
        fn remove(&mut self, _name: &[u8]) -> io::Result<()> {
            Ok(())
        }
    }
    let files = Files::default();
    let env = store_default();
    let here = Here::new(0x1234, &env, files.clone());
    let script = b"cat <<EOF\nhi\nEOF\n";
    let mut parser = Parser::with_here(Bytes::new(script), here);
    let mut lines = parser.parse_all().expect("parses");
    let name = files.creates.borrow()[0].0.clone();

    let log = Rc::new(RefCell::new(Log::new()));
    let mut sys = Mock { log: log.clone() };
    let mut state = State::new(env);
    state.mypid = 1000;
    state.set_heres(vec![name.clone()]);
    let hooks = Hooks::default();
    {
        let mut interp = Interp::new(&mut sys, &mut state, &hooks);
        interp.run_lines(&mut lines);
    }
    let log = log.borrow();
    assert_eq!(log.opens[0], (name.clone(), OpenMode::Read));
    assert_eq!(log.removes, vec![name], "Xdelhere unlinks the file");
    assert_eq!(
        log.forks_at_remove,
        vec![1],
        "the unlink is deferred to the frame's pop — after the command forked (ramfs \'
         s remove frees the file under an open fid)"
    );
}
