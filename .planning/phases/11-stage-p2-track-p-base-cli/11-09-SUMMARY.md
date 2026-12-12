---
phase: 11-stage-p2-track-p-base-cli
plan: 09
subsystem: userland-cli
tags: [r9, rc, expansion, glob, here-document, exec.c, glob.c, here.c, plan9port, oracle]

requires:
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-07's lexer: the GLOB-marked word bytes, read_here_byte and the token model"
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-08's WordExpr/Ast, deglob, and the HereSink/HereSource traits"

provides:
  - "word.rs: Env (get/get_n/count) and Vars (set/set_n/unset/function/define_function), Backquote, expand over every WordExpr, the donor's subscripts/concatenation and the ifs splitter"
  - "glob.rs: the Dirs trait, deglob-fed matching (matchfn/match_pattern), the component walk, byte sorting and the literal fallback"
  - "here.rs: Here as the parser's HereSink and the executor's unlinker, the HereFiles trait, /tmp/herePID.SERIAL names, mode 0666, psubst and NLINE"
  - "tests/oracle/expand.tsv: 19 plan9port rows; run.sh now reads three tables (65 rows)"
  - "11-09-RED.log: the 35 pins failing before their implementations"

affects: [11-10, 11-11, 11-12]

actuals:
  tokens: 19264
  tasks: 3
  commits: 8
  plan_head_before: 0737809ca6e9cfb41bf1afdb27a0338ea6f52fca
  plan_head_after: a1e3a7a52d09af78132dd56db8f6c453a1ed7105

tech-stack:
  added: []
  patterns:
    - "one store, two traits: Env is the read-only view expansion sees; Vars: Env adds the writable side the interpreter holds; env.rs implements both over /env (11-11)"
    - "each pure seam is a trait: Backquote (the fork-and-read), Dirs (read_dir/stat), HereFiles (create/write/remove); the host pins are mocks and the core opens nothing"
    - "expansion errors carry the donor's Xerror1 text through io::Error, so 11-10 can set $status from the message"
    - "glob patterns are the lexer's GLOB-marked bytes end to end; deglob is the only way a name becomes literal"
    - "the here sink splits at the donor's two calls: reserve at the tag (heredoc), fill after the line's newline (readhere)"

key-files:
  created:
    - sys/src/libstd_r9/examples/rc/src/word.rs
    - sys/src/libstd_r9/examples/rc/src/glob.rs
    - sys/src/libstd_r9/examples/rc/src/here.rs
    - sys/src/libstd_r9/examples/rc/tests/oracle/expand.tsv
    - .planning/phases/11-stage-p2-track-p-base-cli/11-09-RED.log
  modified:
    - sys/src/libstd_r9/examples/rc/src/lib.rs
    - sys/src/libstd_r9/examples/rc/tests/oracle/run.sh

key-decisions:
  - "The empty-$ifs split follows the donor, not the plan's 'one word per byte': Xbackq sets stop=\"\" and utfutf(\"\", utf) is nil, so the whole output is one word (plan9port: ifs=(); x=`{echo abc}; echo $#x prints 1)"
  - "The glob dot rule follows the donor, not the plan's 'no name beginning with .': only . and .. are protected; * matches .hidden (plan9port measured)"
  - "expand refuses PipeFd with an io error: Xpipefd is the interpreter's (11-10 runs it before expansion and pushes /fd/N); the word expander never invents a descriptor"
  - "set_n(0, words) replaces the whole $* list and set_n(n>=1) replaces its nth word; get_n mirrors it, so 11-10 can save and restore a function call's $* through one method"
  - "The donor's NLINE 4096 chunking and its dropped final unterminated line are reproduced, because a here body's bytes and tag comparison are observable there"

patterns-established:
  - "The donor map: every module names its C functions and line ranges; the summary's rule tables repeat them for the phase audit"
  - "A plan line that contradicts the donor is corrected in the pins and recorded, never silently changed"

metrics:
  duration: 4min
  completed: 2026-12-12
  tasks: 3
  files: 7
status: complete
---

# Phase 11 Plan 09: rc expansion, globbing and here documents Summary

Word lists, the donor's matcher, and compile-time here documents: `rc`'s dialect is now observable as lists, not strings.  `$name`, `$#`, `$"`, one-based subscripts and `^` produce the donor's lists; globbing runs last over the lexer's `\001` marks and keeps a non-match literal; here bodies are written at parse time through an injected file system and unlinked at execution.  The 19 new plan9port rows check the expansion on the host; the here document's live venue is 11-12's suite gate.

## The rule map

### Expansion (`word.rs`; `exec.c`)

| form | donor | rule |
|---|---|---|
| `Literal` | `Xword`, `exec.c:513-516` | one word, the glob marks kept |
| `Quoted` | `lex.c:334-355` | one word, marks stripped, no expansion |
| `List` | `Xmark`/word lists | concatenate the elements' lists; `()` is empty |
| `$name` | `Xdol`, `exec.c:674-700` | the variable's list; absent is empty; digits n≥1 and nothing after are `$*(n)` |
| `$#name` | `Xcount`, `exec.c:810-840` | one word; a numeric name is 1/0 for `$*(n)` |
| `$"name` | `Xqdol`, `exec.c:702-740` | one word joined by single spaces; zero components one empty word |
| `$name(m-n …)` | `subwords`, `exec.c:759-789`; `Xsub`, `791-808` | one-based, inclusive, `m-` to the end, out of range dropped, ranges in source order |
| `$name($i)` | `subwords` | each range word expanded first, then its digit prefix; `2x` reads 2, `-` and 0 drop |
| `^` | `conclist`, `exec.c:603-617`; `Xconc`, `619-640` | equal lists pair; one element distributes; one empty side `null list in concatenation`; both empty is empty; unequal above one `mismatched list lengths in concatenation` |
| `` `{cmd} `` / `` `split{cmd} `` | `Xbackq`, `havefork.c:78-152` | the injected Backquote runs it; split on `$ifs`' runes or the literal set |

The error strings are the donor's `Xerror1` text, carried in `io::Error` so 11-10 can make `$status` from them.

### Globbing (`glob.rs`; `glob.c`)

| rule | donor |
|---|---|
| a mark before anything but a mark is a metacharacter; otherwise the pattern is literal | `Globsize`, `plan9.c:415-430`; `glob`, `glob.c:92-113` |
| `deglob` strips every mark before a name is used | `deglob`, `glob.c:11-20` |
| the walk splits on `/`, matches one component, recurses into matched directories | `globdir`, `glob.c:47-90` |
| `.` and `..` only by a leading literal `.`; any other dotfile matches `*` | `matchfn`, `glob.c:138-146` |
| rune-wise `*`, `?`, `[a-z]`, `[~a-z]`; a `GLOB` before data consumes a rune, the donor's fall-through | `match`, `glob.c:148-209` |
| a run's matches sort with `strcmp` | `globcmp`/`globsort`, `glob.c:23-39` |
| no match keeps the pattern, deglobbed | `glob`, `glob.c:92-113` |

`match_pattern` is `match` without the dot rule for `~` (11-10).  A name containing `\001` is matched only by `GLOBGLOB`, never by a bare mark (`T-11-27`).

### Here documents (`here.rs`; `here.c`)

| rule | donor |
|---|---|
| reserve `/tmp/here%04x.%04x` from the pid and a per-run serial while the tag parses | `heredoc`/`hexnum`, `here.c:24-41, 15-21` |
| read the same source after the line's newline until a line equals the tag | `readhere`, `here.c:50-93` |
| a quoted tag's body is literal; otherwise `psubst`'s `$name`, `$n`, `$$` and the `^` join — not full expansion | `psubst`/`pstrs`, `here.c:96-152` |
| create at mode `0666` (no Plan 9 umask; `Creat` is `create(file, 1, 0666)`) | `plan9.c:587-590`; `here.c:61` |
| a line longer than `NLINE` 4096 is processed in chunks; a final unterminated line is dropped | `here.c:44-47, 67-84` |
| the file is unlinked when the redirection runs (11-10) | `Xdelhere`, `exec.c:1058-1062` |

The `HereFiles` trait is the only file access: the pins are a mock, and 11-10's shell will implement it with `std::fs`.  **The live `<<` venue is 11-12's suite-gate stage**, where `ramfs` is on `/tmp`; the smoke images' `/tmp` is a read-only paqfs, so no smoke stage uses `<<` (Pitfall 8).

## The oracle

`tests/oracle/expand.tsv` adds 19 rows, all pasted from plan9port (`/nix/store/7rakg00y…-plan9port…/plan9/bin/rc`): the two research-verified cases (`$#x $x(2) $x(2-) $"x` → `3 b b c a b c`; `` y=`{echo p q}; echo $#y `` → `2`), static and expanded subscripts, `^` distribution and its two errors, a zero-component join, `$#n`/`$n`, a glob that finds a dotfile but not `.`/`..` and sorts, a non-matching pattern literal, quoted `$` and `*`, and a class/`?` row.  `run.sh` needed no logic change; its header now names 11-09.

    oracle: expand.tsv: 19 rows checked
    oracle: lex.tsv: 8 rows checked
    oracle: parse.tsv: 38 rows checked
    oracle: 65 rows checked, 65 passed, 0 failed

Limits, named: plan9port's `$status` is a Unix code (so a rejecting row records only failure), its here-document files are Unix `/tmp` (so `<<` is pinned through the mock instead), and `#d/0` and the `herePID` path are not observable there.

The two glob rows clear their private `/tmp/rc-{expand,class}-$pid` before creating it, so a stale directory from an interrupted run cannot widen `echo *` (one transient failure in nine runs prompted it; nine runs since are green).

## The ifs default's home

The code has **no default `$ifs`**: `Xbackq` reads the variable and `code.c:139-146` pushes `$ifs` as the split.  `rcmain:3` sets it — `if(~ $#ifs 0) ifs=' \t\n'` — so 11-11's startup carries the default, not `word.rs`.

## Deviations from Plan

### Plan lines corrected against the donor

**1. [Rule 1 - Bug] An empty `$ifs` splits to one word, not one word per byte**
- **Found during:** Task 1, writing the splitter pins
- **Issue:** the plan says an empty `$ifs` yields one word per byte "as the donor's loop does".  Both donors append the whole output: `stop` is `""`, `utfutf("", utf)` is nil, and no separator is ever found (`havefork.c:123-137`; plan9port's loop is the same shape).  Measured: `ifs=(); x=`{echo abc}; echo $#x` prints `1`.
- **Fix:** the pin and `split` follow the donor; the RED log records the correction.
- **Files modified:** `word.rs`, `11-09-RED.log`

**2. [Rule 1 - Bug] `*` matches dotfiles; only `.` and `..` are protected**
- **Found during:** Task 2, writing the matcher pins
- **Issue:** the plan's action line says `*` does not match a name beginning with `.`; `matchfn` protects only the exact names `.` and `..` (`glob.c:138-146`).  Measured: `touch .hidden; echo *` prints `.hidden`.
- **Fix:** the pins and `matchfn` follow the donor; the RED log records it.
- **Files modified:** `glob.rs`, `11-09-RED.log`

### Boundaries recorded, not stubs

- **`expand` refuses a `PipeFd` word.**  `Xpipefd` is the interpreter's (`havefork.c:154-239`): it creates the pipe, forks the brace and pushes `/fd/N`.  11-10 runs such a word before expansion; the word expander returns an `io` error instead of inventing a descriptor.
- **`set_n`'s two shapes.**  `set_n(0, words)` replaces the whole `$*`; `set_n(n≥1, words)` replaces its nth word, growing with empty words.  This is what 11-10's function-call save/restore needs and what `get_n` mirrors.
- **The donor's `NLINE` chunking is reproduced**, including its dropped final unterminated line; a body's bytes and its tag comparison are observable there.

No other deviations.  Nothing in `kernel/`, `port/src`, `cmdlib`, the echo/ls swaps or any manifest was touched; no plan other than 11-09 was started.

## Tests and gates

| gate | result |
|---|---|
| `nix develop -c cargo test --lib --manifest-path sys/src/libstd_r9/examples/rc/Cargo.toml` | **127 passed, 0 failed** (91 pre-existing, 35 RED pins turned green, 1 interface pin) |
| `nix develop -c sh sys/src/libstd_r9/examples/rc/tests/oracle/run.sh` | **65 rows, 65 passed** (19 expand, 8 lex, 38 parse) |
| `nix develop -c cargo xtask test-user` | **green, rc=0** (rc joins `USER_CORES` in 11-12, so this leg does not yet list it) |
| `cargo fmt -- --check` | clean |

No live gate was run and no manifest was edited: this slice is host-only, and 11-03a's aarch64 smoke was already green before it.

## Known Stubs

None.  `PipeFd`'s error is an interface boundary with 11-10, not an unimplemented feature; every other function in the three modules is complete and pinned.

## Threat Flags

None beyond the plan's register: the matcher's mark handling is the module's subject (`T-11-27`), the here file's mode and unlink are pinned (`T-11-28`), and the walk reads only matched components with a literal fallback (`T-11-29`).

## Self-Check: PASSED

- `word.rs`, `glob.rs`, `here.rs`, `expand.tsv` and `11-09-RED.log` exist.
- Commits `0906e764` (RED), `3848af29` (style), `9b52f069`, `36ac0251`, `bde8e599` (the three feats), `fc9ebb15` (the oracle) and `a1e3a7a5` (the glob rows' cleanup) exist.
