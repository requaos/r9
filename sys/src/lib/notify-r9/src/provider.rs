//! The metadata source behind the watcher.

use std::fs;
use std::hash::{Hash, Hasher};
use std::io;
use std::path::Path;
use std::time::SystemTime;

use crate::qid::{QTDIR, Qid};

/// The parts of a `stat(5)` record a poll needs.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Stat {
    pub qid: Qid,
    pub length: u64,
    pub modified: Option<SystemTime>,
}

impl Stat {
    pub const fn new(qid: Qid, length: u64, modified: Option<SystemTime>) -> Self {
        Self { qid, length, modified }
    }

    pub const fn is_dir(&self) -> bool {
        self.qid.is_dir()
    }
}

/// One directory entry with the metadata read alongside it.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct DirEntry {
    pub path: std::path::PathBuf,
    pub stat: Stat,
}

/// The testable boundary between the watcher and a namespace.
///
/// A real implementation returns whatever the server's `stat(5)` reports;
/// [`FsStatProvider`] derives the same fields from `std::fs` metadata.
pub trait StatProvider {
    fn stat(&self, path: &Path) -> io::Result<Stat>;
    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>>;
}

impl<P: StatProvider + ?Sized> StatProvider for Box<P> {
    fn stat(&self, path: &Path) -> io::Result<Stat> {
        (**self).stat(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        (**self).read_dir(path)
    }
}

impl<P: StatProvider + ?Sized> StatProvider for &P {
    fn stat(&self, path: &Path) -> io::Result<Stat> {
        (**self).stat(path)
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        (**self).read_dir(path)
    }
}

/// `std::fs` backed metadata source.
#[derive(Clone, Copy, Debug, Default)]
pub struct FsStatProvider;

impl FsStatProvider {
    pub const fn new() -> Self {
        Self
    }
}

impl StatProvider for FsStatProvider {
    fn stat(&self, path: &Path) -> io::Result<Stat> {
        Ok(stat_from_metadata(path, &fs::metadata(path)?))
    }

    fn read_dir(&self, path: &Path) -> io::Result<Vec<DirEntry>> {
        let mut entries = Vec::new();
        for entry in fs::read_dir(path)? {
            let entry = entry?;
            let entry_path = entry.path();
            let metadata = entry.metadata()?;
            entries.push(DirEntry {
                stat: stat_from_metadata(&entry_path, &metadata),
                path: entry_path,
            });
        }
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(entries)
    }
}

fn stat_from_metadata(path: &Path, metadata: &fs::Metadata) -> Stat {
    let is_dir = metadata.is_dir();
    let qtype = if is_dir { QTDIR } else { 0 };
    Stat {
        qid: Qid::new(qtype, version_of(path, metadata), identity_of(path, metadata)),
        length: metadata.len(),
        modified: metadata.modified().ok(),
    }
}

#[cfg(unix)]
fn identity_of(_path: &Path, metadata: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    metadata.ino()
}

#[cfg(not(unix))]
fn identity_of(path: &Path, _metadata: &fs::Metadata) -> u64 {
    hash_bytes(path.as_os_str().to_string_lossy().as_bytes())
}

#[cfg(unix)]
fn version_of(_path: &Path, metadata: &fs::Metadata) -> u32 {
    use std::os::unix::fs::MetadataExt;
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    metadata.ino().hash(&mut hasher);
    metadata.len().hash(&mut hasher);
    metadata.mtime().hash(&mut hasher);
    metadata.mtime_nsec().hash(&mut hasher);
    (hasher.finish() & u32::MAX as u64) as u32
}

#[cfg(not(unix))]
fn version_of(path: &Path, metadata: &fs::Metadata) -> u32 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    path.hash(&mut hasher);
    metadata.len().hash(&mut hasher);
    metadata.modified().ok().hash(&mut hasher);
    (hasher.finish() & u32::MAX as u64) as u32
}

#[cfg(not(unix))]
fn hash_bytes(bytes: &[u8]) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}
