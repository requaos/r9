//! `lock` — keep a lock alive while a command runs (`lock(1)`), after
//! Harvey's `lock.c`.
//!
//! The lock is a file that stays: it must exist, it is given DMEXCL (a
//! nulldir `wstat` of the mode) if it lacks it, and the lock is held by
//! opening it ORDWR — a file server lets one open of an exclusive file at
//! a time, so the lock goes when the descriptor does.  `-w` retries the
//! open once a second until it succeeds.  While the command (default
//! `rc`) runs, a keeper rewrites a newline to the file every minute, as
//! the donor's child process does, so a server that times out idle
//! exclusive opens keeps it.  The command runs with `prompt` set to
//! `lock% ` in its own environment, and from `/bin` if not found by name.

use std::fs::{File, OpenOptions};
use std::io::{self, Seek, SeekFrom, Write};
use std::process::Command;
use std::sync::mpsc;
use std::time::Duration;

use crate::cmd::chmod::DMEXCL;

/// How often the keeper touches the lock.
const KEEPALIVE: Duration = Duration::from_secs(60);

/// What `openlock` asks of the namespace, so a test can hold Plan 9's
/// exclusive-open rule.
pub trait Files {
    type Handle;
    fn mode(&self, path: &str) -> io::Result<u32>;
    fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()>;
    fn open_rdwr(&mut self, path: &str) -> io::Result<Self::Handle>;
    /// `sleep(1000)` between `-w`'s tries.
    fn pause(&mut self);
}

/// The process's own namespace, through std.
pub struct Std;

impl Files for Std {
    type Handle = File;

    fn mode(&self, path: &str) -> io::Result<u32> {
        Ok(crate::text::mode_word(&std::fs::metadata(path)?))
    }

    fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()> {
        crate::text::set_mode_word(std::path::Path::new(path), mode)
    }

    fn open_rdwr(&mut self, path: &str) -> io::Result<File> {
        OpenOptions::new().read(true).write(true).open(path)
    }

    fn pause(&mut self) {
        std::thread::sleep(Duration::from_secs(1));
    }
}

/// The donor's `openlock`: DMEXCL first, then the exclusive open.
pub fn openlock<F: Files>(files: &mut F, lock: &str, wait: bool) -> Result<F::Handle, String> {
    let mode = files.mode(lock).map_err(|error| format!("can't stat {lock}: {error}"))?;
    if mode & DMEXCL == 0 {
        files
            .set_mode(lock, mode | DMEXCL)
            .map_err(|error| format!("can't make {lock} exclusive access: {error}"))?;
    }
    loop {
        match files.open_rdwr(lock) {
            Ok(handle) => return Ok(handle),
            Err(_) if wait => files.pause(),
            Err(error) => return Err(format!("can't open {lock} read/write: {error}")),
        }
    }
}

fn usage(err: &mut dyn Write) -> i32 {
    let _ = writeln!(err, "usage: lock [-dw] lock [command [file]...]");
    2
}

pub fn run(args: &[String], err: &mut dyn Write) -> i32 {
    let mut wait = false;
    let mut index = 0;
    while index < args.len() {
        let argument = args[index].as_str();
        if argument == "--" {
            index += 1;
            break;
        }
        let Some(letters) = argument.strip_prefix('-').filter(|letters| !letters.is_empty()) else {
            break;
        };
        for letter in letters.chars() {
            match letter {
                'd' => {}
                'w' => wait = true,
                _ => return usage(err),
            }
        }
        index += 1;
    }
    let operands = &args[index..];
    let Some(lock) = operands.first() else {
        return usage(err);
    };
    let (cmd, cmd_args) = match operands.get(1) {
        Some(cmd) => (cmd.as_str(), &operands[2..]),
        None => ("rc", &[][..]),
    };

    let file = match openlock(&mut Std, lock, wait) {
        Ok(file) => file,
        Err(error) => {
            let _ = writeln!(err, "lock: {error}");
            return 1;
        }
    };
    let (stop, stopped) = mpsc::channel::<()>();
    let keeper = std::thread::spawn(move || {
        let mut file = file;
        while let Err(mpsc::RecvTimeoutError::Timeout) = stopped.recv_timeout(KEEPALIVE) {
            let _ = file.seek(SeekFrom::Start(0)).and_then(|_| file.write_all(b"\n"));
        }
    });

    let status = spawn(lock, cmd, cmd_args).and_then(|mut child| child.wait());
    drop(stop);
    let _ = keeper.join();
    match status {
        Ok(status) if status.success() => 0,
        Ok(status) => {
            let code = status.code().unwrap_or(1);
            let _ = writeln!(err, "lock: {cmd}  # status={code}");
            code
        }
        Err(error) => {
            let _ = writeln!(err, "lock: {cmd}: {error}");
            1
        }
    }
}

/// `exec(cmd)`, then `/bin/cmd` for a name that is not a path.
fn spawn(lock: &str, cmd: &str, args: &[String]) -> io::Result<std::process::Child> {
    let start =
        |program: &str| Command::new(program).args(args).env("prompt", format!("{lock}% ")).spawn();
    match start(cmd) {
        Err(error)
            if error.kind() == io::ErrorKind::NotFound
                && !cmd.starts_with('/')
                && !cmd.starts_with("./")
                && !cmd.starts_with("../") =>
        {
            start(&format!("/bin/{cmd}")).map_err(|_| error)
        }
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::BTreeMap;
    use std::rc::Rc;

    fn args(parts: &[&str]) -> Vec<String> {
        parts.iter().map(|part| part.to_string()).collect()
    }

    /// A file server's exclusive files: an open of a DMEXCL file is
    /// refused while another is held (ramfs: "exclusive use file already
    /// open"), and held until its handle goes.
    #[derive(Default)]
    struct Plan9 {
        modes: BTreeMap<String, u32>,
        held: Rc<RefCell<Vec<String>>>,
        wstats: usize,
        pauses: usize,
        release_after: Option<usize>,
    }

    struct Held(String, Rc<RefCell<Vec<String>>>);

    impl Drop for Held {
        fn drop(&mut self) {
            self.1.borrow_mut().retain(|name| *name != self.0);
        }
    }

    impl Files for Plan9 {
        type Handle = Held;

        fn mode(&self, path: &str) -> io::Result<u32> {
            self.modes.get(path).copied().ok_or(io::Error::from(io::ErrorKind::NotFound))
        }

        fn set_mode(&mut self, path: &str, mode: u32) -> io::Result<()> {
            self.wstats += 1;
            self.modes.insert(path.to_string(), mode);
            Ok(())
        }

        fn open_rdwr(&mut self, path: &str) -> io::Result<Held> {
            let exclusive = self.mode(path)? & DMEXCL != 0;
            if exclusive && self.held.borrow().iter().any(|name| name == path) {
                return Err(io::Error::other("exclusive use file already open"));
            }
            self.held.borrow_mut().push(path.to_string());
            Ok(Held(path.to_string(), self.held.clone()))
        }

        fn pause(&mut self) {
            self.pauses += 1;
            if Some(self.pauses) == self.release_after {
                self.held.borrow_mut().clear();
            }
        }
    }

    #[test]
    fn the_lock_file_gets_dmexcl_once_and_stays() {
        let mut fs = Plan9::default();
        fs.modes.insert("L".into(), 0o664);
        drop(openlock(&mut fs, "L", false).unwrap());
        assert_eq!(fs.modes["L"], DMEXCL | 0o664);
        drop(openlock(&mut fs, "L", false).unwrap());
        assert_eq!(fs.wstats, 1, "a file with DMEXCL is not wstat again");
        assert!(fs.modes.contains_key("L"), "no lock file is removed");
    }

    #[test]
    fn a_held_lock_refuses_a_second_and_w_waits_for_it() {
        let mut fs = Plan9::default();
        fs.modes.insert("L".into(), 0o664);
        let first = openlock(&mut fs, "L", false).unwrap();
        let error = openlock(&mut fs, "L", false).err().unwrap();
        assert!(error.starts_with("can't open L read/write:"), "{error}");
        let _first = first;
        fs.release_after = Some(3);
        let _second = openlock(&mut fs, "L", true).unwrap();
        assert_eq!(fs.pauses, 3);
    }

    #[test]
    fn a_missing_lock_file_is_the_donors_error() {
        let mut fs = Plan9::default();
        assert!(openlock(&mut fs, "nope", false).err().unwrap().starts_with("can't stat nope:"));
        assert!(!fs.modes.contains_key("nope"), "lock creates no file");
    }

    #[test]
    fn std_runs_the_command_and_twice_in_a_row() {
        let dir = crate::text::scratch("lock");
        let path = dir.join("L");
        std::fs::write(&path, b"").unwrap();
        let lock = path.to_str().unwrap();
        assert_eq!(run(&args(&[lock, "true"]), &mut Vec::new()), 0);
        assert_eq!(run(&args(&[lock, "true"]), &mut Vec::new()), 0, "the lock went with the run");
        let mut err = Vec::new();
        assert_eq!(run(&args(&[lock, "false"]), &mut err), 1);
        assert_eq!(String::from_utf8_lossy(&err), "lock: false  # status=1\n");
        assert!(path.exists());
        let mut err = Vec::new();
        assert_eq!(run(&args(&[dir.join("no").to_str().unwrap(), "true"]), &mut err), 1);
        assert!(String::from_utf8_lossy(&err).contains("can't stat"));
        assert!(!dir.join("no").exists());
        assert_eq!(run(&[], &mut Vec::new()), 2);
        assert_eq!(run(&args(&["-x", lock]), &mut Vec::new()), 2);
        crate::text::remove_scratch(&dir);
    }
}
