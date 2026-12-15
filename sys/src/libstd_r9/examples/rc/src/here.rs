//! `here.c`: here documents collected at compile time.
//!
//! `heredoc` reserves a name while the tag is parsed (`here.c:24-41`):
//! `/tmp/here%04x.%04x`, the process id and a per-run serial in lower-case
//! hex (`hexnum`, `here.c:15-21`).  `readhere` fills each reserved body
//! after the line's newline (`here.c:50-93`): it reads the same source
//! until a line equal to the tag, substitutes `$` unless the tag was
//! quoted (`psubst`, `here.c:96-141`), and writes the body to the file.
//! The donor creates it `0666` — `Creat` is `create(file, 1, 0666)` and
//! Plan 9 has no umask (`plan9.c:587-590`, `here.c:61`).  The file is
//! unlinked when the redirection runs (`Xdelhere`; 11-10 calls
//! [`Here::remove`]).
//!
//! The core never opens a real file: [`HereFiles`] is the injected file
//! system.  The host pins are a mock; the r9 shell (11-10) implements it
//! with `std::fs`.  The live `<<` venue is the suite gate's ramfs on
//! `/tmp` (11-12), because the smoke images' `/tmp` is a read-only paqfs
//! (`Pitfall 8`).
//!
//! Two donor details are kept rather than tidied: a body line is subject
//! to the donor's small `$` substitution (`$name`, `$n`, `$$`), not to
//! full word expansion — `$#` and `$"` are plain text there; and the
//! donor's `NLINE` 4096 split is reproduced, a line longer than the buffer
//! being handled in chunks (`here.c:44-47, 68-76`).

use std::io;

use crate::ast::{WordExpr, deglob};
use crate::parse::{HereSink, HereSource};
use crate::sys::{OpenMode, Sys};
use crate::word::Env;

/// The donor's line buffer (`NLINE`, `here.c:47`): a longer line is
/// processed in chunks, tag comparison and substitution per chunk.
pub const NLINE: usize = 4096;

/// The donor's create mode (`Creat`, `plan9.c:587-590`; no umask on
/// Plan 9): `create(file, 1, 0666)`.
pub const HERE_MODE: u32 = 0o666;

/// The file system a here body is written through (`Creat`/`pchr`/
/// `cleanhere` in the donor).  Only the shell implements this over a
/// real `/tmp`; the core's tests are a mock.
pub trait HereFiles {
    /// Create `name` with `mode`, truncating an existing file.
    fn create(&mut self, name: &[u8], mode: u32) -> io::Result<()>;

    /// Append the body bytes to `name`.
    fn write(&mut self, name: &[u8], bytes: &[u8]) -> io::Result<()>;

    /// Unlink `name` (`cleanhere`; the donor ignores the result).
    fn remove(&mut self, name: &[u8]) -> io::Result<()>;
}

/// [`HereFiles`] over the shell's own process boundary: `Creat`, the
/// body's one write, and `cleanhere` — the donor's three calls
/// (`here.c:61,76,98`), through the same [`Sys`] as the rest of the shell.
pub struct SysHeres<'a, S: Sys> {
    sys: &'a mut S,
}

impl<'a, S: Sys> SysHeres<'a, S> {
    /// A file system over `sys`.
    pub fn new(sys: &'a mut S) -> Self {
        Self { sys }
    }
}

impl<S: Sys> HereFiles for SysHeres<'_, S> {
    fn create(&mut self, name: &[u8], mode: u32) -> io::Result<()> {
        let fd = self.sys.create(name, OpenMode::Write, mode)?;
        self.sys.close(fd)
    }

    fn write(&mut self, name: &[u8], bytes: &[u8]) -> io::Result<()> {
        let fd = self.sys.open(name, OpenMode::Write)?;
        let mut at = 0;
        while at < bytes.len() {
            match self.sys.write(fd, &bytes[at..]) {
                Ok(0) => break,
                Ok(count) => at += count,
                Err(error) => {
                    let _ = self.sys.close(fd);
                    return Err(error);
                }
            }
        }
        self.sys.close(fd)
    }

    fn remove(&mut self, name: &[u8]) -> io::Result<()> {
        self.sys.remove(name)
    }
}

/// One reserved body: its tag, whether the tag was quoted, and its file.
struct Document {
    tag: Vec<u8>,
    quoted: bool,
    name: Vec<u8>,
}

/// The parser's [`HereSink`] and the executor's unlinker (`here.c`).
///
/// The handle the parser stores in [`crate::ast::RedirKind::Here`] is the
/// index returned by [`reserve`](HereSink::reserve); [`remove`](Self::remove)
/// maps it back to the file name.
pub struct Here<'a, F: HereFiles> {
    env: &'a dyn Env,
    files: F,
    pid: u32,
    serial: u32,
    handle_base: usize,
    documents: Vec<Document>,
    collected: usize,
}

impl<'a, F: HereFiles> Here<'a, F> {
    /// A sink naming files for `pid` and reading substitutions from
    /// `env`.
    pub fn new(pid: u32, env: &'a dyn Env, files: F) -> Self {
        Self::with_base(pid, 0, 0, env, files)
    }

    /// A sink continuing from `serial` and `handle_base`, so nested
    /// parses do not reuse an outer script's file names or handles.
    pub fn with_base(
        pid: u32,
        serial: u32,
        handle_base: usize,
        env: &'a dyn Env,
        files: F,
    ) -> Self {
        Self { env, files, pid, serial, handle_base, documents: Vec::new(), collected: 0 }
    }

    /// The next serial after the reservations made so far.
    pub fn next_serial(&self) -> u32 {
        self.serial
    }

    /// The injected file system, for a test or the shell that owns it.
    pub fn files(&self) -> &F {
        &self.files
    }

    /// The file a handle names, once reserved.
    pub fn name(&self, handle: usize) -> Option<&[u8]> {
        handle
            .checked_sub(self.handle_base)
            .and_then(|index| self.documents.get(index))
            .map(|document| document.name.as_slice())
    }

    /// The files reserved so far, by handle: what the interpreter opens
    /// and unlinks when a `<<` redirection runs.
    pub fn names(&self) -> Vec<Vec<u8>> {
        self.documents.iter().map(|document| document.name.clone()).collect()
    }

    /// Unlink the handle's file when its redirection runs (`Xdelhere`);
    /// the donor ignores a failure, so a caller may too.
    pub fn remove(&mut self, handle: usize) -> io::Result<()> {
        match self.name(handle).map(|name| name.to_vec()) {
            Some(name) => self.files.remove(&name),
            None => Ok(()),
        }
    }

    /// `readhere` for one reserved body (`here.c:50-93`).
    fn collect(&mut self, index: usize, source: &mut dyn HereSource) -> io::Result<()> {
        let (tag, quoted, name) = {
            let document = &self.documents[index];
            (document.tag.clone(), document.quoted, document.name.clone())
        };
        self.files.create(&name, HERE_MODE)?;
        let mut body = Vec::new();
        while let Some((chunk, newline)) = read_chunk(source)? {
            if chunk == tag {
                break;
            }
            if quoted {
                body.extend_from_slice(&chunk);
            } else {
                substitute(&mut body, &chunk, self.env);
            }
            if newline {
                body.push(b'\n');
            }
        }
        self.files.write(&name, &body)
    }
}

impl<F: HereFiles> HereSink for Here<'_, F> {
    /// `heredoc` (`here.c:24-41`): name the body while the tag parses.
    fn reserve(&mut self, tag: &WordExpr, quoted: bool) -> usize {
        let tag = match tag {
            WordExpr::Literal(bytes) => deglob(bytes),
            WordExpr::Quoted(bytes) => bytes.clone(),
            _ => Vec::new(),
        };
        let serial = self.serial;
        self.serial = self.serial.wrapping_add(1);
        let name =
            format!("/tmp/here{:04x}.{:04x}", self.pid & 0xffff, serial & 0xffff).into_bytes();
        self.documents.push(Document { tag, quoted, name });
        self.handle_base + self.documents.len() - 1
    }

    /// `readhere` (`here.c:50-93`): fill every reservation made since the
    /// last fill, in order.
    fn fill(&mut self, source: &mut dyn HereSource) -> io::Result<()> {
        while self.collected < self.documents.len() {
            let index = self.collected;
            self.collect(index, source)?;
            self.collected += 1;
        }
        Ok(())
    }
}

/// One `NLINE`-bounded line of a body: the bytes, and whether a newline
/// ended it.  `None` at the end; a partial tail is dropped, as the
/// donor's loop never flushes one (`here.c:67-84`).
fn read_chunk(source: &mut dyn HereSource) -> io::Result<Option<(Vec<u8>, bool)>> {
    let mut chunk = Vec::new();
    loop {
        if chunk.len() == NLINE {
            return Ok(Some((chunk, false)));
        }
        match source.read_here_byte()? {
            Some(b'\n') => return Ok(Some((chunk, true))),
            Some(byte) => chunk.push(byte),
            None => return Ok(None),
        }
    }
}

/// `psubst` (`here.c:96-141`): `$name`, `$n` and `$$` in a here body.
/// This is the donor's small substitution, not full word expansion:
/// `$#` and `$"` are plain text here.
fn substitute(out: &mut Vec<u8>, line: &[u8], env: &dyn Env) {
    let mut at = 0;
    while at < line.len() {
        if line[at] != b'$' {
            let len = rune_len(line, at);
            out.extend_from_slice(&line[at..at + len]);
            at += len;
            continue;
        }
        at += 1;
        if at < line.len() && line[at] == b'$' {
            out.push(b'$');
            at += 1;
            continue;
        }
        let start = at;
        while at < line.len() && idchr(line[at]) {
            at += 1;
        }
        let name = &line[start..at];
        let mut n = 0usize;
        let mut digits = 0;
        while digits < name.len() && name[digits].is_ascii_digit() {
            n = n.saturating_mul(10).saturating_add(usize::from(name[digits] - b'0'));
            digits += 1;
        }
        if n != 0 && digits == name.len() {
            if let Some(word) = env.get_n(n).first() {
                out.extend_from_slice(word);
            }
        } else {
            pstrs(out, &env.get(name));
        }
        // The lexer's free caret after a name joins (`here.c:135-137`).
        if at < line.len() && line[at] == b'^' {
            at += 1;
        }
    }
}

/// `pstrs` (`here.c:143-152`): a list with single spaces.
fn pstrs(out: &mut Vec<u8>, words: &[Vec<u8>]) {
    for (index, word) in words.iter().enumerate() {
        if index > 0 {
            out.push(b' ');
        }
        out.extend_from_slice(word);
    }
}

/// `idchr` (`lex.c:19-30`).
fn idchr(byte: u8) -> bool {
    byte >= 0x80 || (byte > b' ' && !b"!\"#$%&'()+,-./:;<=>?@[\\]^`{|}~".contains(&byte))
}

/// The UTF-8 rune's length at `at`, one byte when `chartorune` would
/// answer `Runeerror`.
fn rune_len(bytes: &[u8], at: usize) -> usize {
    let byte = bytes[at];
    let len = match byte {
        0x00..=0x7f => 1,
        0xc0..=0xdf => 2,
        0xe0..=0xef => 3,
        0xf0..=0xf7 => 4,
        _ => 1,
    };
    if at + len <= bytes.len() && std::str::from_utf8(&bytes[at..at + len]).is_ok() {
        len
    } else {
        1
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    use super::*;
    use crate::ast::{Ast, RedirKind};
    use crate::lex::{Bytes, GLOB};
    use crate::parse::Parser;
    use crate::word::Vars;

    /// The pins' store, read-only here.
    #[derive(Default)]
    struct Store {
        vars: BTreeMap<Vec<u8>, Vec<Vec<u8>>>,
    }

    impl Store {
        fn with(pairs: &[(&[u8], &[&[u8]])]) -> Self {
            let mut store = Self::default();
            for (name, words) in pairs {
                store.vars.insert(name.to_vec(), words.iter().map(|word| word.to_vec()).collect());
            }
            store
        }
    }

    impl Env for Store {
        fn get(&self, name: &[u8]) -> Vec<Vec<u8>> {
            self.vars.get(name).cloned().unwrap_or_default()
        }

        fn get_n(&self, n: usize) -> Vec<Vec<u8>> {
            if n == 0 {
                return self.get(b"*");
            }
            self.get(b"*").get(n - 1).cloned().into_iter().collect()
        }

        fn count(&self) -> usize {
            self.get(b"*").len()
        }
    }

    impl Vars for Store {
        fn set(&mut self, name: &[u8], words: Vec<Vec<u8>>) {
            self.vars.insert(name.to_vec(), words);
        }
        fn set_n(&mut self, _n: usize, _words: Vec<Vec<u8>>) {
            unreachable!("the pins only read")
        }
        fn unset(&mut self, _name: &[u8]) {
            unreachable!("the pins only read")
        }
        fn function(&self, _name: &[u8]) -> Option<&Ast> {
            None
        }
        fn define_function(&mut self, _name: &[u8], _body: Option<Ast>) {
            unreachable!("the pins only read")
        }
    }

    #[derive(Default)]
    struct Log {
        creates: Vec<(Vec<u8>, u32)>,
        writes: Vec<(Vec<u8>, Vec<u8>)>,
        removes: Vec<Vec<u8>>,
        fail_create: bool,
    }

    /// A file system that records what the sink did.
    #[derive(Clone, Default)]
    struct Files {
        log: Rc<RefCell<Log>>,
    }

    impl Files {
        fn log(&self) -> std::cell::Ref<'_, Log> {
            self.log.borrow()
        }
    }

    impl HereFiles for Files {
        fn create(&mut self, name: &[u8], mode: u32) -> io::Result<()> {
            let mut log = self.log.borrow_mut();
            if log.fail_create {
                return Err(io::Error::other("no /tmp"));
            }
            log.creates.push((name.to_vec(), mode));
            Ok(())
        }

        fn write(&mut self, name: &[u8], bytes: &[u8]) -> io::Result<()> {
            self.log.borrow_mut().writes.push((name.to_vec(), bytes.to_vec()));
            Ok(())
        }

        fn remove(&mut self, name: &[u8]) -> io::Result<()> {
            self.log.borrow_mut().removes.push(name.to_vec());
            Ok(())
        }
    }

    struct Source {
        bytes: Vec<u8>,
        at: usize,
    }

    impl Source {
        fn new(bytes: &[u8]) -> Self {
            Self { bytes: bytes.to_vec(), at: 0 }
        }
    }

    impl HereSource for Source {
        fn read_here_byte(&mut self) -> io::Result<Option<u8>> {
            let byte = self.bytes.get(self.at).copied();
            self.at += usize::from(byte.is_some());
            Ok(byte)
        }
    }

    fn collect(script: &[u8], tag: WordExpr, quoted: bool, env: &Store) -> (Files, Vec<u8>) {
        let files = Files::default();
        let mut here = Here::new(0x1a2b, env, files.clone());
        let handle = here.reserve(&tag, quoted);
        assert_eq!(handle, 0, "one reservation");
        let mut source = Source::new(script);
        here.fill(&mut source).expect("fills");
        let log = files.log();
        assert_eq!(log.creates.len(), 1);
        let name = log.creates[0].0.clone();
        assert_eq!(log.writes.len(), 1);
        assert_eq!(log.writes[0].0, name);
        (files.clone(), log.writes[0].1.clone())
    }

    #[test]
    fn a_body_is_collected_to_its_tag_and_written_0666() {
        let (files, body) = collect(
            b"one\ntwo\nEOF\nrest\n",
            WordExpr::Literal(b"EOF".to_vec()),
            false,
            &Store::default(),
        );
        let log = files.log();
        assert_eq!(log.creates[0].1, HERE_MODE, "the donor's mode is 0666");
        assert_eq!(log.creates[0].0, b"/tmp/here1a2b.0000".to_vec());
        assert_eq!(body, b"one\ntwo\n");
    }

    #[test]
    fn a_quoted_tag_takes_the_body_literally() {
        let env = Store::with(&[(b"x", &[b"v"])]);
        let (_, body) = collect(b"a $x b\nEOF\n", WordExpr::Quoted(b"EOF".to_vec()), true, &env);
        assert_eq!(body, b"a $x b\n");
    }

    #[test]
    fn an_unquoted_tag_substitutes_the_donors_dollar_forms() {
        let env = Store::with(&[(b"x", &[b"v"]), (b"many", &[b"v", b"w"]), (b"*", &[b"p", b"q"])]);
        let (_, body) = collect(
            b"a $x b $2 $9 $$z $x^z\nEOF\n",
            WordExpr::Literal(b"EOF".to_vec()),
            false,
            &env,
        );
        assert_eq!(
            body, b"a v b q  $z vz\n",
            "$n past the list is empty; $$ is one $; ^ after a name joins"
        );
        let (_, body) = collect(b"$many\nEOF\n", WordExpr::Literal(b"EOF".to_vec()), false, &env);
        assert_eq!(body, b"v w\n", "pstrs joins a list with single spaces");
    }

    #[test]
    fn a_final_line_without_a_newline_is_dropped() {
        let (_, body) =
            collect(b"a\nb", WordExpr::Literal(b"EOF".to_vec()), false, &Store::default());
        assert_eq!(body, b"a\n", "the donor's EOF tail is never flushed");
    }

    #[test]
    fn a_body_over_nline_is_read_in_chunks() {
        let mut script = vec![b'x'; NLINE];
        script.extend_from_slice(b"\nEOF\n");
        let (_, body) =
            collect(&script, WordExpr::Literal(b"EOF".to_vec()), false, &Store::default());
        assert_eq!(body.len(), NLINE + 1, "the chunk and its newline");
    }

    #[test]
    fn handles_name_distinct_files_and_remove_unlinks() {
        let files = Files::default();
        let env = Store::default();
        let mut here = Here::new(0x00ff, &env, files.clone());
        let first = here.reserve(&WordExpr::Literal(b"EOF".to_vec()), false);
        let second = here.reserve(&WordExpr::Quoted(b"END".to_vec()), true);
        assert_eq!(first, 0);
        assert_eq!(second, 1);
        assert_eq!(here.name(first), Some(&b"/tmp/here00ff.0000"[..]));
        assert_eq!(here.name(second), Some(&b"/tmp/here00ff.0001"[..]));
        here.remove(first).expect("unlinks");
        assert_eq!(files.log().removes, vec![b"/tmp/here00ff.0000".to_vec()]);
    }

    #[test]
    fn fill_only_reads_new_reservations() {
        let files = Files::default();
        let env = Store::default();
        let mut here = Here::new(0x0001, &env, files.clone());
        here.reserve(&WordExpr::Literal(b"EOF".to_vec()), false);
        here.fill(&mut Source::new(b"a\nEOF\n")).expect("fills");
        here.reserve(&WordExpr::Literal(b"END".to_vec()), false);
        here.fill(&mut Source::new(b"b\nEND\n")).expect("fills");
        let log = files.log();
        assert_eq!(log.writes[0].1, b"a\n");
        assert_eq!(log.writes[1].1, b"b\n");
    }

    #[test]
    fn a_create_failure_is_an_io_error() {
        let files = Files::default();
        files.log.borrow_mut().fail_create = true;
        let env = Store::default();
        let mut here = Here::new(1, &env, files.clone());
        here.reserve(&WordExpr::Literal(b"EOF".to_vec()), false);
        let error = here.fill(&mut Source::new(b"a\nEOF\n")).expect_err("create fails");
        assert!(error.to_string().contains("no /tmp"));
        assert!(files.log().writes.is_empty());
    }

    #[test]
    fn the_parser_collects_a_here_through_this_sink() {
        let env = Store::with(&[(b"x", &[b"v"])]);
        let files = Files::default();
        let script = b"cat <<EOF\nhi $x\nEOF\n";
        let mut parser =
            Parser::with_here(Bytes::new(script), Here::new(0x1234, &env, files.clone()));
        let lines = parser.parse_all().expect("parses");
        let redir = match &lines[0][0] {
            Ast::Simple { redirs, .. } => redirs[0].clone(),
            other => panic!("expected a simple command, got {other:?}"),
        };
        let (quoted, handle) = match redir.kind {
            RedirKind::Here { quoted, handle } => (quoted, handle),
            other => panic!("expected a here redirection, got {other:?}"),
        };
        assert!(!quoted);
        assert_eq!(handle, 0);
        assert_eq!(
            redir.target,
            Some(WordExpr::Literal(vec![b'E', b'O', b'F'])),
            "the tag is the literal word"
        );
        let log = files.log();
        assert_eq!(log.creates[0].1, HERE_MODE);
        assert_eq!(log.writes[0].1, b"hi v\n");
    }

    #[test]
    fn a_tag_with_a_mark_is_deglobbed() {
        let (files, body) = collect(
            b"body\nEO*F\n",
            WordExpr::Literal(vec![b'E', b'O', GLOB, b'*', b'F']),
            false,
            &Store::default(),
        );
        assert_eq!(body, b"body\n");
        assert_eq!(files.log().writes[0].1, b"body\n");
    }
}
