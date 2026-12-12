#![forbid(unsafe_code)]

//! The `sam` command language: addresses, structural loops, edits and files.
//!
//! Scripts are parsed into a small tree and evaluated against [`SamState`].
//! Every command is one undo unit; `u` walks the buffer's undo stack and `U`
//! replays it.

use std::fmt;
use std::fs;

use crate::buf::{Buffer, BufferError, Span};
use crate::regex::{Match, Regex, RegexError};

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CmdError {
    Parse { line: usize, message: String },
    Regex(String),
    Buffer(String),
    Io(String),
    NoFile,
    UnknownFile(String),
    Address(String),
    NoMatch(String),
}

impl fmt::Display for CmdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Parse { line, message } => write!(f, "command line {line}: {message}"),
            Self::Regex(message) => write!(f, "regex: {message}"),
            Self::Buffer(message) => write!(f, "buffer: {message}"),
            Self::Io(message) => write!(f, "i/o: {message}"),
            Self::NoFile => write!(f, "no current file"),
            Self::UnknownFile(name) => write!(f, "unknown file '{name}'"),
            Self::Address(message) => write!(f, "address: {message}"),
            Self::NoMatch(pattern) => write!(f, "no match for /{pattern}/"),
        }
    }
}

impl From<BufferError> for CmdError {
    fn from(error: BufferError) -> Self {
        Self::Buffer(error.to_string())
    }
}

impl From<RegexError> for CmdError {
    fn from(error: RegexError) -> Self {
        Self::Regex(error.to_string())
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Addr {
    Line(usize),
    Last,
    Dot,
    Regex { pattern: String, forward: bool },
    Relative { base: Box<Addr>, delta: isize },
    Range { start: Box<Addr>, end: Box<Addr> },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum EditOp {
    Append,
    Insert,
    Change,
}

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum LoopKind {
    X,
    Y,
    Global,
    Inverse,
    FileMatch,
    FileInverse,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    Edit { addr: Option<Addr>, op: EditOp, text: String },
    Delete(Option<Addr>),
    Substitute { addr: Option<Addr>, pattern: String, replacement: String, occurrence: Option<usize> },
    Print(Option<Addr>),
    PrintAddress(Option<Addr>),
    Move { source: Option<Addr>, destination: Addr },
    Copy { source: Option<Addr>, destination: Addr },
    Write { addr: Option<Addr>, file: Option<String> },
    EditFile { file: Option<String> },
    SetFile { file: String },
    Buffer(Box<Command>),
    Undo,
    Redo,
    Quit,
    Group { addr: Option<Addr>, body: Vec<Command> },
    Loop { kind: LoopKind, pattern: String, body: Box<Command> },
}

#[derive(Clone, Debug)]
pub struct FileBuffer {
    pub name: Option<String>,
    pub buffer: Buffer,
    pub dot: Span,
}

#[derive(Clone, Debug)]
pub struct SamState {
    pub files: Vec<FileBuffer>,
    pub current: usize,
    pub output: String,
    pub quit: bool,
    pub last_regex: Option<String>,
    pub last_replacement: Option<String>,
}

impl Default for SamState {
    fn default() -> Self {
        Self::new()
    }
}

impl SamState {
    pub fn new() -> Self {
        Self {
            files: Vec::new(),
            current: 0,
            output: String::new(),
            quit: false,
            last_regex: None,
            last_replacement: None,
        }
    }

    pub fn open(&mut self, name: Option<String>, text: &str) -> usize {
        let dot = Span { start: 0, end: text.len() };
        self.files.push(FileBuffer { name, buffer: Buffer::new(text), dot });
        self.current = self.files.len() - 1;
        self.current
    }

    pub fn open_file(&mut self, path: &str) -> Result<usize, CmdError> {
        let text = fs::read_to_string(path)
            .map_err(|e| CmdError::Io(format!("{path}: {e}")))?;
        Ok(self.open(Some(path.to_owned()), &text))
    }

    pub fn buffer(&self) -> Option<&Buffer> {
        self.files.get(self.current).map(|file| &file.buffer)
    }

    pub fn buffer_mut(&mut self) -> Option<&mut Buffer> {
        self.files.get_mut(self.current).map(|file| &mut file.buffer)
    }

    pub fn current_file(&self) -> Option<&FileBuffer> {
        self.files.get(self.current)
    }

    pub fn dot(&self) -> Span {
        self.files.get(self.current).map(|file| file.dot).unwrap_or_default()
    }

    pub fn set_dot(&mut self, span: Span) {
        if let Some(file) = self.files.get_mut(self.current) {
            file.dot = span;
            if let Err(error) = file.buffer.set_dot(span) {
                let _ = error;
            }
        }
    }

    pub fn text(&self) -> String {
        self.buffer().map(Buffer::text).unwrap_or_default()
    }

    pub fn run(&mut self, script: &str) -> Result<(), CmdError> {
        let commands = parse_script(script)?;
        self.execute_list(&commands)
    }

    pub fn take_output(&mut self) -> String {
        std::mem::take(&mut self.output)
    }

    fn execute_list(&mut self, commands: &[Command]) -> Result<(), CmdError> {
        for command in commands {
            if self.quit {
                break;
            }
            self.execute_command(command)?;
        }
        Ok(())
    }

    fn execute_command(&mut self, command: &Command) -> Result<(), CmdError> {
        let index = self.current;
        if let Some(file) = self.files.get_mut(index) {
            file.buffer.begin_command();
        }
        let result = self.execute_inner(command);
        if let Some(file) = self.files.get_mut(index) {
            file.buffer.end_command();
        }
        result
    }

    fn execute_inner(&mut self, command: &Command) -> Result<(), CmdError> {
        match command {
            Command::Edit { addr, op, text } => {
                let span = self.resolve_and_set(addr.as_ref())?;
                let buffer = self.buffer_mut().ok_or(CmdError::NoFile)?;
                let inserted = match op {
                    EditOp::Append => {
                        buffer.set_cursor(span.end)?;
                        buffer.insert(text)?
                    }
                    EditOp::Insert => {
                        buffer.set_cursor(span.start)?;
                        buffer.insert(text)?
                    }
                    EditOp::Change => {
                        buffer.set_cursor(span.start)?;
                        buffer.replace(span, text)?
                    }
                };
                self.set_dot(inserted);
                Ok(())
            }
            Command::Delete(addr) => {
                let span = self.resolve_and_set(addr.as_ref())?;
                let new_len = {
                    let buffer = self.buffer_mut().ok_or(CmdError::NoFile)?;
                    buffer.delete(span)?;
                    buffer.len()
                };
                self.set_dot(Span::empty(span.start.min(new_len)));
                Ok(())
            }
            Command::Substitute { addr, pattern, replacement, occurrence } => {
                let span = self.resolve_and_set(addr.as_ref())?;
                let regex = self.compile(pattern)?;
                let text = self.buffer().ok_or(CmdError::NoFile)?.slice(span)?;
                let matches = collect_matches(&regex, &text, *occurrence);
                if matches.is_empty() {
                    return Err(CmdError::NoMatch(pattern.clone()));
                }
                let mut edits = Vec::new();
                for found in matches {
                    let expanded = expand_replacement(replacement, &found, &text);
                    edits.push((span.start + found.start, span.start + found.end, expanded));
                }
                let before_len = self.buffer().ok_or(CmdError::NoFile)?.len();
                let buffer = self.buffer_mut().ok_or(CmdError::NoFile)?;
                for (start, end, replacement) in edits.iter().rev() {
                    buffer.replace(Span { start: *start, end: *end }, replacement)?;
                }
                let after_len = buffer.len();
                let new_span_len = span
                    .len()
                    .saturating_add(after_len)
                    .saturating_sub(before_len);
                let end = (span.start + new_span_len).min(after_len);
                self.set_dot(Span { start: span.start.min(end), end });
                Ok(())
            }
            Command::Print(addr) => {
                let span = self.resolve_and_set(addr.as_ref())?;
                let text = self.buffer().ok_or(CmdError::NoFile)?.slice(span)?;
                self.output.push_str(&text);
                Ok(())
            }
            Command::PrintAddress(addr) => {
                let span = self.resolve_and_set(addr.as_ref())?;
                let buffer = self.buffer().ok_or(CmdError::NoFile)?;
                let start_line = buffer.line_of(span.start);
                let end_line = if span.is_empty() {
                    start_line
                } else {
                    buffer.line_of(span.end.saturating_sub(1))
                };
                if start_line == end_line {
                    self.output.push_str(&format!("{start_line}\n"));
                } else {
                    self.output.push_str(&format!("{start_line},{end_line}\n"));
                }
                Ok(())
            }
            Command::Move { source, destination } => {
                let span = self.resolve_or_dot(source.as_ref())?;
                let target = self.resolve(destination)?;
                if target.start >= span.start && target.start <= span.end {
                    return Err(CmdError::Address("cannot move text into itself".to_owned()));
                }
                let text = self.buffer().ok_or(CmdError::NoFile)?.slice(span)?;
                let buffer = self.buffer_mut().ok_or(CmdError::NoFile)?;
                buffer.delete(span)?;
                let at = if target.end >= span.end { target.end - span.len() } else { target.end };
                buffer.set_cursor(at)?;
                let inserted = buffer.insert(&text)?;
                self.set_dot(inserted);
                Ok(())
            }
            Command::Copy { source, destination } => {
                let span = self.resolve_or_dot(source.as_ref())?;
                let target = self.resolve(destination)?;
                let text = self.buffer().ok_or(CmdError::NoFile)?.slice(span)?;
                let buffer = self.buffer_mut().ok_or(CmdError::NoFile)?;
                buffer.set_cursor(target.end.min(buffer.len()))?;
                let inserted = buffer.insert(&text)?;
                self.set_dot(inserted);
                Ok(())
            }
            Command::Write { addr, file } => {
                let name = file
                    .clone()
                    .or_else(|| self.current_file().and_then(|f| f.name.clone()))
                    .ok_or(CmdError::NoFile)?;
                let text = match addr {
                    Some(addr) => {
                        let span = self.resolve(addr)?;
                        self.buffer().ok_or(CmdError::NoFile)?.slice(span)?
                    }
                    None => self.text(),
                };
                fs::write(&name, text.as_bytes())
                    .map_err(|e| CmdError::Io(format!("{name}: {e}")))?;
                self.output.push_str(&format!("wrote {name} ({} bytes)\n", text.len()));
                Ok(())
            }
            Command::EditFile { file } => {
                let name = file
                    .clone()
                    .or_else(|| self.current_file().and_then(|f| f.name.clone()))
                    .ok_or(CmdError::NoFile)?;
                let position = self
                    .files
                    .iter()
                    .position(|entry| entry.name.as_deref() == Some(name.as_str()));
                let index = match position {
                    Some(index) => {
                        let text = fs::read_to_string(&name)
                            .map_err(|e| CmdError::Io(format!("{name}: {e}")))?;
                        let length = text.len();
                        self.files[index].buffer = Buffer::new(&text);
                        self.files[index].dot = Span { start: 0, end: length };
                        index
                    }
                    None => self.open_file(&name)?,
                };
                self.current = index;
                Ok(())
            }
            Command::SetFile { file } => {
                let entry = self.files.get_mut(self.current).ok_or(CmdError::NoFile)?;
                entry.name = Some(file.clone());
                Ok(())
            }
            Command::Buffer(body) => {
                let saved = self.current;
                self.open(None, "");
                let result = self.execute_command(body);
                if self.files.len() > 1 {
                    self.files.pop();
                }
                self.current = saved.min(self.files.len().saturating_sub(1));
                result
            }
            Command::Undo => {
                if let Some(buffer) = self.buffer_mut() {
                    buffer.undo();
                }
                self.sync_dot_from_buffer();
                Ok(())
            }
            Command::Redo => {
                if let Some(buffer) = self.buffer_mut() {
                    buffer.redo();
                }
                self.sync_dot_from_buffer();
                Ok(())
            }
            Command::Quit => {
                self.quit = true;
                Ok(())
            }
            Command::Group { addr, body } => {
                if let Some(addr) = addr {
                    let span = self.resolve(addr)?;
                    self.set_dot(span);
                }
                self.execute_list(body)
            }
            Command::Loop { kind, pattern, body } => self.execute_loop(*kind, pattern, body),
        }
    }

    fn execute_loop(&mut self, kind: LoopKind, pattern: &str, body: &Command) -> Result<(), CmdError> {
        match kind {
            LoopKind::X | LoopKind::Y => self.execute_span_loop(kind, pattern, body),
            LoopKind::Global | LoopKind::Inverse => self.execute_line_loop(kind, pattern, body),
            LoopKind::FileMatch | LoopKind::FileInverse => {
                self.execute_file_loop(kind, pattern, body)
            }
        }
    }

    fn execute_span_loop(
        &mut self,
        kind: LoopKind,
        pattern: &str,
        body: &Command,
    ) -> Result<(), CmdError> {
        let regex = self.compile(pattern)?;
        let span = self.resolve_or_dot(None)?;
        if kind == LoopKind::X {
            let mut cursor = span.start;
            let mut end = span.end;
            loop {
                let text = self.buffer().ok_or(CmdError::NoFile)?.text();
                let Some(found) = regex.find(&text, cursor) else {
                    break;
                };
                if found.start >= end.min(text.len()) {
                    break;
                }
                self.set_dot(Span { start: found.start, end: found.end });
                let before = text.len();
                self.execute_command(body)?;
                let after = self.buffer().ok_or(CmdError::NoFile)?.len();
                let delta = after as isize - before as isize;
                end = (end as isize + delta).clamp(0, after as isize) as usize;
                let next = (found.end as isize + delta).max(found.start as isize);
                cursor = next.clamp(0, after as isize) as usize;
                if found.start == found.end {
                    let current = self.buffer().map(Buffer::text).unwrap_or_default();
                    cursor = advance_char(&current, cursor);
                }
            }
        } else {
            let text = self.buffer().ok_or(CmdError::NoFile)?.text();
            let mut matches = Vec::new();
            let mut cursor = 0;
            while let Some(found) = regex.find(&text, cursor) {
                matches.push((found.start, found.end));
                if found.end == found.start {
                    if found.end >= text.len() {
                        break;
                    }
                    cursor = advance_char(&text, found.end);
                } else {
                    cursor = found.end;
                }
                if cursor > text.len() {
                    break;
                }
            }
            let mut gaps = Vec::new();
            let mut previous = span.start;
            for (start, end) in matches {
                if start > previous {
                    gaps.push((previous, start.min(span.end)));
                }
                previous = end;
                if previous >= span.end {
                    break;
                }
            }
            if previous < span.end {
                gaps.push((previous, span.end));
            }
            let mut shift = 0isize;
            for (start, end) in gaps {
                let new_start = (start as isize + shift).clamp(0, self.buffer().map_or(0, Buffer::len) as isize)
                    as usize;
                let new_end = (end as isize + shift).clamp(0, self.buffer().map_or(0, Buffer::len) as isize)
                    as usize;
                if new_start >= new_end {
                    continue;
                }
                self.set_dot(Span { start: new_start, end: new_end });
                let before = self.buffer().map_or(0, Buffer::len);
                self.execute_command(body)?;
                let after = self.buffer().map_or(0, Buffer::len);
                shift += after as isize - before as isize;
            }
        }
        Ok(())
    }

    fn execute_line_loop(
        &mut self,
        kind: LoopKind,
        pattern: &str,
        body: &Command,
    ) -> Result<(), CmdError> {
        let regex = self.compile(pattern)?;
        let span = self.resolve_or_dot(None)?;
        let want = kind == LoopKind::Global;
        let mut offset = span.start;
        let end = span.end;
        while offset < end {
            let (line_start, full_end, matched, before) = {
                let buffer = self.buffer().ok_or(CmdError::NoFile)?;
                if offset >= buffer.len() {
                    break;
                }
                let (line_start, content_end) = buffer.line_bounds(offset);
                let full_end =
                    if content_end < buffer.len() { content_end + 1 } else { content_end };
                let line = buffer.slice(Span { start: line_start, end: content_end })?;
                (line_start, full_end, regex.find(&line, 0).is_some(), buffer.len())
            };
            if matched == want {
                self.set_dot(Span { start: line_start, end: full_end });
                self.execute_command(body)?;
                let after = self.buffer().ok_or(CmdError::NoFile)?.len();
                let delta = after as isize - before as isize;
                offset = (full_end as isize + delta).clamp(line_start as isize, after as isize) as usize;
            } else {
                offset = full_end;
            }
            if full_end == offset && full_end >= end {
                break;
            }
        }
        Ok(())
    }

    fn execute_file_loop(
        &mut self,
        kind: LoopKind,
        pattern: &str,
        body: &Command,
    ) -> Result<(), CmdError> {
        let regex = self.compile(pattern)?;
        let saved = self.current;
        let want = kind == LoopKind::FileMatch;
        for index in 0..self.files.len() {
            let Some(name) = self.files[index].name.clone() else {
                continue;
            };
            if regex.find(&name, 0).is_some() != want {
                continue;
            }
            self.current = index;
            let length = self.files[index].buffer.len();
            self.set_dot(Span { start: 0, end: length });
            self.execute_command(body)?;
        }
        self.current = saved.min(self.files.len().saturating_sub(1));
        Ok(())
    }

    fn compile(&mut self, pattern: &str) -> Result<Regex, CmdError> {
        let actual = if pattern.is_empty() {
            self.last_regex.clone().ok_or_else(|| CmdError::Regex("no previous regex".to_owned()))?
        } else {
            pattern.to_owned()
        };
        let regex = Regex::new(&actual)?;
        self.last_regex = Some(actual);
        Ok(regex)
    }

    fn resolve_or_dot(&self, addr: Option<&Addr>) -> Result<Span, CmdError> {
        match addr {
            Some(addr) => self.resolve(addr),
            None => Ok(self.dot()),
        }
    }

    fn resolve_and_set(&mut self, addr: Option<&Addr>) -> Result<Span, CmdError> {
        let span = self.resolve_or_dot(addr)?;
        self.set_dot(span);
        Ok(span)
    }

    fn resolve(&self, addr: &Addr) -> Result<Span, CmdError> {
        let buffer = self.buffer().ok_or(CmdError::NoFile)?;
        match addr {
            Addr::Line(line) => {
                if *line == 0 {
                    return Ok(Span::empty(0));
                }
                buffer
                    .line_number_bounds(*line)
                    .ok_or_else(|| CmdError::Address(format!("line {line} is past the last line")))
            }
            Addr::Last => Ok(Span::empty(buffer.len())),
            Addr::Dot => Ok(self.dot()),
            Addr::Regex { pattern, forward } => {
                let actual = if pattern.is_empty() {
                    self.last_regex.clone().ok_or_else(|| {
                        CmdError::Regex("no previous regex".to_owned())
                    })?
                } else {
                    pattern.clone()
                };
                let regex = Regex::new(&actual)?;
                let text = buffer.text();
                if *forward {
                    let from = self.dot().end.min(text.len());
                    let found = regex
                        .find(&text, from)
                        .ok_or_else(|| CmdError::NoMatch(actual.clone()))?;
                    Ok(Span { start: found.start, end: found.end })
                } else {
                    let limit = self.dot().start.min(text.len());
                    let mut cursor = 0;
                    let mut last = None;
                    while let Some(found) = regex.find(&text, cursor) {
                        if found.end > limit {
                            break;
                        }
                        last = Some(found.clone());
                        if found.end == found.start {
                            if found.end >= limit {
                                break;
                            }
                            cursor = advance_char(&text, found.end);
                        } else {
                            cursor = found.end;
                        }
                        if cursor > limit {
                            break;
                        }
                    }
                    match last {
                        Some(found) => Ok(Span { start: found.start, end: found.end }),
                        None => Err(CmdError::NoMatch(actual)),
                    }
                }
            }
            Addr::Relative { base, delta } => {
                let base_span = self.resolve(base)?;
                let line = buffer.line_of(base_span.start) as isize;
                let target = line + delta;
                if target <= 0 {
                    return Ok(Span::empty(0));
                }
                match buffer.line_number_bounds(target as usize) {
                    Some(span) => Ok(span),
                    None => Ok(Span::empty(buffer.len())),
                }
            }
            Addr::Range { start, end } => {
                let start = self.resolve(start)?;
                let end = self.resolve(end)?;
                Span::new(start.start, end.end).map_err(CmdError::from)
            }
        }
    }

    fn sync_dot_from_buffer(&mut self) {
        if let Some(file) = self.files.get_mut(self.current) {
            file.dot = file.buffer.dot();
        }
    }
}

fn collect_matches(regex: &Regex, text: &str, occurrence: Option<usize>) -> Vec<Match> {
    let mut matches = Vec::new();
    let mut cursor = 0;
    while let Some(found) = regex.find(text, cursor) {
        matches.push(found.clone());
        if found.end == found.start {
            if found.end >= text.len() {
                break;
            }
            cursor = advance_char(text, found.end);
        } else {
            cursor = found.end;
        }
        if cursor > text.len() {
            break;
        }
    }
    match occurrence {
        Some(index) if index >= 1 => matches.get(index - 1).cloned().into_iter().collect(),
        _ => matches,
    }
}

fn advance_char(text: &str, offset: usize) -> usize {
    text[offset.min(text.len())..]
        .chars()
        .next()
        .map(|ch| offset + ch.len_utf8())
        .unwrap_or(text.len())
}

fn expand_replacement(template: &str, found: &Match, text: &str) -> String {
    let mut out = String::new();
    let mut chars = template.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '&' => out.push_str(&text[found.start..found.end]),
            '\\' => match chars.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(digit @ '1'..='9') => {
                    let index = digit as usize - '0' as usize;
                    if let Some(Some((start, end))) = found.captures.get(index) {
                        out.push_str(&text[*start..*end]);
                    }
                }
                Some(other) => out.push(other),
                None => out.push('\\'),
            },
            other => out.push(other),
        }
    }
    out
}

/// Parses a whole script into commands.
pub fn parse_script(script: &str) -> Result<Vec<Command>, CmdError> {
    let mut parser = Parser { chars: script.chars().collect(), position: 0, line: 1 };
    let commands = parser.parse_list(false)?;
    Ok(commands)
}

struct Parser {
    chars: Vec<char>,
    position: usize,
    line: usize,
}

impl Parser {
    fn peek(&self) -> Option<char> {
        self.chars.get(self.position).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.position += 1;
        if ch == '\n' {
            self.line += 1;
        }
        Some(ch)
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.position += 1;
            if expected == '\n' {
                self.line += 1;
            }
            true
        } else {
            false
        }
    }

    fn error(&self, message: impl Into<String>) -> CmdError {
        CmdError::Parse { line: self.line, message: message.into() }
    }

    fn skip_separators(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t' | '\n' | ';')) {
            self.next();
        }
    }

    fn skip_blanks(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.next();
        }
    }

    fn parse_list(&mut self, until_brace: bool) -> Result<Vec<Command>, CmdError> {
        let mut commands = Vec::new();
        loop {
            self.skip_separators();
            match self.peek() {
                None => {
                    if until_brace {
                        return Err(self.error("unclosed '{'"));
                    }
                    break;
                }
                Some('}') => {
                    if until_brace {
                        self.next();
                        break;
                    }
                    return Err(self.error("unexpected '}'"));
                }
                _ => {}
            }
            let addr = self.parse_address()?;
            self.skip_blanks();
            if self.peek() == Some('{') {
                self.next();
                let body = self.parse_list(true)?;
                commands.push(Command::Group { addr, body });
                continue;
            }
            let command = self.parse_command(addr)?;
            commands.push(command);
        }
        Ok(commands)
    }

    fn parse_address(&mut self) -> Result<Option<Addr>, CmdError> {
        let mut addr = if self.peek() == Some(',') {
            Addr::Line(0)
        } else {
            let Some(addr) = self.parse_simple_address()? else {
                return Ok(None);
            };
            addr
        };
        while let Some('+' | '-') = self.peek() {
            let sign = if self.next() == Some('+') { 1 } else { -1 };
            let digits = self.digits();
            let delta = if digits.is_empty() { 1 } else { digits.parse().unwrap_or(1) };
            addr = Addr::Relative { base: Box::new(addr), delta: sign * delta };
        }
        if self.peek() == Some(',') {
            self.next();
            let end = self.parse_simple_address()?.unwrap_or(Addr::Last);
            addr = Addr::Range { start: Box::new(addr), end: Box::new(end) };
        }
        Ok(Some(addr))
    }

    fn parse_simple_address(&mut self) -> Result<Option<Addr>, CmdError> {
        match self.peek() {
            Some(ch) if ch.is_ascii_digit() => {
                let digits = self.digits();
                let line = digits.parse().map_err(|_| self.error("bad line number"))?;
                Ok(Some(Addr::Line(line)))
            }
            Some('.') => {
                self.next();
                Ok(Some(Addr::Dot))
            }
            Some('$') => {
                self.next();
                Ok(Some(Addr::Last))
            }
            Some('/') | Some('?') => {
                let forward = self.next() == Some('/');
                let delimiter = if forward { '/' } else { '?' };
                let pattern = self.regex_until(delimiter)?;
                Ok(Some(Addr::Regex { pattern, forward }))
            }
            Some('+') | Some('-') => {
                let sign = if self.next() == Some('+') { 1 } else { -1 };
                let digits = self.digits();
                let delta = if digits.is_empty() { 1 } else { digits.parse().unwrap_or(1) };
                Ok(Some(Addr::Relative { base: Box::new(Addr::Dot), delta: sign * delta }))
            }
            _ => Ok(None),
        }
    }

    fn digits(&mut self) -> String {
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            if !ch.is_ascii_digit() {
                break;
            }
            out.push(ch);
            self.next();
        }
        out
    }

    fn regex_until(&mut self, delimiter: char) -> Result<String, CmdError> {
        let mut out = String::new();
        loop {
            let Some(ch) = self.next() else {
                return Err(self.error(format!("unclosed '{delimiter}' regex")));
            };
            if ch == delimiter {
                break;
            }
            out.push(ch);
            if ch == '\\'
                && let Some(next) = self.next()
            {
                out.push(next);
            }
        }
        Ok(out)
    }

    fn rest_of_line(&mut self) -> String {
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            if ch == '\n' {
                self.next();
                break;
            }
            out.push(ch);
            self.next();
        }
        out.trim().to_owned()
    }

    fn text_until_newline(&mut self) -> String {
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            if ch == '\n' {
                self.next();
                break;
            }
            self.next();
            match ch {
                '\\' => {
                    let Some(escaped) = self.next() else {
                        out.push('\\');
                        break;
                    };
                    match escaped {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        '\n' => {}
                        other => out.push(other),
                    }
                }
                other => out.push(other),
            }
        }
        out
    }

    fn parse_command(&mut self, addr: Option<Addr>) -> Result<Command, CmdError> {
        let Some(ch) = self.next() else {
            return Err(self.error("missing command"));
        };
        match ch {
            'a' => Ok(Command::Edit { addr, op: EditOp::Append, text: self.text_until_newline() }),
            'i' => Ok(Command::Edit { addr, op: EditOp::Insert, text: self.text_until_newline() }),
            'c' => Ok(Command::Edit { addr, op: EditOp::Change, text: self.text_until_newline() }),
            'd' => Ok(Command::Delete(addr)),
            'p' => Ok(Command::Print(addr)),
            '=' => Ok(Command::PrintAddress(addr)),
            'u' => Ok(Command::Undo),
            'U' => Ok(Command::Redo),
            'q' => Ok(Command::Quit),
            's' => {
                if self.next() != Some('/') {
                    return Err(self.error("s needs /pattern/replacement/"));
                }
                let pattern = self.regex_until('/')?;
                let mut replacement = String::new();
                loop {
                    let Some(ch) = self.next() else {
                        return Err(self.error("unclosed substitute replacement"));
                    };
                    if ch == '/' {
                        break;
                    }
                    replacement.push(ch);
                    if ch == '\\'
                        && let Some(next) = self.next()
                    {
                        replacement.push(next);
                    }
                }
                let digits = self.digits();
                let occurrence = if digits.is_empty() { None } else { digits.parse().ok() };
                self.eat('g');
                Ok(Command::Substitute { addr, pattern, replacement, occurrence })
            }
            'm' | 't' => {
                self.skip_blanks();
                let destination = self
                    .parse_simple_address()?
                    .ok_or_else(|| self.error("move/copy needs a destination address"))?;
                if ch == 'm' {
                    Ok(Command::Move { source: addr, destination })
                } else {
                    Ok(Command::Copy { source: addr, destination })
                }
            }
            'w' => {
                let rest = self.rest_of_line();
                Ok(Command::Write {
                    addr,
                    file: if rest.is_empty() { None } else { Some(rest) },
                })
            }
            'e' => {
                let rest = self.rest_of_line();
                Ok(Command::EditFile {
                    file: if rest.is_empty() { None } else { Some(rest) },
                })
            }
            'b' => {
                let rest = self.rest_of_line();
                if rest.is_empty() {
                    return Err(self.error("b needs a file name"));
                }
                Ok(Command::SetFile { file: rest })
            }
            'B' => {
                self.skip_blanks();
                let body = self.parse_single_command()?;
                Ok(Command::Buffer(Box::new(body)))
            }
            'x' | 'y' | 'g' | 'v' | 'X' | 'Y' => {
                let kind = match ch {
                    'x' => LoopKind::X,
                    'y' => LoopKind::Y,
                    'g' => LoopKind::Global,
                    'v' => LoopKind::Inverse,
                    'X' => LoopKind::FileMatch,
                    _ => LoopKind::FileInverse,
                };
                self.skip_blanks();
                let delimiter = match self.peek() {
                    Some('/') => '/',
                    Some('?') => '?',
                    _ => return Err(self.error("structural command needs /regex/")),
                };
                self.next();
                let pattern = self.regex_until(delimiter)?;
                self.skip_blanks();
                let body = self.parse_single_command()?;
                Ok(Command::Loop { kind, pattern, body: Box::new(body) })
            }
            other => Err(self.error(format!("unknown command '{other}'"))),
        }
    }

    fn parse_single_command(&mut self) -> Result<Command, CmdError> {
        if self.peek() == Some('{') {
            self.next();
            let body = self.parse_list(true)?;
            return Ok(Command::Group { addr: None, body });
        }
        let addr = self.parse_address()?;
        self.skip_blanks();
        self.parse_command(addr)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_run_a_simple_append() {
        let mut state = SamState::new();
        state.open(Some("x".to_owned()), "one\ntwo\n");
        state.run("1aXYZ\\n").unwrap();
        assert_eq!(state.text(), "one\nXYZ\ntwo\n");
    }
}
