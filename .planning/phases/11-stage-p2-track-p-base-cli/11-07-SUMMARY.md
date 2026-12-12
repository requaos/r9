---
phase: 11-stage-p2-track-p-base-cli
plan: 07
subsystem: userland-cli
tags: [r9, rc, lexer, reader, cmdlib, osargs, needsrcquote, xcleanname, plan9port, oracle]

requires:
  - phase: 11-stage-p2-track-p-base-cli
    provides: "the wc/cmdlib template and the test-user leg's core list (11-01's seams are not used by this slice)"
  - phase: 09-milestone-std-libstd-r9-native-standard-library
    provides: "cmdlib as a workspace of its own and the host `cargo test --lib` habit"

provides:
  - "r9-cmdlib's byte-clean base: OsArgParser (ARGBEGIN over OsString), quote_rc_bytes (%q/needsrcquote over bytes), cleanname_bytes (xcleanname), DMDIR/DMAPPEND/DMEXCL/DMAUTH/DMTMP"
  - "the rc crate under sys/src/libstd_r9/examples/rc/, its own workspace, dependency ../cmdlib, the wc profile"
  - "token.rs: syn.y's terminal set, with the redirection decorations in the token (Rtype, fd0, fd1)"
  - "lex.rs: the one-byte Source/Reader (rutf's incremental UTF-8, one byte of pushback) and the lexer, lex.c rule for rule"
  - "tests/oracle/lex.tsv: 45 golden rows, 8 observable through plan9port; tests/oracle/run.sh: the host oracle"
  - "11-07-RED.log: the 16 cmdlib and 31 rc pins failing before their implementations"

affects: [11-04, 11-08, 11-09, 11-10, 11-11, 11-12]

actuals:
  tokens: 23078
  tasks: 3
  commits: 6
  plan_head_before: a699bf50e6f27f1485c77b94e6c589de4b7f2b4c
  plan_head_after: 3ab0f9b908871c90674bc67ff503a49e538ce854

tech-stack:
  added: []
  patterns:
    - "a Source trait of one `read` byte per call and a Reader whose only pushback is rutf's ASCII byte; no fill, no buffer (Pitfall 4)"
    - "the lexer's one-rune lookahead (`future`) and the backslash's rune slot (`peekc`) are the donor's two, above the byte source"
    - "the donor's in-band glob mark (\\001) carried in the word bytes; a literal \\001 is marked too, so data cannot pass for a mark"
    - "a golden TSV read by a host test and by the plan9port oracle script; the script refuses to claim a pass without an oracle"

key-files:
  created:
    - sys/src/libstd_r9/examples/cmdlib/src/clean.rs
    - sys/src/libstd_r9/examples/cmdlib/src/mode.rs
    - sys/src/libstd_r9/examples/rc/Cargo.toml
    - sys/src/libstd_r9/examples/rc/Cargo.lock
    - sys/src/libstd_r9/examples/rc/src/lib.rs
    - sys/src/libstd_r9/examples/rc/src/token.rs
    - sys/src/libstd_r9/examples/rc/src/lex.rs
    - sys/src/libstd_r9/examples/rc/tests/oracle/lex.tsv
    - sys/src/libstd_r9/examples/rc/tests/oracle/run.sh
    - .planning/phases/11-stage-p2-track-p-base-cli/11-07-RED.log
  modified:
    - sys/src/libstd_r9/examples/cmdlib/src/arg.rs
    - sys/src/libstd_r9/examples/cmdlib/src/quote.rs
    - sys/src/libstd_r9/examples/cmdlib/src/lib.rs

key-decisions:
  - "The plan's 'an unterminated quote is an error' is not lex.c's rule: the donor ends the word at EOF and the parser reports the missing newline. The donor won; plan9port's message was observed."
  - "Lexer failures are a Rust LexError (TokenTooLong, Redirection{pipe}, Io) instead of yyerror-plus-continue; the donor's wording is kept ('token buffer too short', 'pipe syntax', 'redirection syntax')."
  - "A `$` before a non-name is not a lexer error: lex.c emits `$` and then the delimiter, and the grammar rejects it; the test pins the token stream."
  - "run.sh finds the oracle by RC, PLAN9, PATH, then the nix store, and exits 2 when there is none: the devshell does not export PLAN9, and an unobserved pass is never claimed."

patterns-established:
  - "The rule map: every Rust rule names its donor file and lines in the module docs and test names"
  - "The token bound is TOKEN_MAX = NTOK-1-UTFmax*2 = 8183 bytes, checked before each rune; a 9000-byte word is the pin"
  - "The oracle's limits are stated in the table header and the summary: Unix exit code, no `$status` row, no finit/rfork"

requirements-completed: [CLI-01]

coverage:
  - id: D1
    description: "r9-cmdlib's byte-clean base: OsArgParser with ARGBEGIN's quirks over bytes, quote_rc_bytes (%q over needsrcquote's set), cleanname_bytes (xcleanname), the stat(5) mode constants"
    requirement: "CLI-01"
    verification:
      - kind: unit
        ref: "sys/src/libstd_r9/examples/cmdlib: cargo test --lib (37 tests)"
        status: pass
    human_judgment: false
  - id: D2
    description: "rc's token model, one-byte reader and lexer, lex.c rule for rule"
    requirement: "CLI-01"
    verification:
      - kind: unit
        ref: "sys/src/libstd_r9/examples/rc: cargo test --lib (31 tests)"
        status: pass
      - kind: integration
        ref: "cargo xtask test-user: cmdlib 37 tests, rc not listed until 11-12"
        status: pass
    human_judgment: false
  - id: D3
    description: "the 45-row golden token table and the plan9port oracle for the 8 observable rows"
    requirement: "CLI-01"
    verification:
      - kind: integration
        ref: "nix develop -c sh sys/src/libstd_r9/examples/rc/tests/oracle/run.sh: 8 checked, 8 passed"
        status: pass
    human_judgment: false

metrics:
  duration: 2min
  completed: 2026-12-12
status: complete
---

# Phase 11 Plan 07: rc's byte-clean base, reader and lexer Summary

**`r9-cmdlib` gained the byte twins `ls` and `rc` share, and `rc`'s core now reads the command stream one byte at a time and reproduces `lex.c` rule for rule, pinned by 45 golden rows and 8 plan9port-observed ones.**

## Performance

- **Duration:** 2 min (2026-12-12T03:33:02Z → 2026-12-12T03:35:08Z; the clock is the harness's, and the work was one sitting)
- **Tasks:** 3/3
- **Files modified:** 13 (10 created, 3 modified)
- **Commits:** 6 task commits, plus this metadata commit

## Accomplishments

- **The shared byte-clean base (the checker's dependency fix).** `OsArgParser` is `ARGBEGIN` over an `OsString` line with every quirk pinned (clusters, attached/next values, `--`, lone `-`, late cluster letters, `MissingValue`), and its values and operands are bytes — a non-UTF-8 operand and value are pins. `quote_rc_bytes` is `needsrcquote` over bytes (every member of the set, the empty word, a byte above ASCII borrowed). `cleanname_bytes` is `xcleanname` (slash runs compressed, one trailing slash dropped, `.`/`..` untouched, `/` kept). `mode.rs` names libc.h's five stat bits.
- **The rc crate.** `sys/src/libstd_r9/examples/rc/` is its own workspace (profile as `wc`), depends on `../cmdlib`, and is documented as the donor map (`lex`/`lex.c`, `parse`/`syn.y`, `word`+`glob`/`exec.c`+`glob.c`, `here`/`here.c`, `interp`/`exec.c`+`havefork.c`+`simple.c`, `builtins+env+trap`/`plan9.c`+`simple.c`+`trap.c`, `sys`/the trait). It is **not** in `USER_CORES`: 11-12 adds it when the shell is first staged, so the leg never lists a crate without a binary.
- **The reader.** `Source` is one `read` per byte (no fill, no buffer); `Reader` decodes with `rutf`'s incremental algorithm and one byte of pushback, answering `RUNEERROR` for a malformed lead, an overlong, a surrogate or a truncated sequence, and leaving the ASCII byte that ended a bad sequence for the next rune. A counting test asserts one source read per byte and none for the pushback.
- **The lexer.** Free carets (`SUB` before `(`, `^` before a word start), `wordchr`/`idchr`, `$`/`$#`/`$"`, single quotes with a doubled quote and no escape, `#` comments, backslash-newline a space and any other backslash literal with the next rune peeked, glob marks in the word bytes (`*`, `[`, `?`, a literal `\001`), the `[fd]`/`[fd=fd]`/`[fd=]` scanner, `|`/`&&`/`||` skipping following newlines, keywords only as whole unquoted words, the 8192-byte token bound, and the prompt/echo hooks (`$prompt(1)` then `$prompt(2)`, `-v` after two dot commands, `-V` always).
- **The oracle.** `tests/oracle/run.sh` finds plan9port rc and runs every observable row with `-c`, comparing stdout byte for byte and the Unix exit status: **8 checked, 8 passed**. It exits 2 rather than claim a pass when no oracle exists.

## The donor rule map

| Rule | Rust | Donor |
|---|---|---|
| `wordchr`: a rune outside `\n \t#;&|^$=`'{}()<>` (and non-ASCII) | `lex::wordchr` | `lex.c:8-13` |
| `idchr`: identifiers, with `*` and non-ASCII; excludes `!"#$%&'()+,-./:;<=>?@[\]^`{|}~` | `lex::idchr` | `lex.c:19-30` |
| one-rune lookahead / consume | `nextc` / `advance`, `lastc` | `lex.c:40-59` |
| prompt before a line, `rutf` read, backslash rules, `doprompt`, EOF, `-v`/`-V` echo | `getnext` | `lex.c:64-97` |
| `$prompt(1)` then `$prompt(2)`, `runq->lineno`, `iflag` | `pprompt` | `lex.c:99-114` |
| blanks and `#` to newline | `skipwhite` | `lex.c:116-139` |
| whitespace/comment/newline skipping after `&&`, `||`, `|` | `skip_newlines` | `lex.c:141-156` |
| lookahead is a wanted rune | `nextis` | `lex.c:158-166` |
| the token bound (8183 bytes before a rune) | `push_rune`, `TOKEN_MAX` | `lex.c:168-180`, `rc.h:75` |
| free carets (`(`→`SUB`; `^` before a word start) | `next` | `lex.c:193-211` |
| EOF, `$`, `$#`, `$"` | `next` | `lex.c:213-229` |
| `&`, `&&` + `skipnl` | `next` | `lex.c:230-238` |
| `|`, `||` + `skipnl` | `next` | `lex.c:239-245` |
| redirections and `[fd]`, `[fd=fd]`, `[fd=]`; `skipnl` after `|` | `redirection` | `lex.c:246-333` |
| single quotes, `''` one quote, no escape, EOF closes | `quoted_word` | `lex.c:334-355` |
| words, glob marks, `idchr` after `$`, `klook` only unquoted | `word` | `lex.c:357-380`, `rc.h:115-123` |
| keywords (`for in while if not ~ ! @ switch fn`) | `token::Keyword`, `Keyword::from_name` | `var.c:37-63` |
| `rutf`: incremental decode, `Runeerror`, ASCII pushback | `Reader::read_rune` | `io.c:86-117` |
| `chartorune`/`fullrune`/`runetochar`: ranges, overlong, surrogate, max | `decode`, `fullrune` | `rune.c:27-75, 152-170` |
| the token model, redirection fields | `token::Token`, `Rtype` | `syn.y:1-4`, `rc.h:43-51, 79-85` |

## The token table and the oracle

- **Rows:** 45. Every row pins the lexer's tokens; the stdout column is `-` where a host rc cannot see the boundary.
- **Oracle-checked (8):** `echo a^b`, `x=(a b c); echo $x(2)`, `echo 'if'`, `echo $#x`, `echo $"x`, `echo a # b`, `echo hi >[2=1]`, and the backslash-newline split. Each expected stdout was pasted from a plan9port run; all exit 0.
- **Hand-derived:** none. The plan anticipated status rows, but **no row prints `$status`**: Harvey's `$status` is a message string and plan9port's is a Unix code, so a `$status` row would not be oracle-comparable. The exit column is the Unix code the run observed, and the table header and `run.sh` say so (T-11-23).
- **Token bound:** `NTOK = 8192`; `addutf` refuses once a word holds `NTOK-1-UTFmax*2 = 8183` bytes, so a 9000-byte word is `LexError::TokenTooLong` and a word of exactly 8183 is allowed — both pinned.
- **Oracle limits:** plan9port's rc has a Unix `$status`, no `finit`/`rfork`, and its `echo` is its own builtin; only printed output is compared. The script prints the rc it used (`/nix/store/…-plan9port-…/plan9/bin/rc` here); the devshell does not export `PLAN9`, so the script derives it from `RC` and searches the nix store as the last resort.

## Task Commits

Each task was committed atomically; the RED logs are evidence, not a rerun:

1. **The cmdlib byte-twins' pins (RED)** — `a590b586` (test): 16 pins failing against `todo!()`/zero stubs, `11-07-RED.log`.
2. **The cmdlib byte twins** — `5dcb110d` (feat): `OsArgParser`, `quote_rc_bytes`, `cleanname_bytes`, the mode constants; 37 tests.
3. **The reader/lexer pins and the golden table (RED)** — `9e61e600` (test): the token model, the reader/lexer API and 31 pins, the 45-row table; all failing against stubs.
4. **The reader and lexer** — `50e0c42f` (feat): rutf's decode and the lexer; 31 tests green, the table green.
5. **The oracle** — `3ab0f9b9` (test): `run.sh`, 8/8 rows.
6. **rustfmt** — `b72b0c75` (style): the cmdlib pins' formatting.

**Plan metadata:** this SUMMARY's own commit (docs).

## Files Created/Modified

- `sys/src/libstd_r9/examples/cmdlib/src/arg.rs` — `OsArgParser` and its 9 tests.
- `sys/src/libstd_r9/examples/cmdlib/src/quote.rs` — `quote_rc_bytes` and the byte-set pin.
- `sys/src/libstd_r9/examples/cmdlib/src/clean.rs` — `cleanname_bytes` (new).
- `sys/src/libstd_r9/examples/cmdlib/src/mode.rs` — the five stat bits (new).
- `sys/src/libstd_r9/examples/cmdlib/src/lib.rs` — the re-exports and the module map.
- `sys/src/libstd_r9/examples/rc/Cargo.toml`, `Cargo.lock` — the workspace, the `../cmdlib` dependency, the `wc` profile.
- `sys/src/libstd_r9/examples/rc/src/lib.rs` — the donor map and the two modules.
- `sys/src/libstd_r9/examples/rc/src/token.rs` — `Keyword`, `Rtype`, `Token`.
- `sys/src/libstd_r9/examples/rc/src/lex.rs` — `Source`, `Bytes`, `Reader`, `Hooks`, `LexError`, `Lexer`, and the pins.
- `sys/src/libstd_r9/examples/rc/tests/oracle/lex.tsv`, `run.sh` — the golden table and the plan9port runner.
- `.planning/phases/11-stage-p2-track-p-base-cli/11-07-RED.log` — the two RED captures.

## Decisions Made

- **The donor beats the plan's shorthand twice.** (1) An unterminated quote is not a lexer error: `lex.c:338-348` ends the word at EOF, and the parser's "missing newline" is what plan9port reports (observed: `rc: line 3: token EOF: missing newline at end of line`, status 1). (2) A `$` before a non-name is not a lexer error either: `lex.c:218-229` returns `$` and then the delimiter; the grammar rejects the pair.
- **Errors are values, not `yyerror`-and-continue.** `LexError::{Io, TokenTooLong, Redirection}` carry the donor's messages; the parser (11-08) decides how to report and recover.
- **The two lookaheads are the donor's.** The Reader owns exactly one byte of pushback (`rutf`'s ASCII byte); the lexer owns `future` (its one-rune lookahead) and `peekc` (the rune a backslash put back), as `lex.c:32, 69-75` do.
- **`rc` is not in `USER_CORES` yet.** Its 31 tests run through its own `cargo test --lib`; 11-12 adds it to the leg with the shell, per D-01 and the plan index.

## Deviations from Plan

### Auto-fixed Issues

**1. [Rule 1 - Bug] An unterminated quote ends the word at the end of the input; it is not a lexer error**
- **Found during:** Task 2 (`lex.c:334-355` read against the plan's "an unterminated quote an error").
- **Issue:** The plan's Task 2 says the lexer errors on an unterminated quote; the donor's loop breaks at EOF and returns the word, and the grammar then reports the missing newline.
- **Fix:** Followed the donor: `quoted_word` breaks at EOF and returns the word; the pin asserts `echo 'abc` → `W(echo) W(abc) END`, and the summary records plan9port's parser error as the observable consequence.
- **Files modified:** `rc/src/lex.rs`, `rc/tests/oracle/lex.tsv` (the row is not oracle-checked).
- **Commit:** `50e0c42f`.

**2. [Rule 2 - Missing critical behavior] The table's `|` rows must not expect a newline**
- **Found during:** Task 2, when the first table run failed on `|[2]`.
- **Issue:** The table initially expected `Pipe NL END`; `lex.c:330-333` calls `skipnl()` after a pipe, so the following newline is consumed.
- **Fix:** The rows expect `Pipe END` (and the unit test keeps a pipe row with a word after the newline).
- **Files modified:** `rc/tests/oracle/lex.tsv`, `rc/src/lex.rs` (test expectations).
- **Commit:** `50e0c42f`.

### No other differences

Every other rule in the implemented slice matches `lex.c` as the plan summarizes it. The `cargo fmt` pass is a style commit, not a behavior change.

## Known Stubs

None. Every function in this slice is implemented and pinned; the modules the crate doc names (parse, word/glob, here, interp, builtins/env/trap, sys) are later slices' files, not stubs in this one.

## Threat Surface

No new surface beyond the plan's threat model. T-11-21 is the 8183-byte bound (pinned by the 9000-byte word); T-11-22 is the in-band `\001` mark (a literal mark is marked, pinned by `echo \001*` and the quoted-metacharacter row); T-11-23 is the oracle's honesty (`run.sh` exits 2 without an oracle and the header names the Unix-status limit).

## Self-Check: PASSED

- File exists: `sys/src/libstd_r9/examples/rc/src/lex.rs`
- File exists: `sys/src/libstd_r9/examples/rc/src/token.rs`
- File exists: `sys/src/libstd_r9/examples/rc/tests/oracle/lex.tsv`
- File exists: `sys/src/libstd_r9/examples/rc/tests/oracle/run.sh`
- File exists: `sys/src/libstd_r9/examples/cmdlib/src/clean.rs`
- File exists: `sys/src/libstd_r9/examples/cmdlib/src/mode.rs`
- Commit exists: `a590b586`, `5dcb110d`, `9e61e600`, `50e0c42f`, `b72b0c75`, `3ab0f9b9`
- Tests: `cargo test --lib` cmdlib 37 passed; rc 31 passed; `cargo xtask test-user` exit 0 (cmdlib 37, rc absent by design); `run.sh` 8 checked, 8 passed.
