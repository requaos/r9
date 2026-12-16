//! `mk` — Plan 9's dependency engine: assignments with word lists,
//! `<include`, `:` rules, `%` and `&` metarules, `:R:` regular-expression
//! rules, the `:V: :D: :Q: :N: :E:` attributes, cycle detection and
//! recipe dispatch through a [`ShellRunner`].

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Write;
use std::process::{Command, Stdio};
use std::time::SystemTime;

use super::regex::{self, Match, Regex};

/// A rule's attributes: the letters between the two colons.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Attrs {
    pub delete: bool,
    pub no_min_use: bool,
    pub no_virt: bool,
    pub no_rec: bool,
    pub quiet: bool,
    pub regex: bool,
    pub update: bool,
    pub virtual_target: bool,
    pub program: Option<String>,
}

impl Attrs {
    fn merge(&mut self, other: &Attrs) {
        self.delete |= other.delete;
        self.no_min_use |= other.no_min_use;
        self.no_virt |= other.no_virt;
        self.no_rec |= other.no_rec;
        self.quiet |= other.quiet;
        self.regex |= other.regex;
        self.update |= other.update;
        self.virtual_target |= other.virtual_target;
        if other.program.is_some() {
            self.program = other.program.clone();
        }
    }
}

/// One parsed rule.
#[derive(Clone, Debug)]
pub struct Rule {
    pub targets: Vec<String>,
    pub prereqs: Vec<String>,
    pub recipe: String,
    pub attrs: Attrs,
    pub meta: bool,
    pub source: String,
    pub line: usize,
}

impl Rule {
    fn has_effect(&self) -> bool {
        !self.recipe.trim().is_empty() || !self.prereqs.is_empty()
    }
}

/// One recipe, as the engine hands it to a shell.
#[derive(Clone, Debug)]
pub struct RecipeJob {
    pub root: std::path::PathBuf,
    pub targets: Vec<String>,
    pub prereqs: Vec<String>,
    pub new_prereqs: Vec<String>,
    pub stem: String,
    /// The recipe as written: the shell, not mk, expands it.
    pub recipe: String,
    /// What mk prints for the recipe (Harvey's `shprint`).
    pub display: String,
    /// Every exported variable as a list of words.
    pub env: BTreeMap<String, Vec<String>>,
    /// The shell program: `$MKSHELL`, else /bin/rc (/bin/sh on a host without rc).
    pub shell: String,
    pub quiet: bool,
    pub no_min_use: bool,
    pub delete: bool,
    pub virtual_target: bool,
}

/// How a list is written into a child's environment.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EnvEncoding {
    /// Plan 9 `/env`: words separated by NUL.
    Nul,
    /// plan9port rc on a Unix host: words separated by `\x01`.
    CtrlA,
    /// A shell without lists: words separated by a blank.
    Space,
}

/// The exact process a recipe becomes: program, argv, stdin, environment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ShellPlan {
    pub program: String,
    pub args: Vec<String>,
    pub stdin: String,
    /// `None` removes the variable (an empty list, as Harvey's `exportenv`).
    pub env: Vec<(String, Option<String>)>,
}

fn is_rc(shell: &str) -> bool {
    shell.rsplit('/').next() == Some("rc")
}

fn native_encoding(shell: &str) -> EnvEncoding {
    if cfg!(target_os = "r9") {
        EnvEncoding::Nul
    } else if is_rc(shell) {
        EnvEncoding::CtrlA
    } else {
        EnvEncoding::Space
    }
}

/// A list's environment value; `None` when no word is non-empty.
pub fn encode_list(words: &[String], encoding: EnvEncoding) -> Option<String> {
    let sep = match encoding {
        EnvEncoding::Nul => "\0",
        EnvEncoding::CtrlA => "\x01",
        EnvEncoding::Space => " ",
    };
    let kept: Vec<&str> = words.iter().map(String::as_str).filter(|w| !w.is_empty()).collect();
    if kept.is_empty() { None } else { Some(kept.join(sep)) }
}

fn encode_env(
    env: &BTreeMap<String, Vec<String>>,
    encoding: EnvEncoding,
) -> Vec<(String, Option<String>)> {
    env.iter().map(|(name, words)| (name.clone(), encode_list(words, encoding))).collect()
}

/// `rc -I [-e]` reading `script` on stdin (`plan9.c` execsh); `sh [-e]` likewise.
fn plan_for(
    shell: &str,
    error_exit: bool,
    script: &str,
    env: &BTreeMap<String, Vec<String>>,
    encoding: EnvEncoding,
) -> ShellPlan {
    let mut args = Vec::new();
    if is_rc(shell) {
        args.push("-I".to_string());
    }
    if error_exit {
        args.push("-e".to_string());
    }
    ShellPlan {
        program: shell.to_string(),
        args,
        stdin: script.to_string(),
        env: encode_env(env, encoding),
    }
}

impl RecipeJob {
    /// The process this recipe runs as, with this platform's list encoding.
    pub fn shell_plan(&self) -> ShellPlan {
        self.shell_plan_with(native_encoding(&self.shell))
    }

    pub fn shell_plan_with(&self, encoding: EnvEncoding) -> ShellPlan {
        plan_for(&self.shell, !self.no_min_use, &self.recipe, &self.env, encoding)
    }
}

impl ShellPlan {
    /// Run the plan in `dir`; `capture` collects stdout.
    pub fn run(&self, dir: &std::path::Path, capture: bool) -> Result<Vec<u8>, String> {
        let mut command = Command::new(&self.program);
        command.args(&self.args).current_dir(dir).stdin(Stdio::piped());
        command.stdout(if capture { Stdio::piped() } else { Stdio::inherit() });
        for (name, value) in &self.env {
            match value {
                Some(value) => command.env(name, value),
                None => command.env_remove(name),
            };
        }
        let mut child = command.spawn().map_err(|e| format!("{}: {e}", self.program))?;
        if let Some(mut stdin) = child.stdin.take() {
            let _ = stdin.write_all(self.stdin.as_bytes());
        }
        let output = child.wait_with_output().map_err(|e| e.to_string())?;
        if output.status.success() {
            Ok(output.stdout)
        } else {
            Err(match output.status.code() {
                Some(code) => format!("exit status {code}"),
                None => "killed".to_string(),
            })
        }
    }
}

/// What runs a recipe: the host shell in production, a recorder in tests.
pub trait ShellRunner {
    fn run(&mut self, job: &RecipeJob) -> Result<(), String>;
}

/// A runner that can take independent recipes together.
pub trait BatchRunner: ShellRunner {
    /// Run the jobs of one dependency level; results line up with `jobs`.
    fn run_batch(&mut self, jobs: &[RecipeJob]) -> Vec<Result<(), String>> {
        jobs.iter().map(|job| self.run(job)).collect()
    }
}

/// The recipe each independent job runs, for dry-run reports and tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Action {
    pub targets: Vec<String>,
    pub prereqs: Vec<String>,
    pub new_prereqs: Vec<String>,
    pub stem: String,
    pub recipe: String,
}

/// What a build did.
#[derive(Clone, Debug, Default)]
pub struct BuildReport {
    pub actions: Vec<Action>,
    pub errors: Vec<String>,
    pub up_to_date: bool,
}

struct Resolved {
    rule_index: Option<usize>,
    prereqs: Vec<String>,
    recipe: String,
    attrs: Attrs,
    stem: String,
    captures: Vec<String>,
    all_targets: Vec<String>,
}

struct Node {
    name: String,
    prereqs: Vec<usize>,
    recipe: String,
    attrs: Attrs,
    stem: String,
    captures: Vec<String>,
    all_targets: Vec<String>,
    rule_index: Option<usize>,
    time: Option<SystemTime>,
    virtual_target: bool,
    no_recipe: bool,
}

struct Graph {
    nodes: Vec<Node>,
    by_name: HashMap<String, usize>,
    levels: Vec<Vec<usize>>,
}

/// The engine: parsed variables and rules, then one graph per build.
pub struct MkEngine {
    pub root: std::path::PathBuf,
    pub vars: BTreeMap<String, Vec<String>>,
    pub rules: Vec<Rule>,
    pub metarules: Vec<Rule>,
    pub default_targets: Vec<String>,
    pub aflag: bool,
    pub nflag: bool,
    pub tflag: bool,
    pub kflag: bool,
    pub explain: bool,
    overrides: HashSet<String>,
    /// Variables the mkfile or command line set (Harvey's `S_WESET`).
    weset: HashSet<String>,
    /// Variables assigned with the `U` attribute (`S_NOEXPORT`).
    noexport: HashSet<String>,
}

/// The variables mk sets for every recipe (`env.c` myenv).
const INTERNAL_VARS: &[&str] = &[
    "target",
    "stem",
    "prereq",
    "pid",
    "nproc",
    "newprereq",
    "alltarget",
    "newmember",
    "stem0",
    "stem1",
    "stem2",
    "stem3",
    "stem4",
    "stem5",
    "stem6",
    "stem7",
    "stem8",
    "stem9",
];

fn is_var_name(name: &str) -> bool {
    !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Lines joined across backslash-newlines, with an unquoted `#` comment cut.
fn assemble_header(lines: &[&str], i: &mut usize) -> String {
    let mut out = String::new();
    loop {
        let line = lines[*i].strip_suffix('\r').unwrap_or(lines[*i]);
        *i += 1;
        let (text, continued) = strip_comment(line);
        if continued && *i < lines.len() {
            out.push_str(text.strip_suffix('\\').unwrap_or(text));
            continue;
        }
        out.push_str(text);
        return out;
    }
}

/// The text before an unquoted `#`, and whether it ends in a backslash.
fn strip_comment(line: &str) -> (&str, bool) {
    let mut quote = None;
    let mut chars = line.char_indices().peekable();
    while let Some((at, c)) = chars.next() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '\\') => {
                chars.next();
            }
            (None, '#') => return (&line[..at], line.ends_with('\\')),
            _ => {}
        }
    }
    (line, line.ends_with('\\'))
}

impl MkEngine {
    pub fn new(root: impl Into<std::path::PathBuf>) -> MkEngine {
        MkEngine {
            root: root.into(),
            vars: BTreeMap::new(),
            rules: Vec::new(),
            metarules: Vec::new(),
            default_targets: Vec::new(),
            aflag: false,
            nflag: false,
            tflag: false,
            kflag: false,
            explain: false,
            overrides: HashSet::new(),
            weset: HashSet::new(),
            noexport: HashSet::new(),
        }
    }

    /// Import the environment, as `readenv` does: on r9 from `/env`, whose
    /// NUL-separated values are lists; elsewhere one word per variable.
    pub fn with_env(root: impl Into<std::path::PathBuf>) -> MkEngine {
        let mut engine = MkEngine::new(root);
        for (name, words) in read_environment() {
            if is_var_name(&name)
                && !name.starts_with(|c: char| c.is_ascii_digit())
                && !INTERNAL_VARS.contains(&name.as_str())
            {
                engine.vars.insert(name, words);
            }
        }
        engine
    }

    /// A command-line `NAME=value` beats assignments in the mkfile.
    pub fn override_var(&mut self, name: &str, value: &str) {
        self.overrides.insert(name.to_string());
        self.weset.insert(name.to_string());
        let value = self.substitute_backquotes(value).unwrap_or_else(|_| value.to_string());
        self.vars.insert(name.to_string(), self.expand_words(&value));
    }

    pub fn parse_file(&mut self, path: &str) -> Result<(), String> {
        let full = self.root.join(path);
        let text = std::fs::read_to_string(&full).map_err(|e| format!("{path}: {e}"))?;
        self.parse_text(path, &text)
    }

    pub fn parse_text(&mut self, source: &str, text: &str) -> Result<(), String> {
        let lines: Vec<&str> = text.split('\n').collect();
        let mut current: Option<usize> = None;
        let mut i = 0;
        while i < lines.len() {
            let line = lines[i].strip_suffix('\r').unwrap_or(lines[i]);
            let line_no = i + 1;
            // A recipe (`rbody`): lines led by a blank, less that blank, or by `#`.
            if let Some(index) = current {
                if let Some(body) = line.strip_prefix([' ', '\t']) {
                    self.rules[index].recipe.push_str(body);
                    self.rules[index].recipe.push('\n');
                    i += 1;
                    continue;
                }
                if line.starts_with('#') {
                    self.rules[index].recipe.push_str(line);
                    self.rules[index].recipe.push('\n');
                    i += 1;
                    continue;
                }
                current = None;
            }
            let header = assemble_header(&lines, &mut i);
            if header.trim().is_empty() {
                continue;
            }
            let header = self
                .substitute_backquotes(&header)
                .map_err(|e| format!("{source}:{line_no}: {e}"))?;
            let trimmed = header.trim();
            let mut quoted = false;
            let mut quote = '\0';
            let mut sep_at = None;
            let mut sep = '\0';
            for (at, c) in trimmed.char_indices() {
                if quoted {
                    if c == quote {
                        quoted = false;
                    }
                    continue;
                }
                match c {
                    '\'' | '"' => {
                        quoted = true;
                        quote = c;
                    }
                    ':' | '=' | '<' => {
                        sep_at = Some(at);
                        sep = c;
                        break;
                    }
                    _ => {}
                }
            }
            let Some(at) = sep_at else {
                return Err(format!("{source}:{line_no}: expected one of :<="));
            };
            let head = trimmed[..at].trim_end();
            let mut rest = &trimmed[at + 1..];
            match sep {
                '=' => {
                    let words = self.expand_words(head);
                    if words.len() != 1 {
                        return Err(format!("{source}:{line_no}: one variable on the left of ="));
                    }
                    let name = words[0].clone();
                    // `NAME=U=value`: attributes end at an `=` before any of `' \t`.
                    let mut unexported = false;
                    if let Some(end) = rest.find(['\'', '=', ' ', '\t'])
                        && rest.as_bytes()[end] == b'='
                    {
                        for c in rest[..end].chars() {
                            if c != 'U' {
                                return Err(format!("{source}:{line_no}: unknown attribute '{c}'"));
                            }
                            unexported = true;
                        }
                        rest = &rest[end + 1..];
                    }
                    if !self.overrides.contains(&name) {
                        let value = self.expand_words(rest);
                        self.vars.insert(name.clone(), value);
                        self.weset.insert(name.clone());
                    }
                    if unexported {
                        self.noexport.insert(name);
                    }
                }
                '<' => {
                    let mut target = rest.trim();
                    if let Some(cmd) = target.strip_prefix('|') {
                        // `<|command` includes a program's output; running it is
                        // the shell's business, and an absent one is skipped.
                        let words = self.expand_words(cmd);
                        let text = self.run_include_program(&words.join(" "));
                        match text {
                            Ok(text) => self.parse_text(cmd, &text)?,
                            Err(e) => {
                                if self.explain {
                                    eprintln!("mk: warning: skipping include program {cmd}: {e}");
                                }
                            }
                        }
                        continue;
                    }
                    target = target.trim();
                    if target.is_empty() {
                        return Err(format!("{source}:{line_no}: missing include file"));
                    }
                    let words = self.expand_words(target);
                    let name = words.first().cloned().unwrap_or_default();
                    match self.parse_file(&name) {
                        Ok(()) => {}
                        Err(_) => {
                            if self.explain {
                                eprintln!("mk: warning: skipping missing include file {name}");
                            }
                        }
                    }
                }
                ':' => {
                    let mut attrs = Attrs::default();
                    if !rest.is_empty() && !rest.starts_with(' ') && !rest.starts_with('\t') {
                        let consumed = parse_attrs_consuming(rest, &mut attrs)?;
                        rest = &rest[consumed..];
                    }
                    let targets = self.expand_words(head);
                    if targets.is_empty() || targets.iter().all(String::is_empty) {
                        return Err(format!("{source}:{line_no}: no target on the left of :"));
                    }
                    let prereqs = self.expand_words(rest);
                    let meta =
                        attrs.regex || targets.iter().any(|t| t.contains('%') || t.contains('&'));
                    let rule_index = self.rules.len();
                    self.rules.push(Rule {
                        targets: targets.clone(),
                        prereqs,
                        recipe: String::new(),
                        attrs,
                        meta,
                        source: source.to_string(),
                        line: line_no,
                    });
                    if meta {
                        self.metarules.push(self.rules[rule_index].clone());
                    } else if self.default_targets.is_empty() {
                        self.default_targets =
                            targets.iter().filter(|t| !t.is_empty()).cloned().collect();
                    }
                    current = Some(rule_index);
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The shell recipes run under: `$MKSHELL` if set, else the system's.
    pub fn shell_program(&self) -> String {
        match self.var_words("MKSHELL") {
            Some(words) => words[0].clone(),
            None => default_shell().to_string(),
        }
    }

    /// The variables a child sees (`execinit`): all but the `U` ones.
    fn exported_vars(&self) -> BTreeMap<String, Vec<String>> {
        self.vars
            .iter()
            .filter(|(name, _)| !self.noexport.contains(*name))
            .map(|(name, words)| (name.clone(), words.clone()))
            .collect()
    }

    /// Run `command` on the shell's stdin without `-e`, as `execsh(0, ...)`.
    fn run_shell_capture(&self, command: &str) -> Result<String, String> {
        let shell = self.shell_program();
        let mut script = command.to_string();
        script.push('\n');
        let plan = plan_for(&shell, false, &script, &self.exported_vars(), native_encoding(&shell));
        let out = plan.run(&self.root, true)?;
        Ok(String::from_utf8_lossy(&out).into_owned())
    }

    fn run_include_program(&self, command: &str) -> Result<String, String> {
        self.run_shell_capture(command)
    }

    /// Replace each `` `{cmd} `` (or `` `cmd` ``) outside single quotes by the
    /// command's output, less one trailing newline (`lex.c` bquote).
    pub fn substitute_backquotes(&self, line: &str) -> Result<String, String> {
        if !line.contains('`') {
            return Ok(line.to_string());
        }
        let chars: Vec<char> = line.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '\'' {
                out.push(c);
                i += 1;
                while i < chars.len() {
                    out.push(chars[i]);
                    i += 1;
                    if chars[i - 1] == '\'' {
                        break;
                    }
                }
                continue;
            }
            if c == '\\' && i + 1 < chars.len() {
                out.push(c);
                out.push(chars[i + 1]);
                i += 2;
                continue;
            }
            if c != '`' {
                out.push(c);
                i += 1;
                continue;
            }
            i += 1;
            while i < chars.len() && (chars[i] == ' ' || chars[i] == '\t') {
                i += 1;
            }
            let term = if i < chars.len() && chars[i] == '{' {
                i += 1;
                '}'
            } else {
                '`'
            };
            let mut depth = 1;
            let mut command = String::new();
            let mut closed = false;
            while i < chars.len() {
                let c = chars[i];
                i += 1;
                if c == '{' && term == '}' {
                    depth += 1;
                }
                if c == term {
                    depth -= 1;
                    if depth == 0 {
                        closed = true;
                        break;
                    }
                }
                command.push(c);
                if c == '\'' {
                    while i < chars.len() {
                        command.push(chars[i]);
                        i += 1;
                        if chars[i - 1] == '\'' {
                            break;
                        }
                    }
                }
            }
            if !closed {
                return Err(format!("missing closing {term} after `"));
            }
            let output = self.run_shell_capture(&command)?;
            out.push_str(output.strip_suffix('\n').unwrap_or(&output));
        }
        Ok(out)
    }

    fn var_words(&self, name: &str) -> Option<Vec<String>> {
        let words = self.vars.get(name)?;
        if words.iter().any(|w| !w.is_empty()) { Some(words.clone()) } else { None }
    }

    fn expand_ref(&self, content: &str) -> Option<Vec<String>> {
        let (name, sub) = match content.split_once(':') {
            Some((name, sub)) => (name, Some(sub)),
            None => (content, None),
        };
        let words = self.var_words(name)?;
        let Some(sub) = sub else {
            return Some(words);
        };
        let (pattern, replacement) = sub.split_once('=')?;
        Some(words.iter().map(|word| substitute_word(word, pattern, replacement)).collect())
    }

    /// Split a value into words, expanding variables and quotes.
    pub fn expand_words(&self, text: &str) -> Vec<String> {
        let chars: Vec<char> = text.chars().collect();
        let mut out = Vec::new();
        let mut word = String::new();
        let mut started = false;
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            match c {
                ' ' | '\t' | '\n' => {
                    if started {
                        out.push(std::mem::take(&mut word));
                        started = false;
                    }
                    i += 1;
                }
                '\'' => {
                    started = true;
                    i += 1;
                    while i < chars.len() && chars[i] != '\'' {
                        word.push(chars[i]);
                        i += 1;
                    }
                    i += 1;
                }
                '"' => {
                    started = true;
                    i += 1;
                    while i < chars.len() && chars[i] != '"' {
                        if chars[i] == '\\' && i + 1 < chars.len() {
                            i += 1;
                            word.push(chars[i]);
                        } else if chars[i] == '$' {
                            let (value, used) = self.expand_at(&chars, i);
                            match value {
                                Some(words) => {
                                    append_words(&mut word, &mut out, &mut started, &words)
                                }
                                None => word.extend(&chars[i..i + used]),
                            }
                            i += used;
                            continue;
                        } else {
                            word.push(chars[i]);
                        }
                        i += 1;
                    }
                    i += 1;
                }
                '\\' => {
                    if i + 1 < chars.len() {
                        if chars[i + 1].is_ascii_digit() {
                            // Regex rules keep \1…\9 for the match expander.
                            word.push('\\');
                        }
                        word.push(chars[i + 1]);
                        started = true;
                        i += 2;
                    } else {
                        i += 1;
                    }
                }
                '$' => {
                    let (value, used) = self.expand_at(&chars, i);
                    match value {
                        Some(words) => {
                            append_words(&mut word, &mut out, &mut started, &words);
                            i += used;
                        }
                        None => {
                            word.extend(&chars[i..i + used]);
                            started = true;
                            i += used;
                        }
                    }
                }
                _ => {
                    word.push(c);
                    started = true;
                    i += 1;
                }
            }
        }
        if started {
            out.push(word);
        }
        out
    }

    fn expand_at(&self, chars: &[char], at: usize) -> (Option<Vec<String>>, usize) {
        let i = at + 1;
        if i < chars.len() && chars[i] == '{' {
            let mut end = i + 1;
            while end < chars.len() && chars[end] != '}' {
                end += 1;
            }
            let content: String = chars[i + 1..end.min(chars.len())].iter().collect();
            let used = if end < chars.len() { end - at + 1 } else { chars.len() - at };
            return (self.expand_ref(&content), used);
        }
        let mut end = i;
        while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
            end += 1;
        }
        if end == i {
            return (None, 1);
        }
        let name: String = chars[i..end].iter().collect();
        (self.var_words(&name), end - at)
    }

    /// The recipe as mk prints it (`shprint.c`): `$name` and `${name}` are
    /// replaced only for internal variables and ones the mkfile set, never
    /// inside single quotes.  The shell still gets the recipe verbatim.
    pub fn display_recipe(&self, text: &str, env: &BTreeMap<String, Vec<String>>) -> String {
        let chars: Vec<char> = text.chars().collect();
        let mut out = String::new();
        let mut i = 0;
        while i < chars.len() {
            let c = chars[i];
            if c == '\'' {
                out.push(c);
                i += 1;
                while i < chars.len() {
                    out.push(chars[i]);
                    i += 1;
                    if chars[i - 1] == '\'' {
                        if i < chars.len() && chars[i] == '\'' {
                            out.push('\'');
                            i += 1;
                            continue;
                        }
                        break;
                    }
                }
                continue;
            }
            if c != '$' {
                out.push(c);
                i += 1;
                continue;
            }
            let (name, end) = if i + 1 < chars.len() && chars[i + 1] == '{' {
                let close = chars[i + 2..].iter().position(|&c| c == '}').map(|p| i + 2 + p);
                let stop = close.unwrap_or(chars.len());
                (chars[i + 2..stop].iter().collect::<String>(), close.map_or(stop, |c| c + 1))
            } else {
                let mut end = i + 1;
                while end < chars.len()
                    && (chars[end].is_alphanumeric() || chars[end] == '_' || !chars[end].is_ascii())
                {
                    end += 1;
                }
                (chars[i + 1..end].iter().collect::<String>(), end)
            };
            let known = self.weset.contains(&name) || INTERNAL_VARS.contains(&name.as_str());
            match env.get(&name) {
                Some(words) if known => out.push_str(&words.join(" ")),
                _ => out.extend(&chars[i..end]),
            }
            i = end.max(i + 1);
        }
        out
    }

    fn resolve(&self, name: &str) -> Option<Resolved> {
        let explicit: Vec<usize> = self
            .rules
            .iter()
            .enumerate()
            .filter(|(_, r)| !r.meta && r.targets.iter().any(|t| t == name))
            .map(|(i, _)| i)
            .collect();
        if !explicit.is_empty() {
            let mut prereqs = Vec::new();
            let mut recipe = String::new();
            let mut attrs = Attrs::default();
            let mut all_targets = Vec::new();
            let mut rule_index = explicit[0];
            for index in &explicit {
                let rule = &self.rules[*index];
                for target in &rule.targets {
                    if !all_targets.contains(target) {
                        all_targets.push(target.clone());
                    }
                }
                prereqs.extend(rule.prereqs.iter().cloned());
                attrs.merge(&rule.attrs);
                if !rule.recipe.trim().is_empty() {
                    recipe = rule.recipe.clone();
                    rule_index = *index;
                }
            }
            return Some(Resolved {
                rule_index: Some(rule_index),
                prereqs,
                recipe,
                attrs,
                stem: String::new(),
                captures: Vec::new(),
                all_targets,
            });
        }
        let mut fallback: Option<Resolved> = None;
        for rule in &self.metarules {
            if !rule.has_effect() {
                continue;
            }
            let Some((stem, captures, m)) = match_rule(rule, name) else {
                continue;
            };
            let prereqs = rule
                .prereqs
                .iter()
                .map(|p| {
                    if let Some(m) = &m {
                        regex::expand(p, name, m)
                    } else {
                        substitute_pattern(p, &stem)
                    }
                })
                .collect::<Vec<_>>();
            let resolved = Resolved {
                rule_index: Some(
                    self.rules
                        .iter()
                        .position(|r| {
                            r.line == rule.line
                                && r.source == rule.source
                                && r.targets == rule.targets
                        })
                        .unwrap_or(0),
                ),
                prereqs,
                recipe: rule.recipe.clone(),
                attrs: rule.attrs.clone(),
                all_targets: if rule.attrs.regex {
                    vec![name.to_string()]
                } else {
                    rule.targets.iter().map(|t| substitute_pattern(t, &stem)).collect()
                },
                stem,
                captures,
            };
            let all_present = resolved.prereqs.iter().all(|p| self.root.join(p).exists());
            if all_present {
                return Some(resolved);
            }
            if fallback.is_none() {
                fallback = Some(resolved);
            }
        }
        fallback
    }

    fn build_graph(&mut self, targets: &[String]) -> Result<Graph, String> {
        self.metarules = self.rules.iter().filter(|rule| rule.meta).cloned().collect();
        let mut graph = Graph { nodes: Vec::new(), by_name: HashMap::new(), levels: Vec::new() };
        let mut stack = Vec::new();
        for target in targets {
            self.resolve_node(target, &mut graph, &mut stack)?;
        }
        // Longest-path levels: every prerequisite sits in an earlier level.
        let mut level_of = vec![0usize; graph.nodes.len()];
        let mut changed = true;
        let mut guard = 0;
        while changed && guard < graph.nodes.len() + 1 {
            changed = false;
            guard += 1;
            for index in 0..graph.nodes.len() {
                let mut level = level_of[index];
                for &prereq in &graph.nodes[index].prereqs {
                    if level_of[prereq] + 1 > level {
                        level = level_of[prereq] + 1;
                    }
                }
                if level != level_of[index] {
                    level_of[index] = level;
                    changed = true;
                }
            }
        }
        let count = level_of.iter().copied().max().map_or(0, |m| m + 1);
        graph.levels = vec![Vec::new(); count];
        for (index, level) in level_of.into_iter().enumerate() {
            graph.levels[level].push(index);
        }
        Ok(graph)
    }

    fn resolve_node(
        &self,
        name: &str,
        graph: &mut Graph,
        stack: &mut Vec<String>,
    ) -> Result<usize, String> {
        if stack.iter().any(|n| n == name) {
            let mut chain = stack.clone();
            chain.push(name.to_string());
            return Err(format!("mk: cycle in graph detected: {}", chain.join(" -> ")));
        }
        if let Some(&index) = graph.by_name.get(name) {
            return Ok(index);
        }
        let resolved = self.resolve(name);
        let (recipe, attrs, stem, captures, all_targets, rule_index, prereqs) = match resolved {
            Some(r) => {
                (r.recipe, r.attrs, r.stem, r.captures, r.all_targets, r.rule_index, r.prereqs)
            }
            None => (
                String::new(),
                Attrs::default(),
                String::new(),
                Vec::new(),
                vec![name.to_string()],
                None,
                Vec::new(),
            ),
        };
        let time = std::fs::metadata(self.root.join(name)).and_then(|m| m.modified()).ok();
        let index = graph.nodes.len();
        graph.nodes.push(Node {
            name: name.to_string(),
            prereqs: Vec::new(),
            recipe,
            attrs: attrs.clone(),
            stem,
            captures,
            all_targets,
            rule_index,
            time,
            virtual_target: attrs.virtual_target,
            no_recipe: attrs.no_rec,
        });
        graph.by_name.insert(name.to_string(), index);
        stack.push(name.to_string());
        let mut prereq_indices = Vec::new();
        for prereq in &prereqs {
            if prereq.is_empty() {
                continue;
            }
            if prereq == "$" || prereq == "%" {
                continue;
            }
            prereq_indices.push(self.resolve_node(prereq, graph, stack)?);
        }
        stack.pop();
        graph.nodes[index].prereqs = prereq_indices;
        Ok(index)
    }

    fn out_of_date(
        &self,
        graph: &Graph,
        index: usize,
        made_now: &HashSet<usize>,
        executed_keys: &HashMap<(usize, String), usize>,
    ) -> bool {
        let node = &graph.nodes[index];
        if node.virtual_target {
            return true;
        }
        if self.aflag && !node.recipe.trim().is_empty() {
            return true;
        }
        let target_time =
            std::fs::metadata(self.root.join(&node.name)).and_then(|m| m.modified()).ok();
        let Some(target_time) = target_time else {
            return true;
        };
        let _ = executed_keys;
        for &prereq in &node.prereqs {
            if graph.nodes[prereq].virtual_target {
                continue;
            }
            if made_now.contains(&prereq) {
                return true;
            }
            let Some(prereq_time) = std::fs::metadata(self.root.join(&graph.nodes[prereq].name))
                .and_then(|m| m.modified())
                .ok()
            else {
                return true;
            };
            if target_time <= prereq_time {
                return true;
            }
        }
        false
    }

    fn action_for(&self, graph: &Graph, index: usize, made_now: &HashSet<usize>) -> Action {
        let node = &graph.nodes[index];
        let mut prereqs = Vec::new();
        let mut new_prereqs = Vec::new();
        for &p in &node.prereqs {
            let name = graph.nodes[p].name.clone();
            prereqs.push(name.clone());
            if graph.nodes[p].virtual_target || made_now.contains(&p) || node.time.is_none() {
                new_prereqs.push(name);
            }
        }
        let mut action = Action {
            targets: node.all_targets.clone(),
            prereqs,
            new_prereqs,
            stem: node.stem.clone(),
            recipe: String::new(),
        };
        action.recipe = self.display_recipe(&node.recipe, &self.job_env(node, &action, 0));
        action
    }

    /// The recipe's environment (`buildenv`): every exported variable and
    /// mk's own, all as lists.  `slot` is the job slot, `$nproc`.
    fn job_env(&self, node: &Node, action: &Action, slot: usize) -> BTreeMap<String, Vec<String>> {
        let mut env = self.exported_vars();
        let regex = node.attrs.regex;
        env.insert("target".to_string(), action.targets.clone());
        env.insert("alltarget".to_string(), node.all_targets.clone());
        env.insert("stem".to_string(), vec![if regex { String::new() } else { node.stem.clone() }]);
        env.insert("prereq".to_string(), action.prereqs.clone());
        env.insert("newprereq".to_string(), action.new_prereqs.clone());
        env.insert("newmember".to_string(), archive_members(&action.new_prereqs));
        env.insert("pid".to_string(), vec![std::process::id().to_string()]);
        env.insert("nproc".to_string(), vec![slot.to_string()]);
        for i in 0..10 {
            let value = if regex { node.captures.get(i).cloned() } else { None };
            env.insert(format!("stem{i}"), vec![value.unwrap_or_default()]);
        }
        env
    }

    fn job_for(
        &self,
        graph: &Graph,
        index: usize,
        made_now: &HashSet<usize>,
        slot: usize,
    ) -> RecipeJob {
        let node = &graph.nodes[index];
        let action = self.action_for(graph, index, made_now);
        let env = self.job_env(node, &action, slot);
        RecipeJob {
            root: self.root.clone(),
            targets: action.targets.clone(),
            prereqs: action.prereqs,
            new_prereqs: action.new_prereqs,
            stem: node.stem.clone(),
            recipe: node.recipe.clone(),
            display: action.recipe,
            env,
            shell: self.shell_program(),
            quiet: node.attrs.quiet,
            no_min_use: node.attrs.no_min_use,
            delete: node.attrs.delete,
            virtual_target: node.virtual_target,
        }
    }

    fn check_node(&self, graph: &Graph, index: usize) -> Result<(), String> {
        let node = &graph.nodes[index];
        if node.prereqs.is_empty() {
            let exists = std::fs::metadata(self.root.join(&node.name)).is_ok();
            if !exists && !node.virtual_target && !node.no_recipe && node.recipe.trim().is_empty() {
                return Err(format!("mk: don't know how to make '{}'", node.name));
            }
        }
        Ok(())
    }

    /// Build `targets` in dependency order, one recipe at a time.
    pub fn build(
        &mut self,
        targets: &[String],
        runner: &mut dyn ShellRunner,
    ) -> Result<BuildReport, String> {
        let graph = self.build_graph(targets)?;
        for index in 0..graph.nodes.len() {
            if let Err(e) = self.check_node(&graph, index)
                && !self.kflag
            {
                return Err(e);
            }
        }
        let mut report = BuildReport::default();
        let mut made_now: HashSet<usize> = HashSet::new();
        let mut executed_keys: HashMap<(usize, String), usize> = HashMap::new();
        for level in &graph.levels {
            for &index in level {
                let node = &graph.nodes[index];
                if let (Some(rule), true) = (node.rule_index, !node.recipe.trim().is_empty())
                    && executed_keys.contains_key(&(rule, node.stem.clone()))
                {
                    made_now.insert(index);
                    continue;
                }
                if node.recipe.trim().is_empty() {
                    let exists = std::fs::metadata(self.root.join(&node.name)).is_ok();
                    if exists {
                        continue;
                    }
                    if node.virtual_target || node.no_recipe {
                        made_now.insert(index);
                        continue;
                    }
                    let message = format!("mk: don't know how to make '{}'", node.name);
                    if self.kflag {
                        report.errors.push(message);
                        continue;
                    }
                    return Err(message);
                }
                if !self.out_of_date(&graph, index, &made_now, &executed_keys) {
                    continue;
                }
                let action = self.action_for(&graph, index, &made_now);
                report.actions.push(action);
                if self.tflag {
                    if let Some(target) = node.all_targets.first() {
                        let _ = touch(&self.root.join(target));
                    }
                    made_now.insert(index);
                    if let Some(rule) = node.rule_index {
                        executed_keys.insert((rule, node.stem.clone()), index);
                    }
                    continue;
                }
                if self.nflag {
                    made_now.insert(index);
                    if let Some(rule) = node.rule_index {
                        executed_keys.insert((rule, node.stem.clone()), index);
                    }
                    continue;
                }
                let job = self.job_for(&graph, index, &made_now, 0);
                match runner.run(&job) {
                    Ok(()) => {
                        made_now.insert(index);
                        if let Some(rule) = node.rule_index {
                            executed_keys.insert((rule, node.stem.clone()), index);
                        }
                    }
                    Err(e) => {
                        if node.attrs.delete {
                            for target in &node.all_targets {
                                let _ = std::fs::remove_file(self.root.join(target));
                            }
                        }
                        let message = format!("mk: {}: {e}", node.name);
                        if self.kflag {
                            report.errors.push(message);
                        } else {
                            return Err(message);
                        }
                    }
                }
            }
        }
        report.up_to_date = report.actions.is_empty();
        Ok(report)
    }

    /// Build in dependency levels, handing each level's independent
    /// recipes to the runner together.
    pub fn build_parallel(
        &mut self,
        targets: &[String],
        runner: &mut dyn BatchRunner,
    ) -> Result<BuildReport, String> {
        let graph = self.build_graph(targets)?;
        let mut report = BuildReport::default();
        let mut made_now: HashSet<usize> = HashSet::new();
        let mut executed_keys: HashMap<(usize, String), usize> = HashMap::new();
        for level in &graph.levels {
            let mut jobs: Vec<(usize, RecipeJob)> = Vec::new();
            for &index in level {
                let node = &graph.nodes[index];
                if node.recipe.trim().is_empty() {
                    made_now.insert(index);
                    continue;
                }
                if let (Some(rule), true) = (node.rule_index, !node.recipe.trim().is_empty())
                    && executed_keys.contains_key(&(rule, node.stem.clone()))
                {
                    made_now.insert(index);
                    continue;
                }
                if !self.out_of_date(&graph, index, &made_now, &executed_keys) {
                    continue;
                }
                report.actions.push(self.action_for(&graph, index, &made_now));
                if self.nflag {
                    made_now.insert(index);
                    continue;
                }
                let slot = jobs.len();
                jobs.push((index, self.job_for(&graph, index, &made_now, slot)));
            }
            if jobs.is_empty() {
                continue;
            }
            let batch: Vec<RecipeJob> = jobs.iter().map(|(_, j)| j.clone()).collect();
            let results =
                if self.nflag { vec![Ok(()); batch.len()] } else { runner.run_batch(&batch) };
            for ((index, _), result) in jobs.iter().zip(results) {
                match result {
                    Ok(()) => {
                        made_now.insert(*index);
                        if let Some(rule) = graph.nodes[*index].rule_index {
                            executed_keys.insert((rule, graph.nodes[*index].stem.clone()), *index);
                        }
                    }
                    Err(e) => {
                        let message = format!("mk: {}: {e}", graph.nodes[*index].name);
                        if !self.kflag {
                            return Err(message);
                        }
                        report.errors.push(message);
                    }
                }
            }
        }
        report.up_to_date = report.actions.is_empty();
        Ok(report)
    }
}

fn parse_attrs_consuming(text: &str, attrs: &mut Attrs) -> Result<usize, String> {
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let c = bytes[i] as char;
        match c {
            ':' => return Ok(i + 1),
            'D' => attrs.delete = true,
            'E' => attrs.no_min_use = true,
            'n' => attrs.no_virt = true,
            'N' => attrs.no_rec = true,
            'Q' => attrs.quiet = true,
            'R' => attrs.regex = true,
            'U' => attrs.update = true,
            'V' => attrs.virtual_target = true,
            'P' => {
                let Some(end) = text[i + 1..].find(':') else {
                    return Err("missing trailing : after :P".to_string());
                };
                let program = &text[i + 1..i + 1 + end];
                if program.is_empty() {
                    return Err("missing program after :P".to_string());
                }
                attrs.program = Some(program.to_string());
                return Ok(i + 1 + end + 1);
            }
            _ => return Err(format!("unknown attribute '{c}'")),
        }
        i += 1;
    }
    Err("missing trailing :".to_string())
}

fn append_words(word: &mut String, out: &mut Vec<String>, started: &mut bool, words: &[String]) {
    if words.is_empty() {
        *started = true;
        return;
    }
    word.push_str(&words[0]);
    *started = true;
    for next in &words[1..] {
        out.push(std::mem::take(word));
        word.push_str(next);
    }
}

fn substitute_word(word: &str, pattern: &str, replacement: &str) -> String {
    if let Some(percent) = pattern.find(['%', '&']) {
        let prefix = &pattern[..percent];
        let suffix = &pattern[percent + 1..];
        if word.len() >= prefix.len() + suffix.len()
            && word.starts_with(prefix)
            && word.ends_with(suffix)
        {
            let stem = &word[prefix.len()..word.len() - suffix.len()];
            if pattern.as_bytes()[percent] == b'&' && stem.contains(['/', '.']) {
                return word.to_string();
            }
            return substitute_pattern(replacement, stem);
        }
        word.to_string()
    } else if let Some(rest) = word.strip_prefix(pattern) {
        format!("{replacement}{rest}")
    } else {
        word.to_string()
    }
}

fn substitute_pattern(template: &str, stem: &str) -> String {
    let mut out = String::new();
    for c in template.chars() {
        if c == '%' || c == '&' {
            out.push_str(stem);
        } else {
            out.push(c);
        }
    }
    out
}

fn match_rule(rule: &Rule, name: &str) -> Option<(String, Vec<String>, Option<Match>)> {
    if rule.attrs.regex {
        let target = rule.targets.first()?;
        let regex = Regex::compile(target).ok()?;
        let m = regex.find(name)?;
        let mut captures = Vec::new();
        for i in 0..=regex.groups {
            let cap = m.captures.get(i).and_then(|c| *c);
            captures.push(match cap {
                Some((a, b)) => name.get(a..b).unwrap_or_default().to_string(),
                None => String::new(),
            });
        }
        return Some((captures.first().cloned().unwrap_or_default(), captures, Some(m)));
    }
    let target = rule.targets.first()?;
    let at = target.find(['%', '&'])?;
    let marker = target.as_bytes()[at];
    let prefix = &target[..at];
    let suffix = &target[at + 1..];
    if name.len() < prefix.len() + suffix.len() {
        return None;
    }
    if !name.starts_with(prefix) || !name.ends_with(suffix) {
        return None;
    }
    let stem = name[prefix.len()..name.len() - suffix.len()].to_string();
    if marker == b'&' && stem.contains(['/', '.']) {
        return None;
    }
    Some((stem, Vec::new(), None))
}

fn touch(path: &std::path::Path) -> std::io::Result<()> {
    if path.exists() {
        let now = SystemTime::now();
        let file = std::fs::OpenOptions::new().write(true).open(path)?;
        file.set_modified(now)?;
    } else if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(path, b"")?;
    } else {
        std::fs::write(path, b"")?;
    }
    Ok(())
}

/// Harvey's `/bin/rc`; a host without one falls back to `/bin/sh`.
fn default_shell() -> &'static str {
    if cfg!(target_os = "r9") || std::path::Path::new("/bin/rc").exists() {
        "/bin/rc"
    } else {
        "/bin/sh"
    }
}

/// `$newmember`: the `member` of each `archive(member)` new prerequisite.
fn archive_members(new_prereqs: &[String]) -> Vec<String> {
    new_prereqs
        .iter()
        .filter_map(|p| {
            let open = p.find('(')?;
            let close = p[open + 1..].find(')')? + open + 1;
            Some(p[open + 1..close].to_string())
        })
        .collect()
}

/// The environment as `readenv` sees it: on r9 each `/env` file, split at
/// NULs into a list; elsewhere each variable as one word.
fn read_environment() -> Vec<(String, Vec<String>)> {
    if cfg!(target_os = "r9")
        && let Ok(entries) = std::fs::read_dir("/env")
    {
        let mut out = Vec::new();
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(bytes) = std::fs::read(entry.path()) else {
                continue;
            };
            if bytes.is_empty() {
                continue;
            }
            out.push((name, split_env_list(&bytes)));
        }
        return out;
    }
    std::env::vars().map(|(name, value)| (name, vec![value])).collect()
}

/// `encodenulls`: an `/env` value's words, at NULs, a trailing NUL dropped.
pub fn split_env_list(bytes: &[u8]) -> Vec<String> {
    let bytes = bytes.strip_suffix(&[0]).unwrap_or(bytes);
    bytes.split(|b| *b == 0).map(|w| String::from_utf8_lossy(w).into_owned()).collect()
}

/// The host shell: the recipe on the stdin of `rc -I -e` (`sh -e` without
/// rc), in the mkfile's directory.
#[derive(Clone, Debug)]
pub struct ProcessRunner {
    pub echo: bool,
    pub dry_run: bool,
}

impl Default for ProcessRunner {
    fn default() -> Self {
        ProcessRunner { echo: true, dry_run: false }
    }
}

impl ShellRunner for ProcessRunner {
    fn run(&mut self, job: &RecipeJob) -> Result<(), String> {
        if self.dry_run {
            echo_job(job, self.echo);
            return Ok(());
        }
        run_process(job, self.echo)
    }
}

impl BatchRunner for ProcessRunner {
    fn run_batch(&mut self, jobs: &[RecipeJob]) -> Vec<Result<(), String>> {
        if self.dry_run {
            for job in jobs {
                echo_job(job, self.echo);
            }
            return vec![Ok(()); jobs.len()];
        }
        std::thread::scope(|scope| {
            let handles: Vec<_> = jobs
                .iter()
                .map(|job| {
                    let echo = self.echo;
                    scope.spawn(move || run_process(job, echo))
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| {
                    handle.join().unwrap_or_else(|_| Err("recipe thread panicked".to_string()))
                })
                .collect()
        })
    }
}

fn echo_job(job: &RecipeJob, echo: bool) {
    if echo && !job.quiet {
        print!("{}", job.display);
        if !job.display.ends_with('\n') {
            println!();
        }
    }
}

fn run_process(job: &RecipeJob, echo: bool) -> Result<(), String> {
    echo_job(job, echo);
    let _ = std::io::stdout().flush();
    job.shell_plan().run(&job.root, false).map(|_| ())
}

/// `mk`'s command line.
pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut files: Vec<String> = Vec::new();
    let mut targets: Vec<String> = Vec::new();
    let mut assignments: Vec<(String, String)> = Vec::new();
    let mut engine = MkEngine::with_env(".");
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg == "-f" {
            i += 1;
            if i >= args.len() {
                let _ = writeln!(err, "mk: -f needs a file");
                return 2;
            }
            files.push(args[i].clone());
        } else if let Some(rest) = arg.strip_prefix("-f") {
            if !rest.is_empty() {
                files.push(rest.to_string());
            }
        } else if arg.starts_with('-') && arg.len() > 1 {
            for c in arg[1..].chars() {
                match c {
                    'n' => engine.nflag = true,
                    'a' => engine.aflag = true,
                    't' => engine.tflag = true,
                    'k' => engine.kflag = true,
                    'i' | 's' | 'u' => {}
                    'e' => engine.explain = true,
                    'd' => {}
                    _ => {
                        let _ = writeln!(
                            err,
                            "Usage: mk [-f file] [-n] [-a] [-e] [-t] [-k] [-i] [targets ...]"
                        );
                        return 2;
                    }
                }
            }
        } else if let Some((name, value)) = arg.split_once('=') {
            if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
                assignments.push((name.to_string(), value.to_string()));
            } else {
                targets.push(arg.clone());
            }
        } else {
            targets.push(arg.clone());
        }
        i += 1;
    }
    for (name, value) in &assignments {
        engine.override_var(name, value);
    }
    if files.is_empty() {
        if std::path::Path::new("mkfile").exists() {
            if let Err(e) = engine.parse_file("mkfile") {
                let _ = writeln!(err, "mk: {e}");
                return 1;
            }
        } else {
            let _ = writeln!(err, "mk: no mkfile");
            return 1;
        }
    } else {
        for file in &files {
            if let Err(e) = engine.parse_file(file) {
                let _ = writeln!(err, "mk: {e}");
                return 1;
            }
        }
    }
    if targets.is_empty() {
        targets = engine.default_targets.clone();
    }
    if targets.is_empty() {
        let _ = writeln!(err, "mk: nothing to mk");
        return 1;
    }
    let mut runner = ProcessRunner { echo: true, dry_run: engine.nflag };
    let mut status = 0;
    for target in &targets {
        match engine.build(std::slice::from_ref(target), &mut runner) {
            Ok(report) => {
                for action in &report.actions {
                    if engine.nflag {
                        // Dry run: print the expanded recipe under the target.
                        let _ = writeln!(out, "{}", action.recipe.trim_end());
                    }
                }
                if report.up_to_date {
                    let _ = writeln!(out, "mk: '{target}' is up to date");
                }
                for e in &report.errors {
                    let _ = writeln!(err, "{e}");
                    status = 1;
                }
            }
            Err(e) => {
                let _ = writeln!(err, "{e}");
                return 1;
            }
        }
    }
    status
}
