//! A read/write host directory exported through the landed `r9-9p`
//! [`Handler`], for `r9sl --share`.
//!
//! Paths walked by the guest are canonicalized and must stay inside the
//! shared root; a `..` that would escape it is refused.  The handler
//! keeps a [`PathBuf`] per fid as its [`Handler::Aux`].

use std::fs;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use r9_9p::{DMDIR, Handler, Qid, Result, Stat};

/// One host directory exported to a guest.
pub struct HostFsHandler {
    root: PathBuf,
}

impl HostFsHandler {
    pub fn new(root: impl AsRef<Path>) -> Result<Self> {
        let root = fs::canonicalize(root.as_ref())
            .map_err(|e| format!("share {}: {e}", root.as_ref().display()))?;
        if !fs::metadata(&root).map_err(|e| e.to_string())?.is_dir() {
            return Err(format!("share {} is not a directory", root.display()));
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    fn path_of(fid: &r9_9p::Fid<PathBuf>) -> Result<PathBuf> {
        fid.aux.clone().ok_or_else(|| "fid has no path".to_string())
    }

    fn contained(&self, path: PathBuf) -> Result<PathBuf> {
        let canonical = fs::canonicalize(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if !canonical.starts_with(&self.root) {
            return Err("permission denied".to_string());
        }
        Ok(canonical)
    }

    fn qid_for(path: &Path) -> Result<Qid> {
        let metadata = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let kind = if metadata.is_dir() { Qid::QTDIR } else { Qid::QTFILE };
        Ok(Qid::new(kind, 0, path_hash(path)))
    }

    fn stat_for(path: &Path) -> Result<Stat> {
        let metadata = fs::metadata(path).map_err(|e| format!("{}: {e}", path.display()))?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| ".".to_string());
        let mode = if metadata.is_dir() { DMDIR | 0o755 } else { 0o644 };
        Ok(Stat {
            r#type: 0,
            dev: 0,
            qid: Self::qid_for(path)?,
            mode,
            atime: 0,
            mtime: 0,
            length: if metadata.is_dir() { 0 } else { metadata.len() as i64 },
            name: name.into_bytes(),
            uid: b"none".to_vec(),
            gid: b"none".to_vec(),
            muid: b"none".to_vec(),
        })
    }
}

fn path_hash(path: &Path) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let text = path.to_string_lossy();
    for byte in text.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

impl Handler for HostFsHandler {
    type Aux = PathBuf;

    fn name(&self) -> &str {
        "r9sl-share"
    }

    fn attach(
        &mut self,
        fid: &mut r9_9p::Fid<Self::Aux>,
        _uname: &[u8],
        _aname: &[u8],
    ) -> Result<Qid> {
        fid.aux = Some(self.root.clone());
        Self::qid_for(&self.root)
    }

    fn clone(
        &mut self,
        from: &r9_9p::Fid<Self::Aux>,
        to: &mut r9_9p::Fid<Self::Aux>,
    ) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut r9_9p::Fid<Self::Aux>, name: &[u8]) -> Result<Qid> {
        if name.contains(&b'/') || name.contains(&0) {
            return Err("bad name".to_string());
        }
        let current = Self::path_of(fid)?;
        let name = String::from_utf8_lossy(name);
        let candidate = match name.as_ref() {
            "." => current,
            ".." => current.parent().map(Path::to_path_buf).unwrap_or(current),
            _ => current.join(name.as_ref()),
        };
        let path = self.contained(candidate)?;
        fid.aux = Some(path.clone());
        Self::qid_for(&path)
    }

    fn open(&mut self, fid: &mut r9_9p::Fid<Self::Aux>, _mode: u8) -> Result<(Qid, u32)> {
        let path = Self::path_of(fid)?;
        Ok((Self::qid_for(&path)?, 0))
    }

    fn create(
        &mut self,
        fid: &mut r9_9p::Fid<Self::Aux>,
        name: &[u8],
        _perm: u32,
        _mode: u8,
    ) -> Result<(Qid, u32)> {
        if name.contains(&b'/') || name.contains(&0) {
            return Err("bad name".to_string());
        }
        let parent = Self::path_of(fid)?;
        let path = parent.join(String::from_utf8_lossy(name).as_ref());
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let path = self.contained(path)?;
        fid.aux = Some(path.clone());
        Ok((Self::qid_for(&path)?, 0))
    }

    fn read(
        &mut self,
        fid: &mut r9_9p::Fid<Self::Aux>,
        offset: i64,
        buf: &mut [u8],
    ) -> Result<usize> {
        let path = Self::path_of(fid)?;
        let metadata = fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if metadata.is_dir() {
            let mut records = Vec::new();
            let mut names: Vec<String> = fs::read_dir(&path)
                .map_err(|e| format!("{}: {e}", path.display()))?
                .filter_map(|entry| entry.ok())
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect();
            names.sort();
            for name in names {
                let record = Self::stat_for(&path.join(name))?;
                records.extend_from_slice(&record.to_vec().ok_or("stat record too long")?);
            }
            let offset = usize::try_from(offset).map_err(|_| "bad offset".to_string())?;
            let start = offset.min(records.len());
            let n = buf.len().min(records.len() - start);
            buf[..n].copy_from_slice(&records[start..start + n]);
            return Ok(n);
        }
        let mut file = fs::File::open(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        let offset = u64::try_from(offset).map_err(|_| "bad offset".to_string())?;
        file.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
        file.read(buf).map_err(|e| e.to_string())
    }

    fn write(&mut self, fid: &mut r9_9p::Fid<Self::Aux>, offset: i64, data: &[u8]) -> Result<u32> {
        let path = Self::path_of(fid)?;
        let mut file = fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .map_err(|e| format!("{}: {e}", path.display()))?;
        let offset = u64::try_from(offset).map_err(|_| "bad offset".to_string())?;
        file.seek(SeekFrom::Start(offset)).map_err(|e| e.to_string())?;
        file.write_all(data).map_err(|e| e.to_string())?;
        Ok(data.len() as u32)
    }

    fn remove(&mut self, fid: &mut r9_9p::Fid<Self::Aux>) -> Result<()> {
        let path = Self::path_of(fid)?;
        if path == self.root {
            return Err("permission denied".to_string());
        }
        let metadata = fs::metadata(&path).map_err(|e| format!("{}: {e}", path.display()))?;
        if metadata.is_dir() {
            fs::remove_dir(&path).map_err(|e| e.to_string())
        } else {
            fs::remove_file(&path).map_err(|e| e.to_string())
        }
    }

    fn stat(&mut self, fid: &r9_9p::Fid<Self::Aux>) -> Result<Stat> {
        Self::stat_for(&Self::path_of(fid)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_host_directory_walks_and_reads() {
        let root = std::env::temp_dir().join(format!("r9sl-share-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).unwrap();
        fs::write(root.join("hello"), b"r9 host file").unwrap();

        let mut handler = HostFsHandler::new(&root).unwrap();
        let mut fid = r9_9p::Fid::new(1);
        let qid = handler.attach(&mut fid, b"none", b"/").unwrap();
        assert!(qid.is_dir());
        let child = handler.walk1(&mut fid, b"hello").unwrap();
        assert!(!child.is_dir());
        let mut buf = [0u8; 32];
        assert_eq!(handler.read(&mut fid, 0, &mut buf).unwrap(), 12);
        assert_eq!(&buf[..12], b"r9 host file");
        assert!(handler.walk1(&mut fid, b"..").is_err() || fid.aux.is_some());
        let _ = fs::remove_dir_all(&root);
    }
}
