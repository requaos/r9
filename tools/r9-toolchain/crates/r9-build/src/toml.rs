//! Minimal TOML parser sufficient for Cargo manifests.
//!
//! Supports tables, arrays of tables, dotted/quoted keys, basic and literal
//! strings (single- and multi-line), integers, floats, booleans, arrays and
//! inline tables.  No dates, no external dependencies.

use std::collections::BTreeMap;
use std::fmt;

pub type Table = BTreeMap<String, Value>;

#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    String(String),
    Bool(bool),
    Integer(i64),
    Float(String),
    Array(Vec<Value>),
    Table(Table),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            Value::Integer(i) => Some(*i),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(a) => Some(a),
            _ => None,
        }
    }

    pub fn as_table(&self) -> Option<&Table> {
        match self {
            Value::Table(t) => Some(t),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TomlError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl fmt::Display for TomlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "TOML error at {}:{}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for TomlError {}

pub fn parse(src: &str) -> Result<Table, TomlError> {
    let mut parser = Parser { src, bytes: src.as_bytes(), pos: 0 };
    parser.parse_document()
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
}

impl<'a> Parser<'a> {
    fn line_col(&self) -> (usize, usize) {
        let mut line = 1usize;
        let mut col = 1usize;
        for &b in &self.bytes[..self.pos.min(self.bytes.len())] {
            if b == b'\n' {
                line += 1;
                col = 1;
            } else {
                col += 1;
            }
        }
        (line, col)
    }

    fn error(&self, message: impl Into<String>) -> TomlError {
        let (line, column) = self.line_col();
        TomlError { line, column, message: message.into() }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn peek_at(&self, offset: usize) -> Option<u8> {
        self.bytes.get(self.pos + offset).copied()
    }

    fn bump(&mut self) -> Option<u8> {
        let b = self.peek()?;
        self.pos += 1;
        Some(b)
    }

    fn skip_comment(&mut self) {
        if self.peek() == Some(b'#') {
            while let Some(b) = self.peek() {
                if b == b'\n' {
                    break;
                }
                self.pos += 1;
            }
        }
    }

    fn skip_inline_ws(&mut self) {
        while matches!(self.peek(), Some(b' ' | b'\t' | b'\r')) {
            self.pos += 1;
        }
    }

    fn skip_ws_comments_newlines(&mut self) {
        loop {
            while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                self.pos += 1;
            }
            if self.peek() == Some(b'#') {
                self.skip_comment();
                continue;
            }
            break;
        }
    }

    fn parse_document(&mut self) -> Result<Table, TomlError> {
        let mut root = Table::new();
        let mut current_path: Vec<String> = Vec::new();
        loop {
            self.skip_ws_comments_newlines();
            let Some(b) = self.peek() else { break };
            if b == b'[' {
                self.pos += 1;
                let is_array = if self.peek() == Some(b'[') {
                    self.pos += 1;
                    true
                } else {
                    false
                };
                let path = self.parse_key_path()?;
                self.skip_inline_ws();
                if is_array {
                    if self.peek() != Some(b']') || self.peek_at(1) != Some(b']') {
                        return Err(self.error("expected ']]' closing array-of-tables header"));
                    }
                    self.pos += 2;
                    push_array_table(&mut root, &path).map_err(|e| self.error(e))?;
                } else {
                    if self.peek() != Some(b']') {
                        return Err(self.error("expected ']' closing table header"));
                    }
                    self.pos += 1;
                    ensure_table_path(&mut root, &path).map_err(|e| self.error(e))?;
                }
                self.skip_inline_ws();
                self.skip_comment();
                if let Some(b) = self.peek()
                    && b != b'\n'
                {
                    return Err(self.error("unexpected characters after table header"));
                }
                current_path = path;
            } else {
                let key_path = self.parse_key_path()?;
                self.skip_inline_ws();
                if self.peek() != Some(b'=') {
                    return Err(self.error("expected '=' after key"));
                }
                self.pos += 1;
                self.skip_inline_ws();
                let value = self.parse_value()?;
                let table =
                    lookup_table_path_mut(&mut root, &current_path).map_err(|e| self.error(e))?;
                insert_dotted(table, &key_path, value).map_err(|e| self.error(e))?;
                self.skip_inline_ws();
                self.skip_comment();
                if let Some(b) = self.peek()
                    && b != b'\n'
                {
                    return Err(self.error("unexpected characters after value"));
                }
            }
        }
        Ok(root)
    }

    fn parse_key_path(&mut self) -> Result<Vec<String>, TomlError> {
        let mut segments = Vec::new();
        loop {
            self.skip_inline_ws();
            let segment = self.parse_key_segment()?;
            segments.push(segment);
            self.skip_inline_ws();
            if self.peek() == Some(b'.') {
                self.pos += 1;
                continue;
            }
            break;
        }
        Ok(segments)
    }

    fn parse_key_segment(&mut self) -> Result<String, TomlError> {
        match self.peek() {
            Some(b'"') => self.parse_basic_string(),
            Some(b'\'') => self.parse_literal_string(),
            Some(b) if is_bare_key_byte(b) => {
                let start = self.pos;
                while let Some(b) = self.peek() {
                    if is_bare_key_byte(b) {
                        self.pos += 1;
                    } else {
                        break;
                    }
                }
                Ok(self.src[start..self.pos].to_string())
            }
            _ => Err(self.error("expected a key")),
        }
    }

    fn parse_value(&mut self) -> Result<Value, TomlError> {
        match self.peek() {
            Some(b'"') => Ok(Value::String(self.parse_basic_string()?)),
            Some(b'\'') => Ok(Value::String(self.parse_literal_string()?)),
            Some(b'[') => self.parse_array(),
            Some(b'{') => self.parse_inline_table(),
            Some(_) => self.parse_scalar(),
            None => Err(self.error("expected a value")),
        }
    }

    fn parse_scalar(&mut self) -> Result<Value, TomlError> {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n' | b',' | b']' | b'}' | b'#') {
                break;
            }
            self.pos += 1;
        }
        let raw = &self.src[start..self.pos];
        if raw.is_empty() {
            return Err(self.error("expected a value"));
        }
        if raw == "true" {
            return Ok(Value::Bool(true));
        }
        if raw == "false" {
            return Ok(Value::Bool(false));
        }
        let cleaned: String = raw.chars().filter(|&c| c != '_').collect();
        if let Some(hex) = cleaned.strip_prefix("0x") {
            return i64::from_str_radix(hex, 16)
                .map(Value::Integer)
                .map_err(|_| self.error(format!("invalid integer {raw:?}")));
        }
        if let Some(oct) = cleaned.strip_prefix("0o") {
            return i64::from_str_radix(oct, 8)
                .map(Value::Integer)
                .map_err(|_| self.error(format!("invalid integer {raw:?}")));
        }
        if let Some(bin) = cleaned.strip_prefix("0b") {
            return i64::from_str_radix(bin, 2)
                .map(Value::Integer)
                .map_err(|_| self.error(format!("invalid integer {raw:?}")));
        }
        if let Ok(int) = cleaned.parse::<i64>() {
            return Ok(Value::Integer(int));
        }
        if (cleaned.contains('.') || cleaned.contains('e') || cleaned.contains('E'))
            && cleaned.parse::<f64>().is_ok()
        {
            return Ok(Value::Float(raw.to_string()));
        }
        Err(self.error(format!("unsupported or invalid value {raw:?}")))
    }

    fn parse_basic_string(&mut self) -> Result<String, TomlError> {
        if self.peek_at(1) == Some(b'"') && self.peek_at(2) == Some(b'"') {
            self.pos += 3;
            return self.parse_multiline_string(b'"');
        }
        self.pos += 1;
        let mut out = String::new();
        loop {
            let Some(b) = self.bump() else {
                return Err(self.error("unterminated string"));
            };
            match b {
                b'"' => break,
                b'\n' => return Err(self.error("newline in basic string")),
                b'\\' => self.parse_escape(&mut out)?,
                _ => {
                    let start = self.pos - 1;
                    let width = utf8_width(b);
                    if width > 1 {
                        self.pos = start + width;
                        if self.pos > self.bytes.len() {
                            return Err(self.error("invalid UTF-8 in string"));
                        }
                        out.push_str(&self.src[start..self.pos]);
                    } else {
                        out.push(b as char);
                    }
                }
            }
        }
        Ok(out)
    }

    fn parse_multiline_string(&mut self, quote: u8) -> Result<String, TomlError> {
        if self.peek() == Some(b'\n') {
            self.pos += 1;
        } else if self.peek() == Some(b'\r') && self.peek_at(1) == Some(b'\n') {
            self.pos += 2;
        }
        let mut out = String::new();
        loop {
            if self.peek() == Some(quote)
                && self.peek_at(1) == Some(quote)
                && self.peek_at(2) == Some(quote)
            {
                self.pos += 3;
                // Up to two extra quotes belong to content.
                while self.peek() == Some(quote) {
                    out.push(quote as char);
                    self.pos += 1;
                }
                break;
            }
            let Some(b) = self.bump() else {
                return Err(self.error("unterminated multiline string"));
            };
            if b == b'\\' && quote == b'"' {
                self.parse_escape(&mut out)?;
            } else if b == b'\r' && self.peek() == Some(b'\n') {
                self.pos += 1;
                out.push('\n');
            } else if b >= 0x80 {
                let start = self.pos - 1;
                let width = utf8_width(b);
                self.pos = start + width;
                if self.pos > self.bytes.len() {
                    return Err(self.error("invalid UTF-8 in string"));
                }
                out.push_str(&self.src[start..self.pos]);
            } else {
                out.push(b as char);
            }
        }
        Ok(out)
    }

    fn parse_literal_string(&mut self) -> Result<String, TomlError> {
        if self.peek_at(1) == Some(b'\'') && self.peek_at(2) == Some(b'\'') {
            self.pos += 3;
            let mut out = String::new();
            if self.peek() == Some(b'\n') {
                self.pos += 1;
            }
            loop {
                if self.peek() == Some(b'\'')
                    && self.peek_at(1) == Some(b'\'')
                    && self.peek_at(2) == Some(b'\'')
                {
                    self.pos += 3;
                    break;
                }
                let Some(b) = self.bump() else {
                    return Err(self.error("unterminated multiline literal string"));
                };
                if b >= 0x80 {
                    let start = self.pos - 1;
                    let width = utf8_width(b);
                    self.pos = start + width;
                    if self.pos > self.bytes.len() {
                        return Err(self.error("invalid UTF-8 in string"));
                    }
                    out.push_str(&self.src[start..self.pos]);
                } else {
                    out.push(b as char);
                }
            }
            return Ok(out);
        }
        self.pos += 1;
        let start = self.pos;
        loop {
            let Some(b) = self.bump() else {
                return Err(self.error("unterminated literal string"));
            };
            if b == b'\'' {
                return Ok(self.src[start..self.pos - 1].to_string());
            }
            if b == b'\n' {
                return Err(self.error("newline in literal string"));
            }
        }
    }

    fn parse_escape(&mut self, out: &mut String) -> Result<(), TomlError> {
        let Some(b) = self.bump() else {
            return Err(self.error("unterminated escape"));
        };
        match b {
            b'b' => out.push('\u{0008}'),
            b't' => out.push('\t'),
            b'n' => out.push('\n'),
            b'f' => out.push('\u{000c}'),
            b'r' => out.push('\r'),
            b'"' => out.push('"'),
            b'\\' => out.push('\\'),
            b'/' => out.push('/'),
            b'u' => out.push(self.parse_unicode(4)?),
            b'U' => out.push(self.parse_unicode(8)?),
            b'\n' | b'\r' => {
                // Line-ending backslash: trim following whitespace.
                if b == b'\r' && self.peek() == Some(b'\n') {
                    self.pos += 1;
                }
                while matches!(self.peek(), Some(b' ' | b'\t' | b'\r' | b'\n')) {
                    self.pos += 1;
                }
            }
            other => return Err(self.error(format!("invalid escape \\{}", other as char))),
        }
        Ok(())
    }

    fn parse_unicode(&mut self, digits: usize) -> Result<char, TomlError> {
        let start = self.pos;
        if self.pos + digits > self.bytes.len() {
            return Err(self.error("truncated unicode escape"));
        }
        self.pos += digits;
        let raw = &self.src[start..self.pos];
        let code =
            u32::from_str_radix(raw, 16).map_err(|_| self.error("invalid unicode escape"))?;
        char::from_u32(code).ok_or_else(|| self.error("invalid unicode scalar"))
    }

    fn parse_array(&mut self) -> Result<Value, TomlError> {
        self.pos += 1;
        let mut items = Vec::new();
        loop {
            self.skip_ws_comments_newlines();
            if self.peek() == Some(b']') {
                self.pos += 1;
                break;
            }
            if self.peek().is_none() {
                return Err(self.error("unterminated array"));
            }
            let value = self.parse_value()?;
            items.push(value);
            self.skip_ws_comments_newlines();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b']') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.error("expected ',' or ']' in array")),
            }
        }
        Ok(Value::Array(items))
    }

    fn parse_inline_table(&mut self) -> Result<Value, TomlError> {
        self.pos += 1;
        let mut table = Table::new();
        loop {
            self.skip_ws_comments_newlines();
            if self.peek() == Some(b'}') {
                self.pos += 1;
                break;
            }
            if self.peek().is_none() {
                return Err(self.error("unterminated inline table"));
            }
            let key_path = self.parse_key_path()?;
            self.skip_inline_ws();
            if self.peek() != Some(b'=') {
                return Err(self.error("expected '=' in inline table"));
            }
            self.pos += 1;
            self.skip_inline_ws();
            let value = self.parse_value()?;
            insert_dotted(&mut table, &key_path, value).map_err(|e| self.error(e))?;
            self.skip_ws_comments_newlines();
            match self.peek() {
                Some(b',') => {
                    self.pos += 1;
                }
                Some(b'}') => {
                    self.pos += 1;
                    break;
                }
                _ => return Err(self.error("expected ',' or '}' in inline table")),
            }
        }
        Ok(Value::Table(table))
    }
}

fn is_bare_key_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_' || b == b'-'
}

fn utf8_width(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else if first >> 3 == 0b11110 {
        4
    } else {
        1
    }
}

fn ensure_table_path(root: &mut Table, path: &[String]) -> Result<(), String> {
    let mut table = root;
    for segment in path {
        let entry = table.entry(segment.clone()).or_insert_with(|| Value::Table(Table::new()));
        match entry {
            Value::Table(t) => table = t,
            Value::Array(items) => match items.last_mut() {
                Some(Value::Table(t)) => table = t,
                _ => return Err(format!("key {segment:?} is not a table")),
            },
            _ => return Err(format!("key {segment:?} is not a table")),
        }
    }
    Ok(())
}

fn lookup_table_path_mut<'a>(
    root: &'a mut Table,
    path: &[String],
) -> Result<&'a mut Table, String> {
    let mut table = root;
    for segment in path {
        let entry = table.get_mut(segment).ok_or_else(|| format!("missing table {segment:?}"))?;
        match entry {
            Value::Table(t) => table = t,
            Value::Array(items) => match items.last_mut() {
                Some(Value::Table(t)) => table = t,
                _ => return Err(format!("key {segment:?} is not a table")),
            },
            _ => return Err(format!("key {segment:?} is not a table")),
        }
    }
    Ok(table)
}

fn push_array_table(root: &mut Table, path: &[String]) -> Result<(), String> {
    if path.is_empty() {
        return Err("empty array-of-tables key".into());
    }
    let mut table = root;
    for segment in &path[..path.len() - 1] {
        let entry = table.entry(segment.clone()).or_insert_with(|| Value::Table(Table::new()));
        match entry {
            Value::Table(t) => table = t,
            Value::Array(items) => match items.last_mut() {
                Some(Value::Table(t)) => table = t,
                _ => return Err(format!("key {segment:?} is not a table")),
            },
            _ => return Err(format!("key {segment:?} is not a table")),
        }
    }
    let last = path[path.len() - 1].clone();
    let entry = table.entry(last).or_insert_with(|| Value::Array(Vec::new()));
    match entry {
        Value::Array(items) => {
            items.push(Value::Table(Table::new()));
            Ok(())
        }
        _ => Err(format!("key {:?} is not an array of tables", path[path.len() - 1])),
    }
}

fn insert_dotted(table: &mut Table, path: &[String], value: Value) -> Result<(), String> {
    if path.is_empty() {
        return Err("empty key".into());
    }
    let mut current = table;
    for segment in &path[..path.len() - 1] {
        let entry = current.entry(segment.clone()).or_insert_with(|| Value::Table(Table::new()));
        match entry {
            Value::Table(t) => current = t,
            _ => return Err(format!("key {segment:?} is not a table")),
        }
    }
    let last = path[path.len() - 1].clone();
    if current.contains_key(&last) {
        return Err(format!("duplicate key {last:?}"));
    }
    current.insert(last, value);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_tables_inline_and_arrays() {
        let doc = r#"
# comment
[package]
name = "demo"
version = "0.1.0"
edition = "2024"
publish = false

[lib]
proc-macro = true

[dependencies]
foo = { path = "../foo", features = ["a", "b"] }
bar = "1.2"
"#;
        let root = parse(doc).unwrap();
        let pkg = root["package"].as_table().unwrap();
        assert_eq!(pkg["name"].as_str(), Some("demo"));
        assert_eq!(pkg["publish"].as_bool(), Some(false));
        let deps = root["dependencies"].as_table().unwrap();
        let foo = deps["foo"].as_table().unwrap();
        assert_eq!(foo["path"].as_str(), Some("../foo"));
        assert_eq!(
            foo["features"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect::<Vec<_>>(),
            vec!["a", "b"]
        );
    }

    #[test]
    fn parses_quoted_keys_and_array_of_tables() {
        let doc = r#"
[[bin]]
name = "one"
path = "src/one.rs"

[[bin]]
name = "two"

[target.'cfg(unix)'.dependencies]
libc = "0.2"
"#;
        let root = parse(doc).unwrap();
        let bins = root["bin"].as_array().unwrap();
        assert_eq!(bins.len(), 2);
        assert_eq!(bins[1].as_table().unwrap()["name"].as_str(), Some("two"));
        let target = root["target"].as_table().unwrap();
        let cfg = target["cfg(unix)"].as_table().unwrap();
        assert_eq!(cfg["dependencies"].as_table().unwrap()["libc"].as_str(), Some("0.2"));
    }

    #[test]
    fn parses_multiline_arrays_and_strings() {
        let doc = "members = [\n  \"a\",\n  # note\n  'b',\n]\n";
        let root = parse(doc).unwrap();
        assert_eq!(root["members"].as_array().unwrap().len(), 2);
        let doc2 = "s = \"\"\"hello\nworld\"\"\"\n";
        let root2 = parse(doc2).unwrap();
        assert_eq!(root2["s"].as_str(), Some("hello\nworld"));
    }

    #[test]
    fn rejects_duplicates_and_bad_values() {
        assert!(parse("a = 1\na = 2\n").is_err());
        assert!(parse("a = nope\n").is_err());
        assert!(parse("[a\n").is_err());
    }
}
