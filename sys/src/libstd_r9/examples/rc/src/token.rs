//! The terminal tokens of `syn.y`, as `lex.c`'s `yylex` emits them.
//!
//! Every keyword is the donor's `klook` table (`var.c:37-50`), a whole
//! unquoted word: `!`, `@` and `~` are words that happen to be
//! keywords, not punctuation, so `echo !x` is a word and `echo ! x` is
//! the `BANG` terminal.  The redirections carry the donor `tree`'s
//! `rtype`, `fd0` and `fd1` (`rc.h:43-51`, `79-85`) because the
//! `[fd]`/`[fd=fd]`/`[fd=]` decorations are read by the lexer, not the
//! parser (`lex.c:246-333`).

/// `klook`'s keywords (`var.c:37-50`), each a whole unquoted word.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Keyword {
    /// `for`
    For,
    /// `in`
    In,
    /// `while`
    While,
    /// `if`
    If,
    /// `not`
    Not,
    /// `~` — the match command.
    Twiddle,
    /// `!` — negation.
    Bang,
    /// `@` — a subshell.
    At,
    /// `switch`
    Switch,
    /// `fn`
    Fn,
}

impl Keyword {
    /// The keyword a word's bytes name, or `None` when they name no
    /// keyword (`klook`, `var.c:51-63`).
    pub fn from_name(name: &[u8]) -> Option<Self> {
        Some(match name {
            b"for" => Self::For,
            b"in" => Self::In,
            b"while" => Self::While,
            b"if" => Self::If,
            b"not" => Self::Not,
            b"~" => Self::Twiddle,
            b"!" => Self::Bang,
            b"@" => Self::At,
            b"switch" => Self::Switch,
            b"fn" => Self::Fn,
            _ => return None,
        })
    }

    /// The keyword as it is written.
    pub fn name(self) -> &'static str {
        match self {
            Self::For => "for",
            Self::In => "in",
            Self::While => "while",
            Self::If => "if",
            Self::Not => "not",
            Self::Twiddle => "~",
            Self::Bang => "!",
            Self::At => "@",
            Self::Switch => "switch",
            Self::Fn => "fn",
        }
    }
}

/// The donor's redirection kinds (`rc.h:79-85`): `APPEND`, `WRITE`,
/// `READ`, `HERE`, `DUPFD`, `CLOSE`, `RDWR`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Rtype {
    /// `>>`
    Append,
    /// `>`
    Write,
    /// `<`
    Read,
    /// `<<`
    Here,
    /// `[n=m]`'s descriptor copy.
    DupFd,
    /// `[n=]`'s close.
    Close,
    /// `<>`
    Rdwr,
}

/// One token of `syn.y`'s terminal set.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Token {
    /// `WORD`: the bytes of an unquoted word, with glob marks (`\x01`)
    /// in place where `lex.c` put them.
    Word(Vec<u8>),
    /// A single-quoted word (`lex.c:334-355`): the bytes as written, no
    /// glob marks.  The donor keeps only a `quoted` flag on the word's
    /// tree; the parser needs the distinction to build
    /// `WordExpr::Quoted`, and `%q` of a `WORD` token cannot recover it.
    Quoted(Vec<u8>),
    /// A keyword read as a whole unquoted word.
    Keyword(Keyword),
    /// `;`
    Semi,
    /// `&`
    Amp,
    /// `&&`
    AndAnd,
    /// `||`
    OrOr,
    /// `^` — a written caret or the lexer's free one.
    Caret,
    /// `=`
    Equals,
    /// `(`
    LParen,
    /// `)`
    RParen,
    /// `{`
    LBrace,
    /// `}`
    RBrace,
    /// `$`
    Dollar,
    /// `$#` — `COUNT`.
    Count,
    /// `$"` — the `"` terminal.
    DQuote,
    /// `` ` ``
    Backquote,
    /// The `(` after a word, read as `SUB` (`lex.c:200-206`).
    Sub,
    /// `\n`
    Newline,
    /// The end of the input.
    End,
    /// `|`, with the donor `PIPE` tree's descriptors.
    Pipe {
        /// The reading and writing end the donor sets (`PIPE`: `fd0=1`,
        /// `fd1=0`; `[n]` sets `fd0`; `[n=m]` sets `fd0=1`, `fd1=n`).
        fd0: u32,
        /// The copy's source, when written.
        fd1: u32,
    },
    /// `>`, `>>`, `<`, `<<`, `<>`, with the donor `REDIR` tree's fields.
    Redir {
        /// The kind (`WRITE`, `APPEND`, `READ`, `HERE`, `RDWR`).
        rtype: Rtype,
        /// The descriptor the redirection uses.
        fd0: u32,
        /// The donor tree's unused third field, kept for its shape.
        fd1: u32,
    },
    /// The `[n=m]` and `[n=]` decorations of a `>` or `<`, the donor's
    /// `DUP` tree.
    Dup {
        /// `DUPFD` (copy) or `CLOSE`.
        rtype: Rtype,
        /// The descriptor to change.
        fd0: u32,
        /// The descriptor it copies from (`CLOSE` leaves it 0).
        fd1: u32,
    },
}
