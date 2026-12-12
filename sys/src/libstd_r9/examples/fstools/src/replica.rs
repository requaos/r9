//! replica — Plan 9's pull/push file-tree replication.
//!
//! A database is a text line per file: path, CRC-32, mode, mtime and size.
//! A changes log is a header, then for each change a line
//! `<a|m|d> <mode> <mtime> <length> <path>` and, for an addition or a
//! modification, exactly `length` bytes of file data.  `updatedb` records a
//! tree, `applychanges` copies the difference between a tree and a
//! database, `applylog` applies a log to a tree, and `compactdb` rewrites a
//! database with one sorted, deduplicated line per path.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use crate::crc::crc32;

/// One database record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DbEntry {
    pub path: String,
    pub hash: u32,
    pub mode: u32,
    pub mtime: u64,
    pub size: u64,
}

/// A tree's database.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Db {
    pub entries: BTreeMap<String, DbEntry>,
}

impl Db {
    /// Write the database's lines.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = String::new();
        for entry in self.entries.values() {
            out.push_str(&format!(
                "{}\t{:08x}\t{:o}\t{}\t{}\n",
                entry.path, entry.hash, entry.mode, entry.mtime, entry.size
            ));
        }
        out.into_bytes()
    }

    /// Read a database, one path per line; a later line for a path wins.
    pub fn read(bytes: &[u8]) -> Result<Db, String> {
        let text = String::from_utf8_lossy(bytes);
        let mut db = Db::default();
        for line in text.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let fields: Vec<&str> = line.split('\t').collect();
            if fields.len() != 5 {
                return Err(format!("replica: bad database line {line:?}"));
            }
            let entry = DbEntry {
                path: fields[0].to_string(),
                hash: u32::from_str_radix(fields[1], 16).map_err(|_| "replica: bad hash")?,
                mode: u32::from_str_radix(fields[2], 8).map_err(|_| "replica: bad mode")?,
                mtime: fields[3].parse().map_err(|_| "replica: bad mtime")?,
                size: fields[4].parse().map_err(|_| "replica: bad size")?,
            };
            db.entries.insert(entry.path.clone(), entry);
        }
        Ok(db)
    }
}

/// One change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Change {
    pub kind: Kind,
    pub path: String,
    pub mode: u32,
    pub mtime: u64,
    pub data: Vec<u8>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Add,
    Modify,
    Delete,
}

/// A tree's files, as `path -> (mode, mtime, data)`.
pub type TreeFiles = BTreeMap<String, (u32, u64, Vec<u8>)>;

pub fn scan(root: &Path) -> Result<TreeFiles, String> {
    let mut out = BTreeMap::new();
    scan_into(root, "", &mut out)?;
    Ok(out)
}

fn scan_into(root: &Path, prefix: &str, out: &mut TreeFiles) -> Result<(), String> {
    let path = if prefix.is_empty() { root.to_path_buf() } else { root.join(prefix) };
    let mut entries: Vec<_> = std::fs::read_dir(&path)
        .map_err(|error| format!("replica: {}: {error}", path.display()))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("replica: {error}"))?;
    entries.sort_by_key(|entry| entry.file_name());
    for entry in entries {
        let name = entry.file_name().to_string_lossy().into_owned();
        let child = if prefix.is_empty() { name.clone() } else { format!("{prefix}/{name}") };
        let meta = entry
            .metadata()
            .map_err(|error| format!("replica: {}: {error}", entry.path().display()))?;
        if meta.is_dir() {
            scan_into(root, &child, out)?;
        } else if meta.is_file() {
            let data = std::fs::read(entry.path())
                .map_err(|error| format!("replica: {}: {error}", entry.path().display()))?;
            out.insert(child, (mode_of(&meta), mtime_of(&meta), data));
        }
    }
    Ok(())
}

/// Record a tree.
pub fn updatedb(root: &Path) -> Result<Db, String> {
    let files = scan(root)?;
    let mut db = Db::default();
    for (path, (mode, mtime, data)) in files {
        db.entries.insert(
            path.clone(),
            DbEntry { path, hash: crc32(&data), mode, mtime, size: data.len() as u64 },
        );
    }
    Ok(db)
}

/// The difference from `db` to the tree at `root`.
pub fn changes(root: &Path, db: &Db) -> Result<Vec<Change>, String> {
    let files = scan(root)?;
    let mut out = Vec::new();
    for (path, (mode, mtime, data)) in &files {
        let hash = crc32(data);
        match db.entries.get(path) {
            None => out.push(Change {
                kind: Kind::Add,
                path: path.clone(),
                mode: *mode,
                mtime: *mtime,
                data: data.clone(),
            }),
            Some(entry) if entry.hash != hash || entry.mode != *mode => out.push(Change {
                kind: Kind::Modify,
                path: path.clone(),
                mode: *mode,
                mtime: *mtime,
                data: data.clone(),
            }),
            Some(_) => {}
        }
    }
    for path in db.entries.keys() {
        if !files.contains_key(path) {
            out.push(Change { kind: Kind::Delete, path: path.clone(), mode: 0, mtime: 0, data: Vec::new() });
        }
    }
    out.sort_by(|a, b| a.path.cmp(&b.path));
    Ok(out)
}

/// Encode a changes log.
pub fn encode_log(changes: &[Change]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"r9replica 1\n");
    for change in changes {
        let tag = match change.kind {
            Kind::Add => 'a',
            Kind::Modify => 'm',
            Kind::Delete => 'd',
        };
        out.extend_from_slice(
            format!(
                "{} {:o} {} {} {}\n",
                tag,
                change.mode,
                change.mtime,
                change.data.len(),
                quote(&change.path)
            )
            .as_bytes(),
        );
        out.extend_from_slice(&change.data);
    }
    out
}

/// Decode a changes log.
pub fn decode_log(bytes: &[u8]) -> Result<Vec<Change>, String> {
    if !bytes.starts_with(b"r9replica 1\n") {
        return Err("replica: bad log header".into());
    }
    let mut at = b"r9replica 1\n".len();
    let mut out = Vec::new();
    while at < bytes.len() {
        let end = bytes[at..].iter().position(|&b| b == b'\n').ok_or("replica: truncated log")?;
        let line = std::str::from_utf8(&bytes[at..at + end])
            .map_err(|_| "replica: log header is not UTF-8")?;
        at += end + 1;
        let fields: Vec<String> = split_quoted(line)?;
        if fields.len() != 5 {
            return Err(format!("replica: bad log line {line:?}"));
        }
        let kind = match fields[0].as_str() {
            "a" => Kind::Add,
            "m" => Kind::Modify,
            "d" => Kind::Delete,
            other => return Err(format!("replica: bad change {other}")),
        };
        let mode = u32::from_str_radix(&fields[1], 8).map_err(|_| "replica: bad mode")?;
        let mtime: u64 = fields[2].parse().map_err(|_| "replica: bad mtime")?;
        let length: usize = fields[3].parse().map_err(|_| "replica: bad length")?;
        let data = bytes.get(at..at + length).ok_or("replica: truncated change")?.to_vec();
        at += length;
        out.push(Change { kind, path: fields[4].clone(), mode, mtime, data });
    }
    Ok(out)
}

/// Apply changes to the tree at `root`.
pub fn apply(changes: &[Change], root: &Path) -> Result<(), String> {
    for change in changes {
        let path = safe_join(root, &change.path)?;
        match change.kind {
            Kind::Delete => {
                let _ = std::fs::remove_file(&path);
                let mut parent = path.parent();
                while let Some(dir) = parent {
                    if dir == root || std::fs::remove_dir(dir).is_err() {
                        break;
                    }
                    parent = dir.parent();
                }
            }
            Kind::Add | Kind::Modify => {
                if let Some(parent) = path.parent() {
                    std::fs::create_dir_all(parent)
                        .map_err(|error| format!("replica: {}: {error}", parent.display()))?;
                }
                let mut file = std::fs::File::create(&path)
                    .map_err(|error| format!("replica: {}: {error}", path.display()))?;
                file.write_all(&change.data)
                    .map_err(|error| format!("replica: {}: {error}", path.display()))?;
                set_mode(&path, change.mode);
            }
        }
    }
    Ok(())
}

/// Apply `changes` to `root`.
pub fn applylog(bytes: &[u8], root: &Path) -> Result<(), String> {
    apply(&decode_log(bytes)?, root)
}

/// Copy the difference from `db` in `source` to `destination`.
pub fn applychanges(db: &Db, source: &Path, destination: &Path) -> Result<Vec<Change>, String> {
    let changes = changes(source, db)?;
    apply(&changes, destination)?;
    Ok(changes)
}

/// A database with one sorted line per path.
pub fn compactdb(bytes: &[u8]) -> Result<Vec<u8>, String> {
    Ok(Db::read(bytes)?.to_bytes())
}

fn safe_join(root: &Path, path: &str) -> Result<PathBuf, String> {
    if path.starts_with('/') || path.split('/').any(|part| part == "..") {
        return Err(format!("replica: refusing path {path}"));
    }
    Ok(root.join(path))
}

fn mode_of(meta: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        meta.permissions().mode() & 0o777
    }
    #[cfg(not(unix))]
    {
        let _ = meta;
        0o644
    }
}

fn mtime_of(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o777));
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

fn quote(text: &str) -> String {
    let mut out = String::new();
    for c in text.chars() {
        if c == ' ' || c == '\\' {
            out.push('\\');
        }
        out.push(c);
    }
    out
}

fn split_quoted(line: &str) -> Result<Vec<String>, String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut escaped = false;
    for c in line.chars() {
        if escaped {
            current.push(c);
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == ' ' {
            if !current.is_empty() {
                out.push(std::mem::take(&mut current));
            }
        } else {
            current.push(c);
        }
    }
    if !current.is_empty() {
        out.push(current);
    }
    Ok(out)
}
