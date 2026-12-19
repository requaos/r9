//! `exec.c`, `simple.c` and `havefork.c`: the statement engine, the
//! redirection stack and the process shapes, over the injected
//! [`Sys`](crate::sys::Sys).
//!
//! The interpreter is the donor's opcode loop, unrolled: an AST node runs
//! in the current process unless the node is one of the shapes the donor
//! forks for, and every fork is [`Sys::fork`](crate::sys::Sys::fork) with
//! a [`Child`](crate::sys::Child) description — the host pins fork
//! nothing and read what a fork would have done.  Functions, loops, `if`,
//! `switch` and `~` run in this process over the one writable `Vars`
//! store (`env.rs` implements it over `/env`), so
//! a function's assignment and `cd` land in the shell, as `cpurc`'s
//! `svc_waitpath`/`svc_waitport` rely on.
//!
//! # The pipe's right side is this process
//!
//! The donor starts a pipe's right side in a thread of its own
//! (`Xpipe`, `havefork.c:47-76`) and waits in the parent thread.  A Rust
//! shell may not fork with another thread alive (the child could inherit
//! a lock whose owner vanished), so the right
//! side runs here, in the current process, between the fork of the left
//! side and the wait for it: the same observable result — the right
//! side's assignments and `cd` land in the shell — and no thread at any
//! fork.  `$status` is the left side's message, `|`, the right side's,
//! as `Xpipewait` concatenates them.
//!
//! # Redirections are opened here and applied where the command execs
//!
//! `Xwrite`/`Xappend`/`Xread`/`Xrdwr` open the file when the redirection
//! is reached and push a frame; the dup onto the command's descriptor
//! happens in `doredir`, which runs in the process that execs — the fork
//! child or the in-place `exec`.  So a failed open is this process's
//! diagnostic, a failed dup is the exec'ing process's fatal
//! `rc: can't dup F to T: REASON`, and a builtin sees the opened
//! descriptors through `mapfd` only, as the donor's do.

use std::io;

use crate::ast::{Ast, PipeDir, Redir as AstRedir, RedirKind, WordExpr, deglob};
use crate::glob::{self, Dirs};
use crate::here::{Here, SysHeres};
use crate::parse::{ParseError, Parser};
use crate::sys::{Child, Fd, OpenMode, RFNOTEG, Redir, STDERR, STDIN, STDOUT, Sys};
use crate::word::{self, Vars};

/// `NSTATUS` (`exec.h:34`): a status is cut at this many bytes.
pub const NSTATUS: usize = 128;

/// `Creat`'s mode (`plan9.c:587-590`): `0666`, as Plan 9 has no umask.
pub const CREAT_MODE: u32 = 0o666;

/// The option letters the interpreter reads (the donor's `flag[]`,
/// `rc.h:150`): every letter `ARGBEGIN` accepts, plus the letters a script
/// may set with the `flag` builtin.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Flags {
    /// `-d`: debug (the donor accepts it; no behaviour).
    pub d: bool,
    /// `-e`: exit on a false status after a simple command or subshell.
    pub e: bool,
    /// `-i`: interactive; an error returns to the loop instead of exiting.
    pub i: bool,
    /// `-l`: a login shell; `rcmain` dots `$home/lib/profile`.
    pub l: bool,
    /// `-p`: privileged; `rcmain` sets `path=/bin`.
    pub p: bool,
    /// `-r`: print a step line per executed statement.
    pub r: bool,
    /// `-s`: print the status after each line.
    pub s: bool,
    /// `-v`: echo input lines after two dot commands.
    pub v: bool,
    /// `-x`: print each command's words to fd 2 before running it.
    pub x: bool,
    /// `-I`: clear `-i`, even on a terminal.
    pub big_i: bool,
    /// `-V`: echo every input line.
    pub big_v: bool,
    /// `-c`: a command string was given (its value is `$cflag`).
    pub c: bool,
    /// `-m`: a startup script was named.
    pub m: bool,
    /// Any other letter a script sets through `flag` (the donor's
    /// `flag[NFLAG]` is indexed by the byte).
    pub others: [bool; 128],
}

impl Default for Flags {
    fn default() -> Self {
        Self {
            d: false,
            e: false,
            i: false,
            l: false,
            p: false,
            r: false,
            s: false,
            v: false,
            x: false,
            big_i: false,
            big_v: false,
            c: false,
            m: false,
            others: [false; 128],
        }
    }
}

impl Flags {
    /// The donor's `flag[letter]` truth test.
    pub fn letter(&self, letter: u8) -> bool {
        match letter {
            b'd' => self.d,
            b'e' => self.e,
            b'i' => self.i,
            b'l' => self.l,
            b'p' => self.p,
            b'r' => self.r,
            b's' => self.s,
            b'v' => self.v,
            b'x' => self.x,
            b'I' => self.big_i,
            b'V' => self.big_v,
            b'c' => self.c,
            b'm' => self.m,
            other => self.others.get(other as usize).copied().unwrap_or(false),
        }
    }

    /// The donor's `flag[letter] = flagset` / `= 0`.
    pub fn set_letter(&mut self, letter: u8, on: bool) {
        match letter {
            b'd' => self.d = on,
            b'e' => self.e = on,
            b'i' => self.i = on,
            b'l' => self.l = on,
            b'p' => self.p = on,
            b'r' => self.r = on,
            b's' => self.s = on,
            b'v' => self.v = on,
            b'x' => self.x = on,
            b'I' => self.big_i = on,
            b'V' => self.big_v = on,
            b'c' => self.c = on,
            b'm' => self.m = on,
            other => {
                if let Some(slot) = self.others.get_mut(other as usize) {
                    *slot = on;
                }
            }
        }
    }
}

/// A function pointer a builtin table installs: `None` when the
/// command is not a builtin; otherwise the flow it produced (the eleven
/// builtins are one table, `exec` and `wait` included).
pub type BuiltinHook<S, V> = for<'a, 'b> fn(&'a mut Interp<'b, S, V>, &[Vec<u8>]) -> Option<Flow>;

/// A function pointer the trap module installs: the donor's
/// `dotrap`, run after each statement; `Stop` unwinds to the interactive
/// loop (`Xreturn`).
pub type DotrapHook<S, V> = for<'a, 'b> fn(&'a mut Interp<'b, S, V>) -> Flow;

/// A function pointer `env.rs` installs: the donor's `Updenv`,
/// run before every exec and at exit.
pub type UpdenvHook<S, V> = for<'a, 'b> fn(&'a mut S, &'a mut V);

/// Optional shell callbacks for the interpreter.
pub struct Hooks<S: Sys, V: Vars> {
    pub builtin: Option<BuiltinHook<S, V>>,
    pub dotrap: Option<DotrapHook<S, V>>,
    pub updenv: Option<UpdenvHook<S, V>>,
}

impl<S: Sys, V: Vars> Default for Hooks<S, V> {
    fn default() -> Self {
        Self { builtin: None, dotrap: None, updenv: None }
    }
}

impl<S: Sys, V: Vars> Hooks<S, V> {
    /// The builtin table's hook.
    pub fn with_builtin(mut self, hook: BuiltinHook<S, V>) -> Self {
        self.builtin = Some(hook);
        self
    }

    /// The trap module's hook.
    pub fn with_dotrap(mut self, hook: DotrapHook<S, V>) -> Self {
        self.dotrap = Some(hook);
        self
    }

    /// The environment's `Updenv`.
    pub fn with_updenv(mut self, hook: UpdenvHook<S, V>) -> Self {
        self.updenv = Some(hook);
        self
    }
}

/// One saved local: the loop or function variable's outer value.
struct Local {
    name: Vec<u8>,
    outer: Vec<Vec<u8>>,
}

/// The interpreter's state: the store and what the donor keeps per
/// thread, minus the process services.
pub struct State<V: Vars> {
    /// The one writable variable store (`var.c`).
    pub vars: V,
    /// The option letters.
    pub flags: Flags,
    /// `-i`: an error returns to the caller's loop.
    pub iflag: bool,
    /// `getpid()` at startup; `Xexit` runs `sigexit` only here.
    pub mypid: u32,
    /// `eflagok`: `-e` is suppressed inside `eval` and `.` until they
    /// set it.
    pub eflag_ok: bool,
    /// The redirection stack, in push order (`runq->redir`).
    frames: Vec<Redir>,
    /// The locals the loop and function variables shadow (`runq->local`).
    locals: Vec<Local>,
    /// `ifnot` (`exec.c:396-404`): the last `if (...)` was false.
    if_not: bool,
    /// `waitpids` (`plan9.c:660-698`): the pids this process awaits.
    waitpids: Vec<u32>,
    /// The statuses other pids left while a wait for one was in progress.
    recorded: Vec<(u32, Vec<u8>)>,
    /// The here files, by the parser's handle (`here.c`).
    heres: Vec<Vec<u8>>,
    /// The next `/tmp/hereXXXX.YYYY` serial across nested parses (`ser` in `here.c`).
    here_serial: u32,
    /// Here files pushed with a redirection, and the frame depth that
    /// owns them: the unlink happens when that frame is popped.
    pending_heres: Vec<(usize, Vec<u8>)>,
    /// `sigexit` has run (`Xexit`'s `beenhere`).
    exited: bool,
    /// The r9 shell installs its `/dev/consctl` raw-mode factory here;
    /// host builds and non-interactive tests leave it `None`.
    pub raw_mode_factory: Option<crate::line_edit::RawModeFactory>,
}

impl<V: Vars> State<V> {
    /// A state over `vars` with the donor's defaults.
    pub fn new(vars: V) -> Self {
        Self {
            vars,
            flags: Flags::default(),
            iflag: false,
            mypid: 0,
            eflag_ok: true,
            frames: Vec::new(),
            locals: Vec::new(),
            if_not: false,
            waitpids: Vec::new(),
            recorded: Vec::new(),
            heres: Vec::new(),
            here_serial: 0,
            pending_heres: Vec::new(),
            exited: false,
            raw_mode_factory: None,
        }
    }

    /// The here files the parser collected, by handle (`here.rs`).
    pub fn set_heres(&mut self, names: Vec<Vec<u8>>) {
        self.here_serial = names.len() as u32;
        self.heres = names;
    }

    fn append_heres(&mut self, names: Vec<Vec<u8>>, next_serial: u32) {
        self.heres.extend(names);
        self.here_serial = next_serial;
    }
}

/// Whether a statement's error ended the run (`Stop`) or it went on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Flow {
    /// The statement ran; the sequence goes on.
    Ok,
    /// An error unwound the run (`Xerror`'s `Xreturn` to the loop, or the
    /// shell's own exit).
    Stop,
}

/// The interpreter: the process boundary, the state, and the hooks.
pub struct Interp<'a, S: Sys, V: Vars> {
    sys: &'a mut S,
    state: &'a mut State<V>,
    hooks: &'a Hooks<S, V>,
}

impl<'a, S: Sys, V: Vars> Interp<'a, S, V> {
    /// An interpreter over a process and a state.
    pub fn new(sys: &'a mut S, state: &'a mut State<V>, hooks: &'a Hooks<S, V>) -> Self {
        Self { sys, state, hooks }
    }

    /// The process boundary.
    pub fn sys(&mut self) -> &mut S {
        self.sys
    }

    /// The variable store.
    pub fn vars(&self) -> &V {
        &self.state.vars
    }

    /// The variable store, mutably (the shell's startup sets `$pid`).
    pub fn vars_mut(&mut self) -> &mut V {
        &mut self.state.vars
    }

    /// The option letters (`flag[]`).
    pub fn flags(&self) -> &Flags {
        &self.state.flags
    }

    /// The option letters, mutably (the `flag` builtin).
    pub fn flags_mut(&mut self) -> &mut Flags {
        &mut self.state.flags
    }

    /// `runq->iflag`: this run is interactive.
    pub fn iflag(&self) -> bool {
        self.state.iflag
    }

    /// Set `runq->iflag` for a dot script's duration.
    pub fn set_iflag(&mut self, iflag: bool) {
        self.state.iflag = iflag;
    }

    /// `getpid()` at startup (`mypid`).
    pub fn mypid(&self) -> u32 {
        self.state.mypid
    }

    /// The raw-mode factory the shell installed, if any.
    pub fn raw_mode_factory(&self) -> Option<crate::line_edit::RawModeFactory> {
        self.state.raw_mode_factory
    }

    /// `eflagok`: the next simple command's `-e` is live.
    pub fn set_eflag_ok(&mut self, ok: bool) {
        self.state.eflag_ok = ok;
    }

    /// The donor's `Updenv` hook, run before every exec and at exit.
    pub fn updenv(&mut self) {
        if let Some(hook) = self.hooks.updenv {
            hook(self.sys, &mut self.state.vars);
        }
    }

    /// `$status` as bytes (a one-word list; empty is true).
    pub fn status(&self) -> Vec<u8> {
        self.state.vars.get(b"status").into_iter().next().unwrap_or_default()
    }

    /// `setstatus` (`exec.c:1035-1038`).
    pub fn set_status(&mut self, status: &[u8]) {
        self.state.vars.set(b"status", vec![status.to_vec()]);
    }

    /// `truestatus` (`exec.c:1040-1055`): every byte `0` or `|`; empty is
    /// true.
    pub fn true_status(&self) -> bool {
        true_status(&self.status())
    }

    /// `mapfd` (`exec.c:476-491`): map a shell descriptor through the
    /// active redirection stack (`None` when closed by `[fd=]`).
    pub fn map_fd(&self, mut fd: Fd) -> Option<Fd> {
        for frame in self.state.frames.iter().rev() {
            match frame {
                Redir::Close(target) if *target == fd => return None,
                Redir::Open { from, to } if *to == fd => return Some(*from),
                Redir::Dup { from, to } if *to == fd => fd = *from,
                _ => {}
            }
        }
        Some(fd)
    }

    /// Write `bytes` to `fd` mapped through the active redirection stack.
    pub fn write_fd(&mut self, fd: Fd, bytes: &[u8]) {
        if let Some(mapped) = self.map_fd(fd) {
            write_all(self.sys, mapped, bytes);
        }
    }

    /// Run every line (`Xrdcmds`'s loop), then exit with `$status` — the
    /// donor's bootstrap ends in `exit`.
    pub fn run(&mut self, lines: &[Vec<Ast>]) -> ! {
        self.run_lines(lines);
        self.exit()
    }

    /// Run every line, returning when the input is done or a statement
    /// stopped the run (an error, `-e` or `exit`'s usual unwind).
    pub fn run_lines(&mut self, lines: &[Vec<Ast>]) {
        for line in lines {
            if self.state.flags.s && !self.true_status() {
                let mut out = b"status=".to_vec();
                out.extend_from_slice(&join_words(&self.state.vars.get(b"status")));
                out.push(b'\n');
                self.write_fd(STDERR, &out);
            }
            let flow = self.execute_sequence(line, false);
            if flow == Flow::Stop && !self.state.iflag {
                return;
            }
        }
    }

    /// Run a text as rc input (`execcmds`, `simple.c:305-318`): parse a
    /// line, run it, and go on to the next; a syntax error is the line's
    /// diagnostic and `$status`, never the whole run's.  `-v`/`-V` echo
    /// through the lexer's hook, as the donor's `lex.c:95` does.
    pub fn eval_text(&mut self, text: &[u8]) -> Flow {
        let mut bytes = text.to_vec();
        if bytes.last() != Some(&b'\n') {
            bytes.push(b'\n');
        }
        let echo = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let mut parser = crate::parse::Parser::with_hooks(
            crate::lex::Bytes::new(&bytes),
            EchoHooks { bytes: echo.clone() },
        );
        parser.lexer_mut().set_verbose(self.state.flags.v);
        parser.lexer_mut().set_verbose_all(self.state.flags.big_v);
        loop {
            let parsed = parser.line();
            let echoed = std::mem::take(&mut *echo.borrow_mut());
            self.write_fd(STDERR, &echoed);
            match parsed {
                Ok(Some(line)) => {
                    let flow = self.execute_sequence(&line, false);
                    if flow == Flow::Stop && !self.state.iflag {
                        return Flow::Stop;
                    }
                }
                Ok(None) => return Flow::Ok,
                Err(error) => {
                    let text = error.text(None, self.state.iflag);
                    self.write_fd(STDERR, &text);
                    self.set_status(error.message().as_bytes());
                }
            }
        }
    }

    /// Parse a script's text with the here sink over this shell's file
    /// system (`readhere`, `here.c:50-93`): each `<<` body is written to
    /// its `/tmp/hereXXXX` now, and the handles' names are recorded for
    /// the redirections to open and unlink (`Xdelhere`).  The parser is
    /// whole-text, as a dot script's is: `$` in a here body is
    /// substituted from the environment as it stands when the script is
    /// parsed.
    pub fn parse_with_heres(&mut self, text: &[u8]) -> Result<Vec<Vec<Ast>>, ParseError> {
        let pid = self.state.mypid;
        let serial = self.state.here_serial;
        let handle_base = self.state.heres.len();
        let verbose = self.state.flags.v;
        let verbose_all = self.state.flags.big_v;
        let sink = Here::with_base(
            pid,
            serial,
            handle_base,
            &self.state.vars,
            SysHeres::new(&mut *self.sys),
        );
        let mut parser = Parser::with_all(crate::lex::Bytes::new(text), (), sink);
        parser.lexer_mut().set_verbose(verbose);
        parser.lexer_mut().set_verbose_all(verbose_all);
        let parsed = parser.parse_all();
        let heres = parser.into_heres();
        let next_serial = heres.next_serial();
        let names = heres.names();
        self.state.append_heres(names, next_serial);
        parsed
    }

    /// A dot script's body (`execdot`, `simple.c:363-444`): `$0` is
    /// `zero`, `$*` is `star`, both restored after.
    pub fn run_script(&mut self, body: &[Ast], star: Vec<Vec<u8>>, zero: Vec<u8>) -> Flow {
        self.with_script(star, zero, |interp| interp.execute_sequence(body, false))
    }

    /// Run `body` with `$0` and `$*` scoped around it (`Xlocal`'s pair in
    /// `execdot`'s `dotcmds`, `simple.c:345-380`); the scope ends even
    /// when the body stops the run.
    pub fn with_script<R>(
        &mut self,
        star: Vec<Vec<u8>>,
        zero: Vec<u8>,
        body: impl FnOnce(&mut Self) -> R,
    ) -> R {
        let saved_star = self.state.vars.get_n(0);
        let saved_zero = self.state.vars.get(b"0");
        self.state.vars.set_n(0, star);
        self.state.vars.set(b"0", vec![zero]);
        self.state.eflag_ok = true;
        let result = body(self);
        self.state.vars.set_n(0, saved_star);
        self.state.vars.set(b"0", saved_zero);
        result
    }

    /// `Xexit` (`exec.c:348-369`): run `sigexit` once when defined, then
    /// `exits(2)` with `$status`.  The environment is written first, as
    /// the donor's `Exit` calls `Updenv` (`plan9.c:604-610`).
    pub fn exit(&mut self) -> ! {
        if self.state.mypid == self.sys.getpid()
            && !self.state.exited
            && let Some(body) = self.state.vars.function(b"sigexit").cloned()
        {
            self.state.exited = true;
            let star = self.state.vars.get_n(0);
            self.state.frames.clear();
            let _ = self.call_function(body, star);
        }
        self.updenv();
        let status = self.status();
        self.sys.exits(&status)
    }

    /// `wait` with no argument (`execwait`, `simple.c:531-545`): drain
    /// every child that has gone; the status of a child no one waited
    /// for does not become `$status` (`Waitfor(-1, 0)`).
    pub fn wait_any(&mut self) {
        let _ = self.wait_for(None);
    }

    /// `wait PID` (`execwait`): wait for `pid` when this process forked
    /// it; other pids' statuses are recorded for their own wait.
    pub fn wait_pid(&mut self, pid: u32) {
        let _ = self.wait_for(Some(pid));
    }

    // ----- words -----

    /// Expand and glob every word (`Xs` then `globlist`).
    fn expand_list(&mut self, words: &[WordExpr], globbed: bool) -> io::Result<Vec<Vec<u8>>> {
        let mut out = Vec::new();
        for word in words {
            let list = self.expand_word(word)?;
            if globbed {
                out.extend(self.glob(list));
            } else {
                out.extend(list)
            }
        }
        Ok(out)
    }

    /// One word's list (`Xs`): the backquotes and pipe-fd braces run
    /// first, then the donor's list algebra over the result.
    fn expand_word(&mut self, word: &WordExpr) -> io::Result<Vec<Vec<u8>>> {
        let prepared = self.prepare_word(word)?;
        word::expand(&prepared, &self.state.vars, &mut NoBackquote)
    }

    /// `Xpipefd`'s and `Xbackq`'s words, run before the expansion and
    /// replaced by their literal results.
    fn prepare_word(&mut self, word: &WordExpr) -> io::Result<WordExpr> {
        Ok(match word {
            WordExpr::Backquote { split, body } => {
                let words = self.backquote(body, split.as_deref())?;
                WordExpr::List(words.into_iter().map(WordExpr::Quoted).collect())
            }
            WordExpr::PipeFd { dir, body } => WordExpr::Quoted(self.pipefd(*dir, body)?),
            WordExpr::List(words) => {
                let mut prepared = Vec::with_capacity(words.len());
                for word in words {
                    prepared.push(self.prepare_word(word)?);
                }
                WordExpr::List(prepared)
            }
            WordExpr::Concat(parts) => {
                let mut prepared = Vec::with_capacity(parts.len());
                for part in parts {
                    prepared.push(self.prepare_word(part)?);
                }
                WordExpr::Concat(prepared)
            }
            WordExpr::VarOf(inner) => WordExpr::VarOf(Box::new(self.prepare_word(inner)?)),
            WordExpr::CountOf(inner) => WordExpr::CountOf(Box::new(self.prepare_word(inner)?)),
            WordExpr::QJoinOf(inner) => WordExpr::QJoinOf(Box::new(self.prepare_word(inner)?)),
            WordExpr::Subscript { name, ranges } => WordExpr::Subscript {
                name: Box::new(self.prepare_word(name)?),
                ranges: ranges.clone(),
            },
            WordExpr::SubscriptWords { name, words } => {
                let mut prepared = Vec::with_capacity(words.len());
                for word in words {
                    prepared.push(self.prepare_word(word)?);
                }
                WordExpr::SubscriptWords {
                    name: Box::new(self.prepare_word(name)?),
                    words: prepared,
                }
            }
            other => other.clone(),
        })
    }

    /// `glob` over each word that has marks (`glob.c:92-113`).
    fn glob(&mut self, words: Vec<Vec<u8>>) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        for word in words {
            let mut dirs = DirView { sys: &mut *self.sys };
            out.extend(glob::glob(&word, &mut dirs));
        }
        out
    }

    /// A redirection's target: exactly one word (`> requires singleton`).
    fn target_word(&mut self, target: &Option<WordExpr>, missing: &[u8]) -> Result<Vec<u8>, ()> {
        let Some(word) = target else {
            self.error1(missing);
            return Err(());
        };
        let mut words = match self.expand_list(std::slice::from_ref(word), true) {
            Ok(words) => words,
            Err(error) => {
                self.expand_error(&error);
                return Err(());
            }
        };
        if words.len() != 1 {
            self.error1(b"redirection requires singleton");
            return Err(());
        }
        Ok(words.remove(0))
    }

    // ----- statements -----

    fn execute_sequence(&mut self, cmds: &[Ast], exit_next: bool) -> Flow {
        for (index, cmd) in cmds.iter().enumerate() {
            let last = index + 1 == cmds.len();
            let flow = self.execute(cmd, exit_next && last);
            if flow == Flow::Stop {
                return Flow::Stop;
            }
            if let Some(hook) = self.hooks.dotrap
                && hook(self) == Flow::Stop
            {
                return Flow::Stop;
            }
        }
        Flow::Ok
    }

    fn execute(&mut self, cmd: &Ast, exit_next: bool) -> Flow {
        if self.state.flags.r && !matches!(cmd, Ast::Empty) {
            let mut line = crate::ast::print(cmd);
            line.push(b'\n');
            self.write_fd(STDERR, &line);
        }
        match cmd {
            Ast::Empty => Flow::Ok,
            Ast::Simple { words, redirs } => self.simple(words, redirs, exit_next),
            Ast::Assign { name, value } => self.assign(name, value),
            Ast::Brace(cmds) | Ast::Paren(cmds) => self.execute_sequence(cmds, exit_next),
            Ast::Subshell(body) => self.subshell(body),
            Ast::If { negated, cond, body } => self.if_cmd(*negated, cond.as_deref(), body),
            Ast::For { name, in_words, body } => self.for_cmd(name, in_words.as_deref(), body),
            Ast::While { cond, body } => self.while_cmd(cond, body),
            Ast::Switch { subject, cases } => self.switch(subject, cases),
            Ast::Fn { name, body } => self.fn_cmd(name, body.as_deref()),
            Ast::Match { subject, patterns } => self.twiddle(subject, patterns),
            Ast::And { left, right } => {
                if self.execute(left, false) == Flow::Stop {
                    return Flow::Stop;
                }
                if self.true_status() { self.execute(right, exit_next) } else { Flow::Ok }
            }
            Ast::Or { left, right } => {
                if self.execute(left, false) == Flow::Stop {
                    return Flow::Stop;
                }
                if !self.true_status() { self.execute(right, exit_next) } else { Flow::Ok }
            }
            Ast::Not(inner) => {
                if self.execute(inner, false) == Flow::Stop {
                    return Flow::Stop;
                }
                let status = if self.true_status() { &b"false"[..] } else { &b""[..] };
                self.set_status(status);
                Flow::Ok
            }
            Ast::Pipe { left, right, fd0, fd1 } => self.pipe(left, right, *fd0, *fd1),
            Ast::Async(body) => self.async_cmd(body),
            Ast::Redir { redir, body } => self.redir_cmd(redir, body, exit_next),
        }
    }

    /// `Xsimple` (`simple.c:20-70`).
    fn simple(&mut self, words: &[WordExpr], redirs: &[AstRedir], exit_next: bool) -> Flow {
        let depth = self.state.frames.len();
        if self.push_redirs(redirs).is_err() {
            self.pop_frames(depth);
            return Flow::Stop;
        }
        let mut argv = match self.expand_list(words, true) {
            Ok(argv) => argv,
            Err(error) => {
                self.expand_error(&error);
                self.pop_frames(depth);
                return Flow::Stop;
            }
        };
        if argv.is_empty() {
            self.error1(b"empty argument list");
            self.pop_frames(depth);
            return Flow::Stop;
        }
        if self.state.flags.x {
            let mut line = join_words(&argv);
            line.push(b'\n');
            self.write_fd(STDERR, &line);
        }
        let flow = self.dispatch(&mut argv, exit_next);
        self.pop_frames(depth);
        if flow == Flow::Stop {
            return Flow::Stop;
        }
        if self.state.flags.e && self.state.eflag_ok && !self.true_status() {
            self.exit();
        }
        Flow::Ok
    }

    /// The donor's order: a function, then `builtin`, then the table
    /// (including `exec` and `wait`), then the exit-next
    /// shortcut, then fork and wait.
    fn dispatch(&mut self, argv: &mut [Vec<u8>], exit_next: bool) -> Flow {
        if let Some(body) = self.state.vars.function(&argv[0]).cloned() {
            let star = argv[1..].to_vec();
            return self.call_function(body, star);
        }
        let mut start = 0;
        if argv[0] == b"builtin" {
            if argv.len() == 1 {
                self.write_fd(STDERR, b"builtin: empty argument list\n");
                self.set_status(b"empty arg list");
                return Flow::Ok;
            }
            start = 1;
        }
        if let Some(hook) = self.hooks.builtin
            && let Some(flow) = hook(self, &argv[start..])
        {
            return flow;
        }
        if exit_next {
            apply_frames(&mut *self.sys, &self.state.frames);
            self.updenv();
            exec_search(&mut *self.sys, self.state, argv);
            self.exit();
        }
        self.updenv(); // necessary so changes don't go out again
        let child = Child::Exec { argv: argv.to_vec(), redirs: self.state.frames.clone() };
        match self.fork(child) {
            Ok(pid) => {
                self.state.waitpids.push(pid);
                let _ = self.wait_for(Some(pid));
            }
            Err(_) => {
                self.error(b"try again");
                return Flow::Stop;
            }
        }
        Flow::Ok
    }

    /// `exec` (`execexec`, `simple.c:96-106`): doredir the whole stack in
    /// this process, then replace it.  A failed exec only prints — the
    /// donor's `exec` returns to the next command; `Xsimple`'s exit-next
    /// path is the one that ends the shell.
    pub fn exec_builtin(&mut self, words: &[Vec<u8>]) -> Flow {
        if words.is_empty() {
            self.error1(b"empty argument list");
            return Flow::Stop;
        }
        let argv = words.to_vec();
        apply_frames(&mut *self.sys, &self.state.frames);
        self.updenv();
        exec_search(&mut *self.sys, self.state, &argv);
        Flow::Ok
    }

    /// `wait` (`execwait`, `simple.c:531-545`).
    pub fn wait_builtin(&mut self, words: &[Vec<u8>]) -> Flow {
        match words.len() {
            0 => self.wait_any(),
            1 => match parse_pid(&words[0]) {
                Some(pid) => self.wait_pid(pid),
                None => {
                    self.error1(b"Usage: wait [pid]");
                    return Flow::Stop;
                }
            },
            _ => {
                self.error1(b"Usage: wait [pid]");
                return Flow::Stop;
            }
        }
        Flow::Ok
    }

    /// `Xassign` (`exec.c:642-672`).
    fn assign(&mut self, name: &WordExpr, value: &WordExpr) -> Flow {
        let names = match self.expand_list(std::slice::from_ref(name), false) {
            Ok(names) => names,
            Err(error) => {
                self.expand_error(&error);
                return Flow::Stop;
            }
        };
        if names.len() != 1 {
            self.error1(b"variable name not singleton!");
            return Flow::Stop;
        }
        let name = deglob(&names[0]);
        let words = match self.expand_list(std::slice::from_ref(value), true) {
            Ok(words) => words,
            Err(error) => {
                self.expand_error(&error);
                return Flow::Stop;
            }
        };
        if name == b"*" {
            self.state.vars.set_n(0, words);
        } else {
            self.state.vars.set(&name, words);
        }
        Flow::Ok
    }

    /// `Xfn`/`Xdelfn` (`exec.c:898-940`).
    fn fn_cmd(&mut self, name: &WordExpr, body: Option<&Ast>) -> Flow {
        let names = match self.expand_list(std::slice::from_ref(name), true) {
            Ok(names) => names,
            Err(error) => {
                self.expand_error(&error);
                return Flow::Stop;
            }
        };
        for name in names {
            let name = deglob(&name);
            self.state.vars.define_function(&name, body.cloned());
        }
        Flow::Ok
    }

    /// Run a named shell function in this process, with `star` as `$*`.
    /// `None` when the function is not defined (`Xfn`/`Xexec` lookup).
    pub fn call_named_function(&mut self, name: &[u8], star: Vec<Vec<u8>>) -> Option<Flow> {
        let body = self.state.vars.function(name).cloned()?;
        Some(self.call_function(body, star))
    }

    /// `execfunc` (`simple.c:108-120`): the current process, `$*` saved
    /// and restored.
    fn call_function(&mut self, body: Ast, star: Vec<Vec<u8>>) -> Flow {
        let saved = self.state.vars.get_n(0);
        self.state.vars.set_n(0, star);
        let flow = self.execute(&body, false);
        self.state.vars.set_n(0, saved);
        flow
    }

    /// `Xif`/`Xifnot` (`exec.c:512-535`) and `Xwastrue` (`exec.c:507-510`):
    /// `if not` runs when the last `if (...)` was false, and a true
    /// `if`'s body leaves `ifnot` false again however its own nested
    /// `if`s ended — rcmain's `if(! ~ $#cflag 0){…}; if not if(flag i)`
    /// chain depends on it.
    fn if_cmd(&mut self, negated: bool, cond: Option<&Ast>, body: &Ast) -> Flow {
        if negated {
            if self.state.if_not { self.execute(body, false) } else { Flow::Ok }
        } else {
            let Some(cond) = cond else { return Flow::Ok };
            if self.execute(cond, false) == Flow::Stop {
                return Flow::Stop;
            }
            let truth = self.true_status();
            self.state.if_not = !truth;
            if truth {
                let flow = self.execute(body, false);
                self.state.if_not = false;
                flow
            } else {
                Flow::Ok
            }
        }
    }

    /// `Xlocal`/`Xfor`/`Xunlocal` (`exec.c:861-880`, `982-1000`).
    fn for_cmd(&mut self, name: &WordExpr, in_words: Option<&[WordExpr]>, body: &Ast) -> Flow {
        let names = match self.expand_list(std::slice::from_ref(name), false) {
            Ok(names) => names,
            Err(error) => {
                self.expand_error(&error);
                return Flow::Stop;
            }
        };
        if names.len() != 1 {
            self.error1(b"variable name must be singleton");
            return Flow::Stop;
        }
        let name = deglob(&names[0]);
        let list = match in_words {
            Some(words) => match self.expand_list(words, true) {
                Ok(list) => list,
                Err(error) => {
                    self.expand_error(&error);
                    return Flow::Stop;
                }
            },
            None => self.state.vars.get_n(0),
        };
        if list.is_empty() {
            return Flow::Ok;
        }
        self.state.locals.push(Local { name: name.clone(), outer: self.state.vars.get(&name) });
        let mut flow = Flow::Ok;
        for word in list {
            self.state.vars.set(&name, vec![word]);
            flow = self.execute(body, false);
            if flow == Flow::Stop {
                break;
            }
        }
        let local = self.state.locals.pop().expect("a local was pushed");
        self.state.vars.set(&local.name, local.outer);
        flow
    }

    /// `WHILE` (`code.c:262-272`): test, body, test again.
    fn while_cmd(&mut self, cond: &Ast, body: &Ast) -> Flow {
        loop {
            if self.execute(cond, false) == Flow::Stop {
                return Flow::Stop;
            }
            if !self.true_status() {
                return Flow::Ok;
            }
            if self.execute(body, false) == Flow::Stop {
                return Flow::Stop;
            }
        }
    }

    /// `codeswitch` (`code.c:417-466`): the first case whose patterns
    /// match runs and leaves; the case bodies do not fall through.
    fn switch(&mut self, subject: &WordExpr, cases: &[(Vec<WordExpr>, Vec<Ast>)]) -> Flow {
        let subject_words = match self.expand_list(std::slice::from_ref(subject), false) {
            Ok(words) => words,
            Err(error) => {
                self.expand_error(&error);
                return Flow::Stop;
            }
        };
        let subject = join_words(&subject_words);
        for (patterns, body) in cases {
            let mut matched = false;
            for pattern in patterns {
                let words = match self.expand_list(std::slice::from_ref(pattern), false) {
                    Ok(words) => words,
                    Err(error) => {
                        self.expand_error(&error);
                        return Flow::Stop;
                    }
                };
                if words.iter().any(|word| glob::match_pattern(&subject, word, 0)) {
                    matched = true;
                    break;
                }
            }
            if matched {
                return self.execute_sequence(body, false);
            }
        }
        Flow::Ok
    }

    /// `Xmatch` (`exec.c:573-590`): `$status` is empty or `no match`;
    /// the matcher has no file-name dot rule (`match(..., '\0')`).
    fn twiddle(&mut self, subject: &WordExpr, patterns: &[WordExpr]) -> Flow {
        let subject_words = match self.expand_list(std::slice::from_ref(subject), false) {
            Ok(words) => words,
            Err(error) => {
                self.expand_error(&error);
                return Flow::Stop;
            }
        };
        let subject = join_words(&subject_words);
        self.set_status(b"no match");
        for pattern in patterns {
            let words = match self.expand_list(std::slice::from_ref(pattern), false) {
                Ok(words) => words,
                Err(error) => {
                    self.expand_error(&error);
                    return Flow::Stop;
                }
            };
            if words.iter().any(|word| glob::match_pattern(&subject, word, 0)) {
                self.set_status(b"");
                break;
            }
        }
        Flow::Ok
    }

    // ----- redirections -----

    /// Push one frame per redirection, applying the opens here (`Xread`,
    /// `Xwrite`, `Xappend`, `Xrdwr`, `Xdup`, `Xclose`).
    fn push_redirs(&mut self, redirs: &[AstRedir]) -> Result<(), ()> {
        for redir in redirs {
            self.push_redir(redir)?;
        }
        Ok(())
    }

    fn push_redir(&mut self, redir: &AstRedir) -> Result<(), ()> {
        let to = Fd(redir.fd0);
        match redir.kind {
            RedirKind::Read => {
                let name = self.target_word(&redir.target, b"< requires file")?;
                let fd = self.open_named(&name, OpenMode::Read)?;
                self.state.frames.push(Redir::Open { from: fd, to });
            }
            RedirKind::Write => {
                let name = self.target_word(&redir.target, b"> requires file")?;
                let fd = self.create_named(&name)?;
                self.state.frames.push(Redir::Open { from: fd, to });
            }
            RedirKind::Append => {
                let name = self.target_word(&redir.target, b">> requires file")?;
                let fd = match self.sys.open(&name, OpenMode::Write) {
                    Ok(fd) => fd,
                    Err(_) => self.create_named(&name)?,
                };
                if self.sys.seek(fd, 0, 2).is_err() {
                    self.error_named(&name, b"can't seek");
                    let _ = self.sys.close(fd);
                    return Err(());
                }
                self.state.frames.push(Redir::Open { from: fd, to });
            }
            RedirKind::ReadWrite => {
                let name = self.target_word(&redir.target, b"<> requires file")?;
                let fd = self.open_named(&name, OpenMode::ReadWrite)?;
                self.state.frames.push(Redir::Open { from: fd, to });
            }
            RedirKind::Here { handle, .. } => {
                let Some(name) = self.state.heres.get(handle).cloned() else {
                    self.error1(b"<< requires file");
                    return Err(());
                };
                let fd = self.open_named(&name, OpenMode::Read)?;
                self.state.frames.push(Redir::Open { from: fd, to });
                // Xdelhere, emitted with the redirection: the donor unlinks
                // as soon as the descriptor is open, and a Plan 9 server
                // keeps the open chan alive.  ramfs does not (its rremove
                // frees the file under every open fid: a later read is
                // `file does not exist`), so the unlink waits for the
                // frame's pop — after the body read it — the one order
                // both servers honour.
                self.state.pending_heres.push((self.state.frames.len(), name));
            }
            RedirKind::Dup { close } => {
                if close {
                    self.state.frames.push(Redir::Close(to));
                } else {
                    // lex.c stores `>[fd1=fd0]`: fd0 is the source and
                    // fd1 the target, so `Xdup` emits `Dup(fd0, fd1)`.
                    self.state.frames.push(Redir::Dup { from: Fd(redir.fd0), to: Fd(redir.fd1) });
                }
            }
        }
        Ok(())
    }

    fn open_named(&mut self, name: &[u8], mode: OpenMode) -> Result<Fd, ()> {
        match self.sys.open(name, mode) {
            Ok(fd) => Ok(fd),
            Err(_) => {
                self.error_named(name, b"can't open");
                Err(())
            }
        }
    }

    fn create_named(&mut self, name: &[u8]) -> Result<Fd, ()> {
        match self.sys.create(name, OpenMode::Write, CREAT_MODE) {
            Ok(fd) => Ok(fd),
            Err(_) => {
                self.error_named(name, b"can't open");
                Err(())
            }
        }
    }

    /// Pop the frames above `depth` (`Xpopredir`, `exec.c:461-474`): an
    /// open's descriptor is closed here; a dup and a close are done — and
    /// a here file whose redirection this pop ends is unlinked
    /// (`Xdelhere`, deferred; see the Here arm above).
    fn pop_frames(&mut self, depth: usize) {
        while self.state.frames.len() > depth {
            if let Some(Redir::Open { from, .. }) = self.state.frames.pop() {
                let _ = self.sys.close(from);
            }
        }
        let mut at = 0;
        while at < self.state.pending_heres.len() {
            if self.state.pending_heres[at].0 > depth {
                let (_, name) = self.state.pending_heres.remove(at);
                let _ = self.sys.remove(&name);
            } else {
                at += 1;
            }
        }
    }

    /// `REDIR`/`DUP` (`code.c:322-360`): the frame scopes the body and
    /// is popped after it, before the next command.
    fn redir_cmd(&mut self, redir: &AstRedir, body: &Ast, exit_next: bool) -> Flow {
        let depth = self.state.frames.len();
        if self.push_redir(redir).is_err() {
            self.pop_frames(depth);
            return Flow::Stop;
        }
        let flow = self.execute(body, exit_next);
        self.pop_frames(depth);
        flow
    }

    // ----- process shapes -----

    /// Fork a child through the boundary, with the child's runner.
    fn fork(&mut self, child: Child) -> io::Result<u32> {
        let sys: &mut S = &mut *self.sys;
        let state: &mut State<V> = &mut *self.state;
        let hooks: &Hooks<S, V> = self.hooks;
        sys.fork(child, move |sys, child| run_child(sys, state, hooks, child))
    }

    /// `Xpipe` (`havefork.c:47-76`) with the right side here.
    fn pipe(&mut self, left: &Ast, right: &Ast, fd0: u32, fd1: u32) -> Flow {
        let (read, write) = match self.sys.pipe() {
            Ok(ends) => ends,
            Err(_) => {
                self.error(b"can't get pipe");
                return Flow::Stop;
            }
        };
        let mut redirs = self.state.frames.clone();
        redirs.push(Redir::Open { from: write, to: Fd(fd0) });
        let child = Child::Run { body: left.clone(), redirs, noteg: false };
        let pid = match self.fork(child) {
            Ok(pid) => pid,
            Err(_) => {
                let _ = self.sys.close(read);
                let _ = self.sys.close(write);
                self.error(b"try again");
                return Flow::Stop;
            }
        };
        self.state.waitpids.push(pid);
        let _ = self.sys.close(write);
        let depth = self.state.frames.len();
        self.state.frames.push(Redir::Open { from: read, to: Fd(fd1) });
        let flow = self.execute(right, false);
        let right_status = self.status();
        self.pop_frames(depth);
        let left_status = self.wait_for(Some(pid)).unwrap_or_default();
        if flow == Flow::Stop {
            return Flow::Stop;
        }
        self.set_status(&conc_status(&left_status, &right_status));
        Flow::Ok
    }

    /// `Xasync` (`havefork.c:9-45`): `/dev/null` on stdin, a note group
    /// of the child's own, `$apid`.
    fn async_cmd(&mut self, body: &Ast) -> Flow {
        let null = match self.sys.open(b"/dev/null", OpenMode::Read) {
            Ok(fd) => fd,
            Err(_) => {
                self.error(b"Can't open /dev/null");
                return Flow::Stop;
            }
        };
        let mut redirs = self.state.frames.clone();
        redirs.push(Redir::Open { from: null, to: STDIN });
        let child = Child::Run { body: body.clone(), redirs, noteg: true };
        match self.fork(child) {
            Ok(pid) => {
                self.state.waitpids.push(pid);
                let _ = self.sys.close(null);
                self.state.vars.set(b"apid", vec![pid.to_string().into_bytes()]);
                Flow::Ok
            }
            Err(_) => {
                let _ = self.sys.close(null);
                self.error(b"try again");
                Flow::Stop
            }
        }
    }

    /// `Xsubshell` (`havefork.c:196-214`): fork, run the body in the
    /// child, wait here.
    fn subshell(&mut self, body: &Ast) -> Flow {
        let child =
            Child::Run { body: body.clone(), redirs: self.state.frames.clone(), noteg: false };
        let pid = match self.fork(child) {
            Ok(pid) => pid,
            Err(_) => {
                self.error(b"try again");
                return Flow::Stop;
            }
        };
        self.state.waitpids.push(pid);
        let _ = self.wait_for(Some(pid));
        if self.state.flags.e && self.state.eflag_ok && !self.true_status() {
            self.exit();
        }
        Flow::Ok
    }

    /// `Xbackq` (`havefork.c:78-152`): fork, read the output, split it
    /// on `$ifs` (or the literal separator).
    fn backquote(&mut self, body: &Ast, split: Option<&[u8]>) -> io::Result<Vec<Vec<u8>>> {
        let (read, write) = self.sys.pipe()?;
        let mut redirs = self.state.frames.clone();
        redirs.push(Redir::Open { from: write, to: STDOUT });
        let child = Child::Run { body: body.clone(), redirs, noteg: false };
        let pid = self.fork(child)?;
        self.state.waitpids.push(pid);
        let _ = self.sys.close(write);
        let mut output = Vec::new();
        let mut buffer = [0u8; 512];
        loop {
            match self.sys.read(read, &mut buffer) {
                Ok(0) => break,
                Ok(count) => output.extend_from_slice(&buffer[..count]),
                Err(error) if interrupted(&error) => continue,
                Err(_) => break,
            }
        }
        let _ = self.sys.close(read);
        let _ = self.wait_for(Some(pid));
        let separators = match split {
            Some(split) => split.to_vec(),
            None => self.state.vars.get(b"ifs").into_iter().next().unwrap_or_default(),
        };
        Ok(word::split(&output, &separators))
    }

    /// `Xpipefd` (`havefork.c:154-239`): the brace runs in a child with
    /// one pipe end; `/fd/N` is the word.
    fn pipefd(&mut self, dir: PipeDir, body: &Ast) -> io::Result<Vec<u8>> {
        let (read, write) = self.sys.pipe()?;
        let (side, main) = match dir {
            PipeDir::Read => (write, read),
            PipeDir::Write => (read, write),
        };
        let target = match dir {
            PipeDir::Read => STDOUT,
            PipeDir::Write => STDIN,
        };
        let mut redirs = self.state.frames.clone();
        redirs.push(Redir::Open { from: side, to: target });
        let child = Child::Run { body: body.clone(), redirs, noteg: false };
        let pid = self.fork(child)?;
        self.state.waitpids.push(pid);
        let _ = self.sys.close(side);
        // The donor's no-op ROPEN frame keeps the descriptor open until
        // the command's frames are popped.
        self.state.frames.push(Redir::Open { from: main, to: main });
        Ok(format!("/fd/{}", main.0).into_bytes())
    }

    // ----- waiting -----

    /// `Waitfor` (`plan9.c:237-268`): wait for `pid`, or for any child
    /// when `None`; other pids' statuses are recorded and retried on
    /// `"interrupted"`.
    fn wait_for(&mut self, pid: Option<u32>) -> Option<Vec<u8>> {
        if let Some(pid) = pid {
            if !self.state.waitpids.contains(&pid) {
                return None;
            }
            if let Some(index) = self.state.recorded.iter().position(|(other, _)| *other == pid) {
                let (_, status) = self.state.recorded.remove(index);
                self.state.waitpids.retain(|other| *other != pid);
                self.set_status(&status);
                return Some(status);
            }
        }
        loop {
            match self.sys.wait() {
                Ok(Some((gone, message))) => {
                    self.state.waitpids.retain(|other| *other != gone);
                    match pid {
                        Some(pid) if gone == pid => {
                            self.set_status(&message);
                            return Some(message);
                        }
                        Some(_) => self.state.recorded.push((gone, message)),
                        None => {}
                    }
                }
                Ok(None) => return None,
                Err(error) if interrupted(&error) => continue,
                Err(_) => return None,
            }
        }
    }

    // ----- diagnostics -----

    /// `Xerror1` (`exec.c:1024-1032`) without the `errstr`.
    pub fn error1(&mut self, message: &[u8]) {
        let mut line = b"rc: ".to_vec();
        line.extend_from_slice(message);
        line.push(b'\n');
        self.write_fd(STDERR, &line);
        self.set_status(b"error");
    }

    /// `Xerror`: the message and the kernel's reason.
    pub fn error(&mut self, message: &[u8]) {
        let reason = self.sys.errstr();
        let mut line = b"rc: ".to_vec();
        line.extend_from_slice(message);
        line.extend_from_slice(b": ");
        line.extend_from_slice(&reason);
        line.push(b'\n');
        self.write_fd(STDERR, &line);
        self.set_status(b"error");
    }

    /// `pfmt(err, "%s: ", name); Xerror("can't open")`.
    pub fn error_named(&mut self, name: &[u8], message: &[u8]) {
        let reason = self.sys.errstr();
        let mut line = name.to_vec();
        line.extend_from_slice(b": ");
        line.extend_from_slice(message);
        line.extend_from_slice(b": ");
        line.extend_from_slice(&reason);
        line.push(b'\n');
        self.write_fd(STDERR, &line);
        self.set_status(b"error");
    }

    /// A trap body's run (`dotrap`, `trap.c:18-25`): the caller's
    /// redirection stack is dropped and `$*` is a copy, as the donor's
    /// new thread does.
    pub fn run_trap_body(&mut self, body: Ast, star: Vec<Vec<u8>>) -> Flow {
        self.state.frames.clear();
        self.call_function(body, star)
    }

    fn expand_error(&mut self, error: &io::Error) {
        self.error1(error.to_string().as_bytes());
    }
}

/// The lexer's echo hook (`lex.c:489-491`): `-v`/`-V` input runes
/// buffered for `eval_text` to flush through the process.
struct EchoHooks {
    bytes: std::rc::Rc<std::cell::RefCell<Vec<u8>>>,
}

impl crate::lex::Hooks for EchoHooks {
    fn echo(&mut self, c: char) {
        let mut owned = [0u8; 4];
        self.bytes.borrow_mut().extend_from_slice(c.encode_utf8(&mut owned).as_bytes());
    }
}

/// The word expander's backquote hook, unused: the interpreter runs
/// [`WordExpr::Backquote`] itself before expanding, so expansion never
/// sees one (`Xbackq` is `havefork.c`, not `exec.c`).
struct NoBackquote;
impl word::Backquote for NoBackquote {
    fn run(&mut self, _body: &Ast, _split: Option<&[u8]>) -> io::Result<Vec<Vec<u8>>> {
        Err(io::Error::other("a backquote reached the expander"))
    }
}

/// The globber's directory view over the process boundary (`Opendir`,
/// `Readdir`, `access`; `plan9.c:439-506`).
struct DirView<'a, S: Sys> {
    sys: &'a mut S,
}

impl<S: Sys> Dirs for DirView<'_, S> {
    fn read_dir(&mut self, name: &[u8]) -> Vec<Vec<u8>> {
        self.sys.read_dir(name).unwrap_or_default()
    }

    fn stat(&mut self, name: &[u8]) -> Option<bool> {
        self.sys.stat(name).ok().map(|stat| stat.is_dir())
    }
}

/// `truestatus` over a status.
pub fn true_status(status: &[u8]) -> bool {
    status.iter().all(|byte| *byte == b'0' || *byte == b'|')
}

/// `concstatus` (`exec.c:976-988`): `left|right`, cut at `NSTATUS`.
pub fn conc_status(left: &[u8], right: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(NSTATUS);
    out.extend(left.iter().take(NSTATUS));
    if out.len() < NSTATUS {
        out.push(b'|');
        out.extend(right.iter().take(NSTATUS - out.len()));
    }
    out
}

/// The words with single spaces between (`list2str`, `exec.c:544-565`).
pub fn join_words(words: &[Vec<u8>]) -> Vec<u8> {
    let mut out = Vec::new();
    for (index, word) in words.iter().enumerate() {
        if index > 0 {
            out.push(b' ');
        }
        out.extend_from_slice(word);
    }
    out
}

fn parse_pid(bytes: &[u8]) -> Option<u32> {
    std::str::from_utf8(bytes).ok()?.parse().ok()
}

fn interrupted(error: &io::Error) -> bool {
    error.kind() == io::ErrorKind::Interrupted
        || error.to_string().to_ascii_lowercase().contains("interrupt")
}

fn write_all<S: Sys>(sys: &mut S, fd: Fd, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        match sys.write(fd, bytes) {
            Ok(0) => break,
            Ok(count) => bytes = &bytes[count..],
            Err(_) => break,
        }
    }
}

/// Apply a redirection stack in source order (`doredir`, `simple.c:75-94`).
///
/// The donor's left-to-right walk assumes a later frame's source is not
/// also an earlier frame's target.  A deferred outer redirection and an
/// inner pipe can break that assumption — `{ ... } <>[5]file` with a
/// backquote whose pipe write lands on fd 5 — so a later open's source
/// is copied to a free descriptor before an earlier frame overwrites
/// it.  User-written dups keep the donor's left-to-right reading: only
/// the interpreter's own `Open` sources move.
fn apply_frames<S: Sys>(sys: &mut S, frames: &[Redir]) {
    let mut frames = frames.to_vec();
    for index in 0..frames.len() {
        let clobbered = match &frames[index] {
            Redir::Open { from, to } | Redir::Dup { from, to } if from == to => None,
            Redir::Open { to, .. } | Redir::Dup { to, .. } => Some(*to),
            Redir::Close(fd) => Some(*fd),
        };
        if let Some(clobbered) = clobbered {
            protect_open_sources(sys, &mut frames, index, clobbered);
        }
        match &frames[index] {
            Redir::Open { from, to } => {
                if from != to {
                    if sys.dup(*from, to.0 as i32).is_err() {
                        dup_failed(sys, *from, *to);
                    }
                    let _ = sys.close(*from);
                }
            }
            Redir::Dup { from, to } => {
                if sys.dup(*from, to.0 as i32).is_err() {
                    dup_failed(sys, *from, *to);
                }
            }
            Redir::Close(fd) => {
                let _ = sys.close(*fd);
            }
        }
    }
}

/// Before a frame overwrites `clobbered`, move every later open source
/// that names it.  The copy lives in a descriptor no pending frame
/// names, so it survives until its own frame runs.
fn protect_open_sources<S: Sys>(sys: &mut S, frames: &mut [Redir], index: usize, clobbered: Fd) {
    let reserved = pending_fds(frames, index);
    for frame in frames.iter_mut().skip(index + 1) {
        let Redir::Open { from, to } = *frame else {
            continue;
        };
        if from != clobbered {
            continue;
        }
        let Some(saved) = free_fd(sys, &reserved) else {
            continue;
        };
        if sys.dup(from, saved.0 as i32).is_err() {
            let _ = sys.close(saved);
            continue;
        }
        *frame = Redir::Open { from: saved, to };
    }
}

/// Every descriptor a frame from `index` on reads or writes: a saved
/// source must avoid all of them, since a target would clobber it and
/// an open's source would close it.
fn pending_fds(frames: &[Redir], index: usize) -> Vec<Fd> {
    let mut fds = Vec::new();
    for frame in &frames[index..] {
        match frame {
            Redir::Open { from, to } | Redir::Dup { from, to } => {
                fds.push(*from);
                fds.push(*to);
            }
            Redir::Close(fd) => fds.push(*fd),
        }
    }
    fds
}

/// A free descriptor away from `reserved`.  `/dev/null` at the lowest
/// free number is the probe; a reserved number is held until the next
/// open passes it.  The held descriptors were free, so closing them
/// after the probe restores them.
fn free_fd<S: Sys>(sys: &mut S, reserved: &[Fd]) -> Option<Fd> {
    let mut held = Vec::new();
    loop {
        let fd = match sys.open(b"/dev/null", OpenMode::Read) {
            Ok(fd) => fd,
            Err(_) => {
                for temporary in held {
                    let _ = sys.close(temporary);
                }
                return None;
            }
        };
        if !reserved.contains(&fd) {
            for temporary in held {
                let _ = sys.close(temporary);
            }
            return Some(fd);
        }
        held.push(fd);
    }
}

/// `dupfailed` (`simple.c:75-94`): `rc: can't dup F to T: REASON`, then
/// `Exit("error")`.
fn dup_failed<S: Sys>(sys: &mut S, from: Fd, to: Fd) -> ! {
    let reason = sys.errstr();
    let mut line = format!("rc: can't dup {} to {}: ", from.0, to.0).into_bytes();
    line.extend_from_slice(&reason);
    line.push(b'\n');
    write_all(sys, STDERR, &line);
    sys.exits(b"error")
}

/// `searchpath` (`simple.c:110-126`): a name with `/`, `#`, `./` or
/// `../` in front, or an unset `$path`, is used as written.
fn search_path<V: Vars>(vars: &V, program: &[u8]) -> Vec<Vec<u8>> {
    if program.starts_with(b"/")
        || program.starts_with(b"#")
        || program.starts_with(b"./")
        || program.starts_with(b"../")
    {
        return vec![Vec::new()];
    }
    let path = vars.get(b"path");
    if path.is_empty() { vec![Vec::new()] } else { path }
}

/// `Execute` (`plan9.c:358-407`): try each `$path` element, keep the
/// first failure as the diagnostic and answer the last as the status's
/// reason.
fn exec_search<S: Sys, V: Vars>(sys: &mut S, state: &State<V>, argv: &[Vec<u8>]) -> Vec<u8> {
    let program = &argv[0];
    let mut first: Option<Vec<u8>> = None;
    let mut last = Vec::new();
    for component in search_path(&state.vars, program) {
        let mut file = component.clone();
        if !file.is_empty() {
            file.push(b'/');
        }
        file.extend_from_slice(program);
        let error = sys.exec(&file, argv);
        let reason = error.to_string().into_bytes();
        if reason.windows(7).any(|window| window == b" allocat")
            || reason.windows(5).any(|window| window == b" full")
            || reason.windows(9).any(|window| window == b"i/o error")
        {
            first = Some(reason);
            break;
        }
        if first.is_none() {
            first = Some(reason.clone());
        }
        last = reason;
    }
    let reason = first.unwrap_or_default();
    let mut line = program.clone();
    line.extend_from_slice(b": ");
    line.extend_from_slice(&reason);
    line.push(b'\n');
    write_all(sys, STDERR, &line);
    last
}

/// The child side of a fork: `Child::Exec` applies its redirections,
/// searches `$path` and execs; `Child::Run` pushes its frames and
/// interprets the body.  Never returns — it exits or execs.
pub fn run_child<S: Sys, V: Vars>(
    sys: &mut S,
    state: &mut State<V>,
    hooks: &Hooks<S, V>,
    child: Child,
) -> ! {
    // `clearwaitpids`: a child awaits none of its parent's children.
    state.waitpids.clear();
    match child {
        Child::Exec { argv, redirs } => {
            apply_frames(sys, &redirs);
            let reason = exec_search(sys, &*state, &argv);
            let mut status = b"can't exec: ".to_vec();
            status.extend_from_slice(&reason);
            if let Some(hook) = hooks.updenv {
                hook(sys, &mut state.vars);
            }
            sys.exits(&status)
        }
        Child::Run { body, redirs, noteg } => {
            state.frames = redirs;
            if noteg {
                let _ = sys.rfork_self(RFNOTEG);
            }
            let status = {
                let mut interp = Interp { sys: &mut *sys, state: &mut *state, hooks };
                let _ = interp.execute(&body, true);
                interp.status()
            };
            if let Some(hook) = hooks.updenv {
                hook(sys, &mut state.vars);
            }
            sys.exits(&status)
        }
    }
}

#[cfg(test)]
mod tests;
