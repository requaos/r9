//! Plan 9 `init(8)` in safe Rust, with the `/lib/namespace` reader.
//!
//! [`init_system`] performs the setup the donor's `main` does: priority,
//! `#e` environment, timezone and the new namespace.  [`serve`] is the
//! rc loop.  Both go through [`InitOps`], so the whole sequence is
//! pinned on the host; [`SystemOps`] is the live implementation.
//!
//! The namespace file's grammar is in [`newns`]: `bind`, `mount`,
//! `unmount`, `cd`, `clear`, `import`, includes and `$` expansion, as
//! `sys/src/libauth/newns.c` reads them.
//!
//! cpurc and every rc are the donor's `fexec` children: a plain `fork()`
//! (`RFPROC|RFFDG|RFREND`) that then takes `RFNOTEG`, so they share
//! init's name space and environment group.  What cpurc binds and sets
//! is the console rc's, and a restarted rc keeps what the last one did.

#![deny(unsafe_code)]
#![allow(unexpected_cfgs)]

pub mod newns;

use std::fmt;

/// The service `init` was told to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    Cpu,
    Terminal,
}

impl Service {
    pub fn as_str(self) -> &'static str {
        match self {
            Service::Cpu => "cpu",
            Service::Terminal => "terminal",
        }
    }
}

/// What the command line asked for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Options {
    pub service: Service,
    pub manual: bool,
    pub command: Option<String>,
}

impl Default for Options {
    fn default() -> Options {
        Options { service: Service::Cpu, manual: false, command: None }
    }
}

/// Why a command line was refused.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    UnknownOption(char),
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::UnknownOption(letter) => write!(f, "unknown option -{letter}"),
        }
    }
}

/// `init [-cmt] [command]`, as `ARGBEGIN`/`ARGEND` reads it: options
/// first, then at most one command.
pub fn parse_args(args: &[String]) -> Result<Options, ParseError> {
    let mut options = Options::default();
    let mut operands = Vec::new();
    let mut options_done = false;
    for arg in args {
        if options_done || arg == "-" || !arg.starts_with('-') {
            options_done = true;
            operands.push(arg.clone());
            continue;
        }
        if arg == "--" {
            options_done = true;
            continue;
        }
        for letter in arg[1..].chars() {
            match letter {
                'c' => options.service = Service::Cpu,
                't' => options.service = Service::Terminal,
                'm' => options.manual = true,
                other => return Err(ParseError::UnknownOption(other)),
            }
        }
    }
    options.command = operands.into_iter().next();
    Ok(options)
}

/// The calls `init` makes, so its order is testable without a kernel.
pub trait InitOps {
    /// This process's pid.
    fn pid(&mut self) -> u32;
    /// `#p/<pid>/ctl`: `pri 10`.
    fn set_priority(&mut self, pid: u32, priority: i32) -> Result<(), String>;
    /// One of `#c`'s files, as bytes: a device file may be zero-length.
    fn read(&mut self, path: &str) -> Result<Vec<u8>, String>;
    /// One of `#e`'s files.
    fn write(&mut self, path: &str, value: &[u8]) -> Result<(), String>;
    /// `newns(user, 0)`: a fresh namespace and environment, then
    /// `/lib/namespace`; the lines that failed, each skipped.
    fn setup_namespace(&mut self, user: &str) -> Result<newns::Report, String>;
    /// The donor's `fexec`: `/bin/rc` with `args` in a child sharing this
    /// name space and environment, awaited; its exit message (empty for
    /// success), or the fork's failure.
    fn rc(&mut self, args: &[String]) -> Result<String, String>;
    /// `sleep(1000)` between attempts.
    fn sleep_ms(&mut self, millis: u64);
    /// The donor's "sleeping because exec failed": never returns live.
    fn sleep_forever(&mut self);
    /// The console, for the donor's `print`s.
    fn print(&mut self, message: &str);
    /// A warning on the standard error.
    fn warn(&mut self, message: &str);
}

/// What the setup found, for the caller and the tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Setup {
    pub cpu: String,
    pub user: String,
    pub system_name: String,
    pub service: Service,
}

/// The environment file's first value: bytes up to a NUL, no trailing
/// newline.  A device file's contents are read as they come.
pub fn env_value(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim_end_matches(['\n', '\r']).to_string()
}

fn read_env<O: InitOps>(ops: &mut O, path: &str) -> String {
    match ops.read(path) {
        Ok(bytes) => env_value(&bytes),
        Err(error) => {
            ops.warn(&format!("init: can't open {path}: {error}"));
            "*unknown*".to_string()
        }
    }
}

fn set_env<O: InitOps>(ops: &mut O, path: &str, value: &str) {
    if let Err(error) = ops.write(path, value.as_bytes()) {
        ops.warn(&format!("init: can't open {path}: {error}"));
    }
}

/// The donor's `main` up to the loop: priority, environment, timezone and
/// namespace.  Warnings are not fatal, exactly as the donor's `print`s are
/// not.
pub fn init_system<O: InitOps>(ops: &mut O, options: &Options) -> Setup {
    let pid = ops.pid();
    if let Err(error) = ops.set_priority(pid, 10) {
        ops.warn(&format!("init: warning: can't set priority: {error}"));
    }

    let cpu = read_env(ops, "#e/cputype");
    set_env(ops, "#e/objtype", &cpu);
    set_env(ops, "#e/service", options.service.as_str());
    match ops.read("/adm/timezone/local") {
        Ok(timezone) => set_env(ops, "#e/timezone", &env_value(&timezone)),
        Err(error) => ops.warn(&format!("init: can't open /adm/timezone/local: {error}")),
    }
    let user = read_env(ops, "#c/user");
    let system_name = read_env(ops, "#c/sysname");

    match ops.setup_namespace(&user) {
        Ok(report) => {
            for line in report.errors {
                ops.warn(&format!("init: newns: {line}"));
            }
        }
        Err(error) => ops.warn(&format!("init: newns: {error}")),
    }

    Setup { cpu, user, system_name, service: options.service }
}

/// What rc runs in a round.  The first round may run the command line's
/// command; after it, `init` keeps starting rc by hand (`manual = 1`).
pub fn rc_args(options: &Options, first: bool) -> Vec<String> {
    if first && let Some(command) = &options.command {
        return vec!["-c".into(), command.clone()];
    }
    let is_cpu = options.service == Service::Cpu;
    if options.manual || is_cpu {
        Vec::new()
    } else if options.service == Service::Terminal {
        vec!["-c".into(), ". /rc/bin/termrc; home=/usr/$user; cd; . lib/profile".into()]
    } else {
        Vec::new()
    }
}

/// `cpustart`: `/bin/rc -c /rc/bin/cpurc` in cpu mode, unless `-m`.
pub fn cpu_start<O: InitOps>(ops: &mut O, options: &Options) {
    if options.service != Service::Cpu || options.manual {
        return;
    }
    fexec(ops, &["-c".into(), "/rc/bin/cpurc".into()]);
}

/// The donor's `fexec` after the fork: a status that says "exec error"
/// stops init for good, any other is printed.
fn fexec<O: InitOps>(ops: &mut O, args: &[String]) {
    match ops.rc(args) {
        Ok(message) if message.contains("exec error") => {
            ops.print(&format!("init: exit string {message}\n"));
            ops.print("init: sleeping because exec failed\n");
            ops.sleep_forever();
        }
        Ok(message) if !message.is_empty() => {
            ops.print(&format!("init: rc exit status: {message}\n"));
        }
        Ok(_) => {}
        Err(error) => ops.print(&format!("init: fork error: {error}\n")),
    }
}

/// The donor's `for(;;)`: announce rc, run it, sleep a second, and from
/// then on start rc with no arguments.  `rounds` bounds it for tests and
/// gives the live `init` its forever.
pub fn serve<O: InitOps>(ops: &mut O, options: &Options, rounds: usize) {
    let mut round = options.clone();
    for _ in 0..rounds {
        ops.print("\ninit: starting /bin/rc\n");
        let args = rc_args(&round, true);
        fexec(ops, &args);
        // The donor's `manual = 1; cmd = 0` after the first round.
        round.manual = true;
        round.command = None;
        ops.sleep_ms(1000);
    }
}

/// The live implementation.  `rc` is `std::process`'s child, so this
/// program keeps no `unsafe` of its own.
pub struct SystemOps;

impl InitOps for SystemOps {
    fn pid(&mut self) -> u32 {
        std::process::id()
    }

    fn set_priority(&mut self, pid: u32, priority: i32) -> Result<(), String> {
        std::fs::write(format!("#p/{pid}/ctl"), format!("pri {priority}"))
            .map_err(|error| error.to_string())
    }

    fn read(&mut self, path: &str) -> Result<Vec<u8>, String> {
        std::fs::read(path).map_err(|error| error.to_string())
    }

    fn write(&mut self, path: &str, value: &[u8]) -> Result<(), String> {
        std::fs::write(path, value).map_err(|error| error.to_string())
    }

    fn setup_namespace(&mut self, user: &str) -> Result<newns::Report, String> {
        #[cfg(target_os = "r9")]
        {
            let mut namespace = newns::LiveNamespace;
            newns::load(&mut namespace, user, None)
        }
        #[cfg(not(target_os = "r9"))]
        {
            let _ = user;
            Err("a new namespace is an r9 target's".into())
        }
    }

    #[cfg(target_os = "r9")]
    fn rc(&mut self, args: &[String]) -> Result<String, String> {
        let args = args.to_vec();
        // SAFETY: init starts no thread and its fork child touches nothing of
        // the parent's before the exec; `Command::exec` only builds argv.
        #[allow(unsafe_code)]
        let pid = unsafe {
            std::os::r9::fork(move || {
                use std::os::r9::process::CommandExt;
                use std::os::r9::{Rfork, rfork_self};
                let _ = rfork_self(Rfork::RFNOTEG);
                let error = std::process::Command::new("/bin/rc").args(&args).exec();
                eprintln!("init: exec error: {error}");
                std::os::r9::exit(b"exec")
            })
        }
        .map_err(|error| error.to_string())?;
        loop {
            match std::os::r9::wait() {
                Ok(Some(message)) if message.pid() == pid => {
                    return Ok(String::from_utf8_lossy(message.message()).into_owned());
                }
                Ok(Some(_)) => continue,
                Ok(None) => return Err("wait: no children".into()),
                Err(error) => return Err(format!("wait error: {error}")),
            }
        }
    }

    #[cfg(not(target_os = "r9"))]
    fn rc(&mut self, args: &[String]) -> Result<String, String> {
        let status = std::process::Command::new("/bin/rc")
            .args(args)
            .status()
            .map_err(|error| error.to_string())?;
        Ok(if status.success() { String::new() } else { status.code().unwrap_or(1).to_string() })
    }

    fn sleep_ms(&mut self, millis: u64) {
        std::thread::sleep(std::time::Duration::from_millis(millis));
    }

    fn sleep_forever(&mut self) {
        loop {
            std::thread::sleep(std::time::Duration::from_secs(1000));
        }
    }

    fn print(&mut self, message: &str) {
        use std::io::Write;
        let _ = std::io::stdout().write_all(message.as_bytes());
        let _ = std::io::stdout().flush();
    }

    fn warn(&mut self, message: &str) {
        eprintln!("{message}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    #[derive(Default)]
    struct Mock {
        pid: u32,
        calls: Vec<String>,
        priority: Option<(u32, i32)>,
        written: Vec<(String, String)>,
        namespace: Option<(String, String)>,
        rc: Vec<Vec<String>>,
        printed: Vec<String>,
        warnings: Vec<String>,
        priority_error: bool,
        ns_errors: Vec<String>,
        /// rc's exit messages, last first.
        statuses: Vec<String>,
    }

    impl Mock {
        fn new() -> Mock {
            Mock { pid: 17, ..Mock::default() }
        }
    }

    impl InitOps for Mock {
        fn pid(&mut self) -> u32 {
            self.pid
        }

        fn set_priority(&mut self, pid: u32, priority: i32) -> Result<(), String> {
            self.calls.push("priority".into());
            self.priority = Some((pid, priority));
            if self.priority_error { Err("permission denied".into()) } else { Ok(()) }
        }

        fn read(&mut self, path: &str) -> Result<Vec<u8>, String> {
            self.calls.push(format!("read {path}"));
            match path {
                "#e/cputype" => Ok(b"amd64\0".to_vec()),
                "#c/user" => Ok(b"glenda\n".to_vec()),
                "#c/sysname" => Ok(b"cirno".to_vec()),
                "/adm/timezone/local" => Ok(b"EST -18000 EDT -14400 0 1000\n".to_vec()),
                _ => Err("file does not exist".into()),
            }
        }

        fn write(&mut self, path: &str, value: &[u8]) -> Result<(), String> {
            self.calls.push(format!("write {path}"));
            self.written.push((path.into(), String::from_utf8_lossy(value).into_owned()));
            Ok(())
        }

        fn setup_namespace(&mut self, user: &str) -> Result<newns::Report, String> {
            self.calls.push("newns".into());
            self.namespace = Some((user.into(), "/lib/namespace".into()));
            Ok(newns::Report { errors: self.ns_errors.clone(), ..Default::default() })
        }

        fn rc(&mut self, args: &[String]) -> Result<String, String> {
            self.calls.push(format!("rc {args:?}"));
            self.rc.push(args.to_vec());
            Ok(self.statuses.pop().unwrap_or_default())
        }

        fn sleep_ms(&mut self, millis: u64) {
            self.calls.push(format!("sleep {millis}"));
        }

        fn sleep_forever(&mut self) {
            self.calls.push("sleep forever".into());
        }

        fn print(&mut self, message: &str) {
            self.printed.push(message.into());
        }

        fn warn(&mut self, message: &str) {
            self.warnings.push(message.into());
        }
    }

    #[test]
    fn the_command_line_is_argbegins() {
        assert_eq!(parse_args(&args(&[])).unwrap(), Options::default());
        let o = parse_args(&args(&["-t", "-m", "rc", "-c", "ls"])).unwrap();
        assert_eq!(o.service, Service::Terminal);
        assert!(o.manual);
        assert_eq!(o.command.as_deref(), Some("rc"));
        let o = parse_args(&args(&["-mt"])).unwrap();
        assert!(o.manual);
        assert_eq!(o.service, Service::Terminal);
        assert_eq!(parse_args(&args(&["-z"])), Err(ParseError::UnknownOption('z')));
        // ARGEND: what follows the first operand is not an option.
        let o = parse_args(&args(&["command", "-t"])).unwrap();
        assert_eq!(o.service, Service::Cpu);
        assert_eq!(o.command.as_deref(), Some("command"));
    }

    #[test]
    fn setup_sets_priority_environment_timezone_and_namespace() {
        let mut ops = Mock::new();
        let setup = init_system(&mut ops, &Options::default());
        assert_eq!(ops.priority, Some((17, 10)));
        assert_eq!(
            setup,
            Setup {
                cpu: "amd64".into(),
                user: "glenda".into(),
                system_name: "cirno".into(),
                service: Service::Cpu,
            }
        );
        assert_eq!(ops.namespace, Some(("glenda".into(), "/lib/namespace".into())));
        assert_eq!(
            ops.written,
            vec![
                ("#e/objtype".into(), "amd64".into()),
                ("#e/service".into(), "cpu".into()),
                ("#e/timezone".into(), "EST -18000 EDT -14400 0 1000".into()),
            ]
        );
        assert_eq!(
            ops.calls,
            vec![
                "priority",
                "read #e/cputype",
                "write #e/objtype",
                "write #e/service",
                "read /adm/timezone/local",
                "write #e/timezone",
                "read #c/user",
                "read #c/sysname",
                "newns",
            ]
        );
    }

    #[test]
    fn a_priority_failure_warns_and_goes_on() {
        let mut ops = Mock { priority_error: true, ..Mock::new() };
        let _ = init_system(&mut ops, &Options::default());
        assert!(ops.warnings.iter().any(|w| w.contains("can't set priority")));
        assert_eq!(ops.namespace, Some(("glenda".into(), "/lib/namespace".into())));
    }

    #[test]
    fn the_terminal_command_comes_from_the_donor() {
        let terminal = Options { service: Service::Terminal, ..Options::default() };
        assert_eq!(
            rc_args(&terminal, true),
            vec![
                "-c".to_string(),
                ". /rc/bin/termrc; home=/usr/$user; cd; . lib/profile".to_string()
            ]
        );
        let cpu = Options::default();
        assert!(rc_args(&cpu, true).is_empty());
        let manual = Options { manual: true, ..Options::default() };
        assert!(rc_args(&manual, true).is_empty());
        let command = Options { command: Some("date".into()), ..Options::default() };
        assert_eq!(rc_args(&command, true), vec!["-c".to_string(), "date".to_string()]);
        assert!(rc_args(&command, false).is_empty());
    }

    #[test]
    fn cpu_mode_runs_cpurc_once_and_manual_does_not() {
        let mut ops = Mock::new();
        cpu_start(&mut ops, &Options::default());
        assert_eq!(ops.rc, vec![vec!["-c".to_string(), "/rc/bin/cpurc".to_string()]]);
        let mut manual = Mock::new();
        cpu_start(&mut manual, &Options { manual: true, ..Options::default() });
        assert!(manual.rc.is_empty());
        let mut terminal = Mock::new();
        cpu_start(&mut terminal, &Options { service: Service::Terminal, ..Options::default() });
        assert!(terminal.rc.is_empty());
    }

    #[test]
    fn the_loop_announces_rc_and_runs_it() {
        let mut ops = Mock::new();
        let options = Options { command: Some("echo hi".into()), ..Options::default() };
        serve(&mut ops, &options, 2);
        assert_eq!(
            ops.rc,
            vec![vec!["-c".to_string(), "echo hi".to_string()], Vec::<String>::new()]
        );
        assert_eq_warnings(&ops.printed);
    }

    fn assert_eq_warnings(warnings: &[String]) {
        assert_eq!(warnings.iter().filter(|w| w.contains("starting /bin/rc")).count(), 2);
        assert!(warnings[0].starts_with('\n'));
    }

    #[test]
    fn failed_namespace_lines_are_warnings_and_setup_goes_on() {
        let mut ops = Mock {
            ns_errors: vec!["/lib/namespace:3: bind #l /net: no device".into()],
            ..Mock::new()
        };
        let setup = init_system(&mut ops, &Options::default());
        assert_eq!(setup.user, "glenda");
        assert_eq!(ops.warnings, vec!["init: newns: /lib/namespace:3: bind #l /net: no device"]);
    }

    #[test]
    fn rc_statuses_are_printed_and_an_exec_error_stops_init() {
        let mut ops =
            Mock { statuses: vec!["rc 12: exec error".into(), "rc: died".into()], ..Mock::new() };
        serve(&mut ops, &Options::default(), 2);
        assert!(ops.printed.contains(&"init: rc exit status: rc: died\n".to_string()));
        assert!(ops.printed.contains(&"init: sleeping because exec failed\n".to_string()));
        assert!(ops.calls.contains(&"sleep forever".to_string()));

        let mut cpu = Mock { statuses: vec!["exec error".into()], ..Mock::new() };
        cpu_start(&mut cpu, &Options::default());
        assert_eq!(cpu.calls.last().map(String::as_str), Some("sleep forever"));
    }

    #[test]
    fn env_values_stop_at_nul_and_drop_one_newline() {
        assert_eq!(env_value(b"pc\0junk"), "pc");
        assert_eq!(env_value(b"cirno\n"), "cirno");
        assert_eq!(env_value(b""), "");
    }
}
