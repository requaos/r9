---
phase: 11-stage-p2-track-p-base-cli
plan: 10
subsystem: rc (the shell)
tags: [rc, interpreter, sys-trait, fork, exec, wait, redirections, pipes]
requires:
  - 11-07 (the lexer and tokens)
  - 11-08 (the AST and parser)
  - 11-09 (expansion, glob and here documents)
provides:
  - "rc::sys — the process boundary (`pub trait Sys`, `Child` as data, `Redir`, `Fd`, `Stat`, `NoteAction`)"
  - "rc::interp — the statement engine, redirection stack, pipes, async, subshell, backquote and pipefd"
  - "rc's r9 shell (`main.rs`): fork + CommandExt::exec + os::r9::wait, never Command spawn"
  - "tests/oracle/exec.tsv — the process rows plan9port checks"
affects:
  - 11-11 (builtins, the raw /env store, startup and traps build on `Interp`/`State`/`Hooks`)
  - 11-12 (the swap and the live cpurc/rcmain ladder run this shell)
tech-stack:
  added: []
  patterns:
    - "pure core over an injected `Sys`; every fork is a recorded `Child` description"
    - "the core owns the language, the shell owns the process: `Sys::fork` carries the core's runner into the child"
    - "single-threaded pipe: the right side runs in the current process (D-04)"
key-files:
  created:
    - sys/src/libstd_r9/examples/rc/src/sys.rs
    - sys/src/libstd_r9/examples/rc/src/interp.rs
    - sys/src/libstd_r9/examples/rc/src/interp/tests.rs
    - sys/src/libstd_r9/examples/rc/src/main.rs
    - sys/src/libstd_r9/examples/rc/tests/oracle/exec.tsv
    - .planning/phases/11-stage-p2-track-p-base-cli/11-10-RED.log
  modified:
    - sys/src/libstd_r9/examples/rc/src/lib.rs
    - sys/src/libstd_r9/examples/rc/src/ast.rs
decisions:
  - "`Sys::fork(child, run)` — the child's work is the core's, because a `Child::Run` body needs the interpreter's `Vars` and the shell has none; `Child` stays data."
  - "`Child::Run { body, redirs, noteg }` — the donor's child-side redirection stack and `RFNOTEG` are data the shell applies."
  - "`dup` is the kernel's `#d/N` device: there is no public dup2 in the std."
  - "the pipe's right side runs in the current process; no thread exists at any fork."
metrics:
  duration: "one session (2026-12-12)"
  completed: 2026-12-12
  tasks: 3
  commits: 4
  plan_head_before: fdd1c4c95f6b7841824df81de413b2e23e15f208
  plan_head_after: 79b6b095bcf70d7fd05e6b2f221f4eb86b674abf
actuals:
  tokens: 29000
  tasks: 3
  commits: 4
status: complete
---

# Phase 11 Plan 10: rc's `Sys` trait, interpreter and r9 shell Summary

`rc` runs statements: a sequence, assignments, functions defined and
removed, `if`/`if not`, both `for` forms, `while`, `switch`, `~` without
the dot rule, `&&`/`||`/`!`, in-process function calls with `$*` saved
and restored, a redirection stack applied where the command execs, pipes,
`&`, `@`, backquotes and `<{cmd}`/`>{cmd}` — every fork a recorded `Child`
description over `pub trait Sys`, with a thin r9 shell that is fork +
`CommandExt::exec` + `os::r9::wait` and nothing else.

## What was built

| file | the donor | what it is |
|---|---|---|
| `sys.rs` | `plan9.c`/`unix.c`'s half | the process boundary: `open`, `create`, `close`, `read`, `write`, `seek`, `dup`, `pipe`, `remove`, `chdir`, `fork`, `exec`, `wait`, `rfork_self`, `getpid`, `fd2path`, `env_list/get/set/remove`, `stat`, `read_dir`, `on_note`, `exits`, `errstr`; `Fd`, `OpenMode`, `Stat`, `NoteAction`, `Redir`, `Child` as data, `Exit` for the mock's harness |
| `interp.rs` | `exec.c`, `simple.c`, `havefork.c` | `Interp`/`State`/`Hooks`: the statement engine, word expansion over 11-09's `Vars`, the redirection stack, the process shapes, wait bookkeeping, `-e`/`-x`, `dotrap` |
| `main.rs` | `plan9.c`'s system calls | the r9 shell: `std::fs`, `std::os::r9`, `CommandExt::exec`, raw `/env`, the command stream one byte at a time |
| `tests/oracle/exec.tsv` | — | 14 process rows plan9port checks (79 rows total with 11-07…11-09's) |

## The boundary's method-to-donor map

| `Sys` | the donor | notes |
|---|---|---|
| `open`/`create` | `open`/`Creat` (`plan9.c:587-590`) | create is `create(name, OWRITE, 0666)`; the kernel's create empties an existing file |
| `close`/`read`/`write`/`seek` | `close`/`read`/`write`/`seek` | `seek(fd, 0, 2)` is `Xappend`'s end seek |
| `dup` | `Dup` (`simple.c:75-94`) | the no-public-dup2 deviation below |
| `pipe` | `pipe(2)` (`Xpipe`) | `std::io::pipe` |
| `remove` | `Unlink` (`Xdelhere`) | |
| `chdir` | `dochdir` sans `/dev/wdir` | `set_current_dir`, as the plan says |
| `fork` | `fork()` = `rfork(RFPROC\|RFFDG\|RFREND)` | `std::os::r9::fork` is that word |
| `exec` | `exec(file, argv+1)` (`Execute`) | `Command::new(path).args(argv[1..]).exec()` |
| `wait` | `await(2)` (`Waitfor`) | `std::os::r9::wait`, the process's own children only |
| `rfork_self` | `rfork(RFNOTEG)` in `Xasync`'s child | `std::os::r9::rfork_self` |
| `getpid` | `getpid` | `process::id()` |
| `fd2path` | `fd2path` (`Isatty`) | no public seam — `Unsupported` (11-11 records) |
| `env_list/get/set/remove` | `Vinit`/`addenv` | raw `/env` files (`std::fs`), never `std::env`'s variables |
| `stat`/`read_dir` | `Opendir`/`access` (`plan9.c:439-506`) | `std::fs::metadata`/`read_dir` |
| `on_note` | `notify(2)` (`Trapinit`) | `std::os::r9::note::on_note` through a static adapter |
| `exits` | `exits(2)` (`Exit`) | `std::os::r9::exit`; the mock raises `Exit` |
| `errstr` | `errstr(2)` (`%r`) | `io::Error::last_os_error` |

## The pipe's right side is this process

The donor starts a pipe's right side in a thread of its own (`Xpipe`,
`havefork.c:47-76`).  A Rust shell may not fork with a thread alive
(D-04, Pitfall 14), so `Interp::pipe` forks the left into a `Child::Run`
child, **runs the right in the current process** with its end pushed on
`fd1`, then waits for the left and sets `$status` to `left|right`
(`Xpipewait`, `exec.c:920-947`).  The observable contract is the
donor's: the right side's assignments and `cd` land in the shell, the
left's messages concatenate, and no thread exists at any fork.  Pinned by
`a_pipe_left_forks_and_the_right_runs_here` (two forks, the parent's write
end closed, `|` for two empty statuses).

## Async flags and the child's frames

`Xasync`'s `rfork(RFFDG|RFPROC|RFNOTEG)` is `std::os::r9::fork`
(`RFPROC|RFFDG|RFREND`) plus `rfork_self(RFNOTEG)` in the child — the
kernel's non-`RFPROC` arm applies `RFNOTEG` to the caller, so the end
state is the same and the child is single-threaded.  `Child::Run`
carries `noteg` as data, and the core sets it in the child.  The parent
opens `/dev/null` and pushes it on stdin for the child, sets `$apid` and
goes on; the child clears the wait-pid table (`clearwaitpids`).

`Child::Run` also carries the frames the child starts with: the donor's
`start()` sets `startredir = runq->redir` and `Xpipe`/`Xbackq`/`Xpipefd`
push one more `ROPEN` after it.  Those frames are data here, applied by
the child's own first exec (`doredir`) and closed by its pops.

## Control flow, function to function

| donor | here |
|---|---|
| `Xassign` (`exec.c:642-672`) | `Ast::Assign` expands, globs the value and sets it (with `set_n` for `$*`) |
| `Xfn`/`Xdelfn` (`exec.c:898-940`) | `Ast::Fn` globs the names, defines with the body or removes |
| `Xif`/`Xifnot` (`exec.c:512-535`) | `Ast::If`: `ifnot` is the last `if`'s falseness; `if not` runs on it |
| `Xfor`/`Xlocal`/`Xunlocal` | `Ast::For`: the loop variable is saved, set per word (a globbed list or `$*`), restored |
| `WHILE` (`code.c:262-272`) | `Ast::While`: test, body, test again |
| `codeswitch` (`code.c:417-466`) | `Ast::Switch`: the first matching case runs and leaves; no fall-through |
| `Xmatch` (`exec.c:573-590`) | `Ast::Match`: subject joined by spaces, patterns expanded (not globbed), `match_pattern(.., 0)` — no dot rule |
| `Xbang` (`exec.c:306-309`) | `Ast::Not` sets `false` or empty |
| `ANDAND`/`OROR` (`code.c:157-176`) | `Ast::And`/`Or` short-circuit on `truestatus` |
| `execfunc` (`simple.c:108-120`) | a function call runs here; `$*` saved through `get_n(0)`/`set_n(0, ..)` and restored |
| `Xsimple` (`simple.c:20-70`) | a simple command: glob, `-x`, function, `builtin`, table, exit-next, fork+wait |
| `exitnext` (`simple.c:12-19`) | a command that is last in a child's body (through braces/parens, and/or's right side) execs in place; `Xexit` follows a failure |
| `Execute`/`searchpath` (`plan9.c:358-407`, `simple.c:110-126`) | `/`, `#`, `./`, `../` as written; else `$path` elements; the first failure is the diagnostic, the last is `can't exec`'s reason |
| `Xexit` (`exec.c:348-369`) | `Interp::exit`: `sigexit` once when defined, then `exits($status)` |
| `dotrap` (`exec.c:220-222`) | a hook run after each statement while `ntrap != 0` |
| `execdot`'s `$0`/`$*` (`simple.c:363-444`) | `run_script(body, star, zero)` scopes both and restores |

## Redirections

`push_redir` opens at expansion time (`<`, `>`, `>>`, `<>`, `<<`) and
pushes `Redir::Open { from, to }`; `>[n=m]` pushes `Dup`, `>[n=]` pushes
`Close`.  `apply_frames` walks the stack in source order (reverse push
order) — `dup`, `close(from)` after an open, the bare dup, the close — and
a failed dup is fatal with the donor's `rc: can't dup F to T: REASON` and
status `error`.  `pop_frames` closes an open's descriptor when its scope
ends.  A here file is unlinked as its redirection runs (`Xdelhere`).  All
pinned in `redirections_apply_in_source_order`, `a_dup_failure_is_fatal`,
`a_redirection_scope_is_restored_after_its_command` and
`a_here_file_is_removed_when_its_redirection_runs`.

## Source gates (baselines: the files are new, all zero)

```
$ grep -v '^[[:space:]]*//' src/main.rs | grep -c 'Command::spawn'                       # 0
$ grep -v '^[[:space:]]*//' src/*.rs   | grep -c 'Child::wait'                           # 0
$ grep -v '^[[:space:]]*//' src/main.rs | grep -cE 'std::env::(vars|var|var_os|set_var|remove_var|args)\b'  # 0
$ grep -v '^[[:space:]]*//' src/*.rs   | grep -c 'std::thread'                           # 0
```

`std::env::args_os` and `std::env::set_current_dir` are the two std::env
calls the shell makes; neither names a variable, and both are outside the
gate's expression.

## The oracle rows

`tests/oracle/exec.tsv`, run by `tests/oracle/run.sh` through
plan9port's rc (79 rows in all, 65 before this plan):

| script | stdout | exit |
|---|---|---|
| `echo hi \| cat` | `hi` | 0 |
| `echo a \| cat; echo $status` | `a` / `\|` | 0 |
| `true && echo yes` | `yes` | 0 |
| `false \|\| echo yes` | `yes` | 0 |
| `! ~ a a; echo $status` | `false` | 0 |
| `if(! ~ a a) echo no; if not echo yes` | `yes` | 0 |
| `x=1; @ { x=2 }; echo $x` | `1` | 0 |
| `sleep 0 & echo $#apid; wait` | `1` | 0 |
| `echo err >[1=2]; echo done` | `done` (stderr `err`) | 0 |
| ``x=`{echo a b}; echo $#x $x(1)`` | `2 a` | 0 |
| `exec echo done` | `done` | 0 |
| `fn f { echo hi }; f` | `hi` | 0 |
| `for(i in a b) echo $i` | `a` / `b` | 0 |
| `switch(b){case a; echo no; case *; echo def}` | `def` | 0 |

`<>` has no row: plan9port's rc rejects it (`token ';': syntax error`),
so the `<>` open is host-pinned only.  The wait-pid table, `/fd/N`'s
descriptor lifetime and `RFNOTEG` are host-pinned too (plan9port has no
observable for them).

## Deviations from the plan

1. **`Sys::fork` takes the core's child runner** —
   `fn fork(&mut self, child: Child, run: impl FnOnce(&mut Self, Child))`.
   The plan's `fork(child) -> pid` cannot run a `Child::Run` body: the
   body needs the interpreter's `Vars`, frames and functions, and the
   shell has none of them (they are the core's).  So the shell owns the
   fork and calls the core's runner in the child; the mock records
   `child` and never calls it.  `Child` stays data, and the language
   stays in the core — the seam the plan's own "the core owns the
   language, the shell owns the process" requires.
2. **`Child::Run { body, redirs, noteg }`, not `Run(Ast)`** — the
   donor's child-side redirection stack (`start`'s `startredir`, plus
   `Xpipe`/`Xbackq`/`Xpipefd`'s pushed `ROPEN`) and `RFNOTEG` are data
   the shell applies; without them a pipe's child would keep its write
   end open and a backquote would never see end of file.
3. **`dup` is the kernel's `#d/N` dup device.**  There is no public
   dup2 in `std` (`std::os::fd` has `try_clone` only; the floor's
   `raw::dup` is `pub(crate)`).  `R9Sys::dup` closes the target, then
   opens `#d/N` — a second descriptor on N's channel, at the lowest free
   number — until the open lands on the target, closing the temporaries
   below it.  It is the kernel's dup, not a lookalike; a public
   `os::r9::dup` would be cheaper (recorded for the owner, 11-11/11-12).
4. **`fd2path` answers `Unsupported`** — no public seam exists either;
   the core uses it only for 11-11's `Isatty`, and the interactive
   prompt is not a gate (A8).
5. **An exec'd child's `argv[0]` is the resolved path**, where the donor
   passes the command word: `Command::new(program)` sets argv[0] to the
   program and there is no `arg0` seam.  No staged program prints
   `argv[0]`.
6. **`x=y cmd` is permanent, not scoped** — 11-08's parser emits
   `Brace([Assign, body])`, where the donor uses `Xlocal` and pops the
   assignment after the command.  Inherited from the AST (not this
   plan's file); `cpurc` does not use the form; recorded for 11-11/11-12.
7. **`Updenv` is not called before an exec**: rc's variables live in the
   process (the fork carries them), and exporting them to `/env` before
   an exec is 11-11's `env.rs`.  11-10's `env_*` are implemented over
   raw `/env` files.
8. **`eflag_ok` starts active**; the donor's is 0 until the first
   `eval`/`.` — 11-11's startup sets it as the donor does.
9. **`hisfault` (`file:line`) is not printed** in diagnostics; 11-11's
   `.` and startup own the file/line frames.
10. **`ast.rs`'s `Cow` import is gated to `#[cfg(test)]`** — a
    pre-existing warning that the crate's first r9 build surfaced.

## Found and recorded, not fixed

- The `dup` seam gap (deviation 3) and the missing `fd2path` seam
  (deviation 4) — the std's D-03 set does not include them.
- The prefix-assignment scope (deviation 6) — 11-08's AST shape.
- `Execute`'s diagnostics do not carry `file:line` (deviation 9).

## Known stubs

| stub | file | why it is safe now | resolved by |
|---|---|---|---|
| `fd2path` returns `Unsupported` | `main.rs` | the only core user is 11-11's `Isatty`; no non-interactive gate prompts | 11-11 (or a new std seam) |
| the variables are in memory, `/env` is not written before exec | `main.rs`'s `Store` | 11-10's `-c` runs in one process; children get the fork's copy | 11-11 (`env.rs`, `Updenv`) |
| builtins are the interpreter's `exec`/`wait` plus 11-11's hook | `interp.rs` | the shell has no other builtin until 11-11 | 11-11 (`builtins.rs`) |
| `dotrap` is a hook with no trap state | `interp.rs` | traps are 11-11's; the hook is called when pending | 11-11 (`trap.rs`) |

## Verification

| command | result |
|---|---|
| `nix develop -c cargo test --lib` (rc) | 166 passed, 0 failed (36 are this plan's) |
| `nix develop -c sh tests/oracle/run.sh` | 79 rows checked, 79 passed, 0 failed |
| `nix develop -c cargo xtask std --arch aarch64 --program rc` | `target/std/aarch64/rc.elf` (677,648 bytes) |
| the four source gates | 0, 0, 0, 0 |
| `nix develop -c cargo test -p xtask` | rc=0 (8 test targets) |
| `nix develop -c cargo xtask test-user` | rc=0 |
| `nix develop -c cargo xtask check` | rc=0 |
| `nix develop -c cargo fmt -- --check` (rc crate) | clean; the root's pre-existing drift names no rc file |

The RED capture is `11-10-RED.log`: 128 earlier pins pass, all 36 of this
plan's fail against the skeleton.

## Threat surface

No surface beyond the plan's `<threat_model>`: T-11-30 (the stack in
source order, a failed dup fatal) and T-11-32 (`$status`/`$apid`, the
any-child table) are pinned; T-11-31 is the `std::thread` gate and the
pipe equivalence above; T-11-33 is `can't exec`'s two lines, pinned.
No registry dependency was added (T-11-SC).

## Self-Check: PASSED

- `sys.rs`, `interp.rs`, `interp/tests.rs`, `main.rs`, `tests/oracle/exec.tsv`,
  `11-10-RED.log` and this summary exist.
- Commits `77d5626d` (RED), `427f52b2` (Sys + engine), `1566b2b6`
  (redirections/process shapes) and `79b6b095` (the r9 shell) are
  ancestors of HEAD.
