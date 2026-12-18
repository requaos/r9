//! Running a command: Harvey's `exec.c:run` and `fsys.c:fsysmount`.
//!
//! The command runs in a name space of its own where acme's pipe is
//! mounted at `/mnt/acme` and bound over `/mnt/wsys` and `/dev`, so its
//! `/dev/cons` is acme's `+Errors` window.

use std::io;

/// Where a command finds acme's file tree.
pub const MNT_ACME: &str = "/mnt/acme";

/// Where a mount or bind stands among what was there.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Bind {
    Repl,
    Before,
}

/// The name-space calls `fsysmount` makes, injectable for tests.
pub trait Namespace {
    /// `rfork(RFNAMEG)`: this process's name space becomes its own copy.
    fn new_group(&mut self) -> io::Result<()>;
    /// Mount acme's pipe client end at `old`.
    fn mount(&mut self, old: &str, flag: Bind, aname: &str) -> io::Result<()>;
    fn bind(&mut self, new: &str, old: &str, flag: Bind) -> io::Result<()>;
}

/// Give the calling process the name space a command of acme's runs in.
pub fn mount_acme(ns: &mut dyn Namespace) -> io::Result<()> {
    ns.new_group()?;
    ns.mount(MNT_ACME, Bind::Repl, "")?;
    // Harvey ignores a missing /mnt/wsys too.
    let _ = ns.bind(MNT_ACME, "/mnt/wsys", Bind::Repl);
    ns.bind(MNT_ACME, "/dev", Bind::Before)
}

const SHELL_CHARS: &str = "#;&|^$=`'{}()<>[]*?~\"\n";

/// The argv a command line runs as: plain words from `/bin`, else `rc -c`.
pub fn command_argv(line: &str) -> Vec<String> {
    let line = line.trim();
    if line.is_empty() {
        return Vec::new();
    }
    if line.chars().any(|ch| SHELL_CHARS.contains(ch)) {
        return vec!["/bin/rc".into(), "-c".into(), line.into()];
    }
    let mut argv: Vec<String> = line.split_whitespace().map(String::from).collect();
    if !argv[0].starts_with('/') && !argv[0].starts_with("./") && !argv[0].starts_with("../") {
        argv[0] = format!("/bin/{}", argv[0]);
    }
    argv
}

#[cfg(target_os = "r9")]
pub use live::{R9Namespace, run};

#[cfg(target_os = "r9")]
mod live {
    use std::fs::{File, OpenOptions};
    use std::io;
    use std::os::fd::{AsFd, BorrowedFd};
    use std::os::r9::{MountFlags, Rfork, bind, mount, rfork_self};
    use std::path::{Path, PathBuf};
    use std::process::{Command, Stdio};
    use std::sync::{Arc, Mutex};
    use std::thread;

    use super::{Bind, Namespace, command_argv, mount_acme};
    use crate::fs::AcmeFs;

    /// The kernel's name space, mounting acme's pipe client end.
    pub struct R9Namespace<'a> {
        pub client: BorrowedFd<'a>,
    }

    fn flags(flag: Bind) -> MountFlags {
        match flag {
            Bind::Repl => MountFlags::MREPL,
            Bind::Before => MountFlags::MBEFORE,
        }
    }

    impl Namespace for R9Namespace<'_> {
        fn new_group(&mut self) -> io::Result<()> {
            rfork_self(Rfork::RFNAMEG)
        }

        fn mount(&mut self, old: &str, flag: Bind, aname: &str) -> io::Result<()> {
            mount(self.client, None, Path::new(old), flags(flag), aname)
        }

        fn bind(&mut self, new: &str, old: &str, flag: Bind) -> io::Result<()> {
            bind(Path::new(new), Path::new(old), flags(flag))
        }
    }

    /// Run `line` in a thread with acme's name space; the child's streams are `/dev/cons`.
    pub fn run(
        line: String,
        dir: Option<PathBuf>,
        client: Arc<File>,
        fs: Arc<Mutex<AcmeFs>>,
        notify: Arc<dyn Fn() + Send + Sync>,
    ) {
        let spawned = thread::Builder::new().name("acme-run".into()).spawn(move || {
            if let Err(err) = run_here(&line, dir, &client) {
                let mut fs = fs.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                fs.append_errors(&format!("{line}: {err}\n"));
                drop(fs);
                notify();
            }
        });
        if let Err(err) = spawned {
            eprintln!("acme: run: {err}");
        }
    }

    // The spawned child closes every descriptor above 2, the pipe's server end with them.
    fn run_here(line: &str, dir: Option<PathBuf>, client: &File) -> io::Result<()> {
        let argv = command_argv(line);
        let Some((program, args)) = argv.split_first() else { return Ok(()) };
        mount_acme(&mut R9Namespace { client: client.as_fd() })?;
        let cons = OpenOptions::new().write(true).open("/dev/cons")?;
        let mut command = Command::new(program);
        command.args(args).stdin(Stdio::null()).stdout(cons.try_clone()?).stderr(cons);
        if let Some(dir) = dir.filter(|dir| dir.is_dir()) {
            command.current_dir(dir);
        }
        let status = command.spawn()?.wait()?;
        if status.success() { Ok(()) } else { Err(io::Error::other(format!("exit {status}"))) }
    }
}
