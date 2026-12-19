//! Prompt modules and the OS-probe seam they render through.
//!
//! Every module consumes its configuration table and the [`PromptContext`]
//! and renders through [`PromptEnv`]; the real binary uses [`StdPromptEnv`]
//! and host unit tests use a deterministic mock.

pub mod character;
pub mod custom;
pub mod directory;
pub mod git;
pub mod lang;
pub mod r9;
pub mod system;

use std::collections::BTreeMap;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use crate::format::{FormatContext, MapContext, RenderedPrompt, Segment, expand_with, resolve_fill};
use crate::style::{Palette, visible_width};
use crate::toml_config::{StarshipConfig, Value};

/// Default top-level prompt format when a config omits `format`.
pub const DEFAULT_FORMAT: &str = "$username$hostname$directory$git_branch$git_status$rust$nix_shell$r9_mesh$r9_generation$cmd_duration$line_break$character";

/// All module names understood by the renderer.
pub const MODULE_NAMES: &[&str] = &[
    "character",
    "directory",
    "git_branch",
    "git_status",
    "username",
    "hostname",
    "cmd_duration",
    "status",
    "time",
    "jobs",
    "rust",
    "nix_shell",
    "memory_usage",
    "env_var",
    "custom",
    "r9_mesh",
    "r9_generation",
];

/// The outcome of a bounded subprocess invocation.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CommandOutcome {
    pub success: bool,
    pub status: Option<i32>,
    pub stdout: String,
    pub stderr: String,
    pub timed_out: bool,
}

impl CommandOutcome {
    pub fn ok(stdout: impl Into<String>) -> Self {
        Self {
            success: true,
            status: Some(0),
            stdout: stdout.into(),
            stderr: String::new(),
            timed_out: false,
        }
    }

    pub fn failed(status: Option<i32>, stderr: impl Into<String>) -> Self {
        Self {
            success: false,
            status,
            stdout: String::new(),
            stderr: stderr.into(),
            timed_out: false,
        }
    }

    pub fn timed_out() -> Self {
        Self {
            success: false,
            status: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: true,
        }
    }

    pub fn unavailable() -> Self {
        Self {
            success: false,
            status: None,
            stdout: String::new(),
            stderr: String::new(),
            timed_out: false,
        }
    }
}

/// Memory and swap counters, as read from `#c/swap`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MemoryStats {
    pub ram_used: u64,
    pub ram_total: u64,
    pub swap_used: u64,
    pub swap_total: u64,
}

impl MemoryStats {
    pub fn ram_percent(&self) -> u8 {
        percentage(self.ram_used, self.ram_total)
    }

    pub fn swap_percent(&self) -> u8 {
        percentage(self.swap_used, self.swap_total)
    }
}

fn percentage(used: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    ((u128::from(used) * 100) / u128::from(total)).min(100) as u8
}

/// Parses `#c/swap`'s `<used>/<total> user` and `<used>/<total> swap` lines.
pub fn parse_swap_stats(text: &str) -> Option<MemoryStats> {
    let mut stats = MemoryStats::default();
    let mut found = false;
    for line in text.lines() {
        let mut parts = line.split_whitespace();
        let Some(fraction) = parts.next() else { continue };
        let Some(kind) = parts.next() else { continue };
        let Some((used, total)) = fraction.split_once('/') else { continue };
        let (Ok(used), Ok(total)) = (used.parse::<u64>(), total.parse::<u64>()) else {
            continue;
        };
        match kind {
            "user" | "ram" => {
                stats.ram_used = used;
                stats.ram_total = total;
                found = true;
            }
            "swap" => {
                stats.swap_used = used;
                stats.swap_total = total;
                found = true;
            }
            _ => {}
        }
    }
    found.then_some(stats)
}

/// Mesh domain/node/health view used by `r9_mesh`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MeshInfo {
    pub domain: Option<String>,
    pub node: Option<String>,
    pub healthy: bool,
}

/// The OS/filesystem/process seam for prompt modules.
pub trait PromptEnv {
    fn env(&self, key: &str) -> Option<String>;
    fn read_file(&self, path: &str) -> Option<String>;
    fn read_file_bytes(&self, path: &str) -> Option<Vec<u8>> {
        self.read_file(path).map(String::into_bytes)
    }
    fn exists(&self, path: &str) -> bool;
    fn is_dir(&self, path: &str) -> bool;
    fn list_dir(&self, path: &str) -> Vec<String>;
    fn cwd(&self) -> String;
    fn run_command(&self, program: &str, args: &[&str], timeout_ms: u64) -> CommandOutcome {
        let _ = (program, args, timeout_ms);
        CommandOutcome::unavailable()
    }
    fn run_shell(&self, command: &str, timeout_ms: u64) -> CommandOutcome {
        let _ = (command, timeout_ms);
        CommandOutcome::unavailable()
    }
    fn now_unix_secs(&self) -> i64 {
        0
    }
    fn memory_stats(&self) -> Option<MemoryStats> {
        None
    }
    fn generation_link(&self) -> Option<String> {
        None
    }
    fn mesh_info(&self) -> Option<MeshInfo> {
        None
    }
    fn is_writable(&self, path: &str) -> bool {
        let _ = path;
        true
    }
    fn read_link(&self, path: &str) -> Option<String> {
        let _ = path;
        None
    }

    fn home(&self) -> Option<String> {
        self.env("home")
            .or_else(|| self.env("HOME"))
            .filter(|value| !value.is_empty())
    }

    fn user(&self) -> Option<String> {
        self.env("user")
            .or_else(|| self.env("USER"))
            .or_else(|| self.read_file("/dev/user"))
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    }

    fn hostname(&self) -> Option<String> {
        self.env("sysname")
            .or_else(|| self.env("HOSTNAME"))
            .or_else(|| self.read_file("/dev/sysname"))
            .or_else(|| self.read_file("#c/sysname"))
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty())
    }

    fn is_root(&self) -> bool {
        self.user().is_some_and(|user| user == "root")
    }

    fn is_ssh(&self) -> bool {
        ["SSH_CONNECTION", "SSH_CLIENT", "SSH_TTY"]
            .iter()
            .any(|key| self.env(key).is_some_and(|value| !value.is_empty()))
    }

    fn local_offset_secs(&self) -> i64 {
        self.env("R9_TZ_OFFSET").and_then(|value| value.parse().ok()).unwrap_or(0)
    }
}

/// The real OS environment used by the binary.
#[derive(Clone, Debug, Default)]
pub struct StdPromptEnv;

impl PromptEnv for StdPromptEnv {
    fn env(&self, key: &str) -> Option<String> {
        std::env::var(key)
            .ok()
            .or_else(|| std::fs::read_to_string(format!("/env/{key}")).ok())
            .map(|value| value.trim_end_matches('\0').to_owned())
    }

    fn read_file(&self, path: &str) -> Option<String> {
        std::fs::read_to_string(path).ok()
    }

    fn read_file_bytes(&self, path: &str) -> Option<Vec<u8>> {
        std::fs::read(path).ok()
    }

    fn exists(&self, path: &str) -> bool {
        std::path::Path::new(path).exists()
    }

    fn is_dir(&self, path: &str) -> bool {
        std::path::Path::new(path).is_dir()
    }

    fn list_dir(&self, path: &str) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(path) else { return Vec::new() };
        let mut names: Vec<String> = entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }

    fn cwd(&self) -> String {
        std::env::current_dir()
            .ok()
            .and_then(|path| path.to_str().map(str::to_owned))
            .or_else(|| self.env("pwd"))
            .or_else(|| self.env("PWD"))
            .unwrap_or_else(|| "/".into())
    }

    fn run_command(&self, program: &str, args: &[&str], timeout_ms: u64) -> CommandOutcome {
        let resolved = resolve_program(program);
        run_process(&resolved, args, timeout_ms)
    }

    fn run_shell(&self, command: &str, timeout_ms: u64) -> CommandOutcome {
        #[cfg(target_os = "r9")]
        {
            run_process("/bin/rc", &["-c", command], timeout_ms)
        }
        #[cfg(not(target_os = "r9"))]
        {
            run_process("/bin/sh", &["-c", command], timeout_ms)
        }
    }

    fn now_unix_secs(&self) -> i64 {
        let system = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .unwrap_or(0);
        if system > 0 {
            return system;
        }
        self.read_file("#c/time")
            .and_then(|text| text.split_whitespace().next().and_then(|value| value.parse().ok()))
            .unwrap_or(0)
    }

    fn memory_stats(&self) -> Option<MemoryStats> {
        self.read_file("#c/swap")
            .or_else(|| self.read_file("/dev/swap"))
            .and_then(|text| parse_swap_stats(&text))
    }

    fn generation_link(&self) -> Option<String> {
        if let Some(text) = self.read_file("/cfg/r9/current") {
            let trimmed = text.trim();
            if !trimmed.is_empty() {
                return Some(normalize_generation(trimmed));
            }
        }
        self.read_link("/cfg/r9/current").map(|target| normalize_generation(&target))
    }

    fn mesh_info(&self) -> Option<MeshInfo> {
        let domain = self
            .env("dom")
            .or_else(|| self.env("mesh_dom"))
            .or_else(|| self.env("domain"))
            .or_else(|| self.read_file("/n/dom/domain"))
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        let node = self
            .env("node")
            .or_else(|| self.env("meshnode"))
            .or_else(|| self.hostname())
            .map(|value| value.trim().to_owned())
            .filter(|value| !value.is_empty());
        if domain.is_none() && node.is_none() {
            return None;
        }
        let healthy = match &domain {
            Some(domain) => self.is_dir(&format!("/n/dom/{domain}")) || self.is_dir("/n/dom"),
            None => self.is_dir("/n/dom"),
        };
        Some(MeshInfo { domain, node, healthy })
    }

    fn is_writable(&self, path: &str) -> bool {
        std::fs::metadata(path).map(|meta| !meta.permissions().readonly()).unwrap_or(false)
    }

    fn read_link(&self, path: &str) -> Option<String> {
        std::fs::read_link(path).ok().map(|target| target.to_string_lossy().into_owned())
    }
}

fn normalize_generation(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    trimmed.rsplit('/').next().unwrap_or(trimmed).to_owned()
}

fn resolve_program(program: &str) -> String {
    if program == "git" {
        if std::path::Path::new("/bin/git").exists() {
            return "/bin/git".into();
        }
        if std::path::Path::new("/usr/bin/git").exists() {
            return "/usr/bin/git".into();
        }
    }
    program.to_owned()
}

fn run_process(program: &str, args: &[&str], timeout_ms: u64) -> CommandOutcome {
    let mut command = Command::new(program);
    command.args(args).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let Ok(mut child) = command.spawn() else {
        return CommandOutcome::unavailable();
    };
    let deadline = Duration::from_millis(timeout_ms.max(1));
    let started = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                let mut stdout = String::new();
                let mut stderr = String::new();
                if let Some(mut pipe) = child.stdout.take() {
                    let _ = std::io::Read::read_to_string(&mut pipe, &mut stdout);
                }
                if let Some(mut pipe) = child.stderr.take() {
                    let _ = std::io::Read::read_to_string(&mut pipe, &mut stderr);
                }
                return CommandOutcome {
                    success: status.success(),
                    status: status.code(),
                    stdout,
                    stderr,
                    timed_out: false,
                };
            }
            Ok(None) => {
                if started.elapsed() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    return CommandOutcome::timed_out();
                }
                std::thread::sleep(Duration::from_millis(1));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                return CommandOutcome::unavailable();
            }
        }
    }
}

/// Dynamic context for one prompt render.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptContext {
    pub status: i32,
    pub duration_ms: u64,
    pub jobs: usize,
    pub cwd: Option<String>,
    pub terminal_width: Option<usize>,
}

/// One evaluated module's timing and activity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModuleTiming {
    pub name: String,
    pub micros: u128,
    pub active: bool,
    pub output_width: usize,
}

/// The full result of rendering a prompt.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RenderOutcome {
    pub prompt: RenderedPrompt,
    pub right: Option<RenderedPrompt>,
    pub timings: Vec<ModuleTiming>,
    pub active_modules: Vec<String>,
    pub format: String,
    pub palette: Option<String>,
}

struct Engine<'a> {
    config: &'a StarshipConfig,
    env: &'a dyn PromptEnv,
    context: &'a PromptContext,
    palette: Palette,
    cache: BTreeMap<String, String>,
    timings: Vec<ModuleTiming>,
}

impl Engine<'_> {
    fn module(&mut self, name: &str) -> String {
        if let Some(cached) = self.cache.get(name) {
            return cached.clone();
        }
        if !MODULE_NAMES.contains(&name) {
            self.cache.insert(name.to_owned(), String::new());
            return String::new();
        }
        let started = Instant::now();
        let output = render_module(name, self.config, self.env, self.context, &self.palette)
            .unwrap_or_default();
        let micros = started.elapsed().as_micros();
        let active = !output.is_empty();
        let output_width = visible_width(&output);
        self.timings.push(ModuleTiming {
            name: name.to_owned(),
            micros,
            active,
            output_width,
        });
        self.cache.insert(name.to_owned(), output.clone());
        output
    }
}

impl FormatContext for Engine<'_> {
    fn resolve(&mut self, name: &str) -> Segment {
        Segment::Literal(self.module(name))
    }
}

fn render_module(
    name: &str,
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    context: &PromptContext,
    palette: &Palette,
) -> Option<String> {
    let output = match name {
        "character" => character::render(config, env, context, palette),
        "directory" => directory::render(config, env, context, palette),
        "git_branch" => git::render_branch(config, env, context, palette),
        "git_status" => git::render_status(config, env, context, palette),
        "username" => system::render_username(config, env, context, palette),
        "hostname" => system::render_hostname(config, env, context, palette),
        "cmd_duration" => system::render_cmd_duration(config, env, context, palette),
        "status" => system::render_status(config, env, context, palette),
        "time" => system::render_time(config, env, context, palette),
        "jobs" => system::render_jobs(config, env, context, palette),
        "rust" => lang::render_rust(config, env, context, palette),
        "nix_shell" => lang::render_nix_shell(config, env, context, palette),
        "memory_usage" => lang::render_memory_usage(config, env, context, palette),
        "env_var" => custom::render_env_var(config, env, context, palette),
        "custom" => custom::render_custom(config, env, context, palette),
        "r9_mesh" => r9::render_mesh(config, env, context, palette),
        "r9_generation" => r9::render_generation(config, env, context, palette),
        _ => return None,
    };
    Some(output)
}

/// Renders the left prompt, optional right prompt, timings and active modules.
pub fn render_prompt(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    context: &PromptContext,
) -> RenderOutcome {
    let palette = Palette::from_config(config);
    let format = config.format().unwrap_or(DEFAULT_FORMAT).to_owned();
    let mut engine = Engine {
        config,
        env,
        context,
        palette: palette.clone(),
        cache: BTreeMap::new(),
        timings: Vec::new(),
    };
    let raw_left = expand_with(&format, &palette, &mut engine);
    let mut raw_left = raw_left;
    if config.add_newline() && !raw_left.is_empty() && !raw_left.starts_with('\n') {
        raw_left.insert(0, '\n');
    }
    let left = RenderedPrompt::from_ansi(resolve_fill(&raw_left, context.terminal_width));
    let right = config.right_format().map(|right_format| {
        let raw_right = expand_with(right_format, &palette, &mut engine);
        RenderedPrompt::from_ansi(resolve_fill(&raw_right, context.terminal_width))
    });
    let active_modules =
        engine.timings.iter().filter(|timing| timing.active).map(|timing| timing.name.clone()).collect();
    RenderOutcome {
        prompt: left,
        right,
        timings: engine.timings,
        active_modules,
        format,
        palette: palette.name().map(str::to_owned),
    }
}

/// Renders the right prompt directly (for `prompt --right`).
pub fn render_right_prompt(
    config: &StarshipConfig,
    env: &dyn PromptEnv,
    context: &PromptContext,
) -> Option<RenderedPrompt> {
    render_prompt(config, env, context).right
}

/// Typed accessors over one module's configuration table, accepting both
/// standard snake_case keys and Nix camelCase aliases.
#[derive(Clone, Copy, Debug)]
pub struct ModuleTable<'a> {
    pub name: &'a str,
    pub table: Option<&'a BTreeMap<String, Value>>,
}

impl<'a> ModuleTable<'a> {
    pub fn new(config: &'a StarshipConfig, names: &[&'a str]) -> Self {
        let table = config.table_any(names);
        Self { name: names.first().copied().unwrap_or(""), table }
    }

    pub fn from_table(name: &'a str, table: &'a BTreeMap<String, Value>) -> Self {
        Self { name, table: Some(table) }
    }

    pub fn get(&self, keys: &[&str]) -> Option<&'a Value> {
        let table = self.table?;
        keys.iter().find_map(|key| table.get(*key))
    }

    pub fn get_str(&self, keys: &[&str], default: &str) -> String {
        self.get(keys).and_then(Value::as_str).unwrap_or(default).to_owned()
    }

    pub fn get_opt_str(&self, keys: &[&str]) -> Option<String> {
        self.get(keys).and_then(Value::as_str).map(str::to_owned)
    }

    pub fn get_bool(&self, keys: &[&str], default: bool) -> bool {
        self.get(keys).and_then(Value::as_bool).unwrap_or(default)
    }

    pub fn get_i64(&self, keys: &[&str], default: i64) -> i64 {
        self.get(keys).and_then(Value::as_i64).unwrap_or(default)
    }

    pub fn get_u64(&self, keys: &[&str], default: u64) -> u64 {
        self.get(keys).and_then(Value::as_i64).filter(|value| *value >= 0).map(|value| value as u64).unwrap_or(default)
    }

    pub fn get_strings(&self, keys: &[&str], default: &[&str]) -> Vec<String> {
        match self.get(keys) {
            Some(Value::Array(values)) => {
                values.iter().filter_map(Value::as_str).map(str::to_owned).collect()
            }
            _ => default.iter().map(|value| (*value).to_owned()).collect(),
        }
    }

    pub fn get_table(&self, keys: &[&str]) -> Option<&'a BTreeMap<String, Value>> {
        self.get(keys).and_then(Value::as_table)
    }

    pub fn disabled(&self) -> bool {
        self.get_bool(&["disabled"], false)
    }
}

/// Expands a module's format template with a map context.
pub fn expand_module_format(format: &str, palette: &Palette, vars: &MapContext) -> String {
    let mut context = vars.clone();
    expand_with(format, palette, &mut context)
}

#[cfg(test)]
pub(crate) mod test_support {
    use std::cell::RefCell;
    use std::collections::{BTreeMap, BTreeSet, VecDeque};

    use super::*;

    #[derive(Default)]
    pub struct MockEnv {
        pub env: BTreeMap<String, String>,
        pub files: BTreeMap<String, String>,
        pub bytes: BTreeMap<String, Vec<u8>>,
        pub dirs: BTreeSet<String>,
        pub listings: BTreeMap<String, Vec<String>>,
        pub links: BTreeMap<String, String>,
        pub cwd: String,
        pub command_outcomes: RefCell<VecDeque<CommandOutcome>>,
        pub shell_outcomes: RefCell<VecDeque<CommandOutcome>>,
        pub shell_timeouts: RefCell<Vec<u64>>,
        pub now: i64,
        pub memory: Option<MemoryStats>,
        pub generation: Option<String>,
        pub mesh: Option<MeshInfo>,
        pub read_only: bool,
    }

    impl MockEnv {
        pub fn new(cwd: &str) -> Self {
            Self { cwd: cwd.to_owned(), ..Self::default() }
        }

        pub fn set_env(&mut self, key: &str, value: &str) {
            self.env.insert(key.to_owned(), value.to_owned());
        }

        pub fn set_file(&mut self, path: &str, value: &str) {
            self.files.insert(path.to_owned(), value.to_owned());
        }

        pub fn set_file_bytes(&mut self, path: &str, value: Vec<u8>) {
            self.bytes.insert(path.to_owned(), value);
        }

        pub fn set_listing(&mut self, path: &str, entries: &[&str]) {
            self.listings.insert(path.to_owned(), entries.iter().map(|entry| (*entry).to_owned()).collect());
        }

        pub fn push_command(&self, outcome: CommandOutcome) {
            self.command_outcomes.borrow_mut().push_back(outcome);
        }

        pub fn push_shell(&self, outcome: CommandOutcome) {
            self.shell_outcomes.borrow_mut().push_back(outcome);
        }
    }

    impl PromptEnv for MockEnv {
        fn env(&self, key: &str) -> Option<String> {
            self.env.get(key).cloned()
        }

        fn read_file(&self, path: &str) -> Option<String> {
            if let Some(text) = self.files.get(path) {
                return Some(text.clone());
            }
            self.bytes.get(path).map(|bytes| String::from_utf8_lossy(bytes).into_owned())
        }

        fn read_file_bytes(&self, path: &str) -> Option<Vec<u8>> {
            if let Some(bytes) = self.bytes.get(path) {
                return Some(bytes.clone());
            }
            self.files.get(path).map(|text| text.as_bytes().to_vec())
        }

        fn exists(&self, path: &str) -> bool {
            self.files.contains_key(path)
                || self.bytes.contains_key(path)
                || self.dirs.contains(path)
                || self.listings.contains_key(path)
                || self.any_under(path)
        }

        fn is_dir(&self, path: &str) -> bool {
            self.dirs.contains(path)
                || self.listings.contains_key(path)
                || self.any_under(path)
        }

        fn list_dir(&self, path: &str) -> Vec<String> {
            if let Some(entries) = self.listings.get(path) {
                return {
                    let mut entries = entries.clone();
                    entries.sort();
                    entries
                };
            }
            let prefix = format!("{}/", path.trim_end_matches('/'));
            let mut names = BTreeSet::new();
            for key in self.files.keys().chain(self.bytes.keys()) {
                if let Some(rest) = key.strip_prefix(&prefix)
                    && let Some(name) = rest.split('/').next()
                {
                    names.insert(name.to_owned());
                }
            }
            names.into_iter().collect()
        }

        fn cwd(&self) -> String {
            self.cwd.clone()
        }

        fn run_command(&self, _program: &str, _args: &[&str], _timeout_ms: u64) -> CommandOutcome {
            self.command_outcomes.borrow_mut().pop_front().unwrap_or_else(CommandOutcome::unavailable)
        }

        fn run_shell(&self, _command: &str, timeout_ms: u64) -> CommandOutcome {
            self.shell_timeouts.borrow_mut().push(timeout_ms);
            self.shell_outcomes.borrow_mut().pop_front().unwrap_or_else(CommandOutcome::unavailable)
        }

        fn now_unix_secs(&self) -> i64 {
            self.now
        }

        fn memory_stats(&self) -> Option<MemoryStats> {
            self.memory.clone()
        }

        fn generation_link(&self) -> Option<String> {
            self.generation.clone()
        }

        fn mesh_info(&self) -> Option<MeshInfo> {
            self.mesh.clone()
        }

        fn is_writable(&self, _path: &str) -> bool {
            !self.read_only
        }

        fn read_link(&self, path: &str) -> Option<String> {
            self.links.get(path).cloned()
        }
    }

    impl MockEnv {
        fn any_under(&self, path: &str) -> bool {
            let prefix = format!("{}/", path.trim_end_matches('/'));
            self.files.keys().chain(self.bytes.keys()).any(|key| key.starts_with(&prefix))
                || self.dirs.iter().any(|dir| dir.starts_with(&prefix))
                || self.listings.keys().any(|dir| dir.starts_with(&prefix))
        }
    }

    fn base_config() -> StarshipConfig {
        StarshipConfig::from_toml(
            r##"
format = "$username$hostname$directory$git_branch$git_status$rust$nix_shell$r9_mesh$r9_generation$cmd_duration$line_break$character"
add_newline = false
palette = "night"
[palettes.night]
cyan = "#00ffff"
[directory]
format = "[ $path ]($style)"
style = "bold fg:cyan"
truncation_length = 0
[character]
success_symbol = "[>](bold fg:cyan) "
error_symbol = "[x](bold red) "
"##
        )
        .unwrap()
    }

    #[test]
    fn render_prompt_expands_conditional_modules_and_style() {
        let mut env = MockEnv::new("/home/glenda/work");
        env.set_env("home", "/home/glenda");
        env.set_env("user", "glenda");
        let config = base_config();
        let context = PromptContext::default();
        let outcome = render_prompt(&config, &env, &context);
        assert_eq!(outcome.format, base_config().format().unwrap());
        assert_eq_active(&outcome, &["directory", "character"]);
        assert!(outcome.prompt.plain.contains("~/work"));
        assert!(outcome.prompt.plain.ends_with("> "));
        assert!(outcome.prompt.ansi.contains("\x1b[1;38;2;0;255;255m"));
        assert_eq_timings_contain(&outcome, "directory");
    }

    fn assert_eq_active(outcome: &RenderOutcome, expected: &[&str]) {
        assert_eq!(outcome.active_modules, expected.iter().map(|name| (*name).to_owned()).collect::<Vec<_>>());
    }

    fn assert_eq_timings_contain(outcome: &RenderOutcome, expected: &str) {
        assert!(outcome.timings.iter().any(|timing| timing.name == expected));
    }

    #[test]
    fn render_prompt_resolves_fill_right_format_and_add_newline() {
        let mut env = MockEnv::new("/tmp");
        let config = StarshipConfig::from_toml(
            "format = \"$directory$fill$character\"\nright_format = \"$character\"\nadd_newline = true\n[directory]\nformat = \"$path\"\n[character]\nsuccess_symbol = \"> \"\n",
        )
        .unwrap();
        let context = PromptContext { terminal_width: Some(12), ..PromptContext::default() };
        let outcome = render_prompt(&config, &env, &context);
        assert_eq!(outcome.prompt.plain, "\n/tmp      > ");
        assert_eq!(outcome.right.unwrap().plain, "> ");
        env.set_env("R9_TZ_OFFSET", "3600");
        let right_config = StarshipConfig::from_toml(
            "format = \"$directory\"\nright_format = \"$time\"\nadd_newline = false\n[directory]\nformat = \"$path\"\n[time]\ndisabled = false\nformat = \"$time\"\nstyle = \"none\"\ntime_format = \"%H\"\n",
        )
        .unwrap();
        env.now = 0;
        let outcome = render_prompt(&right_config, &env, &PromptContext::default());
        assert_eq!(outcome.right.unwrap().plain, "01");
    }
}
