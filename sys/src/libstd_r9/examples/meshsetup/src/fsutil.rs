//! Atomic file writes, permission bits, hex key files, and the factotum ctl seam.

#![forbid(unsafe_code)]

use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use zeroize::Zeroizing;

#[cfg(target_os = "r9")]
use std::os::r9::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
#[cfg(all(unix, not(target_os = "r9")))]
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

pub(crate) const SECRET_MODE: u32 = 0o600;
pub(crate) const PUBLIC_MODE: u32 = 0o644;
pub(crate) const SECRET_DIR_MODE: u32 = 0o700;
pub(crate) const PUBLIC_DIR_MODE: u32 = 0o755;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

/// Resolve an absolute r9 path under a host-test or staging root.
pub fn root_path(root: &Path, absolute: &str) -> PathBuf {
    if root == Path::new("/") {
        PathBuf::from(absolute)
    } else {
        root.join(absolute.trim_start_matches('/'))
    }
}

/// Create `path` and its missing parents with `mode`.
pub(crate) fn ensure_dir(path: &Path, mode: u32) -> Result<(), String> {
    if path.as_os_str().is_empty() || path == Path::new("/") || path == Path::new(".") {
        return Ok(());
    }
    if path.is_dir() {
        return Ok(());
    }
    if let Some(parent) = path.parent() {
        ensure_dir(parent, mode)?;
    }
    match fs::DirBuilder::new().mode(mode).create(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists && path.is_dir() => Ok(()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub(crate) fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    let permissions = fs::Permissions::from_mode(mode);
    fs::set_permissions(path, permissions).map_err(|e| format!("{}: {e}", path.display()))
}

pub(crate) fn file_mode(path: &Path) -> Option<u32> {
    fs::metadata(path).ok().map(|m| m.permissions().mode() & 0o777)
}

fn temp_path(path: &Path) -> PathBuf {
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("meshsetup");
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp = format!(".{name}.tmp.{}.{}", std::process::id(), seq);
    match path.parent() {
        Some(parent) => parent.join(tmp),
        None => PathBuf::from(tmp),
    }
}

/// Atomically write `bytes` through a same-directory temp file.
///
/// On r9 a 9P server may refuse `wstat` rename onto an existing name; there
/// the writer falls back to an in-place rewrite after the temp file is synced.
pub(crate) fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        ensure_dir(parent, PUBLIC_DIR_MODE)?;
    }
    let tmp = temp_path(path);
    let write_tmp = || -> Result<(), String> {
        let mut options = OpenOptions::new();
        options.write(true).create_new(true).mode(mode);
        let mut file = options.open(&tmp).map_err(|e| format!("{}: {e}", tmp.display()))?;
        file.write_all(bytes).map_err(|e| format!("{}: {e}", tmp.display()))?;
        file.sync_all().map_err(|e| format!("{}: {e}", tmp.display()))?;
        Ok(())
    };
    if let Err(error) = write_tmp() {
        let _ = fs::remove_file(&tmp);
        return Err(error);
    }
    match fs::rename(&tmp, path) {
        Ok(()) => {
            let _ = set_mode(path, mode);
            Ok(())
        }
        Err(error) => {
            #[cfg(not(target_os = "r9"))]
            let _ = &error;
            #[cfg(target_os = "r9")]
            {
                let _ = &error;
                let _ = fs::remove_file(path);
                if fs::rename(&tmp, path).is_ok() {
                    return Ok(());
                }
                let mut options = OpenOptions::new();
                options.write(true).create(true).truncate(true).mode(mode);
                let fallback = options.open(path).and_then(|mut file| {
                    file.write_all(bytes)?;
                    file.sync_all()
                });
                let _ = fs::remove_file(&tmp);
                fallback.map_err(|e| format!("{}: {e}", path.display()))
            }
            #[cfg(not(target_os = "r9"))]
            {
                let _ = fs::remove_file(&tmp);
                Err(format!("{}: {error}", path.display()))
            }
        }
    }
}

/// Write `bytes` only when the contents or permission bits differ.
pub(crate) fn write_if_changed(path: &Path, bytes: &[u8], mode: u32) -> Result<bool, String> {
    if let Ok(old) = fs::read(path)
        && old == bytes
        && file_mode(path) == Some(mode)
    {
        return Ok(false);
    }
    write_atomic(path, bytes, mode)?;
    Ok(true)
}

/// Write a brand-new file with `mode` and fsync it. Never replaces an existing path.
pub(crate) fn create_new_synced(path: &Path, bytes: &[u8], mode: u32) -> Result<(), String> {
    let mut options = OpenOptions::new();
    options.write(true).create_new(true).mode(mode);
    let mut file = options.open(path).map_err(|e| format!("{}: {e}", path.display()))?;
    file.write_all(bytes).map_err(|e| format!("{}: {e}", path.display()))?;
    file.sync_all().map_err(|e| format!("{}: {e}", path.display()))
}

/// Write a new secret file, refusing to replace an existing one.
pub(crate) fn write_secret_new(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if path.exists() {
        return Err(format!("{}: already exists (refusing to overwrite)", path.display()));
    }
    write_atomic(path, bytes, SECRET_MODE)
}

pub(crate) fn hex_encode(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char);
        out.push(HEX[(byte & 0x0f) as usize] as char);
    }
    out
}

pub(crate) fn parse_hex32(text: &str) -> Result<[u8; 32], String> {
    let text = text.trim();
    if text.len() != 64 {
        return Err("expected 64 hex digits".to_string());
    }
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(text.as_bytes()[2 * i])?;
        let lo = hex_nibble(text.as_bytes()[2 * i + 1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

pub(crate) fn parse_hex16(text: &str) -> Result<[u8; 16], String> {
    let text = text.trim();
    if text.len() != 32 {
        return Err("expected 32 hex digits".to_string());
    }
    let mut out = [0u8; 16];
    for (i, slot) in out.iter_mut().enumerate() {
        let hi = hex_nibble(text.as_bytes()[2 * i])?;
        let lo = hex_nibble(text.as_bytes()[2 * i + 1])?;
        *slot = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(byte: u8) -> Result<u8, String> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err("invalid hex digit".to_string()),
    }
}

pub(crate) fn read_text(path: &Path) -> Result<String, String> {
    fs::read_to_string(path).map_err(|e| format!("{}: {e}", path.display()))
}

pub(crate) fn read_bytes(path: &Path) -> Result<Vec<u8>, String> {
    fs::read(path).map_err(|e| format!("{}: {e}", path.display()))
}

pub(crate) fn read_hex32(path: &Path) -> Result<Zeroizing<[u8; 32]>, String> {
    let text = read_text(path)?;
    let parsed = parse_hex32(&text)?;
    Ok(Zeroizing::new(parsed))
}

pub(crate) fn secret_hex_line(bytes: &[u8]) -> Zeroizing<Vec<u8>> {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = Zeroizing::new(Vec::with_capacity(bytes.len() * 2 + 1));
    for &byte in bytes {
        out.push(HEX[(byte >> 4) as usize]);
        out.push(HEX[(byte & 0x0f) as usize]);
    }
    out.push(b'\n');
    out
}

pub(crate) fn write_hex32_secret_new(path: &Path, value: &[u8; 32]) -> Result<(), String> {
    let line = secret_hex_line(value);
    write_secret_new(path, &line)
}

/// A factotum `/ctl` conversation: read the masked key listing, write one line.
pub trait Ctl {
    fn listing(&mut self) -> Result<String, String>;
    fn write_line(&mut self, line: &str) -> Result<(), String>;
}

/// The live factotum ctl file (`/mnt/factotum/ctl`).
pub struct FileCtl {
    pub path: PathBuf,
}

impl FileCtl {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self { path: path.into() }
    }

    pub fn at_root(root: &Path) -> Self {
        Self::new(root_path(root, "/mnt/factotum/ctl"))
    }
}

impl Ctl for FileCtl {
    fn listing(&mut self) -> Result<String, String> {
        let mut file =
            fs::File::open(&self.path).map_err(|e| format!("{}: {e}", self.path.display()))?;
        let mut bytes = Vec::new();
        let mut buf = [0u8; 4096];
        loop {
            let n = file.read(&mut buf).map_err(|e| format!("{}: {e}", self.path.display()))?;
            if n == 0 {
                break;
            }
            bytes.extend_from_slice(&buf[..n]);
        }
        String::from_utf8(bytes)
            .map_err(|_| format!("{}: ctl listing is not UTF-8", self.path.display()))
    }

    fn write_line(&mut self, line: &str) -> Result<(), String> {
        #[cfg(target_os = "r9")]
        let mut file = OpenOptions::new()
            .write(true)
            .open(&self.path)
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        #[cfg(not(target_os = "r9"))]
        let mut file = OpenOptions::new()
            .append(true)
            .create(true)
            .mode(SECRET_MODE)
            .open(&self.path)
            .map_err(|e| format!("{}: {e}", self.path.display()))?;
        file.write_all(line.as_bytes()).map_err(|e| format!("{}: {e}", self.path.display()))?;
        file.flush().map_err(|e| format!("{}: {e}", self.path.display()))
    }
}
