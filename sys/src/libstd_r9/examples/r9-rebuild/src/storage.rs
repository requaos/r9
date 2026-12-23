#![forbid(unsafe_code)]

//! Storage seam for transactional factory reset.
//!
//! [`FactoryStorage`] is the only surface the reset orchestration mutates:
//! the mounted target root, raw disk/NVRAM devices, and the reboot request.
//! [`HostStorage`] is the real file/device implementation used live on r9
//! (and by host tests over temporary files and images).  [`FaultStorage`]
//! injects power-loss failures at named reset stages.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Component, Path, PathBuf};

const WIPE_CHUNK: usize = 1024 * 1024;

/// Named reset stages.  A checkpoint at a stage means the work of that
/// stage is durable; failing at the checkpoint models power loss with that
/// work already on disk.
#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum ResetStage {
    Validated,
    PendingMarked,
    NvramErased,
    DiskWiped,
    PartitionTableWritten,
    FilesystemsFormatted,
    RootWiped,
    RootSeeded,
    RebootRequested,
    ActivationHealthy,
    ActivationPromoted,
    ActivationFailed,
}

impl ResetStage {
    pub fn label(self) -> &'static str {
        match self {
            Self::Validated => "validated",
            Self::PendingMarked => "pending-marked",
            Self::NvramErased => "nvram-erased",
            Self::DiskWiped => "disk-wiped",
            Self::PartitionTableWritten => "partition-table-written",
            Self::FilesystemsFormatted => "filesystems-formatted",
            Self::RootWiped => "root-wiped",
            Self::RootSeeded => "root-seeded",
            Self::RebootRequested => "reboot-requested",
            Self::ActivationHealthy => "activation-healthy",
            Self::ActivationPromoted => "activation-promoted",
            Self::ActivationFailed => "activation-failed",
        }
    }
}

/// The storage operations factory reset is allowed to perform.  Every
/// destructive step goes through this trait so host tests can inject
/// failures and inspect persisted state.
pub trait FactoryStorage {
    /// Stage checkpoint hook.  The default is a no-op; [`FaultStorage`]
    /// overrides it to simulate power loss.
    fn checkpoint(&mut self, _stage: ResetStage) -> Result<(), String> {
        Ok(())
    }

    /// Removes every entry under `root` except the preserved relative
    /// paths and their ancestor directories.  Symlinks are removed, never
    /// followed.
    fn wipe_root(&mut self, root: &Path, preserve: &[String]) -> Result<(), String>;
    fn create_root_dir(&mut self, root: &Path, rel: &str, mode: u32) -> Result<(), String>;
    fn write_root_file(
        &mut self,
        root: &Path,
        rel: &str,
        bytes: &[u8],
        mode: u32,
    ) -> Result<(), String>;
    fn read_root_file(&self, root: &Path, rel: &str) -> Result<Vec<u8>, String>;
    fn remove_root_path(&mut self, root: &Path, rel: &str) -> Result<(), String>;
    fn root_path_exists(&self, root: &Path, rel: &str) -> Result<bool, String>;

    fn device_len(&self, device: &str) -> Result<u64, String>;
    fn read_device(&self, device: &str, offset: u64, out: &mut [u8]) -> Result<(), String>;
    fn write_device(&mut self, device: &str, offset: u64, data: &[u8]) -> Result<(), String>;
    /// Zeros (or discards) `[offset, offset + len)` of a device.  This is
    /// the persistent-region erasure primitive; a real discard may leave
    /// unspecified bytes, so callers use zeroing for small/auditable
    /// regions such as NVRAM and discard or zeroing for whole ranges.
    fn zero_device_range(
        &mut self,
        device: &str,
        offset: u64,
        len: u64,
    ) -> Result<(), String>;
    fn sync_device(&mut self, device: &str) -> Result<(), String>;

    /// Requests a reboot into the freshly seeded root.  Live r9 writes
    /// `reboot` to `#c/reboot`; host mode is a no-op unless a marker path
    /// was supplied.
    fn reboot(&mut self) -> Result<(), String>;
}

fn safe_rel(rel: &str) -> Result<&str, String> {
    let rel = rel.trim_start_matches('/');
    if rel.is_empty() {
        return Err("empty root-relative path".to_owned());
    }
    let path = Path::new(rel);
    if path.components().any(|component| {
        !matches!(component, Component::Normal(_))
    }) {
        return Err(format!("unsafe root-relative path '{rel}'"));
    }
    Ok(rel)
}

fn rooted(root: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel = safe_rel(rel)?;
    if root == Path::new("/") {
        Ok(PathBuf::from("/").join(rel))
    } else {
        Ok(root.join(rel))
    }
}

fn ensure_parent(path: &Path) -> Result<(), String> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("mkdir {}: {error}", parent.display()))?;
    }
    Ok(())
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o777))
        .map_err(|error| format!("chmod {}: {error}", path.display()))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> Result<(), String> {
    Ok(())
}

/// The real filesystem/device implementation.  On live r9, root is `/` and
/// devices are `#S`/disk partition files; on the host, tests pass a
/// temporary root and backing files.
#[derive(Clone, Debug, Default)]
pub struct HostStorage {
    /// When set, [`FactoryStorage::reboot`] writes `reboot\n` here instead
    /// of `#c/reboot`.  Host tests use this to observe the request without
    /// rebooting the machine.
    pub reboot_marker: Option<PathBuf>,
}

impl HostStorage {
    pub fn new() -> Self {
        Self { reboot_marker: None }
    }

    pub fn with_reboot_marker(path: impl Into<PathBuf>) -> Self {
        Self { reboot_marker: Some(path.into()) }
    }
}

fn preserved_prefix(preserved: &BTreeSet<String>, rel: &str) -> bool {
    preserved.iter().any(|path| {
        path == rel
            || path.strip_prefix(rel).is_some_and(|rest| rest.starts_with('/'))
            || rel.strip_prefix(path).is_some_and(|rest| rest.starts_with('/'))
    })
}

fn prune_entry(path: &Path, rel: &str, preserved: &BTreeSet<String>) -> Result<(), String> {
    let keep = preserved_prefix(preserved, rel);
    if !keep {
        let meta = fs::symlink_metadata(path)
            .map_err(|e| format!("stat {}: {e}", path.display()))?;
        if meta.is_dir() {
            fs::remove_dir_all(path)
                .map_err(|e| format!("remove {}: {e}", path.display()))?;
        } else {
            fs::remove_file(path).map_err(|e| format!("remove {}: {e}", path.display()))?;
        }
        return Ok(());
    }
    let meta = fs::symlink_metadata(path).map_err(|e| format!("stat {}: {e}", path.display()))?;
    if !meta.is_dir() {
        return Ok(());
    }
    let entries = fs::read_dir(path).map_err(|e| format!("read {}: {e}", path.display()))?;
    for entry in entries {
        let entry = entry.map_err(|e| format!("read {}: {e}", path.display()))?;
        let name = entry.file_name();
        let name = name.to_string_lossy();
        let child_rel = format!("{rel}/{name}");
        prune_entry(&entry.path(), &child_rel, preserved)?;
    }
    Ok(())
}

impl FactoryStorage for HostStorage {
    fn wipe_root(&mut self, root: &Path, preserve: &[String]) -> Result<(), String> {
        fs::create_dir_all(root).map_err(|e| format!("mkdir {}: {e}", root.display()))?;
        let preserved: BTreeSet<String> = preserve
            .iter()
            .map(|path| path.trim_matches('/').to_owned())
            .filter(|path| !path.is_empty())
            .collect();
        let entries = fs::read_dir(root).map_err(|e| format!("read {}: {e}", root.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("read {}: {e}", root.display()))?;
            let name = entry.file_name();
            let name = name.to_string_lossy();
            prune_entry(&entry.path(), &name, &preserved)?;
        }
        Ok(())
    }

    fn create_root_dir(&mut self, root: &Path, rel: &str, mode: u32) -> Result<(), String> {
        let path = rooted(root, rel)?;
        fs::create_dir_all(&path).map_err(|e| format!("mkdir {}: {e}", path.display()))?;
        set_mode(&path, mode)
    }

    fn write_root_file(
        &mut self,
        root: &Path,
        rel: &str,
        bytes: &[u8],
        mode: u32,
    ) -> Result<(), String> {
        let path = rooted(root, rel)?;
        ensure_parent(&path)?;
        let existed = path.exists();
        let mut file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(&path)
            .map_err(|e| format!("open {}: {e}", path.display()))?;
        if file
            .metadata()
            .map_err(|e| format!("stat {}: {e}", path.display()))?
            .len()
            > bytes.len() as u64
        {
            file = OpenOptions::new()
                .write(true)
                .truncate(true)
                .open(&path)
                .map_err(|e| format!("open {}: {e}", path.display()))?;
        }
        file.seek(SeekFrom::Start(0))
            .map_err(|e| format!("seek {}: {e}", path.display()))?;
        file.write_all(bytes).map_err(|e| format!("write {}: {e}", path.display()))?;
        file.sync_all().map_err(|e| format!("sync {}: {e}", path.display()))?;
        if !existed || mode != 0 {
            set_mode(&path, mode)?;
        }
        Ok(())
    }

    fn read_root_file(&self, root: &Path, rel: &str) -> Result<Vec<u8>, String> {
        let path = rooted(root, rel)?;
        fs::read(&path).map_err(|e| format!("read {}: {e}", path.display()))
    }

    fn remove_root_path(&mut self, root: &Path, rel: &str) -> Result<(), String> {
        let path = rooted(root, rel)?;
        match fs::symlink_metadata(&path) {
            Ok(meta) if meta.is_dir() => fs::remove_dir_all(&path)
                .map_err(|e| format!("remove {}: {e}", path.display())),
            Ok(_) => fs::remove_file(&path)
                .map_err(|e| format!("remove {}: {e}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(error) => Err(format!("stat {}: {error}", path.display())),
        }
    }

    fn root_path_exists(&self, root: &Path, rel: &str) -> Result<bool, String> {
        let path = rooted(root, rel)?;
        Ok(fs::symlink_metadata(&path).is_ok())
    }

    fn device_len(&self, device: &str) -> Result<u64, String> {
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(device)
            .map_err(|e| format!("open {device}: {e}"))?;
        let meta = file.metadata().map_err(|e| format!("stat {device}: {e}"))?;
        if meta.len() > 0 {
            return Ok(meta.len());
        }
        let mut handle = &file;
        handle.seek(SeekFrom::End(0)).map_err(|e| format!("seek {device}: {e}"))
    }

    fn read_device(&self, device: &str, offset: u64, out: &mut [u8]) -> Result<(), String> {
        let mut file = OpenOptions::new()
            .read(true)
            .open(device)
            .map_err(|e| format!("open {device}: {e}"))?;
        file.seek(SeekFrom::Start(offset)).map_err(|e| format!("seek {device}: {e}"))?;
        file.read_exact(out).map_err(|e| format!("read {device}: {e}"))
    }

    fn write_device(&mut self, device: &str, offset: u64, data: &[u8]) -> Result<(), String> {
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(device)
            .map_err(|e| format!("open {device}: {e}"))?;
        file.seek(SeekFrom::Start(offset)).map_err(|e| format!("seek {device}: {e}"))?;
        file.write_all(data).map_err(|e| format!("write {device}: {e}"))
    }

    fn zero_device_range(
        &mut self,
        device: &str,
        offset: u64,
        len: u64,
    ) -> Result<(), String> {
        if len == 0 {
            return Ok(());
        }
        let mut file = OpenOptions::new()
            .read(true)
            .write(true)
            .open(device)
            .map_err(|e| format!("open {device}: {e}"))?;
        let file_len = file.metadata().map_err(|e| format!("stat {device}: {e}"))?.len();
        let end = offset.checked_add(len).ok_or_else(|| format!("{device}: range overflow"))?;
        if end > file_len {
            return Err(format!(
                "{device}: erase range [{offset}, {end}) exceeds device length {file_len}"
            ));
        }
        let zeros = vec![0u8; WIPE_CHUNK];
        let mut done = 0u64;
        while done < len {
            let want = usize::try_from((len - done).min(WIPE_CHUNK as u64))
                .map_err(|_| format!("{device}: erase chunk too large"))?;
            file.seek(SeekFrom::Start(offset + done))
                .map_err(|e| format!("seek {device}: {e}"))?;
            file.write_all(&zeros[..want]).map_err(|e| format!("write {device}: {e}"))?;
            done += want as u64;
        }
        file.sync_all().map_err(|e| format!("sync {device}: {e}"))
    }

    fn sync_device(&mut self, device: &str) -> Result<(), String> {
        let file = OpenOptions::new()
            .write(true)
            .open(device)
            .map_err(|e| format!("open {device}: {e}"))?;
        file.sync_all().map_err(|e| format!("sync {device}: {e}"))
    }

    fn reboot(&mut self) -> Result<(), String> {
        if let Some(path) = &self.reboot_marker {
            ensure_parent(path)?;
            fs::write(path, b"reboot\n")
                .map_err(|e| format!("write reboot marker {}: {e}", path.display()))
        } else if cfg!(target_os = "r9") {
            let mut file = OpenOptions::new()
                .write(true)
                .open("#c/reboot")
                .map_err(|e| format!("open #c/reboot: {e}"))?;
            file.write_all(b"reboot").map_err(|e| format!("write #c/reboot: {e}"))?;
            file.flush().map_err(|e| format!("flush #c/reboot: {e}"))
        } else {
            Ok(())
        }
    }
}

/// Wraps a storage and fails at a named checkpoint, modeling power loss
/// after the stage's writes have persisted.
#[derive(Debug)]
pub struct FaultStorage<S> {
    pub inner: S,
    pub fail_at: Option<ResetStage>,
    pub log: Vec<ResetStage>,
}

impl<S> FaultStorage<S> {
    pub fn new(inner: S) -> Self {
        Self { inner, fail_at: None, log: Vec::new() }
    }

    pub fn failing_at(inner: S, stage: ResetStage) -> Self {
        Self { inner, fail_at: Some(stage), log: Vec::new() }
    }

    pub fn inner(&self) -> &S {
        &self.inner
    }

    pub fn inner_mut(&mut self) -> &mut S {
        &mut self.inner
    }

    pub fn into_inner(self) -> S {
        self.inner
    }
}

macro_rules! delegate_storage {
    ($($method:ident($($arg:ident: $ty:ty),*) -> $ret:ty;)*) => {
        $(
            fn $method(&mut self, $($arg: $ty),*) -> $ret {
                self.inner.$method($($arg),*)
            }
        )*
    };
}

impl<S: FactoryStorage> FactoryStorage for FaultStorage<S> {
    fn checkpoint(&mut self, stage: ResetStage) -> Result<(), String> {
        self.log.push(stage);
        self.inner.checkpoint(stage)?;
        if self.fail_at == Some(stage) {
            return Err(format!("injected power loss at {}", stage.label()));
        }
        Ok(())
    }

    fn read_root_file(&self, root: &Path, rel: &str) -> Result<Vec<u8>, String> {
        self.inner.read_root_file(root, rel)
    }

    fn root_path_exists(&self, root: &Path, rel: &str) -> Result<bool, String> {
        self.inner.root_path_exists(root, rel)
    }

    fn device_len(&self, device: &str) -> Result<u64, String> {
        self.inner.device_len(device)
    }

    fn read_device(&self, device: &str, offset: u64, out: &mut [u8]) -> Result<(), String> {
        self.inner.read_device(device, offset, out)
    }

    delegate_storage! {
        wipe_root(root: &Path, preserve: &[String]) -> Result<(), String>;
        create_root_dir(root: &Path, rel: &str, mode: u32) -> Result<(), String>;
        write_root_file(root: &Path, rel: &str, bytes: &[u8], mode: u32) -> Result<(), String>;
        remove_root_path(root: &Path, rel: &str) -> Result<(), String>;
        write_device(device: &str, offset: u64, data: &[u8]) -> Result<(), String>;
        zero_device_range(device: &str, offset: u64, len: u64) -> Result<(), String>;
        sync_device(device: &str) -> Result<(), String>;
        reboot() -> Result<(), String>;
    }
}

/// A minimal in-memory disk/NVRAM backend for focused format/erase tests.
#[derive(Debug, Default)]
pub struct MemStorage {
    devices: std::collections::BTreeMap<String, Vec<u8>>,
}

impl MemStorage {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn add_device(&mut self, name: &str, bytes: Vec<u8>) {
        self.devices.insert(name.to_owned(), bytes);
    }

    pub fn device(&self, name: &str) -> Option<&[u8]> {
        self.devices.get(name).map(Vec::as_slice)
    }
}

impl FactoryStorage for MemStorage {
    fn checkpoint(&mut self, _stage: ResetStage) -> Result<(), String> {
        Ok(())
    }

    fn wipe_root(&mut self, _root: &Path, _preserve: &[String]) -> Result<(), String> {
        Ok(())
    }

    fn create_root_dir(&mut self, _root: &Path, _rel: &str, _mode: u32) -> Result<(), String> {
        Ok(())
    }

    fn write_root_file(
        &mut self,
        _root: &Path,
        _rel: &str,
        _bytes: &[u8],
        _mode: u32,
    ) -> Result<(), String> {
        Ok(())
    }

    fn read_root_file(&self, _root: &Path, _rel: &str) -> Result<Vec<u8>, String> {
        Err("memory storage has no root filesystem".to_owned())
    }

    fn remove_root_path(&mut self, _root: &Path, _rel: &str) -> Result<(), String> {
        Ok(())
    }

    fn root_path_exists(&self, _root: &Path, _rel: &str) -> Result<bool, String> {
        Ok(false)
    }

    fn device_len(&self, device: &str) -> Result<u64, String> {
        self.devices
            .get(device)
            .map(|bytes| bytes.len() as u64)
            .ok_or_else(|| format!("unknown memory device {device}"))
    }

    fn read_device(&self, device: &str, offset: u64, out: &mut [u8]) -> Result<(), String> {
        let bytes = self
            .devices
            .get(device)
            .ok_or_else(|| format!("unknown memory device {device}"))?;
        let start = usize::try_from(offset).map_err(|_| "offset overflow".to_owned())?;
        let end = start.checked_add(out.len()).ok_or_else(|| "read overflow".to_owned())?;
        let slice = bytes.get(start..end).ok_or_else(|| "read out of range".to_owned())?;
        out.copy_from_slice(slice);
        Ok(())
    }

    fn write_device(&mut self, device: &str, offset: u64, data: &[u8]) -> Result<(), String> {
        let bytes = self
            .devices
            .get_mut(device)
            .ok_or_else(|| format!("unknown memory device {device}"))?;
        let start = usize::try_from(offset).map_err(|_| "offset overflow".to_owned())?;
        let end = start.checked_add(data.len()).ok_or_else(|| "write overflow".to_owned())?;
        let target = bytes.get_mut(start..end).ok_or_else(|| "write out of range".to_owned())?;
        target.copy_from_slice(data);
        Ok(())
    }

    fn zero_device_range(
        &mut self,
        device: &str,
        offset: u64,
        len: u64,
    ) -> Result<(), String> {
        let bytes = self
            .devices
            .get_mut(device)
            .ok_or_else(|| format!("unknown memory device {device}"))?;
        let start = usize::try_from(offset).map_err(|_| "offset overflow".to_owned())?;
        let count = usize::try_from(len).map_err(|_| "length overflow".to_owned())?;
        let end = start.checked_add(count).ok_or_else(|| "erase overflow".to_owned())?;
        let target =
            bytes.get_mut(start..end).ok_or_else(|| "erase out of range".to_owned())?;
        target.fill(0);
        Ok(())
    }

    fn sync_device(&mut self, _device: &str) -> Result<(), String> {
        Ok(())
    }

    fn reboot(&mut self) -> Result<(), String> {
        Ok(())
    }
}

/// Reads a device region into a fresh buffer (for tests and verification).
pub fn read_device_vec(
    storage: &dyn FactoryStorage,
    device: &str,
    offset: u64,
    len: usize,
) -> Result<Vec<u8>, String> {
    let mut out = vec![0u8; len];
    storage.read_device(device, offset, &mut out)?;
    Ok(out)
}

/// Convenience wrapper for opening a device as a plain file for tests.
pub fn file_len(path: &Path) -> Result<u64, String> {
    let file = File::open(path).map_err(|e| format!("open {}: {e}", path.display()))?;
    file.metadata().map(|meta| meta.len()).map_err(|e| format!("stat {}: {e}", path.display()))
}
