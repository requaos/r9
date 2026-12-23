//! Hand-written parser for the `syn.y` grammar.
//!
//! `syn.y`'s precedence, lowest first: `IF WHILE FOR SWITCH ')' NOT`, then
//! `ANDAND OROR`, then `BANG SUBSHELL`, then `PIPE`, then `'^'`, then the
//! right-associative `'$' COUNT '"'`, then `SUB` (`syn.y:4-11`).  This
//! parser carries the same ladder: [`Parser::cmd`] is the `&&`/`||` level,
//! [`Parser::cmd2`] the pipe level, and [`Parser::cmd3`] one command form.
//! The shape follows plan9port's hand-written `parse.c`, which is the same
//! grammar without yacc, with one deliberate difference: Harvey's lexer
//! inserts the free carets (`lex.c:193-211`) and emits `SUB`, so the
//! parser sees them as tokens instead of re-deriving adjacency.  The one
//! adjacency the carets cannot carry is after a keyword (`lex.c` resets
//! `lastword`), so [`Parser::word`] joins there when no whitespace
//! intervened, as `parse.c`'s `iswordtok` does: `$x!$y` is one word.
//!
//! The productions the EBNF cannot show, and where the donor enforces them:
//!
//! - `line` ends at a newline; a missing one is plan9port's
//!   `missing newline at end of line` (`parse.c:63`).  `body` accepts
//!   newlines between commands (`syn.y:28-33`).
//! - `if not` is only legal after an `if (...)` (`code.c:204-210`), and a
//!   `switch` body must begin with a `case` (`code.c:417-428`).  Both are
//!   the donor's words.
//! - `fn name` removes the function, `fn name { body }` defines it
//!   (`code.c:181-195`); `fn a b` defines every name (`exec.c`'s `Xfn`
//!   loops over the list), so several names become [`WordExpr::List`].
//! - a redirection may prefix a command (`syn.y:67`, `%prec BANG`, so its
//!   operand is the pipe level, not a whole `&&` side) or follow a word in
//!   a simple command; `{...} >[2]file` attaches the redirections to the
//!   brace (`epimung`, `tree.c:90-99`).
//! - `<{...}`/`>{...}` are [`WordExpr::PipeFd`] words (`syn.y:89`), and a
//!   `REDIR` followed by `{` can be nothing else — the grammar's `redir`
//!   requires a `word`, and `{` is not one.
//! - a here redirection's body is collected after the line's newline, as
//!   the donor's `compile` calls `readhere` (`code.c:52`, `here.c:49-110`):
//!   the sink reserves a handle while the tag is parsed and fills it when
//!   the line is complete.
//!
//! The depth bound is the donor's `YYMAXDEPTH 500` (`rc.h:36`): nesting
//! beyond 500 constructs is `yacc stack overflow` (`y.tab.c:347-348`), an
//! error, never the host's stack.  A syntax error prints the donor's
//! `rc: [FILE:LINE: ]token TOKEN: MESSAGE` (`subr.c:27-46`), sets `$status`
//! to `MESSAGE`, and skips to the end of the line.

use std::fmt;
use std::io;

use r9_cmdlib::quote_rc_bytes;

use crate::ast::{Ast, PipeDir, Redir, RedirKind, SubscriptRange, WordExpr, deglob};
use crate::lex::{Bytes, Hooks, LexError, Lexer, Source};
use crate::token::{Keyword, Rtype, Token};

/// The donor's parse bound (`rc.h:36`).
pub const YYMAXDEPTH: usize = 500;

/// A parse failure.  [`ParseError::text`] renders the donor's diagnostic;
/// [`ParseError::message`] is what `$status` becomes (`subr.c:45`).
#[derive(Debug)]
pub enum ParseError {
    /// A syntax error at a token, or a positional one (a misplaced `if
    /// not`, a `switch` without a case, the depth bound).
    Syntax {
        /// The line the error was seen on.
        line: u32,
        /// The offending token's text; `None` at a newline, the end, or a
        /// check the donor makes after the line is read.
        token: Option<Vec<u8>>,
        /// The donor's words.
        message: String,
    },
    /// The command stream failed.
    Io {
        /// The line being read.
        line: u32,
        /// The failure.
        error: io::Error,
    },
}

impl ParseError {
    /// The diagnostic's message, without the `rc:` prefix or the token:
    /// what the donor puts in `$status` (`subr.c:45`).
    pub fn message(&self) -> String {
        match self {
            Self::Syntax { message, .. } => message.clone(),
            Self::Io { error, .. } => error.to_string(),
        }
    }

    /// The line the error was seen on.
    pub fn line(&self) -> u32 {
        match self {
            Self::Syntax { line, .. } | Self::Io { line, .. } => *line,
        }
    }

    /// The offending token's text, when there is one.
    pub fn token(&self) -> Option<&[u8]> {
        match self {
            Self::Syntax { token, .. } => token.as_deref(),
            Self::Io { .. } => None,
        }
    }

    /// `subr.c:27-46`'s diagnostic: `rc: `, then `FILE:LINE: ` for a
    /// command file read non-interactively (`FILE: ` interactively) or
    /// `line N: ` for the console, then `token TOKEN: ` when there is a
    /// token, then the message and a newline.
    pub fn text(&self, file: Option<&[u8]>, interactive: bool) -> Vec<u8> {
        let mut out = b"rc: ".to_vec();
        match (file, interactive) {
            (Some(file), false) => {
                out.extend_from_slice(file);
                out.push(b':');
                out.extend_from_slice(self.line().to_string().as_bytes());
                out.extend_from_slice(b": ");
            }
            (Some(file), true) => {
                out.extend_from_slice(file);
                out.extend_from_slice(b": ");
            }
            (None, false) => {
                out.extend_from_slice(b"line ");
                out.extend_from_slice(self.line().to_string().as_bytes());
                out.extend_from_slice(b": ");
            }
            (None, true) => {}
        }
        if let Some(token) = self.token() {
            out.extend_from_slice(b"token ");
            out.extend_from_slice(&quote_rc_bytes(token));
            out.extend_from_slice(b": ");
        }
        out.extend_from_slice(self.message().as_bytes());
        out.push(b'\n');
        out
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let text = self.text(None, false);
        f.write_str(&String::from_utf8_lossy(&text))
    }
}

impl std::error::Error for ParseError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { error, .. } => Some(error),
            Self::Syntax { .. } => None,
        }
    }
}

/// The sink that collects a here document's body (`here.c:23-110`).
///
/// [`reserve`](Self::reserve) is the donor's `heredoc`: it names the body's
/// handle while the redirection is parsed.  [`fill`](Self::fill) is
/// `readhere`: after the line's newline it reads each reserved body from
/// the same source, up to its tag.  The split is the donor's because the
/// body starts after the line, not at the tag.
pub trait HereSink {
    /// Reserve a handle for the tag, quoted or not (`here.c:23-41`).
    fn reserve(&mut self, tag: &WordExpr, quoted: bool) -> usize;

    /// Fill every handle reserved since the last fill (`here.c:49-110`).
    fn fill(&mut self, source: &mut dyn HereSource) -> io::Result<()>;
}

/// The raw byte stream a [`HereSink`] reads a here body from: the same
/// source as the parser's tokens, read after the line's newline, bytes
/// rather than runes (`here.c:67` reads with `rchr`).
pub trait HereSource {
    /// The next body byte, `None` at the end of the input.
    fn read_here_byte(&mut self) -> io::Result<Option<u8>>;
}

impl HereSink for () {
    fn reserve(&mut self, _tag: &WordExpr, _quoted: bool) -> usize {
        0
    }

    fn fill(&mut self, _source: &mut dyn HereSource) -> io::Result<()> {
        Ok(())
    }
}

impl<S: Source, H: Hooks> HereSource for Lexer<S, H> {
    fn read_here_byte(&mut self) -> io::Result<Option<u8>> {
        Lexer::read_here_byte(self)
    }
}

/// The recursive-descent parser over [`Lexer`], with one lookahead token.
pub struct Parser<S: Source, H: Hooks = (), D: HereSink = ()> {
    lexer: Lexer<S, H>,
    heres: D,
    look: Option<Token>,
    spaced: bool,
    depth: usize,
    last_if: bool,
}

impl<S: Source> Parser<S, (), ()> {
    /// A parser over `source` with no hooks and no here sink.
    pub fn new(source: S) -> Self {
        Self::make(source, (), ())
    }
}

impl<S: Source, H: Hooks> Parser<S, H, ()> {
    /// A parser whose lexer's prompt and echo go to `hooks`.
    pub fn with_hooks(source: S, hooks: H) -> Self {
        Self::make(source, hooks, ())
    }
}

impl<S: Source, D: HereSink> Parser<S, (), D> {
    /// A parser that collects here documents through `heres`.
    pub fn with_here(source: S, heres: D) -> Self {
        Self::make(source, (), heres)
    }
}

impl<S: Source, H: Hooks, D: HereSink> Parser<S, H, D> {
    /// A parser with both.
    pub fn with_all(source: S, hooks: H, heres: D) -> Self {
        Self::make(source, hooks, heres)
    }

    fn make(source: S, hooks: H, heres: D) -> Self {
        Self {
            lexer: Lexer::with_hooks(source, hooks),
            heres,
            look: None,
            spaced: false,
            depth: 0,
            last_if: false,
        }
    }

    /// The next top-level line: `rc: line '\n'` (`syn.y:24-25`).
    /// `Ok(None)` is the end of the input; an empty line is `Ok(Some(vec![]))`.
    /// An error leaves the parser at the next line, as the donor's
    /// `yyerror` skips to the newline.
    pub fn line(&mut self) -> Result<Option<Vec<Ast>>, ParseError> {
        if matches!(self.tok()?, Token::End) {
            return Ok(None);
        }
        match self.parse_line() {
            Ok(cmds) => Ok(Some(cmds)),
            Err(error) => {
                self.recover();
                Err(error)
            }
        }
    }

    /// Every line the source holds; stops at the first error.
    pub fn parse_all(&mut self) -> Result<Vec<Vec<Ast>>, ParseError> {
        let mut lines = Vec::new();
        while let Some(cmds) = self.line()? {
            lines.push(cmds);
        }
        Ok(lines)
    }

    /// The lexer, for a shell that sets the prompt, the echo or the
    /// interactive flag.
    pub fn lexer_mut(&mut self) -> &mut Lexer<S, H> {
        &mut self.lexer
    }

    /// The lexer, for a shell that owns it after the parse.
    pub fn into_lexer(self) -> Lexer<S, H> {
        self.lexer
    }

    /// The here sink, for a shell that records the bodies' names.
    pub fn into_heres(self) -> D {
        self.heres
    }

    fn parse_line(&mut self) -> Result<Vec<Ast>, ParseError> {
        let cmds = self.cmds(false)?;
        match self.tok()? {
            Token::Newline => {
                self.bump()?;
            }
            Token::End => return Err(self.positional("missing newline at end of line")),
            _ => return Err(self.error("syntax error")),
        }
        let line = self.lexer.line();
        let Self { heres, lexer, .. } = self;
        heres.fill(lexer).map_err(|error| ParseError::Io { line, error })?;
        if let Some(last) = after_line(self.last_if, &cmds) {
            self.last_if = last;
        }
        Ok(cmds)
    }

    fn fetch(&mut self) -> Result<(), ParseError> {
        if self.look.is_some() {
            return Ok(());
        }
        match self.lexer.next() {
            Ok(token) => {
                self.spaced = self.lexer.spaced();
                self.look = Some(token);
                Ok(())
            }
            Err(LexError::Io(error)) => Err(ParseError::Io { line: self.lexer.line(), error }),
            Err(error) => Err(ParseError::Syntax {
                line: self.lexer.line(),
                token: None,
                message: error.to_string(),
            }),
        }
    }

    fn tok(&mut self) -> Result<Token, ParseError> {
        self.fetch()?;
        Ok(self.look.clone().expect("fetch fills the lookahead"))
    }

    fn bump(&mut self) -> Result<Token, ParseError> {
        let token = self.tok()?;
        self.look = None;
        Ok(token)
    }

    /// A syntax error at the lookahead token (`subr.c:37-38` prints the
    /// token unless it is a newline or there is none).
    fn error(&mut self, message: &str) -> ParseError {
        let line = self.lexer.line();
        let token = match self.tok() {
            Ok(Token::Newline) | Ok(Token::End) => None,
            Ok(token) => spelling(&token),
            Err(error) => return error,
        };
        ParseError::Syntax { line, token, message: message.to_string() }
    }

    /// A positional error: the donor's `yyerror` calls made after the line
    /// is read print no token (`subr.c:37`, `tok` holds the newline).
    fn positional(&self, message: &str) -> ParseError {
        ParseError::Syntax { line: self.lexer.line(), token: None, message: message.to_string() }
    }

    /// The donor's `yyerror` tail: read to the end of the line and carry on
    /// (`subr.c:43`).
    fn recover(&mut self) {
        self.depth = 0;
        loop {
            match self.tok() {
                Ok(Token::Newline) => {
                    self.look = None;
                    break;
                }
                Ok(Token::End) | Err(_) => break,
                Ok(_) => self.look = None,
            }
        }
    }

    fn enter(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > YYMAXDEPTH {
            return Err(self.positional("yacc stack overflow"));
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn nested<T>(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<T, ParseError>,
    ) -> Result<T, ParseError> {
        self.enter()?;
        let result = parse(self);
        self.leave();
        result
    }

    /// `line: cmd | cmdsa line` and `body: cmd | cmdsan body`
    /// (`syn.y:26-33`): `;` and `&` separate commands, `&` marks the
    /// preceding one async, and inside a brace or paren a newline does too.
    fn cmds(&mut self, newlines: bool) -> Result<Vec<Ast>, ParseError> {
        let mut cmds = Vec::new();
        loop {
            let command = self.cmd()?;
            if matches!(self.tok()?, Token::Amp) {
                self.bump()?;
                let command = if matches!(command, Ast::Empty) {
                    command
                } else {
                    Ast::Async(Box::new(command))
                };
                if !matches!(command, Ast::Empty) {
                    self.last_if = after_cmd(self.last_if, &command);
                    cmds.push(command);
                }
                // `cmdsa: cmd '&'` then a fresh `line`: the next command
                // follows the `&` with no further separator.
                continue;
            }
            if !matches!(command, Ast::Empty) {
                self.last_if = after_cmd(self.last_if, &command);
                cmds.push(command);
            }
            match self.tok()? {
                Token::Semi => {
                    self.bump()?;
                }
                Token::Newline if newlines => {
                    self.bump()?;
                }
                _ => break,
            }
        }
        Ok(cmds)
    }

    /// `cmd: cmd ANDAND cmd | cmd OROR cmd` (`syn.y:64-65`), left-associative.
    fn cmd(&mut self) -> Result<Ast, ParseError> {
        let mut left = self.cmd2()?;
        loop {
            match self.tok()? {
                Token::AndAnd => {
                    self.bump()?;
                    let right = self.cmd2()?;
                    left = Ast::And { left: Box::new(left), right: Box::new(right) };
                }
                Token::OrOr => {
                    self.bump()?;
                    let right = self.cmd2()?;
                    left = Ast::Or { left: Box::new(left), right: Box::new(right) };
                }
                _ => break,
            }
        }
        if !matches!(left, Ast::Empty) {
            self.last_if = after_cmd(self.last_if, &left);
        }
        Ok(left)
    }

    /// `cmd: cmd PIPE cmd` (`syn.y:66`), left-associative and the highest
    /// binary level.
    fn cmd2(&mut self) -> Result<Ast, ParseError> {
        let mut left = self.cmd3()?;
        while let Token::Pipe { fd0, fd1 } = self.tok()? {
            self.bump()?;
            let right = self.cmd3()?;
            left = Ast::Pipe { left: Box::new(left), right: Box::new(right), fd0, fd1 };
        }
        if !matches!(left, Ast::Empty) {
            self.last_if = after_cmd(self.last_if, &left);
        }
        Ok(left)
    }

    /// One command form (`syn.y:41-75`).  A token that starts no command is
    /// the empty command (`cmd: /* empty */`), left for the caller.
    fn cmd3(&mut self) -> Result<Ast, ParseError> {
        let token = self.tok()?;
        let command = match token {
            Token::Semi | Token::Amp | Token::Newline => Ast::Empty,
            Token::Keyword(Keyword::If) => self.if_cmd()?,
            Token::Keyword(Keyword::While) => self.while_cmd()?,
            Token::Keyword(Keyword::For) => self.for_cmd()?,
            Token::Keyword(Keyword::Switch) => self.switch_cmd()?,
            Token::Keyword(Keyword::Twiddle) => self.twiddle_cmd()?,
            Token::Keyword(Keyword::Bang) => {
                self.bump()?;
                let body = self.nested(|parser| parser.cmd2())?;
                Ast::Not(Box::new(body))
            }
            Token::Keyword(Keyword::At) => {
                self.bump()?;
                let body = self.nested(|parser| parser.cmd2())?;
                Ast::Subshell(Box::new(body))
            }
            Token::Keyword(Keyword::Fn) => self.fn_cmd()?,
            Token::LBrace => {
                let brace = self.brace()?;
                let epilog = self.epilog()?;
                wrap_epilog(brace, epilog)
            }
            Token::Redir { .. } | Token::Dup { .. } => self.redir_cmd()?,
            _ if starts_first(&token) => self.first_cmd()?,
            _ => Ast::Empty,
        };
        if !matches!(command, Ast::Empty) {
            self.last_if = after_cmd(self.last_if, &command);
        }
        Ok(command)
    }

    /// `IF paren {skipnl();} cmd` and `IF NOT {skipnl();} cmd`
    /// (`syn.y:43-45`).  `if not` is legal only after an `if (...)` was
    /// compiled (`code.c:204-210`).
    fn if_cmd(&mut self) -> Result<Ast, ParseError> {
        self.bump()?;
        if matches!(self.tok()?, Token::Keyword(Keyword::Not)) {
            self.bump()?;
            if !self.last_if {
                return Err(self.positional("`if not' does not follow `if(...)'"));
            }
            self.skip_newlines()?;
            let body = self.nested(|parser| parser.cmd())?;
            return Ok(Ast::If { negated: true, cond: None, body: Box::new(body) });
        }
        if !matches!(self.tok()?, Token::LParen) {
            return Err(self.error("syntax error"));
        }
        let cond = self.paren()?;
        self.last_if = false;
        self.skip_newlines()?;
        let body = self.nested(|parser| parser.cmd())?;
        Ok(Ast::If { negated: false, cond: Some(Box::new(cond)), body: Box::new(body) })
    }

    /// `WHILE paren {skipnl();} cmd` (`syn.y:58-59`).
    fn while_cmd(&mut self) -> Result<Ast, ParseError> {
        self.bump()?;
        if !matches!(self.tok()?, Token::LParen) {
            return Err(self.error("syntax error"));
        }
        let cond = self.paren()?;
        self.last_if = false;
        self.skip_newlines()?;
        let body = self.nested(|parser| parser.cmd())?;
        Ok(Ast::While { cond: Box::new(cond), body: Box::new(body) })
    }

    /// `FOR '(' word [IN words] ')' {skipnl();} cmd` (`syn.y:46-57`).
    /// `in` with no words is `Some(vec![])`; no `in` is the implicit `$*`.
    fn for_cmd(&mut self) -> Result<Ast, ParseError> {
        self.bump()?;
        if !matches!(self.tok()?, Token::LParen) {
            return Err(self.error("syntax error"));
        }
        self.bump()?;
        let name = self.word()?;
        let in_words = match self.tok()? {
            Token::Keyword(Keyword::In) => {
                self.bump()?;
                let words = self.words()?;
                if !matches!(self.tok()?, Token::RParen) {
                    return Err(self.error("syntax error"));
                }
                self.bump()?;
                Some(words)
            }
            Token::RParen => {
                self.bump()?;
                None
            }
            _ => return Err(self.error("syntax error")),
        };
        self.last_if = false;
        self.skip_newlines()?;
        let body = self.nested(|parser| parser.cmd())?;
        Ok(Ast::For { name, in_words, body: Box::new(body) })
    }

    /// `SWITCH word {skipnl();} brace` (`syn.y:60-61`); the body's
    /// commands are grouped by their `case` lines (`code.c:417-466`).
    fn switch_cmd(&mut self) -> Result<Ast, ParseError> {
        self.bump()?;
        let subject = self.word()?;
        self.skip_newlines()?;
        if !matches!(self.tok()?, Token::LBrace) {
            return Err(self.error("syntax error"));
        }
        let Ast::Brace(body) = self.brace()? else { unreachable!("brace answers a Brace") };
        let cases = self.switch_cases(body)?;
        Ok(Ast::Switch { subject, cases })
    }

    #[allow(clippy::type_complexity)]
    fn switch_cases(
        &mut self,
        body: Vec<Ast>,
    ) -> Result<Vec<(Vec<WordExpr>, Vec<Ast>)>, ParseError> {
        let mut cases: Vec<(Vec<WordExpr>, Vec<Ast>)> = Vec::new();
        for command in body {
            if let Ast::Simple { words, .. } = &command
                && matches!(words.first(), Some(WordExpr::Literal(bytes)) if bytes.as_slice() == b"case")
            {
                cases.push((words[1..].to_vec(), Vec::new()));
            } else if let Some((_, statements)) = cases.last_mut() {
                statements.push(command);
            } else {
                return Err(self.positional("case missing in switch"));
            }
        }
        if cases.is_empty() {
            return Err(self.positional("case missing in switch"));
        }
        Ok(cases)
    }

    /// `FN words [brace]` (`syn.y:71-72`); no brace is `Xdelfn`
    /// (`code.c:181-195`), and several words define every name (`Xfn`).
    fn fn_cmd(&mut self) -> Result<Ast, ParseError> {
        self.bump()?;
        let mut words = self.words()?;
        let name =
            if words.len() == 1 { words.pop().expect("one word") } else { WordExpr::List(words) };
        let body =
            if matches!(self.tok()?, Token::LBrace) { Some(Box::new(self.brace()?)) } else { None };
        Ok(Ast::Fn { name, body })
    }

    /// `TWIDDLE word words` (`syn.y:63`).
    fn twiddle_cmd(&mut self) -> Result<Ast, ParseError> {
        self.bump()?;
        let subject = self.word()?;
        let patterns = self.words()?;
        Ok(Ast::Match { subject, patterns })
    }

    /// `redir: REDIR word | DUP` (`syn.y:39-40`), as a prefix command:
    /// `redir cmd %prec BANG` (`syn.y:67`) takes the pipe level as its
    /// operand.  A `REDIR` followed by `{` is a pipe-fd word instead
    /// (`comword: REDIR brace`, `syn.y:89`).
    fn redir_cmd(&mut self) -> Result<Ast, ParseError> {
        let token = self.bump()?;
        if matches!(token, Token::Redir { .. }) && matches!(self.tok()?, Token::LBrace) {
            let word = self.pipefd_word(token)?;
            let simple = Ast::Simple { words: vec![word], redirs: Vec::new() };
            return self.simple_tail(simple);
        }
        let redir = self.redir(token)?;
        let body = self.cmd2()?;
        Ok(Ast::Redir { redir, body: Box::new(body) })
    }

    fn redir(&mut self, token: Token) -> Result<Redir, ParseError> {
        match token {
            Token::Dup { rtype, fd0, fd1 } => Ok(Redir {
                kind: RedirKind::Dup { close: rtype == Rtype::Close },
                fd0,
                fd1,
                target: None,
            }),
            Token::Redir { rtype, fd0, fd1 } => {
                let target = self.word()?;
                let kind = match rtype {
                    Rtype::Write => RedirKind::Write,
                    Rtype::Append => RedirKind::Append,
                    Rtype::Read => RedirKind::Read,
                    Rtype::Rdwr => RedirKind::ReadWrite,
                    Rtype::Here => {
                        let quoted = match &target {
                            WordExpr::Literal(_) => false,
                            WordExpr::Quoted(_) => true,
                            _ => return Err(self.positional("Bad here tag")),
                        };
                        let handle = self.heres.reserve(&target, quoted);
                        RedirKind::Here { quoted, handle }
                    }
                    Rtype::DupFd | Rtype::Close => unreachable!("a Dup token"),
                };
                Ok(Redir { kind, fd0, fd1, target: Some(target) })
            }
            _ => unreachable!("a REDIR or DUP token"),
        }
    }

    /// `<{cmd}` / `>{cmd}`: the lexer's redirection token retyped as a word
    /// (`syn.y:89`, `code.c:310-321`).  The donor reads only `READ` as the
    /// reading side (`havefork.c:167`), so any other arrow writes.
    fn pipefd_word(&mut self, token: Token) -> Result<WordExpr, ParseError> {
        let dir = match token {
            Token::Redir { rtype: Rtype::Read, .. } => PipeDir::Read,
            Token::Redir { .. } => PipeDir::Write,
            _ => unreachable!("a REDIR token"),
        };
        let body = self.brace()?;
        Ok(WordExpr::PipeFd { dir, body: Box::new(body) })
    }

    /// `brace: '{' body '}'` (`syn.y:34`).
    fn brace(&mut self) -> Result<Ast, ParseError> {
        self.bump()?;
        let body = self.nested(|parser| parser.cmds(true))?;
        if !matches!(self.tok()?, Token::RBrace) {
            return Err(self.error("syntax error"));
        }
        self.bump()?;
        Ok(Ast::Brace(body))
    }

    /// `paren: '(' body ')'` (`syn.y:35`).
    fn paren(&mut self) -> Result<Ast, ParseError> {
        self.bump()?;
        let body = self.nested(|parser| parser.cmds(true))?;
        if !matches!(self.tok()?, Token::RParen) {
            return Err(self.error("syntax error"));
        }
        self.bump()?;
        Ok(Ast::Paren(body))
    }

    /// `'(' words ')'` (`syn.y:88`).
    fn word_list(&mut self) -> Result<Vec<WordExpr>, ParseError> {
        self.bump()?;
        let words = self.nested(|parser| parser.words())?;
        if !matches!(self.tok()?, Token::RParen) {
            return Err(self.error("syntax error"));
        }
        self.bump()?;
        Ok(words)
    }

    /// `words: [words word]` (`syn.y:91`).
    fn words(&mut self) -> Result<Vec<WordExpr>, ParseError> {
        let mut words = Vec::new();
        loop {
            if let Token::Redir { .. } = self.tok()? {
                let token = self.bump()?;
                if matches!(self.tok()?, Token::LBrace) {
                    words.push(self.pipefd_word(token)?);
                    continue;
                }
                return Err(self.error("syntax error"));
            }
            if !starts_word(&self.tok()?) {
                break;
            }
            words.push(self.word()?);
        }
        Ok(words)
    }

    /// `word: word1 | word '^' word1` (`syn.y:76-80`); the lexer inserts
    /// the free caret, so every `^` token joins.
    fn word(&mut self) -> Result<WordExpr, ParseError> {
        // A keyword resets the lexer's `lastword`, so the free caret is
        // absent between `!` and a following `$y` in `$x!$y`.  Plan 9's
        // hand parser concatenates adjacent word tokens (`parse.c`'s
        // `iswordtok`); do the same, but only across a keyword and only
        // when no whitespace separated the two.
        let mut after_keyword = matches!(self.tok()?, Token::Keyword(_));
        let mut parts = vec![self.word1()?];
        loop {
            if matches!(self.tok()?, Token::Caret) {
                self.bump()?;
                after_keyword = matches!(self.tok()?, Token::Keyword(_));
                parts.push(self.word1()?);
                continue;
            }
            if after_keyword && !self.spaced && adjacent_word(&self.tok()?) {
                after_keyword = matches!(self.tok()?, Token::Keyword(_));
                parts.push(self.word1()?);
                continue;
            }
            break;
        }
        Ok(if parts.len() == 1 { parts.pop().expect("one part") } else { WordExpr::Concat(parts) })
    }

    /// `comword` (`syn.y:81-89`): one word form.
    fn word1(&mut self) -> Result<WordExpr, ParseError> {
        let token = self.tok()?;
        match token {
            Token::Word(bytes) => {
                self.bump()?;
                Ok(WordExpr::Literal(bytes))
            }
            Token::Quoted(bytes) => {
                self.bump()?;
                Ok(WordExpr::Quoted(bytes))
            }
            Token::Keyword(keyword) => {
                self.bump()?;
                Ok(WordExpr::Literal(keyword.name().as_bytes().to_vec()))
            }
            Token::Dollar => {
                self.bump()?;
                let name = self.nested(|parser| parser.word1())?;
                if matches!(self.tok()?, Token::Sub) {
                    self.bump()?;
                    self.subscript(name)
                } else {
                    Ok(fold_name(name, NameKind::Var))
                }
            }
            Token::Count => {
                self.bump()?;
                let name = self.nested(|parser| parser.word1())?;
                Ok(fold_name(name, NameKind::Count))
            }
            Token::DQuote => {
                self.bump()?;
                let name = self.nested(|parser| parser.word1())?;
                Ok(fold_name(name, NameKind::QJoin))
            }
            Token::Backquote => {
                self.bump()?;
                self.backquote()
            }
            Token::LParen => self.word_list().map(WordExpr::List),
            Token::Redir { .. } => {
                self.bump()?;
                if !matches!(self.tok()?, Token::LBrace) {
                    return Err(self.error("syntax error"));
                }
                self.pipefd_word(token)
            }
            _ => Err(self.error("syntax error")),
        }
    }

    /// `` '`' brace `` and `` '`' word brace `` (`syn.y:86-87`).
    fn backquote(&mut self) -> Result<WordExpr, ParseError> {
        let split = if matches!(self.tok()?, Token::LBrace) {
            None
        } else {
            let word = self.word()?;
            Some(match word {
                WordExpr::Literal(bytes) => deglob(&bytes),
                WordExpr::Quoted(bytes) => bytes,
                _ => return Err(self.error("syntax error")),
            })
        };
        if !matches!(self.tok()?, Token::LBrace) {
            return Err(self.error("syntax error"));
        }
        let body = self.brace()?;
        Ok(WordExpr::Backquote { split, body: Box::new(body) })
    }

    /// `'$' word SUB words ')'` (`syn.y:82`): a static `$name(m-n)`
    /// (`SubscriptRange`) when every range word is a literal the donor
    /// would read as a number, and the words themselves when one is an
    /// expression the donor expands at run time (`$x($1)`).
    fn subscript(&mut self, name: WordExpr) -> Result<WordExpr, ParseError> {
        let words = self.subscript_words()?;
        let mut ranges = Vec::new();
        for word in &words {
            match static_range(word) {
                Some(range) => ranges.push(range),
                None => {
                    return Ok(WordExpr::SubscriptWords { name: Box::new(name), words });
                }
            }
        }
        Ok(WordExpr::Subscript { name: Box::new(name), ranges })
    }

    fn subscript_words(&mut self) -> Result<Vec<WordExpr>, ParseError> {
        let mut words = Vec::new();
        loop {
            if matches!(self.tok()?, Token::RParen) {
                self.bump()?;
                return Ok(words);
            }
            if !starts_word(&self.tok()?) {
                return Err(self.error("syntax error"));
            }
            words.push(self.word()?);
        }
    }

    /// `epilog: [redir epilog]` (`syn.y:37-38`): redirections after a
    /// brace attach to it (`epimung`, `tree.c:90-99`).  A redirection needs
    /// a word, so a following `{` is not one.
    fn epilog(&mut self) -> Result<Vec<Redir>, ParseError> {
        let mut redirs = Vec::new();
        while matches!(self.tok()?, Token::Redir { .. } | Token::Dup { .. }) {
            let token = self.bump()?;
            if matches!(token, Token::Redir { .. }) && matches!(self.tok()?, Token::LBrace) {
                return Err(self.error("syntax error"));
            }
            redirs.push(self.redir(token)?);
        }
        Ok(redirs)
    }

    /// `simple: first [word | redir]` (`syn.y:73-75`); a redirection's
    /// `}`-opened pipe-fd form (`<{cmd}`) is a word, not a redirection.
    fn simple_tail(&mut self, mut simple: Ast) -> Result<Ast, ParseError> {
        loop {
            match self.tok()? {
                Token::Redir { .. } => {
                    let token = self.bump()?;
                    if matches!(self.tok()?, Token::LBrace) {
                        let word = self.pipefd_word(token)?;
                        if let Ast::Simple { words, .. } = &mut simple {
                            words.push(word);
                        }
                    } else {
                        let redir = self.redir(token)?;
                        if let Ast::Simple { redirs, .. } = &mut simple {
                            redirs.push(redir);
                        }
                    }
                }
                Token::Dup { .. } => {
                    let token = self.bump()?;
                    let redir = self.redir(token)?;
                    if let Ast::Simple { redirs, .. } = &mut simple {
                        redirs.push(redir);
                    }
                }
                _ if starts_plain_word(&self.tok()?) => {
                    let word = self.word()?;
                    if let Ast::Simple { words, .. } = &mut simple {
                        words.push(word);
                    }
                }
                _ => break,
            }
        }
        Ok(simple)
    }

    /// `first [= word] [cmd]` and `simple` (`syn.y:67-68`, `73-77`):
    /// a prefix assignment's command is the next element of a brace group,
    /// because the AST has no sequence node between them.
    fn first_cmd(&mut self) -> Result<Ast, ParseError> {
        let first = self.word()?;
        if matches!(self.tok()?, Token::Equals) {
            self.bump()?;
            let value = self.word()?;
            let assign = Ast::Assign { name: first, value };
            let body = self.cmd2()?;
            if matches!(body, Ast::Empty) {
                return Ok(assign);
            }
            return Ok(Ast::Brace(vec![assign, body]));
        }
        let simple = Ast::Simple { words: vec![first], redirs: Vec::new() };
        self.simple_tail(simple)
    }

    fn skip_newlines(&mut self) -> Result<(), ParseError> {
        while matches!(self.tok()?, Token::Newline) {
            self.bump()?;
        }
        Ok(())
    }
}

/// A parser over a byte slice, for the tests and a string the shell
/// evaluates.
pub fn parse_bytes(script: &[u8]) -> Result<Vec<Vec<Ast>>, ParseError> {
    Parser::new(Bytes::new(script)).parse_all()
}

/// `code.c:391-394`'s `iflast` after one node: an `if (...)` leaves it
/// set; a `NOT` leaves it set when its body is an `if (...)`; everything
/// else clears it.
fn after_cmd(current: bool, node: &Ast) -> bool {
    match node {
        Ast::If { negated: false, .. } => true,
        Ast::If { negated: true, body, .. } => match &**body {
            Ast::If { negated: false, .. } => true,
            // `else if(c0)` with a null c0 leaves iflast as it was.
            Ast::Empty => current,
            _ => false,
        },
        _ => false,
    }
}

/// `code.c:391-394`'s `iflast` after a whole line: the donor's tree is a
/// right-nested `;`, so a line of several commands takes its leftmost
/// command's type, and an empty line leaves the flag as it was.
fn after_line(current: bool, cmds: &[Ast]) -> Option<bool> {
    match cmds {
        [] => None,
        [one] => Some(after_cmd(current, one)),
        [first, ..] => Some(matches!(first, Ast::If { negated: false, .. })),
    }
}

fn starts_word(token: &Token) -> bool {
    starts_plain_word(token) || matches!(token, Token::Redir { .. })
}

/// A token that can begin a `first` or a later `word` (`syn.y:76-89`),
/// without the redirection form that only a pipe-fd word continues.
fn starts_plain_word(token: &Token) -> bool {
    matches!(
        token,
        Token::Word(_)
            | Token::Quoted(_)
            | Token::Keyword(_)
            | Token::Dollar
            | Token::Count
            | Token::DQuote
            | Token::Backquote
            | Token::LParen
    )
}

/// A token that can begin a `first` (`syn.y:76-77`): a keyword is a
/// command, not a word, in that position.
fn starts_first(token: &Token) -> bool {
    matches!(
        token,
        Token::Word(_)
            | Token::Quoted(_)
            | Token::Dollar
            | Token::Count
            | Token::DQuote
            | Token::Backquote
            | Token::LParen
    )
}

/// The word-start tokens the donor's hand parser concatenates without a
/// caret (`parse.c:532-556`'s `iswordtok`, minus the parens the donor
/// refuses to join and the `=`/REDIRW forms this parser handles itself).
fn adjacent_word(token: &Token) -> bool {
    matches!(
        token,
        Token::Word(_)
            | Token::Quoted(_)
            | Token::Dollar
            | Token::Count
            | Token::DQuote
            | Token::Backquote
    )
}

/// The donor's `'$'`, `COUNT` and `'"'` productions take a word
/// (`syn.y:81-84`); a literal or quoted operand folds to the donor's name
/// bytes (`Xdol` deglobs it), anything else stays a word for `expand`.
#[derive(Clone, Copy)]
enum NameKind {
    Var,
    Count,
    QJoin,
}

fn fold_name(word: WordExpr, kind: NameKind) -> WordExpr {
    match word {
        WordExpr::Literal(bytes) => fold_bytes(deglob(&bytes), kind),
        WordExpr::Quoted(bytes) => fold_bytes(bytes, kind),
        other => match kind {
            NameKind::Var => WordExpr::VarOf(Box::new(other)),
            NameKind::Count => WordExpr::CountOf(Box::new(other)),
            NameKind::QJoin => WordExpr::QJoinOf(Box::new(other)),
        },
    }
}

fn fold_bytes(bytes: Vec<u8>, kind: NameKind) -> WordExpr {
    match kind {
        NameKind::Var => WordExpr::Var(bytes),
        NameKind::Count => WordExpr::Count(bytes),
        NameKind::QJoin => WordExpr::QJoin(bytes),
    }
}

/// The donor's `subwords` reading of one range word (`exec.c:758-807`):
/// digits, `digits-`, or `digits-digits`.  `None` when the word is not a
/// literal the parser can read, or is not of that shape.
fn static_range(word: &WordExpr) -> Option<SubscriptRange> {
    let bytes = match word {
        WordExpr::Literal(bytes) => deglob(bytes),
        WordExpr::Quoted(bytes) => bytes.clone(),
        _ => return None,
    };
    let text = std::str::from_utf8(&bytes).ok()?;
    if text.is_empty() {
        return None;
    }
    let (from, to) = match text.split_once('-') {
        Some((from, "")) if !from.is_empty() => (from, None),
        Some((from, to)) if !from.is_empty() && !to.is_empty() => (from, Some(to)),
        Some(_) => return None,
        None => (text, Some(text)),
    };
    let from = from.parse::<usize>().ok()?;
    let to = match to {
        None => None,
        Some(to) => Some(to.parse::<usize>().ok()?),
    };
    Some(SubscriptRange { from, to })
}

fn wrap_epilog(brace: Ast, epilog: Vec<Redir>) -> Ast {
    let mut node = brace;
    for redir in epilog.into_iter().rev() {
        node = Ast::Redir { redir, body: Box::new(node) };
    }
    node
}

/// The text the donor's `%q`-quoted `tok` holds for a token, as far as a
/// diagnostic needs it.
fn spelling(token: &Token) -> Option<Vec<u8>> {
    Some(match token {
        Token::Word(bytes) | Token::Quoted(bytes) => bytes.clone(),
        Token::Keyword(keyword) => keyword.name().as_bytes().to_vec(),
        Token::Semi => b";".to_vec(),
        Token::Amp => b"&".to_vec(),
        Token::AndAnd => b"&&".to_vec(),
        Token::OrOr => b"||".to_vec(),
        Token::Caret => b"^".to_vec(),
        Token::Equals => b"=".to_vec(),
        Token::LParen | Token::Sub => b"(".to_vec(),
        Token::RParen => b")".to_vec(),
        Token::LBrace => b"{".to_vec(),
        Token::RBrace => b"}".to_vec(),
        Token::Dollar => b"$".to_vec(),
        Token::Count => b"$#".to_vec(),
        Token::DQuote => b"$\"".to_vec(),
        Token::Backquote => b"`".to_vec(),
        Token::Newline | Token::End => return None,
        Token::Pipe { fd0, fd1 } => {
            let mut out = b"|".to_vec();
            decoration(&mut out, *fd0, *fd1, 1);
            out
        }
        Token::Redir { rtype, fd0, .. } => {
            let mut out = match rtype {
                Rtype::Write => b">".to_vec(),
                Rtype::Append => b">>".to_vec(),
                Rtype::Read => b"<".to_vec(),
                Rtype::Here => b"<<".to_vec(),
                Rtype::Rdwr => b"<>".to_vec(),
                Rtype::DupFd | Rtype::Close => b">".to_vec(),
            };
            let default = if matches!(rtype, Rtype::Write | Rtype::Append) { 1 } else { 0 };
            decoration(&mut out, *fd0, 0, default);
            out
        }
        Token::Dup { rtype, fd0, fd1 } => {
            let mut out = b">[".to_vec();
            if *rtype == Rtype::DupFd {
                out.extend_from_slice(fd1.to_string().as_bytes());
                out.push(b'=');
            }
            out.extend_from_slice(fd0.to_string().as_bytes());
            out.push(b']');
            out
        }
    })
}

fn decoration(out: &mut Vec<u8>, fd0: u32, fd1: u32, default: u32) {
    if fd1 != 0 {
        out.push(b'[');
        out.extend_from_slice(fd0.to_string().as_bytes());
        out.push(b'=');
        out.extend_from_slice(fd1.to_string().as_bytes());
        out.push(b']');
    } else if fd0 != default {
        out.push(b'[');
        out.extend_from_slice(fd0.to_string().as_bytes());
        out.push(b']');
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::rc::Rc;

    use super::*;

    fn lit(bytes: &[u8]) -> WordExpr {
        WordExpr::Literal(bytes.to_vec())
    }

    fn simple(words: Vec<WordExpr>) -> Ast {
        Ast::Simple { words, redirs: Vec::new() }
    }

    fn cmd(word: &[u8]) -> Ast {
        simple(vec![lit(word)])
    }

    fn lines(script: &[u8]) -> Vec<Vec<Ast>> {
        parse_bytes(script).unwrap_or_else(|error| panic!("{error}"))
    }

    fn line(script: &[u8]) -> Ast {
        let mut lines = lines(script);
        assert_eq!(lines.len(), 1, "one line in {:?}", String::from_utf8_lossy(script));
        let mut cmds = lines.remove(0);
        assert_eq!(cmds.len(), 1, "one command in {:?}", String::from_utf8_lossy(script));
        cmds.remove(0)
    }

    fn error(script: &[u8]) -> ParseError {
        parse_bytes(script).expect_err("the script is rejected")
    }

    fn text(script: &[u8]) -> String {
        String::from_utf8(error(script).text(None, false)).expect("ascii")
    }

    #[test]
    fn boot_fixture_scripts_parse() {
        let scripts: [&[u8]; 4] = [
            include_bytes!("../../../../../../xtask/fixtures/root/rc/lib/rcmain"),
            include_bytes!("../../../../../../xtask/fixtures/root/build/aarch64/r9-bootstrap"),
            include_bytes!("../../../../../../xtask/fixtures/root/build/x86_64/r9-bootstrap"),
            include_bytes!("../../../../../../xtask/fixtures/root/rc/install/r9-live-genesis"),
        ];
        for script in scripts {
            lines(script);
        }
    }

    /// A sink that records `reserve` and reads the bodies in `fill`.
    #[derive(Clone, Default)]
    struct Record {
        #[allow(clippy::type_complexity)]
        reserved: Rc<RefCell<Vec<(Vec<u8>, bool)>>>,
        filled: Rc<RefCell<usize>>,
        bodies: Rc<RefCell<Vec<Vec<u8>>>>,
    }

    impl HereSink for Record {
        fn reserve(&mut self, tag: &WordExpr, quoted: bool) -> usize {
            let bytes = match tag {
                WordExpr::Literal(bytes) => deglob(bytes),
                WordExpr::Quoted(bytes) => bytes.clone(),
                other => panic!("a reserved tag is a word: {other:?}"),
            };
            let mut reserved = self.reserved.borrow_mut();
            reserved.push((bytes, quoted));
            reserved.len() - 1
        }

        fn fill(&mut self, source: &mut dyn HereSource) -> io::Result<()> {
            let start = *self.filled.borrow();
            let tags = self.reserved.borrow()[start..].to_vec();
            *self.filled.borrow_mut() = self.reserved.borrow().len();
            for (tag, _) in tags {
                let mut body = Vec::new();
                while let Some(line) = read_line(source)? {
                    if line == tag {
                        break;
                    }
                    body.extend_from_slice(&line);
                    body.push(b'\n');
                }
                self.bodies.borrow_mut().push(body);
            }
            Ok(())
        }
    }

    fn read_line(source: &mut dyn HereSource) -> io::Result<Option<Vec<u8>>> {
        let mut line = Vec::new();
        loop {
            match source.read_here_byte()? {
                Some(b'\n') => return Ok(Some(line)),
                Some(byte) => line.push(byte),
                None => return Ok((!line.is_empty()).then_some(line)),
            }
        }
    }

    // ---- the donor's precedence ladder (syn.y:4-11) ----

    #[test]
    fn and_then_or_is_left_associative() {
        let ast = line(b"a && b || c\n");
        assert_eq!(
            ast,
            Ast::Or {
                left: Box::new(Ast::And { left: Box::new(cmd(b"a")), right: Box::new(cmd(b"b")) }),
                right: Box::new(cmd(b"c")),
            }
        );
    }

    #[test]
    fn bang_takes_the_whole_pipe() {
        let ast = line(b"! a | b\n");
        assert_eq!(
            ast,
            Ast::Not(Box::new(Ast::Pipe {
                left: Box::new(cmd(b"a")),
                right: Box::new(cmd(b"b")),
                fd0: 1,
                fd1: 0,
            })),
            "! x | y is !{{x | y}}, not {{!x}} | y"
        );
    }

    #[test]
    fn a_pipe_chain_is_left_associative() {
        let ast = line(b"a | b | c\n");
        assert_eq!(
            ast,
            Ast::Pipe {
                left: Box::new(Ast::Pipe {
                    left: Box::new(cmd(b"a")),
                    right: Box::new(cmd(b"b")),
                    fd0: 1,
                    fd1: 0,
                }),
                right: Box::new(cmd(b"c")),
                fd0: 1,
                fd1: 0,
            }
        );
    }

    #[test]
    fn a_subshell_takes_the_whole_pipe() {
        assert_eq!(
            line(b"@ a | b\n"),
            Ast::Subshell(Box::new(Ast::Pipe {
                left: Box::new(cmd(b"a")),
                right: Box::new(cmd(b"b")),
                fd0: 1,
                fd1: 0,
            }))
        );
    }

    // ---- the words (syn.y:76-91) ----

    #[test]
    fn the_word_forms_build_the_model() {
        let one = |script: &[u8]| match line(script) {
            Ast::Simple { mut words, redirs } => {
                assert!(redirs.is_empty());
                assert_eq!(words.len(), 1);
                words.remove(0)
            }
            other => panic!("expected a simple command, got {other:?}"),
        };
        assert_eq!(one(b"abc\n"), lit(b"abc"));
        assert_eq!(one(b"'a b'\n"), WordExpr::Quoted(b"a b".to_vec()));
        assert_eq!(one(b"$x\n"), WordExpr::Var(b"x".to_vec()));
        assert_eq!(one(b"$*\n"), WordExpr::Var(b"*".to_vec()), "the name is deglobbed");
        assert_eq!(one(b"$#x\n"), WordExpr::Count(b"x".to_vec()));
        assert_eq!(one(b"$\"x\n"), WordExpr::QJoin(b"x".to_vec()));
        assert_eq!(
            one(b"$x(2)\n"),
            WordExpr::Subscript {
                name: Box::new(lit(b"x")),
                ranges: vec![SubscriptRange { from: 2, to: Some(2) }],
            }
        );
        assert_eq!(
            one(b"$x(1-2 4- 6)\n"),
            WordExpr::Subscript {
                name: Box::new(lit(b"x")),
                ranges: vec![
                    SubscriptRange { from: 1, to: Some(2) },
                    SubscriptRange { from: 4, to: None },
                    SubscriptRange { from: 6, to: Some(6) },
                ],
            }
        );
        assert_eq!(
            one(b"$x($1)\n"),
            WordExpr::SubscriptWords {
                name: Box::new(lit(b"x")),
                words: vec![WordExpr::Var(b"1".to_vec())],
            },
            "the donor's dosmnt writes $x($1); the range word is expanded at run time"
        );
        assert_eq!(
            one(b"a^b\n"),
            WordExpr::Concat(vec![lit(b"a"), lit(b"b")]),
            "a written caret is a concat"
        );
        assert_eq!(
            one(b"a$b\n"),
            WordExpr::Concat(vec![lit(b"a"), WordExpr::Var(b"b".to_vec())]),
            "the lexer's free caret joins them"
        );
        assert_eq!(
            one(b"`{echo p}\n"),
            WordExpr::Backquote {
                split: None,
                body: Box::new(Ast::Brace(vec![simple(vec![lit(b"echo"), lit(b"p"),])]))
            }
        );
        assert_eq!(
            one(b"`:{echo p}\n"),
            WordExpr::Backquote {
                split: Some(b":".to_vec()),
                body: Box::new(Ast::Brace(vec![simple(vec![lit(b"echo"), lit(b"p")])])),
            }
        );
        assert_eq!(
            one(b"(a b)\n"),
            WordExpr::List(vec![lit(b"a"), lit(b"b")]),
            "a paren word list"
        );
        assert_eq!(
            one(b"<{echo p}\n"),
            WordExpr::PipeFd {
                dir: PipeDir::Read,
                body: Box::new(Ast::Brace(vec![simple(vec![lit(b"echo"), lit(b"p")])])),
            }
        );
        assert_eq!(
            one(b">{echo p}\n"),
            WordExpr::PipeFd {
                dir: PipeDir::Write,
                body: Box::new(Ast::Brace(vec![simple(vec![lit(b"echo"), lit(b"p")])])),
            }
        );
        assert_eq!(one(b"$$i\n"), WordExpr::VarOf(Box::new(WordExpr::Var(b"i".to_vec()))));
        assert_eq!(one(b"$'a.b'\n"), WordExpr::Var(b"a.b".to_vec()));
        assert_eq!(one(b"$#$x\n"), WordExpr::CountOf(Box::new(WordExpr::Var(b"x".to_vec()))));
        assert_eq!(one(b"$\"$x\n"), WordExpr::QJoinOf(Box::new(WordExpr::Var(b"x".to_vec()))));
        assert_eq!(
            one(b"$#$(x)\n"),
            WordExpr::CountOf(Box::new(WordExpr::VarOf(Box::new(WordExpr::List(vec![lit(b"x")])))))
        );
    }

    #[test]
    fn a_keyword_in_word_position_is_a_word() {
        assert_eq!(
            line(b"echo if\n"),
            simple(vec![lit(b"echo"), lit(b"if")]),
            "a keyword after the first word is a word (syn.y:78)"
        );
        assert_eq!(
            line(b"~ a if\n"),
            Ast::Match { subject: lit(b"a"), patterns: vec![lit(b"if")] }
        );
    }

    #[test]
    fn a_quoted_word_is_not_a_keyword() {
        assert_eq!(
            line(b"echo 'if'\n"),
            simple(vec![lit(b"echo"), WordExpr::Quoted(b"if".to_vec())])
        );
    }

    // ---- the command forms (syn.y:41-75) ----

    #[test]
    fn a_simple_takes_words_and_redirections_anywhere() {
        assert_eq!(
            line(b"echo hi >x y\n"),
            Ast::Simple {
                words: vec![lit(b"echo"), lit(b"hi"), lit(b"y")],
                redirs: vec![Redir {
                    kind: RedirKind::Write,
                    fd0: 1,
                    fd1: 0,
                    target: Some(lit(b"x")),
                }],
            }
        );
        assert_eq!(
            line(b"echo hi >[2]file\n"),
            Ast::Simple {
                words: vec![lit(b"echo"), lit(b"hi")],
                redirs: vec![Redir {
                    kind: RedirKind::Write,
                    fd0: 2,
                    fd1: 0,
                    target: Some(lit(b"file")),
                }],
            },
            ">[2]file: the target is a Literal"
        );
    }

    #[test]
    fn a_bare_2_before_a_redirection_is_an_argument_and_a_second_stdout_redirect() {
        // rc's grammar is Plan 9's (`redir: REDIR word | DUP`): `2>g` is the
        // word `2` followed by a second stdout redirect, not a stderr
        // redirect — that is `>[2]g` or `>[2=1]`.
        assert_eq!(
            line(b"cmd >f 2>g\n"),
            Ast::Simple {
                words: vec![lit(b"cmd"), lit(b"2")],
                redirs: vec![
                    Redir { kind: RedirKind::Write, fd0: 1, fd1: 0, target: Some(lit(b"f")) },
                    Redir { kind: RedirKind::Write, fd0: 1, fd1: 0, target: Some(lit(b"g")) },
                ],
            }
        );
    }

    #[test]
    #[allow(clippy::type_complexity)]
    fn the_redirection_kinds_carry_their_decorations() {
        let cases: &[(&[u8], RedirKind, u32, u32, Option<&[u8]>)] = &[
            (b">x\n", RedirKind::Write, 1, 0, Some(b"x")),
            (b">>x\n", RedirKind::Append, 1, 0, Some(b"x")),
            (b"<x\n", RedirKind::Read, 0, 0, Some(b"x")),
            (b"<>x\n", RedirKind::ReadWrite, 0, 0, Some(b"x")),
            (b">[2=1]\n", RedirKind::Dup { close: false }, 1, 2, None),
            (b">[3=]\n", RedirKind::Dup { close: true }, 3, 0, None),
        ];
        for (script, kind, fd0, fd1, target) in cases {
            match line(script) {
                Ast::Redir { redir, body } => {
                    assert_eq!(redir.kind, *kind, "{:?}", String::from_utf8_lossy(script));
                    assert_eq!(redir.fd0, *fd0);
                    assert_eq!(redir.fd1, *fd1);
                    assert_eq!(redir.target, target.map(lit));
                    assert!(matches!(*body, Ast::Empty));
                }
                other => panic!("{:?}: {other:?}", String::from_utf8_lossy(script)),
            }
        }
    }

    #[test]
    fn dup_and_pipe_decorations_round_trip_through_the_printer() {
        for script in [">[2=1] echo cmd", ">[3=] echo hi", "echo a|[2=1]echo b", "echo a|[2]echo b"]
        {
            let mut input = script.as_bytes().to_vec();
            input.push(b'\n');
            let printed = String::from_utf8(crate::ast::print(&line(&input)))
                .expect("the printer writes ascii");
            assert_eq!(printed, script, "{script} must print as it parses");
        }
    }

    #[test]
    fn a_prefix_redirection_scopes_the_pipe_level() {
        assert_eq!(
            line(b">x echo a | tr\n"),
            Ast::Redir {
                redir: Redir { kind: RedirKind::Write, fd0: 1, fd1: 0, target: Some(lit(b"x")) },
                body: Box::new(Ast::Pipe {
                    left: Box::new(simple(vec![lit(b"echo"), lit(b"a")])),
                    right: Box::new(cmd(b"tr")),
                    fd0: 1,
                    fd1: 0,
                }),
            },
            "the donor's %prec BANG puts the pipe inside the redirection"
        );
    }

    #[test]
    fn a_prefix_assignment_groups_with_its_command() {
        assert_eq!(
            line(b"x=y echo hi\n"),
            Ast::Brace(vec![
                Ast::Assign { name: lit(b"x"), value: lit(b"y") },
                simple(vec![lit(b"echo"), lit(b"hi")]),
            ])
        );
        assert_eq!(
            line(b"x=y\n"),
            Ast::Assign { name: lit(b"x"), value: lit(b"y") },
            "an assignment with no command is the command"
        );
    }

    #[test]
    fn a_later_brace_attaches_its_epilog_redirections() {
        assert_eq!(
            line(b"{ echo a } >[2]file\n"),
            Ast::Redir {
                redir: Redir { kind: RedirKind::Write, fd0: 2, fd1: 0, target: Some(lit(b"file")) },
                body: Box::new(Ast::Brace(vec![simple(vec![lit(b"echo"), lit(b"a")])])),
            }
        );
    }

    #[test]
    fn the_two_for_forms_are_distinct() {
        assert_eq!(
            line(b"for(i in a b) echo $i\n"),
            Ast::For {
                name: lit(b"i"),
                in_words: Some(vec![lit(b"a"), lit(b"b")]),
                body: Box::new(simple(vec![lit(b"echo"), WordExpr::Var(b"i".to_vec())])),
            }
        );
        assert_eq!(
            line(b"for(i) echo $i\n"),
            Ast::For {
                name: lit(b"i"),
                in_words: None,
                body: Box::new(simple(vec![lit(b"echo"), WordExpr::Var(b"i".to_vec())])),
            },
            "no in: the implicit $* loop"
        );
        assert_eq!(
            line(b"for(i in ) echo x\n"),
            Ast::For {
                name: lit(b"i"),
                in_words: Some(Vec::new()),
                body: Box::new(simple(vec![lit(b"echo"), lit(b"x")])),
            },
            "in with no words is a loop over nothing"
        );
    }

    #[test]
    fn an_if_condition_is_a_paren_body() {
        assert_eq!(
            line(b"if(echo a) echo b\n"),
            Ast::If {
                negated: false,
                cond: Some(Box::new(Ast::Paren(vec![simple(vec![lit(b"echo"), lit(b"a")])]))),
                body: Box::new(simple(vec![lit(b"echo"), lit(b"b")])),
            },
            "the condition is a command group, not a word"
        );
    }

    #[test]
    fn a_while_takes_a_paren_body() {
        assert_eq!(
            line(b"while(echo a) echo b\n"),
            Ast::While {
                cond: Box::new(Ast::Paren(vec![simple(vec![lit(b"echo"), lit(b"a")])])),
                body: Box::new(simple(vec![lit(b"echo"), lit(b"b")])),
            }
        );
    }

    #[test]
    fn if_not_follows_an_if_across_lines() {
        let ast = lines(b"if(0) echo a\nif not echo b\n");
        assert_eq!(ast.len(), 2);
        assert_eq!(
            ast[1][0],
            Ast::If {
                negated: true,
                cond: None,
                body: Box::new(simple(vec![lit(b"echo"), lit(b"b")]))
            }
        );
        assert_eq!(
            ast[0][0],
            Ast::If {
                negated: false,
                cond: Some(Box::new(Ast::Paren(vec![simple(vec![lit(b"0")])]))),
                body: Box::new(simple(vec![lit(b"echo"), lit(b"a")])),
            }
        );
    }

    #[test]
    fn if_not_survives_a_blank_line_and_an_empty_one_preserves_it() {
        let ast = lines(b"if(1) echo a\n\nif not echo c\n");
        assert_eq!(ast.len(), 3, "the blank line is an empty line");
        assert!(matches!(ast[2][0], Ast::If { negated: true, .. }));
        let ast = lines(b"if(1) echo a\nif not\n;\nif not echo c\n");
        assert!(matches!(ast[2][0], Ast::If { negated: true, .. }), "{ast:?}");
    }

    #[test]
    fn if_not_after_a_brace_body_is_the_donors_error() {
        // `code.c:391-394`: a NOT leaves iflast false unless its body is an
        // if; plan9port reports the same on this script.
        assert_eq!(
            error(b"if(1) echo a\nif not {\n\techo b\n}\nif not echo c\n").message(),
            "`if not' does not follow `if(...)'"
        );
    }

    #[test]
    fn if_not_without_an_if_is_the_donors_error() {
        assert_eq!(text(b"if not echo x\n"), "rc: line 1: `if not' does not follow `if(...)'\n");
        assert_eq!(error(b"if not echo x\n").message(), "`if not' does not follow `if(...)'");
    }

    #[test]
    fn a_switch_splits_its_cases() {
        let ast = line(b"switch a {case a; echo yes; case *; echo def}\n");
        assert_eq!(
            ast,
            Ast::Switch {
                subject: lit(b"a"),
                cases: vec![
                    (vec![lit(b"a")], vec![simple(vec![lit(b"echo"), lit(b"yes")])]),
                    (vec![lit(b"\x01*")], vec![simple(vec![lit(b"echo"), lit(b"def")])]),
                ],
            }
        );
        assert_eq!(
            line(b"switch(a){case; echo none}\n"),
            Ast::Switch {
                subject: WordExpr::List(vec![lit(b"a")]),
                cases: vec![(Vec::new(), vec![simple(vec![lit(b"echo"), lit(b"none")])])],
            },
            "a case with no pattern matches nothing"
        );
    }

    #[test]
    fn a_switch_without_a_case_is_the_donors_error() {
        assert_eq!(text(b"switch (x) { echo no }\n"), "rc: line 1: case missing in switch\n");
    }

    #[test]
    fn a_fn_defines_or_removes_or_defines_every_name() {
        assert_eq!(
            line(b"fn f { echo hi }\n"),
            Ast::Fn {
                name: lit(b"f"),
                body: Some(Box::new(Ast::Brace(vec![simple(vec![lit(b"echo"), lit(b"hi")])]))),
            }
        );
        assert_eq!(
            line(b"fn f\n"),
            Ast::Fn { name: lit(b"f"), body: None },
            "no body removes the function (Xdelfn)"
        );
        assert_eq!(
            line(b"fn a b { echo hi }\n"),
            Ast::Fn {
                name: WordExpr::List(vec![lit(b"a"), lit(b"b")]),
                body: Some(Box::new(Ast::Brace(vec![simple(vec![lit(b"echo"), lit(b"hi")])]))),
            },
            "Xfn defines every name"
        );
        assert_eq!(line(b"fn\n"), Ast::Fn { name: WordExpr::List(Vec::new()), body: None });
    }

    #[test]
    fn twiddle_takes_a_subject_and_patterns() {
        assert_eq!(
            line(b"~ a b c\n"),
            Ast::Match { subject: lit(b"a"), patterns: vec![lit(b"b"), lit(b"c")] }
        );
    }

    #[test]
    fn async_marks_the_command_before_it() {
        let ast = lines(b"a & b\n");
        assert_eq!(ast[0][0], Ast::Async(Box::new(cmd(b"a"))), "a & b is two commands");
        assert_eq!(ast[0][1], cmd(b"b"));
        let wait = lines(b"a &\n");
        assert_eq!(wait.len(), 1);
        assert!(matches!(wait[0][0], Ast::Async(_)));
    }

    #[test]
    fn an_empty_line_is_an_empty_sequence() {
        assert_eq!(lines(b"\n\n"), vec![Vec::new(), Vec::new()]);
        assert_eq!(lines(b""), Vec::<Vec<Ast>>::new());
    }

    #[test]
    fn an_empty_command_is_legal_where_the_donor_allows_it() {
        assert_eq!(
            line(b"{ if(echo) }\n"),
            Ast::Brace(vec![Ast::If {
                negated: false,
                cond: Some(Box::new(Ast::Paren(vec![simple(vec![lit(b"echo")])]))),
                body: Box::new(Ast::Empty),
            }])
        );
    }

    // ---- the here sink (here.c) ----

    #[test]
    fn a_here_body_is_collected_after_the_line() {
        let record = Record::default();
        let mut parser =
            Parser::with_here(Bytes::new(b"cat <<EOF\nbody\nEOF\necho done\n"), record.clone());
        let first = parser.line().expect("parses").expect("a line");
        assert_eq!(
            first,
            vec![Ast::Simple {
                words: vec![lit(b"cat")],
                redirs: vec![Redir {
                    kind: RedirKind::Here { quoted: false, handle: 0 },
                    fd0: 0,
                    fd1: 0,
                    target: Some(lit(b"EOF")),
                }],
            }]
        );
        assert_eq!(record.reserved.borrow().as_slice(), &[(b"EOF".to_vec(), false)]);
        assert_eq!(record.bodies.borrow().as_slice(), &[b"body\n".to_vec()]);
        assert_eq!(
            parser.line().expect("parses"),
            Some(vec![simple(vec![lit(b"echo"), lit(b"done")])])
        );
        assert!(parser.line().expect("parses").is_none());
    }

    #[test]
    fn a_quoted_here_tag_makes_the_body_literal() {
        let record = Record::default();
        let mut parser = Parser::with_here(Bytes::new(b"cat <<'EOF'\n$x\nEOF\n"), record.clone());
        let first = parser.line().expect("parses").expect("a line");
        match &first[0] {
            Ast::Simple { redirs, .. } => {
                assert_eq!(redirs.len(), 1);
                assert_eq!(redirs[0].kind, RedirKind::Here { quoted: true, handle: 0 });
                assert_eq!(redirs[0].target, Some(WordExpr::Quoted(b"EOF".to_vec())));
            }
            other => panic!("expected a simple command, got {other:?}"),
        }
        assert_eq!(record.reserved.borrow().as_slice(), &[(b"EOF".to_vec(), true)]);
        assert_eq!(record.bodies.borrow().as_slice(), &[b"$x\n".to_vec()]);
    }

    #[test]
    fn a_here_tag_that_is_not_a_word_is_the_donors_error() {
        assert_eq!(text(b"cat <<a^b\n"), "rc: line 1: Bad here tag\n");
    }

    // ---- the depth bound (rc.h:36, y.tab.c:347-348) ----

    fn nested_braces(levels: usize) -> Vec<u8> {
        let mut script = Vec::new();
        script.extend(std::iter::repeat_n(b'{', levels));
        script.extend_from_slice(b"echo hi");
        script.extend(std::iter::repeat_n(b'}', levels));
        script.push(b'\n');
        script
    }

    #[test]
    fn five_hundred_braces_parse_and_five_hundred_one_do_not() {
        lines(&nested_braces(YYMAXDEPTH));
        let error = error(&nested_braces(YYMAXDEPTH + 1));
        assert_eq!(error.message(), "yacc stack overflow");
        assert!(error.text(None, false).starts_with(b"rc: line 1: "));
    }

    // ---- the error shape (subr.c:27-46) ----

    #[test]
    fn a_syntax_error_is_the_donors_text_and_status() {
        let error = error(b"echo )\n");
        assert_eq!(error.message(), "syntax error");
        assert_eq!(
            String::from_utf8(error.text(None, false)).expect("ascii"),
            "rc: line 1: token ')': syntax error\n"
        );
        assert_eq!(
            String::from_utf8(error.text(Some(b"/tmp/script"), false)).expect("ascii"),
            "rc: /tmp/script:1: token ')': syntax error\n",
            "a command file read non-interactively"
        );
        assert_eq!(
            String::from_utf8(error.text(Some(b"/tmp/script"), true)).expect("ascii"),
            "rc: /tmp/script: token ')': syntax error\n",
            "an interactive command file has no line"
        );
        assert_eq!(
            String::from_utf8(error.text(None, true)).expect("ascii"),
            "rc: token ')': syntax error\n",
            "an interactive console has no file and no line"
        );
    }

    #[test]
    fn a_line_without_its_newline_is_an_error() {
        assert_eq!(error(b"echo hi").message(), "missing newline at end of line");
    }

    #[test]
    fn the_rest_of_a_bad_line_is_skipped() {
        let mut parser = Parser::new(Bytes::new(b"echo ) ; echo a\necho ok\n"));
        assert!(parser.line().is_err());
        assert_eq!(
            parser.line().expect("the next line parses"),
            Some(vec![simple(vec![lit(b"echo"), lit(b"ok")])])
        );
        assert!(parser.line().expect("the end").is_none());
    }

    #[test]
    fn a_top_level_brace_is_a_syntax_error() {
        assert_eq!(
            String::from_utf8(error(b"}\n").text(None, false)).expect("ascii"),
            "rc: line 1: token '}': syntax error\n"
        );
    }

    // ---- the printed tree reads back (ast.rs) ----

    fn round_trip(ast: Ast) {
        let text = crate::ast::print(&ast);
        let mut script = text.clone();
        script.push(b'\n');
        let mut parser = Parser::with_here(Bytes::new(&script), Record::default());
        let back =
            parser.line().unwrap_or_else(|error| panic!("{error} from {text:?}")).expect("a line");
        assert_eq!(back, vec![ast], "printed {:?}", String::from_utf8_lossy(&text));
        assert!(parser.line().expect("the end").is_none());
    }

    #[test]
    fn every_word_form_round_trips() {
        let body = || Box::new(Ast::Brace(vec![simple(vec![lit(b"echo"), lit(b"p"), lit(b"q")])]));
        for word in [
            lit(b"abc"),
            lit(b"a\x01*"),
            WordExpr::Quoted(b"a b".to_vec()),
            WordExpr::Quoted(Vec::new()),
            WordExpr::Quoted(b"it's".to_vec()),
            WordExpr::Var(b"x".to_vec()),
            WordExpr::Var(b"a.b".to_vec()),
            WordExpr::Count(b"x".to_vec()),
            WordExpr::QJoin(b"x".to_vec()),
            WordExpr::VarOf(Box::new(WordExpr::Var(b"i".to_vec()))),
            WordExpr::CountOf(Box::new(WordExpr::Var(b"i".to_vec()))),
            WordExpr::QJoinOf(Box::new(WordExpr::Var(b"i".to_vec()))),
            WordExpr::Subscript {
                name: Box::new(lit(b"x")),
                ranges: vec![
                    SubscriptRange { from: 2, to: Some(2) },
                    SubscriptRange { from: 4, to: None },
                ],
            },
            WordExpr::SubscriptWords {
                name: Box::new(lit(b"x")),
                words: vec![WordExpr::Var(b"1".to_vec())],
            },
            WordExpr::Concat(vec![lit(b"a"), lit(b"b")]),
            WordExpr::Backquote { split: None, body: body() },
            WordExpr::Backquote { split: Some(b":".to_vec()), body: body() },
            WordExpr::List(Vec::new()),
            WordExpr::List(vec![WordExpr::Var(b"n".to_vec()), lit(b"x")]),
            WordExpr::PipeFd { dir: PipeDir::Read, body: body() },
            WordExpr::PipeFd { dir: PipeDir::Write, body: body() },
        ] {
            round_trip(simple(vec![word]));
        }
    }

    #[test]
    fn every_node_round_trips() {
        let echo = |word: &[u8]| simple(vec![lit(b"echo"), lit(word)]);
        let cond = |command: Ast| Some(Box::new(Ast::Paren(vec![command])));
        let redir = |kind: RedirKind, fd0: u32, fd1: u32, target: Option<WordExpr>| Redir {
            kind,
            fd0,
            fd1,
            target,
        };
        let nodes = vec![
            simple(vec![lit(b"echo"), lit(b"hi")]),
            Ast::Simple {
                words: vec![lit(b"echo"), lit(b"hi")],
                redirs: vec![redir(RedirKind::Write, 2, 0, Some(lit(b"file")))],
            },
            Ast::Assign {
                name: lit(b"prompt"),
                value: WordExpr::List(vec![
                    WordExpr::Quoted(b"% ".to_vec()),
                    WordExpr::Quoted(b"\t".to_vec()),
                ]),
            },
            Ast::Assign { name: lit(b"n"), value: WordExpr::List(Vec::new()) },
            Ast::Brace(vec![echo(b"a"), echo(b"b")]),
            Ast::Subshell(Box::new(echo(b"a"))),
            Ast::If { negated: false, cond: cond(echo(b"a")), body: Box::new(echo(b"b")) },
            Ast::Brace(vec![Ast::If {
                negated: false,
                cond: cond(echo(b"a")),
                body: Box::new(Ast::Empty),
            }]),
            Ast::For {
                name: lit(b"i"),
                in_words: Some(vec![lit(b"a"), lit(b"b")]),
                body: Box::new(echo(b"x")),
            },
            Ast::For { name: lit(b"i"), in_words: None, body: Box::new(echo(b"x")) },
            Ast::For { name: lit(b"i"), in_words: Some(Vec::new()), body: Box::new(echo(b"x")) },
            Ast::While { cond: Box::new(Ast::Paren(vec![echo(b"a")])), body: Box::new(echo(b"b")) },
            Ast::Switch {
                subject: lit(b"x"),
                cases: vec![
                    (vec![lit(b"a")], vec![echo(b"yes")]),
                    (vec![lit(b"\x01*")], vec![echo(b"def")]),
                    (Vec::new(), Vec::new()),
                ],
            },
            Ast::Fn { name: lit(b"f"), body: Some(Box::new(Ast::Brace(vec![echo(b"hi")]))) },
            Ast::Fn { name: lit(b"f"), body: None },
            Ast::Fn {
                name: WordExpr::List(vec![lit(b"a"), lit(b"b")]),
                body: Some(Box::new(Ast::Brace(Vec::new()))),
            },
            Ast::Match { subject: lit(b"x"), patterns: vec![lit(b"a"), lit(b"\x01*")] },
            Ast::And { left: Box::new(echo(b"a")), right: Box::new(echo(b"b")) },
            Ast::Or { left: Box::new(echo(b"a")), right: Box::new(echo(b"b")) },
            Ast::Not(Box::new(echo(b"a"))),
            Ast::Pipe { left: Box::new(echo(b"a")), right: Box::new(echo(b"b")), fd0: 1, fd1: 0 },
            Ast::Pipe { left: Box::new(echo(b"a")), right: Box::new(echo(b"b")), fd0: 2, fd1: 0 },
            Ast::Async(Box::new(echo(b"a"))),
            Ast::Redir {
                redir: redir(RedirKind::Write, 2, 0, Some(lit(b"file"))),
                body: Box::new(echo(b"cmd")),
            },
            Ast::Redir {
                redir: redir(
                    RedirKind::Here { quoted: true, handle: 0 },
                    0,
                    0,
                    Some(WordExpr::Quoted(b"EOF".to_vec())),
                ),
                body: Box::new(Ast::Empty),
            },
            Ast::Redir {
                redir: redir(RedirKind::Dup { close: false }, 2, 1, None),
                body: Box::new(echo(b"cmd")),
            },
            Ast::Redir {
                redir: redir(RedirKind::Dup { close: true }, 3, 0, None),
                body: Box::new(Ast::Empty),
            },
            // Empty operands need a terminator the parser can see; a brace
            // provides one (syn.y's body allows `}` after an empty cmd).
            Ast::Brace(vec![Ast::And { left: Box::new(echo(b"a")), right: Box::new(Ast::Empty) }]),
            Ast::Brace(vec![Ast::Pipe {
                left: Box::new(echo(b"a")),
                right: Box::new(Ast::Empty),
                fd0: 1,
                fd1: 0,
            }]),
            Ast::Brace(vec![Ast::Redir {
                redir: redir(RedirKind::Read, 0, 0, Some(lit(b"x"))),
                body: Box::new(Ast::Empty),
            }]),
        ];
        for node in nodes {
            round_trip(node);
        }
        // `if not` is legal only after an `if (...)` (code.c:204-210), so
        // its printed line needs the donor's preceding line.
        let mut script = b"if(echo a) echo a\n".to_vec();
        script.extend(crate::ast::print(&Ast::If {
            negated: true,
            cond: None,
            body: Box::new(echo(b"b")),
        }));
        script.push(b'\n');
        let mut parser = Parser::with_here(Bytes::new(&script), Record::default());
        assert!(parser.line().expect("the if parses").is_some());
        assert_eq!(
            parser.line().expect("the if not parses"),
            Some(vec![Ast::If { negated: true, cond: None, body: Box::new(echo(b"b")) }]),
            "if not follows the previous line's if"
        );
    }

    #[test]
    fn the_checker_shapes_parse_and_print() {
        for script in [
            &b"prompt=('% ' '\\t')\n"[..],
            b"path=(. /bin)\n",
            b"n=()\n",
            b"n=($n x)\n",
            b"svcportfound=$d\n",
            b"echo $x(2)\n",
            b"echo $\"x\n",
            b"echo a^b\n",
            b"echo >[2]file\n",
            b"echo `{echo p q}\n",
        ] {
            let ast = line(script);
            round_trip(ast);
        }
    }

    // ---- the grammar table ----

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

    /// The table's accepted scripts print to text that parses back to the
    /// same lines: the printer and the parser are inverses on the donor's
    /// own grammar rows, not only on the hand-built nodes above.  A here
    /// row is skipped: the body is read from the source after the line, so
    /// a printed line alone would not carry it.
    #[test]
    fn the_grammar_tables_lines_print_and_parse_again() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracle/parse.tsv");
        let table = std::fs::read_to_string(path).expect("the grammar table is there");
        let mut checked = 0;
        for (index, row) in table.lines().enumerate() {
            if row.is_empty() || row.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = row.split('\t').collect();
            assert_eq!(fields.len(), 4, "row {}: four tab-separated fields", index + 1);
            if fields[1] != "ok" || fields[0].contains("<<") {
                continue;
            }
            let script = unescape(fields[0]);
            let lines = lines(&script);
            let mut printed = Vec::new();
            for line in &lines {
                printed.extend(crate::ast::print_sequence(line));
                printed.push(b'\n');
            }
            let mut parser = Parser::with_here(Bytes::new(&printed), Record::default());
            let back = parser.parse_all().unwrap_or_else(|error| {
                panic!("row {} printed {:?}: {error}", index + 1, String::from_utf8_lossy(&printed))
            });
            assert_eq!(
                back,
                lines,
                "row {} printed {:?}",
                index + 1,
                String::from_utf8_lossy(&printed)
            );
            checked += 1;
        }
        assert!(checked >= 20, "{checked} accepted rows round-tripped");
    }

    #[test]
    fn the_grammar_table_parses_as_it_says() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/oracle/parse.tsv");
        let table = std::fs::read_to_string(path).expect("the grammar table is there");
        let mut rows = 0;
        let mut accepted = 0;
        let mut rejected = 0;
        for (index, line) in table.lines().enumerate() {
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            assert_eq!(fields.len(), 4, "row {}: four tab-separated fields", index + 1);
            let script = unescape(fields[0]);
            let mut parser = Parser::with_here(Bytes::new(&script), Record::default());
            let verdict = loop {
                match parser.line() {
                    Ok(Some(_)) => continue,
                    Ok(None) => break Ok(()),
                    Err(error) => break Err(error),
                }
            };
            match fields[1] {
                "ok" => {
                    assert!(
                        verdict.is_ok(),
                        "row {} ({:?}): expected a parse, got {}",
                        index + 1,
                        String::from_utf8_lossy(&script),
                        verdict.as_ref().expect_err("an error")
                    );
                    accepted += 1;
                }
                "err" => {
                    assert!(
                        verdict.is_err(),
                        "row {} ({:?}): expected an error",
                        index + 1,
                        String::from_utf8_lossy(&script)
                    );
                    rejected += 1;
                }
                other => panic!("row {}: unknown verdict {other:?}", index + 1),
            }
            rows += 1;
        }
        assert!(rows >= 30, "the table is not small ({rows} rows)");
        assert!(accepted >= 20 && rejected >= 5, "{accepted} accepted, {rejected} rejected");
    }
}
