//! The reader and the lexer — `io.c`'s `rutf` and `lex.c`'s `yylex`,
//! rule for rule.
//!
//! The command stream is read **one byte at a time** through [`Source`]:
//! a `.`, a re-opened `#d/0` or a child sharing the console
//! would lose bytes a buffer had already taken.  [`Reader`] decodes the
//! bytes to runes as the donor's `rutf` does, with one byte of pushback
//! for the ASCII byte that ends a malformed sequence, and [`Lexer`]
//! turns the runes into tokens as `yylex` does: free carets, glob marks
//! in the word bytes, single quotes, comments, backslash-newline and the
//! redirection scanner.
//!
//! The one thing not the donor's is the shape of an error: `yyerror`
//! counts a diagnostic and lets the parse continue where a Rust caller
//! gets [`LexError`], so the shell can report it and stop.

use std::fmt;
use std::io;

use crate::token::{Keyword, Rtype, Token};

/// The donor's glob mark (`rc.h:123`): in a word's bytes, `\x01` must
/// be followed by `*`, `?`, `[` or `\x01` for `deglob`.
pub const GLOB: u8 = 0x01;

/// The donor's `Runeself` (`libc.h`): at or above it a rune is not ASCII.
pub const RUNESELF: u32 = 0x80;

/// The donor's error rune (`libc.h:47`).
pub const RUNEERROR: char = '\u{FFFD}';

/// `NTOK` (`rc.h:75`): the token buffer's bytes.
pub const NTOK: usize = 8192;

/// `addutf`'s bound (`lex.c:173`): it refuses to write a rune once the
/// buffer holds `NTOK-1-UTFmax*2` bytes, leaving the worst rune room.
pub const TOKEN_MAX: usize = NTOK - 1 - 4 * 2;

/// The bytes the command stream is read from: one byte per call, `None`
/// at the end, an I/O error passed through.
pub trait Source {
    /// The next byte, `None` at the end of the input.
    fn read(&mut self) -> io::Result<Option<u8>>;
}

/// A [`Source`] over a byte slice — the host's tests and, later, a
/// string the shell evaluates.
pub struct Bytes<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Bytes<'a> {
    /// The stream of `bytes`.
    pub fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }
}

impl Source for Bytes<'_> {
    fn read(&mut self) -> io::Result<Option<u8>> {
        let byte = self.bytes.get(self.at).copied();
        self.at += usize::from(byte.is_some());
        Ok(byte)
    }
}

/// The donor's `rutf`: a [`Source`] decoded to runes, with one byte of
/// pushback for the ASCII byte that ended a malformed sequence.
#[derive(Debug)]
pub struct Reader<S: Source> {
    source: S,
    pushed: Option<u8>,
}

impl<S: Source> Reader<S> {
    /// A reader over `source`.
    pub fn new(source: S) -> Self {
        Self { source, pushed: None }
    }

    /// The next byte, from the pushback or the source.
    pub fn read_byte(&mut self) -> io::Result<Option<u8>> {
        match self.pushed.take() {
            Some(byte) => Ok(Some(byte)),
            None => self.source.read(),
        }
    }

    /// Put `byte` back: the next [`Reader::read_byte`] answers it.  One
    /// byte is all the donor's `rutf` ever pushes back.
    pub fn unread_byte(&mut self, byte: u8) {
        self.pushed = Some(byte);
    }

    /// The next rune, or `None` at the end of the input.  A malformed
    /// sequence (an impossible lead byte, an overlong or surrogate
    /// encoding, or one truncated by the end or by an ASCII byte) is
    /// [`RUNEERROR`], as `chartorune` reads it (`rune.c:27-75`); the
    /// ASCII byte that ended it is left for the next rune.
    pub fn read_rune(&mut self) -> io::Result<Option<char>> {
        let Some(first) = self.read_byte()? else {
            return Ok(None);
        };
        if first < 0x80 {
            return Ok(Some(first as char));
        }
        // `rutf`'s loop: read while the sequence is not yet complete,
        // stopping at the end or at an ASCII byte — which is pushed back
        // for the next rune (`io.c:106-116`).
        let mut buf = [first, 0, 0, 0];
        let mut len = 1;
        while !fullrune(&buf[..len]) {
            let Some(byte) = self.read_byte()? else {
                return Ok(Some(RUNEERROR));
            };
            if byte < 0x80 {
                self.unread_byte(byte);
                return Ok(Some(RUNEERROR));
            }
            buf[len] = byte;
            len += 1;
        }
        Ok(Some(decode(&buf[..len])))
    }

    /// The source, for a shell that owns it.
    pub fn source(&self) -> &S {
        &self.source
    }
}

/// The donor's `fullrune` (`rune.c:152-170`): the bytes a lead byte's
/// sequence needs before `chartorune` can read it.  An invalid lead's
/// range still asks for one to four bytes, as the donor's does.
fn fullrune(bytes: &[u8]) -> bool {
    let need = match bytes[0] {
        0x00..=0x7f => 1,
        0x80..=0xdf => 2,
        0xe0..=0xef => 3,
        _ => 4,
    };
    bytes.len() >= need
}

/// The donor's `chartorune` (`rune.c:27-75`): the rune `bytes` encode, or
/// [`RUNEERROR`] for an overlong, surrogate or out-of-range encoding.
fn decode(bytes: &[u8]) -> char {
    let first = bytes[0];
    if first < 0x80 {
        return first as char;
    }
    let (need, least) = match first {
        0xc0..=0xdf => (2, 0x80u32),
        0xe0..=0xef => (3, 0x800),
        0xf0..=0xf7 => (4, 0x1_0000),
        _ => return RUNEERROR,
    };
    if bytes.len() < need {
        return RUNEERROR;
    }
    let mut value = u32::from(first) & (0x7f >> need);
    for &byte in &bytes[1..need] {
        if byte & 0xc0 != 0x80 {
            return RUNEERROR;
        }
        value = (value << 6) | u32::from(byte & 0x3f);
    }
    if value < least || value > 0x10_ffff || (0xd800..=0xdfff).contains(&value) {
        return RUNEERROR;
    }
    char::from_u32(value).unwrap_or(RUNEERROR)
}

/// `wordchr` (`lex.c:8-13`): a rune in the alphabet of words.
fn wordchr(c: char) -> bool {
    (c as u32) >= RUNESELF
        || !matches!(
            c,
            '\n' | ' '
                | '\t'
                | '#'
                | ';'
                | '&'
                | '|'
                | '^'
                | '$'
                | '='
                | '`'
                | '\''
                | '{'
                | '}'
                | '('
                | ')'
                | '<'
                | '>'
        )
}

/// `idchr` (`lex.c:19-30`): a rune in the alphabet of `$` names — the
/// C compiler's identifier rule, with `*` and non-ASCII included.
fn idchr(c: char) -> bool {
    (c as u32) >= RUNESELF || (c > ' ' && !"!\"#$%&'()+,-./:;<=>?@[\\]^`{|}~".contains(c))
}

/// `addutf` (`lex.c:168-180`): append the rune unless the token buffer
/// has reached [`TOKEN_MAX`], which is the donor's `"token buffer too
/// short"`.
fn push_rune(out: &mut Vec<u8>, too_long: &mut bool, c: char) {
    if *too_long {
        return;
    }
    if out.len() >= TOKEN_MAX {
        *too_long = true;
        return;
    }
    let mut buf = [0u8; 4];
    out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
}

/// What the shell shows while the lexer runs: the prompt before a line
/// and the echoed input of `-v`/`-V` (`lex.c:99-114`, `95`).
pub trait Hooks {
    /// The prompt before a line: `1` for `$prompt(1)`, `2` for
    /// `$prompt(2)` thereafter (`lex.c:102-110`).
    fn prompt(&mut self, _line: u8) {}

    /// One input rune, echoed to the error stream.
    fn echo(&mut self, _c: char) {}
}

impl Hooks for () {}

/// A lexer's failure.  The donor's `yyerror` counts these and the parse
/// continues; here the caller gets one and decides.
#[derive(Debug)]
pub enum LexError {
    /// The command stream failed.
    Io(io::Error),
    /// `addutf`'s `"token buffer too short"` (`lex.c:175`): a word at or
    /// past [`TOKEN_MAX`] bytes.
    TokenTooLong,
    /// The redirection scanner's `"pipe syntax"` / `"redirection
    /// syntax"` (`lex.c:293-294`): a bad `[fd]`/`[fd=fd]`/`[fd=]`.
    Redirection {
        /// The scanner was reading a `|` (the donor says "pipe syntax").
        pipe: bool,
    },
}

impl fmt::Display for LexError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(error) => error.fmt(f),
            Self::TokenTooLong => f.write_str("token buffer too short"),
            Self::Redirection { pipe: true } => f.write_str("pipe syntax"),
            Self::Redirection { pipe: false } => f.write_str("redirection syntax"),
        }
    }
}

impl std::error::Error for LexError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            _ => None,
        }
    }
}

impl From<io::Error> for LexError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

/// `yylex`: one token per [`Lexer::next`].
#[derive(Debug)]
pub struct Lexer<S: Source, H: Hooks = ()> {
    reader: Reader<S>,
    hooks: H,
    /// `lex.c`'s `future`: the one-rune lookahead, `None` at the end.
    future: Option<char>,
    /// `getnext`'s static `peekc`: the rune a backslash put back.
    peekc: Option<char>,
    /// The rune last consumed (`lex.c:56`).
    lastc: Option<char>,
    /// The last token was `$`, `$#` or `"` (`lex.c:182`).
    lastdol: bool,
    /// The last token was a word (`lex.c:183`).
    lastword: bool,
    /// Whitespace (or a comment) was skipped before the last token.
    spaced: bool,
    /// Reading a `'...'` word (`lex.c:34`).
    inquote: bool,
    /// Reading a `#...` comment (`lex.c:35`).
    incomm: bool,
    /// The input ended (`runq->eof`).
    eof: bool,
    /// It is time for a prompt (`lex.c:33`).
    doprompt: bool,
    /// The shell is interactive (`runq->iflag`).
    interactive: bool,
    /// The first prompt is `$prompt(1)`; the rest are `$prompt(2)`.
    first_prompt: bool,
    /// `runq->lineno`: lines begun.
    lineno: u32,
    /// The dot commands run (`ndot`, `rc.h:143`): `-v` echoes after two.
    ndot: usize,
    /// `-v`
    verbose: bool,
    /// `-V`
    verbose_all: bool,
}

impl<S: Source> Lexer<S, ()> {
    /// A lexer over `source`, with no hooks and not interactive.
    pub fn new(source: S) -> Self {
        Self::with_hooks(source, ())
    }
}

impl<S: Source, H: Hooks> Lexer<S, H> {
    /// A lexer over `source` whose prompt and echo go to `hooks`.
    pub fn with_hooks(source: S, hooks: H) -> Self {
        Self {
            reader: Reader::new(source),
            hooks,
            future: None,
            peekc: None,
            lastc: None,
            lastdol: false,
            lastword: false,
            spaced: false,
            inquote: false,
            incomm: false,
            eof: false,
            doprompt: true,
            interactive: false,
            first_prompt: true,
            lineno: 0,
            ndot: 0,
            verbose: false,
            verbose_all: false,
        }
    }

    /// The next token (`yylex`, `lex.c:185-380`).
    #[allow(clippy::should_implement_trait)]
    pub fn next(&mut self) -> Result<Token, LexError> {
        self.spaced = false;
        let d = self.nextc()?;
        // The donor's free carets (`lex.c:193-211`): after a word, `(`
        // is `SUB`, and a word-start character is preceded by `^`.  The
        // lookahead is not consumed for the caret.
        if self.lastword {
            self.lastword = false;
            if d == Some('(') {
                self.advance()?;
                return Ok(Token::Sub);
            }
            if d.is_some_and(wordchr)
                || d == Some('\'')
                || d == Some('`')
                || d == Some('$')
                || d == Some('"')
            {
                return Ok(Token::Caret);
            }
        }
        self.spaced = self.skipwhite()?;
        let Some(c) = self.advance()? else {
            self.lastdol = false;
            return Ok(Token::End);
        };
        match c {
            '$' => {
                self.lastdol = true;
                if self.nextis('#')? {
                    return Ok(Token::Count);
                }
                if self.nextis('"')? {
                    return Ok(Token::DQuote);
                }
                Ok(Token::Dollar)
            }
            '&' => {
                self.lastdol = false;
                if self.nextis('&')? {
                    self.skip_newlines()?;
                    Ok(Token::AndAnd)
                } else {
                    Ok(Token::Amp)
                }
            }
            '|' => {
                self.lastdol = false;
                if self.nextis('|')? {
                    self.skip_newlines()?;
                    Ok(Token::OrOr)
                } else {
                    self.redirection('|')
                }
            }
            '<' | '>' => {
                self.lastdol = false;
                self.redirection(c)
            }
            '\'' => self.quoted_word(),
            _ if !wordchr(c) => {
                self.lastdol = false;
                Ok(match c {
                    '\n' => Token::Newline,
                    ';' => Token::Semi,
                    '^' => Token::Caret,
                    '=' => Token::Equals,
                    '`' => Token::Backquote,
                    '{' => Token::LBrace,
                    '}' => Token::RBrace,
                    '(' => Token::LParen,
                    ')' => Token::RParen,
                    // The delimiter set above is exhaustive; keep an
                    // impossible one as data rather than a panic.
                    other => Token::Word(vec![other as u8]),
                })
            }
            _ => self.word(c),
        }
    }

    /// `skipnl` (`lex.c:141-156`): whitespace, comments and newlines,
    /// as after `&&`, `||`, `|` and the grammar's own `{skipnl();}`.
    pub fn skip_newlines(&mut self) -> Result<(), LexError> {
        let mut was = self.nextc()?;
        loop {
            self.skipwhite()?;
            let c = self.nextc()?;
            if c != was {
                self.lastword = false;
            }
            if c != Some('\n') {
                return Ok(());
            }
            self.lastword = false;
            self.advance()?;
            was = c;
        }
    }

    /// `nextc` (`lex.c:40-46`): the one-rune lookahead.
    fn nextc(&mut self) -> Result<Option<char>, LexError> {
        if self.future.is_none() {
            self.future = self.getnext()?;
        }
        Ok(self.future)
    }

    /// `advance` (`lex.c:51-59`): consume the lookahead.
    fn advance(&mut self) -> Result<Option<char>, LexError> {
        let c = self.nextc()?;
        self.lastc = c;
        self.future = None;
        Ok(c)
    }

    /// `getnext` (`lex.c:64-97`): one rune of the command stream, with
    /// the prompt before it, the backslash rules and the echo.
    fn getnext(&mut self) -> Result<Option<char>, LexError> {
        if let Some(peeked) = self.peekc.take() {
            return Ok(Some(peeked));
        }
        if self.eof {
            return Ok(None);
        }
        if self.doprompt {
            self.pprompt();
        }
        let mut c = self.reader.read_rune()?;
        if !self.inquote && c == Some('\\') {
            let next = self.reader.read_rune()?;
            if next == Some('\n') && !self.incomm {
                self.doprompt = true;
                c = Some(' ');
            } else {
                self.peekc = next;
                c = Some('\\');
            }
        }
        if c.is_none() {
            self.eof = true;
        }
        self.doprompt = self.doprompt || c == Some('\n') || c.is_none();
        if let Some(rune) = c
            && (self.verbose_all || (self.ndot >= 2 && self.verbose))
        {
            self.hooks.echo(rune);
        }
        Ok(c)
    }

    /// `pprompt` (`lex.c:99-114`): the prompt before a line, the line
    /// count, and the switch from `$prompt(1)` to `$prompt(2)`.
    fn pprompt(&mut self) {
        if self.interactive {
            self.hooks.prompt(if self.first_prompt { 1 } else { 2 });
            self.first_prompt = false;
        }
        self.lineno += 1;
        self.doprompt = false;
    }

    /// `skipwhite` (`lex.c:116-139`): blanks and `#` comments.  Answers
    /// whether it skipped anything, as the donor's hand parser's space
    /// token does: adjacency is a concatenation, whitespace is not.
    fn skipwhite(&mut self) -> Result<bool, LexError> {
        let mut skipped = false;
        loop {
            let c = self.nextc()?;
            if c == Some('#') {
                skipped = true;
                self.incomm = true;
                loop {
                    let c = self.nextc()?;
                    if c == Some('\n') || c.is_none() {
                        self.incomm = false;
                        break;
                    }
                    self.advance()?;
                }
            }
            if c == Some(' ') || c == Some('\t') {
                skipped = true;
                self.advance()?;
            } else {
                return Ok(skipped);
            }
        }
    }

    /// `nextis` (`lex.c:158-166`): consume the lookahead when it is
    /// `wanted`.
    fn nextis(&mut self, wanted: char) -> Result<bool, LexError> {
        if self.nextc()? == Some(wanted) {
            self.advance()?;
            Ok(true)
        } else {
            Ok(false)
        }
    }

    /// The word reader (`lex.c:357-380`): glob marks in place, the
    /// `idchr` alphabet after a `$`, `klook` only for an unquoted word.
    fn word(&mut self, mut c: char) -> Result<Token, LexError> {
        let mut bytes = Vec::new();
        let mut too_long = false;
        loop {
            if matches!(c, '*' | '[' | '?' | '\u{1}') {
                push_rune(&mut bytes, &mut too_long, GLOB as char);
            }
            push_rune(&mut bytes, &mut too_long, c);
            let next = self.nextc()?;
            let continues =
                if self.lastdol { next.is_some_and(idchr) } else { next.is_some_and(wordchr) };
            if !continues {
                break;
            }
            self.advance()?;
            c = next.expect("the continuation is there");
        }
        self.lastword = true;
        self.lastdol = false;
        if too_long {
            return Err(LexError::TokenTooLong);
        }
        match Keyword::from_name(&bytes) {
            Some(keyword) => {
                self.lastword = false;
                Ok(Token::Keyword(keyword))
            }
            None => Ok(Token::Word(bytes)),
        }
    }

    /// The quoted word (`lex.c:334-355`): single quotes only, a doubled
    /// quote one quote, no escape, and the end of the input closes it.
    fn quoted_word(&mut self) -> Result<Token, LexError> {
        self.lastdol = false;
        self.lastword = true;
        self.inquote = true;
        let mut bytes = Vec::new();
        let mut too_long = false;
        let result: Result<(), LexError> = loop {
            let Some(c) = self.advance()? else {
                break Ok(());
            };
            if c == '\'' {
                if self.nextc()? != Some('\'') {
                    break Ok(());
                }
                self.advance()?;
            }
            push_rune(&mut bytes, &mut too_long, c);
        };
        self.inquote = false;
        result?;
        if too_long {
            return Err(LexError::TokenTooLong);
        }
        Ok(Token::Quoted(bytes))
    }

    /// The redirection scanner (`lex.c:246-333`): the arrow, then the
    /// `[fd]`, `[fd=fd]` and `[fd=]` decorations, with `skipnl` after a
    /// `|`.
    fn redirection(&mut self, c: char) -> Result<Token, LexError> {
        let pipe = c == '|';
        let mut rtype = Rtype::Write;
        let mut fd0 = 0u32;
        let mut fd1 = 0u32;
        let mut dup = false;
        match c {
            '|' => {
                fd0 = 1;
            }
            '>' => {
                rtype = if self.nextis('>')? { Rtype::Append } else { Rtype::Write };
                fd0 = 1;
            }
            '<' => {
                if self.nextis('<')? {
                    rtype = Rtype::Here;
                } else if self.nextis('>')? {
                    rtype = Rtype::Rdwr;
                } else {
                    rtype = Rtype::Read;
                }
            }
            _ => unreachable!("the caller passes |, < or >"),
        }
        let orig_rtype = rtype;
        if self.nextis('[')? {
            let mut c = self.advance()?;
            if !c.is_some_and(|c| c.is_ascii_digit()) {
                return Err(LexError::Redirection { pipe });
            }
            let mut overflow = false;
            fd0 = 0;
            loop {
                let digit = c.unwrap() as u32 - u32::from('0');
                match fd0
                    .checked_mul(10)
                    .and_then(|n| n.checked_add(digit))
                    .filter(|&n| n <= i32::MAX as u32)
                {
                    Some(next) => fd0 = next,
                    None => overflow = true,
                }
                c = self.advance()?;
                if !c.is_some_and(|c| c.is_ascii_digit()) {
                    break;
                }
            }
            if c == Some('=') {
                if !pipe {
                    dup = true;
                }
                c = self.advance()?;
                if c.is_some_and(|c| c.is_ascii_digit()) {
                    rtype = Rtype::DupFd;
                    fd1 = fd0;
                    fd0 = 0;
                    loop {
                        let digit = c.unwrap() as u32 - u32::from('0');
                        match fd0
                            .checked_mul(10)
                            .and_then(|n| n.checked_add(digit))
                            .filter(|&n| n <= i32::MAX as u32)
                        {
                            Some(next) => fd0 = next,
                            None => overflow = true,
                        }
                        c = self.advance()?;
                        if !c.is_some_and(|c| c.is_ascii_digit()) {
                            break;
                        }
                    }
                } else {
                    if pipe {
                        return Err(LexError::Redirection { pipe: true });
                    }
                    rtype = Rtype::Close;
                }
            }
            if c != Some(']')
                || overflow
                || (dup && matches!(orig_rtype, Rtype::Here | Rtype::Append))
            {
                return Err(LexError::Redirection { pipe });
            }
        }
        if pipe {
            self.skip_newlines()?;
            Ok(Token::Pipe { fd0, fd1 })
        } else if dup {
            Ok(Token::Dup { rtype, fd0, fd1 })
        } else {
            Ok(Token::Redir { rtype, fd0, fd1 })
        }
    }

    /// Whether the shell prints prompts (`runq->iflag`).
    pub fn set_interactive(&mut self, interactive: bool) {
        self.interactive = interactive;
    }

    /// `-v`: echo the input after two dot commands (`lex.c:95`).
    pub fn set_verbose(&mut self, verbose: bool) {
        self.verbose = verbose;
    }

    /// `-V`: echo the input always (`lex.c:95`).
    pub fn set_verbose_all(&mut self, verbose_all: bool) {
        self.verbose_all = verbose_all;
    }

    /// How many dot commands have run (`ndot`).
    pub fn set_ndot(&mut self, ndot: usize) {
        self.ndot = ndot;
    }

    /// `runq->lineno`: the lines begun so far.
    pub fn line(&self) -> u32 {
        self.lineno
    }

    /// Whether whitespace or a comment was skipped before the token
    /// [`Lexer::next`] last answered.  The donor's hand parser sees the
    /// same fact as a `' '` token, and it is what separates `$x!$y`
    /// (one word) from `$x ! $y` (three).
    pub fn spaced(&self) -> bool {
        self.spaced
    }

    /// One byte of a here document's body, read from the same source at
    /// the point the body begins (`here.c:67` reads bytes, not runes),
    /// with the donor's per-line `pprompt` so a later diagnostic's line
    /// number still counts the body's lines.
    pub fn read_here_byte(&mut self) -> io::Result<Option<u8>> {
        if self.future.take().is_some() {
            // The body starts after the line's newline; a lookahead here
            // would be a parser bug, and reading it as a body byte would
            // be worse than dropping it.
        }
        if self.doprompt {
            self.pprompt();
        }
        let byte = self.reader.read_byte()?;
        if byte == Some(b'\n') {
            self.doprompt = true;
        }
        Ok(byte)
    }

    /// The rune last consumed (`lastc`), for a diagnostic.
    pub fn last(&self) -> Option<char> {
        self.lastc
    }

    /// The hooks, for a shell that owns them.
    pub fn hooks(&self) -> &H {
        &self.hooks
    }

    /// The hooks, for a shell that updates what they read.
    pub fn hooks_mut(&mut self) -> &mut H {
        &mut self.hooks
    }
}

/// The lexical class of one byte span of a line, for highlighting and
/// completion.  The scanner uses the same [`wordchr`], [`idchr`],
/// [`Keyword::from_name`] and redirection decoration rules as [`Lexer`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SpanKind {
    /// Spaces, tabs and backslash-newline.
    Space,
    /// A newline.
    Newline,
    /// `#...` to the end of the line.
    Comment,
    /// An unquoted word.
    Word,
    /// A closed `'...'` word.
    Quoted,
    /// A quote left open at the end of the input.
    UnterminatedQuote,
    /// A whole unquoted keyword.
    Keyword,
    /// A bare `$`.
    Dollar,
    /// `$#`.
    Count,
    /// `$"`.
    DQuote,
    /// Punctuation (`;`, `&`, `&&`, `||`, `^`, `=`, brackets, braces, backquote).
    Operator,
    /// A redirection or single `|` pipe with its `[fd]` decoration.
    Redirect,
    /// A malformed redirection.
    Error,
}

/// One byte span from [`lex_spans`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SpanToken {
    /// First byte offset.
    pub start: usize,
    /// One past the last byte offset.
    pub end: usize,
    /// The lexical class.
    pub kind: SpanKind,
}

/// Scan `input` into contiguous byte spans with the lexer's token rules.
/// Comments and whitespace are included so the spans cover the whole
/// input; free carets and glob marks do not exist in the source and are
/// not emitted.
pub fn lex_spans(input: &[u8]) -> Vec<SpanToken> {
    let mut out = Vec::new();
    let mut at = 0usize;
    let mut lastdol = false;
    while at < input.len() {
        let byte = input[at];
        if byte == b'\\' && input.get(at + 1) == Some(&b'\n') {
            out.push(SpanToken { start: at, end: at + 2, kind: SpanKind::Space });
            at += 2;
            continue;
        }
        if byte == b' ' || byte == b'\t' {
            let start = at;
            while at < input.len() && (input[at] == b' ' || input[at] == b'\t') {
                at += 1;
            }
            out.push(SpanToken { start, end: at, kind: SpanKind::Space });
            continue;
        }
        if byte == b'\n' {
            out.push(SpanToken { start: at, end: at + 1, kind: SpanKind::Newline });
            at += 1;
            lastdol = false;
            continue;
        }
        if byte == b'#' {
            let start = at;
            while at < input.len() && input[at] != b'\n' {
                at += 1;
            }
            out.push(SpanToken { start, end: at, kind: SpanKind::Comment });
            continue;
        }
        if byte == b'\'' {
            let (end, kind) = scan_quote(input, at);
            out.push(SpanToken { start: at, end, kind });
            at = end;
            lastdol = false;
            continue;
        }
        if byte == b'$' {
            let (end, kind) = match input.get(at + 1) {
                Some(b'#') => (at + 2, SpanKind::Count),
                Some(b'"') => (at + 2, SpanKind::DQuote),
                _ => (at + 1, SpanKind::Dollar),
            };
            out.push(SpanToken { start: at, end, kind });
            at = end;
            lastdol = true;
            continue;
        }
        if byte == b'&' {
            let end = if input.get(at + 1) == Some(&b'&') { at + 2 } else { at + 1 };
            out.push(SpanToken { start: at, end, kind: SpanKind::Operator });
            at = end;
            lastdol = false;
            continue;
        }
        if byte == b'|' {
            if input.get(at + 1) == Some(&b'|') {
                out.push(SpanToken { start: at, end: at + 2, kind: SpanKind::Operator });
                at += 2;
            } else {
                let (end, kind) = scan_redirect(input, at);
                out.push(SpanToken { start: at, end, kind });
                at = end;
            }
            lastdol = false;
            continue;
        }
        if byte == b'<' || byte == b'>' {
            let (end, kind) = scan_redirect(input, at);
            out.push(SpanToken { start: at, end, kind });
            at = end;
            lastdol = false;
            continue;
        }
        if matches!(byte, b';' | b'^' | b'=' | b'(' | b')' | b'{' | b'}' | b'`') {
            out.push(SpanToken { start: at, end: at + 1, kind: SpanKind::Operator });
            at += 1;
            lastdol = false;
            continue;
        }
        let start = at;
        let (_, first_len) = next_char_at(input, at).expect("at is in bounds");
        at += first_len;
        while at < input.len() {
            if input[at] == b'\\' && input.get(at + 1) == Some(&b'\n') {
                break;
            }
            let Some((ch, len)) = next_char_at(input, at) else {
                break;
            };
            let continues = if lastdol { idchr(ch) } else { wordchr(ch) };
            if !continues {
                break;
            }
            at += len;
        }
        let kind = if Keyword::from_name(&input[start..at]).is_some() {
            SpanKind::Keyword
        } else {
            SpanKind::Word
        };
        out.push(SpanToken { start, end: at, kind });
        lastdol = false;
    }
    out
}

fn scan_quote(input: &[u8], start: usize) -> (usize, SpanKind) {
    let mut at = start + 1;
    while at < input.len() {
        if input[at] == b'\'' {
            if input.get(at + 1) == Some(&b'\'') {
                at += 2;
                continue;
            }
            return (at + 1, SpanKind::Quoted);
        }
        let (_, len) = next_char_at(input, at).expect("at is in bounds");
        at += len;
    }
    (input.len(), SpanKind::UnterminatedQuote)
}

fn scan_redirect(input: &[u8], start: usize) -> (usize, SpanKind) {
    let mut at = start + 1;
    let first = input[start];
    if first == b'>' {
        if input.get(at) == Some(&b'>') {
            at += 1;
        }
    } else if first == b'<'
        && matches!(input.get(at), Some(b'<') | Some(b'>'))
    {
        at += 1;
    }
    if input.get(at) == Some(&b'[') {
        let mut end = at + 1;
        while end < input.len()
            && !matches!(input[end], b']' | b'\n' | b' ' | b'\t')
        {
            end += 1;
        }
        if input.get(end) != Some(&b']') {
            return (end, SpanKind::Error);
        }
        let valid = valid_decoration(&input[at + 1..end], first == b'|');
        if !valid {
            return (end + 1, SpanKind::Error);
        }
        at = end + 1;
    }
    (at, SpanKind::Redirect)
}

fn valid_decoration(bytes: &[u8], pipe: bool) -> bool {
    let mut parts = bytes.splitn(2, |byte| *byte == b'=');
    let left = parts.next().unwrap_or(b"");
    if left.is_empty() || !left.iter().all(u8::is_ascii_digit) {
        return false;
    }
    match parts.next() {
        None => true,
        Some(right) => {
            if right.is_empty() {
                return !pipe;
            }
            right.iter().all(u8::is_ascii_digit)
        }
    }
}

fn next_char_at(bytes: &[u8], at: usize) -> Option<(char, usize)> {
    let first = *bytes.get(at)?;
    if first < 0x80 {
        return Some((first as char, 1));
    }
    let len = match first {
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => return Some((RUNEERROR, 1)),
    };
    if at + len <= bytes.len()
        && let Ok(text) = std::str::from_utf8(&bytes[at..at + len])
        && let Some(ch) = text.chars().next()
    {
        return Some((ch, len));
    }
    Some((RUNEERROR, 1))
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::rc::Rc;

    use super::*;

    fn lex(script: &[u8]) -> Result<Vec<Token>, LexError> {
        let mut lexer = Lexer::new(Bytes::new(script));
        let mut tokens = Vec::new();
        loop {
            let token = lexer.next()?;
            let end = token == Token::End;
            tokens.push(token);
            if end {
                return Ok(tokens);
            }
        }
    }

    fn tokens(script: &[u8]) -> Vec<Token> {
        lex(script).expect("the lexer answers")
    }

    fn word(text: &[u8]) -> Token {
        Token::Word(text.to_vec())
    }

    /// `io.c:86-117`: one byte per `read`, `None` at the end, an error
    /// passed through; the pushback is the donor's ASCII byte and only
    /// one.
    struct Counted<'a> {
        bytes: &'a [u8],
        at: usize,
        reads: Rc<Cell<usize>>,
    }

    impl Source for Counted<'_> {
        fn read(&mut self) -> io::Result<Option<u8>> {
            self.reads.set(self.reads.get() + 1);
            let byte = self.bytes.get(self.at).copied();
            self.at += usize::from(byte.is_some());
            Ok(byte)
        }
    }

    struct Broken;

    impl Source for Broken {
        fn read(&mut self) -> io::Result<Option<u8>> {
            Err(io::Error::other("the stream is gone"))
        }
    }

    fn counted<'a>(bytes: &'a [u8]) -> (Reader<Counted<'a>>, Rc<Cell<usize>>) {
        let reads = Rc::new(Cell::new(0));
        let source = Counted { bytes, at: 0, reads: Rc::clone(&reads) };
        (Reader::new(source), reads)
    }

    #[test]
    fn a_pushed_back_byte_is_read_again_and_only_one() {
        let (mut reader, reads) = counted(b"ab");
        assert_eq!(reader.read_byte().unwrap(), Some(b'a'));
        assert_eq!(reads.get(), 1);
        reader.unread_byte(b'a');
        assert_eq!(reader.read_byte().unwrap(), Some(b'a'), "the pushback first");
        assert_eq!(reads.get(), 1, "the pushback does not read the source");
        assert_eq!(reader.read_byte().unwrap(), Some(b'b'));
        assert_eq!(reader.read_byte().unwrap(), None);
        assert_eq!(reader.read_byte().unwrap(), None);
    }

    #[test]
    fn utf8_sequences_of_every_length_decode() {
        let (mut reader, _) = counted("é€𝄞".as_bytes());
        assert_eq!(reader.read_rune().unwrap(), Some('é'));
        assert_eq!(reader.read_rune().unwrap(), Some('€'));
        assert_eq!(reader.read_rune().unwrap(), Some('𝄞'));
        assert_eq!(reader.read_rune().unwrap(), None);
    }

    #[test]
    fn a_malformed_lead_byte_is_runeerror() {
        let (mut reader, _) = counted(b"\xffx");
        assert_eq!(reader.read_rune().unwrap(), Some(RUNEERROR));
        assert_eq!(reader.read_rune().unwrap(), Some('x'));
    }

    #[test]
    fn an_overlong_and_a_surrogate_sequence_are_runeerror() {
        // C0 80 is an overlong NUL; ED A0 80 is a surrogate half
        // (`rune.c:60-70` rejects both).
        let (mut reader, _) = counted(b"\xc0\x80");
        assert_eq!(reader.read_rune().unwrap(), Some(RUNEERROR));
        let (mut reader, _) = counted(b"\xed\xa0\x80");
        assert_eq!(reader.read_rune().unwrap(), Some(RUNEERROR));
    }

    #[test]
    fn a_sequence_truncated_by_the_end_is_runeerror() {
        let (mut reader, _) = counted(b"\xc3");
        assert_eq!(reader.read_rune().unwrap(), Some(RUNEERROR));
        assert_eq!(reader.read_rune().unwrap(), None);
    }

    #[test]
    fn an_ascii_byte_ends_a_malformed_sequence_and_is_pushed_back() {
        let (mut reader, reads) = counted(b"\xc3a");
        assert_eq!(reader.read_rune().unwrap(), Some(RUNEERROR));
        assert_eq!(reader.read_rune().unwrap(), Some('a'), "the ASCII byte survives");
        assert_eq!(reads.get(), 2, "the ASCII byte was read once, then pushed back");
    }

    #[test]
    fn the_end_of_the_input_is_none() {
        let (mut reader, _) = counted(b"");
        assert_eq!(reader.read_rune().unwrap(), None);
        assert_eq!(reader.read_byte().unwrap(), None);
    }

    #[test]
    fn an_io_error_is_passed_through() {
        let mut reader = Reader::new(Broken);
        assert!(reader.read_rune().is_err());
        assert!(reader.read_byte().is_err());
    }

    #[test]
    fn a_short_line_reads_one_byte_per_byte() {
        let (mut reader, reads) = counted(b"ab\n");
        assert_eq!(reader.read_rune().unwrap(), Some('a'));
        assert_eq!(reader.read_rune().unwrap(), Some('b'));
        assert_eq!(reader.read_rune().unwrap(), Some('\n'));
        assert_eq!(reads.get(), 3, "one read per byte, no fill");
    }

    // ---- lex.c's rules, each with its lines ----

    /// No free caret between words separated by a blank (`lex.c:200-211`
    /// fires only when the next character starts a word).
    #[test]
    fn echo_x_y_has_no_free_caret() {
        assert_eq!(
            tokens(b"echo x y\n"),
            [word(b"echo"), word(b"x"), word(b"y"), Token::Newline, Token::End]
        );
    }

    /// A word followed by a word-start character gets the caret
    /// (`lex.c:207-210`): `a$b`, `$x^y` (written), `$stem.c` (the `.`
    /// is `idchr`'s stop, so the caret is free).
    #[test]
    fn a_word_before_a_dollar_gets_a_free_caret() {
        assert_eq!(
            tokens(b"echo a$b\n"),
            [
                word(b"echo"),
                word(b"a"),
                Token::Caret,
                Token::Dollar,
                word(b"b"),
                Token::Newline,
                Token::End,
            ]
        );
    }

    #[test]
    fn dollar_names_stop_at_idchr_and_the_caret_is_free() {
        assert_eq!(
            tokens(b"$x^y\n"),
            [Token::Dollar, word(b"x"), Token::Caret, word(b"y"), Token::Newline, Token::End,]
        );
        assert_eq!(
            tokens(b"$stem.c\n"),
            [Token::Dollar, word(b"stem"), Token::Caret, word(b".c"), Token::Newline, Token::End,],
            "`.` is not an idchr; the caret that joins is free",
        );
    }

    /// `'if'` is a word, `if` a keyword (`klook`, `var.c:51-63`): only a
    /// whole unquoted word is looked up.
    #[test]
    fn a_quoted_keyword_is_a_word() {
        assert_eq!(
            tokens(b"echo 'if'\n"),
            [word(b"echo"), Token::Quoted(b"if".to_vec()), Token::Newline, Token::End]
        );
        assert_eq!(tokens(b"if"), [Token::Keyword(Keyword::If), Token::End]);
        assert_eq!(tokens(b"'if'"), [Token::Quoted(b"if".to_vec()), Token::End]);
    }

    /// `''` inside a quote is one quote and there is no escape
    /// (`lex.c:334-355`).
    #[test]
    fn a_doubled_quote_is_one_quote() {
        assert_eq!(
            tokens(b"echo 'a''b'\n"),
            [word(b"echo"), Token::Quoted(b"a'b".to_vec()), Token::Newline, Token::End]
        );
        assert_eq!(tokens(b"''"), [Token::Quoted(Vec::new()), Token::End]);
    }

    /// Glob metacharacters are marked in the word's bytes (`lex.c:363`),
    /// and a literal `GLOB` is marked too, so data cannot pass for a
    /// mark.
    #[test]
    fn glob_marks_are_in_the_word_bytes() {
        assert_eq!(tokens(b"echo *"), [word(b"echo"), word(b"\x01*"), Token::End]);
        assert_eq!(
            tokens(b"echo \x01*"),
            [word(b"echo"), word(b"\x01\x01\x01*"), Token::End],
            "the literal mark is marked, then the star",
        );
        assert_eq!(
            tokens(b"echo ? [ x"),
            [word(b"echo"), word(b"\x01?"), word(b"\x01["), word(b"x"), Token::End,]
        );
        assert_eq!(
            tokens(b"echo '*'"),
            [word(b"echo"), Token::Quoted(b"*".to_vec()), Token::End],
            "a quoted metacharacter is data",
        );
    }

    /// `#` starts a comment to the newline (`skipwhite`,
    /// `lex.c:117-138`), and a quoted `#` is data.
    #[test]
    fn a_comment_runs_to_the_newline() {
        assert_eq!(tokens(b"echo a#b\n"), [word(b"echo"), word(b"a"), Token::Newline, Token::End]);
        assert_eq!(
            tokens(b"echo a # b\n"),
            [word(b"echo"), word(b"a"), Token::Newline, Token::End]
        );
        assert_eq!(tokens(b"echo '#'"), [word(b"echo"), Token::Quoted(b"#".to_vec()), Token::End]);
    }

    /// `\` + newline is a space; any other `\` is a literal backslash
    /// and the next character is peeked (`lex.c:81-91`).
    #[test]
    fn backslash_newline_is_a_space_and_any_other_backslash_is_literal() {
        assert_eq!(
            tokens(b"echo a\\\nb\n"),
            [word(b"echo"), word(b"a"), word(b"b"), Token::Newline, Token::End]
        );
        assert_eq!(
            tokens(b"echo a\\ b\n"),
            [word(b"echo"), word(b"a\\"), word(b"b"), Token::Newline, Token::End]
        );
        assert_eq!(
            tokens(b"echo a\\bc\n"),
            [word(b"echo"), word(b"a\\bc"), Token::Newline, Token::End]
        );
    }

    /// The redirection scanner's decorations (`lex.c:246-333`).
    #[test]
    fn redirection_decorations_are_read_by_the_lexer() {
        assert_eq!(
            tokens(b">[3=1]\n"),
            [Token::Dup { rtype: Rtype::DupFd, fd0: 1, fd1: 3 }, Token::Newline, Token::End,]
        );
        assert_eq!(
            tokens(b">[3=]\n"),
            [Token::Dup { rtype: Rtype::Close, fd0: 3, fd1: 0 }, Token::Newline, Token::End,]
        );
        assert_eq!(tokens(b"|[2]\n"), [Token::Pipe { fd0: 2, fd1: 0 }, Token::End]);
        assert_eq!(tokens(b"|[2=1]\n"), [Token::Pipe { fd0: 1, fd1: 2 }, Token::End]);
        assert_eq!(
            tokens(b"<>\n"),
            [Token::Redir { rtype: Rtype::Rdwr, fd0: 0, fd1: 0 }, Token::Newline, Token::End,]
        );
        assert_eq!(
            tokens(b">>\n"),
            [Token::Redir { rtype: Rtype::Append, fd0: 1, fd1: 0 }, Token::Newline, Token::End,]
        );
        assert_eq!(
            tokens(b"<<\n"),
            [Token::Redir { rtype: Rtype::Here, fd0: 0, fd1: 0 }, Token::Newline, Token::End,]
        );
        assert_eq!(
            tokens(b"<\n"),
            [Token::Redir { rtype: Rtype::Read, fd0: 0, fd1: 0 }, Token::Newline, Token::End,]
        );
        assert_eq!(
            tokens(b">\n"),
            [Token::Redir { rtype: Rtype::Write, fd0: 1, fd1: 0 }, Token::Newline, Token::End,]
        );
        assert_eq!(
            tokens(b"<[3]\n"),
            [Token::Redir { rtype: Rtype::Read, fd0: 3, fd1: 0 }, Token::Newline, Token::End,]
        );
    }

    /// A bad decoration is the donor's diagnostic, not a guess
    /// (`lex.c:290-296`, `319-326`).
    #[test]
    fn a_bad_redirection_is_an_error() {
        assert!(matches!(lex(b">[x]"), Err(LexError::Redirection { pipe: false })));
        assert!(matches!(lex(b">[1=2"), Err(LexError::Redirection { pipe: false })));
        assert!(matches!(lex(b"|[x]"), Err(LexError::Redirection { pipe: true })));
        assert_eq!(LexError::Redirection { pipe: true }.to_string(), "pipe syntax");
        assert_eq!(LexError::Redirection { pipe: false }.to_string(), "redirection syntax");
    }

    /// `|`, `&&` and `||` skip the newlines after them (`skipnl`,
    /// `lex.c:233-244`, `330-333`).
    #[test]
    fn a_pipe_and_a_conditional_skip_newlines() {
        assert_eq!(
            tokens(b"a &&\n\nb\n"),
            [word(b"a"), Token::AndAnd, word(b"b"), Token::Newline, Token::End]
        );
        assert_eq!(
            tokens(b"a ||\nb\n"),
            [word(b"a"), Token::OrOr, word(b"b"), Token::Newline, Token::End]
        );
        assert_eq!(
            tokens(b"a |\nb\n"),
            [word(b"a"), Token::Pipe { fd0: 1, fd1: 0 }, word(b"b"), Token::Newline, Token::End]
        );
    }

    /// At the end of the input an open quote is the word so far — the
    /// donor does not diagnose it (`lex.c:338-348` breaks on EOF); the
    /// parser's missing newline is what the shell reports.
    #[test]
    fn an_unterminated_quote_ends_the_word_at_the_end() {
        assert_eq!(
            tokens(b"echo 'abc"),
            [word(b"echo"), Token::Quoted(b"abc".to_vec()), Token::End]
        );
    }

    /// `addutf`'s bound is an error, never a growth (`lex.c:168-180`).
    #[test]
    fn a_word_at_the_token_bound_is_an_error() {
        let mut script = b"echo ".to_vec();
        script.extend(std::iter::repeat_n(b'a', 9000));
        assert!(matches!(lex(&script), Err(LexError::TokenTooLong)));
        let mut script = b"echo ".to_vec();
        script.extend(std::iter::repeat_n(b'a', TOKEN_MAX));
        assert_eq!(lex(&script).expect("at the bound is allowed")[1], word(&vec![b'a'; TOKEN_MAX]));
        assert_eq!(LexError::TokenTooLong.to_string(), "token buffer too short");
    }

    /// A malformed sequence in a word is `Runeerror` in the word's bytes
    /// (`io.c:86-117` then `lex.c:362-369`).
    #[test]
    fn malformed_utf8_in_a_word_is_runeerror() {
        assert_eq!(
            tokens(b"echo a\xffb\n"),
            [word(b"echo"), word("a\u{FFFD}b".as_bytes()), Token::Newline, Token::End]
        );
    }

    /// `=` is not a word character (`lex.c:8-13`), so `x=$y` needs the
    /// caret or quotes.
    #[test]
    fn equal_is_not_a_word_character() {
        assert_eq!(
            tokens(b"echo x=$y\n"),
            [
                word(b"echo"),
                word(b"x"),
                Token::Equals,
                Token::Dollar,
                word(b"y"),
                Token::Newline,
                Token::End,
            ]
        );
    }

    /// `$#` and `$"` are tokens of their own (`lex.c:218-229`).
    #[test]
    fn dollar_count_and_dollar_quote_are_tokens() {
        assert_eq!(
            tokens(b"echo $#x\n"),
            [word(b"echo"), Token::Count, word(b"x"), Token::Newline, Token::End]
        );
        assert_eq!(
            tokens(b"echo $\"x\n"),
            [word(b"echo"), Token::DQuote, word(b"x"), Token::Newline, Token::End]
        );
    }

    /// `$` before a non-name is left for the grammar to reject: the
    /// lexer answers `$` and then the character (`lex.c:218-229`).
    #[test]
    fn a_dollar_before_a_non_name_is_left_to_the_parser() {
        assert_eq!(tokens(b"echo $)"), [word(b"echo"), Token::Dollar, Token::RParen, Token::End]);
    }

    /// The free caret before `(` makes `SUB` (`lex.c:200-206`), and
    /// before a quote or a backquote too (`lex.c:207-210`).
    #[test]
    fn a_word_before_a_paren_quote_or_backquote_gets_a_free_caret() {
        assert_eq!(
            tokens(b"echo a(b)\n"),
            [
                word(b"echo"),
                word(b"a"),
                Token::Sub,
                word(b"b"),
                Token::RParen,
                Token::Newline,
                Token::End,
            ]
        );
        assert_eq!(
            tokens(b"echo a'b'\n"),
            [
                word(b"echo"),
                word(b"a"),
                Token::Caret,
                Token::Quoted(b"b".to_vec()),
                Token::Newline,
                Token::End
            ]
        );
        assert_eq!(
            tokens(b"echo a`{echo b}`\n"),
            [
                word(b"echo"),
                word(b"a"),
                Token::Caret,
                Token::Backquote,
                Token::LBrace,
                word(b"echo"),
                word(b"b"),
                Token::RBrace,
                Token::Backquote,
                Token::Newline,
                Token::End,
            ]
        );
    }

    /// Every keyword is a whole word; `!x` is a word (`klook`).
    #[test]
    fn keywords_are_whole_words() {
        assert_eq!(
            tokens(b"for in while if not ~ ! @ switch fn\n"),
            [
                Token::Keyword(Keyword::For),
                Token::Keyword(Keyword::In),
                Token::Keyword(Keyword::While),
                Token::Keyword(Keyword::If),
                Token::Keyword(Keyword::Not),
                Token::Keyword(Keyword::Twiddle),
                Token::Keyword(Keyword::Bang),
                Token::Keyword(Keyword::At),
                Token::Keyword(Keyword::Switch),
                Token::Keyword(Keyword::Fn),
                Token::Newline,
                Token::End,
            ]
        );
        assert_eq!(tokens(b"echo !x\n"), [word(b"echo"), word(b"!x"), Token::Newline, Token::End]);
    }

    /// The prompts are `$prompt(1)` then `$prompt(2)`, and only when the
    /// shell is interactive (`lex.c:99-114`).
    #[derive(Default)]
    struct Record {
        prompts: Vec<u8>,
        echoed: Vec<char>,
    }

    impl Hooks for Record {
        fn prompt(&mut self, line: u8) {
            self.prompts.push(line);
        }
        fn echo(&mut self, c: char) {
            self.echoed.push(c);
        }
    }

    fn with_record(script: &[u8], interactive: bool) -> (Vec<Token>, Record, u32) {
        let mut lexer = Lexer::with_hooks(Bytes::new(script), Record::default());
        lexer.set_interactive(interactive);
        let mut tokens = Vec::new();
        loop {
            let token = lexer.next().expect("the lexer answers");
            let end = token == Token::End;
            tokens.push(token);
            if end {
                break;
            }
        }
        let line = lexer.line();
        (tokens, std::mem::take(&mut *lexer.hooks_mut()), line)
    }

    #[test]
    fn the_first_prompt_is_one_and_later_ones_are_two() {
        let (_, record, line) = with_record(b"a\n", true);
        assert_eq!(record.prompts, [1, 2]);
        assert_eq!(line, 2, "two lines begun");
        let (_, record, _) = with_record(b"a\n", false);
        assert!(record.prompts.is_empty(), "a non-interactive shell prints none");
    }

    /// `-v` echoes after two dot commands; `-V` always (`lex.c:95`).
    #[test]
    fn verbose_echo_follows_the_dot_count_and_v_always_echoes() {
        let mut lexer = Lexer::with_hooks(Bytes::new(b"ab"), Record::default());
        lexer.set_verbose(true);
        lexer.set_ndot(1);
        while lexer.next().expect("lexes") != Token::End {}
        assert!(lexer.hooks().echoed.is_empty(), "-v before two dots is silent");

        let mut lexer = Lexer::with_hooks(Bytes::new(b"ab"), Record::default());
        lexer.set_verbose(true);
        lexer.set_ndot(2);
        while lexer.next().expect("lexes") != Token::End {}
        assert_eq!(lexer.hooks().echoed, ['a', 'b']);

        let mut lexer = Lexer::with_hooks(Bytes::new(b"ab"), Record::default());
        lexer.set_verbose_all(true);
        while lexer.next().expect("lexes") != Token::End {}
        assert_eq!(lexer.hooks().echoed, ['a', 'b'], "-V echoes from the start");
    }

    // ---- the golden table ----

    /// `\n`, `\t`, `\\` and `\0ddd` — the table's escapes, shared with
    /// `tests/oracle/run.sh`'s `printf %b`.
    fn unescape(field: &str) -> Vec<u8> {
        let bytes = field.as_bytes();
        let mut out = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            if bytes[at] != b'\\' {
                out.push(bytes[at]);
                at += 1;
                continue;
            }
            at += 1;
            match bytes.get(at).copied() {
                Some(b'\\') => {
                    out.push(b'\\');
                    at += 1;
                }
                Some(b'n') => {
                    out.push(b'\n');
                    at += 1;
                }
                Some(b't') => {
                    out.push(b'\t');
                    at += 1;
                }
                Some(b'0'..=b'7') => {
                    let start = at;
                    while at < bytes.len() && at - start < 3 && (b'0'..=b'7').contains(&bytes[at]) {
                        at += 1;
                    }
                    let digits = std::str::from_utf8(&bytes[start..at]).expect("ascii");
                    out.push(u8::from_str_radix(digits, 8).expect("octal"));
                }
                other => panic!("bad escape {:?} in {field:?}", other.map(char::from)),
            }
        }
        out
    }

    fn rtype(name: &str) -> Rtype {
        match name {
            "append" => Rtype::Append,
            "write" => Rtype::Write,
            "read" => Rtype::Read,
            "here" => Rtype::Here,
            "dupfd" => Rtype::DupFd,
            "close" => Rtype::Close,
            "rdwr" => Rtype::Rdwr,
            other => panic!("unknown rtype {other:?}"),
        }
    }

    fn expected_token(text: &str) -> Token {
        match text {
            ";" => Token::Semi,
            "&" => Token::Amp,
            "&&" => Token::AndAnd,
            "||" => Token::OrOr,
            "^" => Token::Caret,
            "=" => Token::Equals,
            "(" => Token::LParen,
            ")" => Token::RParen,
            "{" => Token::LBrace,
            "}" => Token::RBrace,
            "$" => Token::Dollar,
            "$#" => Token::Count,
            "$\"" => Token::DQuote,
            "`" => Token::Backquote,
            "SUB" => Token::Sub,
            "NL" => Token::Newline,
            "END" => Token::End,
            _ if text.starts_with("W:") => Token::Word(unescape(&text[2..])),
            _ if text.starts_with("Q:") => Token::Quoted(unescape(&text[2..])),
            _ if text.starts_with("K:") => {
                Token::Keyword(Keyword::from_name(&text.as_bytes()[2..]).expect("a keyword"))
            }
            _ if text.starts_with("P:") => {
                let mut fields = text[2..].split(':');
                let fd0 = fields.next().expect("fd0").parse().expect("a number");
                let fd1 = fields.next().expect("fd1").parse().expect("a number");
                Token::Pipe { fd0, fd1 }
            }
            _ if text.starts_with("R:") => {
                let mut fields = text[2..].split(':');
                let rtype = rtype(fields.next().expect("rtype"));
                let fd0 = fields.next().expect("fd0").parse().expect("a number");
                let fd1 = fields.next().expect("fd1").parse().expect("a number");
                Token::Redir { rtype, fd0, fd1 }
            }
            _ if text.starts_with("D:") => {
                let mut fields = text[2..].split(':');
                let rtype = rtype(fields.next().expect("rtype"));
                let fd0 = fields.next().expect("fd0").parse().expect("a number");
                let fd1 = fields.next().expect("fd1").parse().expect("a number");
                Token::Dup { rtype, fd0, fd1 }
            }
            other => panic!("unknown token {other:?}"),
        }
    }

    /// The table's rows: the script's tokens are what the lexer must
    /// answer, and the oracle columns are read by `run.sh`.
    #[test]
    fn the_golden_table_lexes_as_it_says() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracle/lex.tsv");
        let table = std::fs::read_to_string(path).expect("the table is there");
        let mut rows = 0;
        for (index, line) in table.lines().enumerate() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 4, "row {}: four tab-separated fields", index + 1);
            let script = unescape(fields[0]);
            let want: Vec<Token> = fields[1].split(' ').map(expected_token).collect();
            let got = lex(&script).unwrap_or_else(|error| panic!("row {}: {error}", index + 1));
            assert_eq!(got, want, "row {}: {:?}", index + 1, String::from_utf8_lossy(&script));
            rows += 1;
        }
        assert!(rows >= 30, "the table is not empty ({rows} rows)");
    }

    #[test]
    fn append_and_here_reject_dup_or_close_decorations_and_overflowing_fds_fail() {
        for bad in [
            &b">>[2=1]"[..],
            b">>[2=]",
            b"<<[2=1]",
            b"<<[2=]",
            b">[4294967295]",
            b">[4294967296]",
            b">[2147483648]",
            b">[1=4294967295]",
        ] {
            let got = lex(bad);
            assert!(
                matches!(got, Err(LexError::Redirection { pipe: false })),
                "expected redirection error for {:?}, got {got:?}",
                String::from_utf8_lossy(bad)
            );
        }
        for bad_pipe in [&b"|[2147483648]"[..], b"|[1=4294967295]"] {
            let got = lex(bad_pipe);
            assert!(
                matches!(got, Err(LexError::Redirection { pipe: true })),
                "expected pipe error for {:?}, got {got:?}",
                String::from_utf8_lossy(bad_pipe)
            );
        }
    }
}
