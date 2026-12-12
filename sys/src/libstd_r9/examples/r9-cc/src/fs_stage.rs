//! Path jail for host-staged files.
//!
//! Every relative target is resolved under one root with `..`, leading `/`,
//! NUL bytes, absolute components and symlinked prefixes refused before a
//! byte is written.

use std::fmt;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

/// The daemon's staging root.
pub const STAGING_ROOT: &str = "/tmp/miniccc";
/// Where relative `put` targets land.
pub const FILES_ROOT: &str = "/tmp/miniccc/files";

#[derive(Debug)]
pub enum StageError {
    /// The requested path escapes the staging root.
    UnsafePath,
    /// The filesystem refused the write.
    Io(io::Error),
}

impl fmt::Display for StageError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StageError::UnsafePath => f.write_str("unsafe path outside the staging root"),
            StageError::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for StageError {}

impl From<io::Error> for StageError {
    fn from(e: io::Error) -> Self {
        StageError::Io(e)
    }
}

/// Resolve `rel` under `root`, refusing traversal, absolute paths, NUL
/// bytes, symlinked prefixes and any lexical prefix escape.
pub fn sanitize_under_root(root: &Path, rel: &str) -> Option<PathBuf> {
    if rel.is_empty() || rel.as_bytes().contains(&0) || rel.starts_with('/') {
        return None;
    }
    let root = if root.as_os_str().is_empty() { Path::new(".") } else { root };
    let mut out = root.to_path_buf();
    let mut depth = 0usize;
    for component in Path::new(rel).components() {
        match component {
            Component::Normal(segment) => {
                let text = segment.to_str()?;
                if text.is_empty() || text == "." || text == ".." || text.contains('\\') {
                    return None;
                }
                out.push(segment);
                depth += 1;
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if depth == 0 || out == root || !out.starts_with(root) {
        return None;
    }
    if has_symlinked_prefix(root, &out) {
        return None;
    }
    if let (Ok(canon_root), Ok(canon_parent)) =
        (fs::canonicalize(root), fs::canonicalize(out.parent().unwrap_or(root)))
        && !canon_parent.starts_with(&canon_root)
    {
        return None;
    }
    Some(out)
}

fn has_symlinked_prefix(root: &Path, dest: &Path) -> bool {
    let Ok(rest) = dest.strip_prefix(root) else {
        return true;
    };
    let mut cursor = root.to_path_buf();
    for component in rest.components() {
        cursor.push(component);
        if let Ok(meta) = fs::symlink_metadata(&cursor)
            && meta.file_type().is_symlink()
        {
            return true;
        }
    }
    false
}

/// Stage `data` at `root/rel`, atomically replacing the target.
pub fn stage_file(root: &Path, rel: &str, data: &[u8]) -> Result<PathBuf, StageError> {
    let dest = sanitize_under_root(root, rel).ok_or(StageError::UnsafePath)?;
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent)?;
    }
    // Re-check after mkdir: an existing symlinked ancestor is still refused.
    if has_symlinked_prefix(root, &dest) {
        return Err(StageError::UnsafePath);
    }
    let temp = temp_path(&dest);
    fs::write(&temp, data)?;
    if let Err(e) = fs::rename(&temp, &dest) {
        let _ = fs::remove_file(&temp);
        return Err(StageError::Io(e));
    }
    Ok(dest)
}

fn temp_path(dest: &Path) -> PathBuf {
    let mut name = dest.file_name().map(|n| n.to_os_string()).unwrap_or_default();
    name.push(format!(".tmp-{}", std::process::id()));
    dest.with_file_name(name)
}

/// Resolve one `put` request: relative paths land under
/// `<stage_root>/files`, and an explicitly flagged absolute path may name
/// the testbed roots `/tmp/` and `/usr/`.
pub fn stage_request(
    stage_root: &Path,
    requested: &str,
    data: &[u8],
    allow_testbed_abs: bool,
) -> Result<PathBuf, StageError> {
    if requested.contains('\0') {
        return Err(StageError::UnsafePath);
    }
    if requested.starts_with('/') {
        if !allow_testbed_abs {
            return Err(StageError::UnsafePath);
        }
        if let Some(rest) = requested.strip_prefix("/tmp/") {
            return stage_file(Path::new("/tmp"), rest, data);
        }
        if let Some(rest) = requested.strip_prefix("/usr/") {
            return stage_file(Path::new("/usr"), rest, data);
        }
        return Err(StageError::UnsafePath);
    }
    let files = stage_root.join("files");
    fs::create_dir_all(&files)?;
    stage_file(&files, requested, data)
}
