//! Minimal, dependency-free TOML parser and serializer for `starship.toml`.
//!
//! The parser covers the TOML subset Starship configurations use: tables,
//! dotted keys, inline tables, arrays, comments, basic/literal/multiline
//! strings, integers, floats, and booleans.  The configuration is kept as a
//! generic [`Value`] tree so unknown keys survive a round trip and can be
//! reported by `print-config`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

/// A TOML value.
#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    String(String),
    Integer(i64),
    Float(f64),
    Bool(bool),
    Array(Vec<Value>),
    Table(BTreeMap<String, Value>),
}

impl Value {
    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(text) => Some(text),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        match self {
            Value::Integer(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(value) => Some(*value),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[Value]> {
        match self {
            Value::Array(values) => Some(values),
            _ => None,
        }
    }

    pub fn as_table(&self) -> Option<&BTreeMap<String, Value>> {
        match self {
            Value::Table(table) => Some(table),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.as_table()?.get(key)
    }

    pub fn get_path(&self, path: &[&str]) -> Option<&Value> {
        let mut value = self;
        for key in path {
            value = value.get(key)?;
        }
        Some(value)
    }
}

/// A TOML syntax error with a source position.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TomlError {
    pub line: usize,
    pub column: usize,
    pub message: String,
}

impl fmt::Display for TomlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "line {}, column {}: {}", self.line, self.column, self.message)
    }
}

impl std::error::Error for TomlError {}

/// A configuration resolution or parse failure.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigError {
    Parse {
        path: Option<String>,
        source: TomlError,
    },
    Invalid {
        path: Option<String>,
        message: String,
    },
    Read {
        path: String,
        message: String,
    },
    UnknownPreset(String),
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Parse { path: Some(path), source } => write!(f, "{path}: {source}"),
            ConfigError::Parse { path: None, source } => write!(f, "{source}"),
            ConfigError::Invalid { path: Some(path), message } => write!(f, "{path}: {message}"),
            ConfigError::Invalid { path: None, message } => write!(f, "{message}"),
            ConfigError::Read { path, message } => write!(f, "{path}: {message}"),
            ConfigError::UnknownPreset(name) => write!(f, "unknown preset `{name}`"),
        }
    }
}

impl std::error::Error for ConfigError {}

/// Parses a TOML document into its root table.
pub fn parse_toml(source: &str) -> Result<Value, TomlError> {
    let mut parser = Parser::new(source);
    parser.parse_document().map(Value::Table)
}

struct Parser {
    chars: Vec<char>,
    pos: usize,
    line: usize,
    column: usize,
}

impl Parser {
    fn new(source: &str) -> Self {
        Self { chars: source.chars().collect(), pos: 0, line: 1, column: 1 }
    }

    fn error(&self, message: impl Into<String>) -> TomlError {
        TomlError { line: self.line, column: self.column, message: message.into() }
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += 1;
        if ch == '\n' {
            self.line += 1;
            self.column = 1;
        } else {
            self.column += 1;
        }
        Some(ch)
    }

    fn starts_with(&self, text: &str) -> bool {
        let mut index = self.pos;
        for ch in text.chars() {
            if self.chars.get(index).copied() != Some(ch) {
                return false;
            }
            index += 1;
        }
        true
    }

    fn skip_spaces(&mut self) {
        while matches!(self.peek(), Some(' ' | '\t')) {
            self.bump();
        }
    }

    fn skip_comment(&mut self) {
        if self.peek() == Some('#') {
            while let Some(ch) = self.peek() {
                if ch == '\n' {
                    break;
                }
                self.bump();
            }
        }
    }

    fn skip_ws_comments_newlines(&mut self) {
        loop {
            match self.peek() {
                Some(' ' | '\t' | '\r' | '\n') => {
                    self.bump();
                }
                Some('#') => self.skip_comment(),
                _ => break,
            }
        }
    }

    fn finish_statement(&mut self) -> Result<(), TomlError> {
        self.skip_spaces();
        self.skip_comment();
        match self.peek() {
            None => Ok(()),
            Some('\n') => {
                self.bump();
                Ok(())
            }
            Some('\r') => {
                self.bump();
                if self.peek() == Some('\n') {
                    self.bump();
                }
                Ok(())
            }
            Some(ch) => Err(self.error(format!("expected end of line, found `{ch}`"))),
        }
    }

    fn parse_document(&mut self) -> Result<BTreeMap<String, Value>, TomlError> {
        let mut root = BTreeMap::new();
        let mut current: Vec<String> = Vec::new();
        let mut explicit_tables: BTreeSet<Vec<String>> = BTreeSet::new();
        loop {
            self.skip_ws_comments_newlines();
            let Some(ch) = self.peek() else { break };
            if ch == '[' {
                self.bump();
                if self.peek() == Some('[') {
                    return Err(self.error("arrays of tables are not supported"));
                }
                let path = self.parse_key_path()?;
                self.skip_spaces();
                if self.bump() != Some(']') {
                    return Err(self.error("expected `]` to close a table header"));
                }
                if let Some(last) = path.last() {
                    if last.is_empty() {
                        return Err(self.error("empty table name"));
                    }
                } else {
                    return Err(self.error("empty table name"));
                }
                if !explicit_tables.insert(path.clone()) {
                    return Err(self.error(format!("duplicate table `{}`", join_key_path(&path))));
                }
                ensure_table_path(&mut root, &path).map_err(|message| self.error(message))?;
                current = path;
                self.finish_statement()?;
                continue;
            }
            let keys = self.parse_key_path()?;
            self.skip_spaces();
            if self.bump() != Some('=') {
                return Err(self.error("expected `=` after a key"));
            }
            self.skip_spaces();
            let value = self.parse_value()?;
            let base = ensure_table_path(&mut root, &current).map_err(|message| self.error(message))?;
            insert_key_path(base, &keys, value).map_err(|message| self.error(message))?;
            self.finish_statement()?;
        }
        Ok(root)
    }

    fn parse_key_path(&mut self) -> Result<Vec<String>, TomlError> {
        let mut path = Vec::new();
        loop {
            self.skip_spaces();
            let segment = self.parse_key_segment()?;
            path.push(segment);
            self.skip_spaces();
            if self.peek() == Some('.') {
                self.bump();
                continue;
            }
            break;
        }
        Ok(path)
    }

    fn parse_key_segment(&mut self) -> Result<String, TomlError> {
        match self.peek() {
            Some('"') => self.parse_basic_string(),
            Some('\'') => self.parse_literal_string(),
            Some(ch) if is_bare_key_char(ch) => {
                let mut key = String::new();
                while let Some(ch) = self.peek() {
                    if is_bare_key_char(ch) {
                        key.push(ch);
                        self.bump();
                    } else {
                        break;
                    }
                }
                Ok(key)
            }
            Some(ch) => Err(self.error(format!("invalid key character `{ch}`"))),
            None => Err(self.error("expected a key")),
        }
    }

    fn parse_value(&mut self) -> Result<Value, TomlError> {
        self.skip_spaces();
        match self.peek() {
            Some('"') => {
                if self.starts_with("\"\"\"") {
                    self.parse_multiline_basic_string().map(Value::String)
                } else {
                    self.parse_basic_string().map(Value::String)
                }
            }
            Some('\'') => {
                if self.starts_with("'''") {
                    self.parse_multiline_literal_string().map(Value::String)
                } else {
                    self.parse_literal_string().map(Value::String)
                }
            }
            Some('[') => self.parse_array(),
            Some('{') => self.parse_inline_table(),
            Some(_) => self.parse_bare_value(),
            None => Err(self.error("expected a value")),
        }
    }

    fn parse_array(&mut self) -> Result<Value, TomlError> {
        self.bump();
        let mut values = Vec::new();
        loop {
            self.skip_ws_comments_newlines();
            match self.peek() {
                Some(']') => {
                    self.bump();
                    return Ok(Value::Array(values));
                }
                None => return Err(self.error("unterminated array")),
                _ => {}
            }
            values.push(self.parse_value()?);
            self.skip_ws_comments_newlines();
            match self.peek() {
                Some(',') => {
                    self.bump();
                }
                Some(']') => {
                    self.bump();
                    return Ok(Value::Array(values));
                }
                Some(ch) => return Err(self.error(format!("expected `,` or `]` in array, found `{ch}`"))),
                None => return Err(self.error("unterminated array")),
            }
        }
    }

    fn parse_inline_table(&mut self) -> Result<Value, TomlError> {
        self.bump();
        let mut table = BTreeMap::new();
        self.skip_spaces();
        if self.peek() == Some('}') {
            self.bump();
            return Ok(Value::Table(table));
        }
        loop {
            self.skip_spaces();
            if self.peek() == Some('\n') || self.peek() == Some('\r') {
                return Err(self.error("newline in inline table"));
            }
            let keys = self.parse_key_path()?;
            self.skip_spaces();
            if self.bump() != Some('=') {
                return Err(self.error("expected `=` in inline table"));
            }
            self.skip_spaces();
            let value = self.parse_value()?;
            insert_key_path(&mut table, &keys, value).map_err(|message| self.error(message))?;
            self.skip_spaces();
            match self.peek() {
                Some(',') => {
                    self.bump();
                    self.skip_spaces();
                    if self.peek() == Some('}') {
                        self.bump();
                        return Ok(Value::Table(table));
                    }
                }
                Some('}') => {
                    self.bump();
                    return Ok(Value::Table(table));
                }
                Some(ch) => return Err(self.error(format!("expected `,` or `}}` in inline table, found `{ch}`"))),
                None => return Err(self.error("unterminated inline table")),
            }
        }
    }

    fn parse_bare_value(&mut self) -> Result<Value, TomlError> {
        let start = self.pos;
        while let Some(ch) = self.peek() {
            if matches!(ch, ' ' | '\t' | '\r' | '\n' | '#' | ',' | ']' | '}') {
                break;
            }
            self.bump();
        }
        let token: String = self.chars[start..self.pos].iter().collect();
        if token.is_empty() {
            return Err(self.error("expected a value"));
        }
        match token.as_str() {
            "true" => return Ok(Value::Bool(true)),
            "false" => return Ok(Value::Bool(false)),
            _ => {}
        }
        if let Some(value) = parse_integer(&token) {
            return Ok(Value::Integer(value));
        }
        if token.contains('.') || token.contains('e') || token.contains('E') {
            let normalized = token.replace('_', "");
            if let Ok(value) = normalized.parse::<f64>() {
                return Ok(Value::Float(value));
            }
        }
        Err(self.error(format!("invalid value `{token}`")))
    }

    fn parse_basic_string(&mut self) -> Result<String, TomlError> {
        if self.bump() != Some('"') {
            return Err(self.error("expected `\"`"));
        }
        let mut out = String::new();
        loop {
            let Some(ch) = self.bump() else {
                return Err(self.error("unterminated string"));
            };
            match ch {
                '"' => return Ok(out),
                '\n' | '\r' => return Err(self.error("newline in string")),
                '\\' => out.push_str(&self.parse_escape(false)?),
                ch if (ch as u32) < 0x20 && ch != '\t' => {
                    return Err(self.error("control character in string"));
                }
                ch => out.push(ch),
            }
        }
    }

    fn parse_multiline_basic_string(&mut self) -> Result<String, TomlError> {
        for _ in 0..3 {
            self.bump();
        }
        if self.peek() == Some('\r') {
            self.bump();
        }
        if self.peek() == Some('\n') {
            self.bump();
        }
        let mut out = String::new();
        loop {
            if self.starts_with("\"\"\"") {
                for _ in 0..3 {
                    self.bump();
                }
                return Ok(out);
            }
            let Some(ch) = self.bump() else {
                return Err(self.error("unterminated multiline string"));
            };
            match ch {
                '\\' => out.push_str(&self.parse_escape(true)?),
                '\r' => {
                    if self.peek() == Some('\n') {
                        self.bump();
                    }
                    out.push('\n');
                }
                ch => out.push(ch),
            }
        }
    }

    fn parse_literal_string(&mut self) -> Result<String, TomlError> {
        if self.bump() != Some('\'') {
            return Err(self.error("expected `'`"));
        }
        let mut out = String::new();
        loop {
            let Some(ch) = self.bump() else {
                return Err(self.error("unterminated literal string"));
            };
            match ch {
                '\'' => return Ok(out),
                '\n' | '\r' => return Err(self.error("newline in literal string")),
                ch => out.push(ch),
            }
        }
    }

    fn parse_multiline_literal_string(&mut self) -> Result<String, TomlError> {
        for _ in 0..3 {
            self.bump();
        }
        if self.peek() == Some('\r') {
            self.bump();
        }
        if self.peek() == Some('\n') {
            self.bump();
        }
        let mut out = String::new();
        loop {
            if self.starts_with("'''") {
                for _ in 0..3 {
                    self.bump();
                }
                return Ok(out);
            }
            let Some(ch) = self.bump() else {
                return Err(self.error("unterminated multiline literal string"));
            };
            match ch {
                '\r' => {
                    if self.peek() == Some('\n') {
                        self.bump();
                    }
                    out.push('\n');
                }
                ch => out.push(ch),
            }
        }
    }

    fn parse_escape(&mut self, multiline: bool) -> Result<String, TomlError> {
        let Some(ch) = self.bump() else {
            return Err(self.error("unterminated escape"));
        };
        if multiline && matches!(ch, ' ' | '\t' | '\r' | '\n') {
            while matches!(self.peek(), Some(' ' | '\t' | '\r' | '\n')) {
                self.bump();
            }
            return Ok(String::new());
        }
        let escaped = match ch {
            'b' => '\u{8}',
            't' => '\t',
            'n' => '\n',
            'f' => '\u{c}',
            'r' => '\r',
            '"' => '"',
            '\\' => '\\',
            '/' => '/',
            'u' => {
                let value = self.parse_hex_digits(4)?;
                char::from_u32(value).ok_or_else(|| self.error("invalid unicode escape"))?
            }
            'U' => {
                let value = self.parse_hex_digits(8)?;
                char::from_u32(value).ok_or_else(|| self.error("invalid unicode escape"))?
            }
            other => return Err(self.error(format!("invalid escape `\\{other}`"))),
        };
        Ok(escaped.to_string())
    }

    fn parse_hex_digits(&mut self, count: usize) -> Result<u32, TomlError> {
        let mut digits = String::with_capacity(count);
        for _ in 0..count {
            match self.bump() {
                Some(ch) if ch.is_ascii_hexdigit() => digits.push(ch),
                _ => return Err(self.error("invalid unicode escape")),
            }
        }
        u32::from_str_radix(&digits, 16).map_err(|_| self.error("invalid unicode escape"))
    }
}

fn is_bare_key_char(ch: char) -> bool {
    ch.is_ascii_alphanumeric() || ch == '_' || ch == '-'
}

fn join_key_path(path: &[String]) -> String {
    path.iter().map(|segment| format_key(segment)).collect::<Vec<_>>().join(".")
}

fn ensure_table_path<'a>(
    root: &'a mut BTreeMap<String, Value>,
    path: &[String],
) -> Result<&'a mut BTreeMap<String, Value>, String> {
    let mut table = root;
    for segment in path {
        let entry = table.entry(segment.clone()).or_insert_with(|| Value::Table(BTreeMap::new()));
        match entry {
            Value::Table(next) => table = next,
            _ => return Err(format!("`{segment}` is not a table")),
        }
    }
    Ok(table)
}

fn insert_key_path(
    table: &mut BTreeMap<String, Value>,
    keys: &[String],
    value: Value,
) -> Result<(), String> {
    let Some((last, parents)) = keys.split_last() else {
        return Err("empty key".into());
    };
    let target = ensure_table_path(table, parents)?;
    if target.contains_key(last) {
        return Err(format!("duplicate key `{last}`"));
    }
    target.insert(last.clone(), value);
    Ok(())
}

fn parse_integer(token: &str) -> Option<i64> {
    if token.is_empty() || token.starts_with('_') || token.ends_with('_') || token.contains("__") {
        return None;
    }
    let clean = token.replace('_', "");
    let (negative, body) = if let Some(rest) = clean.strip_prefix('-') {
        (true, rest)
    } else if let Some(rest) = clean.strip_prefix('+') {
        (false, rest)
    } else {
        (false, clean.as_str())
    };
    let (radix, digits) = if let Some(rest) = body.strip_prefix("0x") {
        (16, rest)
    } else if let Some(rest) = body.strip_prefix("0o") {
        (8, rest)
    } else if let Some(rest) = body.strip_prefix("0b") {
        (2, rest)
    } else {
        (10, body)
    };
    if digits.is_empty() || !digits.chars().all(|ch| ch.is_digit(radix)) {
        return None;
    }
    if radix == 10 && digits.len() > 1 && digits.starts_with('0') {
        return None;
    }
    let value = i128::from_str_radix(digits, radix).ok()?;
    let value = if negative { -value } else { value };
    i64::try_from(value).ok()
}

/// A `starship.toml` configuration backed by a generic table tree.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct StarshipConfig {
    root: BTreeMap<String, Value>,
}

impl StarshipConfig {
    pub fn from_value(value: Value) -> Result<Self, String> {
        match value {
            Value::Table(root) => Ok(Self { root }),
            _ => Err("configuration root must be a table".into()),
        }
    }

    pub fn from_toml(source: &str) -> Result<Self, TomlError> {
        let value = parse_toml(source)?;
        match value {
            Value::Table(root) => Ok(Self { root }),
            _ => Err(TomlError { line: 1, column: 1, message: "root must be a table".into() }),
        }
    }

    pub fn root(&self) -> &BTreeMap<String, Value> {
        &self.root
    }

    pub fn into_value(self) -> Value {
        Value::Table(self.root)
    }

    pub fn to_value(&self) -> Value {
        Value::Table(self.root.clone())
    }

    pub fn to_toml_string(&self) -> String {
        let mut out = String::new();
        serialize_table(&self.root, &[], &mut out);
        out
    }

    pub fn merge_table(&mut self, overlay: &BTreeMap<String, Value>) {
        merge_tables(&mut self.root, overlay);
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        self.root.get(key)
    }

    pub fn get_path(&self, path: &[&str]) -> Option<&Value> {
        let (first, rest) = path.split_first()?;
        let mut value = self.root.get(*first)?;
        for key in rest {
            value = value.get(key)?;
        }
        Some(value)
    }

    pub fn get_any(&self, keys: &[&str]) -> Option<&Value> {
        keys.iter().find_map(|key| self.root.get(*key))
    }

    pub fn table(&self, key: &str) -> Option<&BTreeMap<String, Value>> {
        self.root.get(key).and_then(Value::as_table)
    }

    pub fn table_any(&self, keys: &[&str]) -> Option<&BTreeMap<String, Value>> {
        keys.iter().find_map(|key| self.root.get(*key).and_then(Value::as_table))
    }

    pub fn format(&self) -> Option<&str> {
        self.get_any(&["format"]).and_then(Value::as_str)
    }

    pub fn right_format(&self) -> Option<&str> {
        self.get_any(&["right_format", "rightFormat"]).and_then(Value::as_str)
    }

    pub fn add_newline(&self) -> bool {
        self.get_any(&["add_newline", "addNewline"]).and_then(Value::as_bool).unwrap_or(true)
    }

    pub fn command_timeout(&self) -> u64 {
        self.get_any(&["command_timeout", "commandTimeout"])
            .and_then(Value::as_i64)
            .filter(|value| *value > 0)
            .map(|value| value as u64)
            .unwrap_or(500)
    }

    pub fn palette(&self) -> Option<&str> {
        self.get_any(&["palette"]).and_then(Value::as_str)
    }

    pub fn palettes(&self) -> Option<&BTreeMap<String, Value>> {
        self.table("palettes")
    }

    pub fn palette_colors(&self, name: &str) -> Option<&BTreeMap<String, Value>> {
        self.palettes()?.get(name)?.as_table()
    }

    pub fn preset(&self) -> Option<&str> {
        self.get("preset").and_then(Value::as_str)
    }
}

fn merge_tables(base: &mut BTreeMap<String, Value>, overlay: &BTreeMap<String, Value>) {
    for (key, value) in overlay {
        match (base.get_mut(key), value) {
            (Some(Value::Table(base_table)), Value::Table(overlay_table)) => {
                merge_tables(base_table, overlay_table);
            }
            _ => {
                base.insert(key.clone(), value.clone());
            }
        }
    }
}

/// Parses TOML text and applies its optional top-level `preset` overlay.
pub fn config_from_text(
    source: &str,
    path: Option<&str>,
) -> Result<(StarshipConfig, Option<String>), ConfigError> {
    let value = parse_toml(source).map_err(|source| ConfigError::Parse {
        path: path.map(str::to_owned),
        source,
    })?;
    let mut table = match value {
        Value::Table(table) => table,
        _ => {
            return Err(ConfigError::Invalid {
                path: path.map(str::to_owned),
                message: "config root must be a table".into(),
            });
        }
    };
    let preset = match table.remove("preset") {
        Some(Value::String(name)) => Some(name),
        Some(_) => {
            return Err(ConfigError::Invalid {
                path: path.map(str::to_owned),
                message: "preset must be a string".into(),
            });
        }
        None => None,
    };
    let mut config = match &preset {
        Some(name) => crate::presets::preset_config(name)
            .ok_or_else(|| ConfigError::UnknownPreset(name.clone()))?,
        None => StarshipConfig::default(),
    };
    config.merge_table(&table);
    Ok((config, preset))
}

// ---------------------------------------------------------------------------
// serializer
// ---------------------------------------------------------------------------

fn format_key(key: &str) -> String {
    if !key.is_empty() && key.chars().all(is_bare_key_char) {
        key.to_string()
    } else {
        format_basic_string(key)
    }
}

fn format_basic_string(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            ch if (ch as u32) < 0x20 || ch == '\u{7f}' => {
                out.push_str(&format!("\\u{:04X}", ch as u32));
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}

fn format_float(value: f64) -> String {
    if value.is_nan() {
        return "nan".into();
    }
    if value.is_infinite() {
        return if value.is_sign_negative() { "-inf".into() } else { "inf".into() };
    }
    let mut text = format!("{value}");
    if !text.contains('.') && !text.contains('e') && !text.contains('E') {
        text.push_str(".0");
    }
    text
}

fn format_value(value: &Value) -> String {
    match value {
        Value::String(text) => format_basic_string(text),
        Value::Integer(value) => value.to_string(),
        Value::Float(value) => format_float(*value),
        Value::Bool(value) => value.to_string(),
        Value::Array(values) => {
            let items: Vec<String> = values.iter().map(format_value).collect();
            format!("[{}]", items.join(", "))
        }
        Value::Table(table) => format_inline_table(table),
    }
}

fn format_inline_table(table: &BTreeMap<String, Value>) -> String {
    let items: Vec<String> =
        table.iter().map(|(key, value)| format!("{} = {}", format_key(key), format_value(value))).collect();
    format!("{{ {} }}", items.join(", "))
}

fn serialize_table(table: &BTreeMap<String, Value>, path: &[String], out: &mut String) {
    let mut scalars = Vec::new();
    let mut tables = Vec::new();
    for (key, value) in table {
        match value {
            Value::Table(sub) => tables.push((key, sub)),
            _ => scalars.push((key, value)),
        }
    }
    for (key, value) in scalars {
        out.push_str(&format_key(key));
        out.push_str(" = ");
        out.push_str(&format_value(value));
        out.push('\n');
    }
    for (key, sub) in tables {
        if !out.is_empty() && !out.ends_with("\n\n") {
            out.push('\n');
        }
        let mut next_path = path.to_vec();
        next_path.push(key.clone());
        out.push('[');
        for (index, segment) in next_path.iter().enumerate() {
            if index > 0 {
                out.push('.');
            }
            out.push_str(&format_key(segment));
        }
        out.push_str("]\n");
        serialize_table(sub, &next_path, out);
    }
}

// ---------------------------------------------------------------------------
// configuration environment seam and resolution
// ---------------------------------------------------------------------------

/// Metadata used for daemon hot reload (`mtime` and size fingerprint).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileMeta {
    pub mtime_secs: i64,
    pub mtime_nanos: u32,
    pub size: u64,
}

/// The filesystem/environment seam used for config resolution and hot reload.
pub trait ConfigEnv {
    fn env(&self, key: &str) -> Option<String>;
    fn read_file(&self, path: &str) -> Option<String>;
    fn file_meta(&self, path: &str) -> Option<FileMeta> {
        self.read_file(path).map(|text| FileMeta {
            mtime_secs: 0,
            mtime_nanos: 0,
            size: text.len() as u64,
        })
    }
}

/// The real host/r9 configuration environment.
#[derive(Clone, Debug, Default)]
pub struct StdConfigEnv;

impl ConfigEnv for StdConfigEnv {
    fn env(&self, key: &str) -> Option<String> {
        std::env::var(key)
            .ok()
            .or_else(|| std::fs::read_to_string(format!("/env/{key}")).ok())
            .map(|value| value.trim_end_matches('\0').to_owned())
    }

    fn read_file(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn file_meta(&self, path: &str) -> Option<FileMeta> {
        let meta = std::fs::metadata(path).ok()?;
        let modified = meta.modified().ok();
        let (mtime_secs, mtime_nanos) = match modified {
            Some(time) => match time.duration_since(std::time::UNIX_EPOCH) {
                Ok(duration) => (duration.as_secs() as i64, duration.subsec_nanos()),
                Err(error) => {
                    let duration = error.duration();
                    (-(duration.as_secs() as i64), duration.subsec_nanos())
                }
            },
            None => (0, 0),
        };
        Some(FileMeta { mtime_secs, mtime_nanos, size: meta.len() })
    }
}

/// Where the effective configuration came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConfigOrigin {
    CliFlag(String),
    EnvVar(String),
    UserFile(String),
    SystemFile(String),
    Builtin(String),
}

impl fmt::Display for ConfigOrigin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigOrigin::CliFlag(path) => write!(f, "cli:{path}"),
            ConfigOrigin::EnvVar(path) => write!(f, "env:{path}"),
            ConfigOrigin::UserFile(path) => write!(f, "user:{path}"),
            ConfigOrigin::SystemFile(path) => write!(f, "system:{path}"),
            ConfigOrigin::Builtin(name) => write!(f, "builtin:{name}"),
        }
    }
}

/// A config together with its origin and preset overlay.
#[derive(Clone, Debug, PartialEq)]
pub struct LoadedConfig {
    pub config: StarshipConfig,
    pub origin: ConfigOrigin,
    pub preset: Option<String>,
}

impl LoadedConfig {
    pub fn path(&self) -> Option<&str> {
        match &self.origin {
            ConfigOrigin::CliFlag(path)
            | ConfigOrigin::EnvVar(path)
            | ConfigOrigin::UserFile(path)
            | ConfigOrigin::SystemFile(path) => Some(path),
            ConfigOrigin::Builtin(_) => None,
        }
    }
}

/// Resolves the effective config: CLI `--config`, `$STARSHIP_CONFIG`,
/// `$home/lib/starship.toml`, `$home/.config/starship.toml`,
/// `/cfg/r9/current/svc/starship.toml`, then the colorterm-selected preset.
pub fn resolve_config<E: ConfigEnv + ?Sized>(
    cli_path: Option<&str>,
    env: &E,
) -> Result<LoadedConfig, ConfigError> {
    if let Some(path) = cli_path {
        let source = env.read_file(path).ok_or_else(|| ConfigError::Read {
            path: path.to_owned(),
            message: "cannot read config file".into(),
        })?;
        return load_source(&source, ConfigOrigin::CliFlag(path.to_owned()), Some(path));
    }
    if let Some(path) = env.env("STARSHIP_CONFIG").filter(|value| !value.is_empty())
        && let Some(source) = env.read_file(&path)
    {
        return load_source(&source, ConfigOrigin::EnvVar(path.clone()), Some(&path));
    }
    if let Some(home) = env.env("home").or_else(|| env.env("HOME")).filter(|value| !value.is_empty()) {
        let base = home.trim_end_matches('/');
        let candidates = [format!("{base}/lib/starship.toml"), format!("{base}/.config/starship.toml")];
        for path in candidates {
            if let Some(source) = env.read_file(&path) {
                return load_source(&source, ConfigOrigin::UserFile(path.clone()), Some(&path));
            }
        }
    }
    let system = "/cfg/r9/current/svc/starship.toml".to_owned();
    if let Some(source) = env.read_file(&system) {
        return load_source(&source, ConfigOrigin::SystemFile(system.clone()), Some(&system));
    }
    let preset = crate::presets::default_preset_for_colorterm(env.env("COLORTERM").as_deref());
    let config = crate::presets::preset_config(preset).unwrap_or_default();
    Ok(LoadedConfig {
        config,
        origin: ConfigOrigin::Builtin(preset.to_owned()),
        preset: Some(preset.to_owned()),
    })
}

fn load_source(source: &str, origin: ConfigOrigin, path: Option<&str>) -> Result<LoadedConfig, ConfigError> {
    let (config, preset) = config_from_text(source, path)?;
    Ok(LoadedConfig { config, origin, preset })
}

// ---------------------------------------------------------------------------
// tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    fn sample_toml() -> &'static str {
        r##"
# A representative Starship configuration
format = "[$directory]($style)$character"
right_format = "$time"
add_newline = false
command_timeout = 750
palette = "tokyo-night"

[palettes.tokyo-night]
blue = "#7aa2f7"
purple = "#bb9af7"

[directory]
truncation_length = 4
truncation_symbol = "…/"
read_only = true
substitutions = { "Projects" = "proj", "Documents" = "docs" }

[git_branch]
symbol = "git:"
truncation_length = 16
disabled = false

[git_branch.nested]
inline = { a = 1, b = [true, false, 42] }

[character]
success_symbol = "[❯](bold fg:#7aa2f7) "
error_symbol = "[❯](bold fg:red) "
description = "line\nwith\tescape \" and \\ and \u263A"

[env_var.R9_TEST]
variable = "R9_TEST"
symbol = "!"
style = "bold green"

[custom.hello]
command = "echo hi"
when = "true"
format = "[$symbol($output)]($style)"
"##
    }

    #[test]
    fn parses_tables_dotted_keys_arrays_comments_and_strings() {
        let config = StarshipConfig::from_toml(sample_toml()).unwrap();
        assert_eq!(config.format(), Some("[$directory]($style)$character"));
        assert_eq!(config.right_format(), Some("$time"));
        assert!(!config.add_newline());
        assert_eq!(config.command_timeout(), 750);
        assert_eq!(config.palette(), Some("tokyo-night"));
        assert_eq!(
            config.palette_colors("tokyo-night").unwrap().get("blue").and_then(Value::as_str),
            Some("#7aa2f7")
        );
        let dir = config.table("directory").unwrap();
        assert_eq!(dir.get("truncation_length").and_then(Value::as_i64), Some(4));
        assert_eq!(dir.get("read_only").and_then(Value::as_bool), Some(true));
        assert_eq!(
            dir.get("substitutions").unwrap().get("Projects").and_then(Value::as_str),
            Some("proj")
        );
        let git = config.table("git_branch").unwrap();
        assert_eq!(git.get("symbol").and_then(Value::as_str), Some("git:"));
        let nested = git.get("nested").unwrap();
        assert_eq!(nested.get("inline").unwrap().get("a").and_then(Value::as_i64), Some(1));
        assert_eq!(
            nested.get("inline").unwrap().get("b").and_then(Value::as_array).unwrap().len(),
            3
        );
        let character = config.table("character").unwrap();
        assert_eq!(
            character.get("description").and_then(Value::as_str),
            Some("line\nwith\tescape \" and \\ and ☺")
        );
        assert!(config.table("env_var").unwrap().contains_key("R9_TEST"));
        assert!(config.table("custom").unwrap().contains_key("hello"));
    }

    #[test]
    fn parses_dotted_keys_and_literal_and_multiline_strings() {
        let config = StarshipConfig::from_toml(
            r#"
a.b.c = 1
character.success_symbol = "[>](bold)" # dotted key into a module table
literal = 'C:\path\no\escapes'
multi = """
line one
line "two" \
continued"""
ml_literal = '''
raw \ text
'''
hex = 0xff
oct = 0o17
bin = 0b1010
neg = -42
under = 1_000
"#,
        )
        .unwrap();
        assert_eq!(config.get_path(&["a", "b", "c"]), Some(&Value::Integer(1)));
        assert_eq!(
            config.table("character").unwrap().get("success_symbol").and_then(Value::as_str),
            Some("[>](bold)")
        );
        assert_eq!(config.get("literal").and_then(Value::as_str), Some(r"C:\path\no\escapes"));
        assert_eq!(config.get("multi").and_then(Value::as_str), Some("line one\nline \"two\" continued"));
        assert_eq!(config.get("ml_literal").and_then(Value::as_str), Some("raw \\ text\n"));
        assert_eq!(config.get("hex").and_then(Value::as_i64), Some(255));
        assert_eq!(config.get("oct").and_then(Value::as_i64), Some(15));
        assert_eq!(config.get("bin").and_then(Value::as_i64), Some(10));
        assert_eq!(config.get("neg").and_then(Value::as_i64), Some(-42));
        assert_eq!(config.get("under").and_then(Value::as_i64), Some(1000));
    }

    #[test]
    fn malformed_documents_report_structured_errors() {
        let error = parse_toml("format = \"unterminated").unwrap_err();
        assert_eq!(error.line, 1);
        assert!(error.message.contains("unterminated"), "{error}");
        let error = parse_toml("[directory\ntruncation_length = 2").unwrap_err();
        assert!(error.message.contains("expected `]`"), "{error}");
        let error = parse_toml("a = 1\na = 2").unwrap_err();
        assert!(error.message.contains("duplicate key"), "{error}");
        let error = parse_toml("[a]\n[a]").unwrap_err();
        assert!(error.message.contains("duplicate table"), "{error}");
        let error = parse_toml("a = @bad").unwrap_err();
        assert!(error.message.contains("invalid value"), "{error}");
        let error = parse_toml("a = \"\\q\"").unwrap_err();
        assert!(error.message.contains("invalid escape"), "{error}");
    }

    #[test]
    fn serialization_round_trips_and_preserves_unknown_keys() {
        let config = StarshipConfig::from_toml(sample_toml()).unwrap();
        let text = config.to_toml_string();
        let reparsed = StarshipConfig::from_toml(&text).unwrap();
        assert_eq!(config, reparsed);
        assert!(text.contains("[palettes.tokyo-night]"));
        assert!(text.contains("[character]"));
        assert!(text.contains("success_symbol = \"[❯](bold fg:#7aa2f7) \""));
        // Unknown keys survive.
        let touched = StarshipConfig::from_toml("[future_module]\nunknown_key = [1, 2, 3]\n").unwrap();
        let round = StarshipConfig::from_toml(&touched.to_toml_string()).unwrap();
        assert_eq!(touched, round);
        assert!(round.table("future_module").unwrap().contains_key("unknown_key"));
    }

    #[test]
    fn camel_case_aliases_are_accepted_by_typed_accessors() {
        let config = StarshipConfig::from_toml(
            "rightFormat = \"$time\"\naddNewline = false\ncommandTimeout = 900\n",
        )
        .unwrap();
        assert_eq!(config.right_format(), Some("$time"));
        assert!(!config.add_newline());
        assert_eq!(config.command_timeout(), 900);
        // Defaults for missing keys.
        let empty = StarshipConfig::default();
        assert_eq!(empty.format(), None);
        assert!(empty.add_newline());
        assert_eq!(empty.command_timeout(), 500);
    }

    #[test]
    fn preset_overlay_merges_into_config() {
        let (config, preset) = config_from_text(
            "preset = \"tokyo-night\"\n[directory]\ntruncation_length = 9\n",
            None,
        )
        .unwrap();
        assert_eq!(preset.as_deref(), Some("tokyo-night"));
        assert_eq!(config.table("directory").unwrap().get("truncation_length").and_then(Value::as_i64), Some(9));
        // A key only the preset sets survives the overlay.
        assert!(config.table("character").is_some());
        assert!(config.palette().is_some());
        let error = config_from_text("preset = \"does-not-exist\"", None).unwrap_err();
        assert!(matches!(error, ConfigError::UnknownPreset(_)));
    }

    #[derive(Default)]
    struct MockConfigEnv {
        env: BTreeMap<String, String>,
        files: BTreeMap<String, String>,
        metas: RefCell<BTreeMap<String, FileMeta>>,
    }

    impl ConfigEnv for &MockConfigEnv {
        fn env(&self, key: &str) -> Option<String> {
            self.env.get(key).cloned()
        }

        fn read_file(&self, path: &str) -> Option<String> {
            self.files.get(path).cloned()
        }

        fn file_meta(&self, path: &str) -> Option<FileMeta> {
            if let Some(meta) = self.metas.borrow().get(path) {
                return Some(meta.clone());
            }
            self.files.get(path).map(|text| FileMeta {
                mtime_secs: 0,
                mtime_nanos: 0,
                size: text.len() as u64,
            })
        }
    }

    #[test]
    fn resolution_precedence_is_cli_env_user_system_builtin() {
        let mut mock = MockConfigEnv::default();
        mock.files.insert("/cli.toml".into(), "format = \"cli\"\n".into());
        mock.files.insert("/env.toml".into(), "format = \"env\"\n".into());
        mock.files.insert("/home/u/lib/starship.toml".into(), "format = \"user-lib\"\n".into());
        mock.files.insert("/home/u/.config/starship.toml".into(), "format = \"user-config\"\n".into());
        mock.files.insert("/cfg/r9/current/svc/starship.toml".into(), "format = \"system\"\n".into());
        mock.env.insert("STARSHIP_CONFIG".into(), "/env.toml".into());
        mock.env.insert("home".into(), "/home/u".into());

        let loaded = resolve_config(Some("/cli.toml"), &&mock).unwrap();
        assert_eq!(loaded.config.format(), Some("cli"));
        assert!(matches!(loaded.origin, ConfigOrigin::CliFlag(_)));

        let loaded = resolve_config(None, &&mock).unwrap();
        assert_eq!(loaded.config.format(), Some("env"));
        assert!(matches!(loaded.origin, ConfigOrigin::EnvVar(_)));

        mock.env.remove("STARSHIP_CONFIG");
        let loaded = resolve_config(None, &&mock).unwrap();
        assert_eq!(loaded.config.format(), Some("user-lib"));
        assert!(matches!(loaded.origin, ConfigOrigin::UserFile(_)));

        mock.files.remove("/home/u/lib/starship.toml");
        let loaded = resolve_config(None, &&mock).unwrap();
        assert_eq!(loaded.config.format(), Some("user-config"));
        assert!(matches!(loaded.origin, ConfigOrigin::UserFile(_)));

        mock.env.remove("home");
        let loaded = resolve_config(None, &&mock).unwrap();
        assert_eq!(loaded.config.format(), Some("system"));
        assert!(matches!(loaded.origin, ConfigOrigin::SystemFile(_)));

        mock.files.remove("/cfg/r9/current/svc/starship.toml");
        let loaded = resolve_config(None, &&mock).unwrap();
        assert!(matches!(loaded.origin, ConfigOrigin::Builtin(_)));
        assert!(loaded.config.format().is_some());
        assert_eq!(loaded.preset.as_deref(), Some("plain-text-symbols"));

        mock.env.insert("COLORTERM".into(), "truecolor".into());
        let loaded = resolve_config(None, &&mock).unwrap();
        assert_eq!(loaded.preset.as_deref(), Some("nerd-font-symbols"));
    }

    #[test]
    fn explicit_config_missing_is_an_error_but_env_missing_falls_through() {
        let mut mock = MockConfigEnv::default();
        mock.env.insert("STARSHIP_CONFIG".into(), "/missing.toml".into());
        mock.env.insert("COLORTERM".into(), "truecolor".into());
        let loaded = resolve_config(None, &&mock).unwrap();
        assert!(matches!(loaded.origin, ConfigOrigin::Builtin(_)));
        assert_eq!(loaded.preset.as_deref(), Some("nerd-font-symbols"));
        let error = resolve_config(Some("/missing.toml"), &&mock).unwrap_err();
        assert!(matches!(error, ConfigError::Read { .. }));
    }
}
