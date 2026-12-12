//! history — the fossil `/dump` tree as a version browser.
//!
//! `/dump` holds one directory per snapshot, named by date.  The browser
//! lists the snapshots that contain a path, newest first, and reads a
//! path's bytes from any snapshot.  It is a host-side reader: mounting the
//! same tree can go through `srvfs`.

use std::path::{Path, PathBuf};

/// A dump tree.
pub struct History {
    root: PathBuf,
}

/// One snapshot directory.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Snapshot {
    pub name: String,
    pub path: PathBuf,
}

impl History {
    pub fn new(root: impl Into<PathBuf>) -> History {
        History { root: root.into() }
    }

    /// Snapshot directories, newest first.
    pub fn snapshots(&self) -> Result<Vec<Snapshot>, String> {
        let mut out = Vec::new();
        let entries = std::fs::read_dir(&self.root)
            .map_err(|error| format!("history: {}: {error}", self.root.display()))?;
        for entry in entries {
            let entry = entry.map_err(|error| format!("history: {error}"))?;
            if entry.path().is_dir() {
                out.push(Snapshot {
                    name: entry.file_name().to_string_lossy().into_owned(),
                    path: entry.path(),
                });
            }
        }
        out.sort_by(|a, b| b.name.cmp(&a.name));
        Ok(out)
    }

    /// Snapshots whose tree holds `path`.
    pub fn versions(&self, path: &str) -> Result<Vec<Snapshot>, String> {
        let mut out = Vec::new();
        for snapshot in self.snapshots()? {
            if snapshot.path.join(path).is_file() {
                out.push(snapshot);
            }
        }
        Ok(out)
    }

    /// A file's bytes in a snapshot.
    pub fn read(&self, snapshot: &Snapshot, path: &str) -> Result<Vec<u8>, String> {
        if path.starts_with('/') || path.split('/').any(|part| part == "..") {
            return Err("history: refusing path".into());
        }
        std::fs::read(snapshot.path.join(path))
            .map_err(|error| format!("history: {}: {error}", snapshot.name))
    }

    /// A path's bytes from the newest snapshot that has it.
    pub fn latest(&self, path: &str) -> Result<Option<(Snapshot, Vec<u8>)>, String> {
        match self.versions(path)?.into_iter().next() {
            Some(snapshot) => Ok(Some((snapshot.clone(), self.read(&snapshot, path)?))),
            None => Ok(None),
        }
    }

    /// Every path in a snapshot.
    pub fn tree(&self, snapshot: &Snapshot) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        walk(&snapshot.path, "", &mut out)?;
        out.sort();
        Ok(out)
    }
}

fn walk(root: &Path, prefix: &str, out: &mut Vec<String>) -> Result<(), String> {
    let path = if prefix.is_empty() { root.to_path_buf() } else { root.join(prefix) };
    for entry in std::fs::read_dir(&path).map_err(|error| format!("history: {error}"))? {
        let entry = entry.map_err(|error| format!("history: {error}"))?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let child = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
        if entry.path().is_dir() {
            walk(root, &child, out)?;
        } else {
            out.push(child);
        }
    }
    Ok(())
}
