//! `rules.c`: the plumbing rules file of plumb(6), its variables and
//! includes, the `rules` file's write-to-replace and its dump.
//!
//! The parser is the donor's line machine: a blank line, a comment or a
//! variable assignment ends a rule set; `include` pushes a file (from the
//! working directory, else `/sys/lib/plumb`); a line's argument is
//! quote- and `$`-expanded up to its first unquoted blank. Text written
//! to `rules` is parsed up to its last blank line, the rest kept for the
//! next write, and all of it at close. Its quirks are kept: a last line
//! with no newline is not read, and a parse error keeps what was written.

use crate::regexp::Reprog;
use r9_plumb::packattr;

/// `NDIR`: the plumber's file table, its three files and the ports.
pub const NDIR: usize = 50;
/// `NQID`: `.`, `rules` and `send` come before the ports.
pub const NQID: usize = 3;
const EBUF: usize = 4096;
const MAXINCLUDE: usize = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Obj {
    Arg,
    Attr,
    Data,
    Dst,
    Plumb,
    Src,
    Type,
    Wdir,
}

const OBJECTS: [(&str, Obj); 8] = [
    ("arg", Obj::Arg),
    ("attr", Obj::Attr),
    ("data", Obj::Data),
    ("dst", Obj::Dst),
    ("plumb", Obj::Plumb),
    ("src", Obj::Src),
    ("type", Obj::Type),
    ("wdir", Obj::Wdir),
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verb {
    Add,
    Client,
    Delete,
    Is,
    Isdir,
    Isfile,
    Matches,
    Set,
    Start,
    To,
}

const VERBS: [(&str, Verb); 10] = [
    ("add", Verb::Add),
    ("client", Verb::Client),
    ("delete", Verb::Delete),
    ("is", Verb::Is),
    ("isdir", Verb::Isdir),
    ("isfile", Verb::Isfile),
    ("matches", Verb::Matches),
    ("set", Verb::Set),
    ("start", Verb::Start),
    ("to", Verb::To),
];

const BADPORTS: [&[u8]; 3] = [b".", b"..", b"send"];

impl Obj {
    pub fn name(self) -> &'static str {
        OBJECTS.iter().find(|o| o.1 == self).map_or("", |o| o.0)
    }

    /// The donor's enum value, as its "unimplemented" messages print it.
    pub fn number(self) -> usize {
        OBJECTS.iter().position(|o| o.1 == self).unwrap_or(0)
    }
}

impl Verb {
    pub fn name(self) -> &'static str {
        VERBS.iter().find(|v| v.1 == self).map_or("", |v| v.0)
    }

    pub fn number(self) -> usize {
        VERBS.iter().position(|v| v.1 == self).unwrap_or(0)
    }
}

/// One line of a rule set.
#[derive(Clone, Debug)]
pub struct Rule {
    pub obj: Obj,
    pub verb: Verb,
    /// The argument as written.
    pub arg: Vec<u8>,
    /// The argument quote- and variable-expanded.
    pub qarg: Vec<u8>,
    pub regex: Option<Reprog>,
}

/// One rule set: its patterns, its actions and its port.
#[derive(Clone, Debug, Default)]
pub struct Ruleset {
    pub pat: Vec<Rule>,
    pub act: Vec<Rule>,
    pub port: Option<Vec<u8>>,
}

#[derive(Clone, Debug)]
struct Var {
    name: Vec<u8>,
    value: Vec<u8>,
    qvalue: Vec<u8>,
}

#[derive(Clone, Debug)]
struct Input {
    file: String,
    data: Vec<u8>,
    pos: usize,
    /// A string input's end; `None` for a file (read to its end) and for a
    /// partial write's input left pushed, as the donor leaves it.
    end: Option<usize>,
    string: bool,
    lineno: usize,
}

/// A parse error: the input stack (`file:line: ` for each, outermost
/// first) and the message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ParseError {
    pub stack: String,
    pub msg: String,
}

impl std::fmt::Display for ParseError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}{}", self.stack, self.msg)
    }
}

/// The rules, variables and ports of a plumber.
#[derive(Clone, Debug, Default)]
pub struct Rules {
    pub rules: Vec<Ruleset>,
    pub ports: Vec<Vec<u8>>,
    vars: Vec<Var>,
    input: Vec<Input>,
    /// `printerrors`: parse errors go to standard error (at startup).
    pub printerrors: bool,
    /// What a write to `rules` has not yet parsed.
    text: Option<Vec<u8>>,
    pub lasterror: Option<String>,
    /// Where a relative name is looked up: the process's working
    /// directory when `None` (always, but in tests).
    pub cwd: Option<std::path::PathBuf>,
}

type Parse<T> = Result<T, ParseError>;

fn isalpha(c: u8) -> bool {
    c.is_ascii_alphabetic()
}

fn isalnum(c: u8) -> bool {
    c.is_ascii_alphanumeric()
}

fn cstr(s: &[u8]) -> &[u8] {
    match s.iter().position(|&b| b == 0) {
        Some(n) => &s[..n],
        None => s,
    }
}

fn at(s: &[u8], i: usize) -> u8 {
    s.get(i).copied().unwrap_or(0)
}

/// libc's `cleanname`.
pub fn cleanname(name: &[u8]) -> Vec<u8> {
    let name = cstr(name);
    if name.is_empty() {
        return b".".to_vec();
    }
    let mut b = name.to_vec();
    b.extend_from_slice(&[0, 0, 0, 0]);
    let sep = |c: u8| c == b'/' || c == 0;
    let mut rooted = false;
    let mut d0 = 0;
    if b[0] == b'#' {
        if b[1] == 0 {
            return name.to_vec();
        }
        d0 += 1 + crate::regexp::chartorune(&b[1..]).1;
        while !sep(b[d0]) {
            d0 += crate::regexp::chartorune(&b[d0..]).1;
        }
        if b[d0] == 0 {
            return name.to_vec();
        }
        d0 += 1;
        rooted = true;
    } else if b[0] == b'/' {
        rooted = true;
        d0 += 1;
    }
    let mut s = d0;
    if rooted {
        while b[s] == b'/' {
            s += 1;
        }
    }
    let mut d = d0;
    while b[s] != 0 {
        b[d] = b[s];
        d += 1;
        if b[s] == b'/' {
            while b[s + 1] == b'/' {
                s += 1;
            }
        }
        s += 1;
    }
    b[d] = 0;
    d = d0;
    s = d0;
    while b[s] != 0 {
        if b[s] == b'.' && sep(b[s + 1]) {
            if b[s + 1] == 0 {
                break;
            }
            s += 2;
            continue;
        }
        if b[s] == b'.' && b[s + 1] == b'.' && sep(b[s + 2]) {
            if d == d0 {
                if rooted {
                    if b[s + 2] == 0 {
                        break;
                    }
                    s += 3;
                    continue;
                }
                d0 += 3;
            }
            if d > d0 {
                d -= 2;
                while d > d0 && b[d - 1] != b'/' {
                    d -= 1;
                }
                if b[s + 2] == 0 {
                    break;
                }
                s += 3;
                continue;
            }
        }
        while !sep(b[s]) {
            b[d] = b[s];
            d += 1;
            s += 1;
        }
        if b[s] == 0 {
            break;
        }
        b[d] = b[s];
        d += 1;
        s += 1;
    }
    b[d] = 0;
    if d > 1 && b[d - 1] == b'/' {
        d -= 1;
        b[d] = 0;
    }
    if b[0] == 0 {
        return b".".to_vec();
    }
    cstr(&b).to_vec()
}

/// libc's `tokenize` (rc quoting), at most `max` words.
fn tokenize(s: &[u8], max: usize) -> Vec<Vec<u8>> {
    let qsep = |c: u8| matches!(c, b' ' | b'\t' | b'\r' | b'\n');
    let s = cstr(s);
    let mut args = Vec::new();
    let mut t = 0;
    while args.len() < max {
        while t < s.len() && qsep(s[t]) {
            t += 1;
        }
        if t >= s.len() {
            break;
        }
        let mut word = Vec::new();
        let mut quoting = false;
        while t < s.len() && (quoting || !qsep(s[t])) {
            if s[t] != b'\'' {
                word.push(s[t]);
                t += 1;
            } else if !quoting {
                quoting = true;
                t += 1;
            } else if at(s, t + 1) != b'\'' {
                t += 1;
                quoting = false;
            } else {
                t += 1;
                word.push(s[t]);
                t += 1;
            }
        }
        if t < s.len() {
            t += 1;
        }
        args.push(word);
    }
    args
}

/// What `$` expands to in a match: the message and the match's values.
pub struct Scope<'a> {
    pub msg: &'a r9_plumb::Plumbmsg,
    pub exec: &'a crate::matching::Exec,
}

/// `filename`: `name` cleaned, else the data, rooted in `wdir` unless it
/// is rooted itself.
pub fn filename(m: &r9_plumb::Plumbmsg, name: Option<&[u8]>) -> Vec<u8> {
    if let Some(name) = name.filter(|n| !n.is_empty()) {
        return cleanname(name);
    }
    let data = cstr(&m.data);
    let wdir = cstr(&m.wdir);
    if data.first() == Some(&b'/') || wdir.is_empty() {
        return cleanname(data);
    }
    let mut buf = wdir.to_vec();
    buf.push(b'/');
    buf.extend_from_slice(data);
    cleanname(&buf)
}

impl Rules {
    pub fn new() -> Rules {
        Rules::default()
    }

    /// The file `name` names, relative to [`Rules::cwd`] when set.
    pub fn fs_path(&self, name: &[u8]) -> std::path::PathBuf {
        let name = std::path::PathBuf::from(String::from_utf8_lossy(name).into_owned());
        match &self.cwd {
            Some(cwd) if name.is_relative() => cwd.join(name),
            _ => name,
        }
    }

    fn variable(&self, name: &[u8]) -> Option<Vec<u8>> {
        self.vars.iter().find(|v| v.name == name).map(|v| v.qvalue.clone())
    }

    fn setvariable(&mut self, name: &[u8], value: &[u8], qvalue: &[u8]) {
        match self.vars.iter_mut().find(|v| v.name == name) {
            Some(var) => {
                var.value = value.to_vec();
                var.qvalue = qvalue.to_vec();
            }
            None => self.vars.push(Var {
                name: name.to_vec(),
                value: value.to_vec(),
                qvalue: qvalue.to_vec(),
            }),
        }
    }

    /// `dollar`: the value of the `$` name at the front of `s`, and how
    /// long the name is.
    fn dollar(&self, e: Option<&Scope<'_>>, s: &[u8]) -> (Option<Vec<u8>>, usize) {
        if let Some(e) = e
            && at(s, 0).is_ascii_digit()
        {
            let i = usize::from(at(s, 0) - b'0');
            return (Some(e.exec.matched[i].clone().unwrap_or_default()), 1);
        }
        let n = s.iter().take_while(|&&c| isalnum(c)).count();
        let name = &s[..n];
        if let Some(e) = e {
            let m = e.msg;
            let value = match name {
                b"src" => Some(cstr(&m.src).to_vec()),
                b"dst" => Some(cstr(&m.dst).to_vec()),
                b"dir" => Some(filename(m, e.exec.dir.as_deref())),
                b"attr" => Some(packattr(&m.attr)),
                b"data" => Some(cstr(&m.data).to_vec()),
                b"file" => Some(filename(m, e.exec.file.as_deref())),
                b"type" => Some(cstr(&m.r#type).to_vec()),
                [b'w', b'd', b'i', _] => Some(cstr(&m.wdir).to_vec()),
                _ => None,
            };
            if value.is_some() {
                return (value, n);
            }
        }
        (if n == 0 { None } else { self.variable(name) }, n)
    }

    /// `expand`: one blank-ended word of `s` with its quotes processed
    /// and its `$` names replaced, and where the word ended. The donor's
    /// buffer is 4096 bytes; a value that would overflow it makes the
    /// word `string-too-long` (and, where the donor leaves the end
    /// unmoved and its caller loops, the end is the end of `s`).
    pub fn expand(&self, e: Option<&Scope<'_>>, s: &[u8]) -> (Vec<u8>, usize) {
        let mut p = Vec::new();
        let mut i = 0;
        let mut quoting = false;
        while p.len() < EBUF - 1
            && at(s, i) != 0
            && (quoting || (at(s, i) != b' ' && at(s, i) != b'\t'))
        {
            if at(s, i) == b'\'' {
                i += 1;
                if !quoting {
                    quoting = true;
                } else if at(s, i) == b'\'' {
                    p.push(b'\'');
                    i += 1;
                } else {
                    quoting = false;
                }
                continue;
            }
            if quoting || at(s, i) != b'$' {
                p.push(at(s, i));
                i += 1;
                continue;
            }
            i += 1;
            let (val, namelen) = self.dollar(e, &s[i.min(s.len())..]);
            let Some(val) = val else {
                p.push(b'$');
                continue;
            };
            if EBUF - 1 - p.len() < val.len() {
                return (b"string-too-long".to_vec(), s.len());
            }
            p.extend_from_slice(&val);
            i += namelen;
        }
        (p, i)
    }

    fn pushinput(&mut self, name: &str, data: Vec<u8>, string: bool) -> Parse<()> {
        if self.input.len() > MAXINCLUDE {
            return Err(self.parseerror("include stack too deep; max 10".into()));
        }
        self.input.push(Input { file: name.into(), data, pos: 0, end: None, string, lineno: 0 });
        Ok(())
    }

    fn popinput(&mut self) -> bool {
        self.input.pop().is_some()
    }

    /// `printinputstack`.
    pub fn inputstack(&self) -> String {
        self.input.iter().map(|i| format!("{}:{}: ", i.file, i.lineno)).collect()
    }

    /// `parseerror`: the error, printed at startup; every input popped.
    fn parseerror(&mut self, msg: String) -> ParseError {
        let stack = self.inputstack();
        if self.printerrors {
            eprint!("{stack}");
            eprintln!("{msg}");
        }
        while self.popinput() {}
        self.lasterror = Some(msg.clone());
        ParseError { stack, msg }
    }

    fn getc(&mut self) -> i32 {
        let Some(input) = self.input.last_mut() else { return -1 };
        let limit = if input.string { input.end.unwrap_or(0) } else { input.data.len() };
        if input.pos < limit && input.pos < input.data.len() {
            input.pos += 1;
            i32::from(input.data[input.pos - 1])
        } else {
            -1
        }
    }

    fn getline(&mut self) -> Option<Vec<u8>> {
        let mut s = Vec::new();
        loop {
            let c = self.getc();
            if c < 0 {
                return None;
            }
            if c == 0 || c == i32::from(b'\n') {
                return Some(s);
            }
            s.push(c as u8);
        }
    }

    fn include(&mut self, s: &[u8]) -> Parse<bool> {
        if !s.starts_with(b"include") {
            return Ok(false);
        }
        let args = tokenize(s, 3);
        let malformed = args.len() < 2
            || args[0] != b"include"
            || args[1].first() == Some(&b'#')
            || (args.len() > 2 && args[2].first() != Some(&b'#'));
        if malformed {
            return Err(self.parseerror("malformed include statement".into()));
        }
        let mut t = String::from_utf8_lossy(&args[1]).into_owned();
        let mut data = std::fs::read(self.fs_path(t.as_bytes()));
        if data.is_err() && !t.starts_with('/') && !t.starts_with("./") && !t.starts_with("../") {
            t = format!("/sys/lib/plumb/{t}");
            data = std::fs::read(&t);
        }
        let Ok(data) = data else {
            return Err(self.parseerror(format!("can't open {t} for inclusion")));
        };
        self.pushinput(&t, data, false)?;
        Ok(true)
    }

    fn assignment(&mut self, p: &[u8]) -> bool {
        if !isalpha(at(p, 0)) {
            return false;
        }
        let n = p.iter().take_while(|&&c| isalnum(c)).count();
        let mut i = n;
        while at(p, i) == b' ' || at(p, i) == b'\t' {
            i += 1;
        }
        if at(p, i) != b'=' {
            return false;
        }
        i += 1;
        while at(p, i) == b' ' || at(p, i) == b'\t' {
            i += 1;
        }
        let value = &p[i.min(p.len())..];
        let qval = self.expand(None, value).0;
        let name = p[..n].to_vec();
        self.setvariable(&name, value, &qval);
        true
    }

    fn parserule(&mut self, r: &mut Rule) -> Parse<()> {
        r.qarg = self.expand(None, &r.arg).0;
        let invalid =
            |r: &Rule| format!("{} not valid verb for object {}", r.verb.name(), r.obj.name());
        match r.obj {
            Obj::Plumb => {
                if !matches!(r.verb, Verb::Client | Verb::Start | Verb::To) {
                    return Err(self.parseerror(invalid(r)));
                }
            }
            _ => {
                if matches!(r.verb, Verb::Client | Verb::Start | Verb::To) {
                    return Err(self.parseerror(invalid(r)));
                }
                if r.obj != Obj::Attr && matches!(r.verb, Verb::Add | Verb::Delete) {
                    return Err(self.parseerror(invalid(r)));
                }
                if r.verb == Verb::Matches {
                    match Reprog::compile_bytes(&r.qarg) {
                        Ok(prog) => r.regex = Some(prog),
                        Err(msg) => return Err(self.parseerror(msg)),
                    }
                }
            }
        }
        Ok(())
    }

    /// `readrule`: the next rule line, `None` at a line that ends a rule
    /// set, and whether the input is done.
    fn readrule(&mut self) -> Parse<(Option<Rule>, bool)> {
        loop {
            let Some(line) = self.getline() else {
                if self.input.last().is_some_and(|i| i.end.is_none()) && self.popinput() {
                    continue;
                }
                return Ok((None, true));
            };
            if let Some(input) = self.input.last_mut() {
                input.lineno += 1;
            }
            let mut p = 0;
            while at(&line, p) == b' ' || at(&line, p) == b'\t' {
                p += 1;
            }
            if at(&line, p) == 0 || at(&line, p) == b'#' {
                return Ok((None, false));
            }
            if self.include(&line[p..])? {
                continue;
            }
            if self.assignment(&line[p..]) {
                return Ok((None, false));
            }
            let word = |p: &mut usize, me: &mut Rules| -> Parse<Vec<u8>> {
                let start = *p;
                while at(&line, *p) != b' ' && at(&line, *p) != b'\t' {
                    if at(&line, *p) == 0 {
                        return Err(me.parseerror("malformed rule".into()));
                    }
                    *p += 1;
                }
                let w = line[start..*p].to_vec();
                *p += 1;
                Ok(w)
            };
            let objword = word(&mut p, self)?;
            let obj = match OBJECTS.iter().find(|o| o.0.as_bytes() == objword) {
                Some(o) => o.1,
                None if objword == b"kind" => Obj::Type,
                None => {
                    let msg = format!("unknown object {}", String::from_utf8_lossy(&objword));
                    return Err(self.parseerror(msg));
                }
            };
            while at(&line, p) == b' ' || at(&line, p) == b'\t' {
                p += 1;
            }
            let verbword = word(&mut p, self)?;
            let Some(verb) = VERBS.iter().find(|v| v.0.as_bytes() == verbword).map(|v| v.1) else {
                let msg = format!("unknown verb {}", String::from_utf8_lossy(&verbword));
                return Err(self.parseerror(msg));
            };
            while at(&line, p) == b' ' || at(&line, p) == b'\t' {
                p += 1;
            }
            if at(&line, p) == 0 {
                return Err(self.parseerror("malformed rule".into()));
            }
            let mut rule =
                Rule { obj, verb, arg: line[p..].to_vec(), qarg: Vec::new(), regex: None };
            self.parserule(&mut rule)?;
            return Ok((Some(rule), false));
        }
    }

    /// `addport`: a new port, unless it is there; at most `NDIR - NQID`.
    pub fn addport(&mut self, port: &[u8]) {
        if self.ports.iter().any(|p| p == port) {
            return;
        }
        if self.ports.len() + NQID >= NDIR {
            eprintln!("plumb: too many ports; max {NDIR}");
            return;
        }
        self.ports.push(port.to_vec());
    }

    /// `makeports`: every rule set's port.
    pub fn makeports(&mut self) {
        let ports: Vec<Vec<u8>> = self.rules.iter().filter_map(|rs| rs.port.clone()).collect();
        for port in ports {
            self.addport(&port);
        }
    }

    /// `readruleset`: the next rule set, `None` at the end. Rule sets of
    /// `plumb to` lines alone declare their ports and are not kept.
    fn readruleset(&mut self) -> Parse<Option<Ruleset>> {
        loop {
            let mut rs = Ruleset::default();
            let mut inrule = false;
            let mut ncmd = 0;
            loop {
                let (r, eof) = self.readrule()?;
                if eof {
                    break;
                }
                let Some(r) = r else {
                    if inrule {
                        break;
                    }
                    continue;
                };
                inrule = true;
                if r.obj == Obj::Plumb {
                    if r.verb == Verb::To {
                        if !rs.pat.is_empty() && rs.port.is_some() {
                            return Err(self.parseerror("too many ports".into()));
                        }
                        if BADPORTS.contains(&cstr(&r.qarg)) {
                            let msg =
                                format!("illegal port name {}", String::from_utf8_lossy(&r.qarg));
                            return Err(self.parseerror(msg));
                        }
                        rs.port = Some(r.qarg.clone());
                    } else {
                        ncmd += 1;
                    }
                    rs.act.push(r);
                } else {
                    rs.pat.push(r);
                }
            }
            if ncmd > 1 {
                return Err(
                    self.parseerror("ruleset has more than one client or start action".into())
                );
            }
            if !rs.pat.is_empty() && !rs.act.is_empty() {
                return Ok(Some(rs));
            }
            if rs.pat.is_empty() && rs.act.is_empty() {
                return Ok(None);
            }
            if rs.act.is_empty() || rs.port.is_none() {
                return Err(self.parseerror("ruleset must have patterns and actions".into()));
            }
            if rs.act.iter().any(|a| a.verb != Verb::To) {
                return Err(self.parseerror("ruleset must have actions".into()));
            }
            for a in &rs.act {
                self.addport(&a.qarg);
            }
        }
    }

    /// `readrules`: the rules file `name`, whose bytes are `data`.
    pub fn readrules(&mut self, name: &str, data: Vec<u8>) -> Parse<()> {
        self.pushinput(name, data, false)?;
        let mut rules = Vec::new();
        while let Some(rs) = self.readruleset()? {
            rules.push(rs);
        }
        self.popinput();
        self.rules = rules;
        Ok(())
    }

    fn morerules(&mut self, text: Vec<u8>, done: bool) -> Parse<Vec<u8>> {
        let len = cstr(&text).len();
        self.pushinput("<rules input>", text.clone(), true)?;
        let end = if done {
            len
        } else {
            let t = &text[..len];
            let mut endofrule = None;
            let mut s = 0;
            while s < t.len() {
                if t[s] == b'\n' {
                    s += 1;
                    if s < t.len() && t[s] == b'\n' {
                        endofrule = Some(s + 1);
                    }
                }
                s += 1;
            }
            let Some(end) = endofrule else {
                // The donor returns with this input still pushed.
                if let Some(input) = self.input.last_mut() {
                    input.string = false;
                    input.data.clear();
                }
                return Ok(text);
            };
            end
        };
        if let Some(input) = self.input.last_mut() {
            input.end = Some(end);
        }
        while let Some(rs) = self.readruleset()? {
            self.rules.push(rs);
        }
        let rest = match self.input.last() {
            None => Vec::new(),
            Some(input) => {
                let from = input.end.unwrap_or(0).min(input.data.len());
                cstr(&input.data[from..]).to_vec()
            }
        };
        self.popinput();
        Ok(rest)
    }

    /// `writerules`: `s` written to `rules` (`None` at close or
    /// truncation, to parse what is left); the last error, if any.
    pub fn writerules(&mut self, s: Option<&[u8]>) -> Option<String> {
        self.lasterror = None;
        let mut text = self.text.take().unwrap_or_default();
        text.truncate(cstr(&text).len());
        text.extend_from_slice(cstr(s.unwrap_or_default()));
        match self.morerules(text.clone(), s.is_none()) {
            Ok(rest) => self.text = Some(rest),
            Err(_) => self.text = Some(text),
        }
        if s.is_none() {
            self.text = None;
        }
        self.makeports();
        self.lasterror.clone()
    }

    /// `printrules`: variables, ports, then each rule set.
    pub fn printrules(&self) -> Vec<u8> {
        let mut s = Vec::new();
        for v in &self.vars {
            s.extend_from_slice(&v.name);
            s.push(b'=');
            s.extend_from_slice(&v.value);
            s.extend_from_slice(b"\n\n");
        }
        for port in &self.ports {
            s.extend_from_slice(b"plumb to ");
            s.extend_from_slice(port);
            s.push(b'\n');
        }
        s.push(b'\n');
        for rs in &self.rules {
            for r in rs.pat.iter().chain(&rs.act) {
                s.extend_from_slice(format!("{}\t{}\t", r.obj.name(), r.verb.name()).as_bytes());
                s.extend_from_slice(&r.arg);
                s.push(b'\n');
            }
            s.push(b'\n');
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Rules, ParseError> {
        let mut r = Rules::new();
        r.readrules("test", text.as_bytes().to_vec())?;
        r.makeports();
        Ok(r)
    }

    #[test]
    fn cleanname_is_libcs() {
        for (a, b) in [
            ("", "."),
            ("/", "/"),
            ("a//b/", "a/b"),
            ("/a/./b/../c", "/a/c"),
            ("../x", "../x"),
            ("/../x", "/x"),
            ("a/..", "."),
            ("#s/x/../y", "#s/y"),
        ] {
            assert_eq!(String::from_utf8(cleanname(a.as_bytes())).unwrap(), b, "{a}");
        }
    }

    #[test]
    fn variables_expand_in_patterns_and_print_raw() {
        let r = parse("addr=:([0-9]+)\n\ntype is text\ndata matches 'x'$addr\nplumb to edit\n")
            .unwrap();
        assert_eq!(r.rules.len(), 1);
        assert_eq!(r.rules[0].pat[1].qarg, b"x:([0-9]+)");
        assert_eq!(
            String::from_utf8(r.printrules()).unwrap(),
            "addr=:([0-9]+)\n\nplumb to edit\n\ntype\tis\ttext\ndata\tmatches\t'x'$addr\nplumb\tto\tedit\n\n"
        );
    }

    #[test]
    fn port_declarations_are_not_rule_sets() {
        let r =
            parse("plumb to seemail\nplumb to showmail\n\ntype is text\nplumb to edit\n").unwrap();
        assert_eq!(r.rules.len(), 1);
        assert_eq!(r.ports, [b"seemail".to_vec(), b"showmail".to_vec(), b"edit".to_vec()]);
    }

    #[test]
    fn errors_are_the_donors_words() {
        let cases = [
            ("type frob text\nplumb to x\n", "unknown verb frob"),
            ("color is red\nplumb to x\n", "unknown object color"),
            ("type is text\nplumb to send\n", "illegal port name send"),
            (
                "type is text\nplumb start a\nplumb client b\n",
                "ruleset has more than one client or start action",
            ),
            ("type to x\nplumb to y\n", "to not valid verb for object type"),
            ("data add x\nplumb to y\n", "add not valid verb for object data"),
            ("type is text\nplumb is x\n", "is not valid verb for object plumb"),
            ("type is\n", "malformed rule"),
            ("data matches '(x'\nplumb to y\n", "unmatched left paren"),
            ("plumb start x\n", "ruleset must have patterns and actions"),
            ("include\n", "malformed include statement"),
            ("type is text\nplumb to a\ndata is x\nplumb to b\n", "too many ports"),
        ];
        for (text, want) in cases {
            let err = parse(text).unwrap_err();
            assert_eq!(err.msg, want, "{text:?}");
        }
        let err = parse("\n\ntype frob x\n").unwrap_err();
        assert_eq!(err.stack, "test:3: ");
    }

    #[test]
    fn a_rules_write_parses_to_its_last_blank_line_and_the_rest_at_close() {
        let mut r = Rules::new();
        assert_eq!(r.writerules(Some(b"type is text\nplumb to a\n\ntype is")), None);
        assert_eq!(r.rules.len(), 1);
        assert_eq!(r.writerules(Some(b" text\nplumb to b\n")), None);
        assert_eq!(r.rules.len(), 1);
        assert_eq!(r.writerules(None), None);
        assert_eq!(r.rules.len(), 2);
        assert_eq!(r.ports, [b"a".to_vec(), b"b".to_vec()]);
        assert_eq!(r.writerules(Some(b"type frob x\n\n")).as_deref(), Some("unknown verb frob"));
    }

    #[test]
    fn a_last_line_without_a_newline_is_not_read() {
        let err = parse("type is text\nplumb to edit").unwrap_err();
        assert_eq!(err.msg, "ruleset must have patterns and actions");
    }

    #[test]
    fn tokenize_unquotes() {
        assert_eq!(
            tokenize(b"include 'a b' # c", 3),
            [b"include".to_vec(), b"a b".to_vec(), b"#".to_vec()]
        );
    }
}
