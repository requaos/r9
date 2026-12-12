//! srvfs — export a host directory as a 9P service.
//!
//! The tree is read/write: walks stay inside the root (a `..` or an
//! absolute name is refused), create makes files and directories, writes
//! seek and write, and remove deletes.  The CLI serves the standard
//! streams, as `srvfs` does over a pipe.

use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use r9_9p::{DMDIR, Fid, Handler, Qid, Result, Stat};

/// The handler.
pub struct HostFs {
    root: PathBuf,
}

#[derive(Clone, Debug)]
pub struct Aux {
    path: PathBuf,
    name: String,
}

impl HostFs {
    pub fn new(root: impl Into<PathBuf>) -> HostFs {
        HostFs { root: root.into() }
    }

    fn resolve(&self, path: &Path) -> Option<PathBuf> {
        if path.is_absolute() || path.components().any(|c| c.as_os_str() == "..") {
            return None;
        }
        Some(self.root.join(path))
    }

    fn aux_for(&self, path: PathBuf) -> Aux {
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "/".into());
        Aux { path, name }
    }

    fn stat_of(aux: &Aux) -> Result<Stat> {
        let meta = std::fs::symlink_metadata(&aux.path)
            .map_err(|error| format!("srvfs: {}: {error}", aux.path.display()))?;
        let dir = meta.is_dir();
        let mode = {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                meta.permissions().mode() & 0o777
            }
            #[cfg(not(unix))]
            {
                if dir { 0o755 } else { 0o644 }
            }
        };
        let mtime = meta
            .modified()
            .ok()
            .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
            .map(|d| d.as_secs() as u32)
            .unwrap_or(0);
        let mut hash = 0xcbf2_9ce4_8422_2325u64;
        for byte in aux.path.to_string_lossy().bytes() {
            hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
        }
        Ok(Stat {
            qid: Qid::new(if dir { Qid::QTDIR } else { Qid::QTFILE }, mtime, hash),
            mode: if dir { mode | DMDIR } else { mode },
            atime: mtime,
            mtime,
            length: if dir { 0 } else { meta.len() as i64 },
            name: aux.name.as_bytes().to_vec(),
            uid: b"glenda".to_vec(),
            gid: b"glenda".to_vec(),
            ..Stat::default()
        })
    }
}

impl Handler for HostFs {
    type Aux = Aux;

    fn name(&self) -> &str {
        "srvfs"
    }

    fn attach(&mut self, fid: &mut Fid<Aux>, _uname: &[u8], aname: &[u8]) -> Result<Qid> {
        let aname = String::from_utf8_lossy(aname);
        let path = self
            .resolve(Path::new(aname.trim_matches('/')))
            .ok_or("srvfs: bad attach name")?;
        let aux = self.aux_for(path);
        let qid = Self::stat_of(&aux)?.qid;
        fid.aux = Some(aux);
        Ok(qid)
    }

    fn clone(&mut self, from: &Fid<Aux>, to: &mut Fid<Aux>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<Aux>, name: &[u8]) -> Result<Qid> {
        let aux = fid.aux.clone().ok_or("srvfs: no aux")?;
        let name = String::from_utf8_lossy(name);
        if name == ".." || name.contains('/') {
            return Err("srvfs: bad name".into());
        }
        let next = self.aux_for(aux.path.join(&*name));
        let qid = Self::stat_of(&next)?.qid;
        fid.aux = Some(next);
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<Aux>, mode: u8) -> Result<(Qid, u32)> {
        let aux = fid.aux.as_ref().ok_or("srvfs: no aux")?;
        let stat = Self::stat_of(aux)?;
        if stat.qid.is_dir() && mode & 3 != 0 {
            return Err("srvfs: is a directory".into());
        }
        Ok((stat.qid, 0))
    }

    fn create(&mut self, fid: &mut Fid<Aux>, name: &[u8], perm: u32, _mode: u8) -> Result<(Qid, u32)> {
        let parent = fid.aux.clone().ok_or("srvfs: no aux")?;
        let name = String::from_utf8_lossy(name);
        if name.contains('/') || name == ".." {
            return Err("srvfs: bad name".into());
        }
        let path = parent.path.join(&*name);
        if perm & DMDIR != 0 {
            std::fs::create_dir(&path)
                .map_err(|error| format!("srvfs: {}: {error}", path.display()))?;
        } else {
            File::create(&path).map_err(|error| format!("srvfs: {}: {error}", path.display()))?;
        }
        let aux = self.aux_for(path);
        let qid = Self::stat_of(&aux)?.qid;
        fid.aux = Some(aux);
        Ok((qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<Aux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let aux = fid.aux.clone().ok_or("srvfs: no aux")?;
        let meta = std::fs::symlink_metadata(&aux.path)
            .map_err(|error| format!("srvfs: {}: {error}", aux.path.display()))?;
        if meta.is_dir() {
            let mut listing = Vec::new();
            for entry in std::fs::read_dir(&aux.path)
                .map_err(|error| format!("srvfs: {}: {error}", aux.path.display()))?
            {
                let entry = entry.map_err(|error| format!("srvfs: {error}"))?;
                let child = self.aux_for(entry.path());
                if let Ok(stat) = Self::stat_of(&child)
                    && let Some(bytes) = stat.to_vec()
                {
                    listing.extend_from_slice(&bytes);
                }
            }
            let offset = usize::try_from(offset).map_err(|_| "srvfs: bad offset".to_string())?;
            if offset >= listing.len() {
                return Ok(0);
            }
            let n = buf.len().min(listing.len() - offset);
            buf[..n].copy_from_slice(&listing[offset..offset + n]);
            return Ok(n);
        }
        let mut file =
            File::open(&aux.path).map_err(|error| format!("srvfs: {}: {error}", aux.path.display()))?;
        file.seek(SeekFrom::Start(offset as u64))
            .map_err(|error| format!("srvfs: {}: {error}", aux.path.display()))?;
        file.read(buf).map_err(|error| format!("srvfs: {error}"))
    }

    fn write(&mut self, fid: &mut Fid<Aux>, offset: i64, data: &[u8]) -> Result<u32> {
        let aux = fid.aux.clone().ok_or("srvfs: no aux")?;
        let mut file = OpenOptions::new()
            .write(true)
            .open(&aux.path)
            .map_err(|error| format!("srvfs: {}: {error}", aux.path.display()))?;
        file.seek(SeekFrom::Start(offset as u64))
            .map_err(|error| format!("srvfs: {}: {error}", aux.path.display()))?;
        file.write_all(data).map_err(|error| format!("srvfs: {error}"))?;
        Ok(data.len() as u32)
    }

    fn remove(&mut self, fid: &mut Fid<Aux>) -> Result<()> {
        let aux = fid.aux.clone().ok_or("srvfs: no aux")?;
        let meta = std::fs::symlink_metadata(&aux.path)
            .map_err(|error| format!("srvfs: {}: {error}", aux.path.display()))?;
        if meta.is_dir() {
            std::fs::remove_dir(&aux.path)
        } else {
            std::fs::remove_file(&aux.path)
        }
        .map_err(|error| format!("srvfs: {}: {error}", aux.path.display()))
    }

    fn stat(&mut self, fid: &Fid<Aux>) -> Result<Stat> {
        let aux = fid.aux.as_ref().ok_or("srvfs: no aux")?;
        Self::stat_of(aux)
    }
}
