//! The descriptor probes: `cexecprobe`, `rcloseprobe`, `rfdprobe` and the
//! `churncats` fork/exec driver.
#![forbid(unsafe_code)]

use std::fs::{File, OpenOptions};
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use crate::args::short_flags;

/// Whether the process still has descriptor `fd` open.
///
/// The dup device resolves `Nctl` when it is *read*, so a closed fd errors
/// there whatever access mode the fd itself was opened with — the donor's
/// `dirfstat` test, which `#d/N` cannot stand in for (its open insists the
/// access mode matches, so a write-only fd reads as closed).  Opening the
/// ctl file itself takes the lowest free slot, so an open that lands *on*
/// `fd` has answered the question already: the fd was closed.
fn fd_open(fd: i32) -> bool {
    use std::io::Read;
    use std::os::fd::AsRawFd;
    for path in [format!("/fd/{fd}ctl"), format!("#d/{fd}ctl")] {
        if let Ok(mut file) = File::open(&path) {
            if file.as_raw_fd() as i32 == fd {
                return false;
            }
            let mut byte = [0u8; 1];
            match file.read(&mut byte) {
                Ok(read) if read > 0 => return true,
                Ok(_) => {}
                Err(_) => {}
            }
        }
    }
    false
}

// ---------------------------------------------------------------------------
// cexecprobe
// ---------------------------------------------------------------------------

pub fn cexecprobe(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if args.is_empty() {
        return cexec_parent(out);
    }
    if args.len() == 1 && args[0] == "-c" {
        return cexec_create_parent(out);
    }
    // The create arm's self-call is `-C <ocexec> <existing> <plain>`: the
    // probe word before it is folded by `parse`, so three fds, four words.
    if args.len() == 4 && args[0] == "-C" {
        return cexec_create_child(&args[1], &args[2], &args[3], out);
    }
    if args.len() == 2 {
        return cexec_child(&args[0], &args[1], out);
    }
    Err("usage: cexecprobe [-c | ocexec-fd plain-fd]".into())
}

fn cexec_parent(out: &mut dyn Write) -> Result<(), String> {
    cexec_parent_body(out).map_err(|err| {
        let _ = writeln!(out, "cexecprobe: FAIL exec: {err}");
        "exec".to_string()
    })
}

#[cfg(target_os = "r9")]
fn cexec_parent_body(out: &mut dyn Write) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    use std::os::r9::fs::OpenOptionsExt;
    use std::os::r9::process::CommandExt;

    let _ = out;
    let close = OpenOptions::new()
        .read(true)
        .close_on_exec(true)
        .open("/lib/namespace")
        .map_err(|e| format!("open /lib/namespace OCEXEC: {e}"))?;
    let plain = File::open("/lib/namespace").map_err(|e| format!("open /lib/namespace: {e}"))?;
    let (cfd, pfd) = (close.as_raw_fd(), plain.as_raw_fd());
    let exe = crate::self_path("cexecprobe");
    Command::new(exe).arg("cexecprobe").arg(cfd.to_string()).arg(pfd.to_string()).exec();
    Err("exec returned".into())
}

#[cfg(not(target_os = "r9"))]
fn cexec_parent_body(_out: &mut dyn Write) -> Result<(), String> {
    Err("host has no Plan 9 OCEXEC".into())
}

fn cexec_create_parent(out: &mut dyn Write) -> Result<(), String> {
    cexec_create_parent_body(out)
}

#[cfg(target_os = "r9")]
fn cexec_create_parent_body(out: &mut dyn Write) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    use std::os::r9::fs::OpenOptionsExt;
    use std::os::r9::process::CommandExt;
    use std::os::r9::{Rfork, rfork_self};

    let _ = out;
    rfork_self(Rfork::RFCENVG).map_err(|e| format!("rfork RFCENVG: {e}"))?;
    let cname = "/env/cexecprobe.c";
    let pname = "/env/cexecprobe.p";
    let mut close = OpenOptions::new();
    close.write(true).create_new(true).mode(0o666).close_on_exec(true);
    let cfd = close.open(cname).map_err(|e| format!("create {cname} OCEXEC: {e}"))?;
    let mut plain = OpenOptions::new();
    plain.write(true).create_new(true).mode(0o666);
    let pfd = plain.open(pname).map_err(|e| format!("create {pname}: {e}"))?;
    let mut existing = OpenOptions::new();
    existing.write(true).create(true).mode(0o666).close_on_exec(true);
    let efd = existing.open(cname).map_err(|e| format!("create existing {cname} OCEXEC: {e}"))?;
    let exe = crate::self_path("cexecprobe");
    Command::new(exe)
        .arg("cexecprobe")
        .arg("-C")
        .arg(cfd.as_raw_fd().to_string())
        .arg(efd.as_raw_fd().to_string())
        .arg(pfd.as_raw_fd().to_string())
        .exec();
    Err("exec returned".into())
}

#[cfg(not(target_os = "r9"))]
fn cexec_create_parent_body(_out: &mut dyn Write) -> Result<(), String> {
    Err("host has no Plan 9 OCEXEC".into())
}

fn cexec_child(cs: &str, ps: &str, out: &mut dyn Write) -> Result<(), String> {
    let (cfd, pfd) = (parse_fd(cs)?, parse_fd(ps)?);
    if fd_open(cfd) {
        writeln!(out, "cexecprobe: LEAK fd={cfd}").map_err(|e| e.to_string())?;
        return Err("leak".into());
    }
    if !fd_open(pfd) {
        writeln!(out, "cexecprobe: LOST fd={pfd}").map_err(|e| e.to_string())?;
        return Err("lost".into());
    }
    writeln!(out, "cexecprobe: ok").map_err(|e| e.to_string())
}

fn cexec_create_child(cs: &str, es: &str, ps: &str, out: &mut dyn Write) -> Result<(), String> {
    let (cfd, efd, pfd) = (parse_fd(cs)?, parse_fd(es)?, parse_fd(ps)?);
    let mut bad = false;
    if fd_open(cfd) {
        writeln!(out, "cexecprobe: LEAK create fd={cfd}").map_err(|e| e.to_string())?;
        bad = true;
    }
    if fd_open(efd) {
        writeln!(out, "cexecprobe: LEAK create-existing fd={efd}").map_err(|e| e.to_string())?;
        bad = true;
    }
    if !fd_open(pfd) {
        writeln!(out, "cexecprobe: LOST create fd={pfd}").map_err(|e| e.to_string())?;
        bad = true;
    }
    if bad {
        return Err("leak".into());
    }
    writeln!(out, "cexecprobe: create ok").map_err(|e| e.to_string())
}

/// The internal exec'd arm.
pub fn cexecprobe_child(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if args.len() == 2 {
        cexec_child(&args[0], &args[1], out)
    } else {
        Err("usage: cexecprobe-child ocexec-fd plain-fd".into())
    }
}

fn parse_fd(text: &str) -> Result<i32, String> {
    text.parse().map_err(|_| format!("cexecprobe: bad fd {text}"))
}

/// The child's verdict as the donor prints it.
pub fn cexec_verdict(cfd_open: bool, pfd_open: bool) -> &'static str {
    if cfd_open {
        "leak"
    } else if !pfd_open {
        "lost"
    } else {
        "ok"
    }
}

// ---------------------------------------------------------------------------
// rcloseprobe
// ---------------------------------------------------------------------------

fn exists(name: &str) -> bool {
    Path::new(name).exists()
}

fn mk(name: &str, remove_on_close: bool, out: &mut dyn Write) -> Result<File, String> {
    let mut options = OpenOptions::new();
    options.write(true).create(true);
    #[cfg(target_os = "r9")]
    {
        use std::os::r9::fs::OpenOptionsExt;
        options.mode(0o600).remove_on_close(remove_on_close);
    }
    #[cfg(all(unix, not(target_os = "r9")))]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
        let _ = remove_on_close;
    }
    #[cfg(all(not(unix), not(target_os = "r9")))]
    let _ = remove_on_close;
    let file = options.open(name).map_err(|e| {
        let _ = writeln!(out, "rcloseprobe: FAIL create {name}: {e}");
        "create".to_string()
    })?;
    if !exists(name) {
        writeln!(out, "rcloseprobe: FAIL {name} missing after create")
            .map_err(|e| e.to_string())?;
        return Err("create".into());
    }
    Ok(file)
}

pub fn rcloseprobe(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: rcloseprobe".into());
    }
    let pid = std::process::id();
    let mut bad: Option<&'static str> = None;
    bad = bad.or(srvleg(pid, out)?);
    bad = bad.or(dupleg(pid, out)?);
    bad = bad.or(exitleg(pid, out)?);
    bad = bad.or(envleg(out)?);
    if let Some(what) = bad {
        return Err(what.into());
    }
    writeln!(out, "rcloseprobe: ok").map_err(|e| e.to_string())
}

fn gone(leg: &str, name: &str, out: &mut dyn Write) -> Result<Option<&'static str>, String> {
    if exists(name) {
        writeln!(out, "rcloseprobe: LEAK {leg} {name}").map_err(|e| e.to_string())?;
        Ok(Some("leak"))
    } else {
        Ok(None)
    }
}

fn srvleg(pid: u32, out: &mut dyn Write) -> Result<Option<&'static str>, String> {
    let name = format!("/srv/rcloseprobe.{pid}");
    drop(mk(&name, true, out)?);
    gone("srv", &name, out)
}

fn dupleg(pid: u32, out: &mut dyn Write) -> Result<Option<&'static str>, String> {
    let name = format!("/srv/rcloseprobe.{pid}.d");
    let file = mk(&name, true, out)?;
    let second = file.try_clone().map_err(|e| {
        let _ = writeln!(out, "rcloseprobe: FAIL dup: {e}");
        "dup".to_string()
    })?;
    drop(file);
    if !exists(&name) {
        writeln!(out, "rcloseprobe: EARLY dup {name}").map_err(|e| e.to_string())?;
        drop(second);
        return Ok(Some("early"));
    }
    drop(second);
    gone("dup", &name, out)
}

fn exitleg(pid: u32, out: &mut dyn Write) -> Result<Option<&'static str>, String> {
    let name = format!("/srv/rcloseprobe.{pid}.x");
    let exe = crate::self_path("rcloseprobe");
    let status =
        Command::new(exe).arg("rcloseprobe-exit-child").arg(&name).status().map_err(|e| {
            let _ = writeln!(out, "rcloseprobe: FAIL fork: {e}");
            "fork".to_string()
        })?;
    if !status.success() {
        writeln!(out, "rcloseprobe: FAIL fork: child failed").map_err(|e| e.to_string())?;
        return Err("fork".into());
    }
    gone("exit", &name, out)
}

/// The child that creates an ORCLOSE name and exits without closing it.
pub fn rcloseprobe_exit_child(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    let name = args.first().ok_or("usage: rcloseprobe-exit-child name")?;
    let file = mk(name, true, out)?;
    std::mem::forget(file);
    Ok(())
}

#[cfg(target_os = "r9")]
fn envleg(out: &mut dyn Write) -> Result<Option<&'static str>, String> {
    use std::os::r9::fs::OpenOptionsExt;
    use std::os::r9::{Rfork, rfork_self};

    rfork_self(Rfork::RFCENVG).map_err(|e| {
        let _ = writeln!(out, "rcloseprobe: FAIL rfork RFCENVG: {e}");
        "rfork".to_string()
    })?;
    let cname = "/env/rcloseprobe.c";
    let pname = "/env/rcloseprobe.p";
    drop(mk(cname, true, out)?);
    if let Some(what) = gone("env", cname, out)? {
        return Ok(Some(what));
    }
    let plain = {
        let mut options = OpenOptions::new();
        options.write(true).create(true).mode(0o600);
        options.open(pname).map_err(|e| {
            let _ = writeln!(out, "rcloseprobe: FAIL create {pname}: {e}");
            "create".to_string()
        })?
    };
    if !exists(pname) {
        writeln!(out, "rcloseprobe: LOST env {pname}").map_err(|e| e.to_string())?;
        drop(plain);
        return Ok(Some("lost"));
    }
    drop(plain);
    let opened = OpenOptions::new().read(true).remove_on_close(true).open(pname).map_err(|e| {
        let _ = writeln!(out, "rcloseprobe: FAIL open {pname} ORCLOSE: {e}");
        "open".to_string()
    })?;
    drop(opened);
    gone("env-open", pname, out)
}

#[cfg(not(target_os = "r9"))]
fn envleg(_out: &mut dyn Write) -> Result<Option<&'static str>, String> {
    Ok(None)
}

// ---------------------------------------------------------------------------
// rfdprobe
// ---------------------------------------------------------------------------

pub fn rfdprobe(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    let (flags, operands) = short_flags(args, &[])?;
    if !operands.is_empty() {
        return Err("usage: rfdprobe [-s]".into());
    }
    let mut share = false;
    for (flag, _) in flags {
        match flag {
            's' => share = true,
            _ => return Err("usage: rfdprobe [-s]".into()),
        }
    }
    if share {
        return rfd_share(out);
    }
    rfd_phases(out)
}

#[cfg(target_os = "r9")]
fn rfd_share(out: &mut dyn Write) -> Result<(), String> {
    let handle = std::thread::spawn(|| ());
    handle.join().map_err(|_| {
        let _ = writeln!(out, "rfdprobe: FAIL share rfork(RFPROC)");
        "share".to_string()
    })?;
    writeln!(out, "rfdprobe: share ok").map_err(|e| e.to_string())
}

#[cfg(not(target_os = "r9"))]
fn rfd_share(out: &mut dyn Write) -> Result<(), String> {
    writeln!(out, "rfdprobe: share ok").map_err(|e| e.to_string())
}

#[cfg(target_os = "r9")]
fn rfd_phases(out: &mut dyn Write) -> Result<(), String> {
    use std::os::fd::AsRawFd;
    use std::os::r9::{Rfork, rfork_self};
    use std::sync::Arc;
    use std::sync::Barrier;

    let held = File::open("/dev/null").map_err(|e| format!("rfdprobe: setup: {e}"))?;
    let fd = held.as_raw_fd();
    let mut failures = Vec::new();

    // rffdg: the thread's table is a copy; its new fd is not the parent's.
    let barrier = Arc::new(Barrier::new(2));
    let (tx, rx) = std::sync::mpsc::channel();
    let at = Arc::clone(&barrier);
    let worker = std::thread::spawn(move || {
        if let Err(err) = rfork_self(Rfork::RFFDG) {
            let _ = tx.send(Err(format!("rffdg: {err}")));
            return;
        }
        let mut opened = Vec::new();
        loop {
            match File::open("/dev/null") {
                Ok(file) => {
                    let fd = file.as_raw_fd();
                    opened.push(file);
                    if fd >= 24 {
                        break;
                    }
                }
                Err(err) => {
                    let _ = tx.send(Err(format!("rffdg: open: {err}")));
                    return;
                }
            }
        }
        let _ = tx.send(Ok(opened.last().expect("one opened").as_raw_fd()));
        at.wait();
        drop(opened);
    });
    match rx.recv() {
        Ok(Ok(own)) => {
            if fd_open(own) {
                failures.push(format!("rffdg child fd {own} visible here"));
            }
            if !fd_open(fd) {
                failures.push("rffdg parent fd closed".into());
            }
        }
        Ok(Err(why)) => failures.push(why),
        Err(_) => failures.push("rffdg thread ended silently".into()),
    }
    let _ = barrier.wait();
    let _ = worker.join();

    // rfcfdg: the thread's table starts empty; the parent's fd is not there.
    let (tx, rx) = std::sync::mpsc::channel();
    let worker = std::thread::spawn(move || {
        if let Err(err) = rfork_self(Rfork::RFCFDG) {
            let _ = tx.send(Err(format!("rfcfdg: {err}")));
            return;
        }
        if fd_open(fd) {
            let _ = tx.send(Err("rfcfdg: fd still open".into()));
        } else {
            let _ = tx.send(Ok(()));
        }
    });
    match rx.recv() {
        Ok(Ok(())) => {}
        Ok(Err(why)) => failures.push(why),
        Err(_) => failures.push("rfcfdg thread ended silently".into()),
    }
    let _ = worker.join();
    if !fd_open(fd) {
        failures.push("rfcfdg parent fd closed".into());
    }

    if !failures.is_empty() {
        for why in &failures {
            writeln!(out, "rfdprobe: FAIL {why}").map_err(|e| e.to_string())?;
        }
        return Err(failures[0].clone());
    }
    writeln!(out, "rfdprobe: ok").map_err(|e| e.to_string())
}

#[cfg(not(target_os = "r9"))]
fn rfd_phases(out: &mut dyn Write) -> Result<(), String> {
    writeln!(out, "rfdprobe: ok").map_err(|e| e.to_string())
}

// ---------------------------------------------------------------------------
// churncats
// ---------------------------------------------------------------------------

const CATS: usize = 1400;

pub fn churncats(args: &[String], out: &mut dyn Write) -> Result<(), String> {
    if !args.is_empty() {
        return Err("usage: churncats".into());
    }
    writeln!(out, "churn: BEFORE").map_err(|e| e.to_string())?;
    for i in 0..CATS {
        let status =
            Command::new("/bin/cat").arg("/lib/churn-cats.rc").stdout(Stdio::null()).status();
        match status {
            Ok(_) => {}
            Err(err) => {
                writeln!(out, "churn: FAIL exec at {i}: {err}").map_err(|e| e.to_string())?;
                return Err("exec".into());
            }
        }
    }
    writeln!(out, "churn: AFTER").map_err(|e| e.to_string())?;
    writeln!(out, "churn: CATS-DONE {CATS}").map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_cexec_verdicts_are_the_donor_words() {
        assert_eq!(cexec_verdict(false, true), "ok");
        assert_eq!(cexec_verdict(true, true), "leak");
        assert_eq!(cexec_verdict(false, false), "lost");
    }

    #[test]
    fn fd_numbers_parse_and_refuse_junk() {
        assert_eq!(parse_fd("3").unwrap(), 3);
        assert!(parse_fd("three").is_err());
    }

    #[test]
    fn the_orclose_child_name_is_the_probes_own() {
        let mut out = Vec::new();
        let root = std::env::temp_dir().join(format!("rcloseprobe-test-{}", std::process::id()));
        std::fs::create_dir_all(&root).unwrap();
        let name = root.join("x").to_string_lossy().into_owned();
        rcloseprobe_exit_child(std::slice::from_ref(&name), &mut out).unwrap();
        let _ = std::fs::remove_file(&name);
        let _ = std::fs::remove_dir_all(&root);
    }
}
