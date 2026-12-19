//! Tab completion: lexer-based context classification, builtins, `fn`s,
//! `$path` executables, `/env` variables, filesystem paths (quoted with
//! [`r9_cmdlib::quote_rc_bytes`] and carrying a trailing `/` for `DMDIR`),
//! built-in command specs and optional `/lib/rc/completions/<cmd>` files.
//!
//! Everything filesystem- and environment-facing goes through
//! [`CompleteEnv`], so host tests are hermetic.  A completion carries the
//! replacement byte range, sorted candidates, their longest common prefix
//! and a navigable [`CompletionMenu`].

use std::collections::BTreeSet;

use r9_cmdlib::{DMDIR, quote_rc_bytes};

use crate::builtins::BUILTIN_NAMES;
use crate::config::RcConfig;
use crate::lex::{SpanKind, lex_spans};
use crate::token::Keyword;

/// The environment completion reads.
pub trait CompleteEnv {
    /// `/env` variable names.
    fn env_vars(&self) -> Vec<Vec<u8>>;
    /// Shell function names.
    fn functions(&self) -> Vec<Vec<u8>>;
    /// `$path` directories.
    fn path_dirs(&self) -> Vec<Vec<u8>>;
    /// Directory entries.
    fn list_dir(&self, dir: &[u8]) -> Vec<Vec<u8>>;
    /// A file's mode (`stat(5)`), if present.
    fn stat_mode(&self, path: &[u8]) -> Option<u32>;
    /// Optional file contents, for completion-spec loaders.
    fn read_file(&self, _path: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

/// The result of completing one word at the cursor.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Completion {
    /// First byte offset of the word being replaced.
    pub start: usize,
    /// One past the last byte offset (the cursor).
    pub end: usize,
    /// Sorted candidate replacement words.
    pub candidates: Vec<Vec<u8>>,
    /// The longest common prefix of `candidates`.
    pub common_prefix: Vec<u8>,
}

impl Completion {
    /// A menu over this completion's candidates, selected at index 0.
    pub fn menu(&self) -> CompletionMenu {
        CompletionMenu::new(self.candidates.clone())
    }

    /// The sole candidate, when there is exactly one.
    pub fn single(&self) -> Option<&[u8]> {
        if self.candidates.len() == 1 { self.candidates.first().map(Vec::as_slice) } else { None }
    }
}

/// The inline completion menu's navigable state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompletionMenu {
    /// Candidates in sorted order.
    pub candidates: Vec<Vec<u8>>,
    /// The highlighted index.
    pub selected: usize,
}

impl CompletionMenu {
    /// A menu over `candidates`, selecting the first.
    pub fn new(candidates: Vec<Vec<u8>>) -> Self {
        Self { candidates, selected: 0 }
    }

    /// The highlighted candidate.
    pub fn selected_candidate(&self) -> Option<&[u8]> {
        self.candidates.get(self.selected).map(Vec::as_slice)
    }

    /// Move to the next candidate, wrapping at the end.
    pub fn next(&mut self) {
        if !self.candidates.is_empty() {
            self.selected = (self.selected + 1) % self.candidates.len();
        }
    }

    /// Move to the previous candidate, wrapping at the start.
    pub fn prev(&mut self) {
        if !self.candidates.is_empty() {
            let len = self.candidates.len();
            self.selected = (self.selected + len - 1) % len;
        }
    }

    /// Select by index, clamped to the candidate list.
    pub fn select(&mut self, index: usize) {
        if self.candidates.is_empty() {
            self.selected = 0;
        } else {
            self.selected = index.min(self.candidates.len() - 1);
        }
    }
}

/// The longest common prefix of `candidates`.
pub fn longest_common_prefix(candidates: &[Vec<u8>]) -> Vec<u8> {
    let Some(first) = candidates.first() else {
        return Vec::new();
    };
    let mut len = first.len();
    for candidate in &candidates[1..] {
        let common = first
            .iter()
            .zip(candidate.iter())
            .take_while(|(left, right)| left == right)
            .count();
        len = len.min(common);
    }
    first[..len].to_vec()
}

/// Built-in subcommand/flag tables for common r9 commands.
pub fn builtin_spec(command: &[u8]) -> Option<&'static [&'static str]> {
    Some(match command {
        b"r9-rebuild" => &[
            "switch", "build", "boot", "rollback", "generations", "list", "gc", "status", "diff",
            "help", "--help", "--dry-run", "--root", "--verbose",
        ],
        b"domctl" => &[
            "start", "stop", "restart", "status", "list", "create", "delete", "console", "config",
            "reload", "help", "--help",
        ],
        b"git" => &[
            "add", "bisect", "branch", "checkout", "clone", "commit", "diff", "fetch", "init",
            "log", "merge", "pull", "push", "rebase", "remote", "reset", "restore", "revert",
            "show", "stash", "status", "switch", "tag", "help", "--help", "--version",
            "--oneline",
        ],
        b"mount" => &["-a", "-b", "-c", "-n", "-p", "--help"],
        b"bind" => &["-a", "-b", "-c", "-q", "--help"],
        b"starship" => &[
            "prompt", "init", "print-config", "timings", "explain", "preset", "config", "version",
            "help", "--help", "--version", "--daemon", "--config",
        ],
        b"ls" => &["-l", "-a", "-L", "-d", "-F", "-n", "-r", "-t", "--help"],
        _ => return None,
    })
}

/// Complete the word at `cursor` in `line`, or `None` when there is
/// nothing to offer.
pub fn complete(
    line: &str,
    cursor: usize,
    env: &dyn CompleteEnv,
    config: &RcConfig,
) -> Option<Completion> {
    if !config.completions_enable
        || cursor > line.len()
        || !line.is_char_boundary(cursor)
    {
        return None;
    }
    let prefix = &line[..cursor];
    let bytes = prefix.as_bytes();
    let tokens = lex_spans(bytes);
    if tokens
        .last()
        .is_some_and(|token| matches!(token.kind, SpanKind::Quoted | SpanKind::UnterminatedQuote))
    {
        return None;
    }

    if let Some(completion) = variable_completion(bytes, &tokens, cursor, env) {
        return Some(completion);
    }

    let word_index = tokens
        .last()
        .filter(|token| token.kind == SpanKind::Word && token.end == cursor)
        .map(|_| tokens.len() - 1);
    let word_start = word_index.map(|index| tokens[index].start).unwrap_or(cursor);
    let word = &bytes[word_start..cursor];
    let before = word_index.unwrap_or(tokens.len());
    let previous = previous_significant(&tokens, before);
    let command_position = previous
        .map(|index| {
            let token = &tokens[index];
            is_command_separator(token.kind, prefix.get(token.start..token.end).unwrap_or(""))
        })
        .unwrap_or(true);

    let mut candidates = BTreeSet::new();
    if command_position {
        for name in BUILTIN_NAMES {
            if name.starts_with(word) {
                candidates.insert(quote_rc_bytes(name).into_owned());
            }
        }
        for name in env.functions() {
            if name.starts_with(word) {
                candidates.insert(quote_rc_bytes(&name).into_owned());
            }
        }
        for executable in path_executables(env) {
            if executable.starts_with(word) {
                candidates.insert(quote_rc_bytes(&executable).into_owned());
            }
        }
        if word.contains(&b'/') || word.starts_with(b".") {
            for candidate in path_candidates(word, env) {
                candidates.insert(candidate);
            }
        }
    } else {
        let command = current_command(&tokens, prefix, before);
        let specs = command_specs(command.as_deref(), env, config);
        let first_argument = command
            .as_deref()
            .is_none_or(|cmd| !has_argument_after(&tokens, prefix, cmd, before));
        if !specs.is_empty() {
            let flags_only = word.starts_with(b"-");
            for spec in specs {
                let is_flag = spec.starts_with(b"-");
                let want = if flags_only {
                    is_flag
                } else if first_argument {
                    true
                } else {
                    is_flag
                };
                if want && spec.starts_with(word) {
                    candidates.insert(quote_rc_bytes(&spec).into_owned());
                }
            }
        }
        for candidate in path_candidates(word, env) {
            candidates.insert(candidate);
        }
    }
    finish(candidates.into_iter().collect(), word_start, cursor)
}

fn finish(candidates: Vec<Vec<u8>>, start: usize, cursor: usize) -> Option<Completion> {
    if candidates.is_empty() {
        return None;
    }
    let common_prefix = longest_common_prefix(&candidates);
    Some(Completion { start, end: cursor, candidates, common_prefix })
}

fn previous_significant(tokens: &[crate::lex::SpanToken], limit: usize) -> Option<usize> {
    tokens[..limit.min(tokens.len())]
        .iter()
        .rposition(|token| !matches!(token.kind, SpanKind::Space | SpanKind::Comment))
}

fn is_command_separator(kind: SpanKind, text: &str) -> bool {
    match kind {
        SpanKind::Newline => true,
        SpanKind::Operator => matches!(text, ";" | "&" | "&&" | "||" | "{" | "(" | "`"),
        SpanKind::Redirect => text.starts_with('|'),
        SpanKind::Keyword => matches!(Keyword::from_name(text.as_bytes()), Some(Keyword::Bang | Keyword::At | Keyword::Not)),
        _ => false,
    }
}

fn sigil_of(text: &str) -> Option<&'static str> {
    match text {
        "$" => Some("$"),
        "$#" => Some("$#"),
        "$\"" => Some("$\""),
        _ => None,
    }
}

fn variable_completion(
    bytes: &[u8],
    tokens: &[crate::lex::SpanToken],
    cursor: usize,
    env: &dyn CompleteEnv,
) -> Option<Completion> {
    let last = tokens.last()?;
    let (sigil, sigil_start, name_prefix) = if last.end == cursor
        && matches!(last.kind, SpanKind::Dollar | SpanKind::Count | SpanKind::DQuote)
    {
        let text = std::str::from_utf8(&bytes[last.start..last.end]).ok()?;
        (sigil_of(text)?, last.start, &bytes[cursor..cursor])
    } else if last.kind == SpanKind::Word && last.end == cursor && tokens.len() >= 2 {
        let previous = &tokens[tokens.len() - 2];
        if previous.end != last.start {
            return None;
        }
        let text = std::str::from_utf8(&bytes[previous.start..previous.end]).ok()?;
        (sigil_of(text)?, previous.start, &bytes[last.start..cursor])
    } else {
        return None;
    };
    let mut candidates = BTreeSet::new();
    for name in env.env_vars() {
        if name.starts_with(name_prefix) {
            let mut word = sigil.as_bytes().to_vec();
            word.extend_from_slice(&name);
            candidates.insert(word);
        }
    }
    finish(candidates.into_iter().collect(), sigil_start, cursor)
}

fn current_command(
    tokens: &[crate::lex::SpanToken],
    line: &str,
    limit: usize,
) -> Option<Vec<u8>> {
    let mut expect_command = true;
    let mut command: Option<Vec<u8>> = None;
    for token in tokens.iter().take(limit) {
        let text = line.get(token.start..token.end).unwrap_or("");
        match token.kind {
            SpanKind::Space | SpanKind::Comment => {}
            SpanKind::Newline => {
                expect_command = true;
                command = None;
            }
            SpanKind::Operator => {
                if is_command_separator(SpanKind::Operator, text)
                    || text == ")"
                    || text == "}"
                {
                    expect_command = true;
                    command = None;
                } else {
                    expect_command = false;
                }
            }
            SpanKind::Redirect => {
                if text.starts_with('|') {
                    expect_command = true;
                    command = None;
                } else {
                    expect_command = false;
                }
            }
            SpanKind::Keyword => {
                expect_command = matches!(
                    Keyword::from_name(text.as_bytes()),
                    Some(Keyword::Bang | Keyword::At | Keyword::Not)
                );
            }
            SpanKind::Word | SpanKind::Quoted => {
                if expect_command && command.is_none() {
                    command = Some(line.as_bytes()[token.start..token.end].to_vec());
                }
                expect_command = false;
            }
            _ => {}
        }
    }
    command
}

fn has_argument_after(
    tokens: &[crate::lex::SpanToken],
    line: &str,
    _command: &[u8],
    limit: usize,
) -> bool {
    let mut seen_command = false;
    let mut previous_was_redirect = false;
    for token in tokens.iter().take(limit) {
        let text = line.get(token.start..token.end).unwrap_or("");
        match token.kind {
            SpanKind::Space | SpanKind::Comment => {}
            SpanKind::Redirect => {
                if text.starts_with('|') {
                    seen_command = false;
                    previous_was_redirect = false;
                } else {
                    previous_was_redirect = true;
                }
            }
            SpanKind::Word | SpanKind::Quoted => {
                if !seen_command {
                    seen_command = true;
                } else if !previous_was_redirect {
                    return true;
                }
                previous_was_redirect = false;
            }
            SpanKind::Operator => {
                if is_command_separator(SpanKind::Operator, text) {
                    seen_command = false;
                    previous_was_redirect = false;
                }
            }
            SpanKind::Newline => {
                seen_command = false;
                previous_was_redirect = false;
            }
            _ => {}
        }
    }
    false
}

fn command_specs(
    command: Option<&[u8]>,
    env: &dyn CompleteEnv,
    config: &RcConfig,
) -> Vec<Vec<u8>> {
    let Some(command) = command else {
        return Vec::new();
    };
    let mut specs = BTreeSet::new();
    if let Some(table) = builtin_spec(command) {
        for word in table {
            specs.insert(word.as_bytes().to_vec());
        }
    }
    for dir in &config.completions_dirs {
        for suffix in ["", ".rc"] {
            let mut path = dir.trim_end_matches('/').as_bytes().to_vec();
            path.push(b'/');
            path.extend_from_slice(command);
            path.extend_from_slice(suffix.as_bytes());
            if let Some(bytes) = env.read_file(&path) {
                for word in parse_completion_file(&bytes) {
                    specs.insert(word);
                }
                break;
            }
        }
    }
    specs.into_iter().collect()
}

fn parse_completion_file(bytes: &[u8]) -> Vec<Vec<u8>> {
    let mut words = Vec::new();
    for line in bytes.split(|byte| *byte == b'\n') {
        let mut mut_line = line;
        while mut_line.first().is_some_and(u8::is_ascii_whitespace) {
            mut_line = &mut_line[1..];
        }
        if mut_line.is_empty() || mut_line[0] == b'#' {
            continue;
        }
        if let Some(hash) = mut_line.iter().position(|byte| *byte == b'#')
            && hash > 0
            && mut_line[hash - 1].is_ascii_whitespace()
        {
            mut_line = &mut_line[..hash];
        }
        for word in mut_line.split(|byte| byte.is_ascii_whitespace()) {
            if !word.is_empty() {
                words.push(word.to_vec());
            }
        }
    }
    words
}

fn path_executables(env: &dyn CompleteEnv) -> Vec<Vec<u8>> {
    let mut executables = BTreeSet::new();
    for dir in env.path_dirs() {
        for entry in env.list_dir(&dir) {
            let path = join_path(&dir, &entry);
            if let Some(mode) = env.stat_mode(&path)
                && mode & 0o111 != 0
                && mode & DMDIR == 0
            {
                executables.insert(entry);
            }
        }
    }
    executables.into_iter().collect()
}

fn path_candidates(word: &[u8], env: &dyn CompleteEnv) -> Vec<Vec<u8>> {
    if word.first().is_some_and(|byte| *byte == b'\'' || *byte == b'"') {
        return Vec::new();
    }
    let (dir, prepend, name_prefix) = split_path_word(word);
    let hide_dot = !name_prefix.starts_with(b".");
    let mut out = Vec::new();
    for entry in env.list_dir(&dir) {
        if hide_dot && entry.first().is_some_and(|byte| *byte == b'.') {
            continue;
        }
        if !entry.starts_with(&name_prefix) {
            continue;
        }
        let full = join_path(&dir, &entry);
        let is_dir = env.stat_mode(&full).is_some_and(|mode| mode & DMDIR != 0);
        let mut candidate = Vec::with_capacity(prepend.len() + entry.len() + 1);
        candidate.extend_from_slice(&prepend);
        candidate.extend_from_slice(&entry);
        if is_dir {
            candidate.push(b'/');
        }
        out.push(quote_rc_bytes(&candidate).into_owned());
    }
    out
}

fn split_path_word(word: &[u8]) -> (Vec<u8>, Vec<u8>, Vec<u8>) {
    if word.ends_with(b"/") {
        let dir = if word.len() == 1 { b"/".to_vec() } else { word[..word.len() - 1].to_vec() };
        return (dir, word.to_vec(), Vec::new());
    }
    match word.iter().rposition(|byte| *byte == b'/') {
        None => (b".".to_vec(), Vec::new(), word.to_vec()),
        Some(0) => (b"/".to_vec(), b"/".to_vec(), word[1..].to_vec()),
        Some(index) => (
            word[..index].to_vec(),
            word[..=index].to_vec(),
            word[index + 1..].to_vec(),
        ),
    }
}

fn join_path(dir: &[u8], entry: &[u8]) -> Vec<u8> {
    if dir == b"." {
        return entry.to_vec();
    }
    let mut path = Vec::with_capacity(dir.len() + 1 + entry.len());
    path.extend_from_slice(dir);
    if !path.ends_with(b"/") {
        path.push(b'/');
    }
    path.extend_from_slice(entry);
    path
}

#[cfg(test)]
mod tests {
    #![allow(clippy::field_reassign_with_default)]
    use std::collections::BTreeMap;

    use super::*;
    use crate::config::RcConfig;

    #[derive(Default)]
    struct MockEnv {
        vars: Vec<Vec<u8>>,
        functions: Vec<Vec<u8>>,
        path_dirs: Vec<Vec<u8>>,
        dirs: BTreeMap<Vec<u8>, Vec<Vec<u8>>>,
        modes: BTreeMap<Vec<u8>, u32>,
        files: BTreeMap<Vec<u8>, Vec<u8>>,
    }

    impl CompleteEnv for MockEnv {
        fn env_vars(&self) -> Vec<Vec<u8>> {
            self.vars.clone()
        }
        fn functions(&self) -> Vec<Vec<u8>> {
            self.functions.clone()
        }
        fn path_dirs(&self) -> Vec<Vec<u8>> {
            self.path_dirs.clone()
        }
        fn list_dir(&self, dir: &[u8]) -> Vec<Vec<u8>> {
            self.dirs.get(dir).cloned().unwrap_or_default()
        }
        fn stat_mode(&self, path: &[u8]) -> Option<u32> {
            self.modes.get(path).copied()
        }
        fn read_file(&self, path: &[u8]) -> Option<Vec<u8>> {
            self.files.get(path).cloned()
        }
    }

    fn mock() -> MockEnv {
        let mut env = MockEnv::default();
        env.vars = vec![b"path".to_vec(), b"home".to_vec(), b"prompt".to_vec(), b"status".to_vec()];
        env.functions = vec![b"myfn".to_vec(), b"prompt".to_vec()];
        env.path_dirs = vec![b"/bin".to_vec()];
        env.dirs.insert(
            b"/bin".to_vec(),
            vec![b"ls".to_vec(), b"git".to_vec(), b"notexec".to_vec(), b"echo".to_vec()],
        );
        env.modes.insert(b"/bin/ls".to_vec(), 0o755);
        env.modes.insert(b"/bin/git".to_vec(), 0o755);
        env.modes.insert(b"/bin/echo".to_vec(), 0o755);
        env.modes.insert(b"/bin/notexec".to_vec(), 0o644);
        env.dirs.insert(
            b".".to_vec(),
            vec![b"foo".to_vec(), b"bar dir".to_vec(), b"script".to_vec(), b".hidden".to_vec()],
        );
        env.modes.insert(b"foo".to_vec(), 0o644);
        env.modes.insert(b"bar dir".to_vec(), DMDIR | 0o755);
        env.modes.insert(b"script".to_vec(), 0o755);
        env.modes.insert(b".hidden".to_vec(), 0o644);
        env.dirs.insert(b"sub".to_vec(), vec![b"file.txt".to_vec(), b"deep".to_vec()]);
        env.modes.insert(b"sub/file.txt".to_vec(), 0o644);
        env.modes.insert(b"sub/deep".to_vec(), DMDIR | 0o755);
        env
    }

    fn complete_at(line: &str, env: &MockEnv) -> Option<Completion> {
        complete(line, line.len(), env, &RcConfig::default())
    }

    fn candidates(line: &str, env: &MockEnv) -> Vec<String> {
        complete_at(line, env)
            .map(|completion| {
                completion
                    .candidates
                    .iter()
                    .map(|candidate| String::from_utf8_lossy(candidate).into_owned())
                    .collect()
            })
            .unwrap_or_default()
    }

    #[test]
    fn completes_builtins_functions_and_path_executables() {
        let env = mock();
        assert_eq!(candidates("wh", &env), vec!["whatis"]);
        assert_eq!(candidates("my", &env), vec!["myfn"]);
        assert_eq!(candidates("gi", &env), vec!["git"]);
        assert_eq!(candidates("no", &env), Vec::<String>::new(), "non-executables skipped");
        assert_eq!(candidates("e", &env), vec!["echo", "eval", "exec", "exit"]);
        let completion = complete_at("e", &env).expect("candidates");
        assert_eq!(completion.common_prefix, b"e");
        assert_eq!(completion.start, 0);
        assert_eq!(completion.end, 1);
    }

    #[test]
    fn command_position_after_pipe_and_separator() {
        let env = mock();
        assert_eq!(candidates("ls | gi", &env), vec!["git"]);
        assert_eq!(candidates("ls; wh", &env), vec!["whatis"]);
        assert_eq!(candidates("ls && my", &env), vec!["myfn"]);
        assert_eq!(candidates("gi status", &env), Vec::<String>::new(), "argument not command");
    }

    #[test]
    fn completes_env_variables_after_dollar_count_and_dquote() {
        let env = mock();
        let completion = complete_at("echo $pa", &env).expect("vars");
        assert_eq!(completion.start, 5);
        assert_eq!(completion.end, 8);
        assert_eq!(completion.candidates, vec![b"$path".to_vec()]);
        assert_eq!(completion.common_prefix, b"$path");
        assert_eq!(candidates("echo $p", &env), vec!["$path", "$prompt"]);
        assert_eq!(candidates("echo $#h", &env), vec!["$#home"]);
        assert_eq!(candidates("echo $\"st", &env), vec!["$\"status"]);
        assert_eq!(complete_at("echo $", &env).expect("all").start, 5);
    }

    #[test]
    fn completes_relative_paths_and_hides_dotfiles() {
        let env = mock();
        assert_eq!(candidates("cat f", &env), vec!["foo"]);
        assert_eq!(candidates("cat b", &env), vec!["'bar dir/'"]);
        assert_eq!(candidates("cat .", &env), vec![".hidden"]);
        let completion = complete_at("cat b", &env).expect("dir");
        assert_eq!(completion.start, 4);
        assert_eq!(completion.end, 5);
    }

    #[test]
    fn completes_subdirectories_with_trailing_slash_and_quoting() {
        let env = mock();
        assert_eq!(candidates("cat sub/f", &env), vec!["sub/file.txt"]);
        assert_eq!(candidates("cat sub/", &env), vec!["sub/deep/", "sub/file.txt"]);
        let completion = complete_at("cat sub/d", &env).expect("deep");
        assert_eq!(completion.start, 4);
        assert_eq!(completion.candidates, vec![b"sub/deep/".to_vec()]);
    }

    #[test]
    fn completes_absolute_paths() {
        let env = mock();
        assert_eq!(candidates("cat /bi", &env), Vec::<String>::new());
        assert_eq!(candidates("/bin/ec", &env), vec!["/bin/echo"]);
        assert_eq!(candidates("cat /bin/ec", &env), vec!["/bin/echo"]);
    }

    #[test]
    fn builtin_subcommand_and_flag_tables_complete() {
        let env = mock();
        assert_eq!(candidates("r9-rebuild sw", &env), vec!["switch"]);
        assert_eq!(candidates("git sta", &env), vec!["stash", "status"]);
        assert_eq!(candidates("git --on", &env), vec!["--oneline"]);
        assert_eq!(candidates("starship pri", &env), vec!["print-config"]);
        assert_eq!(candidates("ls -l", &env), vec!["-l"]);
        assert_eq!(candidates("bind -", &env), vec!["--help", "-a", "-b", "-c", "-q"]);
        assert_eq!(candidates("mount -a", &env), vec!["-a"]);
        assert_eq!(candidates("domctl re", &env), vec!["reload", "restart"]);
    }

    #[test]
    fn completion_spec_files_load_from_configured_dirs() {
        let mut env = mock();
        env.files.insert(
            b"/lib/rc/completions/domctl".to_vec(),
            b"# domctl words\nstart stop\trestart\nstatus\n".to_vec(),
        );
        assert_eq!(candidates("domctl st", &env), vec!["start", "status", "stop"]);
        let mut config = RcConfig::default();
        config.completions_dirs = vec!["/custom/comp".to_string()];
        env.files.insert(b"/custom/comp/mytool".to_vec(), b"alpha beta\n".to_vec());
        let completion = complete("mytool al", 9, &env, &config).expect("custom spec");
        assert_eq!(completion.candidates, vec![b"alpha".to_vec()]);
        let disabled = complete("mytool al", 9, &env, &{
            let mut c = RcConfig::default();
            c.completions_enable = false;
            c
        });
        assert_eq!(disabled, None);
    }

    #[test]
    fn completion_with_no_match_is_none() {
        let env = mock();
        assert!(complete_at("zzzzzz", &env).is_none());
        assert!(complete_at("cat /nope/x", &env).is_none());
        assert!(complete("echo hi", 999, &env, &RcConfig::default()).is_none());
    }

    #[test]
    fn longest_common_prefix_and_menu_navigation() {
        assert_eq!(longest_common_prefix(&[]), b"");
        assert_eq!(longest_common_prefix(&[b"alpha".to_vec()]), b"alpha");
        assert_eq!(
            longest_common_prefix(&[b"status".to_vec(), b"stash".to_vec()]),
            b"sta"
        );
        assert_eq!(
            longest_common_prefix(&[b"alpha".to_vec(), b"beta".to_vec()]),
            b""
        );
        let mut menu = CompletionMenu::new(vec![b"a".to_vec(), b"b".to_vec(), b"c".to_vec()]);
        assert_eq!(menu.selected_candidate(), Some(&b"a"[..]));
        menu.next();
        assert_eq!(menu.selected_candidate(), Some(&b"b"[..]));
        menu.next();
        menu.next();
        assert_eq!(menu.selected_candidate(), Some(&b"a"[..]), "wraps forward");
        menu.prev();
        assert_eq!(menu.selected_candidate(), Some(&b"c"[..]), "wraps backward");
        menu.select(99);
        assert_eq!(menu.selected_candidate(), Some(&b"c"[..]));
        let completion = complete_at("git sta", &env_mock()).expect("git");
        let menu = completion.menu();
        assert_eq!(menu.candidates.len(), 2);
        assert_eq!(menu.selected, 0);
    }

    fn env_mock() -> MockEnv {
        mock()
    }

    #[test]
    fn quoted_directories_keep_trailing_slash_inside_quotes() {
        let env = mock();
        let completion = complete_at("cat 'bar", &env);
        assert!(completion.is_none(), "completion does not re-quote an open quote");
        let quoted = quote_rc_bytes(b"bar dir/");
        assert_eq!(quoted.as_ref(), b"'bar dir/'");
        assert_eq!(candidates("cat ba", &env), vec!["'bar dir/'"]);
    }
}
