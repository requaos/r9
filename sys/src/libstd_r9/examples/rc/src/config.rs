//! `svc/rc.cfg`: the declarative configuration of the interactive shell.
//!
//! The file is a small key/value format emitted by `r9-rebuild` and read at
//! startup: `key = value` lines, `#` comments, dotted camelCase keys (the
//! Nix schema names) with snake_case aliases, booleans, integers, quoted
//! strings, `null`, and bracketed lists (`[ "a" "b" ]`).  Unknown keys are
//! ignored so newer generations do not break older shells.
//!
//! Resolution order is `$RC_CONFIG`, then
//! `/cfg/r9/current/svc/rc.cfg`, then the built-in defaults.  Host tests
//! parse bytes or an explicit path and never touch `/cfg`.

use std::fmt;
use std::path::Path;

/// `$RC_CONFIG`: the explicit configuration path.
pub const RC_CONFIG_VAR: &str = "RC_CONFIG";
/// The system configuration path emitted by `r9-rebuild`.
pub const DEFAULT_CONFIG_PATH: &str = "/cfg/r9/current/svc/rc.cfg";

/// Error codes for invalid `svc/rc.cfg` values.
pub const E_RC_CONFIG: &str = "E_RC_CONFIG";
/// `lineEditor` is not `auto`, `raw` or `cooked`.
pub const E_RC_LINE_EDITOR: &str = "E_RC_LINE_EDITOR";
/// A color role is not `#RRGGBB`.
pub const E_RC_COLOR: &str = "E_RC_COLOR";
/// A configured path is empty or malformed.
pub const E_RC_PATH: &str = "E_RC_PATH";
/// `autosuggest.sources` is empty, duplicated or has an unknown source.
pub const E_RC_SUGGEST_SOURCE: &str = "E_RC_SUGGEST_SOURCE";
/// `history.maxEntries` is outside `100..=1000000`.
pub const E_RC_HISTORY_LIMIT: &str = "E_RC_HISTORY_LIMIT";

/// One configuration error, carrying its `[E_RC_*]` invariant code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfigError {
    /// The invariant code, e.g. [`E_RC_COLOR`].
    pub code: &'static str,
    /// The offending key, dotted as written.
    pub key: String,
    /// The line number (1-based), or 0 for a file-level error.
    pub line: usize,
    /// A human-readable description.
    pub message: String,
}

impl ConfigError {
    fn new(code: &'static str, key: &str, line: usize, message: impl Into<String>) -> Self {
        Self { code, key: key.to_string(), line, message: message.into() }
    }
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.line > 0 {
            write!(f, "[{}] line {}: {}: {}", self.code, self.line, self.key, self.message)
        } else {
            write!(f, "[{}] {}: {}", self.code, self.key, self.message)
        }
    }
}

impl std::error::Error for ConfigError {}

/// A 24-bit RGB color.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Rgb {
    /// Red channel.
    pub r: u8,
    /// Green channel.
    pub g: u8,
    /// Blue channel.
    pub b: u8,
}

impl Rgb {
    /// An RGB triple.
    pub const fn new(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b }
    }

    /// Parse `#RRGGBB` (case-insensitive).
    pub fn parse_hex(text: &str) -> Option<Self> {
        let hex = text.strip_prefix('#')?;
        if hex.len() != 6 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        let byte = |at: usize| u8::from_str_radix(&hex[at..at + 2], 16).ok();
        Some(Self::new(byte(0)?, byte(2)?, byte(4)?))
    }

    /// Canonical lowercase `#rrggbb`.
    pub fn to_hex(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.r, self.g, self.b)
    }
}

/// The syntax-highlighting, suggestion and menu color roles.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ColorRole {
    /// A command found as a builtin, `fn` or `$path` executable.
    CommandValid,
    /// A command word that resolves to nothing.
    CommandInvalid,
    /// An rc keyword.
    Keyword,
    /// A `$variable`.
    Variable,
    /// A `'quoted'` string.
    String,
    /// Punctuation operators.
    Operator,
    /// Redirections and pipes.
    Redirect,
    /// A `#comment`.
    Comment,
    /// A lexer/parse error such as an unclosed quote or brace.
    Error,
    /// Ghost-text autosuggestion.
    Suggestion,
    /// Background of the selected completion-menu entry.
    MenuSelectedBg,
    /// Foreground of the selected completion-menu entry.
    MenuSelectedFg,
}

impl ColorRole {
    /// The number of roles in [`RcConfig::syntax_colors`].
    pub const COUNT: usize = 12;

    /// All roles in canonical order.
    pub const ALL: [Self; Self::COUNT] = [
        Self::CommandValid,
        Self::CommandInvalid,
        Self::Keyword,
        Self::Variable,
        Self::String,
        Self::Operator,
        Self::Redirect,
        Self::Comment,
        Self::Error,
        Self::Suggestion,
        Self::MenuSelectedBg,
        Self::MenuSelectedFg,
    ];

    /// The role's index in [`RcConfig::syntax_colors`].
    pub fn index(self) -> usize {
        match self {
            Self::CommandValid => 0,
            Self::CommandInvalid => 1,
            Self::Keyword => 2,
            Self::Variable => 3,
            Self::String => 4,
            Self::Operator => 5,
            Self::Redirect => 6,
            Self::Comment => 7,
            Self::Error => 8,
            Self::Suggestion => 9,
            Self::MenuSelectedBg => 10,
            Self::MenuSelectedFg => 11,
        }
    }

    /// The Nix/schema camelCase name.
    pub fn name(self) -> &'static str {
        match self {
            Self::CommandValid => "commandValid",
            Self::CommandInvalid => "commandInvalid",
            Self::Keyword => "keyword",
            Self::Variable => "variable",
            Self::String => "string",
            Self::Operator => "operator",
            Self::Redirect => "redirect",
            Self::Comment => "comment",
            Self::Error => "error",
            Self::Suggestion => "suggestion",
            Self::MenuSelectedBg => "menuSelectedBg",
            Self::MenuSelectedFg => "menuSelectedFg",
        }
    }

    /// Parse a role name ignoring ASCII case and underscores.
    pub fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|role| normalize_segment(name) == normalize_segment(role.name()))
    }
}

/// `lineEditor`'s accepted values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum LineEditorMode {
    /// Raw editor only on capable terminals; cooked elsewhere.
    #[default]
    Auto,
    /// Raw editor whenever a terminal and `/dev/consctl` accept it.
    Raw,
    /// Existing cooked byte-at-a-time loop.
    Cooked,
}

impl LineEditorMode {
    /// The schema spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Raw => "raw",
            Self::Cooked => "cooked",
        }
    }

    /// Parse `auto`, `raw` or `cooked` (case-insensitive).
    pub fn from_name(name: &str) -> Option<Self> {
        match name.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "raw" => Some(Self::Raw),
            "cooked" => Some(Self::Cooked),
            _ => None,
        }
    }
}

/// An autosuggestion source.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SuggestSource {
    /// Match the newest history entry with the typed prefix.
    History,
    /// Fall back to the completion common prefix.
    Completion,
}

impl SuggestSource {
    /// The schema spelling.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::History => "history",
            Self::Completion => "completion",
        }
    }

    /// Parse `history` or `completion`.
    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "history" => Some(Self::History),
            "completion" => Some(Self::Completion),
            _ => None,
        }
    }
}

/// The resolved `svc/rc.cfg`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RcConfig {
    /// `enable`: whether the interactive configuration is active.
    pub enable: bool,
    /// `lineEditor`: `auto`, `raw` or `cooked`.
    pub line_editor: LineEditorMode,
    /// `trueColor`: emit 24-bit RGB SGR instead of ANSI-16.
    pub true_color: bool,
    /// `syntaxHighlight.enable`.
    pub syntax_highlight_enable: bool,
    /// `syntaxHighlight.colors.<role>` overrides, indexed by [`ColorRole::index`].
    pub syntax_colors: [Option<Rgb>; ColorRole::COUNT],
    /// `completions.enable`.
    pub completions_enable: bool,
    /// `completions.menu`.
    pub completions_menu: bool,
    /// `completions.dirs`.
    pub completions_dirs: Vec<String>,
    /// `autosuggest.enable`.
    pub autosuggest_enable: bool,
    /// `autosuggest.sources`, in priority order.
    pub autosuggest_sources: Vec<SuggestSource>,
    /// `history.enable`.
    pub history_enable: bool,
    /// `history.path`; `None` resolves to `$home/lib/rc_history`.
    pub history_path: Option<String>,
    /// `history.maxEntries` (`100..=1000000`).
    pub history_max_entries: usize,
    /// `history.ignoreDuplicates`.
    pub history_ignore_duplicates: bool,
    /// `history.ignoreSpace`.
    pub history_ignore_space: bool,
}

impl Default for RcConfig {
    fn default() -> Self {
        Self {
            enable: true,
            line_editor: LineEditorMode::Auto,
            true_color: true,
            syntax_highlight_enable: true,
            syntax_colors: [None; ColorRole::COUNT],
            completions_enable: true,
            completions_menu: true,
            completions_dirs: vec!["/lib/rc/completions".to_string()],
            autosuggest_enable: true,
            autosuggest_sources: vec![SuggestSource::History, SuggestSource::Completion],
            history_enable: true,
            history_path: None,
            history_max_entries: 10_000,
            history_ignore_duplicates: true,
            history_ignore_space: true,
        }
    }
}

impl RcConfig {
    /// A role's configured color override, if any.
    pub fn color(&self, role: ColorRole) -> Option<Rgb> {
        self.syntax_colors[role.index()]
    }

    /// Set a role's color override.
    pub fn set_color(&mut self, role: ColorRole, color: Rgb) {
        self.syntax_colors[role.index()] = Some(color);
    }

    /// Whether `source` is enabled in `autosuggest.sources`.
    pub fn has_suggest_source(&self, source: SuggestSource) -> bool {
        self.autosuggest_sources.contains(&source)
    }

    /// Resolve `history.path`: an explicit path, else `$home/lib/rc_history`.
    pub fn resolve_history_path(&self, home: Option<&[u8]>) -> Option<String> {
        if let Some(path) = &self.history_path {
            return Some(path.clone());
        }
        let home = home?;
        if home.is_empty() {
            return None;
        }
        let home = String::from_utf8_lossy(home);
        Some(format!("{home}/lib/rc_history"))
    }

    /// Parse `svc/rc.cfg` bytes.
    pub fn from_bytes(bytes: &[u8]) -> Result<Self, ConfigError> {
        let text = std::str::from_utf8(bytes)
            .map_err(|_| ConfigError::new(E_RC_CONFIG, "rc.cfg", 0, "not UTF-8"))?;
        let mut config = Self::default();
        for (index, raw_line) in text.lines().enumerate() {
            let line = index + 1;
            let trimmed = raw_line.trim();
            if trimmed.is_empty() || trimmed.starts_with('#') {
                continue;
            }
            let (key, raw_value) = split_assignment(trimmed)
                .ok_or_else(|| ConfigError::new(E_RC_CONFIG, trimmed, line, "expected key = value"))?;
            let value_text = strip_comment(raw_value).trim();
            let key = key.trim();
            if key.is_empty() {
                return Err(ConfigError::new(E_RC_CONFIG, key, line, "empty key"));
            }
            let value = Value::parse(value_text, key, line)?;
            config.apply(key, value, line)?;
        }
        Ok(config)
    }

    /// Read a configuration file; a missing file yields the defaults.
    pub fn from_file(path: impl AsRef<Path>) -> Result<Self, ConfigError> {
        match std::fs::read(path.as_ref()) {
            Ok(bytes) => Self::from_bytes(&bytes),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(ConfigError::new(
                E_RC_CONFIG,
                &path.as_ref().to_string_lossy(),
                0,
                error.to_string(),
            )),
        }
    }

    /// Resolve `$RC_CONFIG` → `/cfg/r9/current/svc/rc.cfg` → defaults.
    pub fn load() -> Result<Self, ConfigError> {
        let path = std::env::var_os(RC_CONFIG_VAR)
            .map(|value| value.to_string_lossy().into_owned())
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| DEFAULT_CONFIG_PATH.to_string());
        Self::from_file(path)
    }

    /// Canonical deterministic `svc/rc.cfg` text for `self`.
    pub fn to_config_text(&self) -> String {
        let mut lines = Vec::new();
        lines.push(format!("autosuggest.enable = {}", self.autosuggest_enable));
        let sources: Vec<String> =
            self.autosuggest_sources.iter().map(|source| quote(source.as_str())).collect();
        lines.push(format!("autosuggest.sources = {}", format_list(&sources)));
        let dirs: Vec<String> = self.completions_dirs.iter().map(|dir| quote(dir)).collect();
        lines.push(format!("completions.dirs = {}", format_list(&dirs)));
        lines.push(format!("completions.enable = {}", self.completions_enable));
        lines.push(format!("completions.menu = {}", self.completions_menu));
        lines.push(format!("enable = {}", self.enable));
        lines.push(format!("history.enable = {}", self.history_enable));
        lines.push(format!("history.ignoreDuplicates = {}", self.history_ignore_duplicates));
        lines.push(format!("history.ignoreSpace = {}", self.history_ignore_space));
        lines.push(format!("history.maxEntries = {}", self.history_max_entries));
        lines.push(format!(
            "history.path = {}",
            self.history_path.as_deref().map(quote).unwrap_or_else(|| "null".to_string())
        ));
        lines.push(format!("lineEditor = {}", quote(self.line_editor.as_str())));
        lines.push(format!("syntaxHighlight.enable = {}", self.syntax_highlight_enable));
        for role in ColorRole::ALL {
            if let Some(color) = self.color(role) {
                lines.push(format!(
                    "syntaxHighlight.colors.{} = {}",
                    role.name(),
                    quote(&color.to_hex())
                ));
            }
        }
        lines.push(format!("trueColor = {}", self.true_color));
        let mut out = lines.join("\n");
        out.push('\n');
        out
    }

    fn apply(&mut self, key: &str, value: Value, line: usize) -> Result<(), ConfigError> {
        let normalized = normalize_key(key);
        match normalized.as_str() {
            "enable" => self.enable = value.bool(key, line)?,
            "lineeditor" => {
                let text = value.string(key, line, E_RC_LINE_EDITOR)?;
                self.line_editor = LineEditorMode::from_name(&text).ok_or_else(|| {
                    ConfigError::new(
                        E_RC_LINE_EDITOR,
                        key,
                        line,
                        "expected \"auto\", \"raw\" or \"cooked\"",
                    )
                })?;
            }
            "truecolor" => self.true_color = value.bool(key, line)?,
            "syntaxhighlight.enable" => {
                self.syntax_highlight_enable = value.bool(key, line)?
            }
            _ if normalized.starts_with("syntaxhighlight.colors.") => {
                let role_name = key.rsplit('.').next().unwrap_or("");
                let role = ColorRole::from_name(role_name).ok_or_else(|| {
                    ConfigError::new(E_RC_COLOR, key, line, format!("unknown color role {role_name:?}"))
                })?;
                match value {
                    Value::Null => self.syntax_colors[role.index()] = None,
                    Value::String(text) | Value::Bare(text) => {
                        let color = Rgb::parse_hex(&text).ok_or_else(|| {
                            ConfigError::new(
                                E_RC_COLOR,
                                key,
                                line,
                                format!("expected #RRGGBB, got {text:?}"),
                            )
                        })?;
                        self.syntax_colors[role.index()] = Some(color);
                    }
                    _ => {
                        return Err(ConfigError::new(E_RC_COLOR, key, line, "expected #RRGGBB"));
                    }
                }
            }
            "completions.enable" => self.completions_enable = value.bool(key, line)?,
            "completions.menu" => self.completions_menu = value.bool(key, line)?,
            "completions.dirs" => {
                let list = value.list(key, line, E_RC_PATH)?;
                let mut dirs = Vec::with_capacity(list.len());
                for dir in list {
                    validate_path(&dir, key, line)?;
                    dirs.push(dir);
                }
                self.completions_dirs = dirs;
            }
            "autosuggest.enable" => self.autosuggest_enable = value.bool(key, line)?,
            "autosuggest.sources" => {
                let list = value.list(key, line, E_RC_SUGGEST_SOURCE)?;
                if list.is_empty() {
                    return Err(ConfigError::new(
                        E_RC_SUGGEST_SOURCE,
                        key,
                        line,
                        "expected a non-empty subset of history and completion",
                    ));
                }
                let mut sources = Vec::with_capacity(list.len());
                for item in list {
                    let source = SuggestSource::from_name(&item).ok_or_else(|| {
                        ConfigError::new(
                            E_RC_SUGGEST_SOURCE,
                            key,
                            line,
                            format!("unknown suggestion source {item:?}"),
                        )
                    })?;
                    if sources.contains(&source) {
                        return Err(ConfigError::new(
                            E_RC_SUGGEST_SOURCE,
                            key,
                            line,
                            format!("duplicate suggestion source {item:?}"),
                        ));
                    }
                    sources.push(source);
                }
                self.autosuggest_sources = sources;
            }
            "history.enable" => self.history_enable = value.bool(key, line)?,
            "history.path" => match value {
                Value::Null => self.history_path = None,
                Value::String(text) | Value::Bare(text) => {
                    validate_path(&text, key, line)?;
                    self.history_path = Some(text);
                }
                _ => {
                    return Err(ConfigError::new(E_RC_PATH, key, line, "expected a path or null"));
                }
            },
            "history.maxentries" => {
                let number = value.int(key, line, E_RC_HISTORY_LIMIT)?;
                if !(100..=1_000_000).contains(&number) {
                    return Err(ConfigError::new(
                        E_RC_HISTORY_LIMIT,
                        key,
                        line,
                        "expected an integer in 100..=1000000",
                    ));
                }
                self.history_max_entries = usize::try_from(number).unwrap_or(10_000);
            }
            "history.ignoreduplicates" => {
                self.history_ignore_duplicates = value.bool(key, line)?
            }
            "history.ignorespace" => self.history_ignore_space = value.bool(key, line)?,
            _ => {}
        }
        Ok(())
    }
}

fn validate_path(path: &str, key: &str, line: usize) -> Result<(), ConfigError> {
    if path.is_empty() || path.contains('\0') {
        return Err(ConfigError::new(E_RC_PATH, key, line, "expected a non-empty path"));
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Value {
    Null,
    Bool(bool),
    Int(i64),
    String(String),
    Bare(String),
    List(Vec<String>),
}

impl Value {
    fn parse(raw: &str, key: &str, line: usize) -> Result<Self, ConfigError> {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(ConfigError::new(E_RC_CONFIG, key, line, "missing value"));
        }
        if let Some(rest) = raw.strip_prefix('[') {
            let inner = rest.strip_suffix(']').ok_or_else(|| {
                ConfigError::new(E_RC_CONFIG, key, line, "unterminated list")
            })?;
            return Ok(Self::List(parse_list_items(inner, key, line)?));
        }
        if raw.starts_with('"') || raw.starts_with('\'') {
            let (text, consumed) = parse_quoted(raw, key, line)?;
            if !raw[consumed..].trim().is_empty() {
                return Err(ConfigError::new(E_RC_CONFIG, key, line, "trailing characters"));
            }
            return Ok(Self::String(text));
        }
        let lower = raw.to_ascii_lowercase();
        match lower.as_str() {
            "null" | "none" => return Ok(Self::Null),
            "true" => return Ok(Self::Bool(true)),
            "false" => return Ok(Self::Bool(false)),
            _ => {}
        }
        if raw.parse::<i64>().is_ok() {
            return Ok(Self::Int(raw.parse().unwrap_or(0)));
        }
        Ok(Self::Bare(raw.to_string()))
    }

    fn bool(self, key: &str, line: usize) -> Result<bool, ConfigError> {
        match self {
            Self::Bool(value) => Ok(value),
            Self::Int(1) => Ok(true),
            Self::Int(0) => Ok(false),
            Self::Bare(text) if text.eq_ignore_ascii_case("true") || text.eq_ignore_ascii_case("1") => {
                Ok(true)
            }
            Self::Bare(text) if text.eq_ignore_ascii_case("false") || text.eq_ignore_ascii_case("0") => {
                Ok(false)
            }
            _ => Err(ConfigError::new(E_RC_CONFIG, key, line, "expected true or false")),
        }
    }

    fn string(self, key: &str, line: usize, code: &'static str) -> Result<String, ConfigError> {
        match self {
            Self::String(text) | Self::Bare(text) => Ok(text),
            _ => Err(ConfigError::new(code, key, line, "expected a string")),
        }
    }

    fn list(self, key: &str, line: usize, code: &'static str) -> Result<Vec<String>, ConfigError> {
        match self {
            Self::List(items) => Ok(items),
            _ => Err(ConfigError::new(code, key, line, "expected a list")),
        }
    }

    fn int(self, key: &str, line: usize, code: &'static str) -> Result<i64, ConfigError> {
        match self {
            Self::Int(number) => Ok(number),
            _ => Err(ConfigError::new(code, key, line, "expected an integer")),
        }
    }
}

fn split_assignment(line: &str) -> Option<(&str, &str)> {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, ch) in line.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(active) = quote {
            if ch == '\\' && active == '"' {
                escaped = true;
            } else if ch == active {
                quote = None;
            }
            continue;
        }
        if ch == '"' || ch == '\'' {
            quote = Some(ch);
        } else if ch == '=' {
            return Some((&line[..index], &line[index + 1..]));
        }
    }
    None
}

fn strip_comment(value: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut escaped = false;
    for (index, ch) in value.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }
        if let Some(active) = quote {
            if ch == '\\' {
                escaped = true;
            } else if ch == active {
                quote = None;
            }
            continue;
        }
        match ch {
            '"' | '\'' => quote = Some(ch),
            '#' => return &value[..index],
            _ => {}
        }
    }
    value
}

fn parse_quoted(raw: &str, key: &str, line: usize) -> Result<(String, usize), ConfigError> {
    let quote = raw.as_bytes()[0] as char;
    let mut out = String::new();
    let mut chars = raw[1..].char_indices();
    while let Some((offset, ch)) = chars.next() {
        if ch == '\\' && let Some((_, next)) = chars.next() {
            match next {
                'n' => out.push('\n'),
                't' => out.push('\t'),
                'r' => out.push('\r'),
                '\\' => out.push('\\'),
                '"' => out.push('"'),
                '\'' => out.push('\''),
                other => {
                    out.push('\\');
                    out.push(other);
                }
            }
            continue;
        }
        if ch == quote {
            return Ok((out, 1 + offset + ch.len_utf8()));
        }
        out.push(ch);
    }
    Err(ConfigError::new(E_RC_CONFIG, key, line, "unterminated string"))
}

fn parse_list_items(inner: &str, key: &str, line: usize) -> Result<Vec<String>, ConfigError> {
    let mut items = Vec::new();
    let mut at = 0usize;
    let bytes = inner.as_bytes();
    while at < bytes.len() {
        let ch = inner[at..].chars().next().expect("char boundary");
        if ch.is_whitespace() || ch == ',' {
            at += ch.len_utf8();
            continue;
        }
        if ch == '"' || ch == '\'' {
            let (text, consumed) = parse_quoted(&inner[at..], key, line)?;
            items.push(text);
            at += consumed;
            continue;
        }
        let start = at;
        while at < bytes.len() {
            let c = inner[at..].chars().next().expect("char boundary");
            if c.is_whitespace() || c == ',' {
                break;
            }
            at += c.len_utf8();
        }
        items.push(inner[start..at].to_string());
    }
    Ok(items)
}

fn normalize_segment(segment: &str) -> String {
    segment
        .chars()
        .filter(|ch| ch.is_ascii_alphanumeric())
        .map(|ch| ch.to_ascii_lowercase())
        .collect()
}

fn normalize_key(key: &str) -> String {
    key.split('.').map(normalize_segment).collect::<Vec<_>>().join(".")
}

fn quote(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 2);
    out.push('"');
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\t' => out.push_str("\\t"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out.push('"');
    out
}

fn format_list(items: &[String]) -> String {
    if items.is_empty() {
        return "[]".to_string();
    }
    format!("[ {} ]", items.join(" "))
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)]
    use super::*;

    #[test]
    fn defaults_match_the_plan_schema() {
        let config = RcConfig::default();
        assert!(config.enable);
        assert_eq!(config.line_editor, LineEditorMode::Auto);
        assert!(config.true_color);
        assert!(config.syntax_highlight_enable);
        assert!(config.syntax_colors.iter().all(Option::is_none));
        assert!(config.completions_enable && config.completions_menu);
        assert_eq!(config.completions_dirs, vec!["/lib/rc/completions"]);
        assert!(config.autosuggest_enable);
        assert_eq!(
            config.autosuggest_sources,
            vec![SuggestSource::History, SuggestSource::Completion]
        );
        assert!(config.history_enable);
        assert_eq!(config.history_path, None);
        assert_eq!(config.history_max_entries, 10_000);
        assert!(config.history_ignore_duplicates && config.history_ignore_space);
    }

    #[test]
    fn every_key_parses_in_camel_case_with_comments_and_aliases() {
        let text = r##"
            # a comment
            enable = false
            lineEditor = "cooked"
            trueColor = false
            syntaxHighlight.enable = false
            syntaxHighlight.colors.commandValid = "#7AA2F7"
            syntax_highlight.colors.command_invalid = '#f7768e'
            syntaxHighlight.colors.keyword = null
            completions.enable = true # inline comment
            completions.menu = false
            completions.dirs = [ "/lib/rc/completions", "/usr/glenda/lib/rc/completions" ]
            autosuggest.enable = true
            autosuggest.sources = ["completion" "history"]
            history.enable = false
            history.path = "/usr/glenda/lib/hist"
            history.maxEntries = 250
            history.ignoreDuplicates = false
            history.ignoreSpace = false
            futureUnknownKey = whatever
        "##;
        let config = RcConfig::from_bytes(text.as_bytes()).expect("parses");
        assert!(!config.enable);
        assert_eq!(config.line_editor, LineEditorMode::Cooked);
        assert!(!config.true_color);
        assert!(!config.syntax_highlight_enable);
        assert_eq!(config.color(ColorRole::CommandValid), Some(Rgb::new(0x7a, 0xa2, 0xf7)));
        assert_eq!(config.color(ColorRole::CommandInvalid), Some(Rgb::new(0xf7, 0x76, 0x8e)));
        assert_eq!(config.color(ColorRole::Keyword), None);
        assert!(config.completions_enable);
        assert!(!config.completions_menu);
        assert_eq!(
            config.completions_dirs,
            vec!["/lib/rc/completions", "/usr/glenda/lib/rc/completions"]
        );
        assert_eq!(config.autosuggest_sources, vec![SuggestSource::Completion, SuggestSource::History]);
        assert!(!config.history_enable);
        assert_eq!(config.history_path.as_deref(), Some("/usr/glenda/lib/hist"));
        assert_eq!(config.history_max_entries, 250);
        assert!(!config.history_ignore_duplicates);
        assert!(!config.history_ignore_space);
    }

    #[test]
    fn booleans_and_null_are_tolerant() {
        let config = RcConfig::from_bytes(
            b"enable = false\nhistory.path = null\ncompletions.menu = false\n",
        )
        .expect("parses");
        assert!(!config.enable);
        assert_eq!(config.history_path, None);
    }

    #[test]
    fn invalid_line_editor_reports_its_code() {
        let error = RcConfig::from_bytes(b"lineEditor = \"vi\"\n").expect_err("invalid");
        assert_eq!(error.code, E_RC_LINE_EDITOR);
        assert!(error.to_string().contains("[E_RC_LINE_EDITOR]"));
    }

    #[test]
    fn invalid_color_reports_its_code() {
        for bad in [
            "syntaxHighlight.colors.keyword = \"red\"\n",
            "syntaxHighlight.colors.keyword = \"#12345\"\n",
            "syntaxHighlight.colors.nope = \"#112233\"\n",
            "syntaxHighlight.colors.keyword = 12\n",
        ] {
            let error = RcConfig::from_bytes(bad.as_bytes()).expect_err("invalid color");
            assert_eq!(error.code, E_RC_COLOR, "{bad}");
        }
    }

    #[test]
    fn invalid_paths_report_their_code() {
        for bad in [
            "history.path = \"\"\n",
            "completions.dirs = [ \"\" ]\n",
            "history.path = 3\n",
        ] {
            let error = RcConfig::from_bytes(bad.as_bytes()).expect_err("invalid path");
            assert_eq!(error.code, E_RC_PATH, "{bad}");
        }
    }

    #[test]
    fn invalid_suggestion_sources_report_their_code() {
        for bad in [
            "autosuggest.sources = []\n",
            "autosuggest.sources = [ \"history\" \"history\" ]\n",
            "autosuggest.sources = [ \"history\" \"web\" ]\n",
            "autosuggest.sources = \"history\"\n",
        ] {
            let error = RcConfig::from_bytes(bad.as_bytes()).expect_err("invalid source");
            assert_eq!(error.code, E_RC_SUGGEST_SOURCE, "{bad}");
        }
    }

    #[test]
    fn history_limit_is_enforced() {
        assert!(RcConfig::from_bytes(b"history.maxEntries = 100\n").is_ok());
        assert!(RcConfig::from_bytes(b"history.maxEntries = 1000000\n").is_ok());
        for bad in [
            "history.maxEntries = 99\n",
            "history.maxEntries = 1000001\n",
            "history.maxEntries = 0\n",
            "history.maxEntries = -5\n",
            "history.maxEntries = \"many\"\n",
        ] {
            let error = RcConfig::from_bytes(bad.as_bytes()).expect_err("invalid limit");
            assert_eq!(error.code, E_RC_HISTORY_LIMIT, "{bad}");
        }
    }

    #[test]
    fn malformed_lines_report_config_errors() {
        for bad in ["no equals here\n", "enable = [1,2\n", "enable = \"unterminated\n", "= true\n"] {
            let error = RcConfig::from_bytes(bad.as_bytes()).expect_err("invalid syntax");
            assert_eq!(error.code, E_RC_CONFIG, "{bad}");
            assert!(error.line >= 1);
        }
    }

    #[test]
    fn canonical_text_round_trips() {
        let mut config = RcConfig::default();
        config.enable = false;
        config.line_editor = LineEditorMode::Raw;
        config.true_color = false;
        config.set_color(ColorRole::CommandValid, Rgb::new(0x11, 0x22, 0x33));
        config.set_color(ColorRole::MenuSelectedBg, Rgb::new(0xaa, 0xbb, 0xcc));
        config.autosuggest_sources = vec![SuggestSource::Completion];
        config.completions_dirs = vec!["/a".to_string(), "/b c".to_string()];
        config.history_path = Some("/tmp/hist".to_string());
        config.history_max_entries = 100;
        config.history_ignore_space = false;
        let text = config.to_config_text();
        let parsed = RcConfig::from_bytes(text.as_bytes()).expect("round trip parses");
        assert_eq!(parsed, config);
        assert_eq!(parsed.to_config_text(), text);
        assert!(text.contains("history.maxEntries = 100"));
    }

    #[test]
    fn rgb_hex_helpers() {
        assert_eq!(Rgb::parse_hex("#0aBC12"), Some(Rgb::new(0x0a, 0xbc, 0x12)));
        assert_eq!(Rgb::new(1, 2, 3).to_hex(), "#010203");
        assert_eq!(Rgb::parse_hex("010203"), None);
        assert_eq!(Rgb::parse_hex("#12345g"), None);
    }

    #[test]
    fn history_path_resolves_from_home() {
        let config = RcConfig::default();
        assert_eq!(config.resolve_history_path(Some(b"/usr/glenda")).as_deref(), Some("/usr/glenda/lib/rc_history"));
        assert_eq!(config.resolve_history_path(None), None);
        let mut explicit = config.clone();
        explicit.history_path = Some("/x/h".to_string());
        assert_eq!(explicit.resolve_history_path(Some(b"/home")).as_deref(), Some("/x/h"));
    }

    #[test]
    fn missing_file_yields_defaults_and_explicit_file_loads() {
        let temp = std::env::temp_dir().join(format!("r9-rc-cfg-{}.cfg", std::process::id()));
        let _ = std::fs::remove_file(&temp);
        assert_eq!(RcConfig::from_file(&temp).expect("missing is defaults"), RcConfig::default());
        std::fs::write(&temp, "lineEditor = raw\nhistory.maxEntries = 500\n").expect("write");
        let loaded = RcConfig::from_file(&temp).expect("reads");
        assert_eq!(loaded.line_editor, LineEditorMode::Raw);
        assert_eq!(loaded.history_max_entries, 500);
        let _ = std::fs::remove_file(&temp);
    }

    #[test]
    fn color_role_names_and_indices_round_trip() {
        for role in ColorRole::ALL {
            assert_eq!(ColorRole::from_name(role.name()), Some(role));
            assert_eq!(ColorRole::ALL[role.index()], role);
        }
        assert_eq!(ColorRole::from_name("command_valid"), Some(ColorRole::CommandValid));
        assert_eq!(ColorRole::from_name("unknown"), None);
    }
}
