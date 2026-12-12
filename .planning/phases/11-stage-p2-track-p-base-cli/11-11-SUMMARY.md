---
phase: 11-stage-p2-track-p-base-cli
plan: 11
subsystem: rc (the shell)
tags: [rc, builtins, env, fn#, traps, notes, startup, rcmain, rcr, smoke]
requires:
  - 11-06 (mount staged on chain, cpu and bootfs; the drivers' mount leg)
  - 11-10 (the Sys trait, the interpreter and the r9 shell)
provides:
  - "builtins.rs — the donor's eleven builtins and the builtin prefix, as one table"
  - "env.rs — the raw /env store (Env/Vars), Vinit, addenv, Updenv"
  - "trap.rs — the atomics-only note handler and dotrap"
  - "startup.rs — the flags and usage, $pid/$cflag/$rcname, loadboot, Isatty and the interactive loop"
  - "the completed r9 shell (main.rs): Vinit, the hooks, the rcmain bootstrap"
  - "/amd64/bin/rcr and /arm64/bin/rcr — the drop-in rc, same artifact as the swap's /bin/rc"
affects:
  - 11-12 (the swap stages /bin/rc from the same rc.elf and proves rcmain at the prompt)
  - 11-13 (the final matrix runs these rcr/rcmain legs and the golden gate)
tech-stack:
  added: []
  patterns:
    - "the donor's eleven builtins are one Option<Flow> hook; exec and wait stay the interpreter's methods behind it"
    - "Env is the read-only view expansion sees; Vars is the one writable store; env.rs implements both over /env files"
    - "the note handler records into a fixed atomic buffer and always answers Continue; dotrap acts on the main loop (T-11-34)"
    - "Updenv is a Hooks::updenv function pointer, called before every exec and at exit"
    - "Isatty = fd2path's console name test, falling back to Sys::is_terminal (std::io::IsTerminal) where r9 has no fd2path"
key-files:
  created:
    - sys/src/libstd_r9/examples/rc/src/builtins.rs
    - sys/src/libstd_r9/examples/rc/src/builtins/tests.rs
    - sys/src/libstd_r9/examples/rc/src/env.rs
    - sys/src/libstd_r9/examples/rc/src/env/tests.rs
    - sys/src/libstd_r9/examples/rc/src/trap.rs
    - sys/src/libstd_r9/examples/rc/src/trap/tests.rs
    - sys/src/libstd_r9/examples/rc/src/startup.rs
    - sys/src/libstd_r9/examples/rc/src/startup/tests.rs
    - sys/src/libstd_r9/examples/rc/src/harness.rs
    - .planning/phases/11-stage-p2-track-p-base-cli/11-11-RED.log
    - .planning/phases/11-stage-p2-track-p-base-cli/11-11-GATE.log
  modified:
    - sys/src/libstd_r9/examples/rc/src/interp.rs
    - sys/src/libstd_r9/examples/rc/src/interp/tests.rs
    - sys/src/libstd_r9/examples/rc/src/lib.rs
    - sys/src/libstd_r9/examples/rc/src/main.rs
    - sys/src/libstd_r9/examples/rc/src/sys.rs
    - xtask/manifests/amd64/chain.toml
    - xtask/manifests/amd64/suite.toml
    - xtask/manifests/arm64/bootfs.toml
    - xtask/manifests/arm64/suite.toml
    - gates/aarch64/smoke-r9.expect
    - gates/x86_64/smoke-r9.expect
decisions:
  - "The eleven builtins are one Option<Flow> table; exec and wait are Interp methods the table delegates to, so `builtin exec` and `builtin wait` bypass functions exactly as the donor's Xsimple does."
  - "The dotrap hook returns Flow: sigint/sigquit with no function is Stop, which run_lines treats as an interactive re-loop and a script end — the donor's Xreturn."
  - "An unknown note is recorded by the handler and printed/ended by dotrap with the note as $status — the recorded Continue-vs-NDFLT deviation."
  - "Updenv is a function-pointer hook on Hooks, because Vars is the pure store and Sys is the process; the call sites are the donor's."
  - "Isatty consults fd2path's console names first and falls back to std::io::IsTerminal through Sys::is_terminal; no new std overlay seam was added (11-10 recorded fd2path as Unsupported)."
  - "RFNOTEG was corrected from 0x4 (RFFDG's bit) to the kernel's 0x8, and the rest of rfork's letters got their port/src/rfork.rs numbers."
  - "rcmain's `fn sigexit` removes the function (syn.y:72, Xdelfn); the gate asserts whatis's not-found and proves rcmain positively with whatis prompt."
metrics:
  duration: "one session (2026-12-12)"
  completed: 2026-12-12
  tasks: 3
  commits: 5
  plan_head_before: e299ae96a31318dc3e7d99fb5b5d77e803ac3ee4
  plan_head_after: 234647acb1ea1a3a48f60b66a9aa7cc297faeb61
actuals:
  tokens: 85912
  tasks: 3
  commits: 5
status: complete
---

# Phase 11 Plan 11: rc's builtins, raw `/env`, startup, traps and the `rcr` drop-in Summary

`rc` is a working shell: the donor's eleven builtins with their exact
words and statuses, variables that are `/env` files byte for byte, the
donor's flags/usage/`loadboot`/`Isatty`, a note handler that only records
and a `dotrap` that acts, and the unmodified `/rc/lib/rcmain` running
under it as `/bin/rcr` on the aarch64 image — `-c`, the `% ` prompt, `$x`
from `/env`, `whatis` and `exit` all proven on the wire, twice.

## The builtin matrix (builtins.rs; plan9.c and simple.c)

| builtin | the donor's words and status | notes |
|---|---|---|
| `cd [dir]` | `Usage: cd [directory]` (status stays `can't cd`); `Can't cd DIR: REASON`; success `$status=""`; a resolved non-`.`/non-empty `$cdpath` component prints `DIR\n` | no arg takes `$home`, `Can't cd -- $home empty`; a leading `/` skips `$cdpath`; `/dev/wdir` is written only when it opens |
| `whatis name...` | `rc: Usage: whatis name ...` (`error`); `name=value`, `name=(v1 v2)` with `%q`; `fn name SOURCE`; `builtin name`; the first executable on `$path`; `NAME: not found` (`not found`) | a variable and a function both print; a function suppresses the executable search |
| `eval cmd...` | `rc: Usage: eval cmd ...` (`error`); joins the words with spaces and runs the text | `eflagok=1` before the text |
| `exec cmd...` | `rc: empty argument list` (`error`); the redirections then `Execute` in this process | `exec` and `wait` are Interp methods behind the one table |
| `exit [status]` | `Usage: exit [status]\nExiting anyway\n` on 3+ words; 2 sets the status; 1 keeps it; then `Xexit` | `sigexit` once |
| `shift [n]` | `Usage: shift [n]` (`shift usage`) on 3+; default 1; `atoi`; status `""` | negative n empties `$*` as the donor's loop does |
| `wait [pid]` | `rc: Usage: wait [pid]` (`error`); no pid waits for any | `Waitfor(-1,0)` never sets `$status` |
| `. [-i] file [args]` | `rc: Usage: . [-i] file [arg ...]`; `<file>: ` then `rc: .: can't open: REASON` (`error`) | searches `$path`; `$0`/`$*` scoped; `-i` enters the interactive loop |
| `finit` | `rc: can't open /env: REASON` if the directory fails | runs every non-empty `/env/fn#` entry as rc code |
| `flag [letter] [+-]` | test: `""` or `flag not set`; set/clear; else `rc: Usage: flag [letter] [+-]` (`error`) | reads/writes `Flags::letter` |
| `rfork [nNeEsfFm]` | no arg `RFENVG\|RFNAMEG\|RFNOTEG`; `Usage: rfork [fnesFNEm]` (`rfork usage`); failure `rc: rfork failed` (`rfork failed`); **`m`**: `rc: rfork m: RFNOMNT is not implemented this era`, no syscall | letters map to `port/src/rfork.rs`'s bits |

`builtin cmd ...` bypasses a function and re-dispatches into the same
table (`simple.c:39-53`), including `builtin exec`/`builtin wait`.

## The environment, byte for byte (env.rs; plan9.c)

- `Vinit`: `/env` as files; each value split on NUL with the trailing
  terminator dropped and interior empty words kept; `fn#` entries and
  zero-length files skipped; the loaded entries start unchanged.
- `addenv`: a changed variable is its words, each followed by a NUL
  (`a\0b c\0`); an empty list writes an empty file.  A changed function
  is `fn <quoted name> <source>\n` under `fn#<name>`.  A removed variable's
  file is removed; a removed function leaves an empty `fn#` file (the
  donor's `Creat` with nothing written).
- `Updenv` runs before every exec (the fork path, the in-place
  `exitnext`, the `exec` builtin) and at exit (after `sigexit`), and in a
  child before `exits(2)`; pinned by timeline order.
- Names containing NUL or `/` are never written (T-11-35's guard);
  every write goes through `Sys::env_*` over `std::fs`, never `std::env`.

## Startup (startup.rs, main.rs; exec.c)

| the donor | here |
|---|---|
| `ARGBEGIN` letters `d e i l p r s v x I V`, `c`/`m` with `EARGF`, repeats and strangers are the usage | `startup::parse` — clusters, attached values, `--`, the exact `Usage: rc [-srdiIlxepvV] [-c arg] [-m command] [file [arg ...]]`, `bad flags` |
| `argv0` default `rc`; a leading `-` forces `-l` | same |
| `-I` clears `-i`; else no operands + `Isatty(0)` forces `-i` | same; `Isatty` is `fd2path`'s `#c/cons`/`/dev/cons` test, falling back to `Sys::is_terminal` (`std::io::IsTerminal`) — the recorded choice in place of a new std seam |
| `$pid`, `$cflag`, `$rcname` | `startup::set_startup_vars`; `$cflag` is an empty list without `-c` |
| `loadboot` = `* = $*; . <rcmain> $*; exit` | `startup::loadboot`; `-m` replaces rcmain, `-c` still loads it (rcmain evals `$cflag`) |
| `start(…); push operands; loop` with `dotrap` per opcode | `main` sets `$*` to the operands, installs the hooks, `eval_text(loadboot)`, then `exit` |
| `-r` prints an opcode trace; `-s` prints a false status per line; `-v`/`-V` echo | `-r`: one `ast::print` line per executed statement; `-s`: `status=…`; `-v`/`-V`: the lexer's echo hook |

## Traps (trap.rs; trap.c, plan9.c's notifyf)

| Signame | syssigname |
|---|---|
| `sigexit`, `sighup`, `sigint`, `sigquit`, `sigalrm`, `sigkill`, `sigfpe`, `sigterm` | `exit`, `hangup`, `interrupt`, `quit`, `alarm`, `kill`, `sys: fp: `, `term` |

The handler copies the note into a fixed 128-byte atomic buffer with a
sequence, sets `interrupted` for anything not `sys: `-prefixed,
increments `trap[i]`/`ntrap` except a repeat `interrupt` while one is
pending, sets the abort at 32, and **always answers Continue** — it never
prints or allocates (T-11-34).  `dotrap` runs after every statement: the
abort prints `rc: Too many traps (trap NOTE), aborting` and exits
`aborting`; an unknown note prints `rc: note: NOTE` and exits with the
note as `$status`; a known note runs `Signame[i]` with `$*` copied and the
frames cleared; `sigint`/`sigquit` with no function return `Stop`
(interactive re-loop, script end); anything else exits.  `Xexit` runs
`sigexit` once.

## The `rcr` drop-in (manifests, drivers)

| image | path | from | replaces |
|---|---|---|---|
| chain | `/amd64/bin/rcr` | `target/std/x86_64/rc.elf` | none |
| bootfs | `/arm64/bin/rcr` | `target/std/aarch64/rc.elf` | none |

One artifact, one build: `image::std_programs` derives `rc` from the
`from` path and dedupes; there is no `examples/rcr` and no
`--program rcr`.  Both generated `suite.toml` files carry the entry
(`cargo xtask std-upstream-manifest`); the diff is those two entries and
nothing else.  The reference runs report `r9-built:` for both; chain's
exit 1 is the standing venue additions (`hipconfig`, `ramfs`) and there
is no removed or changed line; bootfs is exit 0.

The two smoke stages, after DEL, with `x=ok` typed first (the outer rc
exports it to `/env` before the next exec):

- `rcr -c 'echo rcr-cflag-$x'` → `rcr-cflag-ok` and the outer prompt —
  rcmain's `$cflag` branch ran and the `-c` shell exited;
- `/bin/rcr` → its `% ` prompt, `echo rcr-prompt-$x` →
  `rcr-prompt-ok`, `whatis sigexit` → `sigexit: not found` (rcmain's
  `fn sigexit` removal — see the correction below), `whatis prompt` →
  `prompt=('% ' '<tab>')` (the positive rcmain proof), `exit` → the outer
  prompt.

Every typed line carries `$x` or a bare word, never the joined marker.

## Deviations from the plan

### The plan line corrected against the donor

**1. [Rule 2 - correctness] `whatis sigexit` is `sigexit: not found`**
- **Found during:** Task 3, writing the interactive stage
- **Issue:** rcmain's `fn sigexit` has no body; Harvey's `syn.y:72`
  makes that `tree1(FN, $2)` and `code.c:181-195` emits `Xdelfn`
  (`exec.c:906-918`), and rc(1) says the second form removes the
  definition.  plan9port agrees: `fn sigexit; whatis sigexit` prints
  `sigexit: not found`.  The plan expected `fn sigexit`.
- **Fix:** the stage keeps the plan's command and asserts the donor's
  true output; `whatis prompt` (`prompt=('% ' '\t')`) is added as the
  positive proof that the unmodified rcmain ran, since only its
  `switch($#prompt)` sets that variable.
- **Files:** `gates/{aarch64,x86_64}/smoke-r9.expect`, `11-11-GATE.log`
- **Commit:** `234647ac`

### Auto-fixed issues

**2. [Rule 1 - Bug] `Xwastrue`: if-not leaked out of a true if's body**
- **Found during:** the first aarch64 smoke run — the `-c` rcr stayed on
  the console (`wedgedbg: pid=42 … rcr … -c …`, `cons input waiters=[42]`),
  so the exit sweep timed out.
- **Issue:** 11-10's `if_cmd` left `if_not` as a nested false `if` set
  it; the donor's `Xwastrue` (`exec.c:507-510`) resets it after a true
  `if`'s body, so rcmain's `if(! ~ $#cflag 0){…}; if not if(flag i)` chain
  skips the interactive branch.
- **Fix:** reset `if_not` after the body; pin
  `a_true_ifs_body_leaves_if_not_false_again`.
- **Files:** `interp.rs`, `interp/tests.rs`
- **Commit:** `e331dd4c`

**3. [Rule 1 - Bug] `RFNOTEG` was RFFDG's bit**
- **Found during:** adding the `rfork` letters
- **Issue:** `sys.rs` had `RFNOTEG = 0x0004`; `port/src/rfork.rs` gives
  `RFNOTEG = 1<<3 = 8` and `RFFDG = 1<<2 = 4`.  The old value worked only
  because the shell's mapping used the same wrong constant.
- **Fix:** the constant is `0x0008`; the rest of the letters got their
  kernel numbers, and the shell maps each to the std's `Rfork`.
- **Files:** `sys.rs`, `main.rs`
- **Commit:** `e9924199`

### Recorded design choices

4. **The Continue-vs-NDFLT deviation (required by the plan).** The
   handler answers `Continue` for every note, unknown ones included; the
   donor prints and `noted(NDFLT)`s in the handler.  `dotrap` prints the
   donor's `rc: note: NOTE` and exits with the note as the status, one
   loop later.  The status is the plan's; the answer is the deviation.
5. **`/dev/wdir` is attempted on each interactive `cd`, not cached once
   per process.**  The write still happens only when the open succeeds
   (the donor's `wdirfd >= 0` guard), and r9 has no device, so every
   attempt is the recorded no-op.  Skipping the once-only cache avoids a
   process-global that the host pins would share across tests.
6. **`-r`'s trace is one line per executed AST statement**
   (`ast::print`), not the donor's opcode trace; the donor's opcode
   stream cannot be reproduced byte for byte (research Open Question 10),
   and `-r` is not in D-05's list.
7. **Builtins write to fd 1/2 directly; `mapfd(1)` is not applied.**
   The donor's `whatis` maps the redirection stack; in this AST
   interpreter the frames are applied where a command execs, so a
   redirected builtin would not see its file.  No staged script or gate
   redirects a builtin; recorded here.
8. **The `fn#`/`whatis` function source is `ast::print`.**  The donor
   stores the parser's source text (`pcmd`); our AST prints an equivalent
   rc source.  `fn f {echo hi}` round-trips exactly.
9. **`-d` is accepted with no behaviour** (the donor's also has none);
   `-p` only feeds `flag p` for rcmain; `-s`, `-v`, `-V` are wired as
   above.
10. **The interactive loop reparses the accumulated line.**  An
    incomplete construct is the parser's `syntax error` at end-of-input
    and reads another line; a positional error reports at once.  It is
    how `. -i '#d/0'` waits for an unclosed `{` without a streaming
    parser holding the process boundary.
11. **Diagnostics keep the `rc: ` prefix** even under another argv0
    (`rc (/bin/rcr): ` is 11-10's recorded `pargv0` gap, not fixed here).
12. **`Updenv` before the `exec` builtin** follows the plan's "before
    every exec"; the donor's `execexec` itself does not flush (only
    `Xsimple`'s fork path does).  The plan's rule is the stricter one and
    is what the pins check.

## Known stubs

None.  Every module is wired into the shell; `fd2path` still answers
`Unsupported`, and `Isatty` uses the recorded `is_terminal` fallback
rather than a stub.

## Threat surface

No surface beyond the plan's `<threat_model>`.  T-11-34 is the
atomics-only handler plus `dotrap` on the main loop (pinned); T-11-35 is
the NUL-word writer, the `fn#` guard, and the name check (pinned); T-11-36
is `-m`'s path used as the user gave it (no privilege added); T-11-37 is
the gate's `-c` marker plus rcmain's own `$prompt` and the `r9-built:`
reference line.  No registry dependency was added (T-11-SC).

## Verification

| command | result |
|---|---|
| `nix develop -c cargo test --lib` (rc) | 261 passed, 0 failed (93 of this plan's pins; `11-11-RED.log` is their failing capture) |
| `nix develop -c cargo xtask test-user` | rc=0 (24 cores) |
| `nix develop -c cargo test -p xtask` | rc=0 (199 + 93 + 8 + 7 + 7 + 10 + 3 + 1 passed) |
| `nix develop -c cargo xtask check` | rc=0 |
| `nix develop -c cargo fmt -- --check` (rc) | rc=0; the root's rc=1 is pre-existing kernel drift, no rc file in it |
| `nix develop -c cargo xtask std --arch aarch64 --program rc` | `target/std/aarch64/rc.elf`, 954,448 bytes |
| `nix develop -c cargo xtask image --arch x86-64 --image chain --compare-reference` | `r9-built: amd64/bin/rcr`; exit 1 only on the standing additions; no removed/changed line |
| `nix develop -c cargo xtask image --arch aarch64 --image bootfs --compare-reference` | `r9-built: arm64/bin/rcr`; exit 0 |
| `nix run .#boot-r9-smoke` (aarch64, run 1) | smoke PASS, 2026-12-12T09:56Z |
| `nix run .#boot-r9-smoke` (aarch64, run 2) | smoke PASS, 2026-12-12T10:02Z |
| `env R9_ACCEL=tcg nix run .#boot-r9-smoke-x64` | **pending at landing: x86_64 smoke** — the app is x86_64-linux only (`does not provide attribute 'apps.aarch64-darwin.boot-r9-smoke-x64'`); CI or the owner's Linux host |
| `cargo xtask gate --arch x86-64` | **pending at landing: golden** — GATE-VENUE not-linux; the owner's Linux host alone |

## Self-Check: PASSED

- `builtins.rs`, `env.rs`, `trap.rs`, `startup.rs`, `main.rs`, the four
  test modules, `11-11-RED.log` and `11-11-GATE.log` exist.
- Commits `0793af55` (RED), `32b0b521` (builtins), `e9924199`
  (env/traps/startup/shell), `e331dd4c` (Xwastrue) and `234647ac` (rcr
  staging) are ancestors of HEAD.
