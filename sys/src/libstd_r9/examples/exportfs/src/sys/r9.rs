//! exportfs's calls on r9: the raw syscalls, as Harvey's C makes them.

use r9_9p::Stat;

use crate::raw;

/// An open descriptor; closed when the last fid holding it goes.
#[derive(Debug)]
pub struct Handle {
    fd: usize,
}

impl Drop for Handle {
    fn drop(&mut self) {
        let _ = raw::close(self.fd);
    }
}

fn cname(path: &str) -> Result<Vec<u8>, String> {
    if path.as_bytes().contains(&0) {
        return Err("bad character in file name".into());
    }
    let mut v = path.as_bytes().to_vec();
    v.push(0);
    Ok(v)
}

fn errstr() -> String {
    let mut buf = [0u8; raw::ERRMAX];
    raw::errstr(&mut buf);
    let n = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..n]).into_owned()
}

fn check(n: isize) -> Result<usize, String> {
    if n < 0 { Err(errstr()) } else { Ok(n as usize) }
}

/// `chdir(tree)`: the names served are then `./…`, as Harvey's are.
pub fn enter(tree: &str) -> Result<String, String> {
    check(raw::chdir(&cname(tree)?))?;
    Ok(".".into())
}

fn stat_with(call: &dyn Fn(&mut [u8]) -> isize) -> Result<Stat, String> {
    let mut buf = vec![0u8; 8192];
    loop {
        let n = check(call(&mut buf))?;
        // A record too big for the buffer comes back as its size alone.
        if n == 2 {
            let need = u16::from_le_bytes([buf[0], buf[1]]) as usize + 2;
            if need > buf.len() {
                buf.resize(need, 0);
                continue;
            }
        }
        return Stat::decode(&buf[..n]).map(|(d, _)| d).ok_or_else(|| "bad stat format".into());
    }
}

pub fn stat(path: &str) -> Result<Stat, String> {
    let name = cname(path)?;
    stat_with(&|buf| raw::stat(&name, buf))
}

pub fn fstat(h: &Handle) -> Result<Stat, String> {
    stat_with(&|buf| raw::fstat(h.fd, buf))
}

pub fn open(path: &str, mode: u8) -> Result<Handle, String> {
    check(raw::open(&cname(path)?, mode as usize)).map(|fd| Handle { fd })
}

pub fn create(path: &str, mode: u8, perm: u32) -> Result<Handle, String> {
    check(raw::create(&cname(path)?, mode as usize, perm as usize)).map(|fd| Handle { fd })
}

pub fn pread(h: &Handle, buf: &mut [u8], off: u64) -> Result<usize, String> {
    check(raw::pread(h.fd, buf, off as usize))
}

pub fn pwrite(h: &Handle, data: &[u8], off: u64) -> Result<usize, String> {
    check(raw::pwrite(h.fd, data, off as usize))
}

pub fn remove(path: &str) -> Result<(), String> {
    check(raw::remove(&cname(path)?)).map(drop)
}

/// `dirwstat`: the client's record, as it came, to the file's server.
pub fn wstat(path: &str, rec: &[u8]) -> Result<(), String> {
    check(raw::wstat(&cname(path)?, rec)).map(drop)
}

pub fn fwstat(h: &Handle, rec: &[u8]) -> Result<(), String> {
    check(raw::fwstat(h.fd, rec)).map(drop)
}

/// `dirread`: the next records at the descriptor's directory offset.
pub fn dirread(h: &Handle, at: &mut u64) -> Result<Vec<Stat>, String> {
    let mut buf = vec![0u8; 16 * 1024];
    let n = pread(h, &mut buf, *at)?;
    *at += n as u64;
    let mut out = Vec::new();
    let mut p = 0;
    while p < n {
        let (d, used) = Stat::decode(&buf[p..n]).ok_or("bad directory format")?;
        out.push(d);
        p += used;
    }
    Ok(out)
}

/// Harvey's `iounit(fd)` when the descriptor names none: 0, the client
/// then uses the msize.
pub fn iounit(_h: &Handle) -> u32 {
    0
}

/// Xflush's `postnote(PNPROC, pid, "flush")`: the worker's blocked call
/// returns interrupted.
pub fn interrupt(pid: u32) {
    if pid == 0 {
        return;
    }
    for path in [format!("/proc/{pid}/note"), format!("#p/{pid}/note")] {
        if std::fs::write(&path, "flush").is_ok() {
            return;
        }
    }
}

/// `blockingslave`'s `notify(flushaction)`.
pub fn install_flush_handler() {
    use std::os::r9::note::{Action, on_note};
    fn flushaction(note: &[u8]) -> Action {
        if note.starts_with(b"kill") {
            return Action::Default;
        }
        if note.starts_with(b"sys:") && !note.windows(4).any(|w| w == b"pipe") {
            return Action::Default;
        }
        Action::Continue
    }
    let _ = on_note(flushaction);
}

/// `-S srvfile`: the service every attach is mounted from.
pub fn open_srv(path: &str) -> Result<Handle, String> {
    open(path, super::ORDWR)
}

/// Xattach's `amount(dup(srvfd), /mnt/exportfs/N, MREPL|MCREATE, aname)`.
pub fn mount_srv(srv: &Handle, at: &str, aname: &str) -> Result<(), String> {
    let nfd = check(raw::dup(srv.fd, -1))?;
    let r = raw::mount(nfd, -1, &cname(at)?, raw::MREPL | raw::MCREATE, &cname(aname)?);
    if r < 0 {
        let e = errstr();
        let _ = raw::close(nfd);
        return Err(e);
    }
    Ok(())
}

pub fn unmount(at: &str) {
    if let Ok(name) = cname(at) {
        let _ = raw::unmount(None, &name);
    }
}

/// `rfork(RFNOTEG|RFREND)`.
pub fn detach_notes() {
    use std::os::r9::{Rfork, rfork_self};
    let _ = rfork_self(Rfork::RFNOTEG.union(Rfork::RFREND));
}
