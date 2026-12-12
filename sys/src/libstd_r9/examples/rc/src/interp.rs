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
//! store (11-09's trait; 11-11's `env.rs` implements it over `/env`), so
//! a function's assignment and `cd` land in the shell, as `cpurc`'s
//! `svc_waitpath`/`svc_waitport` rely on.
//!
//! # The pipe's right side is this process
//!
//! The donor starts a pipe's right side in a thread of its own
//! (`Xpipe`, `havefork.c:47-76`) and waits in the parent thread.  A Rust
//! shell may not fork with a thread alive (D-04, Pitfall 14: a lock a
//! vanished thread held is held by nobody in the child), so the right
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
use crate::sys::{Child, Fd, NoteAction, OpenMode, Redir, STDERR, STDIN, STDOUT, Sys};
use crate::word::{self, Env, Vars};

/// `NSTATUS` (`exec.h:34`): a status is cut at this many bytes.
pub const NSTATUS: usize = 128;

/// The option letters the interpreter reads (the donor's `flag[]`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Flags {
    /// `-e`: exit on a false status after a simple command or subshell.
    pub e: bool,
    /// `-x`: print each command's words to fd 2 before running it.
    pub x: bool,
    /// `-i`: interactive; an error returns to the loop instead of exiting.
    pub i: bool,
    /// `-s`: print the status after each line.
    pub s: bool,
    /// `-v`: echo input lines.
    pub v: bool,
}

/// A function pointer a builtin table installs (11-11): it answers
/// whether it handled the command.
pub type BuiltinHook<S, V> =
    for<'a, 'b> fn(&'a mut Interp<'b, S, V>, &[Vec<u8>]) -> bool;

/// A function pointer the trap module installs (11-11): the donor's
/// `dotrap`, run after each statement while a trap is pending.
pub type DotrapHook<S, V> = for<'a, 'b> fn(&'a mut Interp<'b, S, V>);

/// What the shell hands the interpreter beyond the process and the store:
/// the modules 11-11 installs.
pub struct Hooks<S: Sys, V: Vars> {
    /// The builtin table (11-11); `exec` and `wait` are the
    /// interpreter's own.
    pub builtin: Option<BuiltinHook<S, V>>,
    /// `dotrap` (11-11).
    pub dotrap: Option<DotrapHook<S, V>>,
}

impl<S: Sys, V: Vars> Default for Hooks<S, V> {
    fn default() -> Self {
        Self { builtin: None, dotrap: None }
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
    /// set it (11-11).
    pub eflag_ok: bool,
    /// The redirection stack, in push order (`runq->redir`).
    frames: Vec<Redir>,
    /// The locals the loop and function variables shadow (`runq->local`).
    locals: Vec<Local>,
    /// `ifnot` (`exec.c:396-404`): the last `if (...)` was false.
    if_not: bool,
    /// `waitpids` (`plan9.c:660-698`): the pids this process await.
    waitpids: Vec<u32>,
    /// The statuses other pids left while a wait for one was in progress.
    recorded: Vec<(u32, Vec<u8>)>,
    /// The here files, by the parser's handle (`here.c`).
    heres: Vec<Vec<u8>>,
    /// `ntrap != 0`: `dotrap` runs after each statement.
    traps_pending: bool,
    /// `sigexit` has run (`Xexit`'s `beenhere`).
    exited: bool,
    /// A frame was pushed for a pipe-fd word and must go at the command's
    /// end.
    scratch_frames: usize,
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
            traps_pending: false,
            exited: false,
            scratch_frames: 0,
        }
    }

    /// The here files the parser collected, by handle (`here.rs`).
    pub fn set_heres(&mut self, names: Vec<Vec<u8>>) {
        self.heres = names;
    }

    /// Whether a trap is pending (`ntrap != 0`).
    pub fn set_traps_pending(&mut self, pending: bool) {
        self.traps_pending = pending;
    }
}

/// Whether a statement's error ended the run (`Stop`) or it went on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Flow {
    Ok,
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

    /// Run every line (`Xrdcmds`'s loop), then exit with `$status` — the
    /// donor's bootstrap ends in `exit`.
    pub fn run(&mut self, lines: &[Vec<Ast>]) -> ! {
        self.run_lines(lines);
        self.exit()
    }

    /// Run every line, returning when the input is done or a statement
    /// stopped the run (an error, or `-e`).
    pub fn run_lines(&mut self, lines: &[Vec<Ast>]) {
        for line in lines {
            let flow = self.execute_sequence(line, false);
            if flow == Flow::Stop && !self.state.iflag {
                return;
            }
        }
    }

    /// A dot script's body (`execdot`, `simple.c:363-444`): `$0` is
    /// `zero`, `$*` is `star`, both restored after.
    pub fn run_script(&mut self, body: &[Ast], star: Vec<Vec<u8>>, zero: Vec<u8>) -> Flow {
        let saved_star = self.state.vars.get_n(0);
        let saved_zero = self.state.vars.get(b"0");
        self.state.vars.set_n(0, star);
        self.state.vars.set(b"0", vec![zero]);
        let flow = self.execute_sequence(body, false);
        self.state.vars.set_n(0, saved_star);
        self.state.vars.set(b"0", saved_zero);
        flow
    }

    /// `Xexit` (`exec.c:348-369`): run `sigexit` once when defined, then
    /// `exits(2)` with `$status`.
    pub fn exit(&mut self) -> ! {
        if self.state.mypid == self.sys.getpid() && !self.state.exited {
            if let Some(body) = self.state.vars.function(b"sigexit").cloned() {
                self.state.exited = true;
                let star = self.state.vars.get_n(0);
                self.state.frames.clear();
                let _ = self.call_function(body, star);
            }
        }
        let status = self.status();
        self.sys.exits(&status)
    }

    /// `wait` with no argument (`execwait`, `simple.c:531-545`): drain
    /// every child that has gone; `$status` is not changed by the pids it
    /// was not waiting for (`Waitfor(-1, 0)`).
    pub fn wait_any(&mut self) {
        while self.wait_for(None).is_some() {}
    }

    /// `wait PID` (`execwait`): wait for `pid` if this process forked it;
    /// other pids' statuses are recorded for their own wait.
    pub fn wait_pid(&mut self, pid: u32) {
        let _ = pid;
        unimplemented!("wait")
    }

    fn execute_sequence(&mut self, cmds: &[Ast], exit_next: bool) -> Flow {
        let _ = (cmds, exit_next);
        unimplemented!("the statement engine")
    }

    fn wait_for(&mut self, pid: Option<u32>) -> Option<Vec<u8>> {
        let _ = pid;
        unimplemented!("wait")
    }

    fn execute(&mut self, cmd: &Ast, exit_next: bool) -> Flow {
        let _ = (cmd, exit_next);
        unimplemented!("the statement engine")
    }

    fn call_function(&mut self, body: Ast, star: Vec<Vec<u8>>) -> Flow {
        let _ = (body, star);
        unimplemented!("a function call")
    }

    fn set_local(&mut self, name: &[u8], words: Vec<Vec<u8>>) {
        let _ = (name, words);
        unimplemented!("a local")
    }

    fn map_fd(&self, fd: Fd) -> Fd {
        let _ = fd;
        unimplemented!("mapfd")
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

/// The child side of a fork: `Child::Exec` applies its redirections,
/// searches `$path` and execs; `Child::Run` pushes its frames and
/// interprets the body.  Never returns — it exits or execs.
pub fn run_child<S: Sys, V: Vars>(
    sys: &mut S,
    state: &mut State<V>,
    hooks: &Hooks<S, V>,
    child: Child,
) -> ! {
    let _ = (sys, state, hooks, child);
    unimplemented!("the fork child")
}

#[cfg(test)]
mod tests;
