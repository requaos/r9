//! `boot(8)` — the first program the kernel runs, in safe Rust.
//!
//! The sequence follows `sys/src/9k/boot/boot.c`: mount the boot file
//! system, put the root on `/` and `/tmp`, give the kernel a time, and
//! exec `/<objtype>/init` with `-c` or `-t`.  [`boot`] is the sequence
//! and [`BootOps`] the calls it makes, so the order is pinned on the
//! host; `SystemBoot` is the live implementation.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::fmt;

/// The bootfs archive, when it is a file rather than a posted service.
pub const BOOTFS_ARCHIVE: &str = "/boot/bootfs.paq";

/// The service the booted system is to be.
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

/// What the boot command line asked for.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Options {
    /// `-m`: the init that starts is manual.
    pub manual: bool,
    /// `-k`: keep the boot processor's caches (accepted, the donor's).
    pub keep: bool,
    /// `-f`: fast boot (accepted, the donor's).
    pub fast: bool,
    /// The root method, with any `!rootspec`.
    pub method: Option<String>,
}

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

/// `boot [-kmf] [method[!rootspec]]`, as `ARGBEGIN`/`ARGEND` reads it.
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
                'k' => options.keep = true,
                'm' => options.manual = true,
                'f' => options.fast = true,
                other => return Err(ParseError::UnknownOption(other)),
            }
        }
    }
    options.method = operands.into_iter().next();
    Ok(options)
}

/// `bind` and `mount` flags as boot uses them.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BootFlags {
    pub after: bool,
    pub before: bool,
    pub create: bool,
}

impl BootFlags {
    pub const AFTER_CREATE: BootFlags = BootFlags { after: true, before: false, create: true };
    pub const REPLACE_CREATE: BootFlags =
        BootFlags { after: false, before: false, create: true };
}

/// The calls `boot` makes.
pub trait BootOps {
    /// A file of `#e` or `#c`: `cputype`, `service`, `bootargs`, `init`.
    fn read_env(&mut self, path: &str) -> Result<Vec<u8>, String>;
    fn write_env(&mut self, path: &str, value: &str) -> Result<(), String>;
    /// Mount the bootfs, from `#s/boot` or the archive.
    fn mount_bootfs(&mut self, archive: &str) -> Result<(), String>;
    fn bind(&mut self, source: &str, target: &str, flags: BootFlags) -> Result<(), String>;
    /// `#c/time`, as the kernel gives it: seconds, or an error.
    fn read_time(&mut self) -> Result<i64, String>;
    /// The mtime of the mounted root, in seconds.
    fn root_mtime(&mut self, path: &str) -> Result<i64, String>;
    fn set_time(&mut self, seconds: i64) -> Result<(), String>;
    /// Exec the first user program; its status is the boot's.
    fn exec(&mut self, program: &str, args: &[String]) -> Result<i32, String>;
}

/// What `boot` decided, for the caller and the tests.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Plan {
    pub objtype: String,
    pub service: Service,
    pub manual: bool,
    pub program: String,
    pub args: Vec<String>,
    pub time_set: bool,
}

/// One of `#e`'s values: bytes to a NUL, no trailing newline.
pub fn env_value(bytes: &[u8]) -> String {
    let end = bytes.iter().position(|&byte| byte == 0).unwrap_or(bytes.len());
    String::from_utf8_lossy(&bytes[..end]).trim_end_matches(['\n', '\r']).to_string()
}

fn read_env<O: BootOps>(ops: &mut O, path: &str) -> String {
    ops.read_env(path).map(|bytes| env_value(&bytes)).unwrap_or_default()
}

/// The donor's `boot`: mount bootfs, bind the root, set the time, exec
/// init.  A failure to set the time is a warning; everything else stops
/// the boot.
pub fn boot<O: BootOps>(ops: &mut O, options: &Options) -> Result<Plan, String> {
    let mut objtype = read_env(ops, "#e/cputype");
    if objtype.is_empty() {
        objtype = std::env::consts::ARCH.to_string();
    }

    ops.mount_bootfs(BOOTFS_ARCHIVE)?;
    ops.bind("/root", "/", BootFlags::AFTER_CREATE)?;
    ops.bind("/root", "/tmp", BootFlags::REPLACE_CREATE)?;

    // settime(1, -1, nil): the root's mtime when `#c/time` has none.
    let mut time_set = false;
    let current = ops.read_time().and_then(|seconds| {
        seconds.to_string().parse::<i64>().map_err(|error| error.to_string())
    });
    if current.unwrap_or(0) <= 0
        && let Ok(seconds) = ops.root_mtime("/tmp")
    {
        match ops.set_time(seconds) {
            Ok(()) => time_set = true,
            Err(error) => eprintln!("boot: can't set #c/time: {error}"),
        }
    }

    let service = service(ops, options);
    let (program, args) = init_command(ops, &objtype, service, options.manual);

    let status = ops.exec(&program, &args)?;
    let _ = status;
    Ok(Plan { objtype, service, manual: options.manual, program, args, time_set })
}

/// `#e/service` first, then a `-c` or `-t` in bootargs or the command
/// line; cpu is what neither says.
fn service<O: BootOps>(ops: &mut O, options: &Options) -> Service {
    let named = read_env(ops, "#e/service").to_ascii_lowercase();
    let bootargs = read_env(ops, "#e/bootargs").to_ascii_lowercase();
    let method = options.method.as_deref().unwrap_or("").to_ascii_lowercase();
    let words = format!("{bootargs} {method}");
    let terminal = words
        .split_whitespace()
        .any(|word| word == "-t" || word == "t" || word == "terminal");
    let cpu = words.split_whitespace().any(|word| word == "-c" || word == "c" || word == "cpu");
    if terminal || (!cpu && named.contains("terminal")) {
        Service::Terminal
    } else {
        Service::Cpu
    }
}

/// `/<objtype>/init -c|-t [-m]`, or `#e/init`'s own words, with
/// `argv[0]` made the program's basename as the donor's does.
fn init_command<O: BootOps>(
    ops: &mut O,
    objtype: &str,
    service: Service,
    manual: bool,
) -> (String, Vec<String>) {
    let override_command = read_env(ops, "#e/init");
    let mut words = if override_command.trim().is_empty() {
        let mut words = vec![format!("/{objtype}/init")];
        words.push(match service {
            Service::Cpu => "-c".to_string(),
            Service::Terminal => "-t".to_string(),
        });
        if manual {
            words.push("-m".to_string());
        }
        words
    } else {
        override_command.split_whitespace().map(str::to_string).collect()
    };
    let program = words.remove(0);
    words.insert(0, basename(&program).to_string());
    (program, words)
}

fn basename(path: &str) -> &str {
    path.rsplit('/').find(|part| !part.is_empty()).unwrap_or(path)
}

/// The live boot: `std::os::r9` and `std::process`.
pub struct SystemBoot;

impl BootOps for SystemBoot {
    fn read_env(&mut self, path: &str) -> Result<Vec<u8>, String> {
        std::fs::read(path).map_err(|error| error.to_string())
    }

    fn write_env(&mut self, path: &str, value: &str) -> Result<(), String> {
        std::fs::write(path, value).map_err(|error| error.to_string())
    }

    fn mount_bootfs(&mut self, archive: &str) -> Result<(), String> {
        #[cfg(target_os = "r9")]
        {
            use std::os::fd::AsFd;
            use std::os::r9::{MountFlags, mount};
            use std::path::Path;

            for source in ["#s/boot", "/srv/boot"] {
                if let Ok(file) = std::fs::OpenOptions::new().read(true).write(true).open(source) {
                    return mount(
                        file.as_fd(),
                        None,
                        Path::new("/boot"),
                        MountFlags::MREPL | MountFlags::MCREATE,
                        "",
                    )
                    .map_err(|error| error.to_string());
                }
            }
            // The archive's own server: it mounts into the shared
            // namespace, as boot's children do.
            if std::path::Path::new(archive).exists() {
                std::process::Command::new("/boot/paqfs")
                    .args(["-m", "/boot", archive])
                    .spawn()
                    .map_err(|error| error.to_string())?;
                std::thread::sleep(std::time::Duration::from_millis(200));
                return Ok(());
            }
            Err(format!("no bootfs: #s/boot, /srv/boot or {archive}"))
        }
        #[cfg(not(target_os = "r9"))]
        {
            let _ = archive;
            Err("mounting a bootfs is an r9 target's".into())
        }
    }

    fn bind(&mut self, source: &str, target: &str, flags: BootFlags) -> Result<(), String> {
        #[cfg(target_os = "r9")]
        {
            use std::os::r9::{MountFlags, bind};
            use std::path::Path;
            let mut mount_flags = if flags.after {
                MountFlags::MAFTER
            } else if flags.before {
                MountFlags::MBEFORE
            } else {
                MountFlags::MREPL
            };
            if flags.create {
                mount_flags = mount_flags.union(MountFlags::MCREATE);
            }
            bind(Path::new(source), Path::new(target), mount_flags)
                .map_err(|error| error.to_string())
        }
        #[cfg(not(target_os = "r9"))]
        {
            let _ = (source, target, flags);
            Err("bind is an r9 target's".into())
        }
    }

    fn read_time(&mut self) -> Result<i64, String> {
        let bytes = std::fs::read("#c/time").map_err(|error| error.to_string())?;
        env_value(&bytes).trim().parse().map_err(|error: std::num::ParseIntError| error.to_string())
    }

    fn root_mtime(&mut self, path: &str) -> Result<i64, String> {
        let modified = std::fs::metadata(path)
            .and_then(|metadata| metadata.modified())
            .map_err(|error| error.to_string())?;
        modified
            .duration_since(std::time::UNIX_EPOCH)
            .map(|duration| duration.as_secs() as i64)
            .map_err(|error| error.to_string())
    }

    fn set_time(&mut self, seconds: i64) -> Result<(), String> {
        std::fs::write("#c/time", seconds.to_string()).map_err(|error| error.to_string())
    }

    fn exec(&mut self, program: &str, args: &[String]) -> Result<i32, String> {
        let status = std::process::Command::new(program)
            .args(args)
            .status()
            .map_err(|error| error.to_string())?;
        Ok(status.code().unwrap_or(1))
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
        log: Vec<String>,
        env: std::collections::HashMap<String, String>,
        time: Option<i64>,
        mtime: i64,
    }

    impl Mock {
        fn new() -> Mock {
            let mut mock = Mock { mtime: 1_700_000_000, ..Mock::default() };
            mock.env.insert("#e/cputype".into(), "amd64".into());
            mock.env.insert("#e/service".into(), "cpu".into());
            mock
        }
    }

    impl BootOps for Mock {
        fn read_env(&mut self, path: &str) -> Result<Vec<u8>, String> {
            self.env
                .get(path)
                .map(|value| value.as_bytes().to_vec())
                .ok_or_else(|| "file does not exist".into())
        }

        fn write_env(&mut self, path: &str, value: &str) -> Result<(), String> {
            self.log.push(format!("setenv {path}={value}"));
            Ok(())
        }

        fn mount_bootfs(&mut self, archive: &str) -> Result<(), String> {
            self.log.push(format!("bootfs {archive}"));
            Ok(())
        }

        fn bind(&mut self, source: &str, target: &str, flags: BootFlags) -> Result<(), String> {
            self.log.push(format!("bind {source} {target} {flags:?}"));
            Ok(())
        }

        fn read_time(&mut self) -> Result<i64, String> {
            self.time.ok_or_else(|| "no time".into())
        }

        fn root_mtime(&mut self, path: &str) -> Result<i64, String> {
            self.log.push(format!("mtime {path}"));
            Ok(self.mtime)
        }

        fn set_time(&mut self, seconds: i64) -> Result<(), String> {
            self.log.push(format!("settime {seconds}"));
            Ok(())
        }

        fn exec(&mut self, program: &str, args: &[String]) -> Result<i32, String> {
            self.log.push(format!("exec {program} {args:?}"));
            Ok(0)
        }
    }

    #[test]
    fn the_donor_sequence_and_init_arguments() {
        let mut mock = Mock::new();
        let plan = boot(&mut mock, &Options::default()).unwrap();
        assert_eq!(
            mock.log,
            vec![
                format!("bootfs {BOOTFS_ARCHIVE}"),
                "bind /root / BootFlags { after: true, before: false, create: true }".to_string(),
                "bind /root /tmp BootFlags { after: false, before: false, create: true }"
                    .to_string(),
                "mtime /tmp".to_string(),
                "settime 1700000000".to_string(),
                "exec /amd64/init [\"init\", \"-c\"]".to_string(),
            ]
        );
        assert_eq!(plan.objtype, "amd64");
        assert_eq!(plan.service, Service::Cpu);
        assert!(plan.time_set);
        assert_eq!(plan.program, "/amd64/init");
        assert_eq!(plan.args, vec!["init", "-c"]);
    }

    #[test]
    fn an_existing_time_is_not_replaced() {
        let mut mock = Mock { time: Some(1_700_000_100), ..Mock::new() };
        let plan = boot(&mut mock, &Options::default()).unwrap();
        assert!(!plan.time_set);
        assert!(!mock.log.iter().any(|line| line.starts_with("settime")));
    }

    #[test]
    fn the_service_is_terminal_from_e_or_bootargs() {
        let mut mock = Mock::new();
        mock.env.insert("#e/service".into(), "terminal".into());
        assert_eq!(boot(&mut mock, &Options::default()).unwrap().service, Service::Terminal);

        let mut mock = Mock::new();
        mock.env.insert("#e/bootargs".into(), "-t".into());
        let plan = boot(&mut mock, &Options::default()).unwrap();
        assert_eq!(plan.service, Service::Terminal);
        assert_eq!(plan.args, vec!["init", "-t"]);

        let mut mock = Mock::new();
        mock.env.insert("#e/service".into(), "terminal".into());
        let options = Options { method: Some("-c".into()), ..Options::default() };
        assert_eq!(boot(&mut mock, &options).unwrap().service, Service::Cpu);
    }

    #[test]
    fn manual_passes_m_and_an_init_override_wins() {
        let mut mock = Mock::new();
        let plan = boot(&mut mock, &Options { manual: true, ..Options::default() }).unwrap();
        assert_eq!(plan.args, vec!["init", "-c", "-m"]);

        let mut mock = Mock::new();
        mock.env.insert("#e/init".into(), "/n/init -x y".into());
        let plan = boot(&mut mock, &Options::default()).unwrap();
        assert_eq!(plan.program, "/n/init");
        assert_eq!(plan.args, vec!["init", "-x", "y"]);
    }

    #[test]
    fn the_command_line_is_argbegins() {
        assert_eq!(
            parse_args(&args(&["-kmf", "local!9fat"])).unwrap(),
            Options { manual: true, keep: true, fast: true, method: Some("local!9fat".into()) }
        );
        assert_eq!(
            parse_args(&args(&["-z"])),
            Err(ParseError::UnknownOption('z'))
        );
        assert_eq!(
            parse_args(&args(&["local", "-m"])).unwrap().method.as_deref(),
            Some("local")
        );
    }

    #[test]
    fn env_values_stop_at_nul() {
        assert_eq!(env_value(b"amd64\0x"), "amd64");
        assert_eq!(env_value(b"terminal\n"), "terminal");
    }
}
