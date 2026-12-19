//! CLI, warm daemon protocol, config cache with hot reload, and the
//! `/srv/starship` 9P namespace (`ctl` + `prompt` synthetic files).

use std::io::{Read, Write};
use std::path::Path;

use r9_9p::{DMDIR, Fid, Handler, OREAD, ORDWR, OWRITE, Qid, Result as P9Result, Stat};

use crate::format::RenderedPrompt;
use crate::modules::{
    PromptContext, PromptEnv, RenderOutcome, StdPromptEnv, render_prompt,
};
use crate::presets::{PRESET_NAMES, preset_config};
use crate::style::strip_ansi;
use crate::toml_config::{
    ConfigEnv, ConfigError, ConfigOrigin, FileMeta, LoadedConfig, StdConfigEnv, resolve_config,
};

pub const USAGE: &str = "\
usage: r9-starship <command> [options]

  prompt [--status N] [--cmd-duration MS] [--jobs N] [--cwd DIR]
         [--terminal-width N] [--config PATH] [--right] [--plain]
         [--daemon-path PATH]
  init rc [--mode auto|daemon|oneshot]
  print-config [--config PATH]
  explain [--config PATH] [--cwd DIR]
  timings [--config PATH] [--cwd DIR]
  preset <name>
  --daemon [-c PATH]
  --help
  --version
";

/// `init rc` script mode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RcMode {
    Auto,
    Daemon,
    Oneshot,
}

impl RcMode {
    pub fn parse(value: &str) -> Result<Self, String> {
        match value {
            "auto" => Ok(Self::Auto),
            "daemon" => Ok(Self::Daemon),
            "oneshot" => Ok(Self::Oneshot),
            other => Err(format!("unknown rc mode `{other}` (expected auto|daemon|oneshot)")),
        }
    }
}

/// Options for `r9-starship prompt`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PromptOptions {
    pub status: Option<i32>,
    pub duration_ms: Option<u64>,
    pub jobs: Option<usize>,
    pub cwd: Option<String>,
    pub terminal_width: Option<usize>,
    pub config: Option<String>,
    pub right: bool,
    pub plain: bool,
    pub daemon_path: Option<String>,
}

/// The parsed CLI command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CliCommand {
    Help,
    Version,
    Prompt(PromptOptions),
    InitRc { mode: RcMode },
    PrintConfig { config: Option<String> },
    Explain { config: Option<String>, cwd: Option<String> },
    Timings { config: Option<String>, cwd: Option<String> },
    Preset { name: String },
    Daemon { config: Option<String> },
}

/// Parses the CLI without touching the filesystem.
pub fn parse_cli(raw: &[String]) -> Result<CliCommand, String> {
    let Some(command) = raw.first().map(String::as_str) else {
        return Err(USAGE.to_owned());
    };
    let rest = &raw[1..];
    match command {
        "help" | "--help" | "-h" => Ok(CliCommand::Help),
        "version" | "--version" | "-V" => Ok(CliCommand::Version),
        "--daemon" => {
            let mut config = None;
            let mut index = 0;
            while index < rest.len() {
                let argument = &rest[index];
                if let Some(value) = argument.strip_prefix("--config=") {
                    config = Some(value.to_owned());
                } else if argument == "--config" || argument == "-c" {
                    index += 1;
                    config = Some(
                        rest.get(index).ok_or_else(|| format!("{argument} requires a value"))?.clone(),
                    );
                } else if let Some(value) = argument.strip_prefix("-c") {
                    if value.is_empty() {
                        return Err("-c requires a value".into());
                    }
                    config = Some(value.to_owned());
                } else {
                    return Err(format!("unknown daemon option `{argument}`"));
                }
                index += 1;
            }
            Ok(CliCommand::Daemon { config })
        }
        "prompt" => parse_prompt(rest).map(CliCommand::Prompt),
        "init" => {
            if rest.first().map(String::as_str) != Some("rc") {
                return Err("usage: r9-starship init rc [--mode auto|daemon|oneshot]".into());
            }
            parse_init_rc(&rest[1..]).map(|mode| CliCommand::InitRc { mode })
        }
        "print-config" => {
            let (config, _) = parse_common(rest, false)?;
            Ok(CliCommand::PrintConfig { config })
        }
        "explain" => {
            let (config, cwd) = parse_common(rest, true)?;
            Ok(CliCommand::Explain { config, cwd })
        }
        "timings" => {
            let (config, cwd) = parse_common(rest, true)?;
            Ok(CliCommand::Timings { config, cwd })
        }
        "preset" => {
            let mut name = None;
            for argument in rest {
                if argument.starts_with('-') {
                    return Err(format!("unknown preset option `{argument}`"));
                }
                if name.replace(argument.clone()).is_some() {
                    return Err("preset takes one name".into());
                }
            }
            Ok(CliCommand::Preset { name: name.ok_or("preset requires a name")? })
        }
        other => Err(format!("unknown command `{other}`\n{USAGE}")),
    }
}

fn parse_prompt(args: &[String]) -> Result<PromptOptions, String> {
    let mut options = PromptOptions::default();
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if argument == "--help" || argument == "-h" {
            return Err(USAGE.to_owned());
        }
        if let Some((flag, value)) = argument.split_once('=') {
            if !flag.starts_with("--") {
                return Err(format!("unknown prompt option `{argument}`"));
            }
            apply_prompt_value(&mut options, flag, value)?;
        } else {
            match argument.as_str() {
                "--right" => options.right = true,
                "--plain" => options.plain = true,
                "--status" | "--cmd-duration" | "--duration" | "--cmd-duration-ms" | "--jobs"
                | "--cwd" | "--terminal-width" | "--cols" | "--width" | "--config" | "-c"
                | "--daemon-path" => {
                    index += 1;
                    let value = args
                        .get(index)
                        .ok_or_else(|| format!("{argument} requires a value"))?
                        .clone();
                    apply_prompt_value(&mut options, argument, &value)?;
                }
                other => return Err(format!("unknown prompt option `{other}`")),
            }
        }
        index += 1;
    }
    Ok(options)
}

fn apply_prompt_value(options: &mut PromptOptions, flag: &str, value: &str) -> Result<(), String> {
    match flag {
        "--status" => {
            options.status = Some(if value.trim().is_empty() {
                0
            } else {
                value.trim().parse().map_err(|_| format!("invalid status `{value}`"))?
            });
        }
        "--cmd-duration" | "--duration" | "--cmd-duration-ms" => {
            options.duration_ms = Some(if value.trim().is_empty() {
                0
            } else {
                value.trim().parse().map_err(|_| format!("invalid duration `{value}`"))?
            });
        }
        "--jobs" => {
            options.jobs = Some(if value.trim().is_empty() {
                0
            } else {
                value.trim().parse().map_err(|_| format!("invalid jobs `{value}`"))?
            });
        }
        "--cwd" => {
            options.cwd = if value.is_empty() { None } else { Some(value.to_owned()) };
        }
        "--terminal-width" | "--cols" | "--width" => {
            options.terminal_width = Some(if value.trim().is_empty() {
                0
            } else {
                value.trim().parse().map_err(|_| format!("invalid width `{value}`"))?
            });
        }
        "--config" | "-c" => options.config = Some(value.to_owned()),
        "--daemon-path" => options.daemon_path = Some(value.to_owned()),
        other => return Err(format!("unknown prompt option `{other}`")),
    }
    Ok(())
}

fn parse_init_rc(args: &[String]) -> Result<RcMode, String> {
    let mut mode = RcMode::Auto;
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        if let Some(value) = argument.strip_prefix("--mode=") {
            mode = RcMode::parse(value)?;
        } else if argument == "--mode" {
            index += 1;
            let value = args.get(index).ok_or("--mode requires a value")?;
            mode = RcMode::parse(value)?;
        } else if argument == "--help" || argument == "-h" {
            return Err("usage: r9-starship init rc [--mode auto|daemon|oneshot]".into());
        } else {
            return Err(format!("unknown init rc option `{argument}`"));
        }
        index += 1;
    }
    Ok(mode)
}

fn parse_common(args: &[String], allow_cwd: bool) -> Result<(Option<String>, Option<String>), String> {
    let mut config = None;
    let mut cwd = None;
    let mut index = 0;
    while index < args.len() {
        let argument = &args[index];
        let (flag, value) = if let Some((flag, value)) = argument.split_once('=') {
            (flag, value)
        } else if matches!(argument.as_str(), "--config" | "-c") || (allow_cwd && argument == "--cwd") {
            index += 1;
            let value = args.get(index).ok_or_else(|| format!("{argument} requires a value"))?;
            (argument.as_str(), value.as_str())
        } else {
            return Err(format!("unknown option `{argument}`"));
        };
        match flag {
            "--config" | "-c" => config = Some(value.to_owned()),
            "--cwd" if allow_cwd => {
                cwd = if value.is_empty() { None } else { Some(value.to_owned()) };
            }
            other => return Err(format!("unknown option `{other}`")),
        }
        index += 1;
    }
    Ok((config, cwd))
}

/// The `init rc` script.  The output is deterministic and valid rc syntax.
pub fn init_rc_script(mode: RcMode) -> String {
    let prompt_line = |daemon: bool| -> String {
        if daemon {
            "prompt=`{/bin/starship prompt --daemon-path /srv/starship --status=$status --cmd-duration=$r9_cmd_ms}"
                .to_owned()
        } else {
            "prompt=`{/bin/starship prompt --status=$status --cmd-duration=$r9_cmd_ms}".to_owned()
        }
    };
    let mut out = String::from("# r9-starship rc prompt glue (generated by `r9-starship init rc`)\n");
    out.push_str("fn prompt {\n");
    out.push_str("\tif(~ $#r9_cmd_ms 0) r9_cmd_ms=0\n");
    out.push_str("\tifs='' {\n");
    match mode {
        RcMode::Oneshot => {
            out.push_str(&format!("\t\t{}\n", prompt_line(false)));
        }
        RcMode::Daemon => {
            out.push_str(&format!("\t\t{}\n", prompt_line(true)));
        }
        RcMode::Auto => {
            out.push_str("\t\tif(test -e /srv/starship) {\n");
            out.push_str(&format!("\t\t\t{}\n", prompt_line(true)));
            out.push_str("\t\t}\n");
            out.push_str("\t\tif not {\n");
            out.push_str(&format!("\t\t\t{}\n", prompt_line(false)));
            out.push_str("\t\t}\n");
        }
    }
    out.push_str("\t}\n");
    out.push_str("}\n");
    out
}

fn env_first(env: &dyn PromptEnv, keys: &[&str]) -> Option<String> {
    keys.iter().find_map(|key| env.env(key)).filter(|value| !value.is_empty())
}

/// Resolves prompt CLI options plus environment fallbacks into a context.
pub fn prompt_context_from_options(options: &PromptOptions, env: &dyn PromptEnv) -> PromptContext {
    let status = options.status.unwrap_or_else(|| {
        env_first(env, &["R9_STATUS", "status", "STARSHIP_STATUS"])
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0)
    });
    let duration_ms = options.duration_ms.unwrap_or_else(|| {
        env_first(
            env,
            &[
                "R9_CMD_MS",
                "r9_cmd_ms",
                "R9_CMD_DURATION",
                "R9_CMD_DURATION_MS",
                "cmd_duration",
                "duration_ms",
            ],
        )
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(0)
    });
    let jobs = options.jobs.unwrap_or_else(|| {
        env_first(env, &["R9_JOBS", "jobs"])
            .and_then(|value| value.trim().parse().ok())
            .unwrap_or(0)
    });
    let terminal_width = options.terminal_width.or_else(|| {
        env_first(env, &["R9_TERMINAL_WIDTH", "COLUMNS", "terminal_width", "cols"])
            .and_then(|value| value.trim().parse().ok())
    });
    PromptContext {
        status,
        duration_ms,
        jobs,
        cwd: options.cwd.clone(),
        terminal_width,
    }
}

/// Formats the `explain` report.
pub fn explain_report(loaded: &LoadedConfig, outcome: &RenderOutcome) -> String {
    let mut out = String::new();
    out.push_str(&format!("config: {}\n", loaded.origin));
    out.push_str(&format!("preset: {}\n", loaded.preset.as_deref().unwrap_or("none")));
    out.push_str(&format!("palette: {}\n", outcome.palette.as_deref().unwrap_or("none")));
    out.push_str(&format!("format: {}\n", outcome.format));
    let active = if outcome.active_modules.is_empty() {
        "none".to_owned()
    } else {
        outcome.active_modules.join(", ")
    };
    out.push_str(&format!("active modules: {active}\n"));
    for timing in &outcome.timings {
        out.push_str(&format!(
            "  {}: {} (width {})\n",
            timing.name,
            if timing.active { "active" } else { "inactive" },
            timing.output_width
        ));
    }
    out
}

/// Formats the `timings` report.
pub fn timings_report(outcome: &RenderOutcome) -> String {
    let mut out = String::new();
    let mut total = 0u128;
    for timing in &outcome.timings {
        total += timing.micros;
        out.push_str(&format!(
            "{}\t{}us\t{}\twidth={}\n",
            timing.name,
            timing.micros,
            if timing.active { "active" } else { "empty" },
            timing.output_width
        ));
    }
    out.push_str(&format!("total\t{}us\t{} modules\n", total, outcome.timings.len()));
    out
}

fn loaded_from_source(
    source: &str,
    origin: ConfigOrigin,
    path: Option<&str>,
) -> Result<LoadedConfig, ConfigError> {
    let (config, preset) = crate::config_from_text(source, path)?;
    Ok(LoadedConfig { config, origin, preset })
}

/// Caches the parsed configuration and reloads when metadata changes.
#[derive(Clone, Debug, Default)]
pub struct ConfigCache {
    explicit: Option<String>,
    loaded: Option<LoadedConfig>,
    watched_path: Option<String>,
    fingerprint: Option<FileMeta>,
    reloads: u64,
}

impl ConfigCache {
    pub fn new(explicit: Option<String>) -> Self {
        Self { explicit, ..Self::default() }
    }

    pub fn loaded(&self) -> Option<&LoadedConfig> {
        self.loaded.as_ref()
    }

    pub fn reloads(&self) -> u64 {
        self.reloads
    }

    pub fn watched_path(&self) -> Option<&str> {
        self.watched_path.as_deref()
    }

    pub fn ensure<C: ConfigEnv>(&mut self, env: &C) -> Result<&LoadedConfig, ConfigError> {
        if let Some(path) = self.explicit.clone() {
            let meta = env.file_meta(&path);
            if meta.is_some() && meta == self.fingerprint {
                return match self.loaded.as_ref() {
                    Some(loaded) => Ok(loaded),
                    None => Err(ConfigError::Invalid {
                        path: None,
                        message: "config cache empty".into(),
                    }),
                };
            }
            let source = env.read_file(&path).ok_or_else(|| ConfigError::Read {
                path: path.clone(),
                message: "cannot read config file".into(),
            })?;
            let loaded = loaded_from_source(&source, ConfigOrigin::CliFlag(path.clone()), Some(&path))?;
            let had = self.loaded.is_some();
            self.loaded = Some(loaded);
            self.fingerprint = meta.or_else(|| env.file_meta(&path));
            self.watched_path = Some(path);
            if had {
                self.reloads += 1;
            }
            return self
                .loaded
                .as_ref()
                .ok_or_else(|| ConfigError::Invalid { path: None, message: "config cache empty".into() });
        }

        let fresh = if self.loaded.is_some() {
            match &self.watched_path {
                Some(path) => {
                    let meta = env.file_meta(path);
                    meta.is_some()
                        && meta == self.fingerprint
                        && !higher_priority_present(env, path)
                }
                None => !any_candidate_exists(env),
            }
        } else {
            false
        };
        if fresh {
            return match self.loaded.as_ref() {
                Some(loaded) => Ok(loaded),
                None => Err(ConfigError::Invalid { path: None, message: "config cache empty".into() }),
            };
        }
        let loaded = resolve_config(None, env)?;
        let had = self.loaded.is_some();
        self.watched_path = loaded.path().map(str::to_owned);
        self.fingerprint = self.watched_path.as_ref().and_then(|path| env.file_meta(path));
        self.loaded = Some(loaded);
        if had {
            self.reloads += 1;
        }
        self.loaded
            .as_ref()
            .ok_or_else(|| ConfigError::Invalid { path: None, message: "config cache empty".into() })
    }
}

fn candidate_paths(env: &impl ConfigEnv) -> Vec<String> {
    let mut paths = Vec::new();
    if let Some(path) = env.env("STARSHIP_CONFIG").filter(|value| !value.is_empty()) {
        paths.push(path);
    }
    if let Some(home) = env.env("home").or_else(|| env.env("HOME")).filter(|value| !value.is_empty()) {
        let base = home.trim_end_matches('/');
        paths.push(format!("{base}/lib/starship.toml"));
        paths.push(format!("{base}/.config/starship.toml"));
    }
    paths.push("/cfg/r9/current/svc/starship.toml".into());
    paths
}

fn higher_priority_present(env: &impl ConfigEnv, watched: &str) -> bool {
    for path in candidate_paths(env) {
        if path == watched {
            return false;
        }
        if env.file_meta(&path).is_some() {
            return true;
        }
    }
    false
}

fn any_candidate_exists(env: &impl ConfigEnv) -> bool {
    candidate_paths(env).iter().any(|path| env.file_meta(path).is_some())
}

/// A daemon request line: tab-separated `key=value` fields.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DaemonRequest {
    pub status: i32,
    pub duration_ms: u64,
    pub jobs: usize,
    pub cwd: Option<String>,
    pub terminal_width: Option<usize>,
}

impl DaemonRequest {
    pub fn parse(line: &str) -> Result<Self, String> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return Err("empty request".into());
        }
        let fields: Vec<&str> = if trimmed.contains('\t') {
            trimmed.split('\t').collect()
        } else {
            trimmed.split_whitespace().collect()
        };
        let mut request = DaemonRequest::default();
        for field in fields {
            let field = field.trim();
            if field.is_empty() {
                continue;
            }
            let Some((key, value)) = field.split_once('=') else {
                return Err(format!("malformed request field `{field}`"));
            };
            let key = key.trim();
            let value = value.trim();
            match key {
                "status" => {
                    request.status = if value.is_empty() {
                        0
                    } else {
                        value.parse().map_err(|_| format!("invalid status `{value}`"))?
                    };
                }
                "duration" | "cmd_duration" | "duration_ms" => {
                    request.duration_ms = if value.is_empty() {
                        0
                    } else {
                        value.parse().map_err(|_| format!("invalid duration `{value}`"))?
                    };
                }
                "jobs" => {
                    request.jobs = if value.is_empty() {
                        0
                    } else {
                        value.parse().map_err(|_| format!("invalid jobs `{value}`"))?
                    };
                }
                "cwd" => {
                    if !value.is_empty() {
                        request.cwd = Some(value.to_owned());
                    }
                }
                "cols" | "terminal_width" | "width" => {
                    request.terminal_width = if value.is_empty() {
                        Some(0)
                    } else {
                        Some(value.parse().map_err(|_| format!("invalid cols `{value}`"))?)
                    };
                }
                other => return Err(format!("unknown request field `{other}`")),
            }
        }
        Ok(request)
    }

    pub fn to_line(&self) -> String {
        let mut line = format!("status={}\tduration={}", self.status, self.duration_ms);
        if let Some(cwd) = &self.cwd {
            line.push_str(&format!("\tcwd={cwd}"));
        }
        if let Some(cols) = self.terminal_width {
            line.push_str(&format!("\tcols={cols}"));
        }
        if self.jobs > 0 {
            line.push_str(&format!("\tjobs={}", self.jobs));
        }
        line.push('\n');
        line
    }

    pub fn to_context(&self) -> PromptContext {
        PromptContext {
            status: self.status,
            duration_ms: self.duration_ms,
            jobs: self.jobs,
            cwd: self.cwd.clone(),
            terminal_width: self.terminal_width,
        }
    }
}

/// Which synthetic file a write targets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DaemonFile {
    Ctl,
    Prompt,
}

/// The pure daemon session state machine: request → render → reply.
#[derive(Clone, Debug, Default)]
pub struct DaemonSession {
    pub cache: ConfigCache,
    pub last_request: Option<DaemonRequest>,
    reply: String,
    ctl_status: String,
    ctl_buffer: String,
    prompt_buffer: String,
}

impl DaemonSession {
    pub fn new(explicit_config: Option<String>) -> Self {
        Self {
            cache: ConfigCache::new(explicit_config),
            last_request: None,
            reply: String::new(),
            ctl_status: "ok\n".into(),
            ctl_buffer: String::new(),
            prompt_buffer: String::new(),
        }
    }

    pub fn reply(&self) -> &str {
        &self.reply
    }

    pub fn ctl_status(&self) -> &str {
        &self.ctl_status
    }

    pub fn process_request<C: ConfigEnv, P: PromptEnv>(
        &mut self,
        line: &str,
        config_env: &C,
        prompt_env: &P,
    ) -> Result<(), String> {
        let request = DaemonRequest::parse(line)?;
        let loaded = self.cache.ensure(config_env).map_err(|error| error.to_string())?.clone();
        let outcome = render_prompt(&loaded.config, prompt_env, &request.to_context());
        self.reply = outcome.prompt.ansi;
        self.ctl_status = format!(
            "ok\tsource={}\treloads={}\tbytes={}\n",
            loaded.origin,
            self.cache.reloads(),
            self.reply.len()
        );
        self.last_request = Some(request);
        Ok(())
    }

    pub fn handle_write<C: ConfigEnv, P: PromptEnv>(
        &mut self,
        file: DaemonFile,
        data: &[u8],
        config_env: &C,
        prompt_env: &P,
    ) -> Result<usize, String> {
        let text = std::str::from_utf8(data).map_err(|_| "request is not UTF-8".to_owned())?;
        let had_newline = text.contains('\n');
        let buffer = match file {
            DaemonFile::Ctl => &mut self.ctl_buffer,
            DaemonFile::Prompt => &mut self.prompt_buffer,
        };
        buffer.push_str(text);
        let mut lines = Vec::new();
        while let Some(index) = buffer.find('\n') {
            let line: String = buffer[..index].to_owned();
            buffer.drain(..=index);
            if !line.trim().is_empty() {
                lines.push(line);
            }
        }
        if !had_newline && !buffer.is_empty() {
            let line = std::mem::take(buffer);
            if !line.trim().is_empty() {
                lines.push(line);
            }
        }
        for line in lines {
            self.process_request(&line, config_env, prompt_env)?;
        }
        Ok(data.len())
    }

    pub fn read_reply(&self, offset: usize, buf: &mut [u8]) -> usize {
        copy_into(self.reply.as_bytes(), offset, buf)
    }

    pub fn read_ctl(&self, offset: usize, buf: &mut [u8]) -> usize {
        copy_into(self.ctl_status.as_bytes(), offset, buf)
    }
}

fn copy_into(source: &[u8], offset: usize, buf: &mut [u8]) -> usize {
    if offset >= source.len() {
        return 0;
    }
    let count = buf.len().min(source.len() - offset);
    buf[..count].copy_from_slice(&source[offset..offset + count]);
    count
}

/// 9P handler exposing the `ctl` and `prompt` synthetic files.
pub struct DaemonHandler<C: ConfigEnv, P: PromptEnv> {
    pub session: DaemonSession,
    config_env: C,
    prompt_env: P,
}

impl<C: ConfigEnv, P: PromptEnv> DaemonHandler<C, P> {
    pub fn new(config: Option<String>, config_env: C, prompt_env: P) -> Self {
        Self { session: DaemonSession::new(config), config_env, prompt_env }
    }
}

const ROOT_PATH: u64 = 0;
const CTL_PATH: u64 = 1;
const PROMPT_PATH: u64 = 2;

fn root_qid() -> Qid {
    Qid::new(Qid::QTDIR, 0, ROOT_PATH)
}

fn file_qid(path: u64) -> Qid {
    Qid::new(Qid::QTFILE, 0, path)
}

fn stat_record(path: u64, name: &str, length: i64) -> Stat {
    let directory = path == ROOT_PATH;
    Stat {
        r#type: 0,
        dev: 0,
        qid: if directory { root_qid() } else { file_qid(path) },
        mode: if directory { DMDIR | 0o555 } else { 0o600 },
        atime: 1,
        mtime: 1,
        length,
        name: name.as_bytes().to_vec(),
        uid: b"glenda".to_vec(),
        gid: b"glenda".to_vec(),
        muid: Vec::new(),
    }
}

fn directory_records(session: &DaemonSession) -> Vec<Vec<u8>> {
    vec![
        stat_record(CTL_PATH, "ctl", session.ctl_status().len() as i64)
            .to_vec()
            .unwrap_or_default(),
        stat_record(PROMPT_PATH, "prompt", session.reply().len() as i64)
            .to_vec()
            .unwrap_or_default(),
    ]
}

fn read_directory(records: &[Vec<u8>], offset: usize, buf: &mut [u8]) -> P9Result<usize> {
    let total: usize = records.iter().map(Vec::len).sum();
    if offset >= total {
        return Ok(0);
    }
    let mut at = 0usize;
    let mut index = 0usize;
    while index < records.len() && at + records[index].len() <= offset {
        at += records[index].len();
        index += 1;
    }
    if at != offset {
        return Err("bad offset".into());
    }
    let mut written = 0usize;
    while index < records.len() && written + records[index].len() <= buf.len() {
        buf[written..written + records[index].len()].copy_from_slice(&records[index]);
        written += records[index].len();
        index += 1;
    }
    Ok(written)
}

impl<C: ConfigEnv, P: PromptEnv> Handler for DaemonHandler<C, P> {
    type Aux = u64;

    fn name(&self) -> &str {
        "starship"
    }

    fn attach(&mut self, fid: &mut Fid<u64>, _uname: &[u8], aname: &[u8]) -> P9Result<Qid> {
        if !aname.is_empty() {
            return Err("invalid attach specifier".into());
        }
        fid.aux = Some(ROOT_PATH);
        Ok(root_qid())
    }

    fn clone(&mut self, from: &Fid<u64>, to: &mut Fid<u64>) -> P9Result<()> {
        to.aux = from.aux;
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<u64>, name: &[u8]) -> P9Result<Qid> {
        let path = fid.aux.ok_or("path not found")?;
        if name == b".." {
            fid.aux = Some(ROOT_PATH);
            return Ok(root_qid());
        }
        if path != ROOT_PATH {
            return Err("not a directory".into());
        }
        match name {
            b"ctl" => {
                fid.aux = Some(CTL_PATH);
                Ok(file_qid(CTL_PATH))
            }
            b"prompt" => {
                fid.aux = Some(PROMPT_PATH);
                Ok(file_qid(PROMPT_PATH))
            }
            _ => Err("file does not exist".into()),
        }
    }

    fn open(&mut self, fid: &mut Fid<u64>, mode: u8) -> P9Result<(Qid, u32)> {
        let path = fid.aux.ok_or("path not found")?;
        if path == ROOT_PATH {
            return Ok((root_qid(), 0));
        }
        let access = mode & 3;
        if !matches!(access, OREAD | OWRITE | ORDWR) {
            return Err("permission denied".into());
        }
        Ok((file_qid(path), 0))
    }

    fn read(&mut self, fid: &mut Fid<u64>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let path = fid.aux.ok_or("path not found")?;
        let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
        match path {
            ROOT_PATH => {
                let records = directory_records(&self.session);
                read_directory(&records, offset, buf)
            }
            CTL_PATH => Ok(self.session.read_ctl(offset, buf)),
            PROMPT_PATH => Ok(self.session.read_reply(offset, buf)),
            _ => Err("path not found".into()),
        }
    }

    fn write(&mut self, fid: &mut Fid<u64>, _offset: i64, data: &[u8]) -> P9Result<u32> {
        let path = fid.aux.ok_or("path not found")?;
        let file = match path {
            CTL_PATH => DaemonFile::Ctl,
            PROMPT_PATH => DaemonFile::Prompt,
            _ => return Err("permission denied".into()),
        };
        let count = self
            .session
            .handle_write(file, data, &self.config_env, &self.prompt_env)?;
        Ok(count as u32)
    }

    fn stat(&mut self, fid: &Fid<u64>) -> P9Result<Stat> {
        let path = fid.aux.ok_or("path not found")?;
        match path {
            ROOT_PATH => Ok(stat_record(ROOT_PATH, "/", 0)),
            CTL_PATH => Ok(stat_record(
                CTL_PATH,
                "ctl",
                self.session.ctl_status().len() as i64,
            )),
            PROMPT_PATH => Ok(stat_record(
                PROMPT_PATH,
                "prompt",
                self.session.reply().len() as i64,
            )),
            _ => Err("path not found".into()),
        }
    }
}

/// Runs one request against a daemon connection over 9P.
pub fn prompt_over_stream<S: Read + Write>(
    stream: &mut S,
    request: &DaemonRequest,
) -> Result<String, String> {
    let line = request.to_line();
    let mut client = r9_9p::client::Client::new(stream);
    client.version(16 * 1024, "9P2000").map_err(|error| error.to_string())?;
    client.attach(0, "glenda", "").map_err(|error| error.to_string())?;
    client.walk(0, 1, &["prompt"]).map_err(|error| error.to_string())?;
    client.open(1, ORDWR).map_err(|error| error.to_string())?;
    client.write(1, 0, line.as_bytes()).map_err(|error| error.to_string())?;
    let mut out = Vec::new();
    let mut offset = 0i64;
    loop {
        let chunk = client.read(1, offset, 16 * 1024).map_err(|error| error.to_string())?;
        if chunk.is_empty() {
            break;
        }
        offset += chunk.len() as i64;
        out.extend_from_slice(&chunk);
        if out.len() > 65_536 {
            break;
        }
    }
    let _ = client.clunk(1);
    String::from_utf8(out).map_err(|_| "prompt reply is not UTF-8".into())
}

/// Runs the non-daemon CLI surface against injected environments.
pub fn run_cli(
    args: &[String],
    config_env: &dyn ConfigEnv,
    prompt_env: &dyn PromptEnv,
) -> Result<Vec<u8>, String> {
    match parse_cli(args)? {
        CliCommand::Help => Ok(USAGE.as_bytes().to_vec()),
        CliCommand::Version => Ok(format!("r9-starship {}\n", crate::VERSION).into_bytes()),
        CliCommand::Prompt(options) => {
            let context = prompt_context_from_options(&options, prompt_env);
            if let Some(path) = &options.daemon_path {
                let mut file = std::fs::OpenOptions::new()
                    .read(true)
                    .write(true)
                    .open(Path::new(path))
                    .map_err(|error| format!("{path}: {error}"))?;
                let request = DaemonRequest {
                    status: context.status,
                    duration_ms: context.duration_ms,
                    jobs: context.jobs,
                    cwd: context.cwd.clone().or_else(|| Some(prompt_env.cwd())),
                    terminal_width: context.terminal_width,
                };
                let reply = prompt_over_stream(&mut file, &request)?;
                return Ok(if options.plain { strip_ansi(&reply) } else { reply }.into_bytes());
            }
            let loaded = resolve_config(options.config.as_deref(), config_env).map_err(|error| error.to_string())?;
            let outcome = render_prompt(&loaded.config, prompt_env, &context);
            let prompt: RenderedPrompt = if options.right {
                outcome.right.unwrap_or_default()
            } else {
                outcome.prompt
            };
            let text = if options.plain { strip_ansi(&prompt.ansi) } else { prompt.ansi };
            Ok(text.into_bytes())
        }
        CliCommand::InitRc { mode } => Ok(init_rc_script(mode).into_bytes()),
        CliCommand::PrintConfig { config } => {
            let loaded = resolve_config(config.as_deref(), config_env).map_err(|error| error.to_string())?;
            Ok(loaded.config.to_toml_string().into_bytes())
        }
        CliCommand::Preset { name } => {
            let config = preset_config(&name).ok_or_else(|| {
                format!("unknown preset `{name}` (available: {})", PRESET_NAMES.join(", "))
            })?;
            Ok(config.to_toml_string().into_bytes())
        }
        CliCommand::Explain { config, cwd } => {
            let loaded = resolve_config(config.as_deref(), config_env).map_err(|error| error.to_string())?;
            let context = PromptContext { cwd, ..PromptContext::default() };
            let outcome = render_prompt(&loaded.config, prompt_env, &context);
            Ok(explain_report(&loaded, &outcome).into_bytes())
        }
        CliCommand::Timings { config, cwd } => {
            let loaded = resolve_config(config.as_deref(), config_env).map_err(|error| error.to_string())?;
            let context = PromptContext { cwd, ..PromptContext::default() };
            let outcome = render_prompt(&loaded.config, prompt_env, &context);
            Ok(timings_report(&outcome).into_bytes())
        }
        CliCommand::Daemon { .. } => {
            Err("--daemon posts /srv/starship on r9; use `r9-starship --daemon [-c PATH]`".into())
        }
    }
}

fn daemon_config_from_args(args: &[String]) -> Result<Option<String>, String> {
    match parse_cli(args)? {
        CliCommand::Daemon { config } => Ok(config),
        _ => Err("daemon child expects --daemon".into()),
    }
}

/// Serves the daemon on the postmount child's standard stream.
pub fn serve_child_daemon(child: &r9_9p::postmount::Child, args: &[String]) -> Result<(), String> {
    let config = daemon_config_from_args(args)?;
    let mut handler = DaemonHandler::new(config, StdConfigEnv, StdPromptEnv);
    r9_9p::postmount::serve_child(child, |conn| r9_9p::serve(conn, &mut handler))
}

/// Posts and starts the detached `/srv/starship` server (r9 targets).
pub fn post_daemon(args: &[String]) -> Result<(), String> {
    let _ = daemon_config_from_args(args)?;
    let post = r9_9p::postmount::Post::new(
        Some("starship"),
        None,
        r9_9p::postmount::MREPL,
    );
    r9_9p::postmount::start(&post, &[], args)
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::collections::BTreeMap;

    use super::*;
    use crate::modules::test_support::MockEnv;
    use crate::toml_config::StarshipConfig;
    use r9_9p::{Msg, NOTAG, Server};

    #[derive(Default)]
    struct MockConfigEnv {
        env: BTreeMap<String, String>,
        files: RefCell<BTreeMap<String, String>>,
        metas: RefCell<BTreeMap<String, FileMeta>>,
        reads: RefCell<usize>,
    }

    impl MockConfigEnv {
        fn set_file(&self, path: &str, content: &str, mtime_secs: i64) {
            self.files.borrow_mut().insert(path.to_owned(), content.to_owned());
            self.metas.borrow_mut().insert(
                path.to_owned(),
                FileMeta { mtime_secs, mtime_nanos: 0, size: content.len() as u64 },
            );
        }

        fn set_meta(&self, path: &str, mtime_secs: i64, size: u64) {
            self.metas
                .borrow_mut()
                .insert(path.to_owned(), FileMeta { mtime_secs, mtime_nanos: 0, size });
        }
    }

    impl ConfigEnv for MockConfigEnv {
        fn env(&self, key: &str) -> Option<String> {
            self.env.get(key).cloned()
        }

        fn read_file(&self, path: &str) -> Option<String> {
            *self.reads.borrow_mut() += 1;
            self.files.borrow().get(path).cloned()
        }

        fn file_meta(&self, path: &str) -> Option<FileMeta> {
            if let Some(meta) = self.metas.borrow().get(path) {
                return Some(meta.clone());
            }
            self.files.borrow().get(path).map(|text| FileMeta {
                mtime_secs: 0,
                mtime_nanos: 0,
                size: text.len() as u64,
            })
        }
    }

    fn prompt_config() -> &'static str {
        "add_newline = false\nformat = \"$directory\"\n[directory]\nformat = \"$path\"\nstyle = \"none\"\ntruncation_length = 0\n"
    }

    #[test]
    fn config_cache_hot_reloads_on_mtime_or_size_change() {
        let env = MockConfigEnv::default();
        env.set_file("/tmp/starship.toml", "format = \"one\"\n", 1);
        let mut cache = ConfigCache::new(Some("/tmp/starship.toml".into()));
        let loaded = cache.ensure(&env).unwrap().clone();
        assert_eq!(loaded.config.format(), Some("one"));
        assert_eq!(cache.reloads(), 0);
        let reads = *env.reads.borrow();
        // Same fingerprint: no reread.
        let loaded = cache.ensure(&env).unwrap().clone();
        assert_eq!(loaded.config.format(), Some("one"));
        assert_eq!(*env.reads.borrow(), reads);
        assert_eq!(cache.reloads(), 0);

        // mtime change reloads.
        env.set_file("/tmp/starship.toml", "format = \"twoo\"\n", 2);
        let loaded = cache.ensure(&env).unwrap().clone();
        assert_eq!(loaded.config.format(), Some("twoo"));
        assert_eq!(cache.reloads(), 1);
        assert_eq!(*env.reads.borrow(), reads + 1);

        // Size-only change with same mtime reloads as well.
        env.set_file("/tmp/starship.toml", "format = \"three\"\n", 2);
        env.set_meta("/tmp/starship.toml", 2, "format = \"three\"\n".len() as u64);
        let loaded = cache.ensure(&env).unwrap().clone();
        assert_eq!(loaded.config.format(), Some("three"));
        assert_eq!(cache.reloads(), 2);
    }

    #[test]
    fn config_cache_resolves_implicit_user_file_and_reloads() {
        let mut env = MockConfigEnv::default();
        env.env.insert("home".into(), "/home/glenda".into());
        env.set_file("/home/glenda/lib/starship.toml", "format = \"user\"\n", 10);
        let mut cache = ConfigCache::new(None);
        assert_eq!(cache.ensure(&env).unwrap().config.format(), Some("user"));
        env.set_file("/home/glenda/lib/starship.toml", "format = \"user2\"\n", 11);
        assert_eq!(cache.ensure(&env).unwrap().config.format(), Some("user2"));
        assert_eq!(cache.reloads(), 1);
    }

    #[test]
    fn daemon_session_handles_request_reply_and_hot_reload() {
        let config_env = MockConfigEnv::default();
        config_env.set_file("/tmp/starship.toml", prompt_config(), 1);
        let mut prompt_env = MockEnv::new("/usr/glenda");
        prompt_env.set_listing("/usr/glenda", &[]);
        let mut session = DaemonSession::new(Some("/tmp/starship.toml".into()));
        let request = b"status=0\tduration=12\tcwd=/usr/glenda\tcols=120\n";
        let count = session
            .handle_write(DaemonFile::Ctl, request, &config_env, &prompt_env)
            .unwrap();
        assert_eq!(count, request.len());
        assert_eq!(session.reply(), "/usr/glenda");
        assert!(session.ctl_status().contains("ok"));
        assert!(session.ctl_status().contains("reloads=0"));

        // A request written to `prompt` updates the same reply.
        session
            .handle_write(
                DaemonFile::Prompt,
                b"status=0\tduration=0\tcwd=/tmp\tcols=80\n",
                &config_env,
                &prompt_env,
            )
            .unwrap();
        assert_eq!(session.reply(), "/tmp");

        // Editing the config hot-reloads on the very next request.
        let new_config = "add_newline = false\nformat = \"new:$directory\"\n[directory]\nformat = \"$path\"\nstyle = \"none\"\ntruncation_length = 0\n";
        config_env.set_file("/tmp/starship.toml", new_config, 2);
        session
            .handle_write(
                DaemonFile::Prompt,
                b"status=0\tduration=0\tcwd=/usr/glenda\tcols=80\n",
                &config_env,
                &prompt_env,
            )
            .unwrap();
        assert_eq!(session.reply(), "new:/usr/glenda");
        assert_eq!(session.cache.reloads(), 1);
        assert!(session.ctl_status().contains("reloads=1"));
        assert_eq!(&session.reply()[..4], "new:");
    }

    #[test]
    fn daemon_request_parse_errors_are_structured() {
        assert!(DaemonRequest::parse("").is_err());
        assert!(DaemonRequest::parse("status=x").is_err());
        assert!(DaemonRequest::parse("bogus=1").is_err());
        let request = DaemonRequest::parse("status=1\tduration=42\tcwd=/x y\tcols=90\tjobs=2").unwrap();
        assert_eq!(request.status, 1);
        assert_eq!(request.duration_ms, 42);
        assert_eq!(request.cwd.as_deref(), Some("/x y"));
        assert_eq!(request.terminal_width, Some(90));
        assert_eq!(request.jobs, 2);
        assert_eq!(DaemonRequest::parse(&request.to_line()).unwrap(), request);
    }

    fn p9_roundtrip(handler: &mut DaemonHandler<MockConfigEnv, MockEnv>, messages: &[Msg]) -> Vec<Msg> {
        let mut server = Server::new();
        messages.iter().map(|message| server.handle(message.clone(), handler)).collect()
    }

    #[test]
    fn ninep_tree_exposes_ctl_and_prompt_and_renders_requests() {
        let config_env = MockConfigEnv::default();
        config_env.set_file("/tmp/starship.toml", prompt_config(), 1);
        let prompt_env = MockEnv::new("/usr/glenda");
        let mut handler = DaemonHandler::new(Some("/tmp/starship.toml".into()), config_env, prompt_env);
        let messages = vec![
            Msg::Tversion { tag: NOTAG, msize: 8192, version: b"9P2000".to_vec() },
            Msg::Tattach {
                tag: 1,
                fid: 0,
                afid: r9_9p::NOFID,
                uname: b"glenda".to_vec(),
                aname: b"".to_vec(),
            },
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"ctl".to_vec()] },
            Msg::Topen { tag: 3, fid: 1, mode: ORDWR },
            Msg::Twrite {
                tag: 4,
                fid: 1,
                offset: 0,
                data: b"status=0\tduration=12\tcwd=/usr/glenda\tcols=120\n".to_vec(),
            },
            Msg::Twalk { tag: 5, fid: 0, newfid: 2, wname: vec![b"prompt".to_vec()] },
            Msg::Topen { tag: 6, fid: 2, mode: OREAD },
            Msg::Tread { tag: 7, fid: 2, offset: 0, count: 1024 },
            Msg::Tclunk { tag: 8, fid: 2 },
        ];
        let replies = p9_roundtrip(&mut handler, &messages);
        assert!(matches!(replies[0], Msg::Rversion { .. }));
        assert!(matches!(replies[1], Msg::Rattach { .. }));
        assert!(matches!(replies[2], Msg::Rwalk { .. }));
        assert!(matches!(replies[3], Msg::Ropen { .. }));
        assert!(matches!(replies[4], Msg::Rwrite { count, .. } if count > 0));
        assert!(matches!(replies[5], Msg::Rwalk { .. }));
        assert!(matches!(replies[6], Msg::Ropen { .. }));
        match &replies[7] {
            Msg::Rread { data, .. } => assert_eq!(data, b"/usr/glenda"),
            other => panic!("expected Rread, got {other:?}"),
        }
        assert!(matches!(replies[8], Msg::Rclunk { .. }));
    }

    #[test]
    fn init_rc_scripts_are_deterministic_and_valid_glue() {
        let oneshot = init_rc_script(RcMode::Oneshot);
        assert_eq!(oneshot, init_rc_script(RcMode::Oneshot));
        assert!(oneshot.contains("fn prompt {"));
        assert!(oneshot.contains("/bin/starship prompt --status=$status --cmd-duration=$r9_cmd_ms"));
        assert!(oneshot.contains("ifs='' {"));
        assert!(oneshot.trim_end().ends_with('}'));
        let auto = init_rc_script(RcMode::Auto);
        assert!(auto.contains("/srv/starship"));
        assert!(auto.contains("if(test -e /srv/starship)"));
        assert!(auto.contains("if not {"));
        let daemon = init_rc_script(RcMode::Daemon);
        assert!(daemon.contains("--daemon-path /srv/starship"));
        assert!(!daemon.contains("if(test -e"));
    }

    #[test]
    fn cli_parses_commands_and_flags() {
        let parse = |items: &[&str]| parse_cli(&items.iter().map(|item| (*item).to_owned()).collect::<Vec<_>>());
        assert_eq!(parse(&["--help"]).unwrap(), CliCommand::Help);
        assert_eq!(parse(&["--version"]).unwrap(), CliCommand::Version);
        assert_eq!(parse(&[]).unwrap_err(), USAGE);
        assert_eq!(
            parse(&["prompt", "--status=1", "--cmd-duration", "42", "--jobs=3", "--cols=100", "--cwd", "/x", "--right", "--plain", "-c", "/cfg"]).unwrap(),
            CliCommand::Prompt(PromptOptions {
                status: Some(1),
                duration_ms: Some(42),
                jobs: Some(3),
                cwd: Some("/x".into()),
                terminal_width: Some(100),
                config: Some("/cfg".into()),
                right: true,
                plain: true,
                daemon_path: None,
            })
        );
        assert_eq!(
            parse(&["prompt", "--status=", "--cmd-duration="]).unwrap(),
            CliCommand::Prompt(PromptOptions {
                status: Some(0),
                duration_ms: Some(0),
                ..PromptOptions::default()
            })
        );
        assert_eq!(parse(&["init", "rc"]).unwrap(), CliCommand::InitRc { mode: RcMode::Auto });
        assert_eq!(parse(&["init", "rc", "--mode", "oneshot"]).unwrap(), CliCommand::InitRc { mode: RcMode::Oneshot });
        assert_eq!(
            parse(&["print-config", "--config", "/x"]).unwrap(),
            CliCommand::PrintConfig { config: Some("/x".into()) }
        );
        assert_eq!(
            parse(&["preset", "tokyo-night"]).unwrap(),
            CliCommand::Preset { name: "tokyo-night".into() }
        );
        assert_eq!(
            parse(&["--daemon", "-c", "/tmp/starship.toml"]).unwrap(),
            CliCommand::Daemon { config: Some("/tmp/starship.toml".into()) }
        );
        assert!(parse(&["bogus"]).is_err());
        assert!(parse(&["prompt", "--bogus"]).is_err());
    }

    #[test]
    fn cli_prompt_uses_config_and_env_fallbacks() {
        let config_env = MockConfigEnv::default();
        config_env.set_file("/tmp/starship.toml", prompt_config(), 1);
        let mut prompt_env = MockEnv::new("/usr/glenda");
        prompt_env.set_env("status", "0");
        let output = run_cli(
            &["prompt".into(), "--config".into(), "/tmp/starship.toml".into(), "--plain".into()],
            &config_env,
            &prompt_env,
        )
        .unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), "/usr/glenda");

        // Explicit --cwd and status drive modules.
        config_env.set_file(
            "/tmp/status.toml",
            "add_newline = false\nformat = \"$status\"\n[status]\nformat = \"S$status\"\nsymbol = \"\"\n",
            2,
        );
        let failure = run_cli(
            &[
                "prompt".into(),
                "--config=/tmp/status.toml".into(),
                "--status=7".into(),
                "--plain".into(),
            ],
            &config_env,
            &prompt_env,
        )
        .unwrap();
        assert_eq!(String::from_utf8(failure).unwrap(), "S7");

        // Status environment fallback.
        prompt_env.set_env("status", "3");
        let failure = run_cli(
            &["prompt".into(), "--config=/tmp/status.toml".into(), "--plain".into()],
            &config_env,
            &prompt_env,
        )
        .unwrap();
        assert_eq!(String::from_utf8(failure).unwrap(), "S3");
        prompt_env.set_env("status", "0");

        // Environment duration fallback.
        config_env.set_file(
            "/tmp/duration.toml",
            "add_newline = false\nformat = \"$cmd_duration\"\n[cmd_duration]\nmin_time = 10\nformat = \"$duration\"\n",
            3,
        );
        prompt_env.set_env("r9_cmd_ms", "150");
        let output = run_cli(
            &["prompt".into(), "--config=/tmp/duration.toml".into(), "--plain".into()],
            &config_env,
            &prompt_env,
        )
        .unwrap();
        assert_eq!(String::from_utf8(output).unwrap(), "0s");
    }

    #[test]
    fn cli_print_config_preset_explain_and_timings() {
        let config_env = MockConfigEnv::default();
        config_env.set_file("/tmp/cfg.toml", prompt_config(), 1);
        let prompt_env = MockEnv::new("/usr/glenda");

        let printed = run_cli(
            &["print-config".into(), "--config".into(), "/tmp/cfg.toml".into()],
            &config_env,
            &prompt_env,
        )
        .unwrap();
        let text = String::from_utf8(printed).unwrap();
        let reparsed = StarshipConfig::from_toml(&text).unwrap();
        assert_eq!(reparsed.format(), Some("$directory"));

        let preset = run_cli(&["preset".into(), "tokyo-night".into()], &config_env, &prompt_env).unwrap();
        let preset_text = String::from_utf8(preset).unwrap();
        assert!(preset_text.contains("[palettes.tokyo-night]"));
        let reparsed = StarshipConfig::from_toml(&preset_text).unwrap();
        assert_eq!(reparsed.palette(), Some("tokyo-night"));
        assert!(run_cli(&["preset".into(), "nope".into()], &config_env, &prompt_env).is_err());

        let explain = run_cli(
            &["explain".into(), "--config".into(), "/tmp/cfg.toml".into()],
            &config_env,
            &prompt_env,
        )
        .unwrap();
        let explain = String::from_utf8(explain).unwrap();
        assert!(explain.contains("active modules: directory"));
        assert!(explain.contains("directory: active"));
        assert!(!explain.contains("character"));

        let timings = run_cli(
            &["timings".into(), "--config".into(), "/tmp/cfg.toml".into()],
            &config_env,
            &prompt_env,
        )
        .unwrap();
        let timings = String::from_utf8(timings).unwrap();
        assert!(timings.contains("directory\t"));
        assert!(timings.contains("us\tactive"));
        assert!(timings.contains("total\t"));
    }

    #[test]
    fn cli_init_rc_and_help_version() {
        let config_env = MockConfigEnv::default();
        let prompt_env = MockEnv::new("/");
        let rc = run_cli(&["init".into(), "rc".into()], &config_env, &prompt_env).unwrap();
        assert_eq!(String::from_utf8(rc).unwrap(), init_rc_script(RcMode::Auto));
        let help = run_cli(&["--help".into()], &config_env, &prompt_env).unwrap();
        assert!(String::from_utf8(help).unwrap().contains("usage: r9-starship"));
        let version = run_cli(&["--version".into()], &config_env, &prompt_env).unwrap();
        assert!(String::from_utf8(version).unwrap().starts_with("r9-starship "));
    }
}
