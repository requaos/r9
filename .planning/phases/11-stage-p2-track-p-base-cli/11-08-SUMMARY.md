---
phase: 11-stage-p2-track-p-base-cli
plan: 08
subsystem: userland-cli
tags: [r9, rc, parser, ast, printer, syn.y, recursive-descent, yymaxdepth, here-document, plan9port, oracle]

requires:
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-07's one-byte reader, lex.c's token set and cmdlib's quote_rc_bytes"
  - phase: 11-stage-p2-track-p-base-cli
    provides: "11-07's golden token table and the run.sh oracle harness"

provides:
  - "ast.rs: the WordExpr model (Literal, Quoted, Var, Count, QJoin, VarOf/CountOf/QJoinOf, Subscript, SubscriptWords, Concat, Backquote, List, PipeFd), the Ast command model, deglob, and the printer"
  - "parse.rs: the recursive-descent parser over syn.y's precedence, the HereSink/HereSource traits, ParseError's donor text, and YYMAXDEPTH 500"
  - "tests/oracle/parse.tsv: 38 grammar rows (30 accepted, 8 rejected); run.sh now reads every table"
  - "11-08-RED.log: the 21 printer pins and 36 parser pins failing before their implementations"

affects: [11-09, 11-10, 11-11, 11-12]

actuals:
  tokens: 31446
  tasks: 3
  commits: 5
  plan_head_before: 21a4faf485416488f30085703e34d28289d53e4f
  plan_head_after: 103d9eedec8a0563b03a50b4186040bef4b7702a

tech-stack:
  added: []
  patterns:
    - "syn.y's precedence as three functions: cmd (&&/||), cmd2 (|), cmd3 (one form); the word's ^ and the right-associative $/\$#/\$\" inside word/word1"
    - "one lookahead token plus the lexer's own free carets and SUB, so the parser never re-derives adjacency"
    - "the here sink split into the donor's two calls: reserve at the tag (heredoc), fill after the line's newline (readhere) from the same source"
    - "a depth counter on the recursive constructs only; YYMAXDEPTH 500 is an error, reset when the line is skipped"
    - "the printer is checked as an inverse: print then parse equals the tree, on hand-built nodes and on the grammar table's rows"

key-files:
  created:
    - sys/src/libstd_r9/examples/rc/src/ast.rs
    - sys/src/libstd_r9/examples/rc/src/parse.rs
    - sys/src/libstd_r9/examples/rc/tests/oracle/parse.tsv
    - .planning/phases/11-stage-p2-track-p-base-cli/11-08-RED.log
  modified:
    - sys/src/libstd_r9/examples/rc/src/lib.rs
    - sys/src/libstd_r9/examples/rc/src/token.rs
    - sys/src/libstd_r9/examples/rc/src/lex.rs
    - sys/src/libstd_r9/examples/rc/tests/oracle/lex.tsv
    - sys/src/libstd_r9/examples/rc/tests/oracle/run.sh

key-decisions:
  - "Token::Quoted is 11-07's interface fix: its Word token merged quoted and unquoted words, so WordExpr::Quoted could not be recovered and the 'a quoted word keeps its quote' round trip was unprovable. lex.tsv spells the new token Q:."
  - "The AST adds Empty (the donor's null cmd), VarOf/CountOf/QJoinOf (syn.y:81-84 take a word, not a name: $$i), and SubscriptWords (Xsub expands each range word: the donor's dosmnt writes $x($1)). 11-09's expand needs one arm for each."
  - "PipeFd is a WordExpr, not an Ast: syn.y:89 makes it a comword, and like Backquote it is a word whose value runs a subtree. There is no Ast::Words: every list is the Vec<WordExpr> of the node that carries it."
  - "An assignment prefix's command is carried as a Brace group: the AST has no sequence node between them, and a brace has no scope in rc, so `x=1 true | echo $x` is the donor's order."
  - "An inline redirection stays in Simple::redirs; the donor's simplemung percolates it to the SIMPLE's root, and 11-10 applies the list."
  - "`if not` is If { negated: true } and its placement follows code.c:391-394 exactly, including a NOT with a null body leaving iflast unchanged and a `;` root taking its leftmost command's type; rcmain, cpurc and 198 donor scripts parse."
  - "The error text is subr.c:27-46's; a missing final newline uses plan9port's 'missing newline at end of line' (parse.c:63), since Harvey's yacc only has 'syntax error' for it, and the summary records that choice."

patterns-established:
  - "The grammar map: each Ast node's doc names the syn.y production and the code.c/exec.c rule that follows it"
  - "The oracle check is per line and per tree: the host test reads the verdict column, run.sh reads stdout/exit, and the accepted rows print-and-parse again"
  - "A donor quirk is pinned as a script with the donor's own acceptance or rejection, not as an interpretation of the grammar"

requirements-completed: [CLI-01]

coverage:
  - id: D1
    description: "the AST model and its printer, every syn.y production and every word form"
    requirement: "CLI-01"
    verification:
      - kind: unit
        ref: "sys/src/libstd_r9/examples/rc: cargo test --lib (ast::tests, 21 pins)"
        status: pass
    human_judgment: false
  - id: D2
    description: "the recursive-descent parser: precedence, quirks, here sink, depth bound, donor errors"
    requirement: "CLI-01"
    verification:
      - kind: unit
        ref: "sys/src/libstd_r9/examples/rc: cargo test --lib (parse::tests, 39 pins)"
        status: pass
      - kind: integration
        ref: "cargo xtask test-user: cmdlib 37; rc is listed by 11-12 when the shell is staged"
        status: pass
    human_judgment: false
  - id: D3
    description: "the grammar oracle rows and the run.sh extension"
    requirement: "CLI-01"
    verification:
      - kind: integration
        ref: "tests/oracle/run.sh: 46 rows checked, 46 passed (8 lexer, 38 grammar)"
        status: pass
    human_judgment: false

metrics:
  duration: 5min
  completed: 2026-12-12
status: complete
---

# Phase 11 Plan 08: rc's AST, printer and parser Summary

**`rc`'s donor tree is now a Rust model (`WordExpr`/`Ast`) with a printer that reads back, and a hand-written recursive-descent parser over `syn.y` that accepts all 198 donor rc scripts, fails the donor's three ways, and holds the 500-deep bound; the grammar's 38 rows join the plan9port oracle.**

## Performance

- **Duration:** 5 min (2026-12-12T06:01:25Z → 06:06:27Z, measured)
- **Tasks:** 3/3
- **Files modified:** 9 (4 created, 5 modified), plus the RED log and this summary
- **Commits:** 5 task commits (two per behaviour task, one for the oracle), plus this metadata commit
- **Diff:** 3,427 insertions in the rc crate (3,512 with the RED log)

## Accomplishments

- **The model.** `WordExpr` is not a byte string: `Literal` (the lexer's glob marks in place), `Quoted`, `Var`/`Count`/`QJoin` (the donor's deglobbed names), `Subscript` with one-based `m-n`/`m-` ranges, `Concat`, `Backquote` with its split, `List`, and `PipeFd`. Every `syn.y` production has a node: `Simple` with its redirections, `Assign`, `Brace`, `Paren`, `Subshell`, `If` (both forms), `For` (both), `While`, `Switch` with split cases, `Fn` (define and remove), `Match`, `And`, `Or`, `Not`, `Pipe` (the lexer's fds), `Async`, `Redir`, and the empty command. Nothing holds a process, a descriptor or a closure.
- **The printer.** `print` renders an equivalent rc source through `quote_rc_bytes`' rule: a literal's glob-marked bytes stay unquoted (the lexer marks them again), a quoted word stays quoted, a name is quoted only when it is not one `idchr` run (`$'a.b'`), and a here redirection prints its tag. The module doc records where it deliberately differs from `pcmd`: the donor stores the user's text and prints a here's temp file name, ours is a rendering read back by the parser, so no gate pins function source bytes.
- **The parser.** One lookahead token over 11-07's lexer; `syn.y`'s ladder is `cmd` (`&&`/`||`) → `cmd2` (`|`) → `cmd3` (one form), with `!`/`@` taking the pipe level and the word's `^` right-associative `$`/`$#`/`$"` inside `word`/`word1`. Free carets and `SUB` arrive as tokens. The quirks have pins: `if not` placement (including the null-body rule), `case missing in switch`, `fn f` removes, `fn a b` defines both names (a `List`), `f(i in )` versus `f(i)`, `{...} >[2]file`, `>x cmd | tr` (the pipe inside the redirection), `x=1 true | echo $x`, `<{cmd}` as a word, `a=b` and `echo a=b`'s donor-level rejection.
- **The here sink.** `reserve` is `heredoc` and `fill` is `readhere`: the tag is reserved at the redirection, the body is read from the same source after the line's newline, bytes not runes, with the per-line `pprompt` so the line count survives. `Lexer::read_here_byte` is the only lex.rs addition.
- **The bound and the errors.** Nesting beyond `YYMAXDEPTH 500` (`rc.h:36`) is `yacc stack overflow` (`y.tab.c:347-348`), reset when the line is skipped; 500 nested braces parse and 501 fail. The diagnostic is `rc: [FILE:LINE: ]token TOKEN: MESSAGE` (`subr.c:27-46`), the token through `%q`, and the message is what `$status` becomes; the line is skipped to its newline.
- **The oracle.** `parse.tsv` adds 30 accepted rows and 8 rejected ones. `run.sh` now reads every table beside it and checks the accepted rows' stdout byte for byte and status, the rejected rows' nonzero status alone. **46 checked, 46 passed.**

## The production map

`syn.y` line → the node and the parser function. The doc on each node names the same lines.

| `syn.y` | production | node |
|---|---|---|
| 24-25 | `rc: \| line '\n'` | `Parser::line` → `Vec<Ast>` |
| 26-31 | `line`/`cmdsa` with `;` and `&` | `cmds(false)`; `&` wraps `Async` |
| 28-33 | `body`/`cmdsan` with newlines | `cmds(true)` |
| 34 | `brace: '{' body '}'` | `Ast::Brace` |
| 35 | `paren: '(' body ')'` | `Ast::Paren` |
| 36 | `assign: first '=' word` | `Ast::Assign` |
| 37-38 | `epilog` | `wrap_epilog` |
| 39-40 | `redir: REDIR word \| DUP` | `Redir`/`RedirKind` |
| 41 | `cmd: /* empty */` | `Ast::Empty` |
| 42 | `brace epilog` | `Ast::Redir` around the brace |
| 43-44 | `IF paren cmd` | `If { negated: false }` |
| 45 | `IF NOT cmd` | `If { negated: true }` |
| 46-55 | `FOR '(' word IN words ')' cmd` | `For { in_words: Some }` |
| 56-57 | `FOR '(' word ')' cmd` | `For { in_words: None }` |
| 58-59 | `WHILE paren cmd` | `Ast::While` |
| 60-61 | `SWITCH word brace` | `Ast::Switch { cases }` |
| 62 | `simple` | `Ast::Simple` |
| 63 | `TWIDDLE word words` | `Ast::Match` |
| 64-65 | `cmd ANDAND/OROR cmd` | `Ast::And`/`Ast::Or` |
| 66 | `cmd PIPE cmd` | `Ast::Pipe` |
| 67 | `redir cmd %prec BANG` | `Ast::Redir { body }` |
| 68 | `assign cmd %prec BANG` | `Brace([Assign, cmd])` |
| 69-70 | `BANG cmd`, `SUBSHELL cmd` | `Ast::Not`, `Ast::Subshell` |
| 71-72 | `FN words brace`, `FN words` | `Fn { body: Some/None }` |
| 73-75 | `simple: first [word\|redir]` | `Simple { words, redirs }` |
| 76-80 | `first`, `word: keyword\|comword\|word '^' word` | `word()` with `Caret`; a keyword is a `Literal` |
| 81 | `'$' word` | `Var` (a literal/quoted operand) or `VarOf` |
| 82 | `'$' word SUB words ')'` | `Subscript` (static ranges) or `SubscriptWords` |
| 83-84 | `'"' word`, `COUNT word` | `QJoin`/`QJoinOf`, `Count`/`CountOf` |
| 85 | `WORD` | `Literal`/`Quoted` (the token now says which) |
| 86-87 | `` '`' brace ``, `` '`' word brace `` | `Backquote { split }` |
| 88 | `'(' words ')'` | `WordExpr::List` |
| 89 | `REDIR brace` | `WordExpr::PipeFd` |
| 90-91 | `keyword`, `words` | a keyword is `Literal`; a list is `Vec<WordExpr>` |

## The quirks the EBNF cannot show

- **Free carets and `SUB`** are the lexer's (`lex.c:193-211`); the parser consumes them, so `a$b` is `Concat`, `$x(2)` is `Subscript`.
- **`=` is not a word character** (`lex.c:8-13`): `echo a=b` is a syntax error in the donor. plan9port's newer lexer accepts it (`echo a=b` prints `a=b`), so no oracle row uses `=` inside a word; the host pins the donor.
- **`if not` placement** is `code.c:204-210` plus the `iflast` rule at `code.c:391-394`: an `if (...)` sets it, a `NOT` whose body is an `if (...)` sets it, a `NOT` with a null body leaves it unchanged, a `;` root takes its leftmost command's type, and any other node clears it. It spans lines: `rcmain`'s `if not if(flag i){…}` … `if not if(~ $#* 0) …` and the blank line before `bootwinnt`'s `if not` both parse.
- **`case missing in switch`** is `code.c:417-428`: the body's first command must be an unquoted `case` simple; each later `case` starts a case, and the rest belongs to the one before. A case line's redirections are dropped (the model carries patterns only).
- **Epilog redirections** attach in source order, outermost first (`tree.c:90-99`): `{...} >[2]file`.
- **A prefix redirection or assignment takes the pipe level**, not an `&&` side (`%prec BANG`): `>x echo a | tr` wraps the pipe; `x=1 true | echo $x` assigns before the fork.
- **`<{cmd}`/`>{cmd}`** is a word (`syn.y:89`); a `REDIR` followed by `{` can be nothing else because a redirection needs a word. The donor's `Xpipefd` reads only `READ` as the reading side (`havefork.c:167`), so any other arrow writes; the `[fd]` decoration is dropped.
- **A here's body is read after the line** (`code.c:52` calls `readhere`; `here.c:49-110`): the sink reserves at the tag and fills after the newline, from the same source, bytes not runes, with `pprompt` per body line. A non-word tag is `Bad here tag` (`here.c:28-29`).
- **`$x($1)`** is real donor code (`rc/bin/dosmnt`): `Xsub` expands each range word and parses its digits at run time (`exec.c:758-807`), so a non-literal range keeps its word as `SubscriptWords`.

## The printer's deviation from `pcmd`

The donor keeps the user's text in every `SIMPLE` (`tree.c:105-125`) and `pcmd` re-renders the tree for `whatis`/`fn#`; ours renders an equivalent source. The differences: a literal is deglobbed and left unquoted (the lexer marks it again), a quoted word is always quoted, a name is quoted when it is not one `idchr` run, a here prints its tag instead of the temp file name (`pcmd.c:111-120`), an assignment prefix's command is in a brace, and a pipe's `[fd=fd]` follows `pcmd`'s order (`pcmd.c:138-145`). The pins prove semantic equality by parsing the printed text back; no gate pins function source bytes.

## Verification

| Check | Result |
|---|---|
| `nix develop -c cargo test --lib --manifest-path sys/src/libstd_r9/examples/rc/Cargo.toml` | **91 passed** (31 lexer/reader, 21 printer, 39 parser) |
| `nix develop -c cargo xtask test-user` | pass; `cmdlib: 37`; `rc` joins `USER_CORES` in 11-12 |
| `nix develop -c sh sys/src/libstd_r9/examples/rc/tests/oracle/run.sh` | **46 checked, 46 passed** (lex.tsv 8, parse.tsv 38) |
| donor scripts (`rc/bin` + `rc/lib`, 198 files including `rcmain`, `cpurc`, `termrc`) | 198/198 parse (a scratch run; not a committed test because the trees are outside the repo) |

## Deviations from Plan

### Auto-fixed / model additions

**1. [Rule 2 - missing critical functionality] `Token::Quoted`**
- **Found during:** Task 2's pins.
- **Issue:** 11-07's `Token::Word` held quoted and unquoted bytes alike, so the AST's `Quoted` was unrecoverable and the "a quoted word keeps its quote" round trip could not hold; the plan's Task 1 pin requires it.
- **Fix:** the lexer answers a single-quoted word as `Token::Quoted`; `lex.tsv` spells it `Q:`; the lexer's own pins stay green.
- **Files:** `token.rs`, `lex.rs`, `tests/oracle/lex.tsv`.

**2. [Rule 2 - missing critical functionality] the word-operand and dynamic-range forms**
- **Found during:** the donor-script check (`$$i` in `replica/defs`, `$x($1)` in `dosmnt`).
- **Issue:** `syn.y:81-84` take a *word* for `$`/`$#`/`$"`, and `Xsub` expands each range word; the plan's `Var/Count/QJoin(Vec<u8>)` and `SubscriptRange` cover the name-shaped cases only.
- **Fix:** `VarOf`/`CountOf`/`QJoinOf` for `$` of a word, `SubscriptWords` for a range list with an expression. Static ranges keep the plan's `SubscriptRange`. 11-09's `expand` must add one arm for each (a singleton expansion, deglob, lookup; and the range parse).
- **Files:** `ast.rs`, `parse.rs`.

**3. [Rule 1 - bug] `iflast` after empty and null-body commands**
- **Found during:** the donor scripts.
- **Issue:** an empty command's outcode returns without touching `iflast` (`code.c:389-394`), and a `NOT` with a null body is the one `else if(c0)` branch that does not run.
- **Fix:** `after_cmd` takes the previous flag; `cmd`/`cmd2` do not update it for `Empty`; the pins cover a blank line and `if not` / empty body / `if not`.

### Model shapes differing from the plan's letter (recorded for 11-09/11-10)

- `Ast::Empty` is the donor's null cmd; `PipeFd` is a `WordExpr` (a comword), not an `Ast`; there is no `Ast::Words` (lists are `Vec<WordExpr>` fields).
- An assignment prefix's command is a `Brace([Assign, cmd])`; a brace has no scope in rc.
- An inline redirection stays in `Simple::redirs` (the donor's `simplemung` moves it to the root; 11-10 applies the list in order).
- A case line's redirections are not represented; a backquote's split word must fold to bytes; braces/redirections written after a pipe-fd word are treated as the word it is.
- An `if not` is `If { negated: true }`, not the donor's `NOT` node; the placement rule is the same.

## Auth gates

None.

## Known stubs

None. Every node is produced by the parser, printed, and read back; the here sink is fully exercised through a recording sink (11-09 implements the file side).

## Threat surface

No new surface beyond the plan's threat model: the depth bound is enforced as an error (`T-11-24`), both placement errors are enforced with the donor's words (`T-11-25`), and the diagnostic text/status shape is pinned (`T-11-26`). No dependency was added and no parser generator exists (`T-11-SC`).

## Self-Check: PASSED

- files: `ast.rs`, `parse.rs`, `tests/oracle/parse.tsv`, `11-08-RED.log`, `11-08-SUMMARY.md`
- commits: 21a97446, 6434144c, c2b880e1, 76ad9cd9, 103d9eed
