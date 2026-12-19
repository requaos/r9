//! The shell's startup: `exec.c`'s `main` — the flag set, the usage, the
//! `$pid`/`$cflag`/`$rcname` variables, `loadboot`'s fabricated text and
//! `Isatty` — and the interactive command loop `rcmain`'s `. -i '#d/0'`
//! enters.

use std::cell::RefCell;
use std::io;
use std::rc::Rc;

use r9_cmdlib::quote_rc_bytes;

use crate::complete::CompleteEnv;
use crate::config::RcConfig;
use crate::highlight::{HighlightContext, HighlightEnv};
use crate::interp::{Flags, Flow, Interp};
use crate::lex::{Bytes, Hooks};
use crate::line_edit::{EditOutcome, SysTermIo};
use crate::parse::{ParseError, Parser};
use crate::prompt::{self, Clock, SystemClock};
use crate::sys::{Fd, STDERR, Sys};
use crate::word::Vars;

/// `Rcmain` (`plan9.c:28`).
pub const RCMAIN: &[u8] = b"/rc/lib/rcmain";

/// `usage` (`exec.c:121-126`): the exact line, then `Exit("bad flags")`.
pub const USAGE: &[u8] = b"Usage: rc [-srdiIlxepvV] [-c arg] [-m command] [file [arg ...]]\n";

/// What `main` read off the command line.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// The option letters.
    pub flags: Flags,
    /// `-c`'s value: `$cflag`.
    pub cflag: Option<Vec<u8>>,
    /// `-m`'s value: the startup script instead of [`RCMAIN`].
    pub mflag: Option<Vec<u8>>,
    /// `file [arg ...]`: `$*`.
    pub operands: Vec<Vec<u8>>,
    /// `argv0` (`$rcname`), `"rc"` when absent.
    pub argv0: Vec<u8>,
}

impl Options {
    /// The startup script: `-m`'s value or [`RCMAIN`].
    pub fn rcmain(&self) -> &[u8] {
        self.mflag.as_deref().unwrap_or(RCMAIN)
    }
}

/// `ARGBEGIN`'s set and `main`'s post-conditions (`exec.c:158-214`):
/// `Err(())` is the usage and `bad flags`.  A cluster is read letter by
/// letter; `c`/`m` take the rest of the cluster when there is one, else
/// the next argument, and a repeat is the usage.
#[allow(clippy::result_unit_err)]
pub fn parse(argv0: &[u8], args: &[Vec<u8>], isatty: bool) -> Result<Options, ()> {
    let mut flags = Flags::default();
    let mut cflag: Option<Vec<u8>> = None;
    let mut mflag: Option<Vec<u8>> = None;
    let mut at = 0;
    while at < args.len() {
        let argument = &args[at];
        if argument.len() < 2 || argument[0] != b'-' {
            break;
        }
        if argument == b"--" {
            at += 1;
            break;
        }
        let mut index = 1;
        while index < argument.len() {
            let letter = argument[index];
            index += 1;
            match letter {
                b'd' | b'e' | b'i' | b'l' | b'p' | b'r' | b's' | b'v' | b'x' | b'I' | b'V' => {
                    flags.set_letter(letter, true);
                }
                b'c' | b'm' => {
                    let repeated = if letter == b'c' { cflag.is_some() } else { mflag.is_some() };
                    if repeated {
                        return Err(());
                    }
                    let value = if index < argument.len() {
                        let value = argument[index..].to_vec();
                        index = argument.len();
                        value
                    } else {
                        at += 1;
                        match args.get(at) {
                            Some(value) => value.clone(),
                            None => return Err(()),
                        }
                    };
                    if letter == b'c' {
                        cflag = Some(value);
                        flags.c = true;
                    } else {
                        mflag = Some(value);
                        flags.m = true;
                    }
                }
                _ => return Err(()),
            }
        }
        at += 1;
    }
    let operands = args[at.min(args.len())..].to_vec();
    let mut argv0 = argv0.to_vec();
    if argv0.is_empty() {
        argv0 = b"rc".to_vec();
    }
    if argv0[0] == b'-' {
        flags.l = true;
    }
    if flags.big_i {
        flags.i = false;
    } else if !flags.i && operands.is_empty() && isatty {
        flags.i = true;
    }
    Ok(Options { flags, cflag, mflag, operands, argv0 })
}

/// `loadboot` (`exec.c:130-156`): `* = $*; . <rcmain> $*; exit`.  The
/// donor's `Xword` is a literal, so a space or a mark in `-m`'s value is
/// quoted rather than read again.
pub fn loadboot(rcmain: &[u8]) -> Vec<u8> {
    let mut text = b"* = $*; . ".to_vec();
    text.extend_from_slice(&quote_rc_bytes(rcmain));
    text.extend_from_slice(b" $*; exit\n");
    text
}

/// `$pid`, `$cflag`, `$rcname` (`exec.c:211-214`).
pub fn set_startup_vars<V: Vars>(vars: &mut V, options: &Options, pid: u32) {
    vars.set(b"pid", vec![pid.to_string().into_bytes()]);
    match &options.cflag {
        Some(value) => vars.set(b"cflag", vec![value.clone()]),
        None => vars.set(b"cflag", Vec::new()),
    }
    vars.set(b"rcname", vec![options.argv0.clone()]);
}

/// `Isatty` (`plan9.c:624-638`) checks the console name. On r9, where
/// `Sys::fd2path` returns `Unsupported`, use `std::io::IsTerminal`.
pub fn isatty<S: Sys>(sys: &mut S, fd: Fd) -> bool {
    match sys.fd2path(fd) {
        Ok(path) => {
            if path == b"#c/cons" {
                return true;
            }
            path.len() >= 9 && &path[path.len() - 9..] == b"/dev/cons"
        }
        Err(error) if error.kind() == io::ErrorKind::Unsupported => sys.is_terminal(fd),
        Err(_) => false,
    }
}

/// The interactive loop `Xrdcmds` runs (`exec.c:950-998`): prompt, read a
/// line, parse it, run it; EOF returns, an interrupt re-prompts.  A
/// construct the line leaves open reads another line.
pub fn interactive<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, fd: Fd, file: &[u8]) -> Flow {
    let mut clock = SystemClock::new();
    interactive_with_clock(interp, fd, file, &mut clock)
}

/// [`interactive`] with an injected monotonic clock for `$r9_cmd_ms`.
pub fn interactive_with_clock<S: Sys, V: Vars, C: Clock>(
    interp: &mut Interp<'_, S, V>,
    fd: Fd,
    file: &[u8],
    clock: &mut C,
) -> Flow {
    let prompts = interp.vars().get(b"prompt");
    let mut first = prompts.first().cloned().unwrap_or_else(|| b"% ".to_vec());
    let mut later = prompts.get(1).cloned().unwrap_or_else(|| first.clone());
    let echo = Rc::new(RefCell::new(Vec::new()));
    let mut buffer: Vec<u8> = Vec::new();
    // Xrdcmds sets promptstr to $prompt's first word at the start of every
    // command (exec.c:955-963); pprompt advances it to the second while a
    // construct still wants lines (lex.c:99-114).
    let mut continuing = false;
    let mut last_cmd_ms = 0u64;
    let config = RcConfig::load().unwrap_or_default();
    let is_tty = isatty(interp.sys(), fd);
    let term = first_var(interp, b"TERM");
    let colorterm = first_var(interp, b"COLORTERM");
    let mut raw_enabled = crate::line_edit::raw_requested(
        &config,
        is_tty,
        term.as_deref(),
        colorterm.as_deref(),
    ) && interp.raw_mode_factory().is_some();
    let mut history_store: Option<crate::history::FileHistoryStore> = None;
    let mut history: Option<crate::history::History> = None;
    if raw_enabled && config.history_enable {
        let home = first_var(interp, b"home");
        if let Some(path) = config.resolve_history_path(home.as_deref()) {
            let store = crate::history::FileHistoryStore::new(path);
            let loaded = crate::history::History::load(&store, &config)
                .unwrap_or_else(|_| crate::history::History::from_config(&config));
            history = Some(loaded);
            history_store = Some(store);
        } else {
            history = Some(crate::history::History::from_config(&config));
        }
    }
    loop {
        if !continuing && prompt::has_prompt_function(interp) {
            prompt::invoke_prompt_function(interp, last_cmd_ms);
            let refreshed = interp.vars().get(b"prompt");
            first = refreshed.first().cloned().unwrap_or_else(|| b"% ".to_vec());
            later = refreshed.get(1).cloned().unwrap_or_else(|| first.clone());
        }
        let prompt = if continuing { &later } else { &first };
        let mut line = Vec::new();
        let mut eof = false;
        let mut interrupted = false;
        let mut raw_used = false;
        let mut raw_handled = false;
        if raw_enabled {
            if let Some(factory) = interp.raw_mode_factory() {
                if let Some(guard) = factory() {
                    let live = live_environment(interp);
                    let ctx = HighlightContext::new(live.clone());
                    let mut io = SysTermIo::new(interp.sys(), fd, 80);
                    let outcome = crate::line_edit::edit_line(
                        &mut io,
                        prompt,
                        &config,
                        &ctx,
                        &live,
                        history.as_ref(),
                    );
                    drop(guard);
                    match outcome {
                        Ok(EditOutcome::Line(bytes)) => {
                            line = bytes;
                            if line.last() != Some(&b'\n') {
                                line.push(b'\n');
                            }
                            raw_used = true;
                        }
                        Ok(EditOutcome::Interrupted) => interrupted = true,
                        Ok(EditOutcome::Eof) | Err(_) => eof = true,
                    }
                    raw_handled = true;
                } else {
                    raw_enabled = false;
                }
            } else {
                raw_enabled = false;
            }
        }
        if !raw_handled {
            write(interp, prompt);
            loop {
                let mut byte = [0u8; 1];
                match interp.sys().read(fd, &mut byte) {
                    Ok(0) => {
                        eof = true;
                        break;
                    }
                    Ok(_) => {
                        line.push(byte[0]);
                        if byte[0] == b'\n' {
                            break;
                        }
                    }
                    Err(error) if error.kind() == io::ErrorKind::Interrupted => {
                        interrupted = true;
                        break;
                    }
                    Err(_) => {
                        eof = true;
                        break;
                    }
                }
            }
        }
        if interrupted {
            write(interp, b"\n");
            buffer.clear();
            continuing = false;
            continue;
        }
        buffer.extend_from_slice(&line);
        if eof && buffer.is_empty() {
            return Flow::Ok;
        }
        if eof && buffer.last() != Some(&b'\n') {
            buffer.push(b'\n');
        }
        let history_entry = if raw_used && !buffer.is_empty() {
            let mut entry = buffer.clone();
            while entry.last() == Some(&b'\n') {
                entry.pop();
            }
            if entry.is_empty() { None } else { Some(entry) }
        } else {
            None
        };
        let mut parser = Parser::with_hooks(Bytes::new(&buffer), Echo { bytes: echo.clone() });
        parser.lexer_mut().set_interactive(true);
        parser.lexer_mut().set_verbose(interp.flags().v);
        parser.lexer_mut().set_verbose_all(interp.flags().big_v);
        let parsed = parser.parse_all();
        let echoed = std::mem::take(&mut *echo.borrow_mut());
        write(interp, &echoed);
        match parsed {
            Ok(lines) => {
                if let Some(entry) = history_entry
                    && config.history_enable
                    && let Some(store_history) = history.as_mut()
                {
                    let changed = if let Some(store) = history_store.as_mut() {
                        store_history.record(store, &entry).unwrap_or(false)
                    } else {
                        store_history.add(&entry)
                    };
                    let _ = changed;
                }
                buffer.clear();
                continuing = false;
                let started = clock.now_ms();
                for line in &lines {
                    interp.run_lines(std::slice::from_ref(line));
                }
                last_cmd_ms = clock.now_ms().saturating_sub(started);
                if eof {
                    return Flow::Ok;
                }
            }
            Err(error) if incomplete(&error) && !eof => {
                continuing = true;
                continue;
            }
            Err(error) => {
                let text = error.text(Some(file), true);
                write(interp, &text);
                interp.set_status(error.message().as_bytes());
                buffer.clear();
                continuing = false;
                if eof {
                    return Flow::Ok;
                }
            }
        }
    }
}

fn first_var<S: Sys, V: Vars>(interp: &Interp<'_, S, V>, name: &[u8]) -> Option<Vec<u8>> {
    interp.vars().get(name).into_iter().next()
}

/// Whether a parse error is the end of the bytes, not a fault: the
/// construct wants another line (`getnext` at the end of the input).
fn incomplete(error: &ParseError) -> bool {
    matches!(
        error,
        ParseError::Syntax { token: None, message, .. } if message == "syntax error"
    )
}

/// The lexer's echo hook (`lex.c:489-491`).
struct Echo {
    bytes: Rc<RefCell<Vec<u8>>>,
}

impl Hooks for Echo {
    fn echo(&mut self, c: char) {
        let mut owned = [0u8; 4];
        self.bytes.borrow_mut().extend_from_slice(c.encode_utf8(&mut owned).as_bytes());
    }
}

fn write<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>, mut bytes: &[u8]) {
    while !bytes.is_empty() {
        match interp.sys().write(STDERR, bytes) {
            Ok(0) => break,
            Ok(count) => bytes = &bytes[count..],
            Err(_) => break,
        }
    }
}

#[derive(Clone, Default)]
struct LiveEnv {
    env_vars: Vec<Vec<u8>>,
    functions: Vec<Vec<u8>>,
    path_dirs: Vec<Vec<u8>>,
}

impl CompleteEnv for LiveEnv {
    fn env_vars(&self) -> Vec<Vec<u8>> {
        self.env_vars.clone()
    }

    fn functions(&self) -> Vec<Vec<u8>> {
        self.functions.clone()
    }

    fn path_dirs(&self) -> Vec<Vec<u8>> {
        self.path_dirs.clone()
    }

    fn list_dir(&self, dir: &[u8]) -> Vec<Vec<u8>> {
        fs_list_dir(dir)
    }

    fn stat_mode(&self, path: &[u8]) -> Option<u32> {
        fs_stat_mode(path)
    }

    fn read_file(&self, path: &[u8]) -> Option<Vec<u8>> {
        std::fs::read(path_from_bytes(path)).ok()
    }
}

impl HighlightEnv for LiveEnv {
    fn is_function(&self, name: &[u8]) -> bool {
        self.functions.iter().any(|function| function == name)
    }

    fn env_names(&self) -> Vec<Vec<u8>> {
        self.env_vars.clone()
    }

    fn path_dirs(&self) -> Vec<Vec<u8>> {
        self.path_dirs.clone()
    }

    fn list_dir(&self, dir: &[u8]) -> Vec<Vec<u8>> {
        fs_list_dir(dir)
    }

    fn stat_mode(&self, path: &[u8]) -> Option<u32> {
        fs_stat_mode(path)
    }
}

fn live_environment<S: Sys, V: Vars>(interp: &mut Interp<'_, S, V>) -> LiveEnv {
    let mut env_vars = interp.vars().names();
    let mut functions = interp.vars().function_names();
    if let Ok(entries) = interp.sys().env_list() {
        for (name, _) in entries {
            if let Some(function) = name.strip_prefix(b"fn#".as_slice()) {
                functions.push(function.to_vec());
            } else {
                env_vars.push(name);
            }
        }
    }
    env_vars.retain(|name| !name.starts_with(b"fn#"));
    env_vars.sort();
    env_vars.dedup();
    functions.sort();
    functions.dedup();
    let path_dirs = interp.vars().get(b"path");
    LiveEnv { env_vars, functions, path_dirs }
}

fn path_from_bytes(bytes: &[u8]) -> std::path::PathBuf {
    std::path::PathBuf::from(String::from_utf8_lossy(bytes).into_owned())
}

fn fs_list_dir(dir: &[u8]) -> Vec<Vec<u8>> {
    let Ok(entries) = std::fs::read_dir(path_from_bytes(dir)) else {
        return Vec::new();
    };
    entries
        .filter_map(Result::ok)
        .map(|entry| entry.file_name().as_encoded_bytes().to_vec())
        .collect()
}

#[allow(unexpected_cfgs)]
fn fs_stat_mode(path: &[u8]) -> Option<u32> {
    let metadata = std::fs::metadata(path_from_bytes(path)).ok()?;
    #[cfg(target_os = "r9")]
    {
        use std::os::r9::fs::MetadataExt;
        Some(metadata.mode())
    }
    #[cfg(not(target_os = "r9"))]
    {
        if metadata.is_dir() {
            Some(crate::sys::DMDIR | 0o755)
        } else {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if metadata.permissions().mode() & 0o111 != 0 {
                    Some(0o755)
                } else {
                    Some(0o644)
                }
            }
            #[cfg(not(unix))]
            {
                Some(0o644)
            }
        }
    }
}

#[cfg(test)]
mod tests;
