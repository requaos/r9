//! exportfs's calls on a host, through std, for the tests: a directory's
//! records are made from its entries, a wstat record is applied field by
//! field, and ORCLOSE is done at the last close.

use std::fs::{self, File, OpenOptions, Permissions};
use std::os::unix::fs::{FileExt, MetadataExt, PermissionsExt};
use std::path::Path;
use std::sync::Mutex;
use std::time::{Duration, UNIX_EPOCH};

use r9_9p::{DMDIR, Qid, Stat};

use super::{OEXEC, ORCLOSE, ORDWR, OREAD, OTRUNC, OWRITE};

#[derive(Debug)]
enum Kind {
    File(File),
    Dir(Vec<Vec<u8>>),
}

#[derive(Debug)]
pub struct Handle {
    kind: Kind,
    path: Mutex<String>,
    rclose: bool,
}

impl Drop for Handle {
    fn drop(&mut self) {
        if self.rclose {
            let path = self.path.lock().unwrap().clone();
            let _ = fs::remove_file(&path).or_else(|_| fs::remove_dir(&path));
        }
    }
}

fn estr(e: std::io::Error) -> String {
    if e.kind() == std::io::ErrorKind::NotFound {
        return "file does not exist".into();
    }
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

pub fn enter(tree: &str) -> Result<String, String> {
    let md = fs::metadata(tree).map_err(estr)?;
    if !md.is_dir() {
        return Err("not a directory".into());
    }
    Ok(tree.to_string())
}

fn name_of(path: &str) -> Vec<u8> {
    let p = fs::canonicalize(path).unwrap_or_else(|_| Path::new(path).to_path_buf());
    match p.file_name() {
        Some(n) => n.to_string_lossy().as_bytes().to_vec(),
        None => b"/".to_vec(),
    }
}

pub fn stat(path: &str) -> Result<Stat, String> {
    let md = fs::metadata(path).map_err(estr)?;
    let dir = md.is_dir();
    let mode = (md.mode() & 0o777) | if dir { DMDIR } else { 0 };
    let uid = md.uid().to_string().into_bytes();
    Ok(Stat {
        r#type: 0,
        dev: md.dev() as u32,
        qid: Qid::new(if dir { Qid::QTDIR } else { Qid::QTFILE }, md.mtime() as u32, md.ino()),
        mode,
        atime: md.atime() as u32,
        mtime: md.mtime() as u32,
        length: if dir { 0 } else { md.len() as i64 },
        name: name_of(path),
        uid: uid.clone(),
        gid: md.gid().to_string().into_bytes(),
        muid: uid,
    })
}

pub fn fstat(h: &Handle) -> Result<Stat, String> {
    stat(&h.path.lock().unwrap())
}

fn records(path: &str) -> Result<Vec<Vec<u8>>, String> {
    let mut names: Vec<String> = fs::read_dir(path)
        .map_err(estr)?
        .filter_map(|e| e.ok().map(|e| e.file_name().to_string_lossy().into_owned()))
        .collect();
    names.sort();
    Ok(names
        .iter()
        .filter_map(|n| stat(&format!("{path}/{n}")).ok())
        .filter_map(|d| d.to_vec())
        .collect())
}

pub fn open(path: &str, mode: u8) -> Result<Handle, String> {
    let md = fs::metadata(path).map_err(estr)?;
    let access = mode & 3;
    let rclose = mode & ORCLOSE != 0;
    if md.is_dir() {
        if (access != OREAD && access != OEXEC) || mode & OTRUNC != 0 {
            return Err("is a directory".into());
        }
        return Ok(Handle { kind: Kind::Dir(records(path)?), path: Mutex::new(path.into()), rclose });
    }
    let write = access == OWRITE || access == ORDWR;
    let file = OpenOptions::new()
        .read(access != OWRITE)
        .write(write)
        .truncate(write && mode & OTRUNC != 0)
        .open(path)
        .map_err(estr)?;
    Ok(Handle { kind: Kind::File(file), path: Mutex::new(path.into()), rclose })
}

pub fn create(path: &str, mode: u8, perm: u32) -> Result<Handle, String> {
    if perm & DMDIR != 0 {
        fs::create_dir(path).map_err(estr)?;
    } else {
        OpenOptions::new().write(true).create(true).truncate(true).open(path).map_err(estr)?;
    }
    fs::set_permissions(path, Permissions::from_mode(perm & 0o777)).map_err(estr)?;
    open(path, mode & !OTRUNC)
}

pub fn pread(h: &Handle, buf: &mut [u8], off: u64) -> Result<usize, String> {
    match &h.kind {
        Kind::File(f) => f.read_at(buf, off).map_err(estr),
        Kind::Dir(recs) => {
            let (mut at, mut n) = (0u64, 0usize);
            for r in recs {
                if at >= off {
                    if n + r.len() > buf.len() {
                        break;
                    }
                    buf[n..n + r.len()].copy_from_slice(r);
                    n += r.len();
                }
                at += r.len() as u64;
            }
            Ok(n)
        }
    }
}

pub fn pwrite(h: &Handle, data: &[u8], off: u64) -> Result<usize, String> {
    match &h.kind {
        Kind::File(f) => f.write_at(data, off).map_err(estr),
        Kind::Dir(_) => Err("is a directory".into()),
    }
}

pub fn remove(path: &str) -> Result<(), String> {
    if fs::metadata(path).map_err(estr)?.is_dir() {
        fs::remove_dir(path).map_err(estr)
    } else {
        fs::remove_file(path).map_err(estr)
    }
}

/// The record's fields that are not "don't touch" (stat(5)), applied one
/// at a time, the rename last.
pub fn wstat(path: &str, rec: &[u8]) -> Result<(), String> {
    wstat_at(path, rec).map(drop)
}

fn wstat_at(path: &str, rec: &[u8]) -> Result<String, String> {
    let (d, _) = Stat::decode(rec).ok_or("bad stat format")?;
    let cur = stat(path)?;
    if (!d.uid.is_empty() && d.uid != cur.uid) || (!d.gid.is_empty() && d.gid != cur.gid) {
        return Err("wstat: can't change owner on this host".into());
    }
    if d.mode != u32::MAX {
        if d.mode & DMDIR != cur.mode & DMDIR {
            return Err("wstat: can't change directory bit".into());
        }
        fs::set_permissions(path, Permissions::from_mode(d.mode & 0o777)).map_err(estr)?;
    }
    if d.length != -1 {
        if cur.mode & DMDIR != 0 {
            return Err("wstat: can't change length of directory".into());
        }
        OpenOptions::new().write(true).open(path).and_then(|f| f.set_len(d.length as u64)).map_err(estr)?;
    }
    if d.mtime != u32::MAX {
        let t = UNIX_EPOCH + Duration::from_secs(d.mtime as u64);
        File::open(path).and_then(|f| f.set_modified(t)).map_err(estr)?;
    }
    if !d.name.is_empty() && d.name != cur.name {
        let name = String::from_utf8_lossy(&d.name).into_owned();
        if name.contains('/') || name == "." || name == ".." {
            return Err("bad character in file name".into());
        }
        let parent = Path::new(path).parent().unwrap_or(Path::new("."));
        let to = parent.join(&name);
        if fs::symlink_metadata(&to).is_ok() {
            return Err("file already exists".into());
        }
        fs::rename(path, &to).map_err(estr)?;
        return Ok(to.to_string_lossy().into_owned());
    }
    Ok(path.to_string())
}

pub fn fwstat(h: &Handle, rec: &[u8]) -> Result<(), String> {
    let mut p = h.path.lock().unwrap();
    *p = wstat_at(&p, rec)?;
    Ok(())
}

pub fn dirread(h: &Handle, at: &mut u64) -> Result<Vec<Stat>, String> {
    match &h.kind {
        Kind::Dir(recs) => {
            let i = *at as usize;
            *at = recs.len() as u64;
            Ok(recs.iter().skip(i).filter_map(|r| Stat::decode(r).map(|(d, _)| d)).collect())
        }
        Kind::File(_) => Err("not a directory".into()),
    }
}

pub fn iounit(_h: &Handle) -> u32 {
    0
}

pub fn interrupt(_pid: u32) {}

pub fn install_flush_handler() {}

pub fn open_srv(_path: &str) -> Result<Handle, String> {
    Err("-S: a posted service is an r9 target's".into())
}

pub fn mount_srv(_srv: &Handle, _at: &str, _aname: &str) -> Result<(), String> {
    Err("mount: an r9 target's".into())
}

pub fn unmount(_at: &str) {}

pub fn detach_notes() {}
