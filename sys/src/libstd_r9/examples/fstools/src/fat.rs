//! FAT12/16/32 through `fatfs`: the formatter, a path-addressed file
//! system, and `dossrv`'s 9P handler.
//!
//! `fatfs` owns the cluster chains, directory entries and long names; this
//! module keeps the Plan 9 surface — a sector count for `format`, paths for
//! reads and writes, and one `DirEntry` per name.

use std::cell::RefCell;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::rc::Rc;

use fatfs::{FatType, FileSystem, FormatVolumeOptions, FsOptions};
use r9_9p::{DMDIR, Fid, Handler, Qid, Result, Stat};

const BPS: usize = 512;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FatKind {
    Fat12,
    Fat16,
    Fat32,
}

impl FatKind {
    fn from_fatfs(kind: FatType) -> FatKind {
        match kind {
            FatType::Fat12 => FatKind::Fat12,
            FatType::Fat16 => FatKind::Fat16,
            FatType::Fat32 => FatKind::Fat32,
        }
    }

    fn to_fatfs(self) -> FatType {
        match self {
            FatKind::Fat12 => FatType::Fat12,
            FatKind::Fat16 => FatType::Fat16,
            FatKind::Fat32 => FatType::Fat32,
        }
    }
}

/// Format a zeroed image of `sectors` 512-byte sectors.
pub fn format(kind: FatKind, sectors: u64) -> Result<Vec<u8>, String> {
    if sectors < 64 {
        return Err("dossrv: image is too small".into());
    }
    let total = u32::try_from(sectors).map_err(|_| "dossrv: image is too large")?;
    let bytes = usize::try_from(sectors * BPS as u64).map_err(|_| "dossrv: image is too large")?;
    let mut disk = io::Cursor::new(vec![0u8; bytes]);
    let options = FormatVolumeOptions::new()
        .bytes_per_sector(BPS as u16)
        .total_sectors(total)
        .fat_type(kind.to_fatfs())
        .fats(2)
        .max_root_dir_entries(512)
        .volume_id(0x1234_5678)
        .volume_label(*b"R9         ");
    fatfs::format_volume(&mut disk, options).map_err(|error| format!("dossrv: {error}"))?;
    Ok(disk.into_inner())
}

/// The disk `fatfs` reads and writes: the caller's image plus a cursor.
struct Disk {
    data: Rc<RefCell<Vec<u8>>>,
    pos: u64,
}

impl Disk {
    fn offset(pos: u64) -> io::Result<usize> {
        usize::try_from(pos)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "offset out of range"))
    }
}

impl Read for Disk {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let data = self.data.borrow();
        let at = Self::offset(self.pos)?;
        if at >= data.len() {
            return Ok(0);
        }
        let n = buf.len().min(data.len() - at);
        buf[..n].copy_from_slice(&data[at..at + n]);
        drop(data);
        self.pos += n as u64;
        Ok(n)
    }
}

impl Write for Disk {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let at = Self::offset(self.pos)?;
        let end = at
            .checked_add(buf.len())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "offset out of range"))?;
        let mut data = self.data.borrow_mut();
        if end > data.len() {
            data.resize(end, 0);
        }
        data[at..end].copy_from_slice(buf);
        drop(data);
        self.pos = end as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for Disk {
    fn seek(&mut self, pos: SeekFrom) -> io::Result<u64> {
        if let SeekFrom::Start(offset) = pos {
            self.pos = offset;
            return Ok(offset);
        }
        let base = match pos {
            SeekFrom::End(_) => self.data.borrow().len() as i128,
            SeekFrom::Current(_) => i128::from(self.pos),
            SeekFrom::Start(_) => unreachable!(),
        };
        let delta = match pos {
            SeekFrom::End(delta) | SeekFrom::Current(delta) => i128::from(delta),
            SeekFrom::Start(_) => unreachable!(),
        };
        let next = base + delta;
        if next < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "negative offset"));
        }
        self.pos = u64::try_from(next)
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "offset out of range"))?;
        Ok(self.pos)
    }
}

/// One directory entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    /// Its path from the root, `/`-separated.
    pub path: String,
    pub attr: u8,
    pub size: u32,
}

impl DirEntry {
    pub fn is_dir(&self) -> bool {
        self.attr & 0x10 != 0
    }
}

/// The fixed DOS timestamp new entries get, so images are reproducible.
#[derive(Debug)]
struct FixedTime;

impl fatfs::TimeProvider for FixedTime {
    fn get_current_date(&self) -> fatfs::Date {
        fatfs::Date { year: 2026, month: 1, day: 1 }
    }

    fn get_current_date_time(&self) -> fatfs::DateTime {
        fatfs::DateTime {
            date: self.get_current_date(),
            time: fatfs::Time { hour: 0, min: 0, sec: 0, millis: 0 },
        }
    }
}

static FIXED_TIME: FixedTime = FixedTime;

/// An opened FAT image.
pub struct FatFs {
    fs: FileSystem<Disk>,
    kind: FatKind,
    image: Rc<RefCell<Vec<u8>>>,
}

/// The root directory's path.
pub const ROOT: &str = "";

impl FatFs {
    pub fn open(data: Vec<u8>) -> Result<FatFs, String> {
        let image = Rc::new(RefCell::new(data));
        let disk = Disk { data: Rc::clone(&image), pos: 0 };
        let fs = FileSystem::new(disk, FsOptions::new().time_provider(&FIXED_TIME))
            .map_err(|error| format!("dossrv: {error}"))?;
        let kind = FatKind::from_fatfs(fs.fat_type());
        Ok(FatFs { fs, kind, image })
    }

    pub fn kind(&self) -> FatKind {
        self.kind
    }

    fn open_dir(&self, path: &str) -> Result<fatfs::Dir<'_, Disk>, String> {
        let root = self.fs.root_dir();
        if path.is_empty() {
            return Ok(root);
        }
        root.open_dir(path).map_err(|error| format!("dossrv: {path}: {error}"))
    }

    /// The entries of a directory (`ROOT` or a path).
    pub fn read_dir(&self, path: &str) -> Result<Vec<DirEntry>, String> {
        let dir = self.open_dir(path)?;
        let mut out = Vec::new();
        for entry in dir.iter() {
            let entry = entry.map_err(|error| format!("dossrv: {path}: {error}"))?;
            let name = entry.file_name();
            if name == "." || name == ".." {
                continue;
            }
            let attr = entry.attributes().bits();
            let size = entry.len().min(u64::from(u32::MAX)) as u32;
            let child = if path.is_empty() { name.clone() } else { format!("{path}/{name}") };
            out.push(DirEntry { name, path: child, attr, size });
        }
        Ok(out)
    }

    fn find(&self, dir: &str, name: &str) -> Result<Option<DirEntry>, String> {
        Ok(self
            .read_dir(dir)?
            .into_iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(name)))
    }

    /// Create a file or directory in `dir`; answer its entry.
    pub fn create(&mut self, dir: &str, name: &str, is_dir: bool) -> Result<DirEntry, String> {
        if self.find(dir, name)?.is_some() {
            return Err(format!("dossrv: {name} already exists"));
        }
        {
            let parent = self.open_dir(dir)?;
            if is_dir {
                parent.create_dir(name).map_err(|error| format!("dossrv: {name}: {error}"))?;
            } else {
                parent.create_file(name).map_err(|error| format!("dossrv: {name}: {error}"))?;
            }
        }
        self.find(dir, name)?.ok_or_else(|| format!("dossrv: lost new {name}"))
    }

    fn read_path(&self, path: &str) -> Result<Vec<u8>, String> {
        let mut file = self
            .fs
            .root_dir()
            .open_file(path)
            .map_err(|error| format!("dossrv: {path}: {error}"))?;
        let mut data = Vec::new();
        file.read_to_end(&mut data).map_err(|error| format!("dossrv: {path}: {error}"))?;
        Ok(data)
    }

    pub fn read_file(&self, entry: &DirEntry) -> Result<Vec<u8>, String> {
        if entry.is_dir() {
            return Err("dossrv: is a directory".into());
        }
        self.read_path(&entry.path)
    }

    fn write_path(&mut self, path: &str, data: &[u8]) -> Result<(), String> {
        let (dir, name) = split_path(path);
        let parent = self.open_dir(dir)?;
        let mut file = match parent.open_file(name) {
            Ok(file) => file,
            Err(_) => parent.create_file(name).map_err(|error| format!("dossrv: {path}: {error}"))?,
        };
        file.truncate().map_err(|error| format!("dossrv: {path}: {error}"))?;
        file.write_all(data).map_err(|error| format!("dossrv: {path}: {error}"))?;
        Ok(())
    }

    pub fn write_file(&mut self, dir: &str, name: &str, data: &[u8]) -> Result<(), String> {
        if self.find(dir, name)?.is_some_and(|entry| entry.is_dir()) {
            return Err("dossrv: is a directory".into());
        }
        let path = if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") };
        self.write_path(&path, data)
    }

    fn remove_path(&mut self, path: &str) -> Result<(), String> {
        self.fs.root_dir().remove(path).map_err(|error| format!("dossrv: {path}: {error}"))
    }

    /// Remove a file or directory (a directory must be empty).
    pub fn remove(&mut self, dir: &str, name: &str) -> Result<(), String> {
        if self.find(dir, name)?.is_none() {
            return Err(format!("dossrv: no {name}"));
        }
        let path = if dir.is_empty() { name.to_string() } else { format!("{dir}/{name}") };
        self.remove_path(&path)
    }

    pub fn into_image(self) -> Vec<u8> {
        let _ = self.fs.unmount();
        self.image.borrow().clone()
    }
}

fn split_path(path: &str) -> (&str, &str) {
    match path.rsplit_once('/') {
        Some((dir, name)) => (dir, name),
        None => ("", path),
    }
}

/// The 9P handler: `dossrv`.
pub struct DosFs {
    fs: FatFs,
}

#[derive(Clone, Debug)]
pub struct DosAux {
    path: String,
    name: String,
    is_dir: bool,
    size: u32,
}

impl DosAux {
    fn root() -> DosAux {
        DosAux { path: ROOT.to_string(), name: "/".into(), is_dir: true, size: 0 }
    }

    fn child(entry: &DirEntry) -> DosAux {
        DosAux {
            path: entry.path.clone(),
            name: entry.name.clone(),
            is_dir: entry.is_dir(),
            size: entry.size,
        }
    }
}

impl DosFs {
    pub fn new(fs: FatFs) -> DosFs {
        DosFs { fs }
    }

    pub fn into_fs(self) -> FatFs {
        self.fs
    }

    fn qid(aux: &DosAux) -> Qid {
        let path = if aux.path.is_empty() { 1 } else { fnv(aux.path.as_bytes()) };
        Qid::new(if aux.is_dir { Qid::QTDIR } else { Qid::QTFILE }, 0, path)
    }

    fn stat_of(aux: &DosAux) -> Stat {
        Stat {
            qid: Self::qid(aux),
            mode: if aux.is_dir { 0o755 | DMDIR } else { 0o644 },
            length: i64::from(aux.size),
            name: aux.name.as_bytes().to_vec(),
            uid: b"dossrv".to_vec(),
            gid: b"dossrv".to_vec(),
            ..Stat::default()
        }
    }

    fn listing(&self, aux: &DosAux) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        for entry in self.fs.read_dir(&aux.path)? {
            let child = DosAux::child(&entry);
            if let Some(bytes) = Self::stat_of(&child).to_vec() {
                out.extend_from_slice(&bytes);
            }
        }
        Ok(out)
    }
}

fn fnv(bytes: &[u8]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &byte in bytes {
        hash = (hash ^ u64::from(byte)).wrapping_mul(0x100_0000_01b3);
    }
    hash
}

impl Handler for DosFs {
    type Aux = DosAux;

    fn name(&self) -> &str {
        "dossrv"
    }

    fn attach(&mut self, fid: &mut Fid<DosAux>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        let aux = DosAux::root();
        let qid = Self::qid(&aux);
        fid.aux = Some(aux);
        Ok(qid)
    }

    fn clone(&mut self, from: &Fid<DosAux>, to: &mut Fid<DosAux>) -> Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<DosAux>, name: &[u8]) -> Result<Qid> {
        let aux = fid.aux.clone().ok_or("dossrv: no aux")?;
        if !aux.is_dir {
            return Err("dossrv: not a directory".into());
        }
        let name = String::from_utf8_lossy(name);
        let entry = self
            .fs
            .find(&aux.path, &name)?
            .ok_or_else(|| format!("dossrv: no such file: {name}"))?;
        let next = DosAux::child(&entry);
        let qid = Self::qid(&next);
        fid.aux = Some(next);
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<DosAux>, mode: u8) -> Result<(Qid, u32)> {
        let aux = fid.aux.clone().ok_or("dossrv: no aux")?;
        if aux.is_dir && mode & 3 != 0 {
            return Err("dossrv: is a directory".into());
        }
        Ok((Self::qid(&aux), 0))
    }

    fn create(&mut self, fid: &mut Fid<DosAux>, name: &[u8], perm: u32, _mode: u8) -> Result<(Qid, u32)> {
        let aux = fid.aux.clone().ok_or("dossrv: no aux")?;
        let name = String::from_utf8_lossy(name);
        let entry = self.fs.create(&aux.path, &name, perm & DMDIR != 0)?;
        let next = DosAux::child(&entry);
        let qid = Self::qid(&next);
        fid.aux = Some(next);
        Ok((qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<DosAux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let aux = fid.aux.clone().ok_or("dossrv: no aux")?;
        let bytes = if aux.is_dir { self.listing(&aux)? } else { self.fs.read_path(&aux.path)? };
        let offset = usize::try_from(offset).map_err(|_| "dossrv: bad offset".to_string())?;
        if offset >= bytes.len() {
            return Ok(0);
        }
        let n = buf.len().min(bytes.len() - offset);
        buf[..n].copy_from_slice(&bytes[offset..offset + n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<DosAux>, offset: i64, data: &[u8]) -> Result<u32> {
        let mut aux = fid.aux.clone().ok_or("dossrv: no aux")?;
        if aux.is_dir {
            return Err("dossrv: is a directory".into());
        }
        let mut bytes = self.fs.read_path(&aux.path)?;
        let offset = usize::try_from(offset).map_err(|_| "dossrv: bad offset".to_string())?;
        if offset > bytes.len() {
            bytes.resize(offset, 0);
        }
        if offset + data.len() > bytes.len() {
            bytes.resize(offset + data.len(), 0);
        }
        bytes[offset..offset + data.len()].copy_from_slice(data);
        self.fs.write_path(&aux.path, &bytes)?;
        aux.size = bytes.len() as u32;
        fid.aux = Some(aux);
        Ok(data.len() as u32)
    }

    fn remove(&mut self, fid: &mut Fid<DosAux>) -> Result<()> {
        let aux = fid.aux.clone().ok_or("dossrv: no aux")?;
        if aux.path.is_empty() {
            return Err("dossrv: remove on the root".into());
        }
        self.fs.remove_path(&aux.path)
    }

    fn stat(&mut self, fid: &Fid<DosAux>) -> Result<Stat> {
        let aux = fid.aux.as_ref().ok_or("dossrv: no aux")?;
        Ok(Self::stat_of(aux))
    }
}
