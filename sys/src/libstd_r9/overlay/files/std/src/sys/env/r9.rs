//! `std::sys::env` for r9: the environment is `/env`, one file a variable
//! (plan 09-11, STD-05).
//!
//! Plan 9 keeps a variable as a file in the environment device (`#e`,
//! bound at `/env` by the boot): its name is the file's, its value the
//! file's bytes, and `create(2)` on a name that exists opens it emptied —
//! so a set is a create and a write, a remove is `remove(2)` (the donor's
//! `putenv`, `getenv` and the shell's own writes).  The environment group
//! is the process's, copied to a child by `rfork(RFENVG)`: a variable set
//! here is this process's and its threads', and no other process's
//! (`sys::process` gives a child a group of its own before it writes one).
//!
//! The reads are the donor's `getenv`: a value is read whole, and a NUL
//! inside it — a Plan 9 list is NUL-separated on the disk — reads as a
//! space, as it does to every Plan 9 program.  The writes are its
//! `putenv`: the bytes as they are, no terminator.  A name holds no slash
//! (it would name another file) and no NUL, and is not empty; a value
//! holds no NUL (a reader would cut it there).
//!
//! The lock is `std`'s, as the unix backend's is: the files are the
//! kernel's to serialise, and what the lock holds together is a reader
//! walking `/env` against a writer emptying one of its files.  `set_var`
//! and `remove_var` are `unsafe fn` in `std::env` since edition 2024, and
//! their backend halves must be too: those two are declared in the floor
//! `pal/r9/mod.rs` (as `init` and `cleanup` are) and re-exported here,
//! with the work in `set` and `unset` below.
#![forbid(unsafe_code)]

pub use super::common::Env;
// `unsafe fn` by std's signature, declared in the floor they may be
// declared in; the work is below.
pub use super::super::pal::{setenv, unsetenv};
use crate::ffi::{OsStr, OsString};
use crate::io;
use crate::path::Path;
use crate::sync::{PoisonError, RwLock};
use crate::sys::FromInner;
use crate::sys::os_str::Buf;
use crate::sys::pal::{cvt, raw};

static ENV_LOCK: RwLock<()> = RwLock::new(());

pub fn env_read_lock() -> impl Drop {
    ENV_LOCK.read().unwrap_or_else(PoisonError::into_inner)
}

/// Where the environment lives.
const ENV: &str = "/env";

/// The bytes of a key, or the error a key that cannot be one's.
fn key_bytes(key: &OsStr) -> io::Result<&[u8]> {
    let bytes = key.as_encoded_bytes();
    if bytes.contains(&b'/') || bytes.contains(&0) {
        Err(io::const_error!(
            io::ErrorKind::InvalidInput,
            "an environment variable's name holds a slash or a NUL"
        ))
    } else if bytes.is_empty() {
        Err(io::const_error!(
            io::ErrorKind::InvalidInput,
            "an environment variable's name is empty"
        ))
    } else {
        Ok(bytes)
    }
}

/// The variable's file, `/env/<name>`, NUL-terminated as every name the
/// kernel takes is.
pub(crate) fn path_of(key: &OsStr) -> io::Result<Vec<u8>> {
    let key = key_bytes(key)?;
    let mut path = Vec::with_capacity(ENV.len() + 1 + key.len() + 1);
    path.extend_from_slice(ENV.as_bytes());
    path.push(b'/');
    path.extend_from_slice(key);
    path.push(0);
    Ok(path)
}

/// Everything the descriptor has, read to its end.
pub(crate) fn read_all(fd: usize, into: &mut Vec<u8>) -> io::Result<()> {
    let mut chunk = [0u8; 8192];
    loop {
        match cvt(raw::pread(fd, &mut chunk, raw::STREAM)) {
            Ok(0) => return Ok(()),
            Ok(n) => into.extend_from_slice(&chunk[..n]),
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

/// The variable's file: its bytes whole, with a NUL inside it a space and
/// one that ends it dropped — the donor's `getenv`.
fn read_value(path: &[u8]) -> io::Result<Vec<u8>> {
    let fd = cvt(raw::open(path, raw::OREAD))?;
    let mut value = Vec::new();
    let read = read_all(fd, &mut value);
    let _ = raw::close(fd);
    read?;
    if value.last() == Some(&0) {
        value.pop();
    }
    for byte in &mut value {
        if *byte == 0 {
            *byte = b' ';
        }
    }
    Ok(value)
}

/// The variable's file emptied and written whole — the donor's `putenv`.
fn write_value(path: &[u8], value: &[u8]) -> io::Result<()> {
    let fd = cvt(raw::create(path, raw::OWRITE, 0o664))?;
    let written = write_all(fd, value);
    // The file is the descriptor's until it closes, so the write's failure
    // is reported after that.
    let closed = cvt(raw::close(fd));
    written.and(closed.map(|_| ()))
}

/// The whole of `bytes` through the descriptor; the count is the kernel's.
pub(crate) fn write_all(fd: usize, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        let n = match cvt(raw::pwrite(fd, bytes, raw::STREAM)) {
            Ok(0) => {
                return Err(io::const_error!(
                    io::ErrorKind::WriteZero,
                    "the file took nothing of a write"
                ));
            }
            Ok(n) => n,
            Err(ref e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        };
        bytes = &bytes[n..];
    }
    Ok(())
}

/// Every variable, as `/env` lists them; a name that is no key (a
/// directory someone made there) is passed over.
pub fn env() -> Env {
    let _guard = env_read_lock();
    let mut result = Vec::new();
    if let Ok(entries) = crate::sys::fs::read_dir(Path::new(ENV)) {
        for entry in entries.flatten() {
            let name = entry.file_name();
            if key_bytes(&name).is_err() {
                continue;
            }
            if let Ok(value) = read_value(&path_of(&name).expect("the name is a key")) {
                result.push((name, OsString::from_inner(Buf::from_inner(value))));
            }
        }
    }
    Env::new(result)
}

pub fn getenv(k: &OsStr) -> Option<OsString> {
    let path = path_of(k).ok()?;
    let _guard = env_read_lock();
    let value = read_value(&path).ok()?;
    Some(OsString::from_inner(Buf::from_inner(value)))
}

pub(crate) fn set(k: &OsStr, v: &OsStr) -> io::Result<()> {
    let path = path_of(k)?;
    let value = v.as_encoded_bytes();
    if value.contains(&0) {
        return Err(io::const_error!(
            io::ErrorKind::InvalidInput,
            "an environment variable's value holds a NUL"
        ));
    }
    let _guard = ENV_LOCK.write().unwrap_or_else(PoisonError::into_inner);
    write_value(&path, value)
}

pub(crate) fn unset(n: &OsStr) -> io::Result<()> {
    let path = path_of(n)?;
    let _guard = ENV_LOCK.write().unwrap_or_else(PoisonError::into_inner);
    match cvt(raw::remove(&path)) {
        Ok(_) => Ok(()),
        // A variable that is not there is gone already.
        Err(ref e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}
