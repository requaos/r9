//! `boot(8)` — the first program the kernel runs, in safe Rust.
//!
//! The sequence follows `sys/src/9k/boot/boot.c`: bind the device trees,
//! mount the boot file system, put the root on `/` and `/tmp`, give the
//! kernel a time, start swap, and exec `/<objtype>/init` with `-c` or
//! `-t`.  [`boot`] is the sequence and [`BootOps`] the calls it makes, so
//! the order is pinned on the host; `SystemBoot` is the live
//! implementation.

#![forbid(unsafe_code)]
#![allow(unexpected_cfgs)]

use std::fmt;

/// The bootfs archive: the raw-image node the kernel's devroot serves the
/// mounted initrd through (`port/src/devroot.rs`), the donor `bootr9.c`'s
/// embed arg.
pub const BOOTFS_ARCHIVE: &str = "/rootfs.img";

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

/// How the root filesystem is to be mounted.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RootMethod {
    Paqfs,
    Fossil { dev: String, index: Option<String> },
}

fn parse_root_token(token: &str) -> Option<RootMethod> {
    let spec = token.strip_prefix("fossil!")?;
    if spec.is_empty() {
        return None;
    }
    match spec.split_once('!') {
        Some((dev, index)) if !dev.is_empty() && !index.is_empty() => {
            Some(RootMethod::Fossil { dev: dev.into(), index: Some(index.into()) })
        }
        Some(_) => None,
        None => Some(RootMethod::Fossil { dev: spec.into(), index: None }),
    }
}

/// Read `options.method` first, falling back to `#e/bootargs` tokens.
pub fn resolve_root_method<O: BootOps>(ops: &mut O, options: &Options) -> RootMethod {
    let method = options.method.clone().unwrap_or_default();
    let bootargs = read_env(ops, "#e/bootargs");
    for source in [method.as_str(), bootargs.as_str()] {
        for token in source.split_whitespace() {
            if let Some(root) = parse_root_token(token) {
                return root;
            }
        }
    }
    RootMethod::Paqfs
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
    pub const BEFORE_CREATE: BootFlags = BootFlags { after: false, before: true, create: true };
    pub const REPLACE: BootFlags = BootFlags { after: false, before: false, create: false };
    pub const REPLACE_CREATE: BootFlags =
        BootFlags { after: false, before: false, create: true };
}

/// The calls `boot` makes.
pub trait BootOps {
    /// A file of `#e` or `#c`: `cputype`, `service`, `bootargs`, `init`.
    fn read_env(&mut self, path: &str) -> Result<Vec<u8>, String>;
    fn write_env(&mut self, path: &str, value: &str) -> Result<(), String>;
    /// Mount the bootfs at `/root` over a pipe and post it as `#s/boot`.
    fn mount_bootfs(&mut self, archive: &str) -> Result<(), String>;
    /// Mount a Fossil root at `/root` by serving `dev` over a pipe.
    fn mount_fossil(
        &mut self,
        dev: &str,
        index: Option<&str>,
        budget_mib: &str,
    ) -> Result<(), String>;
    fn bind(&mut self, source: &str, target: &str, flags: BootFlags) -> Result<(), String>;
    /// `#c/time`, as the kernel gives it: seconds, or an error.
    fn read_time(&mut self) -> Result<i64, String>;
    /// The mtime of the mounted root, in seconds.
    fn root_mtime(&mut self, path: &str) -> Result<i64, String>;
    fn set_time(&mut self, seconds: i64) -> Result<(), String>;
    /// `#c/swap`: `start`.
    fn start_swap(&mut self) -> Result<(), String>;
    /// Start the memory filesystem and mount it at `mountpoint`.  The server
    /// posts `/srv/tmp` under its held posting so a new namespace can
    /// re-mount it (`mount -c #s/tmp /tmp`).
    fn start_ramfs(&mut self, objtype: &str, mountpoint: &str) -> Result<(), String>;
    /// The donor's `print`, on the console.
    fn print(&mut self, message: &str);
    fn warn(&mut self, message: &str);
    /// Exec the first user program, replacing this image.
    fn exec(&mut self, program: &str, args: &[String]) -> Result<(), String>;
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

/// Parse the leading seconds field of a `#c/time` record.
fn parse_time(bytes: &[u8]) -> Result<i64, String> {
    let text = env_value(bytes);
    let first = text.split_whitespace().next().ok_or_else(|| "empty #c/time".to_string())?;
    first.parse::<i64>().map_err(|error| error.to_string())
}

fn read_env<O: BootOps>(ops: &mut O, path: &str) -> String {
    ops.read_env(path).map(|bytes| env_value(&bytes)).unwrap_or_default()
}

/// The donor's `boot`: bind the devices, mount bootfs, bind the root,
/// set the time, start swap, exec init.  A failure to set the time or to
/// start swap is a warning; everything else stops the boot.
pub fn boot<O: BootOps>(ops: &mut O, options: &Options) -> Result<Plan, String> {
    let mut objtype = read_env(ops, "#e/cputype");
    if objtype.is_empty() {
        objtype = std::env::consts::ARCH.to_string();
    }

    // opencons/bindenvsrv: the console, the environment and the service
    // registry, before anything walks /dev, /env or /srv.
    ops.bind("#c", "/dev", BootFlags { after: false, before: true, create: false })?;
    ops.bind("#e", "/env", BootFlags::BEFORE_CREATE)?;
    ops.bind("#s", "/srv", BootFlags::REPLACE_CREATE)?;
    ops.bind("/", "/", BootFlags::REPLACE)?;

    match resolve_root_method(ops, options) {
        RootMethod::Paqfs => {
            ops.print("paqfs...");
            ops.mount_bootfs(BOOTFS_ARCHIVE)?;
            ops.print("version...");

            ops.bind("/root", "/", BootFlags::AFTER_CREATE)?;
            ops.bind("/root", "/tmp", BootFlags::REPLACE_CREATE)?;
        }
        RootMethod::Fossil { dev, index } => {
            ops.bind("#S", "/dev", BootFlags::AFTER_CREATE)?;
            ops.print("fossil...");
            let configured = read_env(ops, "#e/fossilbudget");
            let trimmed = configured.trim();
            let budget_mib = if trimmed.is_empty() { "64" } else { trimmed };
            ops.mount_fossil(&dev, index.as_deref(), budget_mib)?;
            ops.print("version...");

            ops.bind("/root", "/", BootFlags::REPLACE_CREATE)?;
            // Replacing / hides the device mounts bound onto the bootfs
            // directories.  Re-attach them to the Fossil root so /dev, /env
            // and /srv (including the /srv/tmp ramfs posting) stay on the
            // kernel devices instead of becoming files on the root disk.
            ops.bind("#c", "/dev", BootFlags { after: false, before: true, create: false })?;
            ops.bind("#e", "/env", BootFlags::BEFORE_CREATE)?;
            ops.bind("#s", "/srv", BootFlags::REPLACE_CREATE)?;
            if ops.bind("/root/tmp", "/tmp", BootFlags::REPLACE_CREATE).is_err() {
                ops.bind("/root", "/tmp", BootFlags::REPLACE_CREATE)?;
            }
        }
    }

    // settime(1, -1, nil): the root's mtime when `#c/time` has none.
    let mut time_set = false;
    if ops.read_time().unwrap_or(0) <= 0
        && let Ok(seconds) = ops.root_mtime("/tmp")
        && seconds > 0
    {
        match ops.set_time(seconds) {
            Ok(()) => time_set = true,
            Err(error) => ops.warn(&format!("boot: can't set #c/time: {error}")),
        }
    }

    if let Err(error) = ops.start_swap() {
        ops.warn(&format!("boot: {error}"));
    }

    // The root image is read-only (devroot/paqfs or a Fossil snapshot):
    // /tmp is an explicit ramfs overlay, mounted after the root bindings.
    // It posts /srv/tmp so init's RFCNAMEG new namespace can re-mount it.
    ops.start_ramfs(&objtype, "/tmp")?;

    let service = service(ops, options);
    let (program, args) = init_command(ops, &objtype, service, options.manual);

    ops.exec(&program, &args)?;
    Ok(Plan { objtype, service, manual: options.manual, program, args, time_set })
}

/// The donor `bootr9.c` compiled `cpuflag = 0`: terminal unless the
/// command line or bootargs names cpu.  `#e/init`, when set, replaces the
/// derived command entirely.
fn service<O: BootOps>(ops: &mut O, options: &Options) -> Service {
    let bootargs = read_env(ops, "#e/bootargs").to_ascii_lowercase();
    let method = options.method.as_deref().unwrap_or("").to_ascii_lowercase();
    let words = format!("{bootargs} {method}");
    let cpu = words
        .split_whitespace()
        .any(|word| word == "-c" || word == "c" || word == "cpu");
    if cpu { Service::Cpu } else { Service::Terminal }
}

/// `/<objtype>/init -t|-c [-m]`, or `#e/init`'s own words.  The
/// program's name is `argv[0]`, as the exec takes it.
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
    (program, words)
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
            use std::io::Write as _;
            use std::os::fd::{AsFd, AsRawFd, OwnedFd};
            use std::os::r9::fs::OpenOptionsExt;
            use std::os::r9::{MountFlags, mount};
            use std::path::Path;
            use std::process::{Command, Stdio};

            if !Path::new("/boot/paqfs").is_file() {
                return Err("no /boot/paqfs to serve the bootfs".into());
            }
            if !Path::new(archive).is_file() {
                return Err(format!("no bootfs at {archive}"));
            }
            // The embed method's pipe (9k boot/embed.c): the server reads
            // and writes one end, the mount takes the other.
            let (server, client) = std::io::pipe().map_err(|error| error.to_string())?;
            let input: OwnedFd =
                server.as_fd().try_clone_to_owned().map_err(|error| error.to_string())?;
            let output: OwnedFd = server.into();
            let _child = Command::new("/boot/paqfs")
                .args(["-iv", archive])
                .stdin(Stdio::from(std::fs::File::from(input)))
                .stdout(Stdio::from(std::fs::File::from(output)))
                .spawn()
                .map_err(|error| format!("exec /boot/paqfs: {error}"))?;
            // 9k boot's srvcreate: create("#s/boot", OWRITE, 0666), no
            // ORCLOSE, so the entry outlives boot for newns's
            // `mount -c /srv/boot /root`.
            let mut posting = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o666)
                .open("/srv/boot")
                .map_err(|error| format!("post /srv/boot: {error}"))?;
            write!(posting, "{}", client.as_raw_fd())
                .map_err(|error| format!("post /srv/boot: {error}"))?;
            drop(posting);
            mount(
                client.as_fd(),
                None,
                Path::new("/root"),
                MountFlags::MREPL | MountFlags::MCREATE,
                "",
            )
            .map_err(|error| format!("mount /root: {error}"))?;
            Ok(())
        }
        #[cfg(not(target_os = "r9"))]
        {
            let _ = archive;
            Err("mounting a bootfs is an r9 target's".into())
        }
    }

    fn mount_fossil(
        &mut self,
        dev: &str,
        index: Option<&str>,
        budget_mib: &str,
    ) -> Result<(), String> {
        #[cfg(target_os = "r9")]
        {
            use std::io::Write as _;
            use std::os::fd::{AsFd, AsRawFd, OwnedFd};
            use std::os::r9::fs::OpenOptionsExt;
            use std::os::r9::{MountFlags, mount};
            use std::path::Path;
            use std::process::{Command, Stdio};

            if !Path::new("/boot/fossilsrv").is_file() {
                return Err("no /boot/fossilsrv to serve fossil root".into());
            }
            let (server, client) = std::io::pipe().map_err(|error| error.to_string())?;
            let input: OwnedFd =
                server.as_fd().try_clone_to_owned().map_err(|error| error.to_string())?;
            let output: OwnedFd = server.into();
            let mut args = vec![
                "--dev".to_string(),
                dev.to_string(),
                "--budget".to_string(),
                budget_mib.to_string(),
                "--stdio".to_string(),
            ];
            if let Some(idx) = index {
                args.push("--index".to_string());
                args.push(idx.to_string());
            }
            let _child = Command::new("/boot/fossilsrv")
                .args(&args)
                .stdin(Stdio::from(std::fs::File::from(input)))
                .stdout(Stdio::from(std::fs::File::from(output)))
                .spawn()
                .map_err(|error| format!("exec /boot/fossilsrv: {error}"))?;
            let mut posting = std::fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .mode(0o666)
                .open("/srv/boot")
                .map_err(|error| format!("post /srv/boot: {error}"))?;
            write!(posting, "{}", client.as_raw_fd())
                .map_err(|error| format!("post /srv/boot: {error}"))?;
            drop(posting);
            mount(
                client.as_fd(),
                None,
                Path::new("/root"),
                MountFlags::MREPL | MountFlags::MCREATE,
                "",
            )
            .map_err(|error| format!("mount /root: {error}"))?;
            Ok(())
        }
        #[cfg(not(target_os = "r9"))]
        {
            let _ = (dev, index, budget_mib);
            Err("mounting fossil is an r9 target's".into())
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
        parse_time(&bytes)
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

    fn start_swap(&mut self) -> Result<(), String> {
        std::fs::write("#c/swap", "start")
            .map_err(|error| format!("starting swap: {error}"))
    }

    fn start_ramfs(&mut self, objtype: &str, mountpoint: &str) -> Result<(), String> {
        #[cfg(target_os = "r9")]
        {
            use std::path::Path;
            use std::process::Command;
            let candidates = [
                format!("/{objtype}/bin/ramfs"),
                "/bin/ramfs".to_string(),
                "/boot/ramfs".to_string(),
            ];
            let program = candidates
                .iter()
                .find(|path| Path::new(path).is_file())
                .ok_or_else(|| format!("no ramfs binary for {mountpoint}"))?;
            let status = Command::new(program)
                .args(["-S", "tmp", "-m", mountpoint])
                .status()
                .map_err(|error| format!("start {program}: {error}"))?;
            if !status.success() {
                return Err(format!("{program} -S tmp -m {mountpoint} exited with {status}"));
            }
            Ok(())
        }
        #[cfg(not(target_os = "r9"))]
        {
            let _ = (objtype, mountpoint);
            Err("starting ramfs is an r9 target's".into())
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

    fn exec(&mut self, program: &str, args: &[String]) -> Result<(), String> {
        #[cfg(target_os = "r9")]
        {
            use std::os::r9::process::CommandExt;
            let mut command = std::process::Command::new(program);
            command.args(args);
            Err(command.exec().to_string())
        }
        #[cfg(not(target_os = "r9"))]
        {
            let _ = (program, args);
            Err("exec is an r9 target's".into())
        }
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
        swap_error: bool,
        printed: Vec<String>,
        warnings: Vec<String>,
    }

    impl Mock {
        fn new() -> Mock {
            let mut mock = Mock { mtime: 1_700_000_000, ..Mock::default() };
            mock.env.insert("#e/cputype".into(), "amd64".into());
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

        fn mount_fossil(
            &mut self,
            dev: &str,
            index: Option<&str>,
            budget_mib: &str,
        ) -> Result<(), String> {
            self.log.push(format!("fossil {dev} {index:?} {budget_mib}"));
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

        fn start_swap(&mut self) -> Result<(), String> {
            self.log.push("swap".into());
            if self.swap_error { Err("starting swap: no #c/swap".into()) } else { Ok(()) }
        }

        fn start_ramfs(&mut self, objtype: &str, mountpoint: &str) -> Result<(), String> {
            self.log.push(format!("ramfs {objtype} {mountpoint}"));
            Ok(())
        }

        fn print(&mut self, message: &str) {
            self.printed.push(message.into());
            self.log.push(format!("print {message}"));
        }

        fn warn(&mut self, message: &str) {
            self.warnings.push(message.into());
        }

        fn exec(&mut self, program: &str, args: &[String]) -> Result<(), String> {
            self.log.push(format!("exec {program} {args:?}"));
            Ok(())
        }
    }

    #[test]
    fn the_donor_sequence_and_init_arguments() {
        let mut mock = Mock::new();
        let plan = boot(&mut mock, &Options::default()).unwrap();
        assert_eq!(
            mock.log,
            vec![
                "bind #c /dev BootFlags { after: false, before: true, create: false }".to_string(),
                "bind #e /env BootFlags { after: false, before: true, create: true }".to_string(),
                "bind #s /srv BootFlags { after: false, before: false, create: true }".to_string(),
                "bind / / BootFlags { after: false, before: false, create: false }".to_string(),
                "print paqfs...".to_string(),
                format!("bootfs {BOOTFS_ARCHIVE}"),
                "print version...".to_string(),
                "bind /root / BootFlags { after: true, before: false, create: true }".to_string(),
                "bind /root /tmp BootFlags { after: false, before: false, create: true }"
                    .to_string(),
                "mtime /tmp".to_string(),
                "settime 1700000000".to_string(),
                "swap".to_string(),
                "ramfs amd64 /tmp".to_string(),
                "exec /amd64/init [\"-t\"]".to_string(),
            ]
        );
        assert_eq!(plan.objtype, "amd64");
        assert_eq!(plan.service, Service::Terminal);
        assert!(plan.time_set);
        assert_eq!(plan.program, "/amd64/init");
        assert_eq!(plan.args, vec!["-t"]);
        assert_eq!(mock.printed, vec!["paqfs...", "version..."]);
    }

    #[test]
    fn the_bootfs_is_the_devroots_raw_image() {
        assert_eq!(BOOTFS_ARCHIVE, "/rootfs.img");
    }

    #[test]
    fn an_existing_time_is_not_replaced() {
        let mut mock = Mock { time: Some(1_700_000_100), ..Mock::new() };
        let plan = boot(&mut mock, &Options::default()).unwrap();
        assert!(!plan.time_set);
        assert!(!mock.log.iter().any(|line| line.starts_with("settime")));
    }

    #[test]
    fn the_service_is_terminal_unless_the_command_line_says_cpu() {
        // bootr9.c's compiled cpuflag is 0: terminal is the default, and
        // #e/service is not what the donor's boot consults.
        let mut mock = Mock::new();
        mock.env.insert("#e/service".into(), "cpu".into());
        let plan = boot(&mut mock, &Options::default()).unwrap();
        assert_eq!(plan.service, Service::Terminal);
        assert_eq!(plan.args, vec!["-t"]);

        let mut mock = Mock::new();
        mock.env.insert("#e/bootargs".into(), "-c".into());
        let plan = boot(&mut mock, &Options::default()).unwrap();
        assert_eq!(plan.service, Service::Cpu);
        assert_eq!(plan.args, vec!["-c"]);

        let mut mock = Mock::new();
        let options = Options { method: Some("-c".into()), ..Options::default() };
        assert_eq!(boot(&mut mock, &options).unwrap().service, Service::Cpu);

        let mut mock = Mock::new();
        let options = Options { method: Some("-t".into()), ..Options::default() };
        assert_eq!(boot(&mut mock, &options).unwrap().service, Service::Terminal);
    }

    #[test]
    fn manual_passes_m_and_an_init_override_wins() {
        let mut mock = Mock::new();
        let plan = boot(&mut mock, &Options { manual: true, ..Options::default() }).unwrap();
        assert_eq!(plan.args, vec!["-t", "-m"]);

        let mut mock = Mock::new();
        mock.env.insert("#e/init".into(), "/n/init -x y".into());
        let plan = boot(&mut mock, &Options { manual: true, ..Options::default() }).unwrap();
        assert_eq!(plan.program, "/n/init");
        assert_eq!(plan.args, vec!["-x", "y"]);
    }

    #[test]
    fn a_swap_start_failure_warns_and_the_boot_goes_on() {
        let mut mock = Mock { swap_error: true, ..Mock::new() };
        let plan = boot(&mut mock, &Options::default()).unwrap();
        assert_eq!(plan.service, Service::Terminal);
        assert!(mock.warnings.iter().any(|w| w.contains("starting swap")));
        assert!(mock.log.last().is_some_and(|line| line.starts_with("exec ")));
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

    #[test]
    fn parse_time_reads_first_field_of_four_field_cons_time() {
        let record = b" 1700000100     1700000100123456789                 12345              62500000 ";
        assert_eq!(parse_time(record), Ok(1_700_000_100));
        assert_eq!(parse_time(b"          0                   0                     0              62500000 "), Ok(0));
        assert!(parse_time(b"   \n").is_err());
    }

    #[test]
    fn non_positive_root_mtime_is_not_written_to_time() {
        let mut mock = Mock { mtime: 0, ..Mock::new() };
        let plan = boot(&mut mock, &Options::default()).unwrap();
        assert!(!plan.time_set);
        assert!(!mock.log.iter().any(|line| line.starts_with("settime")));
    }

    #[test]
    fn fossil_bootargs_mounts_fossil_and_replaces_root() {
        let mut mock = Mock::new();
        mock.env.insert("#e/bootargs".into(), "fossil!#S/sdF0/data".into());
        let plan = boot(&mut mock, &Options::default()).unwrap();
        assert!(mock.log.iter().any(|line| {
            line == "bind #S /dev BootFlags { after: true, before: false, create: true }"
        }));
        assert!(mock.log.iter().any(|line| line == "fossil #S/sdF0/data None 64"));
        assert!(!mock.log.iter().any(|line| line.starts_with("bootfs ")));
        let root_at = mock
            .log
            .iter()
            .position(|line| {
                line == "bind /root / BootFlags { after: false, before: false, create: true }"
            })
            .expect("the Fossil root replaces /");
        assert_eq!(
            &mock.log[root_at + 1..root_at + 4],
            [
                "bind #c /dev BootFlags { after: false, before: true, create: false }",
                "bind #e /env BootFlags { after: false, before: true, create: true }",
                "bind #s /srv BootFlags { after: false, before: false, create: true }",
            ]
        );
        assert!(mock.log.iter().any(|line| line == "exec /amd64/init [\"-t\"]"));
        assert_eq!(plan.program, "/amd64/init");
        assert_eq!(mock.printed, vec!["fossil...", "version..."]);
    }

    #[test]
    fn fossil_bootargs_with_index_device_and_custom_budget() {
        let mut mock = Mock::new();
        mock.env.insert(
            "#e/bootargs".into(),
            "fossil!#S/sdF0/data!#S/sdF1/data".into(),
        );
        mock.env.insert("#e/fossilbudget".into(), "128".into());
        let plan = boot(&mut mock, &Options::default()).unwrap();
        assert!(mock.log.iter().any(|line| {
            line == "fossil #S/sdF0/data Some(\"#S/sdF1/data\") 128"
        }));
        assert!(!mock.log.iter().any(|line| line.starts_with("bootfs ")));
        assert_eq!(plan.program, "/amd64/init");
    }
}
