//! `cpp` — Plan 9's C preprocessor: `-D`/`-U`/`-I`/`-N`/`-P`, object- and
//! function-like macros with `#` and `##`, the `#if` family over a constant
//! expression evaluator, `#include` through `-I`, `$objtype/include` and
//! `/sys/include`, and `#pragma` passed through unchanged.
//!
//! The donor's shape is kept: `cpp [ option ... ] [ file [ output ] ]`,
//! text in and text out, comments replaced by a space, and each source
//! line's own spacing preserved where no macro was expanded — so a
//! `-DVALUE=41` over `int x = VALUE;` is `int x = 41;` and nothing else.

use std::collections::BTreeMap;
use std::io::Write;

/// One macro: an object-like body, or a function-like one and its
/// parameters in the order they were declared.
#[derive(Clone, Debug)]
struct Macro {
    params: Option<Vec<String>>,
    body: String,
}

/// A `#if` nesting level: whether this branch emits, whether any branch
/// of the level has been taken, and whether the enclosing level emits.
#[derive(Clone, Copy, Debug)]
struct Cond {
    active: bool,
    taken: bool,
    parent: bool,
}

/// The preprocessor's state: the macro table, the include search, and the
/// buffer the output is built in.
#[derive(Debug, Default)]
pub struct Cpp {
    macros: BTreeMap<String, Macro>,
    include_dirs: Vec<String>,
    default_dirs: bool,
    no_line_info: bool,
    file: String,
    line: usize,
    depth: usize,
    errors: u32,
    messages: Vec<String>,
}

impl Cpp {
    pub fn new() -> Self {
        Self { default_dirs: true, ..Self::default() }
    }

    /// `-Dname`, `-Dname=value`.
    pub fn define_arg(&mut self, spec: &str) {
        let (name, value) = match spec.split_once('=') {
            Some((name, value)) => (name, value),
            None => (spec, "1"),
        };
        let name = name.trim();
        if name.is_empty() {
            return;
        }
        self.macros.insert(name.to_string(), Macro { params: None, body: value.to_string() });
    }

    /// `-Uname`.
    pub fn undef_arg(&mut self, name: &str) {
        self.macros.remove(name.trim());
    }

    /// `-I dir`.
    pub fn include_dir(&mut self, dir: &str) {
        self.include_dirs.push(dir.to_string());
    }

    /// `-N`: do not search the standard include directories.
    pub fn no_default_includes(&mut self) {
        self.default_dirs = false;
    }

    /// `-P`: emit no `#line` directives.
    pub fn no_line_info(&mut self) {
        self.no_line_info = true;
    }

    pub fn errors(&self) -> u32 {
        self.errors
    }

    pub fn messages(&self) -> &[String] {
        &self.messages
    }

    /// Preprocess `text` as `file`, returning the output text.
    pub fn preprocess(&mut self, file: &str, text: &str) -> String {
        let dir = parent_dir(file);
        self.depth = 0;
        self.source(file, &dir, text)
    }

    fn error(&mut self, message: impl Into<String>) {
        self.errors += 1;
        let at = if self.file.is_empty() {
            String::new()
        } else {
            format!("{}:{}: ", self.file, self.line)
        };
        self.messages.push(format!("cpp: {at}{}", message.into()));
    }

    /// One source text: splice continuations, drop comments, then walk the
    /// lines with the conditional stack.
    fn source(&mut self, file: &str, dir: &str, text: &str) -> String {
        let text = strip_comments(&splice(text));
        let saved_file = std::mem::replace(&mut self.file, file.to_string());
        let saved_line = self.line;
        let mut out = String::new();
        let mut conds: Vec<Cond> = Vec::new();
        for (index, raw) in text.lines().enumerate() {
            self.line = index + 1;
            let emitting = conds.iter().all(|cond| cond.active);
            let Some((word, rest)) = directive(raw) else {
                if emitting {
                    let expanded = self.expand(raw);
                    out.push_str(expanded.trim_end());
                    out.push('\n');
                }
                continue;
            };
            match word {
                "" => {}
                "if" | "ifdef" | "ifndef" => {
                    let parent = emitting;
                    let value = match word {
                        "ifdef" => self.is_defined(first_word(rest)),
                        "ifndef" => !self.is_defined(first_word(rest)),
                        _ => self.condition(rest),
                    };
                    conds.push(Cond { active: parent && value, taken: value, parent });
                }
                "elif" => {
                    let Some(top) = conds.last().copied() else {
                        self.error("#elif without #if");
                        continue;
                    };
                    let value = if top.taken { false } else { self.condition(rest) };
                    if let Some(top) = conds.last_mut() {
                        top.active = top.parent && value;
                        top.taken = top.taken || value;
                    }
                }
                "else" => match conds.last_mut() {
                    Some(top) => {
                        top.active = top.parent && !top.taken;
                        top.taken = true;
                    }
                    None => self.error("#else without #if"),
                },
                "endif" => {
                    if conds.pop().is_none() {
                        self.error("#endif without #if");
                    }
                }
                "define" if emitting => self.define(rest),
                "undef" if emitting => {
                    let name = first_word(rest);
                    self.macros.remove(name);
                }
                "include" if emitting => {
                    let before = self.line;
                    match self.include(rest, dir) {
                        Some((path, body)) => {
                            let dir = parent_dir(&path);
                            let text = self.source(&path, &dir, &body);
                            out.push_str(&text);
                            if !self.no_line_info {
                                out.push_str(&format!(
                                    "#line {} \"{}\"\n",
                                    before + 1,
                                    file
                                ));
                            }
                        }
                        None => self.error(format!("can't open include {}", rest.trim())),
                    }
                }
                "line" => {}
                "pragma" if emitting => {
                    out.push_str(raw.trim_end());
                    out.push('\n');
                }
                "error" if emitting => self.error(rest.trim().to_string()),
                _ if emitting => {
                    out.push_str(raw.trim_end());
                    out.push('\n');
                }
                _ => {}
            }
        }
        if !conds.is_empty() {
            self.error("unterminated conditional");
        }
        self.file = saved_file;
        self.line = saved_line;
        out
    }

    fn is_defined(&self, name: &str) -> bool {
        matches!(name, "__FILE__" | "__LINE__" | "__DATE__" | "__TIME__")
            || self.macros.contains_key(name)
    }

    /// `#define` body: `NAME body` or `NAME(params) body`.
    fn define(&mut self, rest: &str) {
        let rest = rest.trim_start();
        let (name, after) = split_ident(rest);
        if name.is_empty() {
            self.error("#define without a name");
            return;
        }
        let (params, body) = if let Some(inner) = after.strip_prefix('(') {
            let Some(at) = inner.find(')') else {
                self.error("#define with an unterminated parameter list");
                return;
            };
            let mut params = Vec::new();
            for param in inner[..at].split(',') {
                let param = param.trim();
                if param.is_empty() {
                    continue;
                }
                // `...` is the variadic tail; the body names it
                // `__VA_ARGS__`, as GNU's spelling does.
                if param == "..." {
                    params.push("__VA_ARGS__".to_string());
                } else {
                    params.push(param.trim_end_matches("...").trim().to_string());
                }
            }
            (Some(params), inner[at + 1..].trim_start().to_string())
        } else {
            (None, after.trim_start().to_string())
        };
        self.macros.insert(name.to_string(), Macro { params, body });
    }

    /// Resolve `#include`: the including file's directory for a quoted
    /// name, then the `-I` directories, then the standard ones.
    fn include(&mut self, rest: &str, dir: &str) -> Option<(String, String)> {
        let rest = rest.trim_start();
        let (name, quoted) = if let Some(rest) = rest.strip_prefix('"') {
            (rest.split('"').next()?, true)
        } else if let Some(rest) = rest.strip_prefix('<') {
            (rest.split('>').next()?, false)
        } else {
            // A computed name is outside this tool's scope; leave it to a
            // later line rather than guessing.
            return None;
        };
        let mut dirs: Vec<String> = Vec::new();
        if quoted && !dir.is_empty() {
            dirs.push(dir.to_string());
        }
        dirs.extend(self.include_dirs.iter().rev().cloned());
        if self.default_dirs {
            if let Ok(objtype) = std::env::var("objtype")
                && !objtype.is_empty()
            {
                dirs.push(format!("/{objtype}/include"));
            }
            dirs.push("/sys/include".to_string());
        }
        for dir in dirs {
            let path = joined(&format!("{dir}/{name}"));
            if let Ok(body) = std::fs::read_to_string(&path) {
                return Some((path, body));
            }
        }
        None
    }

    /// `#if`: `defined` answered first, then macros expanded, then the
    /// constant expression evaluated (an unknown name is zero).
    fn condition(&mut self, expr: &str) -> bool {
        let defined = self.replace_defined(expr);
        let expanded = self.expand(&defined);
        let mut parser = Parser::new(&expanded);
        let value = parser.ternary();
        parser.finish();
        if parser.failed {
            self.error(format!("bad #if expression: {}", expr.trim()));
            return false;
        }
        value != 0
    }

    /// Rewrite `defined NAME` and `defined(NAME)` to `1`/`0`, before any
    /// macro named there could be expanded.
    fn replace_defined(&self, expr: &str) -> String {
        let chars: Vec<char> = expr.chars().collect();
        let mut out = String::with_capacity(expr.len());
        let mut i = 0;
        while i < chars.len() {
            if !is_ident_start(chars[i]) {
                out.push(chars[i]);
                i += 1;
                continue;
            }
            let start = i;
            while i < chars.len() && is_ident_char(chars[i]) {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();
            if word != "defined" {
                out.push_str(&word);
                continue;
            }
            let mut j = i;
            while j < chars.len() && chars[j].is_whitespace() {
                j += 1;
            }
            let paren = chars.get(j) == Some(&'(');
            if paren {
                j += 1;
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
            }
            let name_start = j;
            while j < chars.len() && is_ident_char(chars[j]) {
                j += 1;
            }
            let name: String = chars[name_start..j].iter().collect();
            if paren {
                while j < chars.len() && chars[j].is_whitespace() {
                    j += 1;
                }
                if chars.get(j) == Some(&')') {
                    j += 1;
                }
            }
            out.push(if self.is_defined(&name) { '1' } else { '0' });
            i = j;
        }
        out
    }

    fn expand(&mut self, text: &str) -> String {
        let mut hide: Vec<String> = Vec::new();
        let mut out = String::new();
        self.expand_into(text, &mut hide, &mut out, 0);
        out
    }

    /// Substitute macros in `text`, leaving every other character as it
    /// was found.
    fn expand_into(&mut self, text: &str, hide: &mut Vec<String>, out: &mut String, depth: usize) {
        if depth > 200 {
            self.error("macro expansion too deep");
            out.push_str(text);
            return;
        }
        let chars: Vec<char> = text.chars().collect();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '"' || c == '\'' {
                out.push(c);
                i += 1;
                while i < chars.len() {
                    let d = chars[i];
                    out.push(d);
                    i += 1;
                    if d == '\\' && i < chars.len() {
                        out.push(chars[i]);
                        i += 1;
                    } else if d == c {
                        break;
                    }
                }
                continue;
            }
            if !is_ident_start(c) {
                out.push(c);
                i += 1;
                continue;
            }
            let start = i;
            while i < chars.len() && is_ident_char(chars[i]) {
                i += 1;
            }
            let name: String = chars[start..i].iter().collect();
            match name.as_str() {
                "__LINE__" => {
                    out.push_str(&self.line.to_string());
                    continue;
                }
                "__FILE__" => {
                    out.push('"');
                    out.push_str(&self.file);
                    out.push('"');
                    continue;
                }
                "__DATE__" => {
                    out.push_str("\"Jan  1 1970\"");
                    continue;
                }
                "__TIME__" => {
                    out.push_str("\"00:00:00\"");
                    continue;
                }
                _ => {}
            }
            let Some(mac) = self.macros.get(&name).cloned() else {
                out.push_str(&name);
                continue;
            };
            if hide.contains(&name) {
                out.push_str(&name);
                continue;
            }
            match &mac.params {
                None => {
                    hide.push(name.clone());
                    self.expand_into(&mac.body, hide, out, depth + 1);
                    hide.pop();
                }
                Some(params) => {
                    let mut j = i;
                    while j < chars.len() && chars[j].is_whitespace() {
                        j += 1;
                    }
                    if chars.get(j) != Some(&'(') {
                        out.push_str(&name);
                        continue;
                    }
                    let Some((args, next)) = split_args(&chars, j) else {
                        self.error(format!("unterminated arguments to {name}"));
                        out.push_str(&name);
                        continue;
                    };
                    i = next;
                    let body = self.substitute(&mac, params, &args, hide, depth);
                    hide.push(name.clone());
                    self.expand_into(&body, hide, out, depth + 1);
                    hide.pop();
                }
            }
        }
    }

    /// A call's body with its parameters replaced; `#param` is stringified
    /// and `a##b` pasted.
    fn substitute(
        &mut self,
        mac: &Macro,
        params: &[String],
        args: &[String],
        hide: &mut Vec<String>,
        depth: usize,
    ) -> String {
        let arg = |name: &str| -> Option<String> {
            params.iter().position(|param| param == name).map(|at| {
                args.get(at).map(|text| text.trim().to_string()).unwrap_or_default()
            })
        };
        let chars: Vec<char> = mac.body.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '"' || c == '\'' {
                out.push(c);
                i += 1;
                while i < chars.len() {
                    let d = chars[i];
                    out.push(d);
                    i += 1;
                    if d == '\\' && i < chars.len() {
                        out.push(chars[i]);
                        i += 1;
                    } else if d == c {
                        break;
                    }
                }
                continue;
            }
            if c == '#' && chars.get(i + 1) == Some(&'#') {
                i += 2;
                while i < chars.len() && chars[i].is_whitespace() {
                    i += 1;
                }
                let start = i;
                while i < chars.len() && is_ident_char(chars[i]) {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                let piece = arg(&word).unwrap_or(word);
                while out.ends_with([' ', '\t']) {
                    out.pop();
                }
                out.push_str(piece.trim_start());
                continue;
            }
            if c == '#' {
                let mut j = i + 1;
                while j < chars.len() && (chars[j] == ' ' || chars[j] == '\t') {
                    j += 1;
                }
                let start = j;
                while j < chars.len() && is_ident_char(chars[j]) {
                    j += 1;
                }
                let word: String = chars[start..j].iter().collect();
                if let Some(raw) = arg(&word) {
                    out.push_str(&quote(&raw));
                    i = j;
                    continue;
                }
                out.push('#');
                i += 1;
                continue;
            }
            if is_ident_start(c) {
                let start = i;
                while i < chars.len() && is_ident_char(chars[i]) {
                    i += 1;
                }
                let word: String = chars[start..i].iter().collect();
                match arg(&word) {
                    Some(raw) => self.expand_into(&raw, hide, &mut out, depth + 1),
                    None => out.push_str(&word),
                }
                continue;
            }
            out.push(c);
            i += 1;
        }
        out
    }
}

/// `cpp [ option ... ] [ file [ output ] ]`.
pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut cpp = Cpp::new();
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].clone();
        match arg.as_str() {
            "-N" => cpp.no_default_includes(),
            "-P" => cpp.no_line_info(),
            "-V" | "-i" | "-M" | "+" => {}
            "-I" | "-D" | "-U" => {
                let Some(value) = args.get(i + 1).cloned() else {
                    let _ = writeln!(err, "cpp: {arg} needs an argument");
                    return 2;
                };
                i += 1;
                match arg.as_str() {
                    "-I" => cpp.include_dir(&value),
                    "-D" => cpp.define_arg(&value),
                    _ => cpp.undef_arg(&value),
                }
            }
            other if other.starts_with("-I") && other.len() > 2 => cpp.include_dir(&other[2..]),
            other if other.starts_with("-D") && other.len() > 2 => cpp.define_arg(&other[2..]),
            other if other.starts_with("-U") && other.len() > 2 => cpp.undef_arg(&other[2..]),
            other if other.starts_with('-') && other.len() > 1 && other != "-" => {
                let _ = writeln!(err, "cpp: unknown option {other}");
                return 2;
            }
            other => positional.push(other.to_string()),
        }
        i += 1;
    }
    if positional.len() > 2 {
        let _ = writeln!(
            err,
            "cpp: too many file arguments; usage: cpp [ -options ] [ file [ output ] ]"
        );
        return 2;
    }
    let (file, text) = match positional.first() {
        Some(path) if path != "-" => match std::fs::read_to_string(path) {
            Ok(text) => (path.clone(), text),
            Err(e) => {
                let _ = writeln!(err, "cpp: {path}: {e}");
                return 1;
            }
        },
        _ => {
            let mut text = String::new();
            if std::io::Read::read_to_string(&mut std::io::stdin(), &mut text).is_err() {
                let _ = writeln!(err, "cpp: can't read standard input");
                return 1;
            }
            ("<stdin>".to_string(), text)
        }
    };
    let output = cpp.preprocess(&file, &text);
    for message in cpp.messages() {
        let _ = writeln!(err, "{message}");
    }
    if let Some(path) = positional.get(1) {
        if let Err(e) = std::fs::write(path, &output) {
            let _ = writeln!(err, "cpp: {path}: {e}");
            return 1;
        }
    } else if out.write_all(output.as_bytes()).is_err() {
        return 1;
    }
    if cpp.errors() > 0 { 1 } else { 0 }
}

fn parent_dir(file: &str) -> String {
    match file.rsplit_once('/') {
        Some(("", _)) => "/".to_string(),
        Some((dir, _)) if !dir.is_empty() => dir.to_string(),
        _ => String::new(),
    }
}

fn joined(path: &str) -> String {
    path.trim_end_matches('/').to_string()
}

/// The directive word and its remainder, or `None` for a line that is not
/// one.  A lone `#` is the null directive: an empty word.
fn directive(line: &str) -> Option<(&str, &str)> {
    let rest = line.trim_start().strip_prefix('#')?;
    let rest = rest.trim_start();
    let (word, rest) = split_ident(rest);
    Some((word, rest.trim_start()))
}

fn split_ident(text: &str) -> (&str, &str) {
    let end = text.find(|c: char| !is_ident_char(c)).unwrap_or(text.len());
    (&text[..end], &text[end..])
}

fn first_word(text: &str) -> &str {
    split_ident(text.trim_start()).0
}

fn is_ident_start(c: char) -> bool {
    c.is_ascii_alphabetic() || c == '_'
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn quote(text: &str) -> String {
    let mut out = String::from("\"");
    for c in text.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            _ => out.push(c),
        }
    }
    out.push('"');
    out
}

/// `\`-newline splicing (translation phase 2).
fn splice(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.peek() {
                Some('\n') => {
                    chars.next();
                }
                Some('\r') => {
                    chars.next();
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                }
                _ => out.push(c),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Comments become one space, their newlines kept, and string and
/// character literals are left whole.
fn strip_comments(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut quote: Option<char> = None;
    while let Some(c) = chars.next() {
        if let Some(open) = quote {
            out.push(c);
            if c == '\\' {
                if let Some(next) = chars.next() {
                    out.push(next);
                }
            } else if c == open {
                quote = None;
            }
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                out.push(c);
            }
            '/' if chars.peek() == Some(&'*') => {
                chars.next();
                out.push(' ');
                let mut prev = '\0';
                for next in chars.by_ref() {
                    if prev == '*' && next == '/' {
                        break;
                    }
                    if next == '\n' {
                        out.push('\n');
                    }
                    prev = next;
                }
            }
            '/' if chars.peek() == Some(&'/') => {
                chars.next();
                out.push(' ');
                while let Some(&next) = chars.peek() {
                    if next == '\n' {
                        break;
                    }
                    chars.next();
                }
            }
            _ => out.push(c),
        }
    }
    out
}

/// A call's arguments and the index just past its `)`.
fn split_args(chars: &[char], open: usize) -> Option<(Vec<String>, usize)> {
    let mut args: Vec<String> = Vec::new();
    let mut current = String::new();
    let mut depth = 0usize;
    let mut quote: Option<char> = None;
    let mut i = open;
    while i < chars.len() {
        let c = chars[i];
        if let Some(open) = quote {
            current.push(c);
            if c == '\\' && i + 1 < chars.len() {
                current.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c == open {
                quote = None;
            }
            i += 1;
            continue;
        }
        match c {
            '"' | '\'' => {
                quote = Some(c);
                current.push(c);
            }
            '(' => {
                depth += 1;
                if depth > 1 {
                    current.push(c);
                }
            }
            ')' => {
                depth -= 1;
                if depth == 0 {
                    args.push(current);
                    return Some((args, i + 1));
                }
                current.push(c);
            }
            ',' if depth == 1 => args.push(std::mem::take(&mut current)),
            _ => current.push(c),
        }
        i += 1;
    }
    None
}

/// A constant-expression parser: C's precedence, `?:` short-circuiting,
/// and an unknown name read as zero.
struct Parser {
    tokens: Vec<String>,
    at: usize,
    live: bool,
    failed: bool,
}

impl Parser {
    fn new(text: &str) -> Self {
        Self { tokens: lex_expr(text), at: 0, live: true, failed: false }
    }

    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.at).map(String::as_str)
    }

    fn eat(&mut self, op: &str) -> bool {
        if self.peek() == Some(op) {
            self.at += 1;
            return true;
        }
        false
    }

    fn expect(&mut self, op: &str) {
        if !self.eat(op) {
            self.failed = true;
        }
    }

    fn finish(&mut self) {
        if self.at < self.tokens.len() {
            self.failed = true;
        }
    }

    fn ternary(&mut self) -> i64 {
        let cond = self.or();
        if !self.eat("?") {
            return cond;
        }
        let live = self.live;
        self.live = live && cond != 0;
        let then = self.ternary();
        self.expect(":");
        self.live = live && cond == 0;
        let otherwise = self.ternary();
        self.live = live;
        if cond != 0 { then } else { otherwise }
    }

    fn or(&mut self) -> i64 {
        let mut value = self.and();
        while self.eat("||") {
            let live = self.live;
            self.live = live && value == 0;
            let right = self.and();
            self.live = live;
            value = (value != 0 || right != 0) as i64;
        }
        value
    }

    fn and(&mut self) -> i64 {
        let mut value = self.bit_or();
        while self.eat("&&") {
            let live = self.live;
            self.live = live && value != 0;
            let right = self.bit_or();
            self.live = live;
            value = (value != 0 && right != 0) as i64;
        }
        value
    }

    fn bit_or(&mut self) -> i64 {
        let mut value = self.bit_xor();
        while self.eat("|") {
            value |= self.bit_xor();
        }
        value
    }

    fn bit_xor(&mut self) -> i64 {
        let mut value = self.bit_and();
        while self.eat("^") {
            value ^= self.bit_and();
        }
        value
    }

    fn bit_and(&mut self) -> i64 {
        let mut value = self.equality();
        while self.eat("&") {
            value &= self.equality();
        }
        value
    }

    fn equality(&mut self) -> i64 {
        let mut value = self.relational();
        loop {
            if self.eat("==") {
                value = (value == self.relational()) as i64;
            } else if self.eat("!=") {
                value = (value != self.relational()) as i64;
            } else {
                return value;
            }
        }
    }

    fn relational(&mut self) -> i64 {
        let mut value = self.shift();
        loop {
            if self.eat("<") {
                value = (value < self.shift()) as i64;
            } else if self.eat("<=") {
                value = (value <= self.shift()) as i64;
            } else if self.eat(">") {
                value = (value > self.shift()) as i64;
            } else if self.eat(">=") {
                value = (value >= self.shift()) as i64;
            } else {
                return value;
            }
        }
    }

    fn shift(&mut self) -> i64 {
        let mut value = self.additive();
        loop {
            if self.eat("<<") {
                let shift = self.additive();
                value = if (0..64).contains(&shift) { value << shift } else { 0 };
            } else if self.eat(">>") {
                let shift = self.additive();
                value = if (0..64).contains(&shift) { value >> shift } else { 0 };
            } else {
                return value;
            }
        }
    }

    fn additive(&mut self) -> i64 {
        let mut value = self.multiplicative();
        loop {
            if self.eat("+") {
                value = value.wrapping_add(self.multiplicative());
            } else if self.eat("-") {
                value = value.wrapping_sub(self.multiplicative());
            } else {
                return value;
            }
        }
    }

    fn multiplicative(&mut self) -> i64 {
        let mut value = self.unary();
        loop {
            if self.eat("*") {
                value = value.wrapping_mul(self.unary());
            } else if self.eat("/") {
                let right = self.unary();
                value = if right == 0 {
                    if self.live {
                        self.failed = true;
                    }
                    0
                } else {
                    value.wrapping_div(right)
                };
            } else if self.eat("%") {
                let right = self.unary();
                value = if right == 0 {
                    if self.live {
                        self.failed = true;
                    }
                    0
                } else {
                    value.wrapping_rem(right)
                };
            } else {
                return value;
            }
        }
    }

    fn unary(&mut self) -> i64 {
        if self.eat("+") {
            return self.unary();
        }
        if self.eat("-") {
            return self.unary().wrapping_neg();
        }
        if self.eat("!") {
            return (self.unary() == 0) as i64;
        }
        if self.eat("~") {
            return !self.unary();
        }
        self.primary()
    }

    fn primary(&mut self) -> i64 {
        match self.peek().map(str::to_string) {
            Some(token) if token == "(" => {
                self.at += 1;
                let value = self.ternary();
                self.expect(")");
                value
            }
            Some(token) => {
                self.at += 1;
                if token == "defined" {
                    // A `defined` left after expansion, over a name that is
                    // not a macro: answer for the name as written.
                    let paren = self.eat("(");
                    let name = self.peek().map(str::to_string).unwrap_or_default();
                    self.at += 1;
                    if paren {
                        self.expect(")");
                    }
                    return (name == "defined") as i64;
                }
                match number(&token) {
                    Some(value) => value,
                    None => {
                        if token.starts_with('\'') {
                            char_value(&token)
                        } else {
                            0
                        }
                    }
                }
            }
            None => {
                self.failed = true;
                0
            }
        }
    }
}

fn lex_expr(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() {
            let start = i;
            while i < chars.len() && is_ident_char(chars[i]) {
                i += 1;
            }
            tokens.push(chars[start..i].iter().collect());
            continue;
        }
        if is_ident_start(c) {
            let start = i;
            while i < chars.len() && is_ident_char(chars[i]) {
                i += 1;
            }
            tokens.push(chars[start..i].iter().collect());
            continue;
        }
        if c == '\'' {
            let start = i;
            i += 1;
            while i < chars.len() {
                if chars[i] == '\\' {
                    i += 2;
                    continue;
                }
                if chars[i] == '\'' {
                    i += 1;
                    break;
                }
                i += 1;
            }
            tokens.push(chars[start..i.min(chars.len())].iter().collect());
            continue;
        }
        let pair: String = chars[i..(i + 2).min(chars.len())].iter().collect();
        if matches!(pair.as_str(), "||" | "&&" | "==" | "!=" | "<=" | ">=" | "<<" | ">>") {
            tokens.push(pair);
            i += 2;
            continue;
        }
        tokens.push(c.to_string());
        i += 1;
    }
    tokens
}

fn number(token: &str) -> Option<i64> {
    let text = token.trim_end_matches(['u', 'U', 'l', 'L']);
    if text.is_empty() {
        return None;
    }
    let (radix, digits) = if let Some(digits) = text.strip_prefix("0x").or(text.strip_prefix("0X"))
    {
        (16, digits)
    } else if text.len() > 1 && text.starts_with('0') {
        (8, &text[1..])
    } else {
        (10, text)
    };
    i64::from_str_radix(digits, radix).ok()
}

fn char_value(token: &str) -> i64 {
    let body = token.trim_start_matches('\'').trim_end_matches('\'');
    let mut chars = body.chars();
    match chars.next() {
        Some('\\') => match chars.next() {
            Some('n') => 10,
            Some('t') => 9,
            Some('r') => 13,
            Some('0') => 0,
            Some('\\') => 92,
            Some('\'') => 39,
            Some('"') => 34,
            Some('x') => i64::from_str_radix(&chars.collect::<String>(), 16).unwrap_or(0),
            Some(other) => other as i64,
            None => 0,
        },
        Some(c) => c as i64,
        None => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(defines: &[&str], text: &str) -> String {
        let mut cpp = Cpp::new();
        for define in defines {
            cpp.define_arg(define);
        }
        let out = cpp.preprocess("in.c", text);
        assert_eq!(cpp.errors(), 0, "{:?}", cpp.messages());
        out
    }

    #[test]
    fn a_command_line_define_is_substituted_in_place() {
        assert_eq!(run(&["VALUE=41"], "int x = VALUE;\n"), "int x = 41;\n");
    }

    #[test]
    fn an_object_macro_is_its_body_and_a_chain_is_followed() {
        let text = "#define A B\n#define B 7\nA + A\n";
        assert_eq!(run(&[], text), "7 + 7\n");
    }

    #[test]
    fn a_function_macro_takes_arguments() {
        let text = "#define MAX(a, b) ((a) > (b) ? (a) : (b))\nMAX(3, 9)\n";
        assert_eq!(run(&[], text), "((3) > (9) ? (3) : (9))\n");
    }

    #[test]
    fn a_stringified_parameter_keeps_its_spelling() {
        let text = "#define S(x) #x\nS(a  b)\n";
        assert_eq!(run(&[], text), "\"a  b\"\n");
    }

    #[test]
    fn a_pasted_parameter_makes_one_token() {
        let text = "#define CAT(a, b) a##b\n#define AB 5\nCAT(A, B)\n";
        assert_eq!(run(&[], text), "5\n");
    }

    #[test]
    fn a_macro_inside_a_string_or_a_comment_is_left_alone() {
        let text = "#define X 1\n\"X\" /* X */ X // X\n";
        let out = run(&[], text);
        assert!(out.contains("\"X\""), "{out}");
        assert!(out.trim_end().ends_with("1"), "{out}");
        assert_eq!(out.matches('X').count(), 1, "{out}");
    }

    #[test]
    fn the_conditional_family_selects_one_branch() {
        let text = "#define ON\n#ifdef ON\nyes\n#else\nno\n#endif\n#if 0\ndead\n#elif 2 > 1\nlive\n#endif\n";
        assert_eq!(run(&[], text), "yes\nlive\n");
    }

    #[test]
    fn defined_answers_for_the_name_before_expansion() {
        let text = "#define FOO 1\n#if defined(FOO) && FOO > 0\nok\n#endif\n#ifndef BAR\nunset\n#endif\n";
        assert_eq!(run(&[], text), "ok\nunset\n");
    }

    #[test]
    fn an_undefined_name_is_zero_in_an_if() {
        assert_eq!(run(&[], "#if NOPE\nno\n#else\nyes\n#endif\n"), "yes\n");
    }

    #[test]
    fn a_pragma_passes_through() {
        let text = "#pragma lib \"/aarch64/lib/libc.a\"\nint y;\n";
        assert_eq!(run(&[], text), "#pragma lib \"/aarch64/lib/libc.a\"\nint y;\n");
    }

    #[test]
    fn a_continuation_splices_into_one_line() {
        assert_eq!(run(&["V=2"], "int z = \\\nV;\n"), "int z = 2;\n");
    }

    #[test]
    fn an_include_reads_the_directory_it_was_found_in() {
        let root = std::env::temp_dir().join("r9-devtools-cpp-include");
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("inc.h"), "#define FROM_INC 3\n").unwrap();
        std::fs::write(root.join("main.c"), "#include \"inc.h\"\nint w = FROM_INC;\n").unwrap();
        let mut cpp = Cpp::new();
        let text = std::fs::read_to_string(root.join("main.c")).unwrap();
        let file = root.join("main.c");
        let out = cpp.preprocess(&file.to_string_lossy(), &text);
        assert_eq!(cpp.errors(), 0, "{:?}", cpp.messages());
        assert!(out.contains("int w = 3;"), "{out}");
        std::fs::remove_dir_all(&root).unwrap();
    }
}
