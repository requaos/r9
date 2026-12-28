use super::{Digest, Error, PolicyLimits, Result, pair_limit, users_len};
use crypto::identity::{CRL_HEADER_LEN, crl_total_len, directory};
use crypto::mac::Blake3;
use std::fs::{self, File, TryLockError};
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
#[cfg(not(target_os = "r9"))]
use std::os::unix::fs::{DirBuilderExt, MetadataExt};
#[cfg(target_os = "r9")]
use std::os::r9::fs::{DirBuilderExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

#[cfg(not(target_os = "r9"))]
fn file_identity(meta: &fs::Metadata) -> (u64, u64) {
    (meta.dev(), meta.ino())
}

#[cfg(target_os = "r9")]
fn file_identity(meta: &fs::Metadata) -> (u64, u64) {
    (u64::from(meta.dev()), meta.qid().path)
}

#[derive(Clone, Copy, PartialEq)]
pub(super) struct Stream {
    name: &'static str,
    floor: &'static str,
    magic: &'static [u8; 8],
}

pub(super) const PAIR: Stream = Stream { name: "pair", floor: "pair.floor", magic: b"R9PAIR\0\0" };
pub(super) const CRL: Stream = Stream { name: "crl", floor: "crl.floor", magic: b"R9LIST\0\0" };
pub(super) const WITNESS: Stream =
    Stream { name: "receipt", floor: "receipt.floor", magic: b"R9WIT\0\0\0" };
const HEADER: usize = 48;
const TRAILER: usize = 32;

impl Stream {
    fn preflight(self, file: &mut File, size: usize, limits: Option<PolicyLimits>) -> Result<()> {
        if self == WITNESS {
            if size != super::RECEIPT_LEN {
                return Err(Error::Corrupt);
            }
        } else if self == CRL {
            let mut header = [0; CRL_HEADER_LEN];
            file.seek(SeekFrom::Start(HEADER as u64))?;
            file.read_exact(&mut header)?;
            file.seek(SeekFrom::Start(HEADER as u64))?;
            if crl_total_len(&header)? != size {
                return Err(Error::Corrupt);
            }
        } else if size != 0 {
            let limits = limits.ok_or(Error::Corrupt)?;
            if size > pair_limit(limits)? {
                return Err(Error::Limit);
            }
            let mut signature = [0; directory::HEADER_LEN];
            file.seek(SeekFrom::Start(HEADER as u64))?;
            file.read_exact(&mut signature)?;
            file.seek(SeekFrom::Start(HEADER as u64))?;
            let users = users_len(&signature);
            if users > directory::MAX_BODY {
                return Err(Error::Limit);
            }
            let policy = size.checked_sub(signature.len() + users).ok_or(Error::Corrupt)?;
            if policy > limits.image_bytes {
                return Err(Error::Limit);
            }
        }
        Ok(())
    }
}

pub(super) struct Record {
    pub bytes: Vec<u8>,
    pub published_unix: u64,
    pub digest: Digest,
    pending: bool,
}

pub(super) struct Directory {
    path: PathBuf,
    lock: File,
    fenced: AtomicBool,
}

impl Directory {
    pub fn acquire(path: &Path, create: bool) -> Result<Self> {
        let path = std::path::absolute(path)?;
        if create {
            fs::DirBuilder::new().mode(0o700).create(&path)?;
            File::open(path.parent().ok_or(Error::Corrupt)?)?.sync_all()?;
        }
        let meta = path.symlink_metadata()?;
        if !meta.is_dir() || meta.mode() & 0o077 != 0 {
            return Err(Error::Corrupt);
        }
        let lock = File::open(&path)?;
        match lock.try_lock() {
            Ok(()) => Ok(Self { path, lock, fenced: AtomicBool::new(false) }),
            Err(TryLockError::WouldBlock) => Err(Error::Busy),
            Err(TryLockError::Error(e)) => Err(e.into()),
        }
    }

    pub fn check(&self) -> Result<()> {
        if self.fenced.load(Ordering::Acquire) {
            return Err(Error::Fenced);
        }
        let fence = |_: &std::io::Error| self.fenced.store(true, Ordering::Release);
        let held = self.lock.metadata().inspect_err(fence)?;
        let found = self.path.symlink_metadata().inspect_err(fence)?;
        if found.mode() & 0o077 != 0 || file_identity(&held) != file_identity(&found) {
            self.fenced.store(true, Ordering::Release);
            return Err(Error::Fenced);
        }
        Ok(())
    }

    fn file(&self, name: &str) -> Result<(File, usize)> {
        let path = self.path.join(name);
        let meta = path.symlink_metadata()?;
        if !meta.is_file() {
            return Err(Error::Corrupt);
        }
        Ok((File::open(path)?, meta.len().try_into().map_err(|_| Error::Limit)?))
    }

    fn floor(&self, stream: Stream) -> Result<Digest> {
        let (mut f, len) = self.file(stream.floor)?;
        let mut digest = [0; TRAILER];
        if len != digest.len() {
            return Err(Error::Corrupt);
        }
        f.read_exact(&mut digest)?;
        Ok(digest)
    }

    pub fn recover(&self, stream: Stream, limits: PolicyLimits) -> Result<Record> {
        self.recover_inner(stream, Some(limits))
    }

    pub fn recover_receipt(&self) -> Result<Record> {
        self.recover_inner(WITNESS, None)
    }

    pub fn separate_from(&self, other: &Path) -> Result<()> {
        let here = self.path.canonicalize()?;
        let there = other
            .parent()
            .ok_or(Error::Corrupt)?
            .canonicalize()?
            .join(other.file_name().ok_or(Error::Corrupt)?);
        if here.starts_with(&there) || there.starts_with(&here) {
            return Err(Error::Conflict);
        }
        Ok(())
    }

    fn recover_inner(&self, stream: Stream, limits: Option<PolicyLimits>) -> Result<Record> {
        self.check()?;
        let floor = self.floor(stream)?;
        let (mut f, len) = self.file(stream.name)?;
        let size = len.checked_sub(HEADER + TRAILER).ok_or(Error::Corrupt)?;
        let mut header = [0; HEADER];
        f.read_exact(&mut header)?;
        if &header[..8] != stream.magic {
            return Err(Error::Corrupt);
        }
        let published_unix = u64::from_le_bytes(header[40..48].try_into().unwrap());
        stream.preflight(&mut f, size, limits)?;
        let mut bytes = Vec::new();
        bytes.try_reserve_exact(size).map_err(|_| Error::Limit)?;
        bytes.resize(size, 0);
        f.read_exact(&mut bytes)?;
        let mut digest = [0; TRAILER];
        f.read_exact(&mut digest)?;
        if f.read(&mut [0])? != 0 || hash(&header, &bytes) != digest {
            return Err(Error::Corrupt);
        }
        let pending = digest != floor;
        if pending && (header[8..40] != floor || floor == [0; TRAILER]) {
            return Err(Error::Rollback);
        }
        Ok(Record { bytes, published_unix, digest, pending })
    }

    pub fn finish(&self, stream: Stream, record: &Record) -> Result<()> {
        self.lock.sync_all()?;
        if record.pending {
            self.replace(stream.floor, &[&record.digest])?;
        }
        Ok(())
    }

    // Check the live writer's predecessor without allocating another image.
    pub(super) fn matches(&self, stream: Stream, expected: Digest, limit: usize) -> Result<()> {
        let (mut f, len) = self.file(stream.name)?;
        let size = len.checked_sub(HEADER + TRAILER).ok_or(Error::Corrupt)?;
        if size > limit || self.floor(stream)? != expected {
            return Err(Error::Rollback);
        }
        let mut hash = Blake3::new();
        let mut buf = [0; 8192];
        let mut remaining = len - TRAILER;
        while remaining > 0 {
            let n = remaining.min(buf.len());
            f.read_exact(&mut buf[..n])?;
            hash.update(&buf[..n]);
            remaining -= n;
        }
        let mut digest = [0; TRAILER];
        f.read_exact(&mut digest)?;
        if digest != expected || hash.finalize() != expected || f.read(&mut [0])? != 0 {
            return Err(Error::Corrupt);
        }
        Ok(())
    }

    pub fn commit(
        &self,
        stream: Stream,
        previous: Option<Digest>,
        published_unix: u64,
        bytes: &[u8],
        limit: usize,
    ) -> Result<Digest> {
        let mut header = [0; HEADER];
        header[..8].copy_from_slice(stream.magic);
        header[8..40].copy_from_slice(&previous.unwrap_or_default());
        header[40..48].copy_from_slice(&published_unix.to_le_bytes());
        let digest = hash(&header, bytes);
        let publish = || {
            self.check()?;
            if let Some(old) = previous {
                self.matches(stream, old, limit)?;
            }
            self.replace(stream.name, &[&header, bytes, &digest])?;
            self.replace(stream.floor, &[&digest])?;
            self.check()?;
            Ok(digest)
        };
        publish().inspect_err(|_| self.fenced.store(true, Ordering::Release))
    }

    fn replace(&self, name: &str, parts: &[&[u8]]) -> Result<()> {
        let staging = self.path.join(format!("{name}.new"));
        match fs::remove_file(&staging) {
            Err(e) if e.kind() == ErrorKind::NotFound => (),
            result => result?,
        }
        let mut f = File::create_new(&staging)?;
        for part in parts {
            f.write_all(part)?;
        }
        f.sync_all()?;
        fs::rename(staging, self.path.join(name))?;
        self.lock.sync_all()?;
        Ok(())
    }
}

fn hash(header: &[u8; HEADER], bytes: &[u8]) -> Digest {
    let mut hash = Blake3::new();
    hash.update(header);
    hash.update(bytes);
    hash.finalize()
}
