//! `ed` — the line editor (`ed(1)`).
//!
//! Addresses (`n`, `.`, `$`, `/re/`, `?re?`, offsets, `,` and `;`) and
//! the editing commands: `a`, `i`, `c`, `d`, `p`, `n`, `s`, `g`, `v`,
//! `m`, `t`, `j`, `k`, `r`, `w`, `e`, `f`, `q`.

use std::collections::HashMap;
use std::io::{BufRead, Write};

use crate::regex::Regex;

pub struct Editor {
    lines: Vec<String>,
    current: usize,
    filename: Option<String>,
    marks: HashMap<char, usize>,
    error: bool,
}

impl Default for Editor {
    fn default() -> Editor {
        Editor::new()
    }
}

impl Editor {
    pub fn new() -> Editor {
        Editor {
            lines: Vec::new(),
            current: 0,
            filename: None,
            marks: HashMap::new(),
            error: false,
        }
    }

    pub fn lines(&self) -> &[String] {
        &self.lines
    }

    /// Run a script, as a reader would type it.
    pub fn script(&mut self, source: &str, out: &mut dyn Write) -> bool {
        self.session(&mut source.as_bytes(), out)
    }

    /// Read and run one command at a time, its answer written (and
    /// flushed) before the next is read, as ed.c's `commands` loop does.
    pub fn session(&mut self, input: &mut dyn BufRead, out: &mut dyn Write) -> bool {
        let mut buffer = Vec::new();
        loop {
            let _ = out.flush();
            match crate::text::next_line(input, &mut buffer) {
                Ok(Some(_)) => {}
                Ok(None) | Err(_) => break,
            }
            let owned = String::from_utf8_lossy(&buffer).into_owned();
            let line = owned.as_str();
            if line.is_empty() {
                if self.current < self.lines.len() {
                    self.current += 1;
                    let text = self.lines[self.current - 1].clone();
                    let _ = writeln!(out, "{text}");
                } else {
                    self.error = true;
                }
                continue;
            }
            let (address, command, rest) = split(line);
            if command.is_none() {
                match self.range(&address) {
                    Ok((_, to)) => {
                        self.current = to;
                        if let Some(text) = self.lines.get(to.saturating_sub(1)) {
                            let _ = writeln!(out, "{text}");
                        }
                    }
                    Err(_) => self.fail(out),
                }
                continue;
            }
            let command = command.expect("checked");
            match command {
                'a' | 'i' | 'c' => {
                    let (from, to) = match self.range_for(&address, command) {
                        Ok(range) => range,
                        Err(_) => {
                            self.fail(out);
                            continue;
                        }
                    };
                    let mut text = Vec::new();
                    let mut ended = false;
                    while let Ok(Some(_)) = crate::text::next_line(input, &mut buffer) {
                        if buffer == b"." {
                            ended = true;
                            break;
                        }
                        text.push(String::from_utf8_lossy(&buffer).into_owned());
                    }
                    if !ended {
                        self.fail(out);
                        continue;
                    }
                    self.insert(command, from, to, text);
                }
                'd' => match self.range(&address) {
                    Ok((from, to)) => self.delete(from, to),
                    Err(_) => self.fail(out),
                },
                'p' | 'n' => match self.range(&address) {
                    Ok((from, to)) => {
                        for number in from..=to {
                            if let Some(text) = self.lines.get(number - 1) {
                                if command == 'n' {
                                    let _ = writeln!(out, "{number}\t{text}");
                                } else {
                                    let _ = writeln!(out, "{text}");
                                }
                            }
                        }
                        self.current = to;
                    }
                    Err(_) => self.fail(out),
                },
                '=' => match self.range(&address) {
                    Ok((_, to)) => {
                        let _ = writeln!(out, "{to}");
                    }
                    Err(_) => self.fail(out),
                },
                's' => {
                    let (from, to) = match self.range(&address) {
                        Ok(range) => range,
                        Err(_) => {
                            self.fail(out);
                            continue;
                        }
                    };
                    if !self.substitute(from, to, rest.trim_start()) {
                        self.fail(out);
                    }
                }
                'g' | 'v' => {
                    if !self.global(command == 'g', rest, out) {
                        self.fail(out);
                    }
                }
                'm' | 't' => {
                    let (from, to) = match self.range(&address) {
                        Ok(range) => range,
                        Err(_) => {
                            self.fail(out);
                            continue;
                        }
                    };
                    let destination = match self.range(rest.trim()) {
                        Ok((_, to)) => to,
                        Err(_) => {
                            self.fail(out);
                            continue;
                        }
                    };
                    self.move_copy(command == 'm', from, to, destination);
                }
                'j' => match self.range(&address) {
                    Ok((from, to)) => self.join(from, to),
                    Err(_) => self.fail(out),
                },
                'k' => {
                    let name = rest.trim().chars().next().unwrap_or(' ');
                    match self.range(&address) {
                        Ok((_, to)) => {
                            self.marks.insert(name, to);
                        }
                        Err(_) => self.fail(out),
                    }
                }
                'r' => match rest.trim() {
                    "" => self.fail(out),
                    name => match std::fs::read_to_string(name) {
                        Ok(text) => {
                            let count = text.lines().count();
                            let start = self.current;
                            for line in text.lines() {
                                self.lines.insert(self.current, line.to_string());
                                self.current += 1;
                            }
                            self.current = start + count;
                        }
                        Err(_) => self.fail(out),
                    },
                },
                'w' => {
                    let name = rest.trim();
                    let target = if name.is_empty() {
                        self.filename.clone()
                    } else {
                        self.filename = Some(name.to_string());
                        Some(name.to_string())
                    };
                    match target {
                        Some(name) => {
                            let text = self.lines.join("\n") + "\n";
                            match std::fs::write(&name, text) {
                                Ok(()) => {
                                    let _ = writeln!(
                                        out,
                                        "{}",
                                        self.lines.iter().map(|line| line.len() + 1).sum::<usize>()
                                    );
                                }
                                Err(_) => self.fail(out),
                            }
                        }
                        None => self.fail(out),
                    }
                }
                'e' => {
                    let name = rest.trim();
                    if !name.is_empty() {
                        self.filename = Some(name.to_string());
                    }
                    match self.filename.clone() {
                        Some(name) => match std::fs::read_to_string(&name) {
                            Ok(text) => {
                                self.lines = text.lines().map(str::to_string).collect();
                                self.current = self.lines.len();
                                self.error = false;
                            }
                            Err(_) => self.fail(out),
                        },
                        None => self.fail(out),
                    }
                }
                'f' => {
                    let name = rest.trim();
                    if !name.is_empty() {
                        self.filename = Some(name.to_string());
                    }
                    match &self.filename {
                        Some(name) => {
                            let _ = writeln!(out, "{name}");
                        }
                        None => self.fail(out),
                    }
                }
                'q' | 'Q' => {
                    let _ = out.flush();
                    return !self.error;
                }
                '!' if address.trim().is_empty() => {
                    let _ = out.flush();
                    match shell(rest) {
                        Ok(()) => {
                            let _ = writeln!(out, "!");
                        }
                        Err(_) => self.fail(out),
                    }
                }
                _ => self.fail(out),
            }
        }
        let _ = out.flush();
        !self.error
    }

    fn fail(&mut self, out: &mut dyn Write) {
        self.error = true;
        let _ = writeln!(out, "?");
    }

    fn range(&self, address: &str) -> Result<(usize, usize), ()> {
        let address = address.trim();
        if address.is_empty() {
            return Ok((self.current, self.current));
        }
        if address == "," {
            return Ok((1, self.lines.len()));
        }
        let mut parts = Vec::new();
        let mut start = 0;
        let characters: Vec<char> = address.chars().collect();
        let mut index = 0;
        while index < characters.len() {
            match characters[index] {
                ',' | ';' => {
                    parts.push(characters[start..index].iter().collect::<String>());
                    start = index + 1;
                }
                '/' | '?' => {
                    let delimiter = characters[index];
                    index += 1;
                    while index < characters.len() && characters[index] != delimiter {
                        index += 1;
                    }
                }
                _ => {}
            }
            index += 1;
        }
        parts.push(characters[start..].iter().collect());
        let mut from = None;
        let mut to = None;
        let last = parts.len().saturating_sub(1);
        for (index, part) in parts.into_iter().enumerate() {
            let value = if part.trim().is_empty() && parts_len_fix(index, last) {
                if index == 0 { 1 } else { self.lines.len() }
            } else {
                self.one_address(&part)?
            };
            if from.is_none() {
                from = Some(value);
            }
            to = Some(value);
        }
        let from = from.unwrap_or(self.current);
        let to = to.or(from.into()).unwrap_or(self.current);
        Ok((from, to))
    }

    fn range_for(&self, address: &str, command: char) -> Result<(usize, usize), ()> {
        let (from, to) = self.range(address)?;
        if command == 'a' { Ok((to, to)) } else { Ok((from, to)) }
    }

    fn one_address(&self, text: &str) -> Result<usize, ()> {
        let text = text.trim();
        if text.is_empty() {
            return Ok(self.current);
        }
        let mut characters = text.chars().peekable();
        let first = *characters.peek().ok_or(())?;
        let mut value = match first {
            '.' => {
                characters.next();
                self.current
            }
            '$' => {
                characters.next();
                self.lines.len()
            }
            '/' | '?' => {
                let delimiter = characters.next().ok_or(())?;
                let mut pattern = String::new();
                for character in characters.by_ref() {
                    if character == delimiter {
                        break;
                    }
                    pattern.push(character);
                }
                let regex = Regex::new(&pattern).map_err(|_| ())?;
                self.search(&regex, delimiter == '/')?
            }
            '\'' => {
                characters.next();
                let name = characters.next().ok_or(())?;
                *self.marks.get(&name).ok_or(())?
            }
            '+' | '-' => self.current,
            _ if first.is_ascii_digit() => {
                let mut number = String::new();
                while let Some(character) = characters.peek() {
                    if character.is_ascii_digit() {
                        number.push(*character);
                        characters.next();
                    } else {
                        break;
                    }
                }
                number.parse().map_err(|_| ())?
            }
            _ => return Err(()),
        };
        while let Some(character) = characters.next() {
            match character {
                '+' => {
                    let mut number = String::new();
                    while characters.peek().is_some_and(|c| c.is_ascii_digit()) {
                        number.push(characters.next().expect("digit"));
                    }
                    value += number.parse::<usize>().unwrap_or(1);
                }
                '-' => {
                    let mut number = String::new();
                    while characters.peek().is_some_and(|c| c.is_ascii_digit()) {
                        number.push(characters.next().expect("digit"));
                    }
                    value = value.saturating_sub(number.parse::<usize>().unwrap_or(1));
                }
                ' ' | '\t' => {}
                _ => return Err(()),
            }
        }
        Ok(value.min(self.lines.len()))
    }

    fn search(&self, regex: &Regex, forward: bool) -> Result<usize, ()> {
        if self.lines.is_empty() {
            return Err(());
        }
        let count = self.lines.len();
        let start = if forward { self.current.min(count) } else { self.current.saturating_sub(1) };
        for step in 0..count {
            let index = if forward {
                (start + step) % count
            } else {
                (start + count - (step % count)) % count
            };
            if regex.is_match(&self.lines[index]) {
                return Ok(index + 1);
            }
        }
        Err(())
    }

    fn insert(&mut self, command: char, from: usize, to: usize, text: Vec<String>) {
        let at = match command {
            'a' => to,
            'i' => from.saturating_sub(1),
            _ => {
                self.lines.drain(from.saturating_sub(1)..to.min(self.lines.len()));
                from.saturating_sub(1)
            }
        };
        let count = text.len();
        for (offset, line) in text.into_iter().enumerate() {
            self.lines.insert(at + offset, line);
        }
        self.current = at + count;
    }

    fn delete(&mut self, from: usize, to: usize) {
        if from == 0 || from > to || to > self.lines.len() {
            self.error = true;
            return;
        }
        self.lines.drain(from - 1..to);
        self.current = from.min(self.lines.len());
    }

    fn substitute(&mut self, from: usize, to: usize, spec: &str) -> bool {
        if !spec.starts_with('/') {
            return false;
        }
        let rest = &spec[1..];
        let Some((pattern, tail)) = rest.split_once('/') else {
            return false;
        };
        let (replacement, global) = match tail.find('/') {
            Some(index) => (&tail[..index], tail[index + 1..].contains('g')),
            None => (tail, false),
        };
        let Ok(regex) = Regex::new(pattern) else {
            return false;
        };
        let mut changed = false;
        for index in from.saturating_sub(1)..to.min(self.lines.len()) {
            let (text, count) = if global {
                let (text, count) =
                    crate::regex::replace_all(&regex, &self.lines[index], replacement);
                (text, count)
            } else {
                let (text, found) =
                    crate::regex::replace_first(&regex, &self.lines[index], replacement);
                (text, usize::from(found))
            };
            if count > 0 {
                self.lines[index] = text;
                changed = true;
            }
        }
        if changed {
            self.current = to;
        }
        changed
    }

    fn global(&mut self, matching: bool, spec: &str, out: &mut dyn Write) -> bool {
        let Some(rest) = spec.strip_prefix('/') else {
            return false;
        };
        let Some((pattern, command)) = rest.split_once('/') else {
            return false;
        };
        let Ok(regex) = Regex::new(pattern) else {
            return false;
        };
        let selected: Vec<usize> = self
            .lines
            .iter()
            .enumerate()
            .filter(|(_, line)| regex.is_match(line) == matching)
            .map(|(index, _)| index + 1)
            .collect();
        for number in selected.into_iter().rev() {
            self.current = number;
            let command = command.trim();
            if command.is_empty() {
                continue;
            }
            let (address, verb, rest) = split(command);
            let _ = address;
            match verb {
                Some('p') => {
                    if let Some(text) = self.lines.get(number - 1) {
                        let _ = writeln!(out, "{text}");
                    }
                }
                Some('d') => self.delete(number, number),
                Some('s') => {
                    self.substitute(number, number, rest.trim_start());
                }
                _ => {}
            }
        }
        true
    }

    fn move_copy(&mut self, move_it: bool, from: usize, to: usize, destination: usize) {
        if from == 0 || from > to || to > self.lines.len() {
            self.error = true;
            return;
        }
        let block: Vec<String> = self.lines.drain(from - 1..to).collect();
        let at = if destination >= from { destination - block.len() } else { destination };
        let at = at.min(self.lines.len());
        if move_it {
            for (offset, line) in block.iter().enumerate() {
                self.lines.insert(at + offset, line.clone());
            }
        } else {
            for (offset, line) in block.into_iter().enumerate() {
                self.lines.insert(at + offset, line);
            }
        }
    }

    fn join(&mut self, from: usize, to: usize) {
        if from == 0 || from >= to || to > self.lines.len() {
            self.error = true;
            return;
        }
        let joined = self.lines[from - 1..to].join(" ");
        self.lines.drain(from - 1..to);
        self.lines.insert(from - 1, joined);
        self.current = from;
    }
}

/// ed.c's `callunix`: the rest of the line run by `rc -c`, the editor
/// waiting for it.
fn shell(command: &str) -> std::io::Result<()> {
    let shell = if cfg!(target_os = "r9") { "/bin/rc" } else { "sh" };
    std::process::Command::new(shell).arg("-c").arg(command).status().map(|_| ())
}

fn parts_len_fix(_index: usize, _last: usize) -> bool {
    true
}

fn split(line: &str) -> (String, Option<char>, &str) {
    let characters: Vec<char> = line.chars().collect();
    let mut index = 0;
    let mut address_text = String::new();
    while index < characters.len() {
        let character = characters[index];
        match character {
            '0'..='9' | '.' | '$' | '+' | '-' | ',' | ';' | ' ' | '\t' => {
                address_text.push(character);
                index += 1;
            }
            '\'' => {
                address_text.push(character);
                index += 1;
                if index < characters.len() {
                    address_text.push(characters[index]);
                    index += 1;
                }
            }
            '/' | '?' => {
                let delimiter = character;
                address_text.push(character);
                index += 1;
                while index < characters.len() {
                    address_text.push(characters[index]);
                    if characters[index] == delimiter && characters[index - 1] != '\\' {
                        index += 1;
                        break;
                    }
                    index += 1;
                }
            }
            _ => break,
        }
    }
    if index >= characters.len() {
        return (address_text, None, "");
    }
    let command = characters[index];
    let rest_start = line.char_indices().nth(index + 1).map(|(byte, _)| byte).unwrap_or(line.len());
    (address_text, Some(command), &line[rest_start..])
}

pub fn run(
    args: &[String],
    stdin: &mut dyn BufRead,
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> i32 {
    let mut names = Vec::new();
    for argument in args {
        if argument.starts_with('-') && argument != "-" {
            if argument == "-s" {
                continue;
            }
            let _ = writeln!(err, "usage: ed [-s] [file]");
            return 2;
        }
        names.push(argument.clone());
    }
    if names.len() > 1 {
        let _ = writeln!(err, "usage: ed [-s] [file]");
        return 2;
    }
    let mut editor = Editor::new();
    if let Some(name) = names.first() {
        match std::fs::read_to_string(name) {
            Ok(text) => {
                editor.lines = text.lines().map(str::to_string).collect();
                editor.current = editor.lines.len();
                editor.filename = Some(name.clone());
            }
            Err(error) => {
                let _ = writeln!(err, "ed: {name}: {error}");
                return 1;
            }
        }
    }
    if editor.session(stdin, out) { 0 } else { 1 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(script: &str) -> (String, bool) {
        let mut editor = Editor::new();
        let mut out = Vec::new();
        let ok = editor.script(script, &mut out);
        (String::from_utf8(out).unwrap(), ok)
    }

    #[test]
    fn append_and_print_a_range() {
        let (out, ok) = edit("a\none\ntwo\n.\n1,$p\n");
        assert!(ok);
        assert_eq!(out, "one\ntwo\n");
    }

    #[test]
    fn substitute_delete_and_insert() {
        let (out, _) = edit("a\nfoo bar\nbaz\n.\n1s/o/0/\n,p\n2d\n1i\nfirst\n.\n1,$p\n");
        assert_eq!(out, "f0o bar\nbaz\nfirst\nf0o bar\n");
        let (out, _) = edit("a\naaa\naba\n.\ng/ab/s/b/B/\n1,$p\n");
        assert_eq_lines(&out, "aaa\naBa\n");
        let (out, _) = edit("a\none\ntwo\n.\ng/two/p\n");
        assert_eq_lines(&out, "two\n");
    }

    fn assert_eq_lines(out: &str, expected: &str) {
        assert_eq!(out, expected);
    }

    #[test]
    fn addresses_and_marks() {
        let (out, _) = edit("a\none\ntwo\nthree\n.\n2\n'x\n");
        assert!(out.contains("two\n"));
        let (out, ok) = edit("a\none\ntwo\nthree\n.\n1ka\n'a,$p\n");
        assert!(ok, "{out}");
        assert!(out.contains("one\ntwo\nthree\n"));
        let (out, _) = edit("a\none\ntwo\nthree\n.\n/two/p\n");
        assert_eq!(out, "two\n");
    }

    #[test]
    fn write_and_read_a_file() {
        let dir = crate::text::scratch("ed");
        let file = dir.join("f");
        let script = format!("a\nhello\n.\nw {}\nq\n", file.display());
        let (out, _) = edit(&script);
        assert!(out.contains("6\n"));
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello\n");
        let script = format!("e {}\n,p\n", file.display());
        let (out, _) = edit(&script);
        assert_eq!(out, "hello\n");
        crate::text::remove_scratch(&dir);
    }

    #[test]
    fn each_command_is_answered_before_the_next_is_read() {
        let out = crate::text::feed::Shared::default();
        let mut stdin =
            crate::text::feed::Feed::new(&[b"a\n", b"one\n", b".\n", b"p\n", b"q\n"], &out);
        assert_eq!(run(&[], &mut stdin, &mut out.clone(), &mut Vec::new()), 0);
        let seen = stdin.seen.borrow();
        assert_eq!(seen[4], "one\n", "p answered before q was read");
        assert_eq!(seen.len(), 5, "nothing is read after q");
    }

    #[cfg(unix)]
    #[test]
    fn bang_runs_a_command_and_says_so() {
        let (out, ok) = edit("!true\n");
        assert!(ok);
        assert_eq!(out, "!\n");
    }

    #[test]
    fn a_bad_command_is_a_question_mark() {
        let (out, ok) = edit("z\n");
        assert!(!ok);
        assert_eq_lines(&out, "?\n");
    }
}
