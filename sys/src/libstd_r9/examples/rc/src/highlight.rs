//! Lexer-driven syntax highlighting, 24-bit/ANSI-16 SGR rendering and the
//! TTL-cached `$path` command index.
//!
//! [`highlight_line`] runs [`crate::lex::lex_spans`] over a line, so its
//! tokens never drift from rc's grammar, and resolves command-position
//! words against builtins, shell functions and executables found on
//! `$path`.  The environment behind [`HighlightContext`] is a trait so
//! host tests stay hermetic; the path index is refreshed after a TTL
//! measured by an injectable clock.

use std::cell::RefCell;
use std::collections::BTreeSet;
use std::rc::Rc;
use std::time::Instant;

use crate::builtins;
use crate::config::{ColorRole, RcConfig, Rgb};
use crate::lex::{SpanKind, lex_spans};
use crate::sys::DMDIR;
use crate::token::Keyword;

/// A highlighted role of source text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HighlightRole {
    /// Whitespace and ordinary words in argument position.
    Plain,
    /// A resolved command word.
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
    /// A lexical error: unclosed quote, brace or malformed redirect.
    Error,
    /// Ghost-text autosuggestion.
    Suggestion,
}

impl HighlightRole {
    /// The color role used to render this span.
    pub fn color_role(self) -> Option<ColorRole> {
        Some(match self {
            Self::Plain => return None,
            Self::CommandValid => ColorRole::CommandValid,
            Self::CommandInvalid => ColorRole::CommandInvalid,
            Self::Keyword => ColorRole::Keyword,
            Self::Variable => ColorRole::Variable,
            Self::String => ColorRole::String,
            Self::Operator => ColorRole::Operator,
            Self::Redirect => ColorRole::Redirect,
            Self::Comment => ColorRole::Comment,
            Self::Error => ColorRole::Error,
            Self::Suggestion => ColorRole::Suggestion,
        })
    }
}

/// One styled span of a line, covering bytes `start..end`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HighlightSpan {
    /// First byte offset.
    pub start: usize,
    /// One past the last byte offset.
    pub end: usize,
    /// The role of the bytes.
    pub role: HighlightRole,
}

/// The environment a highlighter or completer reads: shell functions,
/// `/env` names, `$path` and file metadata.  All methods take `&self` so
/// host tests can share a mock through `RefCell`.
pub trait HighlightEnv {
    /// Whether a shell function with this name exists.
    fn is_function(&self, name: &[u8]) -> bool;
    /// `/env` variable names.
    fn env_names(&self) -> Vec<Vec<u8>>;
    /// `$path` directory names.
    fn path_dirs(&self) -> Vec<Vec<u8>>;
    /// The entries of a directory.
    fn list_dir(&self, dir: &[u8]) -> Vec<Vec<u8>>;
    /// A file's Plan 9 mode (`stat(5)`), or `None` when absent.
    fn stat_mode(&self, path: &[u8]) -> Option<u32>;
}

struct PathIndex {
    dirs: Vec<Vec<u8>>,
    entries: BTreeSet<Vec<u8>>,
    built_at: u64,
}

/// Highlight state: the injected environment, clock and TTL-cached `$path`
/// executable index.
pub struct HighlightContext {
    env: Rc<dyn HighlightEnv>,
    cache: RefCell<Option<PathIndex>>,
    now_ms: Rc<dyn Fn() -> u64>,
    ttl_ms: u64,
}

impl HighlightContext {
    /// A context over `env` with the system monotonic clock and a 2 s TTL.
    pub fn new(env: impl HighlightEnv + 'static) -> Self {
        let origin = Instant::now();
        let now_ms = Rc::new(move || u64::try_from(origin.elapsed().as_millis()).unwrap_or(u64::MAX));
        Self::with_clock(env, now_ms, 2_000)
    }

    /// A context with an injected clock and TTL.
    pub fn with_clock(
        env: impl HighlightEnv + 'static,
        now_ms: Rc<dyn Fn() -> u64>,
        ttl_ms: u64,
    ) -> Self {
        Self { env: Rc::new(env), cache: RefCell::new(None), now_ms, ttl_ms }
    }

    /// The injected environment.
    pub fn env(&self) -> &dyn HighlightEnv {
        self.env.as_ref()
    }

    /// Drop the cached `$path` index.
    pub fn invalidate_path_cache(&self) {
        *self.cache.borrow_mut() = None;
    }

    /// Whether `name` resolves as a builtin, function or executable.
    pub fn command_is_valid(&self, name: &[u8]) -> bool {
        if name.is_empty() {
            return false;
        }
        if builtins::is_builtin(name) || self.env.is_function(name) {
            return true;
        }
        if name.contains(&b'/') {
            return self
                .env
                .stat_mode(name)
                .is_some_and(|mode| mode & 0o111 != 0 && mode & DMDIR == 0);
        }
        self.path_contains(name)
    }

    fn path_contains(&self, name: &[u8]) -> bool {
        let now = (self.now_ms)();
        let dirs = self.env.path_dirs();
        let mut cache = self.cache.borrow_mut();
        let stale = match cache.as_ref() {
            Some(index) => {
                index.dirs != dirs || now.saturating_sub(index.built_at) >= self.ttl_ms
            }
            None => true,
        };
        if stale {
            let mut entries = BTreeSet::new();
            for dir in &dirs {
                for entry in self.env.list_dir(dir) {
                    let path = join_path(dir, &entry);
                    if let Some(mode) = self.env.stat_mode(&path)
                        && mode & 0o111 != 0
                        && mode & DMDIR == 0
                    {
                        entries.insert(entry);
                    }
                }
            }
            *cache = Some(PathIndex { dirs, entries, built_at: now });
        }
        cache.as_ref().is_some_and(|index| index.entries.contains(name))
    }
}

fn join_path(dir: &[u8], entry: &[u8]) -> Vec<u8> {
    let mut path = Vec::with_capacity(dir.len() + 1 + entry.len());
    path.extend_from_slice(dir);
    if !path.ends_with(b"/") {
        path.push(b'/');
    }
    path.extend_from_slice(entry);
    path
}

/// Highlight `line` into contiguous spans covering the whole line.
pub fn highlight_line(
    line: &str,
    ctx: &HighlightContext,
    config: &RcConfig,
) -> Vec<HighlightSpan> {
    if line.is_empty() {
        return Vec::new();
    }
    if !config.syntax_highlight_enable {
        return vec![HighlightSpan { start: 0, end: line.len(), role: HighlightRole::Plain }];
    }
    let tokens = lex_spans(line.as_bytes());
    let mut roles = vec![HighlightRole::Plain; tokens.len()];
    let mut expect_command = true;
    let mut expect_var_name = false;
    let mut last_keyword: Option<Keyword> = None;
    let mut in_backquote = false;

    for (index, token) in tokens.iter().enumerate() {
        let text = line.get(token.start..token.end).unwrap_or("");
        match token.kind {
            SpanKind::Space => {}
            SpanKind::Newline => {
                expect_command = true;
                expect_var_name = false;
                last_keyword = None;
            }
            SpanKind::Comment => roles[index] = HighlightRole::Comment,
            SpanKind::UnterminatedQuote => {
                roles[index] = HighlightRole::Error;
                expect_command = false;
                expect_var_name = false;
                last_keyword = None;
            }
            SpanKind::Error => {
                roles[index] = HighlightRole::Error;
                expect_command = false;
                expect_var_name = false;
                last_keyword = None;
            }
            SpanKind::Quoted => {
                roles[index] = HighlightRole::String;
                expect_command = false;
                expect_var_name = false;
                last_keyword = None;
            }
            SpanKind::Dollar | SpanKind::Count | SpanKind::DQuote => {
                roles[index] = HighlightRole::Variable;
                expect_var_name = true;
                expect_command = false;
                last_keyword = None;
            }
            SpanKind::Keyword => {
                roles[index] = HighlightRole::Keyword;
                let keyword = Keyword::from_name(text.as_bytes());
                last_keyword = keyword;
                expect_var_name = false;
                expect_command = matches!(keyword, Some(Keyword::Bang | Keyword::At | Keyword::Not));
            }
            SpanKind::Redirect => {
                roles[index] = HighlightRole::Redirect;
                let pipe = text.starts_with('|');
                expect_command = pipe;
                expect_var_name = false;
                last_keyword = None;
            }
            SpanKind::Operator => {
                roles[index] = HighlightRole::Operator;
                expect_var_name = false;
                match text {
                    ";" | "&" | "&&" | "||" => {
                        expect_command = true;
                        last_keyword = None;
                    }
                    "(" => {
                        expect_command = !matches!(last_keyword, Some(Keyword::For));
                        last_keyword = None;
                    }
                    ")" => {
                        expect_command = true;
                        last_keyword = None;
                    }
                    "{" => {
                        expect_command = true;
                        last_keyword = None;
                    }
                    "}" => {
                        expect_command = false;
                        last_keyword = None;
                    }
                    "=" => {
                        expect_command = false;
                        last_keyword = None;
                    }
                    "`" => {
                        in_backquote = !in_backquote;
                        expect_command = in_backquote;
                        last_keyword = None;
                    }
                    _ => {
                        expect_command = false;
                        last_keyword = None;
                    }
                }
            }
            SpanKind::Word => {
                if expect_var_name {
                    roles[index] = HighlightRole::Variable;
                    expect_var_name = false;
                    expect_command = false;
                } else if expect_command {
                    if next_is_equals(&tokens, index, line) {
                        roles[index] = HighlightRole::Variable;
                    } else {
                        roles[index] = if ctx.command_is_valid(text.as_bytes()) {
                            HighlightRole::CommandValid
                        } else {
                            HighlightRole::CommandInvalid
                        };
                    }
                    expect_command = false;
                    expect_var_name = false;
                }
                last_keyword = None;
            }
        }
    }

    mark_unbalanced(&tokens, line, &mut roles);
    let mut spans: Vec<HighlightSpan> = Vec::new();
    let mut cursor = 0usize;
    for (index, token) in tokens.iter().enumerate() {
        if token.start > cursor {
            push_span(&mut spans, cursor, token.start, HighlightRole::Plain);
        }
        push_span(&mut spans, token.start, token.end, roles[index]);
        cursor = token.end;
    }
    if cursor < line.len() {
        push_span(&mut spans, cursor, line.len(), HighlightRole::Plain);
    }
    spans
}

fn next_is_equals(tokens: &[crate::lex::SpanToken], index: usize, line: &str) -> bool {
    for token in &tokens[index + 1..] {
        match token.kind {
            SpanKind::Space => continue,
            SpanKind::Operator => return line.get(token.start..token.end) == Some("="),
            _ => return false,
        }
    }
    false
}

fn mark_unbalanced(tokens: &[crate::lex::SpanToken], line: &str, roles: &mut [HighlightRole]) {
    let mut stack: Vec<(char, usize)> = Vec::new();
    for (index, token) in tokens.iter().enumerate() {
        if token.kind != SpanKind::Operator {
            continue;
        }
        let text = line.get(token.start..token.end).unwrap_or("");
        match text {
            "{" => stack.push(('{', index)),
            "(" => stack.push(('(', index)),
            "}" | ")" => {
                let opening = if text == "}" { '{' } else { '(' };
                if stack.last().map(|(ch, _)| *ch) == Some(opening) {
                    stack.pop();
                } else {
                    roles[index] = HighlightRole::Error;
                }
            }
            _ => {}
        }
    }
    for (_, index) in stack {
        roles[index] = HighlightRole::Error;
    }
}

fn push_span(spans: &mut Vec<HighlightSpan>, start: usize, end: usize, role: HighlightRole) {
    if start >= end {
        return;
    }
    spans.push(HighlightSpan { start, end, role });
}

struct RoleStyle {
    rgb: Rgb,
    ansi: u8,
    background: bool,
    dim: bool,
}

fn default_style(role: ColorRole) -> RoleStyle {
    match role {
        ColorRole::CommandValid => RoleStyle {
            rgb: Rgb::new(0x7a, 0xa2, 0xf7),
            ansi: 36,
            background: false,
            dim: false,
        },
        ColorRole::CommandInvalid => RoleStyle {
            rgb: Rgb::new(0xf7, 0x76, 0x8e),
            ansi: 31,
            background: false,
            dim: false,
        },
        ColorRole::Keyword => RoleStyle {
            rgb: Rgb::new(0xbb, 0x9a, 0xf7),
            ansi: 35,
            background: false,
            dim: false,
        },
        ColorRole::Variable => RoleStyle {
            rgb: Rgb::new(0x7d, 0xcf, 0xff),
            ansi: 36,
            background: false,
            dim: false,
        },
        ColorRole::String => RoleStyle {
            rgb: Rgb::new(0x9e, 0xce, 0x6a),
            ansi: 32,
            background: false,
            dim: false,
        },
        ColorRole::Operator => RoleStyle {
            rgb: Rgb::new(0x89, 0xdd, 0xff),
            ansi: 96,
            background: false,
            dim: false,
        },
        ColorRole::Redirect => RoleStyle {
            rgb: Rgb::new(0xff, 0x9e, 0x64),
            ansi: 33,
            background: false,
            dim: false,
        },
        ColorRole::Comment => RoleStyle {
            rgb: Rgb::new(0x56, 0x5f, 0x89),
            ansi: 90,
            background: false,
            dim: false,
        },
        ColorRole::Error => RoleStyle {
            rgb: Rgb::new(0xf7, 0x76, 0x8e),
            ansi: 31,
            background: false,
            dim: false,
        },
        ColorRole::Suggestion => RoleStyle {
            rgb: Rgb::new(0x56, 0x5f, 0x89),
            ansi: 90,
            background: false,
            dim: true,
        },
        ColorRole::MenuSelectedBg => RoleStyle {
            rgb: Rgb::new(0x3b, 0x42, 0x68),
            ansi: 44,
            background: true,
            dim: false,
        },
        ColorRole::MenuSelectedFg => RoleStyle {
            rgb: Rgb::new(0xc0, 0xca, 0xf5),
            ansi: 97,
            background: false,
            dim: false,
        },
    }
}

const ANSI_PALETTE: [(u8, u8, u8); 16] = [
    (0, 0, 0),
    (205, 0, 0),
    (0, 205, 0),
    (205, 205, 0),
    (0, 0, 238),
    (205, 0, 205),
    (0, 205, 205),
    (229, 229, 229),
    (127, 127, 127),
    (255, 0, 0),
    (0, 255, 0),
    (255, 255, 0),
    (92, 92, 255),
    (255, 0, 255),
    (0, 255, 255),
    (255, 255, 255),
];

fn nearest_ansi(rgb: Rgb, background: bool) -> u8 {
    let mut best = 0usize;
    let mut best_distance = u32::MAX;
    for (index, (r, g, b)) in ANSI_PALETTE.iter().enumerate() {
        let dr = i32::from(rgb.r) - i32::from(*r);
        let dg = i32::from(rgb.g) - i32::from(*g);
        let db = i32::from(rgb.b) - i32::from(*b);
        let distance = u32::try_from(dr * dr + dg * dg + db * db).unwrap_or(u32::MAX);
        if distance < best_distance {
            best_distance = distance;
            best = index;
        }
    }
    let base = u8::try_from(best).unwrap_or(0);
    match (background, best < 8) {
        (false, true) => 30 + base,
        (false, false) => 90 + (base - 8),
        (true, true) => 40 + base,
        (true, false) => 100 + (base - 8),
    }
}

fn role_codes(role: ColorRole, config: &RcConfig) -> Vec<String> {
    let style = default_style(role);
    let override_rgb = config.color(role);
    let rgb = override_rgb.unwrap_or(style.rgb);
    let mut codes = Vec::new();
    if style.dim {
        codes.push("2".to_string());
    }
    if config.true_color {
        codes.push(format!(
            "{};2;{};{};{}",
            if style.background { 48 } else { 38 },
            rgb.r,
            rgb.g,
            rgb.b
        ));
    } else {
        let ansi = if override_rgb.is_some() {
            nearest_ansi(rgb, style.background)
        } else {
            style.ansi
        };
        codes.push(ansi.to_string());
    }
    codes
}

/// The SGR sequence for one role under `config` (24-bit RGB when
/// `true_color` is true, ANSI-16 otherwise).
pub fn sgr_for_role(role: ColorRole, config: &RcConfig) -> String {
    format!("\x1b[{}m", role_codes(role, config).join(";"))
}

/// The combined foreground/background SGR prefix of the selected
/// completion-menu entry.
pub fn menu_selected_sgr(config: &RcConfig) -> String {
    let mut codes = role_codes(ColorRole::MenuSelectedFg, config);
    codes.extend(role_codes(ColorRole::MenuSelectedBg, config));
    format!("\x1b[{}m", codes.join(";"))
}

/// Render `line`'s spans with SGR colors and resets.
pub fn render_line(line: &str, spans: &[HighlightSpan], config: &RcConfig) -> String {
    if !config.syntax_highlight_enable {
        return line.to_string();
    }
    let mut out = String::new();
    for span in spans {
        let Some(text) = line.get(span.start..span.end) else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        if let Some(color_role) = span.role.color_role() {
            out.push_str(&sgr_for_role(color_role, config));
            out.push_str(text);
            out.push_str("\x1b[0m");
        } else {
            out.push_str(text);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)]
    use std::cell::{Cell, RefCell};
    use std::collections::BTreeMap;

    use super::*;

    #[derive(Default)]
    struct MockEnvData {
        functions: BTreeSet<Vec<u8>>,
        env_names: Vec<Vec<u8>>,
        path_dirs: Vec<Vec<u8>>,
        dirs: BTreeMap<Vec<u8>, Vec<Vec<u8>>>,
        modes: BTreeMap<Vec<u8>, u32>,
    }

    struct SharedEnv(Rc<RefCell<MockEnvData>>);

    impl HighlightEnv for SharedEnv {
        fn is_function(&self, name: &[u8]) -> bool {
            self.0.borrow().functions.contains(name)
        }
        fn env_names(&self) -> Vec<Vec<u8>> {
            self.0.borrow().env_names.clone()
        }
        fn path_dirs(&self) -> Vec<Vec<u8>> {
            self.0.borrow().path_dirs.clone()
        }
        fn list_dir(&self, dir: &[u8]) -> Vec<Vec<u8>> {
            self.0.borrow().dirs.get(dir).cloned().unwrap_or_default()
        }
        fn stat_mode(&self, path: &[u8]) -> Option<u32> {
            self.0.borrow().modes.get(path).copied()
        }
    }

    fn mock_env() -> Rc<RefCell<MockEnvData>> {
        let env = Rc::new(RefCell::new(MockEnvData::default()));
        {
            let mut data = env.borrow_mut();
            data.functions.insert(b"myfn".to_vec());
            data.env_names = vec![b"path".to_vec(), b"home".to_vec(), b"prompt".to_vec()];
            data.path_dirs = vec![b"/bin".to_vec(), b"/usr/bin".to_vec()];
            data.dirs.insert(b"/bin".to_vec(), vec![b"ls".to_vec(), b"grep".to_vec(), b"notexec".to_vec()]);
            data.dirs.insert(b"/usr/bin".to_vec(), vec![b"git".to_vec()]);
            data.modes.insert(b"/bin/ls".to_vec(), 0o111 | 0o755);
            data.modes.insert(b"/bin/grep".to_vec(), 0o111 | 0o755);
            data.modes.insert(b"/bin/notexec".to_vec(), 0o644);
            data.modes.insert(b"/usr/bin/git".to_vec(), 0o111 | 0o755);
            data.modes.insert(b"/bin/subdir".to_vec(), DMDIR | 0o755);
        }
        env
    }

    fn context(env: Rc<RefCell<MockEnvData>>) -> HighlightContext {
        HighlightContext::new(SharedEnv(env))
    }

    fn roles(line: &str, ctx: &HighlightContext) -> Vec<(String, HighlightRole)> {
        let spans = highlight_line(line, ctx, &RcConfig::default());
        spans
            .iter()
            .map(|span| (line[span.start..span.end].to_string(), span.role))
            .collect()
    }

    fn role_of(line: &str, needle: &str, ctx: &HighlightContext) -> HighlightRole {
        let spans = highlight_line(line, ctx, &RcConfig::default());
        spans
            .iter()
            .find(|span| &line[span.start..span.end] == needle)
            .unwrap_or_else(|| panic!("{needle:?} not a span of {line:?}: {spans:?}"))
            .role
    }

    #[test]
    fn every_byte_is_covered_by_contiguous_spans() {
        let env = mock_env();
        let ctx = context(env);
        for line in [
            "echo hi",
            "ls -l | grep foo > /tmp/out # comment",
            "if(~ $x y){ echo 'ok' }",
            "echo $path",
            "unclosed 'quote",
            "",
        ] {
            let spans = highlight_line(line, &ctx, &RcConfig::default());
            let mut cursor = 0;
            for span in &spans {
                assert_eq!(span.start, cursor, "contiguous in {line:?}");
                assert!(span.end > span.start, "non-empty in {line:?}");
                cursor = span.end;
            }
            assert_eq!(cursor, line.len(), "covers all of {line:?}");
        }
    }

    #[test]
    fn builtins_functions_and_path_commands_are_valid() {
        let env = mock_env();
        let ctx = context(env);
        assert_eq!(role_of("cd /tmp", "cd", &ctx), HighlightRole::CommandValid);
        assert_eq!(role_of("myfn arg", "myfn", &ctx), HighlightRole::CommandValid);
        assert_eq!(role_of("ls -l", "ls", &ctx), HighlightRole::CommandValid);
        assert_eq!(role_of("git status", "git", &ctx), HighlightRole::CommandValid);
        assert_eq!(role_of("notexec arg", "notexec", &ctx), HighlightRole::CommandInvalid);
        assert_eq!(role_of("nosuch arg", "nosuch", &ctx), HighlightRole::CommandInvalid);
        assert_eq!(role_of("/bin/ls", "/bin/ls", &ctx), HighlightRole::CommandValid);
        assert_eq!(role_of("/bin/nope", "/bin/nope", &ctx), HighlightRole::CommandInvalid);
        assert_eq!(role_of("echo nosuch", "nosuch", &ctx), HighlightRole::Plain);
    }

    #[test]
    fn command_position_restarts_after_operators_and_pipes() {
        let env = mock_env();
        let ctx = context(env);
        assert_eq!(role_of("ls ; nosuch", "nosuch", &ctx), HighlightRole::CommandInvalid);
        assert_eq!(role_of("ls && git", "git", &ctx), HighlightRole::CommandValid);
        assert_eq!(role_of("ls | grep", "grep", &ctx), HighlightRole::CommandValid);
        assert_eq!(role_of("ls || myfn", "myfn", &ctx), HighlightRole::CommandValid);
        assert_eq!(role_of("! ls", "ls", &ctx), HighlightRole::CommandValid);
        assert_eq!(role_of("@ ls", "ls", &ctx), HighlightRole::CommandValid);
        assert_eq!(role_of("{ ls }", "ls", &ctx), HighlightRole::CommandValid);
    }

    #[test]
    fn keywords_variables_strings_operators_redirects_and_comments() {
        let env = mock_env();
        let ctx = context(env);
        let line = "if(~ $x 'y' >out; ls # hi";
        let spans = roles(line, &ctx);
        assert!(spans.contains(&("if".to_string(), HighlightRole::Keyword)));
        assert!(spans.contains(&("~".to_string(), HighlightRole::Keyword)));
        assert!(spans.contains(&("$".to_string(), HighlightRole::Variable)));
        assert!(spans.contains(&("x".to_string(), HighlightRole::Variable)));
        assert!(spans.contains(&("'y'".to_string(), HighlightRole::String)));
        assert!(spans.contains(&(">".to_string(), HighlightRole::Redirect)));
        assert!(spans.contains(&(";".to_string(), HighlightRole::Operator)));
        assert!(spans.contains(&("# hi".to_string(), HighlightRole::Comment)));
        assert!(spans.contains(&("ls".to_string(), HighlightRole::CommandValid)));
    }

    #[test]
    fn assignment_names_are_variables_and_values_are_plain() {
        let env = mock_env();
        let ctx = context(env);
        let line = "x=echo $y";
        let spans = roles(line, &ctx);
        assert!(spans.contains(&("x".to_string(), HighlightRole::Variable)));
        assert!(spans.contains(&("=".to_string(), HighlightRole::Operator)));
        assert!(spans.contains(&("echo".to_string(), HighlightRole::Plain)));
        assert!(spans.contains(&("$".to_string(), HighlightRole::Variable)));
        assert!(spans.contains(&("y".to_string(), HighlightRole::Variable)));
    }

    #[test]
    fn count_and_dquote_variables_are_variables() {
        let env = mock_env();
        let ctx = context(env);
        let spans = roles("echo $#x $\"y", &ctx);
        assert!(spans.contains(&("$#".to_string(), HighlightRole::Variable)));
        assert!(spans.contains(&("x".to_string(), HighlightRole::Variable)));
        assert!(spans.contains(&("$\"".to_string(), HighlightRole::Variable)));
        assert!(spans.contains(&("y".to_string(), HighlightRole::Variable)));
    }

    #[test]
    fn unclosed_quotes_and_braces_use_error_style() {
        let env = mock_env();
        let ctx = context(env);
        assert_eq!(role_of("echo 'abc", "'abc", &ctx), HighlightRole::Error);
        assert_eq!(role_of("if(~ a a){", "{", &ctx), HighlightRole::Error);
        assert_eq!(role_of("if(~ a a){ echo hi", "{", &ctx), HighlightRole::Error);
        assert_eq!(role_of("echo }", "}", &ctx), HighlightRole::Error);
        assert_eq!(role_of("echo (a", "(", &ctx), HighlightRole::Error);
        assert_eq!(role_of(">[x]", ">[x]", &ctx), HighlightRole::Error);
    }

    #[test]
    fn disabled_highlighting_returns_one_plain_span() {
        let env = mock_env();
        let ctx = context(env);
        let mut config = RcConfig::default();
        config.syntax_highlight_enable = false;
        let spans = highlight_line("ls -l", &ctx, &config);
        assert_eq!(spans, vec![HighlightSpan { start: 0, end: 5, role: HighlightRole::Plain }]);
        assert_eq!(render_line("ls -l", &spans, &config), "ls -l");
    }

    #[test]
    fn path_index_is_ttl_cached_and_sees_new_executables() {
        let env = mock_env();
        let now = Rc::new(Cell::new(100u64));
        let clock_now = Rc::clone(&now);
        let ctx = HighlightContext::with_clock(
            SharedEnv(Rc::clone(&env)),
            Rc::new(move || clock_now.get()),
            1_000,
        );
        assert_eq!(role_of("newtool", "newtool", &ctx), HighlightRole::CommandInvalid);
        {
            let mut data = env.borrow_mut();
            data.dirs.get_mut(b"/bin".as_slice()).expect("bin").push(b"newtool".to_vec());
            data.modes.insert(b"/bin/newtool".to_vec(), 0o755);
        }
        assert_eq!(role_of("newtool", "newtool", &ctx), HighlightRole::CommandInvalid, "cached");
        now.set(1_100);
        assert_eq!(role_of("newtool", "newtool", &ctx), HighlightRole::CommandValid);
        ctx.invalidate_path_cache();
        assert_eq!(role_of("newtool", "newtool", &ctx), HighlightRole::CommandValid);
    }

    #[test]
    fn truecolor_renderer_emits_24bit_sgr_and_resets() {
        let env = mock_env();
        let ctx = context(env);
        let config = RcConfig::default();
        let line = "ls 'hi'";
        let spans = highlight_line(line, &ctx, &config);
        let rendered = render_line(line, &spans, &config);
        assert!(rendered.contains("\x1b[38;2;122;162;247mls\x1b[0m"), "{rendered:?}");
        assert!(rendered.contains("\x1b[38;2;158;206;106m'hi'\x1b[0m"), "{rendered:?}");
    }

    #[test]
    fn role_overrides_apply_in_truecolor_and_nearest_ansi16() {
        let mut config = RcConfig::default();
        config.set_color(ColorRole::CommandValid, Rgb::new(0x11, 0x22, 0x33));
        assert_eq!(sgr_for_role(ColorRole::CommandValid, &config), "\x1b[38;2;17;34;51m");
        config.true_color = false;
        assert_eq!(sgr_for_role(ColorRole::CommandValid, &config), "\x1b[30m");
        let mut red = RcConfig::default();
        red.true_color = false;
        red.set_color(ColorRole::Error, Rgb::new(0xff, 0, 0));
        assert_eq!(sgr_for_role(ColorRole::Error, &red), "\x1b[91m");
    }

    #[test]
    fn ansi16_fallback_and_menu_colors_emit_16_color_codes() {
        let mut config = RcConfig::default();
        config.true_color = false;
        assert_eq!(sgr_for_role(ColorRole::Keyword, &config), "\x1b[35m");
        assert_eq!(sgr_for_role(ColorRole::Suggestion, &config), "\x1b[2;90m");
        assert_eq!(menu_selected_sgr(&config), "\x1b[97;44m");
        config.set_color(ColorRole::MenuSelectedBg, Rgb::new(0, 0, 255));
        assert!(menu_selected_sgr(&config).starts_with("\x1b[97;"));
        config.true_color = true;
        assert_eq!(
            sgr_for_role(ColorRole::Error, &config),
            "\x1b[38;2;247;118;142m"
        );
        let default_config = RcConfig::default();
        assert_eq!(
            menu_selected_sgr(&default_config),
            "\x1b[38;2;192;202;245;48;2;59;66;104m"
        );
    }

    #[test]
    fn highlight_env_trait_exposes_mock_data() {
        let env = mock_env();
        let ctx = context(Rc::clone(&env));
        assert!(ctx.env().is_function(b"myfn"));
        assert!(ctx.env().env_names().contains(&b"home".to_vec()));
        assert_eq!(ctx.env().list_dir(b"/bin").len(), 3);
        assert!(!ctx.command_is_valid(b"/bin/subdir"), "DMDIR is not executable");
    }
}
