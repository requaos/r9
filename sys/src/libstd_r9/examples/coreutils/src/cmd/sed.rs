//! `sed` — the stream editor (`sed(1)`).
//!
//! A script of addresses and commands: `s`, `y`, `p`, `P`, `d`, `D`,
//! `q`, `=`, `n`, `N`, `h`, `H`, `g`, `G`, `x`, `a`, `i`, `c`, `b`, `t`,
//! `:`, `{ }`, `r`, `w` and `l`.  Addresses are line numbers, `$`, and
//! `/regular expressions/`, singly or as inclusive ranges, optionally
//! negated with `!`.

use std::io::{BufRead, Write};

use crate::regex::{Match, Regex};
use crate::text;

#[derive(Clone)]
enum Address {
    Line(usize),
    Last,
    Regex(Regex),
}

#[derive(Clone)]
enum Kind {
    Substitute { regex: Regex, replacement: Vec<char>, global: bool, print: bool },
    Translate { from: Vec<char>, to: Vec<char> },
    Print,
    PrintFirst,
    Delete,
    DeleteFirst,
    Quit,
    LineNumber,
    Next,
    AppendNext,
    Hold,
    HoldAppend,
    Get,
    GetAppend,
    Exchange,
    List,
    AppendText(Vec<u8>),
    InsertText(Vec<u8>),
    ChangeText(Vec<u8>),
    Branch(Option<String>),
    Test(Option<String>),
    Label(String),
    Block(Vec<Command>),
    ReadFile(String),
    WriteFile(String),
}

#[derive(Clone)]
struct Command {
    start: Option<Address>,
    end: Option<Address>,
    negate: bool,
    /// A range that has started and not yet ended.
    active: bool,
    kind: Kind,
}

struct State {
    pattern: String,
    hold: String,
    line_number: usize,
    append: Vec<Vec<u8>>,
    substituted: bool,
}

pub fn run(
    args: &[String],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut quiet = false;
    let mut global = false;
    let mut scripts: Vec<String> = Vec::new();
    let mut files = Vec::new();
    let mut index = 0;
    let mut options = true;
    while index < args.len() {
        let argument = &args[index];
        if options && argument == "--" {
            options = false;
        } else if options && argument.starts_with('-') && argument != "-" {
            let letters: Vec<char> = argument[1..].chars().collect();
            let mut at = 0;
            while at < letters.len() {
                let letter = letters[at];
                match letter {
                    'n' => quiet = true,
                    'g' => global = true,
                    'e' | 'f' => {
                        let attached: String = letters[at + 1..].iter().collect();
                        let value = if attached.is_empty() {
                            index += 1;
                            match args.get(index) {
                                Some(value) => value.clone(),
                                None => {
                                    let _ =
                                        writeln!(err, "sed: option -{letter} requires an argument");
                                    return 2;
                                }
                            }
                        } else {
                            attached
                        };
                        if letter == 'e' {
                            scripts.push(value);
                        } else {
                            match std::fs::read_to_string(&value) {
                                Ok(script) => scripts.push(script),
                                Err(error) => {
                                    let _ = writeln!(err, "sed: can't open {value}: {error}");
                                    return 2;
                                }
                            }
                        }
                        break;
                    }
                    other => {
                        let _ = writeln!(err, "sed: unknown option -{other}");
                        return 2;
                    }
                }
                at += 1;
            }
        } else {
            files.push(argument.as_str());
        }
        index += 1;
    }
    if scripts.is_empty() {
        if files.is_empty() {
            let _ = writeln!(err, "usage: sed [-n] [-g] [-e script] [-f sfile] [file ...]");
            return 2;
        }
        scripts.push(files.remove(0).to_string());
    }
    let script = scripts.join("\n");
    let mut commands = match Parser::new(&script).parse() {
        Ok(commands) => commands,
        Err(error) => {
            let _ = writeln!(err, "sed: {error}");
            return 2;
        }
    };
    let mut input = Vec::new();
    if files.is_empty() {
        match text::read_source("-", stdin) {
            Ok(bytes) => input = bytes,
            Err(error) => {
                let _ = writeln!(err, "sed: stdin: {error}");
                return 2;
            }
        }
    } else {
        for name in &files {
            match text::read_source(name, stdin) {
                Ok(mut bytes) => {
                    input.append(&mut bytes);
                }
                Err(error) => {
                    let _ = writeln!(err, "sed: can't open {name}: {error}");
                    return 2;
                }
            }
        }
    }
    let lines = text::lines(&input);
    let mut state = State {
        pattern: String::new(),
        hold: String::new(),
        line_number: 0,
        append: Vec::new(),
        substituted: false,
    };
    let mut at = 0usize;
    let mut status = 0;
    while at < lines.len() {
        state.pattern = String::from_utf8_lossy(&lines[at]).into_owned();
        state.line_number = at + 1;
        state.substituted = false;
        let last = at + 1 == lines.len();
        let mut deleted = false;
        let mut quit = false;
        let outcome = execute(
            &mut commands,
            &mut state,
            &lines,
            &mut at,
            last,
            quiet,
            global,
            out,
            &mut deleted,
            &mut quit,
        );
        if let Err(error) = outcome {
            let _ = writeln!(err, "sed: {error}");
            status = 1;
            break;
        }
        if !deleted && !quiet {
            let _ = text::write_line(out, state.pattern.as_bytes());
        }
        for text in state.append.drain(..) {
            let _ = out.write_all(&text);
        }
        if quit {
            break;
        }
        at += 1;
    }
    status
}

#[allow(clippy::too_many_arguments)]
fn execute(
    commands: &mut [Command],
    state: &mut State,
    lines: &[Vec<u8>],
    at: &mut usize,
    last: bool,
    quiet: bool,
    global: bool,
    out: &mut dyn Write,
    deleted: &mut bool,
    quit: &mut bool,
) -> Result<(), String> {
    let mut pc = 0usize;
    while pc < commands.len() {
        let selected = selected(&mut commands[pc], state, last);
        if !selected {
            pc += 1;
            continue;
        }
        let kind = commands[pc].kind.clone();
        match kind {
            Kind::Substitute { regex, replacement, global: local_global, print } => {
                if let Some((new, found)) =
                    substitute(&regex, &state.pattern, &replacement, global || local_global)
                {
                    state.pattern = new;
                    state.substituted |= found;
                    if print {
                        let _ = text::write_line(out, state.pattern.as_bytes());
                    }
                }
            }
            Kind::Translate { from, to } => {
                state.pattern = translate(&state.pattern, &from, &to)?;
            }
            Kind::Print => {
                let _ = text::write_line(out, state.pattern.as_bytes());
            }
            Kind::PrintFirst => {
                let first = state.pattern.split('\n').next().unwrap_or("");
                let _ = text::write_line(out, first.as_bytes());
            }
            Kind::Delete => {
                *deleted = true;
                return Ok(());
            }
            Kind::DeleteFirst => {
                if let Some(newline) = state.pattern.find('\n') {
                    state.pattern = state.pattern[newline + 1..].to_string();
                    pc = 0;
                    continue;
                }
                *deleted = true;
                return Ok(());
            }
            Kind::Quit => {
                *quit = true;
                return Ok(());
            }
            Kind::LineNumber => {
                let _ = writeln!(out, "{}", state.line_number);
            }
            Kind::Next => {
                if !quiet {
                    let _ = text::write_line(out, state.pattern.as_bytes());
                }
                if *at + 1 >= lines.len() {
                    *quit = true;
                    *deleted = true;
                    return Ok(());
                }
                *at += 1;
                state.line_number = *at + 1;
                state.pattern = String::from_utf8_lossy(&lines[*at]).into_owned();
            }
            Kind::AppendNext => {
                if *at + 1 >= lines.len() {
                    *quit = true;
                    *deleted = true;
                    return Ok(());
                }
                *at += 1;
                state.line_number = *at + 1;
                state.pattern.push('\n');
                state.pattern.push_str(&String::from_utf8_lossy(&lines[*at]));
            }
            Kind::Hold => state.hold.clone_from(&state.pattern),
            Kind::HoldAppend => {
                state.hold.push('\n');
                state.hold.push_str(&state.pattern);
            }
            Kind::Get => state.pattern.clone_from(&state.hold),
            Kind::GetAppend => {
                state.pattern.push('\n');
                state.pattern.push_str(&state.hold);
            }
            Kind::Exchange => std::mem::swap(&mut state.pattern, &mut state.hold),
            Kind::List => {
                let listed = list(&state.pattern);
                let _ = text::write_line(out, listed.as_bytes());
            }
            Kind::AppendText(text) => state.append.push(text),
            Kind::InsertText(text) => {
                let _ = out.write_all(&text);
            }
            Kind::ChangeText(text) => {
                let _ = out.write_all(&text);
                *deleted = true;
                return Ok(());
            }
            Kind::Branch(label) => {
                pc = jump(commands, label.as_deref(), pc);
                continue;
            }
            Kind::Test(label) => {
                if state.substituted {
                    state.substituted = false;
                    pc = jump(commands, label.as_deref(), pc);
                    continue;
                }
            }
            Kind::Label(_) => {}
            Kind::Block(mut inner) => {
                let inner_last = last;
                let mut inner_deleted = false;
                let mut inner_quit = false;
                execute(
                    &mut inner,
                    state,
                    lines,
                    at,
                    inner_last,
                    quiet,
                    global,
                    out,
                    &mut inner_deleted,
                    &mut inner_quit,
                )?;
                if inner_deleted {
                    *deleted = true;
                    return Ok(());
                }
                if inner_quit {
                    *quit = true;
                    return Ok(());
                }
            }
            Kind::ReadFile(path) => match std::fs::read(&path) {
                Ok(mut bytes) => {
                    if !bytes.is_empty() && bytes.last() != Some(&b'\n') {
                        bytes.push(b'\n');
                    }
                    let _ = out.write_all(&bytes);
                }
                Err(error) => return Err(format!("can't read {path}: {error}")),
            },
            Kind::WriteFile(path) => {
                let mut file = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .map_err(|error| format!("can't write {path}: {error}"))?;
                text::write_line(&mut file, state.pattern.as_bytes())
                    .map_err(|error| format!("can't write {path}: {error}"))?;
            }
        }
        pc += 1;
    }
    Ok(())
}

fn jump(commands: &[Command], label: Option<&str>, pc: usize) -> usize {
    let Some(label) = label else {
        return commands.len();
    };
    for (index, command) in commands.iter().enumerate() {
        if let Kind::Label(name) = &command.kind
            && name == label
        {
            return index;
        }
    }
    pc + 1
}

fn selected(command: &mut Command, state: &State, last: bool) -> bool {
    let matched = match (&command.start, &command.end) {
        (None, _) => true,
        (Some(start), None) => address_matches(start, state, last),
        (Some(start), Some(end)) => {
            if command.active {
                if address_matches(end, state, last) {
                    command.active = false;
                }
                true
            } else if address_matches(start, state, last) {
                command.active = true;
                if address_matches(end, state, last) {
                    command.active = false;
                }
                true
            } else {
                false
            }
        }
    };
    matched != command.negate
}

fn address_matches(address: &Address, state: &State, last: bool) -> bool {
    match address {
        Address::Line(number) => state.line_number == *number,
        Address::Last => last,
        Address::Regex(regex) => regex.is_match(&state.pattern),
    }
}

fn substitute(
    regex: &Regex,
    pattern: &str,
    replacement: &[char],
    global: bool,
) -> Option<(String, bool)> {
    let mut search = 0usize;
    let mut last_end = 0usize;
    let mut out = String::new();
    let mut found = false;
    while search <= pattern.len() {
        let Some(matched) = regex.find_at(pattern, search) else {
            break;
        };
        found = true;
        out.push_str(&pattern[last_end..matched.start]);
        out.push_str(&expand(replacement, pattern, &matched));
        last_end = matched.end;
        if !global {
            break;
        }
        if matched.start == matched.end {
            if matched.end >= pattern.len() {
                break;
            }
            let ch = pattern[matched.end..].chars().next().expect("in range");
            out.push(ch);
            last_end = matched.end + ch.len_utf8();
            search = last_end;
        } else {
            search = matched.end;
        }
    }
    if !found {
        return None;
    }
    out.push_str(&pattern[last_end..]);
    Some((out, found))
}

fn expand(replacement: &[char], pattern: &str, matched: &Match) -> String {
    let mut out = String::new();
    let mut at = 0;
    while at < replacement.len() {
        let ch = replacement[at];
        if ch != '\\' {
            if ch == '&' {
                out.push_str(&pattern[matched.start..matched.end]);
            } else {
                out.push(ch);
            }
            at += 1;
            continue;
        }
        at += 1;
        let Some(&escaped) = replacement.get(at) else {
            out.push('\\');
            break;
        };
        match escaped {
            'n' => out.push('\n'),
            't' => out.push('\t'),
            '1'..='9' => {
                let group = escaped as usize - '0' as usize;
                if let Some(Some((start, end))) = matched.captures.get(group) {
                    out.push_str(&pattern[*start..*end]);
                }
            }
            '&' => out.push('&'),
            '\\' => out.push('\\'),
            other => out.push(other),
        }
        at += 1;
    }
    out
}

fn translate(pattern: &str, from: &[char], to: &[char]) -> Result<String, String> {
    if from.len() != to.len() {
        return Err("y: strings are not the same length".into());
    }
    Ok(pattern
        .chars()
        .map(|ch| from.iter().position(|candidate| *candidate == ch).map_or(ch, |index| to[index]))
        .collect())
}

fn list(pattern: &str) -> String {
    let mut out = String::new();
    for ch in pattern.chars() {
        match ch {
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\\' => out.push_str("\\\\"),
            ch if ch.is_control() => out.push_str(&format!("\\{:03o}", ch as u32)),
            ch => out.push(ch),
        }
    }
    out.push('$');
    out
}

struct Parser {
    chars: Vec<char>,
    at: usize,
}

impl Parser {
    fn new(script: &str) -> Parser {
        Parser { chars: script.chars().collect(), at: 0 }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.at).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.at += 1;
        Some(ch)
    }

    fn parse(&mut self) -> Result<Vec<Command>, String> {
        self.parse_commands(false)
    }

    fn parse_commands(&mut self, block: bool) -> Result<Vec<Command>, String> {
        let mut commands = Vec::new();
        loop {
            self.skip_space();
            match self.peek() {
                None => {
                    if block {
                        return Err("unexpected end of script in {".into());
                    }
                    break;
                }
                Some('}') => {
                    if !block {
                        return Err("unexpected }".into());
                    }
                    self.at += 1;
                    break;
                }
                Some('#') => {
                    while let Some(ch) = self.next() {
                        if ch == '\n' {
                            break;
                        }
                    }
                }
                Some(_) => commands.push(self.parse_command(block)?),
            }
        }
        Ok(commands)
    }

    fn skip_space(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | ';')) {
            self.at += 1;
        }
    }

    fn parse_command(&mut self, _block: bool) -> Result<Command, String> {
        let start = self.parse_address()?;
        let mut end = None;
        if start.is_some() && self.peek() == Some(',') {
            self.at += 1;
            end = Some(self.parse_address()?.ok_or("missing second address")?);
        }
        while self.peek() == Some(' ') || self.peek() == Some('\t') {
            self.at += 1;
        }
        let mut negate = false;
        if self.peek() == Some('!') {
            self.at += 1;
            negate = true;
            while self.peek() == Some(' ') || self.peek() == Some('\t') {
                self.at += 1;
            }
        }
        let Some(command) = self.next() else {
            return Err("missing command".into());
        };
        let kind = match command {
            's' => self.parse_substitute()?,
            'y' => self.parse_translate()?,
            'p' => Kind::Print,
            'P' => Kind::PrintFirst,
            'd' => Kind::Delete,
            'D' => Kind::DeleteFirst,
            'q' => Kind::Quit,
            '=' => Kind::LineNumber,
            'n' => Kind::Next,
            'N' => Kind::AppendNext,
            'h' => Kind::Hold,
            'H' => Kind::HoldAppend,
            'g' => Kind::Get,
            'G' => Kind::GetAppend,
            'x' => Kind::Exchange,
            'l' => Kind::List,
            'b' => Kind::Branch(self.parse_label()),
            't' => Kind::Test(self.parse_label()),
            ':' => Kind::Label(self.parse_label().unwrap_or_default()),
            '{' => Kind::Block(self.parse_commands(true)?),
            '}' => return Err("unexpected }".into()),
            'a' => Kind::AppendText(self.parse_text()?),
            'i' => Kind::InsertText(self.parse_text()?),
            'c' => Kind::ChangeText(self.parse_text()?),
            'r' => Kind::ReadFile(self.parse_filename()),
            'w' => Kind::WriteFile(self.parse_filename()),
            other => return Err(format!("unknown command `{other}`")),
        };
        Ok(Command { start, end, negate, active: false, kind })
    }

    fn parse_address(&mut self) -> Result<Option<Address>, String> {
        match self.peek() {
            Some(ch) if ch.is_ascii_digit() => {
                let mut number = 0usize;
                while let Some(ch) = self.peek() {
                    if !ch.is_ascii_digit() {
                        break;
                    }
                    number = number * 10 + (ch as usize - '0' as usize);
                    self.at += 1;
                }
                Ok(Some(Address::Line(number)))
            }
            Some('$') => {
                self.at += 1;
                Ok(Some(Address::Last))
            }
            Some('/') => {
                self.at += 1;
                let pattern = self.until_unless('/', true)?;
                let regex = Regex::new(&pattern).map_err(|e| format!("bad address: {e}"))?;
                Ok(Some(Address::Regex(regex)))
            }
            Some('\\') => {
                self.at += 1;
                let Some(delimiter) = self.next() else {
                    return Err("missing delimiter after \\".into());
                };
                let pattern = self.until_unless(delimiter, true)?;
                let regex = Regex::new(&pattern).map_err(|e| format!("bad address: {e}"))?;
                Ok(Some(Address::Regex(regex)))
            }
            _ => Ok(None),
        }
    }

    fn until_unless(&mut self, delimiter: char, keep_escapes: bool) -> Result<String, String> {
        let mut out = String::new();
        loop {
            let Some(ch) = self.next() else {
                return Err(format!("missing closing {delimiter}"));
            };
            if ch == delimiter {
                return Ok(out);
            }
            if ch == '\\' {
                if keep_escapes {
                    out.push('\\');
                }
                let Some(escaped) = self.next() else {
                    return Err("trailing backslash".into());
                };
                out.push(escaped);
            } else {
                out.push(ch);
            }
        }
    }

    fn parse_substitute(&mut self) -> Result<Kind, String> {
        let Some(delimiter) = self.next() else {
            return Err("s needs a delimiter".into());
        };
        let pattern = self.until_unless(delimiter, true)?;
        let replacement = self.until_unless(delimiter, true)?;
        let regex = Regex::new(&pattern).map_err(|e| format!("bad regexp: {e}"))?;
        let mut global = false;
        let mut print = false;
        while let Some(ch) = self.peek() {
            match ch {
                'g' => {
                    global = true;
                    self.at += 1;
                }
                'p' => {
                    print = true;
                    self.at += 1;
                }
                '0'..='9' => {
                    self.at += 1;
                }
                ' ' | '\t' | '\n' | ';' => break,
                other => return Err(format!("unknown s flag `{other}`")),
            }
        }
        Ok(Kind::Substitute { regex, replacement: replacement.chars().collect(), global, print })
    }

    fn parse_translate(&mut self) -> Result<Kind, String> {
        let Some(delimiter) = self.next() else {
            return Err("y needs a delimiter".into());
        };
        let from = self.until_unless(delimiter, false)?;
        let to = self.until_unless(delimiter, false)?;
        let from: Vec<char> = from.chars().collect();
        let to: Vec<char> = to.chars().collect();
        if from.len() != to.len() {
            return Err("y: strings are not the same length".into());
        }
        Ok(Kind::Translate { from, to })
    }

    fn parse_label(&mut self) -> Option<String> {
        while self.peek() == Some(' ') || self.peek() == Some('\t') {
            self.at += 1;
        }
        let mut label = String::new();
        while let Some(ch) = self.peek() {
            if ch == '\n' || ch == ';' {
                break;
            }
            label.push(ch);
            self.at += 1;
        }
        let label = label.trim_end().to_string();
        if label.is_empty() { None } else { Some(label) }
    }

    fn parse_filename(&mut self) -> String {
        while self.peek() == Some(' ') || self.peek() == Some('\t') {
            self.at += 1;
        }
        let mut name = String::new();
        while let Some(ch) = self.peek() {
            if ch == '\n' || ch == ';' {
                break;
            }
            name.push(ch);
            self.at += 1;
        }
        name
    }

    fn parse_text(&mut self) -> Result<Vec<u8>, String> {
        if self.peek() == Some('\\') {
            self.at += 1;
            if self.peek() == Some('\n') {
                self.at += 1;
            }
        }
        let mut text = String::new();
        while let Some(ch) = self.next() {
            if ch == '\\' {
                let Some(escaped) = self.next() else {
                    text.push('\\');
                    break;
                };
                match escaped {
                    '\n' => continue,
                    'n' => text.push('\n'),
                    't' => text.push('\t'),
                    other => text.push(other),
                }
            } else if ch == '\n' {
                break;
            } else {
                text.push(ch);
            }
        }
        text.push('\n');
        Ok(text.into_bytes())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    fn run_it(parts: &[&str], input: &[u8]) -> (i32, String) {
        let mut stdin = std::io::Cursor::new(input.to_vec());
        let mut out = Vec::new();
        let mut err = Vec::new();
        let code = run(&args(parts), &mut stdin, &mut out, &mut err);
        (code, String::from_utf8_lossy(&out).into_owned())
    }

    #[test]
    fn substitutes_first_and_global() {
        assert_eq!(run_it(&["s/a/A/"], b"banana\n"), (0, "bAnana\n".into()));
        assert_eq!(run_it(&["s/a/A/g"], b"banana\n"), (0, "bAnAnA\n".into()));
        assert_eq!(run_it(&["s/(a)(n)/\\2\\1/g"], b"banana\n"), (0, "bnanaa\n".into()));
        assert_eq!(run_it(&["s/x/y/"], b"abc\n"), (0, "abc\n".into()));
    }

    #[test]
    fn addresses_select_lines_ranges_and_regexes() {
        let input = b"one\ntwo\nthree\nfour\n";
        assert_eq!(run_it(&["2d"], input), (0, "one\nthree\nfour\n".into()));
        assert_eq!(run_it(&["2,3d"], input), (0, "one\nfour\n".into()));
        assert_eq!(run_it(&["/t.*/d"], input), (0, "one\nfour\n".into()));
        assert_eq!(run_it(&["$d"], input), (0, "one\ntwo\nthree\n".into()));
        assert_eq!(run_it(&["-n", "2,3p"], input), (0, "two\nthree\n".into()));
        assert_eq!(run_it(&["2!d"], input), (0, "two\n".into()));
    }

    #[test]
    fn quiet_print_and_quit() {
        let input = b"a\nb\nc\n";
        assert_eq!(run_it(&["-n", "p"], input), (0, "a\nb\nc\n".into()));
        assert_eq!(run_it(&["2q"], input), (0, "a\nb\n".into()));
        assert_eq!(run_it(&["-n", "2q"], input), (0, String::new()));
        assert_eq!(run_it(&["="], b"a\n"), (0, "1\na\n".into()));
    }

    #[test]
    fn append_insert_and_change() {
        let input = b"a\nb\n";
        assert_eq!(run_it(&["1a\\\nX"], input), (0, "a\nX\nb\n".into()));
        assert_eq!(run_it(&["1i\\\nX"], input), (0, "X\na\nb\n".into()));
        assert_eq!(run_it(&["1c\\\nX"], input), (0, "X\nb\n".into()));
    }

    #[test]
    fn hold_space_translate_and_list() {
        assert_eq!(run_it(&["-e", "h", "-e", "s/a/A/"], b"a\n"), (0, "A\n".into()));
        assert_eq!(run_it(&["y/abc/ABC/"], b"cab\n"), (0, "CAB\n".into()));
        assert_eq!(run_it(&["-n", "l"], b"a\tb\n"), (0, "a\\tb$\n".into()));
    }

    #[test]
    fn n_and_n_append_the_next_line() {
        assert_eq!(run_it(&["-n", "-e", "N", "-e", "p"], b"a\nb\n"), (0, "a\nb\n".into()));
        assert_eq!(run_it(&["-n", "-e", "n", "-e", "p"], b"a\nb\n"), (0, "b\n".into()));
    }

    #[test]
    fn bad_scripts_are_refused() {
        let (code, _) = run_it(&["s/a/b"], b"x\n");
        assert_eq!(code, 2);
        let (code, _) = run_it(&["y/ab/c/"], b"x\n");
        assert_eq!(code, 2);
        let (code, _) = run_it(&["Z"], b"x\n");
        assert_eq!(code, 2);
    }
}
