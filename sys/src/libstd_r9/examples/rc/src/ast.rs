//! The AST — `rc.h`'s `tree` without the parse-stack scaffolding — and its
//! printer.
//!
//! `syn.y` builds one tree per command; the shapes that matter to the
//! interpreter are here as data: [`WordExpr`] is the donor's word subtree
//! (`WORD`, `$`, `$#`, `$"`, `SUB`, `^`, `` ` ``, `PAREN`), and [`Ast`] is
//! the command tree (`SIMPLE`, `ARGLIST`, `BRACE`, `PCMD`, `IF`, …).
//! Nothing here holds a process, a descriptor or a closure: 11-09's
//! `expand` and 11-10's interpreter walk it, and [`print`] renders it.
//!
//! Three shapes differ from `rc.h`'s tree, deliberately:
//!
//! - the donor writes a sequence as a right-nested `;` tree and a word
//!   list as a right-nested `WORDS` tree; here a sequence is a `Vec` in
//!   [`Ast::Brace`], [`Ast::Paren`] and the parser's line, and a word
//!   list is the `Vec<WordExpr>` in the node that carries it
//!   (`Match::patterns`, `For::in_words`, `Switch::cases`,
//!   `Subscript::ranges`).  There is no `Ast::Words`: no rc command is a
//!   bare word list.
//! - the donor's `PIPEFD` word node is [`WordExpr::PipeFd`], beside
//!   [`WordExpr::Backquote`]: both are words whose value comes from
//!   running a subtree (`syn.y:86-89`, `comword: REDIR brace`).
//! - a command may be empty (`cmd: /* empty */`, `syn.y:41`); the donor
//!   spells that as a null `tree *`, here it is [`Ast::Empty`], the
//!   no-op command.
//!
//! The printer exists for `whatis` and the `fn#` environment value
//! (`code.c`'s `Xfn` stores `fnstr(c1)`, `code.c:65-80`).  The donor
//! stores `pcmd`'s text in every `SIMPLE` node (`tree.c:105-125`) and
//! `pcmd` re-renders it; this printer renders an *equivalent* rc source,
//! not the bytes the user typed: `pcmd` prints a here document's temp
//! file name (`pcmd.c:111-120`), a literal is deglobbed and rendered
//! unquoted, and a prefix assignment's command is grouped in a brace
//! because the AST has no sequence node between them.  `parse.rs` pins
//! the equality by parsing the printed text back, so no gate pins
//! function source text byte for byte.

#[cfg(test)]
use std::borrow::Cow;

use r9_cmdlib::quote_rc_bytes;

use crate::lex::GLOB;

/// One element of a `$name(m-n)` subscript list (`exec.c:758-807`).
/// `m-`'s open end is `to: None`; a bare `m` is `from: m, to: Some(m)`.
/// One-based, as the donor's `subwords` counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct SubscriptRange {
    /// The first element, one-based.
    pub from: usize,
    /// The last element, one-based; `None` runs to the list's end.
    pub to: Option<usize>,
}

/// The direction of a `<{cmd}` / `>{cmd}` pipe-fd word (`exec.c:150-205`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PipeDir {
    /// `<{cmd}`: the main command reads the brace's output.
    Read,
    /// `>{cmd}`: the brace reads the main command's output.
    Write,
}

/// A word — `rc.h`'s word subtree, the donor's `tree` in word position.
///
/// A word is not a byte string: `$name` is a variable's list, `$#name` a
/// count, `$"name` a join, `$name(...)` a subscript, `^` a pairwise
/// concatenation, a backquote the output of a command split into words,
/// and a parenthesised list a list, all of which expand to lists at
/// execution time (`exec.c`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WordExpr {
    /// `WORD`: unquoted bytes, with the lexer's glob marks (`\001`)
    /// still in place.
    Literal(Vec<u8>),
    /// `'...'`: quoted bytes, no expansion and no glob marks.
    Quoted(Vec<u8>),
    /// `$name` (`Xdol`, `exec.c:673-699`), the name deglobbed.
    Var(Vec<u8>),
    /// `$#name` (`Xcount`, `exec.c:809-840`).
    Count(Vec<u8>),
    /// `$"name` (`Xqdol`, `exec.c:701-740`).
    QJoin(Vec<u8>),
    /// `$word` where `word` is not a plain name: the donor expands the
    /// word and requires one element before it looks the name up
    /// (`Xdol`).  `$$i` and `$'a.b'`'s general form.
    VarOf(Box<WordExpr>),
    /// `$#word` where `word` is not a plain name (`Xcount`).
    CountOf(Box<WordExpr>),
    /// `$"word` where `word` is not a plain name (`Xqdol`).
    QJoinOf(Box<WordExpr>),
    /// `$name(m-n …)` (`Xsub`, `exec.c:758-807`).
    Subscript {
        /// The name, a word because `$` takes a word (`syn.y:82`).
        name: Box<WordExpr>,
        /// The ranges, in source order.
        ranges: Vec<SubscriptRange>,
    },
    /// `$name(words)` where at least one range word is not a literal digit:
    /// the donor expands each word and parses its digits at run time
    /// (`subwords`, `exec.c:758-807`).  `$x($1)` in the donor's `dosmnt` is
    /// this form; a literal non-number (`$x(foo)`) is this form too, and its
    /// out-of-range result is dropped where the donor drops it.
    SubscriptWords {
        /// The name, a word because `$` takes a word (`syn.y:82`).
        name: Box<WordExpr>,
        /// The range words, in source order.
        words: Vec<WordExpr>,
    },
    /// `^` (`Xconc`, `exec.c:602-639`), left-flattened.
    Concat(Vec<WordExpr>),
    /// `` `word {cmd} `` (`Xbackq`, `havefork.c:77-152`): a brace
    /// command's output split on `split` (the lexer's `` `split{} ``
    /// word), or on `$ifs` when `split` is `None`.
    Backquote {
        /// The literal separator set, when written.
        split: Option<Vec<u8>>,
        /// The brace: always an [`Ast::Brace`].
        body: Box<Ast>,
    },
    /// `( words )` (`PAREN`): a parenthesised word list.
    List(Vec<WordExpr>),
    /// `<{cmd}` / `>{cmd}` (`PIPEFD`, `syn.y:89`): the pipe's descriptor
    /// name, `/fd/N`, produced by running the brace.
    PipeFd {
        /// Which end the main command keeps.
        dir: PipeDir,
        /// The brace: always an [`Ast::Brace`].
        body: Box<Ast>,
    },
}

/// The donor's redirection kinds (`APPEND`, `WRITE`, `READ`, `HERE`,
/// `DUPFD`, `CLOSE`, `RDWR`; `rc.h:79-85`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RedirKind {
    /// `<`
    Read,
    /// `>`
    Write,
    /// `>>`
    Append,
    /// `<>`
    ReadWrite,
    /// `>[fd0=fd1]` and `>[fd0=]` (`DUPFD` and `CLOSE`).
    ///
    /// The donor's lexer stores the written pair as `fd1=fd0` (read
    /// `lex.c`): `>[2=1]` gives `fd1 = 2` (the target) and
    /// `fd0 = 1` (the source), and `Xdup` emits `Dup(fd0, fd1)`.
    Dup {
        /// The `>[fd=]` close.
        close: bool,
    },
    /// `<<`: the body is collected at parse time and the handle names it
    /// (`here.c:23-41`).
    Here {
        /// The tag was quoted: the body is literal (`here.c:59`).
        quoted: bool,
        /// The sink's handle for the collected body.
        handle: usize,
    },
}

/// One redirection (`REDIR` and `DUP` tokens, `syn.y:39-40`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Redir {
    /// The kind (`rtype`).
    pub kind: RedirKind,
    /// The donor tree's first descriptor (`fd0`): the target of `<`,
    /// `>`, `>>`, `<>` and `<<`, and the **source** of a dup
    /// (`>[fd0]` becomes a copy of `fd1`).
    pub fd0: u32,
    /// The donor tree's second descriptor (`fd1`): only a dup uses it,
    /// as the target (`lex.c` reads `>[fd1=fd0]`).
    pub fd1: u32,
    /// The file or here tag; `None` for a [`RedirKind::Dup`], which needs
    /// no word.
    pub target: Option<WordExpr>,
}

/// A command — the donor's tree in command position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Ast {
    /// The empty command (`cmd: /* empty */`, `syn.y:41`): a no-op.
    Empty,
    /// `first word … redir …` (`SIMPLE`/`ARGLIST`).
    Simple {
        /// The words, first word first.
        words: Vec<WordExpr>,
        /// The redirections written anywhere in the command; the donor
        /// percolates them to the `SIMPLE`'s root (`tree.c:100-125`).
        redirs: Vec<Redir>,
    },
    /// `first = word` (`syn.y:36`).  A prefix assignment's command is the
    /// next element of the surrounding sequence.
    Assign {
        /// The name.
        name: WordExpr,
        /// The value.
        value: WordExpr,
    },
    /// `{ body }` (`BRACE`, `syn.y:34`): grouping, no new scope.
    Brace(Vec<Ast>),
    /// `( body )` (`PCMD`, `syn.y:35`): a condition or a command group.
    Paren(Vec<Ast>),
    /// `@ cmd` (`SUBSHELL`, `syn.y:70`).
    Subshell(Box<Ast>),
    /// `if (cond) body` and `if not body` (`syn.y:43-45`).  The donor's
    /// `if not` is a `NOT` node with no condition (`code.c:204-210`).
    If {
        /// `if not`: the body runs when the last `if` was false.
        negated: bool,
        /// The condition paren; `None` for `if not`.
        cond: Option<Box<Ast>>,
        /// The body.
        body: Box<Ast>,
    },
    /// `for (name in words) body` and `for (name) body` (`syn.y:46-57`).
    /// `in_words: None` is the implicit `$*` loop; `Some(vec![])` is
    /// `for (name in )`, a loop over the empty set.
    For {
        /// The loop variable.
        name: WordExpr,
        /// The list, when `in` was written.
        in_words: Option<Vec<WordExpr>>,
        /// The body.
        body: Box<Ast>,
    },
    /// `while (cond) body` (`syn.y:58-59`).
    While {
        /// The condition paren.
        cond: Box<Ast>,
        /// The body.
        body: Box<Ast>,
    },
    /// `switch word { case … }` (`syn.y:60-61`, `code.c:417-466`).
    Switch {
        /// The subject word.
        subject: WordExpr,
        /// The cases, in source order: each case's patterns and body.
        cases: Vec<(Vec<WordExpr>, Vec<Ast>)>,
    },
    /// `fn words` (remove) and `fn words { body }` (define)
    /// (`syn.y:71-72`; `Xfn`/`Xdelfn`, `code.c:181-195`).
    Fn {
        /// The name; a list when more than one name was written.
        name: WordExpr,
        /// The brace body; `None` removes (`Xdelfn`).
        body: Option<Box<Ast>>,
    },
    /// `~ subject patterns` (`TWIDDLE`, `syn.y:63`).
    Match {
        /// The subject.
        subject: WordExpr,
        /// The patterns.
        patterns: Vec<WordExpr>,
    },
    /// `left && right` (`ANDAND`, `syn.y:64`).
    And {
        /// The left side.
        left: Box<Ast>,
        /// The right side.
        right: Box<Ast>,
    },
    /// `left || right` (`OROR`, `syn.y:65`).
    Or {
        /// The left side.
        left: Box<Ast>,
        /// The right side.
        right: Box<Ast>,
    },
    /// `! cmd` (`BANG`, `syn.y:69`).
    Not(Box<Ast>),
    /// `left | right` (`PIPE`, `syn.y:66`), with the lexer's descriptors.
    Pipe {
        /// The left side.
        left: Box<Ast>,
        /// The right side.
        right: Box<Ast>,
        /// `PIPE`'s first descriptor: the left side's descriptor for
        /// `|` and `|[fd]`; the right side's descriptor for `|[fd0=fd1]`
        /// (`lex.c` stores the written pair as `fd1=fd0`).
        fd0: u32,
        /// `PIPE`'s second descriptor: the left side's descriptor for
        /// `|[fd0=fd1]`, and `0` otherwise.  The interpreter gives `fd0`
        /// to the left and `fd1` to the right, as `Xpipe` does.
        fd1: u32,
    },
    /// `cmd &` (`syn.y:31`): async.
    Async(Box<Ast>),
    /// `redir cmd` (`syn.y:67`): a redirection that scopes a command.
    Redir {
        /// The redirection.
        redir: Redir,
        /// The command it scopes.
        body: Box<Ast>,
    },
}

/// Remove the lexer's glob marks: `GLOB*`, `GLOB?`, `GLOB[` and
/// `GLOBGLOB` lose the mark (`glob.c`'s `deglob`; the inverse of
/// `lex.c:362-368`).  A mark that guards no metacharacter is data.
pub fn deglob(bytes: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == GLOB && at + 1 < bytes.len() {
            let next = bytes[at + 1];
            if matches!(next, b'*' | b'?' | b'[' | GLOB) {
                out.push(next);
                at += 2;
                continue;
            }
        }
        out.push(bytes[at]);
        at += 1;
    }
    out
}

/// `a`'s text, an equivalent rc source.  The donor's `pcmd` for the
/// tree; see the module doc for where it deliberately differs.
pub fn print(ast: &Ast) -> Vec<u8> {
    let mut out = Vec::new();
    print_ast(ast, &mut out);
    out
}

/// A sequence's text: the commands separated by `;`.  The parser's line
/// and a brace/paren body are sequences.
pub fn print_sequence(cmds: &[Ast]) -> Vec<u8> {
    let mut out = Vec::new();
    print_commands(cmds, &mut out);
    out
}

/// One word's text.
pub fn print_word(word: &WordExpr) -> Vec<u8> {
    let mut out = Vec::new();
    print_word_into(word, &mut out);
    out
}

fn print_commands(cmds: &[Ast], out: &mut Vec<u8>) {
    let mut first = true;
    for cmd in cmds {
        if matches!(cmd, Ast::Empty) {
            continue;
        }
        if !first {
            out.push(b';');
        }
        print_ast(cmd, out);
        first = false;
    }
}

fn print_ast(ast: &Ast, out: &mut Vec<u8>) {
    match ast {
        Ast::Empty => {}
        Ast::Simple { words, redirs } => {
            let mut first = true;
            for word in words {
                if !first {
                    out.push(b' ');
                }
                print_word_into(word, out);
                first = false;
            }
            for redir in redirs {
                if !first {
                    out.push(b' ');
                }
                print_redir(redir, out);
                first = false;
            }
        }
        Ast::Assign { name, value } => {
            print_word_into(name, out);
            out.push(b'=');
            print_word_into(value, out);
        }
        Ast::Brace(cmds) => {
            out.push(b'{');
            print_commands(cmds, out);
            out.push(b'}');
        }
        Ast::Paren(cmds) => {
            out.push(b'(');
            print_commands(cmds, out);
            out.push(b')');
        }
        Ast::Subshell(body) => {
            out.extend_from_slice(b"@ ");
            print_ast(body, out);
        }
        Ast::If { negated: true, body, .. } => {
            out.extend_from_slice(b"if not ");
            print_ast(body, out);
        }
        Ast::If { negated: false, cond, body } => {
            out.extend_from_slice(b"if");
            if let Some(cond) = cond {
                print_ast(cond, out);
            }
            out.push(b' ');
            print_ast(body, out);
        }
        Ast::For { name, in_words, body } => {
            out.extend_from_slice(b"for(");
            print_word_into(name, out);
            if let Some(words) = in_words {
                out.extend_from_slice(b" in ");
                print_words(words, out);
            }
            out.extend_from_slice(b") ");
            print_ast(body, out);
        }
        Ast::While { cond, body } => {
            out.extend_from_slice(b"while");
            print_ast(cond, out);
            out.push(b' ');
            print_ast(body, out);
        }
        Ast::Switch { subject, cases } => {
            out.extend_from_slice(b"switch ");
            print_word_into(subject, out);
            out.extend_from_slice(b" {");
            for (index, (patterns, body)) in cases.iter().enumerate() {
                if index > 0 {
                    out.push(b';');
                }
                out.extend_from_slice(b"case");
                for pattern in patterns {
                    out.push(b' ');
                    print_word_into(pattern, out);
                }
                if !body.is_empty() {
                    out.push(b';');
                    print_commands(body, out);
                }
            }
            out.push(b'}');
        }
        Ast::Fn { name, body } => {
            out.extend_from_slice(b"fn ");
            print_word_into(name, out);
            if let Some(body) = body {
                out.push(b' ');
                print_ast(body, out);
            }
        }
        Ast::Match { subject, patterns } => {
            out.extend_from_slice(b"~ ");
            print_word_into(subject, out);
            for pattern in patterns {
                out.push(b' ');
                print_word_into(pattern, out);
            }
        }
        Ast::And { left, right } => {
            print_ast(left, out);
            out.extend_from_slice(b" && ");
            print_ast(right, out);
        }
        Ast::Or { left, right } => {
            print_ast(left, out);
            out.extend_from_slice(b" || ");
            print_ast(right, out);
        }
        Ast::Not(body) => {
            out.extend_from_slice(b"! ");
            print_ast(body, out);
        }
        Ast::Pipe { left, right, fd0, fd1 } => {
            print_ast(left, out);
            out.push(b'|');
            if *fd1 != 0 {
                out.push(b'[');
                out.extend_from_slice(fd1.to_string().as_bytes());
                out.push(b'=');
                out.extend_from_slice(fd0.to_string().as_bytes());
                out.push(b']');
            } else if *fd0 != 1 {
                out.push(b'[');
                out.extend_from_slice(fd0.to_string().as_bytes());
                out.push(b']');
            }
            print_ast(right, out);
        }
        Ast::Async(body) => {
            print_ast(body, out);
            out.push(b'&');
        }
        Ast::Redir { redir, body } => {
            print_redir(redir, out);
            if !matches!(**body, Ast::Empty) {
                out.push(b' ');
                print_ast(body, out);
            }
        }
    }
}

fn print_words(words: &[WordExpr], out: &mut Vec<u8>) {
    for (index, word) in words.iter().enumerate() {
        if index > 0 {
            out.push(b' ');
        }
        print_word_into(word, out);
    }
}

fn print_redir(redir: &Redir, out: &mut Vec<u8>) {
    let fd = |out: &mut Vec<u8>, fd0: u32, skip: u32| {
        if fd0 != skip {
            out.push(b'[');
            out.extend_from_slice(fd0.to_string().as_bytes());
            out.push(b']');
        }
    };
    match redir.kind {
        RedirKind::Read => {
            out.push(b'<');
            fd(out, redir.fd0, 0);
        }
        RedirKind::Write => {
            out.push(b'>');
            fd(out, redir.fd0, 1);
        }
        RedirKind::Append => {
            out.extend_from_slice(b">>");
            fd(out, redir.fd0, 1);
        }
        RedirKind::ReadWrite => {
            out.extend_from_slice(b"<>");
            fd(out, redir.fd0, 0);
        }
        RedirKind::Here { .. } => {
            out.extend_from_slice(b"<<");
            fd(out, redir.fd0, 0);
        }
        RedirKind::Dup { close } => {
            out.extend_from_slice(b">[");
            if close {
                out.extend_from_slice(redir.fd0.to_string().as_bytes());
                out.push(b'=');
            } else {
                out.extend_from_slice(redir.fd1.to_string().as_bytes());
                out.push(b'=');
                out.extend_from_slice(redir.fd0.to_string().as_bytes());
            }
            out.push(b']');
        }
    }
    if let Some(target) = &redir.target {
        print_word_into(target, out);
    }
}

fn print_word_into(word: &WordExpr, out: &mut Vec<u8>) {
    match word {
        WordExpr::Literal(bytes) => print_literal(bytes, out),
        WordExpr::Quoted(bytes) => print_quoted_into(bytes, out),
        WordExpr::Var(name) => {
            out.push(b'$');
            print_name(name, out);
        }
        WordExpr::Count(name) => {
            out.extend_from_slice(b"$#");
            print_name(name, out);
        }
        WordExpr::QJoin(name) => {
            out.extend_from_slice(b"$\"");
            print_name(name, out);
        }
        WordExpr::VarOf(word) => {
            out.push(b'$');
            print_word_into(word, out);
        }
        WordExpr::CountOf(word) => {
            out.extend_from_slice(b"$#");
            print_word_into(word, out);
        }
        WordExpr::QJoinOf(word) => {
            out.extend_from_slice(b"$\"");
            print_word_into(word, out);
        }
        WordExpr::Subscript { name, ranges } => {
            out.push(b'$');
            print_word_into(name, out);
            out.push(b'(');
            for (index, range) in ranges.iter().enumerate() {
                if index > 0 {
                    out.push(b' ');
                }
                out.extend_from_slice(range.from.to_string().as_bytes());
                match range.to {
                    Some(to) if to == range.from => {}
                    Some(to) => {
                        out.push(b'-');
                        out.extend_from_slice(to.to_string().as_bytes());
                    }
                    None => out.push(b'-'),
                }
            }
            out.push(b')');
        }
        WordExpr::SubscriptWords { name, words } => {
            out.push(b'$');
            print_word_into(name, out);
            out.push(b'(');
            print_words(words, out);
            out.push(b')');
        }
        WordExpr::Concat(parts) => {
            for (index, part) in parts.iter().enumerate() {
                if index > 0 {
                    out.push(b'^');
                }
                print_word_into(part, out);
            }
        }
        WordExpr::Backquote { split, body } => {
            out.push(b'`');
            if let Some(split) = split {
                out.extend_from_slice(&quote_rc_bytes(split));
            }
            print_ast(body, out);
        }
        WordExpr::List(words) => {
            out.push(b'(');
            print_words(words, out);
            out.push(b')');
        }
        WordExpr::PipeFd { dir, body } => {
            out.push(match dir {
                PipeDir::Read => b'<',
                PipeDir::Write => b'>',
            });
            print_ast(body, out);
        }
    }
}

/// A literal: its glob-marked bytes stay unquoted, because the lexer marks
/// them again when the text is read back; anything the lexer would not
/// read as one word (or would mark) is a quoted run, joined with `^`.
fn print_literal(bytes: &[u8], out: &mut Vec<u8>) {
    let mut pieces: Vec<(bool, Vec<u8>)> = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let byte = bytes[at];
        let (raw, take) = if byte == GLOB {
            match bytes.get(at + 1) {
                Some(&next) if matches!(next, b'*' | b'?' | b'[' | GLOB) => (Some(next), 2),
                _ => (None, 1),
            }
        } else if is_word_byte(byte) && !matches!(byte, b'*' | b'?' | b'[') {
            (Some(byte), 1)
        } else {
            (None, 1)
        };
        match raw {
            Some(byte) => push_piece(&mut pieces, true, &[byte]),
            None => push_piece(&mut pieces, false, &bytes[at..at + take]),
        }
        at += take;
    }
    for (index, (raw, piece)) in pieces.iter().enumerate() {
        if index > 0 {
            out.push(b'^');
        }
        if *raw {
            out.extend_from_slice(piece);
        } else {
            print_quoted_into(piece, out);
        }
    }
}

fn push_piece(pieces: &mut Vec<(bool, Vec<u8>)>, raw: bool, bytes: &[u8]) {
    if let Some((last_raw, last)) = pieces.last_mut()
        && *last_raw == raw
    {
        last.extend_from_slice(bytes);
        return;
    }
    pieces.push((raw, bytes.to_vec()));
}

/// `bytes` in single quotes, each quote doubled: [`quote_rc_bytes`]'s rule
/// with quoting forced, because a [`WordExpr::Quoted`] must stay quoted.
fn print_quoted_into(bytes: &[u8], out: &mut Vec<u8>) {
    out.push(b'\'');
    for &byte in bytes {
        if byte == b'\'' {
            out.push(b'\'');
        }
        out.push(byte);
    }
    out.push(b'\'');
}

fn print_name(name: &[u8], out: &mut Vec<u8>) {
    if !name.is_empty() && name.iter().all(|&byte| is_id_byte(byte)) {
        out.extend_from_slice(name);
    } else {
        print_quoted_into(name, out);
    }
}

/// `wordchr` over a byte (`lex.c:8-13`).
fn is_word_byte(byte: u8) -> bool {
    byte >= 0x80
        || !matches!(
            byte,
            b'\n'
                | b' '
                | b'\t'
                | b'#'
                | b';'
                | b'&'
                | b'|'
                | b'^'
                | b'$'
                | b'='
                | b'`'
                | b'\''
                | b'{'
                | b'}'
                | b'('
                | b')'
                | b'<'
                | b'>'
        )
}

/// `idchr` over a byte (`lex.c:19-30`).
fn is_id_byte(byte: u8) -> bool {
    byte >= 0x80 || (byte > b' ' && !b"!\"#$%&'()+,-./:;<=>?@[\\]^`{|}~".contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lit(bytes: &[u8]) -> WordExpr {
        WordExpr::Literal(bytes.to_vec())
    }

    fn quoted(bytes: &[u8]) -> WordExpr {
        WordExpr::Quoted(bytes.to_vec())
    }

    fn simple(words: Vec<WordExpr>) -> Ast {
        Ast::Simple { words, redirs: Vec::new() }
    }

    fn echo(args: &[&[u8]]) -> Ast {
        let mut words = vec![lit(b"echo")];
        words.extend(args.iter().map(|word| lit(word)));
        simple(words)
    }

    fn brace(cmds: Vec<Ast>) -> Ast {
        Ast::Brace(cmds)
    }

    fn word_text(word: WordExpr) -> String {
        String::from_utf8(print_word(&word)).expect("the printer writes ascii here")
    }

    fn ast_text(ast: Ast) -> String {
        String::from_utf8(print(&ast)).expect("the printer writes ascii here")
    }

    #[test]
    fn a_literal_is_deglobbed_and_left_unquoted() {
        assert_eq!(word_text(lit(b"abc")), "abc");
        assert_eq!(
            word_text(lit(b"a\x01*b")),
            "a*b",
            "the glob mark is the lexer's, not the word's"
        );
        assert_eq!(word_text(lit(b"\x01?")), "?", "a marked metacharacter stays unquoted");
        assert_eq!(word_text(lit(b"a\x01\x01")), "a\x01", "a literal mark is one byte");
    }

    #[test]
    fn a_quoted_word_keeps_its_quote() {
        assert_eq!(word_text(quoted(b"abc")), "'abc'", "a quoted word is always quoted");
        assert_eq!(word_text(quoted(b"")), "''");
        assert_eq!(word_text(quoted(b"it's")), "'it''s'");
        assert_eq!(word_text(quoted(b"a b")), "'a b'");
        assert_eq!(word_text(quoted(b"*")), "'*'", "a quoted star does not glob");
    }

    #[test]
    fn a_name_is_quoted_only_when_it_is_not_one_idchr_run() {
        assert_eq!(word_text(WordExpr::Var(b"x".to_vec())), "$x");
        assert_eq!(word_text(WordExpr::Var(b"*".to_vec())), "$*");
        assert_eq!(word_text(WordExpr::Var(b"1".to_vec())), "$1", "a numeric name is $*(n)");
        assert_eq!(word_text(WordExpr::Var(b"a.b".to_vec())), "$'a.b'");
        assert_eq!(word_text(WordExpr::Var(b"".to_vec())), "$''");
        assert_eq!(word_text(WordExpr::Count(b"x".to_vec())), "$#x");
        assert_eq!(word_text(WordExpr::QJoin(b"x".to_vec())), "$\"x");
        assert_eq!(word_text(WordExpr::QJoin(b"a b".to_vec())), "$\"'a b'");
    }

    #[test]
    fn the_general_dollar_forms_print_their_word() {
        assert_eq!(word_text(WordExpr::VarOf(Box::new(WordExpr::Var(b"i".to_vec())))), "$$i");
        assert_eq!(
            word_text(WordExpr::CountOf(Box::new(WordExpr::QJoin(b"x".to_vec())))),
            "$#$\"x"
        );
        assert_eq!(
            word_text(WordExpr::QJoinOf(Box::new(WordExpr::List(vec![lit(b"a"), lit(b"b")])))),
            "$\"(a b)"
        );
    }

    #[test]
    fn a_subscript_prints_its_ranges() {
        let name = Box::new(lit(b"x"));
        assert_eq!(
            word_text(WordExpr::Subscript {
                name: name.clone(),
                ranges: vec![SubscriptRange { from: 2, to: Some(2) }],
            }),
            "$x(2)"
        );
        assert_eq!(
            word_text(WordExpr::Subscript {
                name: name.clone(),
                ranges: vec![SubscriptRange { from: 2, to: None }],
            }),
            "$x(2-)"
        );
        assert_eq!(
            word_text(WordExpr::Subscript {
                name: name.clone(),
                ranges: vec![
                    SubscriptRange { from: 1, to: Some(3) },
                    SubscriptRange { from: 5, to: Some(9) },
                ],
            }),
            "$x(1-3 5-9)"
        );
        assert_eq!(
            word_text(WordExpr::SubscriptWords { name, words: vec![WordExpr::Var(b"1".to_vec())] }),
            "$x($1)",
            "a range the donor expands at run time keeps its word"
        );
    }

    #[test]
    fn a_concat_prints_between_carets() {
        assert_eq!(
            word_text(WordExpr::Concat(vec![lit(b"a"), lit(b"b"), quoted(b"c d")])),
            "a^b^'c d'"
        );
    }

    #[test]
    fn a_backquote_prints_its_split_and_its_brace() {
        let body = Box::new(brace(vec![echo(&[b"p", b"q"])]));
        assert_eq!(
            word_text(WordExpr::Backquote { split: None, body: body.clone() }),
            "`{echo p q}"
        );
        assert_eq!(
            word_text(WordExpr::Backquote { split: Some(b":".to_vec()), body }),
            "`:{echo p q}"
        );
    }

    #[test]
    fn a_list_prints_in_parens() {
        assert_eq!(word_text(WordExpr::List(Vec::new())), "()");
        assert_eq!(
            word_text(WordExpr::List(vec![WordExpr::Var(b"n".to_vec()), lit(b"x")])),
            "($n x)"
        );
        assert_eq!(
            word_text(WordExpr::List(vec![quoted(b"% "), quoted(b"\t")])),
            "('% ' '\t')",
            "the checker's prompt shape"
        );
    }

    #[test]
    fn a_pipefd_word_prints_its_direction_and_brace() {
        let body = Box::new(brace(vec![echo(&[b"hi"])]));
        assert_eq!(
            word_text(WordExpr::PipeFd { dir: PipeDir::Read, body: body.clone() }),
            "<{echo hi}"
        );
        assert_eq!(word_text(WordExpr::PipeFd { dir: PipeDir::Write, body }), ">{echo hi}");
    }

    #[test]
    fn a_simple_prints_its_words_and_redirections() {
        assert_eq!(ast_text(echo(&[b"hi"])), "echo hi");
        let redir = Redir { kind: RedirKind::Write, fd0: 2, fd1: 0, target: Some(lit(b"file")) };
        assert_eq!(
            ast_text(Ast::Simple { words: vec![lit(b"echo"), lit(b"hi")], redirs: vec![redir] }),
            "echo hi >[2]file",
            ">[2]file is a redirection whose target is a Literal"
        );
    }

    #[test]
    fn an_assign_prints_its_value_as_a_word() {
        let assign = |name: &[u8], value: WordExpr| Ast::Assign { name: lit(name), value };
        assert_eq!(
            ast_text(assign(b"prompt", WordExpr::List(vec![quoted(b"% "), quoted(b"\t")]),)),
            "prompt=('% ' '\t')"
        );
        assert_eq!(
            ast_text(assign(b"path", WordExpr::List(vec![lit(b"."), lit(b"/bin")]),)),
            "path=(. /bin)"
        );
        assert_eq!(ast_text(assign(b"n", WordExpr::List(Vec::new()))), "n=()");
        assert_eq!(
            ast_text(assign(b"n", WordExpr::List(vec![WordExpr::Var(b"n".to_vec()), lit(b"x")]))),
            "n=($n x)"
        );
        assert_eq!(
            ast_text(assign(b"svcportfound", WordExpr::Var(b"d".to_vec()))),
            "svcportfound=$d"
        );
    }

    #[test]
    fn a_brace_and_a_paren_print_their_sequences() {
        assert_eq!(ast_text(brace(vec![echo(&[b"a"]), echo(&[b"b"])])), "{echo a;echo b}");
        assert_eq!(ast_text(Ast::Paren(vec![echo(&[b"a"])])), "(echo a)");
    }

    #[test]
    fn the_control_forms_print_as_the_donor_reads_them() {
        let cond = |cmd: Ast| Some(Box::new(Ast::Paren(vec![cmd])));
        assert_eq!(
            ast_text(Ast::If {
                negated: false,
                cond: cond(echo(&[b"a"])),
                body: Box::new(echo(&[b"b"])),
            }),
            "if(echo a) echo b"
        );
        assert_eq!(
            ast_text(Ast::If { negated: true, cond: None, body: Box::new(echo(&[b"b"])) }),
            "if not echo b"
        );
        assert_eq!(
            ast_text(Ast::While {
                cond: Box::new(Ast::Paren(vec![echo(&[b"a"])])),
                body: Box::new(echo(&[b"b"])),
            }),
            "while(echo a) echo b"
        );
        assert_eq!(
            ast_text(Ast::For {
                name: lit(b"i"),
                in_words: Some(vec![lit(b"a"), lit(b"b")]),
                body: Box::new(simple(vec![lit(b"echo"), WordExpr::Var(b"i".to_vec())])),
            }),
            "for(i in a b) echo $i"
        );
        assert_eq!(
            ast_text(Ast::For {
                name: lit(b"i"),
                in_words: None,
                body: Box::new(simple(vec![lit(b"echo"), WordExpr::Var(b"i".to_vec())])),
            }),
            "for(i) echo $i"
        );
        assert_eq!(
            ast_text(Ast::For {
                name: lit(b"i"),
                in_words: Some(Vec::new()),
                body: Box::new(echo(&[b"x"])),
            }),
            "for(i in ) echo x",
            "an empty in-list is a loop over nothing, not the implicit $*"
        );
    }

    #[test]
    fn a_switch_prints_its_cases() {
        let ast = Ast::Switch {
            subject: WordExpr::Var(b"x".to_vec()),
            cases: vec![
                (vec![lit(b"a")], vec![echo(&[b"yes"])]),
                (vec![lit(b"\x01*")], vec![echo(&[b"def"])]),
                (Vec::new(), vec![echo(&[b"none"])]),
            ],
        };
        assert_eq!(ast_text(ast), "switch $x {case a;echo yes;case *;echo def;case;echo none}");
    }

    #[test]
    fn a_fn_prints_its_name_and_its_body_or_its_absence() {
        assert_eq!(
            ast_text(Ast::Fn {
                name: lit(b"f"),
                body: Some(Box::new(brace(vec![echo(&[b"hi"])]))),
            }),
            "fn f {echo hi}"
        );
        assert_eq!(ast_text(Ast::Fn { name: lit(b"f"), body: None }), "fn f", "no body removes");
        assert_eq!(
            ast_text(Ast::Fn {
                name: WordExpr::List(vec![lit(b"a"), lit(b"b")]),
                body: Some(Box::new(brace(Vec::new()))),
            }),
            "fn (a b) {}",
            "fn words defines every name; a list carries the plural"
        );
    }

    #[test]
    fn a_match_prints_its_subject_and_patterns() {
        assert_eq!(
            ast_text(Ast::Match {
                subject: WordExpr::Var(b"x".to_vec()),
                patterns: vec![lit(b"a"), lit(b"\x01*")],
            }),
            "~ $x a *"
        );
    }

    #[test]
    fn the_operators_print_as_the_donor_spells_them() {
        let a = || Box::new(echo(&[b"a"]));
        let b = || Box::new(echo(&[b"b"]));
        assert_eq!(ast_text(Ast::And { left: a(), right: b() }), "echo a && echo b");
        assert_eq!(ast_text(Ast::Or { left: a(), right: b() }), "echo a || echo b");
        assert_eq!(ast_text(Ast::Not(a())), "! echo a");
        assert_eq!(ast_text(Ast::Subshell(a())), "@ echo a");
        assert_eq!(ast_text(Ast::Pipe { left: a(), right: b(), fd0: 1, fd1: 0 }), "echo a|echo b");
        assert_eq!(
            ast_text(Ast::Pipe { left: a(), right: b(), fd0: 2, fd1: 0 }),
            "echo a|[2]echo b"
        );
        assert_eq!(
            ast_text(Ast::Pipe { left: a(), right: b(), fd0: 1, fd1: 2 }),
            "echo a|[2=1]echo b",
            "lex.c stores `[2=1]` as fd1=2, fd0=1; the printer puts them back in order"
        );
        assert_eq!(ast_text(Ast::Async(a())), "echo a&");
    }

    #[test]
    fn a_redirection_command_prints_its_redirection_then_its_body() {
        let redir = Redir { kind: RedirKind::Write, fd0: 2, fd1: 0, target: Some(lit(b"file")) };
        assert_eq!(
            ast_text(Ast::Redir { redir, body: Box::new(echo(&[b"cmd"])) }),
            ">[2]file echo cmd"
        );
        let dup = Redir { kind: RedirKind::Dup { close: false }, fd0: 1, fd1: 2, target: None };
        assert_eq!(
            ast_text(Ast::Redir { redir: dup, body: Box::new(echo(&[b"cmd"])) }),
            ">[2=1] echo cmd"
        );
        let here = Redir {
            kind: RedirKind::Here { quoted: true, handle: 7 },
            fd0: 0,
            fd1: 0,
            target: Some(quoted(b"EOF")),
        };
        assert_eq!(
            ast_text(Ast::Redir { redir: here, body: Box::new(empty()) }),
            "<<'EOF'",
            "a here redirection prints its tag"
        );
    }

    fn empty() -> Ast {
        Ast::Empty
    }

    #[test]
    fn the_empty_command_prints_nothing() {
        assert_eq!(ast_text(empty()), "");
    }

    #[test]
    fn a_sequence_prints_with_semicolons() {
        assert_eq!(print_sequence(&[echo(&[b"a"]), echo(&[b"b"])]), b"echo a;echo b");
        assert_eq!(print_sequence(&[empty(), echo(&[b"a"])]), b"echo a", "an empty command drops");
        assert_eq!(
            print_sequence(&[Ast::Async(Box::new(echo(&[b"a"]))), echo(&[b"b"])]),
            b"echo a&;echo b"
        );
    }

    #[test]
    fn the_checker_cases_print_their_shapes() {
        // The phase checker's WordExpr cases, one instantiation each.
        assert_eq!(word_text(lit(b"a")), "a");
        assert_eq!(word_text(WordExpr::QJoin(b"x".to_vec())), "$\"x");
        assert_eq!(
            word_text(WordExpr::Subscript {
                name: Box::new(lit(b"x")),
                ranges: vec![SubscriptRange { from: 2, to: Some(2) }],
            }),
            "$x(2)"
        );
        assert_eq!(word_text(WordExpr::Concat(vec![lit(b"a"), lit(b"b")])), "a^b");
        let backquote =
            WordExpr::Backquote { split: None, body: Box::new(brace(vec![echo(&[b"p"])])) };
        assert_eq!(
            ast_text(Ast::Assign { name: lit(b"y"), value: backquote }),
            "y=`{echo p}",
            "a backquote is a word on its own"
        );
        let (quoted_text, borrowed): (String, Cow<'_, [u8]>) = (
            String::from_utf8(print_quoted_bytes(b"a b")).expect("ascii"),
            quote_rc_bytes(b"plain"),
        );
        assert_eq!(quoted_text, "'a b'");
        assert_eq!(&*borrowed, b"plain");
    }

    // The printer's quoting helper, visible to the tests that pin it.
    fn print_quoted_bytes(bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        print_quoted_into(bytes, &mut out);
        out
    }
}
