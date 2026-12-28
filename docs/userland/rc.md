# `rc` language and shell

> **Status:** Current implementation; verification boundaries noted below.
> **Verified against:** 2026-12-28 source review; the host verification runs below are dated records and were not rerun for this documentation edit.
> **Scope:** The complete r9 `rc` language, process model, builtins, startup, environment, traps, and descriptor idioms. Interactive line editing, highlighting, completion, history, and Starship integration are extensions in [§17](#17-interactive-and-prompt-extensions), not additions to the base grammar. The full Starship TOML schema is outside this page.

`rc` is r9's Plan 9 shell. It is a list-oriented, byte-string language, not a POSIX shell with different punctuation. Its important distinctions are:

- every variable and every expanded word is a **list of words**;
- the empty list `()` differs from one empty word `''`;
- variables are not implicitly split on whitespace;
- adjacent source fragments concatenate, and `^` concatenates explicitly;
- command status is a message string, not necessarily an integer;
- functions, loops, builtins, and the right side of a pipeline run in the current shell process unless a construct explicitly forks.

The normative implementation is the Rust crate under [`sys/src/libstd_r9/examples/rc/`](../../sys/src/libstd_r9/examples/rc/). The main source map is:

| Area | Current source |
|---|---|
| Lexer, UTF-8 reader, tokens | [`lex.rs`](../../sys/src/libstd_r9/examples/rc/src/lex.rs), [`token.rs`](../../sys/src/libstd_r9/examples/rc/src/token.rs) |
| Grammar and AST | [`parse.rs`](../../sys/src/libstd_r9/examples/rc/src/parse.rs), [`ast.rs`](../../sys/src/libstd_r9/examples/rc/src/ast.rs) |
| Lists, variables, subscripts, concatenation, splitting | [`word.rs`](../../sys/src/libstd_r9/examples/rc/src/word.rs) |
| Globbing and pattern matching | [`glob.rs`](../../sys/src/libstd_r9/examples/rc/src/glob.rs) |
| Execution, pipelines, redirections, waiting | [`interp.rs`](../../sys/src/libstd_r9/examples/rc/src/interp.rs) |
| Here documents | [`here.rs`](../../sys/src/libstd_r9/examples/rc/src/here.rs) |
| Builtins | [`builtins.rs`](../../sys/src/libstd_r9/examples/rc/src/builtins.rs) |
| Startup and raw `/env` storage | [`startup.rs`](../../sys/src/libstd_r9/examples/rc/src/startup.rs), [`env.rs`](../../sys/src/libstd_r9/examples/rc/src/env.rs), [`main.rs`](../../sys/src/libstd_r9/examples/rc/src/main.rs) |
| Notes and traps | [`trap.rs`](../../sys/src/libstd_r9/examples/rc/src/trap.rs) |
| Staged startup script | [`xtask/fixtures/root/rc/lib/rcmain`](../../xtask/fixtures/root/rc/lib/rcmain) |
| Host oracle tables | [`lex.tsv`](../../sys/src/libstd_r9/examples/rc/tests/oracle/lex.tsv), [`parse.tsv`](../../sys/src/libstd_r9/examples/rc/tests/oracle/parse.tsv), [`expand.tsv`](../../sys/src/libstd_r9/examples/rc/tests/oracle/expand.tsv), [`exec.tsv`](../../sys/src/libstd_r9/examples/rc/tests/oracle/exec.tsv) |

The original porting analysis is preserved in the [base CLI research record](../../.planning/phases/11-stage-p2-track-p-base-cli/11-RESEARCH.md). Current source takes precedence where the implementation has since changed.

## 1. Evidence and example conventions

The lexer, parser, expansion engine, interpreter, builtins, startup, traps, and interactive extensions have host-side unit tests in the source tree. The `tests/oracle/` tables also record plan9port `rc` comparisons for portable behavior. Plan9port is not an oracle for r9-specific status text, `/env`, `rfork`, `#d/0`, `/fd/N`, note groups, or interactive prompts.

Two host verification runs were performed while preparing this page on 2026-12-27:

- `cargo test --lib` in `sys/src/libstd_r9/examples/rc/`: **382 passed, 0 failed**.
- `sh sys/src/libstd_r9/examples/rc/tests/oracle/run.sh` from the repository root: **87 rows checked, 87 passed, 0 failed**, using plan9port `rc` at `plan9port-0-unstable-2025-11-10`.

| Area | Implementation | Host evidence | QEMU aarch64 | QEMU x86_64 | minimega | Physical | Boundary for this page |
|---|---|---|---|---|---|---|---|
| Base lexer/parser/expansion | Present | Included in 382 unit tests and 87 passing oracle rows | Not assessed here | Not assessed here | Not assessed here | Not assessed here | No guest run is claimed |
| Processes, builtins, traps | Present | Included in 382 mock-`Sys` unit tests | Not assessed here | Not assessed here | Not assessed here | Not assessed here | Kernel-dependent examples are specified from source |
| Interactive extensions | Present | Included in 382 state-machine and storage tests | Not assessed here | Not assessed here | Not assessed here | Not assessed here | No live terminal claim |
| Starship glue | Present | Separate tests exist; not run for this page | Not assessed here | Not assessed here | Not assessed here | Not assessed here | Only the `rc` integration is covered |

Examples below are specification examples. Expected outputs are derived from the implementation or the oracle tables linked above. The verification runs cover the unit tests and oracle rows, **not every ad hoc example and not an r9 guest**. Commands such as `echo`, `cat`, and `cmp` are external programs, not additional shell builtins.

## 2. Source text and lexical rules

### 2.1 Bytes, runes, and words

The command reader consumes one byte at a time and decodes UTF-8 runes. Malformed, overlong, surrogate, out-of-range, and truncated sequences become U+FFFD (`Runeerror`). If an ASCII byte terminates a malformed sequence, that byte is pushed back and read as the next rune.

Expanded values are byte strings; the language does not require variable contents, pathnames, or command arguments to be valid UTF-8. Pattern matching and backquote splitting, however, advance by runes.

The input stream is deliberately unbuffered. This matters when a script, child, or a second open of `#d/0` continues reading the same underlying channel.

### 2.2 Spaces, newlines, and comments

- Space and tab separate words.
- Newline terminates a top-level command line and separates commands inside `{ ... }` and `( ... )`.
- `;` separates commands. A trailing `;` is allowed.
- `&` terminates the preceding command and makes it asynchronous.
- Newlines are skipped after `|`, `&&`, and `||`. The control forms also accept newlines before their bodies: after an `if`/`while` condition, a `for` header, `if not`, or a `switch` subject.
- An unquoted `#` starts a comment through the newline, even when it immediately follows a word.

```rc
echo one#this is a comment
echo two # so is this
echo '#not-a-comment'
```

Expected output:

```text
one
two
#not-a-comment
```

### 2.3 Single quotes; no general double-quote syntax

Single quotes preserve bytes literally and suppress keyword recognition, expansion, and glob marking. Two adjacent single quotes inside a quoted word represent one literal quote. There is no backslash escape inside quotes.

```rc
echo 'a b'
echo 'it''s literal'
echo '$x * # ;'
```

Expected output:

```text
a b
it's literal
$x * # ;
```

`''` is one empty word, not an empty list. At end of input, an unclosed quote produces the quoted word accumulated so far; a top-level parse can still fail because the line has no terminating newline.

Double quotes have no general quoting role. The two-byte sequence `$"` is the list-join operator, but a bare `"` is otherwise an ordinary word character. Use single quotes for literal text.

### 2.4 Backslash

Backslash has exactly one special case: outside quotes, backslash-newline becomes a space. In every other context it is a literal backslash.

```rc
echo one\
two
echo a\b
echo a\ b
```

The first command has two arguments, `one` and `two`. The second has the single argument `a\b`; the third has two arguments, `a\` and `b`. Backslash does **not** quote `$`, `*`, spaces, `#`, or `'`.

### 2.5 Ordinary word characters

An unquoted word ends at any of these ASCII delimiters:

```text
newline  space  tab  #  ;  &  |  ^  $  =  `  '  {  }  (  )  <  >
```

All non-ASCII runes are word characters. Notably, `!`, `@`, `~`, `"`, `[`, `]`, `*`, `?`, and backslash can occur in words, although some have additional meanings described below.

`=` is not a word character. Consequently, an embedded assignment-looking argument must be quoted or concatenated explicitly:

```rc
echo 'x=$y'
echo x^'=$y'
```

By contrast, `echo x=$y` leaves an `=` token in a position where the grammar rejects it.

### 2.6 Keywords

The complete reserved-word set is:

```text
for  in  while  if  not  ~  !  @  switch  fn
```

A keyword is recognized only as a whole, unquoted word. In word position after a command name, keywords are ordinary word values. Quoting always suppresses keyword recognition.

```rc
echo if 'if' !x
```

Expected output:

```text
if if !x
```

`case` is **not** a keyword. It is an ordinary simple-command word that the parser interprets specially while splitting a `switch` body.

### 2.7 Names after `$`

Immediately after `$`, `$#`, or `$"`, the lexer uses the narrower `idchr` alphabet rather than the ordinary word alphabet. An ASCII `idchr` is greater than space and is not in:

```text
!"#$%&'()+,-./:;<=>?@[\]^`{|}~
```

Non-ASCII runes and `*` are admitted. This explains both explicit and implicit concatenation:

```rc
$stem.c       # $stem ^ .c
$x^y          # $x ^ y
$x!$y         # $x ^ ! ^ $y, with no spaces
$'a.b'        # the variable whose name is a.b
```

A quoted name is useful when the variable name contains punctuation that `idchr` excludes. More general forms such as `$$i` expand the inner word first and then require a singleton variable name.

### 2.8 Free carets and subscript parentheses

When one word is immediately followed by another word-start character, the lexer inserts a caret. Thus these are equivalent:

```rc
a$b
a^$b
a'b'
a^'b'
```

Whitespace prevents the free caret: `a $b` is two words.

An unquoted `(` immediately after a word becomes a subscript token. It is meaningful after a `$` word, as in `$x(2)`. Parentheses separated by whitespace instead introduce a command group or word list according to context.

### 2.9 Internal glob marks

The lexer prefixes unquoted `*`, `?`, `[`, and a literal byte `0x01` with an internal `0x01` mark. Quoted words receive no marks. Expansion and matching use the marks to distinguish source metacharacters from identical bytes that arrived as data.

A practical consequence is that metacharacters stored in a variable or produced by a backquote are not re-lexed and do not become patterns:

```rc
x='*'
echo $x
```

Expected output is the literal `*`, not a directory listing. The internal deglob operation also recognizes `0x01` before `*`, `?`, `[`, or another `0x01` in a quoted word; this is an implementation detail relevant only to literal control-byte data, not ordinary quoted text.

### 2.10 Lexical limits

The token buffer is 8192 bytes. After reserved terminator and worst-case rune space, a token may contain at most **8183 bytes** (`TOKEN_MAX`); attempting to append beyond that reports `token buffer too short`. Internal glob marks count toward the limit.

## 3. Grammar and precedence

### 3.1 EBNF

This EBNF describes the implemented grammar. `WORD` and `QUOTED` are lexical words; `keyword` is accepted as a word only where the production says `word`. `NL-IN-BODY` means a newline accepted as a separator inside braces or command parentheses.

```ebnf
input          = { line } ;
line           = sequence NEWLINE ;
sequence       = [ command ]
                 { ( ";" | "&" | NL-IN-BODY ) [ command ] }
                 [ ";" | "&" ] ;

command        = command "&&" command
               | command "||" command
               | "!" pipe-command
               | "@" pipe-command
               | pipe-command ;

pipe-command   = pipe-command pipe pipe-command
               | command-form ;

command-form   = if-command
               | while-command
               | for-command
               | switch-command
               | match-command
               | function-command
               | brace [ redirection { redirection } ]
               | redirection pipe-command
               | assignment [ pipe-command ]
               | simple
               | empty ;

if-command     = "if" paren command
               | "if" "not" command ;
while-command  = "while" paren command ;
for-command    = "for" "(" word [ "in" { word } ] ")" command ;
switch-command = "switch" word brace ;
match-command  = "~" word { word } ;
function-command
               = "fn" { word } [ brace ] ;

assignment     = word "=" word ;
simple         = word { word | redirection } ;
brace          = "{" sequence "}" ;
paren          = "(" sequence ")" ;
empty          = /* no token */ ;

word           = word-atom { "^" word-atom } ;
word-atom      = WORD
               | QUOTED
               | keyword
               | "$" word-atom [ subscript ]
               | "$#" word-atom
               | "$\"" word-atom
               | backquote
               | word-list
               | pipe-fd-word ;

subscript      = SUB { word } ")" ;       /* SUB is adjacency "(" */
word-list      = "(" { word } ")" ;
backquote      = "`" brace
               | "`" ( WORD | QUOTED | keyword ) brace ;
pipe-fd-word   = "<" brace
               | ">" brace ;

redirection    = file-redirection | dup-redirection ;
file-redirection
               = ( "<" | ">" | ">>" | "<>" | "<<" )
                 [ "[" decimal "]" ] word ;
dup-redirection
               = ( ">" | "<" | "<>" )
                 "[" decimal "=" [ decimal ] "]" ;
pipe           = "|" [ "[" decimal [ "=" decimal ] "]" ] ;

switch-body    = case { case } ;
case           = "case" { word } sequence-before-next-case ;
```

The last two productions are descriptive rather than literal parser nonterminals: the parser first reads a normal brace body and then splits it at simple commands whose first word is `case`. A `switch` body must contain a `case` before any other command.

Here-document tags have an additional restriction: the tag must be one literal or quoted word, not a concatenation or other computed word.

### 3.2 Operator precedence

From lowest to highest:

| Level | Syntax | Associativity and meaning |
|---|---|---|
| Command sequence | newline, `;`, `&` | Sequential commands; `&` makes the preceding command asynchronous |
| Conditional | `&&`, `\|\|` | Same precedence, left-associative, short-circuiting |
| Prefix process operators | `!`, `@`, prefix redirection | Negate, subshell, or scope a redirection over the following pipe-level command |
| Pipeline | `\|` and decorated pipes | Left-associative; highest command-level binary operator |
| Concatenation | written or free `^` | Left-associative list concatenation |
| Dollar forms | `$`, `$#`, `$"` | Right-associative word forms |
| Subscript | `$name(...)` | Highest word-level postfix form |

Examples:

```rc
! echo one | cat             # !(echo one | cat)
@ { x=2 } | cat              # @ ({x=2} | cat)
~ a a && echo yes || echo no # (~ a a && echo yes) || echo no
echo a | cat | cat           # (echo a | cat) | cat
```

A prefix redirection likewise covers the pipe-level command:

```rc
>[2]/tmp/errors echo one | cat
```

The redirection scopes `echo one | cat`, not merely `echo one`.

### 3.3 Grouping

`{ commands }` groups commands without creating a scope or process. Redirections after the closing brace attach to the whole group:

```rc
{
    echo first
    echo second
} > /tmp/both
```

`( commands )` is a command group used by conditions and the grammar; it is not, by itself, a subshell. In word position, parentheses instead denote a list. Use `@ command` for process isolation.

## 4. Lists, variables, and all dollar forms

### 4.1 Lists and empty values

A parenthesized word list expands each element and flattens the results:

```rc
empty=()
one=''
many=(a '' c)
nested=(a (b c) d)
```

These values are respectively zero words, one empty word, three words, and four words. There is no implicit space joining until an operation such as `$"many`, `eval`, or command output requests it.

An absent variable expands to the empty list. Assigning `x=()` therefore makes `$x` disappear from an argument list:

```rc
x=()
echo before $x after
```

Expected output:

```text
before after
```

### 4.2 Assignment

```ebnf
name = value
```

The name must expand to exactly one word. The value is expanded and globbed. `*` is special: assigning to it replaces the positional argument list.

```rc
x=(a b c)
path=(. /bin)
*=(first second)
```

A prefix assignment followed by a command is parsed as an assignment followed by that command in a brace group. In the current interpreter it uses the same variable store and is not restored afterward; it is **not** a POSIX temporary environment assignment:

```rc
x=before
x=after echo $x
echo $x
```

Expected output under the current implementation:

```text
after
after
```

**Current deviation:** plan9port `rc` restores the outer value after the prefixed command (printing `after` then `before` for this example), but the current r9 AST interpreter has no corresponding restore step. Scripts that need command-local values must save and restore them explicitly or run in a subshell. This also affects prompt glue that writes `ifs='' { ... }`; see [§17.6](#176-prompt-functions-and-starship).

### 4.3 `$name`: ordinary and positional variables

`$name` returns the variable's complete list without splitting it.

```rc
x=(a 'b c' d)
echo $#x
echo $x
```

Expected output:

```text
3
a b c d
```

The second line contains three arguments; `echo` separates them with spaces when printing.

The variable `*` holds positional arguments. A nonzero, all-decimal name selects from that list, with origin 1:

| Form | Meaning |
|---|---|
| `$*` | All positional words |
| `$1`, `$2`, … | Positional word 1, 2, …, or the empty list if absent |
| `$0` | The ordinary variable named `0`, set by `.` to the script name; not `$*(0)` |
| `$#*` | Number of positional words |
| `$#1`, `$#2`, … | `1` if that positional word exists, otherwise `0` |
| `$#0` | Count of the ordinary variable named `0` |

```rc
*=(alpha beta)
echo $1 $2
echo $#1 $#3 $#*
echo $3 end
```

Expected output:

```text
alpha beta
1 0 2
end
```

### 4.4 `$#name`: list length

`$#name` always returns one word containing the decimal list length. An absent variable has length zero.

```rc
x=(a b c)
empty=()
echo $#x $#empty $#missing
```

Expected output:

```text
3 0 0
```

### 4.5 `$"name`: join into one word

`$"name` joins all components with one literal space and always returns exactly one word. Zero components produce one empty word; empty components retain their separating spaces.

```rc
x=(a '' b)
empty=()
echo $"x
echo $"empty
```

Expected output, including the blank second line:

```text
a  b

```

Use `$"x` when a list must become one argument. It is not a quoting operator and does not prevent later concatenation. Unlike `$n` and `$#n`, a numeric name in `$"n` is looked up as an ordinary variable name rather than as a positional argument.

### 4.6 Computed variable names

The operand of `$`, `$#`, or `$"` can itself be a dollar expression or another word atom. The computed name must expand to exactly one word or the operation fails with `variable name not singleton!`.

```rc
i=x
x=(a b)
echo $$i
echo $#$i
echo $"$i
```

Expected output:

```text
a b
2
a b
```

Quoted names handle punctuation, including on the left side of an assignment:

```rc
'a.b'=value
x='a.b'
echo $$x
echo $'a.b'
```

### 4.7 Subscripts

A subscript selects from a variable's list using one-based, inclusive ranges:

| Form | Selection |
|---|---|
| `$x(n)` | Element `n` |
| `$x(m-n)` | Elements `m` through `n`, inclusive |
| `$x(m-)` | Element `m` through the end |
| `$x(r1 r2 …)` | Concatenation of the selections in source order |

Out-of-range ranges are dropped. Zero is not a valid origin. An upper bound beyond the list is clamped to the end; a reversed range produces nothing.

```rc
x=(a b c d)
echo $x(2)
echo $x(2-3)
echo $x(3-)
echo $x(1 4)
echo $x(9) end
```

Expected output:

```text
b
b c
c d
a d
end
```

Range words that are not literal numeric ranges are expanded at execution time:

```rc
x=(a b c)
i=2
echo $x($i)
```

Expected output:

```text
b
```

The dynamic reader accepts a leading digit prefix, as the donor does; portable scripts should use clean numeric ranges. `$x()` has no ranges and therefore returns the empty list.

## 5. Concatenation and distribution

`^` joins corresponding bytes of two lists. Written and lexer-inserted carets have identical semantics.

Given left length `L` and right length `R`:

1. If both are zero, the result is empty.
2. If exactly one is zero, expansion fails with `null list in concatenation`.
3. If both lengths exceed one and differ, expansion fails with `mismatched list lengths in concatenation`.
4. If the lengths match, elements are paired by index.
5. If one side has one element, that element is distributed across the other nonempty list.

```rc
x=(a b)
y=(1 2)
echo prefix^$x
echo $x^suffix
echo $x^$y
```

Expected output:

```text
prefixa prefixb
asuffix bsuffix
a1 b2
```

Concatenation is byte concatenation within each resulting word; it does not insert spaces.

```rc
stem=/tmp/log
n=(1 2)
echo $stem^'.'^$n
```

Expected output:

```text
/tmp/log.1 /tmp/log.2
```

These fail rather than silently producing a scalar:

```rc
empty=()
echo x^$empty             # null list in concatenation

x=(a b c)
y=(1 2)
echo $x^$y                # mismatched list lengths in concatenation
```

## 6. Backquotes and `$ifs`

### 6.1 Ordinary backquotes

`` `{commands} `` runs the brace body in a child with standard output connected to a pipe. The parent reads all output, waits for the child, and splits the bytes on each rune in the first word of `$ifs`.

The staged `rcmain` initializes `$ifs` to space, tab, and newline when it is absent. Separator runs do not create empty words. Empty output produces the empty list.

```rc
words=`{echo alpha beta}
echo $#words
echo $words(1)
```

Expected output:

```text
2
alpha
```

Backquote output is data, not new source: it is not parsed again, expanded again, or given glob marks.

### 6.2 Explicit separator sets

`` `split{commands} `` uses the literal runes of `split` instead of `$ifs`:

```rc
fields=`:{echo -n 'a:b::c:'}
echo $#fields
echo $fields
```

Expected output:

```text
3
a b c
```

The separator is a **set**, not a multi-character delimiter string. An empty separator set leaves the entire output as one word, including newlines. Use a quoted empty split word:

```rc
text=`''{echo 'a b'}
echo $#text
```

Expected output:

```text
1
```

### 6.3 No implicit variable splitting

`$ifs` affects backquote output, not ordinary variable expansion:

```rc
x='a b'
echo $#x
y=`{echo 'a b'}
echo $#y
```

Expected output:

```text
1
2
```

## 7. Globbing and pattern matching

### 7.1 Pattern language

Unquoted source words support:

| Pattern | Meaning |
|---|---|
| `*` | Zero or more runes |
| `?` | Exactly one rune |
| `[abc]` | One rune in the class |
| `[a-z]` | One rune in the inclusive range |
| `[~abc]` | One rune not in the complemented class |

Ranges are rune-based; reversed endpoints are normalized. There is no special recursive `**` operator and no backslash escaping. Quote a metacharacter to make it literal.

### 7.2 Filename expansion

After word expansion, contexts marked as globbed in [§8.1](#81-expansion-contexts) expand marked patterns through the filesystem. Matching proceeds component by component through directories, and the final matches are sorted byte-wise.

If a pattern has no matches, it remains as one literal word with its internal marks removed. A word with no metacharacters is not stat-checked.

```rc
echo /bin/[ec]*
echo no-such-pattern-*
```

The second command prints the literal `no-such-pattern-*` if nothing matches.

Only the names `.` and `..` are protected by the leading-dot rule: a pattern not beginning with a literal `.` does not match those two entries. Other dotfiles **are** matched by `*`.

For a directory containing `.hidden`, `a`, and `b`:

```rc
echo *
```

Expected output:

```text
.hidden a b
```

Filename matching does not let a metacharacter cross `/`; each component is matched separately.

### 7.3 `~`: match without filesystem rules

```ebnf
~ subject pattern ...
```

The subject's expanded words are joined with single spaces. Patterns are expanded but not filename-globbed. The same matcher is used with no pathname `/` restriction and no special treatment of `.` or `..`.

`~` sets `$status` to the empty string on the first match and to `no match` otherwise.

```rc
~ /bin/rc '/bin/'*
echo $status
~ . *
echo $status
~ abc z*
echo $status
```

Expected output (two successful statuses print as two blank lines):

```text


no match
```

A successful unquoted `*` can match `/` and `.` in this context.

`~` is the match command, not home-directory expansion. `rc` does not expand `~/file`; use `$home^'/file'` or an explicit path.

### 7.4 `switch`

```rc
switch($subject) {
case pattern1 pattern2
    commands
case *
    default-commands
}
```

The subject is joined with spaces. Cases are tested in source order with the same matcher as `~`; the first matching case runs and the switch ends. There is no fallthrough. A case with no patterns never matches, so the usual default is `case *`, not bare `case`.

```rc
x=beta
switch($x) {
case alpha
    echo A
case beta gamma
    echo B
case *
    echo other
}
```

Expected output:

```text
B
```

A command before the first `case`, or a body with no `case`, is a parse error: `case missing in switch`.

## 8. Expansion order and command forms

### 8.1 Expansion contexts

Backquote and pipe-fd words run before the surrounding list algebra. After that, literals, lists, dollar forms, subscripts, and concatenation are evaluated. Filename globbing is then applied only where specified:

| Construct | Subject/name expansion | Value/list/pattern expansion |
|---|---|---|
| Simple command arguments | — | Expanded, then globbed |
| Assignment | Name: expanded, not globbed; must be singleton | Value: expanded, then globbed |
| `for` | Variable name: expanded, not globbed; singleton | `in` list: expanded, then globbed |
| `fn` | Names: expanded, then globbed | Body is stored, not executed |
| `~` | Subject: expanded, not globbed | Patterns: expanded, not globbed |
| `switch` | Subject: expanded, not globbed | Patterns: expanded, not globbed |
| Redirection target | — | Expanded, then globbed; must produce exactly one word |

A simple command whose words expand to no arguments fails with `empty argument list`.

### 8.2 Simple commands and lookup order

After expansion and redirection setup, command lookup is:

1. a shell function with that name;
2. if the first word is `builtin`, suppress function lookup and continue at the next word;
3. one of the eleven builtins;
4. an external program found directly or through `$path`.

Functions therefore shadow builtins and external commands. `builtin name ...` is the escape hatch for calling an actual builtin when a function of the same name exists. `builtin` is a dispatch prefix, not a twelfth entry in the builtin table.

### 8.3 Functions

Define a function with a brace body; remove it with no body:

```rc
fn greet {
    echo hello $1
}

greet world
fn greet
```

Expected output before removal:

```text
hello world
```

Several names can share one body:

```rc
fn (f g) { echo $* }
```

A function runs in the current process. Its positional list `$*` is replaced by the call arguments and restored on return; `$0` is not changed by an ordinary function call. Other variable assignments, function definitions, `cd`, and similar state changes persist.

### 8.4 `if` and `if not`

```rc
if(condition-command) body
if not body
```

The condition is a parenthesized command group. Its status determines whether the body runs.

`if not` is not a freestanding `else`: it is legal only after an `if (...)`, and runs when the most recent eligible `if` condition was false. Blank lines do not by themselves clear that state, but intervening commands and some nested forms do. Prefer keeping the pair adjacent.

```rc
if(~ $#x 0) echo empty
if not echo nonempty
```

For an `if` whose condition succeeded, the interpreter clears the `if not` state after running the body, so nested conditions inside the body do not accidentally invert the following `if not`.

### 8.5 `while`

```rc
while(condition-command) body
```

The condition runs before every iteration. A false condition ends the loop; a false body status does not, by itself, stop subsequent iterations unless `-e` or explicit control flow exits.

```rc
i=()
while(! ~ $#i 3) {
    i=($i x)
    echo $#i
}
```

Expected output:

```text
1
2
3
```

### 8.6 `for`

```rc
for(name in words) body
for(name) body
```

The first form iterates over the expanded and globbed list. The second iterates over a snapshot of `$*`. `for(name in )` iterates over the explicitly empty list, not over `$*`.

The loop variable is local to the loop: its previous value is restored afterward. Each iteration binds it to one word.

```rc
x=outer
for(x in a b) echo $x
echo $x
```

Expected output:

```text
a
b
outer
```

### 8.7 `&&`, `||`, and `!`

`&&` runs its right side only when the left status is true. `||` runs its right side only when the left status is false. If the right side is skipped, the left status remains.

`! command` runs the command and then sets status to `false` if it was true, or to the empty string if it was false.

```rc
~ a a && echo match || echo different
~ a b && echo match || echo different
! ~ a b
echo $status
```

Expected output:

```text
match
different

```

### 8.8 Braces, command parentheses, and subshells

Braces and command parentheses execute in the current shell. `@ command` forks a subshell, runs the command there, and waits. Changes to variables, functions, working directory, and descriptor tables in the child do not return to the parent.

```rc
x=one
@ { x=two; cd /tmp }
echo $x
```

Expected output:

```text
one
```

## 9. External commands, `$path`, and `exec`

A program name is used as written when it begins with `/`, `#`, `./`, or `../`, or when `$path` is empty. Otherwise, each `$path` element is prefixed in list order. An empty path component means the name as written.

```rc
path=(. /bin)
/bin/echo absolute
./local-command
'#c/cons'
```

The first successful `exec` does not return. If every candidate fails, the diagnostic uses the command name and the first candidate error; a forked child's status is `can't exec: ` followed by the final search reason. Allocation, `full`, and `i/o error` failures stop the search early.

The `exec` builtin applies active redirections and replaces the current shell process rather than forking:

```rc
exec /bin/echo done
```

If `exec` fails, it prints the diagnostic and returns to the following command. An external command in the final exit-next position may use the same in-place optimization; this does not change successful behavior.

## 10. Pipelines, asynchronous commands, and pipe-fd words

### 10.1 Ordinary pipelines

```rc
producer | consumer
```

The left side forks with pipe output on fd 1. The right side runs in the current shell with pipe input on fd 0. The parent waits for the left side after the right side finishes.

Because the right side is current-process code, its assignments and `cd` persist; the left side's do not:

```rc
x=before
echo ignored | { x=after }
echo $x
```

Expected output:

```text
after
```

Pipeline status is `left-status + "|" + right-status`, truncated to 128 bytes. Two successful sides therefore leave the true status `|`.

### 10.2 Decorated pipelines

| Form | Left side connected to pipe write | Right side connected to pipe read |
|---|---|---|
| `a \| b` | fd 1 | fd 0 |
| `a \|[n] b` | fd `n` | fd 0 |
| `a \|[n=m] b` | fd `n` | fd `m` |

Example:

```rc
echo error >[1=2] |[2] cat
```

The left command first sends stdout to stderr; the decorated pipe then carries that stderr stream into `cat`.

### 10.3 Asynchronous `&`

```rc
command &
```

The child receives stdin from `/dev/null` and enters its own note group. The parent records its decimal pid as the one-word `$apid` and continues without waiting.

```rc
long-running-command &
worker=$apid
wait $worker
```

`&` is a command terminator, not the POSIX `$!` mechanism; use `$apid`. There is no terminal job-control layer, `jobs` builtin, or job table beyond the shell's child-pid tracking.

### 10.4 `<{ ... }` and `>{ ... }`

These are **words** that run a brace body and expand to a descriptor pathname `/fd/N`:

| Word | Child connection | Main command normally uses the path for |
|---|---|---|
| `<{producer}` | Child stdout is the pipe write end | Reading producer output |
| `>{consumer}` | Child stdin is the pipe read end | Writing consumer input |

```rc
cat <{echo hello}
cmp <{echo same} <{echo same}
echo hello > >{cat}
```

The last example has two separate `>` tokens: the first redirects stdout, and the second supplies the `>{cat}` pipe-fd word as its target.

The descriptor remains open for the enclosing command's redirection lifetime. `/fd/N` is a pathname, not special shell syntax after expansion.

## 11. Redirections and descriptor duplication

### 11.1 File redirections

| Syntax | Default fd | Operation |
|---|---:|---|
| `<file` | 0 | Open for reading |
| `>file` | 1 | Create/truncate for writing, mode `0666` |
| `>>file` | 1 | Open for writing or create, then seek to end |
| `<>file` | 0 | Open read/write without creating |
| `<<tag` | 0 | Open the collected here-document file for reading |

An explicit decimal descriptor goes in brackets immediately after the arrow. There is no POSIX `2>file` spelling: `2` is an ordinary argument, so write `>[2]file`.

```rc
<[3]input
>[2]errors
>>[4]log
<>[5]channel
<<[7]EOF
```

A target is expanded and globbed, then must be exactly one word or `redirection requires singleton` is reported. Redirections may appear before the command, between arguments, after arguments, or after a brace group. They are applied left to right in source order and popped when the scoped command finishes.

```rc
>[2]/tmp/errors echo message
echo message >[2]/tmp/errors
{ echo one; echo two } > /tmp/both
```

### 11.2 Duplication and close

```ebnf
>[target=source]
>[target=]
```

The first form duplicates `source` onto `target`; the second closes `target`. The arrow can also be `<` or `<>`; the canonical meaning is descriptor duplication, not opening a file.

```rc
echo stdout >[2=1]              # fd 2 becomes a copy of fd 1
echo stderr >[1=2]              # fd 1 becomes a copy of fd 2
cat <[0=3]                      # fd 0 becomes a copy of fd 3
>[3=] echo fd3-is-closed
```

Order matters:

```rc
command > /tmp/log >[2=1]
```

First stdout is opened onto `/tmp/log`; then stderr is duplicated from that stdout.

Descriptor numbers are decimal and bounded by `i32::MAX`. Malformed decorations report `redirection syntax` or `pipe syntax`. Append and here-document arrows do not accept duplication decorations.

## 12. Here documents

### 12.1 Syntax and collection

```rc
cat <<EOF
body line one
body line two
EOF
```

The body begins after the newline terminating the command line and ends at a line exactly equal to the tag. Multiple here documents on one command line are collected in reservation order. The tag must be a single literal or quoted word.

Bodies are collected at parse time into `/tmp/hereXXXX.YYYY`, where `XXXX` is the low 16 bits of the pid in lowercase hex and `YYYY` is a per-shell serial, also low 16 bits. Files are created with mode `0666`. A writable `/tmp` is required.

The redirection opens the file and unlinks it when the redirection frame is popped. This deferred unlink is intentional for r9 file servers whose remove semantics differ from servers that keep an unlinked open channel alive.

### 12.2 Substitution

With an unquoted tag, the body supports only the donor's small substitution language:

- `$name`: variable components joined by single spaces;
- `$n`: positional argument `n`, for nonzero numeric `n`;
- `$$`: one literal dollar;
- a caret immediately after a substituted name is consumed to join text.

It does **not** perform full word expansion: count, join, subscript, backquote, and glob operators in the body are not evaluated by the here-document reader. Use `$$` whenever a literal dollar is required, including before `#` or `"`.

```rc
x=(one two)
cat <<EOF
$x
$1
$$HOME
$$#x
EOF
```

With `$1 = first`, the body is:

```text
one two
first
$HOME
$#x
```

With a quoted tag, every body byte is literal:

```rc
cat <<'EOF'
$x and $$ remain unchanged
EOF
```

There is no `<<-` tab-stripping form.

The reader uses 4096-byte chunks, reproducing the donor's long-line behavior. An unterminated final partial line at end of input is dropped rather than flushed.

## 13. Builtins

The exact builtin table is:

```text
cd  whatis  eval  exec  exit  shift  wait  .  finit  flag  rfork
```

### 13.1 `cd`

```ebnf
cd [directory]
```

With no argument, `cd` uses the first word of `$home`; an empty `$home` reports `Can't cd -- $home empty`.

With a relative argument, `cd` tries each `$cdpath` component. An empty component means the argument as written. If `$cdpath` is empty, only the argument itself is tried. Absolute arguments bypass `$cdpath`. A successful move through a nonempty component other than `.` prints the selected directory to stderr.

Failure prints `Can't cd directory: reason`; the initial failure status is `can't cd`. Too many arguments print `Usage: cd [directory]` and retain that failure status. In interactive shells, a successful change also attempts a best-effort write to `/dev/wdir` when that device exists.

```rc
cdpath=(. /usr /tmp)
cd /
cd
```

### 13.2 `whatis`

```ebnf
whatis name ...
```

For each name, `whatis` reports variables, functions, builtins, or the first executable found on `$path`:

```text
x=value
list=(one two)
fn f {echo hi}
builtin cd
/bin/echo
name: not found
```

Values are quoted with `rc` quoting rules. A name with both a variable and a function can produce both reports. A missing name prints `name: not found` to stderr and sets status `not found`, but later names are still examined. No arguments is an error with `Usage: whatis name ...`.

An executable must have at least one `0111` permission bit and must not be a directory.

### 13.3 `eval`

```ebnf
eval argument ...
```

Arguments are joined with single spaces and parsed as new `rc` input. At least one argument is required.

```rc
x=world
eval 'echo hello $x'
```

Expected output:

```text
hello world
```

Use quoting to control when expansion occurs: ordinary argument expansion happens before `eval`; the resulting text is then lexed and expanded again.

### 13.4 `exec`

```ebnf
exec command ...
```

Applies active redirections and executes in the current process. No argument is `empty argument list`. See [§9](#9-external-commands-path-and-exec).

### 13.5 `exit`

```ebnf
exit [status]
```

With one argument, sets `$status` to it and exits. With none, exits with the current status. With more than one, prints:

```text
Usage: exit [status]
Exiting anyway
```

and exits using the first supplied status. Before process exit, the main shell runs `sigexit` once if defined and flushes changed variables/functions to `/env`.

### 13.6 `shift`

```ebnf
shift [n]
```

Drops the first `n` positional words, defaulting to one. If `n` exceeds the count, the list becomes empty. A negative `n` clears the list. Successful shift sets an empty status.

```rc
*=(a b c)
shift
echo $*
shift 99
echo $#*
```

Expected output:

```text
b c
0
```

More than one argument prints `Usage: shift [n]` and sets `shift usage`. Numeric parsing follows the donor's `atoi` style: leading blanks, an optional sign, and a digit prefix.

### 13.7 `wait`

```ebnf
wait [pid]
```

`wait pid` waits for a child that this shell started and adopts its wait message as `$status`. `wait` with no argument waits for and drains the shell's remaining children without adopting each reaped status. Invalid syntax reports `Usage: wait [pid]`.

Plan 9 `await` returns any child, so the interpreter keeps a pid table and records statuses of other children reaped while waiting for a particular pid.

```rc
command &
p=$apid
wait $p
echo $status
```

### 13.8 `.`: read a script in the current shell

```ebnf
. [-i] file [argument ...]
```

The file is searched using `$path` and read in the current shell. During the script:

- `$0` is the file operand as written;
- `$*` is the supplied argument list;
- both are restored afterward;
- other state changes persist.

`-i` makes the dotted input interactive. Failure to open prints the file and a `.: can't open` diagnostic.

```rc
. /rc/lib/rcmain
. -i ./lib/profile
```

### 13.9 `finit`

```ebnf
finit
```

Reads `/env` and evaluates every nonempty `fn#name` entry as `rc` source. This imports inherited function definitions after the initial variable load. Failure to enumerate `/env` prints `rc: can't open /env: reason`.

### 13.10 `flag`

```ebnf
flag letter
flag letter ( + | - )
```

The one-argument form tests an option letter and sets status to empty when set or `flag not set` otherwise. The two-argument form sets (`+`) or clears (`-`) the letter.

```rc
if(flag i) echo interactive
flag x +
flag x -
```

Malformed forms report `Usage: flag [letter] [+-]`. Scripts can use additional single-byte flags for their own state.

### 13.11 `rfork`

```ebnf
rfork [letters]
```

With no argument, `rfork` requests new environment, namespace, and note groups (`RFENVG | RFNAMEG | RFNOTEG`). Letters select:

| Letter | Effect |
|---|---|
| `n` | New namespace (`RFNAMEG`) |
| `N` | New empty namespace (`RFCNAMEG`) |
| `e` | New environment group (`RFENVG`) |
| `E` | New empty environment group (`RFCENVG`) |
| `s` | New note group (`RFNOTEG`) |
| `f` | Copy the descriptor table (`RFFDG`) |
| `F` | New empty descriptor table (`RFCFDG`) |
| `m` | Refused: r9 does not implement `RFNOMNT` |

Unknown letters print `Usage: rfork [fnesFNEm]` and set `rfork usage`. Kernel failure sets `rfork failed`. Asking for `m` prints `rc: rfork ...: RFNOMNT is not implemented this era` and also sets `rfork failed`.

`rfork` changes the running shell; options such as `F` can remove the descriptors needed for further input and output.

## 14. Startup, `rcmain`, and environment

### 14.1 Invocation

```text
Usage: rc [-srdiIlxepvV] [-c arg] [-m command] [file [arg ...]]
```

Options can be clustered. `-c` and `-m` take the rest of their cluster or the next argument; repeating either is an error. `--` ends option parsing. Invalid options print the usage line and exit with `bad flags`.

| Option | Meaning |
|---|---|
| `-d` | Accepted for donor compatibility; no behavior |
| `-e` | Exit after a false status from a simple command or subshell when enabled for the current evaluation |
| `-i` | Interactive shell |
| `-I` | Clear `-i` and suppress automatic interactivity |
| `-l` | Login shell; `rcmain` reads `$home/lib/profile` in the applicable branches |
| `-p` | Privileged startup path: set `path=/bin` and skip `finit`/default-path setup |
| `-r` | Print each executed statement's canonical source form to stderr |
| `-s` | Before a subsequent line, print a false previous status as `status=...` |
| `-v` | Donor-compatible input-echo flag; see the limitation below |
| `-V` | Echo all input to stderr |
| `-x` | Print each expanded simple command's words to stderr before dispatch |
| `-c arg` | Store `arg` in `$cflag`; `rcmain` evaluates it |
| `-m path` | Use `path` instead of `/rc/lib/rcmain` as the startup script |

With no operands and a terminal on stdin, `-i` is selected unless `-I` is present. An `argv[0]` beginning with `-` forces login mode.

**Current `-v` limitation:** the lexer implements the donor's “echo after two dot commands” gate, but the current interpreter does not advance the dot counter. Use `-V` when unconditional input echo is required.

### 14.2 Bootstrap sequence

Startup performs these steps:

1. Parse options and detect terminal input.
2. Read raw variables from `/env`, initially skipping `fn#` entries.
3. Set `$pid`, `$cflag`, `$rcname`, and the initial positional list `$*`.
4. Install note handling.
5. Evaluate the equivalent of:

   ```rc
   * = $*
   . /rc/lib/rcmain $*
   exit
   ```

   `-m` substitutes its quoted path for `/rc/lib/rcmain`.

Even `-c` loads `rcmain`; it is not a bypass around startup.

### 14.3 `rcmain` defaults and branch selection

The staged [`rcmain`](../../xtask/fixtures/root/rc/lib/rcmain) begins with these language-level defaults:

| Variable | Default/action |
|---|---|
| `home` | `/` if absent |
| `ifs` | One word containing space, tab, and newline if absent |
| `prompt` | `('% ' '\t')` if absent; if one component exists, append a tab as the continuation prompt |
| `path` | `/bin` under `flag p`; otherwise import functions with `finit`, then use `(. /bin)` if still absent |
| `sigexit` | Removed with `fn sigexit`, preventing an inherited exit trap from running unexpectedly |

If `$rcname` matches `?.out`, the prompt becomes `('broken! ' '\t')`.

The current script also defines r9 boot-routing, activation, installer, and window-session functions. Those are system policy rather than language semantics; the source file is authoritative for their details.

Its final input selection is:

1. **`$#cflag` nonzero (`-c` was supplied):** optionally read the login profile, clear status, and `eval $cflag`. This branch is selected even when the supplied command string is one empty word.
2. **Otherwise interactive:** optionally read the login profile, run initial operands when supplied, apply the current rio window hook, then `. -i '#d/0'`.
3. **Otherwise noninteractive with no operands:** `. '#d/0'`.
4. **Otherwise:** clear status and `. $*`, treating the first operand as the script and the rest as its arguments.
5. `exit $status`.

### 14.4 Raw `/env` variables

Each variable is a file `/env/name`. Its value is each list word followed by NUL, including a trailing NUL after the last word:

```text
path=(. /bin)  =>  ".\0/bin\0"
```

On initial load, NUL bytes split the list, the final terminator is removed, and interior empty words survive. Empty files are skipped. `fn#` entries are skipped until `finit`.

Changed variables and functions are written before every external `exec` and at exit. Variable names containing NUL or `/` cannot be exported as one `/env` file. The implementation does not use `std::env` for list storage because that interface flattens embedded NULs to spaces.

An empty list is written as an empty `/env` file and is therefore absent when a later shell performs its initial load.

### 14.5 `fn#` function round-trip

A changed function named `f` is stored as `/env/fn#f` containing:

```rc
fn f {canonical-body-source}
```

The body printer emits equivalent `rc` source, not necessarily the original whitespace, quoting, or here-document spelling. Removing a function writes an empty `fn#` value. `finit` evaluates these entries to reconstruct functions in a new shell.

Function and variable inheritance still depends on the process environment group: a forked subshell has a private memory copy, while an external `exec` receives the flushed `/env` state according to its environment-group semantics.

### 14.6 Standard variables

| Name | Meaning |
|---|---|
| `*` | Positional argument list |
| `0` | Current dotted script's file operand |
| `status` | One-word status message |
| `pid` | Decimal pid captured at shell startup |
| `apid` | Decimal pid of the most recent asynchronous child |
| `path` | External command and dotted-file search list |
| `cdpath` | `cd` search list for relative operands |
| `home` | Default `cd` target and login-profile location |
| `ifs` | Backquote separator runes, taken from its first word |
| `prompt` | Primary and continuation prompt strings |
| `cflag` | `-c` argument, or empty |
| `rcname` | Startup `argv[0]` |

`$home` is not connected to `~` syntax; `~` is always the match command when used as a keyword.

### 14.7 Prompts

Interactive input writes prompts to stderr. `$prompt(1)` is the primary prompt and `$prompt(2)` is used for continuation lines. If the second component is absent, the interactive loop reuses the first.

The base prompt is just bytes; no prompt escapes are interpreted by the language. The `fn prompt` hook and Starship rendering are extensions in [§17.6](#176-prompt-functions-and-starship).

## 15. Notes, traps, `sigexit`, and DEL

### 15.1 Trap functions

The note handler records notes atomically and resumes the interrupted operation. The interpreter acts on pending traps after statements. Recognized prefixes and their functions are:

| Note prefix | Trap function | Default with no function |
|---|---|---|
| `exit` | `sigexit` | Exit |
| `hangup` | `sighup` | Exit |
| `interrupt` | `sigint` | Unwind to the interactive loop; stop a noninteractive run |
| `quit` | `sigquit` | Same unwind behavior as `sigint` |
| `alarm` | `sigalrm` | Exit |
| `kill` | `sigkill` | Exit |
| `sys: fp: ` | `sigfpe` | Exit |
| `term` | `sigterm` | Exit |

Define traps as ordinary functions:

```rc
fn sigint {
    echo interrupted >[2=1]
}

fn sigexit {
    echo leaving >[2=1]
}
```

A trap body receives a saved copy of `$*`, which is restored afterward. The active redirection stack is cleared before it runs. Repeated `interrupt` notes are coalesced while one is pending. Non-`sys: ` notes also mark the shell interrupted.

Thirty-two outstanding traps trigger `rc: Too many traps ...`, status `aborting`, and exit. Unknown notes are diagnosed as `rc: note: NOTE` and become the exit status. Unlike the donor's immediate default-note answer, this implementation records the unknown note, answers continue in the handler, and performs the diagnostic/exit at the next interpreter trap point.

### 15.2 `sigexit`

On normal shell exit in the original startup process, `sigexit` runs at most once before `/env` is flushed and the final status is passed to `exits(2)`. It can inspect or change `$status`. Child interpreter processes do not rerun the parent's one-time exit trap.

### 15.3 Console DEL

On r9's cooked console, DEL posts the note `interrupt` to the note groups of processes reading the console and causes the read to fail as interrupted. The interactive shell discards the partial parse and prompts again.

Foreground children inherit the shell's note group, so DEL can reach them. An asynchronous `&` child deliberately enters a new note group. The modern raw editor handles Ctrl-C as an editing interruption before the base parser sees a line; that is an extension behavior, not a second trap syntax.

There is no `trap` builtin. Signal handling is entirely through the `sig*` function names.

## 16. Status, pids, waiting, and descriptor pathnames

### 16.1 Status truth

`$status` is a one-word list containing a message. It is true exactly when every byte is either `0` or `|`; the empty string is therefore true.

| Status | Truth |
|---|---|
| `''` | True |
| `0`, `00`, `\|`, `0\|0\|` | True |
| `false` | False |
| `no match` | False |
| `can't exec: ...` | False |

A successful external command normally has an empty wait message. A pipeline joins the two messages with `|`; this explains why the truth rule accepts pipes and zeros. The combined status is capped at 128 bytes.

Users can assign status directly:

```rc
status=''
status='custom failure'
exit $status
```

### 16.2 `$pid`, `$apid`, and `wait`

`$pid` is set once from `getpid()` during startup. `$apid` changes only after a successful asynchronous fork. Foreground external commands and subshells are waited for automatically; asynchronous children remain available to `wait`.

While waiting for one pid, the interpreter may reap another child. It records that child's message for its own later wait instead of accidentally assigning it to the requested pid.

### 16.3 `#d/N`

`#d/N` is the kernel dup-device pathname for descriptor `N`. Opening it creates another descriptor referring to the same channel: the open file offset, pipe end, and related channel state are shared. It is not a copy of the file contents and not an independent offset.

Quote the pathname in `rc`, because unquoted `#` starts a comment:

```rc
. '#d/0'
. -i '#d/0'
cat < '#d/3'
```

`rcmain` uses `#d/0` to source standard input without moving script text through a separate argument channel. The unbuffered command reader prevents read-ahead from being stranded when the same channel is opened again.

### 16.4 `/fd/N`

`/fd/N` is the pathname spelling used by `<{...}` and `>{...}`. It works where `/fd` is bound to the dup device `#d`, as in the standard namespace. The shell returns the path as an ordinary word and keeps the descriptor alive for the command that needs it.

The two idioms have different purposes:

- `#d/N` is written by scripts to dup an existing descriptor by name;
- `/fd/N` is generated by the shell to hand a pipe-fd word to another command.

Neither requires a special variable or API in the language, but both require the descriptor to remain open in the child that opens the path.

## 17. Interactive and prompt extensions

Everything in this section is outside the donor base language. None of it changes the lexer, grammar, list algebra, or process rules specified above.

The implementation sources are [`line_edit.rs`](../../sys/src/libstd_r9/examples/rc/src/line_edit.rs), [`highlight.rs`](../../sys/src/libstd_r9/examples/rc/src/highlight.rs), [`complete.rs`](../../sys/src/libstd_r9/examples/rc/src/complete.rs), [`history.rs`](../../sys/src/libstd_r9/examples/rc/src/history.rs), [`prompt.rs`](../../sys/src/libstd_r9/examples/rc/src/prompt.rs), and [`config.rs`](../../sys/src/libstd_r9/examples/rc/src/config.rs).

### 17.1 Configuration resolution and format

Interactive configuration is resolved from:

1. nonempty `$RC_CONFIG`;
2. `/cfg/r9/current/svc/rc.cfg`;
3. built-in defaults when the file is missing.

The file is UTF-8 `key = value` text with `#` comments. Values include booleans, integers, quoted or bare strings, `null`, and lists such as `[ "history" "completion" ]`. Dotted camelCase keys and normalized snake_case aliases are accepted. Unknown keys are ignored for forward compatibility.

A malformed configuration currently falls back to the complete default configuration at the interactive call site rather than preventing the shell from starting.

Example:

```text
enable = true
lineEditor = "auto"
trueColor = true
syntaxHighlight.enable = true
syntaxHighlight.colors.commandValid = "#7aa2f7"
completions.enable = true
completions.menu = true
completions.dirs = [ "/lib/rc/completions" ]
autosuggest.enable = true
autosuggest.sources = [ "history" "completion" ]
history.enable = true
history.path = null
history.maxEntries = 10000
history.ignoreDuplicates = true
history.ignoreSpace = true
```

### 17.2 Raw editor activation and keys

`lineEditor` accepts:

- `auto`: raw editing only on a tty with `TERM=r9-rio`, `TERM=xterm-256color`, or `COLORTERM=truecolor`, and a successful `/dev/consctl` raw-mode probe;
- `raw`: request raw mode on a tty whenever the probe succeeds;
- `cooked`: always use the byte-at-a-time base reader.

`enable = false` also selects cooked behavior. Failure to enter raw mode falls back to cooked input.

| Key | Raw-editor action |
|---|---|
| Left/Right | Move by UTF-8 scalar; Right at end accepts all ghost text |
| Home / Ctrl-A | Start of line |
| End | End of line |
| Ctrl-E | Accept all ghost text, otherwise end of line |
| Alt-Right | Accept one word of ghost text |
| Backspace / Delete | Delete backward / forward |
| Ctrl-K | Delete through end of line |
| Ctrl-U | Delete before cursor |
| Ctrl-W | Delete previous whitespace-delimited word |
| Up/Down | Prefix-filtered history navigation, preserving the draft |
| Ctrl-R | Reverse substring history search; repeat to cycle |
| Enter | Accept search/menu selection or submit the line |
| Esc | Cancel search/menu preview |
| Tab | Complete or extend the common prefix; second Tab opens the menu |
| Tab/Down/Right in menu | Next candidate |
| Shift-Tab/Up/Left in menu | Previous candidate |
| Ctrl-C | Interrupt the edit |
| Ctrl-D | EOF on an empty buffer, otherwise delete forward |
| Bracketed paste | Insert pasted text with CR/CRLF normalized to newline |

The current interactive terminal adapter supplies an 80-column width to menu layout.

### 17.3 Highlighting and autosuggestions

Highlighting uses the same lexical classes as the parser and marks command-position words as valid or invalid by checking builtins, functions, and executable files on `$path`. The executable index is cached for two seconds and refreshed earlier if `$path` changes. Unclosed quotes, malformed redirects, and unbalanced delimiters receive the error role.

Configurable color roles are:

```text
commandValid  commandInvalid  keyword  variable  string  operator
redirect  comment  error  suggestion  menuSelectedBg  menuSelectedFg
```

Colors use `#RRGGBB`. `trueColor = true` emits 24-bit SGR; otherwise ANSI-16 approximations are used. Prompt width calculation ignores CSI and OSC sequences and accounts for combining, wide, emoji, and private-use glyphs when positioning the cursor.

Ghost suggestions are tried in `autosuggest.sources` order:

- `history`: newest history entry with the typed prefix;
- `completion`: completion common prefix, or a sole candidate.

They appear only at the end of a nonempty buffer with no active menu/search.

### 17.4 Completion

Completion covers:

- builtins, shell functions, and `$path` executables in command position;
- `/env` and in-memory variable names after `$`, `$#`, and `$"`;
- filesystem paths, quoted with `rc` rules and with `/` appended to directories;
- built-in argument/flag tables for `r9-rebuild`, `domctl`, `git`, `mount`, `bind`, `starship`, and `ls`;
- optional command files in `completions.dirs`.

For command `foo`, the loader tries `foo` then `foo.rc` in each configured directory. A completion file is whitespace-separated words, one or more per line; blank lines and comments are ignored. Candidates are sorted and deduplicated. One Tab inserts a sole candidate or extends the longest common prefix; a second opens the inline cycling menu when enabled.

### 17.5 Persistent history

History defaults to `$home/lib/rc_history`, or to explicit `history.path`. It is enabled only for the raw interactive editor. The file is one entry per newline, oldest first, capped to the newest `history.maxEntries` entries (allowed range 100 through 1,000,000).

- `ignoreDuplicates = true` moves a repeated entry to the newest position instead of keeping another copy.
- `ignoreSpace = true` skips entries beginning with ASCII whitespace.
- Empty entries are skipped.
- Writes occur only when an accepted entry changes history.

Up/Down navigation filters by the current buffer prefix. Ctrl-R performs newest-first substring search. Because storage is newline-delimited, multiline submitted buffers do not have a separate escaping format.

### 17.6 Prompt functions and Starship

Before each primary interactive prompt, if a shell function named `prompt` exists, `rc`:

1. sets `$r9_cmd_ms` to the previous command's elapsed milliseconds;
2. calls `fn prompt` with an empty positional list;
3. restores `$status` to its pre-hook value;
4. rereads `$prompt` for display.

A minimal hook is:

```rc
fn prompt {
    prompt=('r9> ' '\t')
}
```

`r9-starship` (also exposed as `/bin/starship`) is a separate prompt engine. `rc` does not parse `starship.toml`. Integration is ordinary `rc` glue generated by [`r9-starship init rc`](../../sys/src/libstd_r9/examples/r9-starship/src/daemon.rs) or by system generation, conceptually:

```rc
fn prompt {
    if(~ $#r9_cmd_ms 0) r9_cmd_ms=0
    ifs='' {
        prompt=`{/bin/starship prompt --status=$status --cmd-duration=$r9_cmd_ms}
    }
}
```

Daemon/auto mode uses `/srv/starship` when present and can fall back to one-shot `/bin/starship prompt`. The generated file must be dotted by a profile or other startup script; defining the function is what activates the hook.

**Current prefix-assignment interaction:** the generated `ifs='' { ... }` idiom relies on donor-style command-local assignment. The current interpreter instead leaves that assignment in force ([§4.2](#42-assignment)), so this glue also leaves `$ifs` empty after the prompt hook. To preserve ordinary backquote splitting under the current implementation, save and restore it explicitly:

```rc
fn prompt {
    if(~ $#r9_cmd_ms 0) r9_cmd_ms=0
    oldifs=$ifs
    ifs=''
    prompt=`{/bin/starship prompt --status=$status --cmd-duration=$r9_cmd_ms}
    ifs=$oldifs
}
```

The separate Starship engine resolves configuration in this order:

1. CLI `--config`;
2. `$STARSHIP_CONFIG`;
3. `$home/lib/starship.toml`;
4. `$home/.config/starship.toml`;
5. `/cfg/r9/current/svc/starship.toml`;
6. the built-in preset selected from `COLORTERM`.

Starship modules, styles, daemon protocol, and Nix options are not part of the `rc` language and are intentionally not specified here.

## 18. Implementation limits and compatibility notes

The following limits are part of the current implementation or its explicit r9 boundary:

| Area | Limit or deliberate behavior |
|---|---|
| Token length | 8183 bytes per lexical token, including internal glob marks |
| Parser nesting | 500 nested constructs; deeper input reports `yacc stack overflow` |
| Pipeline status | 128-byte combined status |
| Note record | Last note text capped at 128 bytes; 32 outstanding traps abort |
| Here-document reader | 4096-byte chunks; unterminated final partial line dropped |
| Descriptor decorations | Decimal descriptors through `i32::MAX` |
| `rfork m` | Refused because `RFNOMNT` is not implemented |
| Here documents | Require writable `/tmp`; unlink deferred until redirection-frame pop |
| `-v` | Dot counter is not currently advanced; `-V` is the reliable echo option |
| Prefix assignment | Current interpreter does not restore the donor/plan9port command-local value; affects `ifs='' { ... }` glue |
| Unknown notes | Handler resumes, then the interpreter diagnoses/exits at its next trap point |
| Function export | Canonical equivalent source, not original source bytes |
| Job control | Only `&`, `$apid`, `wait`, and `rfork`; no POSIX terminal job control |
| Raw editor | Terminal-dependent, cooked fallback, fixed 80-column menu width |
| History | Raw editor only; newline-delimited storage has no multiline escaping |

There is no POSIX `${...}`, `$(...)`, arithmetic expansion, `[[ ... ]]`, double-quote quoting, backslash escaping, tilde-home expansion, or `local` declaration. Use the corresponding `rc` forms: `$name`, backquote braces, lists and subscripts, `~`, single quotes, literal backslashes, `$home`, and loop/function scoping rules.

Finally, plan9port compatibility does not imply r9 compatibility for status messages, environment representation, notes, descriptor namespaces, or `rfork`. Scripts that depend on those facilities should use the rules in this page rather than Unix shell assumptions.
