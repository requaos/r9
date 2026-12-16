//! Harvey `sam/error.c` and `errors.h`.

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Err {
    Eopen,
    Ecreate,
    Emenu,
    Emodified,
    Eio,
    Ewseq,
    Eunk,
    Emissop,
    Edelim,
    Efork,
    Eintr,
    Eaddress,
    Esearch,
    Epattern,
    Enewline,
    Eblank,
    Enopattern,
    EnestXY,
    Enolbrace,
    Enoaddr,
    Eoverlap,
    Enosub,
    Elongrhs,
    Ebadrhs,
    Erange,
    Esequence,
    Eorder,
    Enoname,
    Eleftpar,
    Erightpar,
    Ebadclass,
    Ebadregexp,
    Eoverflow,
    Enocmd,
    Epipe,
    Enofile,
    Etoolong,
    Echanges,
    Eempty,
    Efsearch,
    Emanyfiles,
    Elongtag,
    Esubexp,
    Etmpovfl,
    Eappend,
    Ecantplumb,
    Ebufload,
}

const EMSG: &[&str] = &[
    "can't open",
    "can't create",
    "not in menu:",
    "changes to",
    "I/O error:",
    "can't write while changing:",
    "unknown command",
    "no operand for",
    "bad delimiter",
    "can't fork",
    "interrupt",
    "address",
    "search",
    "pattern",
    "newline expected",
    "blank expected",
    "pattern expected",
    "can't nest X or Y",
    "unmatched `}'",
    "command takes no address",
    "addresses overlap",
    "substitution",
    "& match too long",
    "bad \\ in rhs",
    "address range",
    "changes not in sequence",
    "addresses out of order",
    "no file name",
    "unmatched `('",
    "unmatched `)'",
    "malformed `[]'",
    "malformed regexp",
    "reg. exp. list overflow",
    "plan 9 command",
    "can't pipe",
    "no current file",
    "string too long",
    "changed files",
    "empty string",
    "file search",
    "non-unique match for \"\"",
    "tag match too long",
    "too many subexpressions",
    "temporary file too large",
    "file is append-only",
    "no destination for plumb message",
    "internal read error in buffer load",
];

#[derive(Copy, Clone, Debug, Eq, PartialEq)]
pub enum Warn {
    Wdupname,
    Wfile,
    Wdate,
    Wdupfile,
    Wnulls,
    Wpwd,
    Wnotnewline,
    Wbadstatus,
}

const WMSG: &[&str] = &[
    "duplicate file name",
    "no such file",
    "write might change good version of",
    "files might be aliased",
    "null characters elided",
    "can't run pwd",
    "last char not newline",
    "exit status",
];

pub fn emsg(e: Err) -> &'static str {
    EMSG[e as usize]
}

pub fn wmsg(w: Warn) -> &'static str {
    WMSG[w as usize]
}

/// A `hiccough`: the longjmp back to the main loop, with what it prints.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Hiccough(pub Option<String>);

pub type R<T> = Result<T, Hiccough>;

pub fn error(e: Err) -> Hiccough {
    Hiccough(Some(format!("?{}", emsg(e))))
}

pub fn error_s(e: Err, a: &str) -> Hiccough {
    Hiccough(Some(format!("?{} \"{}\"", emsg(e), a)))
}

pub fn error_r(e: Err, a: &str, why: &str) -> Hiccough {
    Hiccough(Some(format!("?{} \"{}\": {}", emsg(e), a, why)))
}

pub fn error_c(e: Err, c: u32) -> Hiccough {
    let ch = char::from_u32(c).unwrap_or('\u{FFFD}');
    Hiccough(Some(format!("?{} `{}'", emsg(e), ch)))
}

/// The text of an `io::Error`, as Plan 9's `%r` would give it.
pub fn errstr(e: &std::io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}
