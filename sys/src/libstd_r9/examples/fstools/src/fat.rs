//! FAT12/16/32 — formatter and read/write file system, and `dossrv`'s 9P
//! handler, on the pure-Rust `fatfs` crate.
//!
//! `fatfs` supplies formatting, long names, cluster chains and the FAT
//! mirror; this module keeps the in-memory image and adapts the tree to
//! `r9-9p`.

use std::cell::RefCell;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::rc::Rc;

use fatfs::{FileSystem, FormatVolumeOptions, FsOptions, TimeProvider};
use r9_9p::{DMDIR, Fid, Handler, Qid, Result, Stat};

const BPS: u64 = 512;

/// The FAT flavour a volume uses.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FatKind {
    Fat12,
    Fat16,
    Fat32,
}

impl FatKind {
    fn label(self) -> [u8; 11] {
        match self {
            FatKind::Fat12 => *b"R9FAT12    ",
            FatKind::Fat16 => *b"R9FAT16    ",
            FatKind::Fat32 => *b"R9FAT32    ",
        }
    }

    fn of(fat_type: fatfs::FatType) -> FatKind {
        match fat_type {
            fatfs::FatType::Fat12 => FatKind::Fat12,
            fatfs::FatType::Fat16 => FatKind::Fat16,
            fatfs::FatType::Fat32 => FatKind::Fat32,
        }
    }

    fn fat_type(self) -> fatfs::FatType {
        match self {
            FatKind::Fat12 => fatfs::FatType::Fat12,
            FatKind::Fat16 => fatfs::FatType::Fat16,
            FatKind::Fat32 => fatfs::FatType::Fat32,
        }
    }
}

/// Format a zeroed image of `sectors` 512-byte sectors.
pub fn format(kind: FatKind, sectors: u64) -> Result<Vec<u8>, String> {
    if sectors < 64 || sectors > u64::from(u32::MAX) {
        return Err("dossrv: image is too small".into());
    }
    let size = usize::try_from(sectors * BPS).map_err(|_| "dossrv: image is too large")?;
    let mut image = vec![0u8; size];
    let options = FormatVolumeOptions::new()
        .bytes_per_sector(BPS as u16)
        .bytes_per_cluster(BPS as u32)
        .total_sectors(sectors as u32)
        .fat_type(kind.fat_type())
        .max_root_dir_entries(512)
        .volume_label(kind.label());
    fatfs::format_volume(io::Cursor::new(&mut image), options)
        .map_err(|error| format!("dossrv: format: {error}"))?;
    Ok(image)
}

/// One directory entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirEntry {
    pub name: String,
    pub short: [u8; 11],
    pub attr: u8,
    pub cluster: u32,
    pub size: u32,
}

impl DirEntry {
    pub fn is_dir(&self) -> bool {
        self.attr & 0x10 != 0
    }
}

pub const ROOT: u32 = 0;

/// A shared in-memory block device: `fatfs` owns one handle, the image
/// accessors another.
struct MemDisk {
    data: Rc<RefCell<Vec<u8>>>,
    pos: usize,
}

impl MemDisk {
    fn new(data: Rc<RefCell<Vec<u8>>>) -> MemDisk {
        MemDisk { data, pos: 0 }
    }
}

impl Read for MemDisk {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let data = self.data.borrow();
        if self.pos >= data.len() {
            return Ok(0);
        }
        let count = buf.len().min(data.len() - self.pos);
        buf[..count].copy_from_slice(&data[self.pos..self.pos + count]);
        self.pos += count;
        Ok(count)
    }
}

impl Write for MemDisk {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut data = self.data.borrow_mut();
        if self.pos > data.len() {
            data.resize(self.pos, 0);
        }
        let end = self.pos + buf.len();
        if end > data.len() {
            data.resize(end, 0);
        }
        data[self.pos..end].copy_from_slice(buf);
        self.pos = end;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl Seek for MemDisk {
    fn seek(&mut self, position: SeekFrom) -> io::Result<u64> {
        let len = self.data.borrow().len() as i64;
        let next = match position {
            SeekFrom::Start(offset) => offset as i64,
            SeekFrom::End(offset) => len + offset,
            SeekFrom::Current(offset) => self.pos as i64 + offset,
        };
        if next < 0 {
            return Err(io::Error::new(io::ErrorKind::InvalidInput, "negative seek"));
        }
        self.pos = next as usize;
        Ok(self.pos as u64)
    }
}

#[derive(Debug)]
struct FixedTime;

impl TimeProvider for FixedTime {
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
    disk: Rc<RefCell<Vec<u8>>>,
    fs: FileSystem<MemDisk>,
    kind: FatKind,
    dirs: RefCell<Vec<String>>,
    snapshot: Vec<u8>,
}

impl FatFs {
    pub fn open(data: Vec<u8>) -> Result<FatFs, String> {
        let disk = Rc::new(RefCell::new(data));
        let fs = FileSystem::new(
            MemDisk::new(Rc::clone(&disk)),
            FsOptions::new().time_provider(&FIXED_TIME),
        )
        .map_err(|error| format!("dossrv: {error}"))?;
        let kind = FatKind::of(fs.fat_type());
        let snapshot = disk.borrow().clone();
        Ok(FatFs { disk, fs, kind, dirs: RefCell::new(vec![String::new()]), snapshot })
    }

    pub fn kind(&self) -> FatKind {
        self.kind
    }

    pub fn root(&self) -> u32 {
        ROOT
    }

    /// The image's bytes.
    pub fn image(&self) -> &[u8] {
        &self.snapshot
    }

    pub fn into_image(self) -> Vec<u8> {
        let FatFs { fs, disk, .. } = self;
        drop(fs);
        match Rc::try_unwrap(disk) {
            Ok(cell) => cell.into_inner(),
            Err(shared) => shared.borrow().clone(),
        }
    }

    fn refresh(&mut self) {
        self.snapshot = self.disk.borrow().clone();
    }

    fn path_of(&self, id: u32) -> Result<String, String> {
        self.dirs
            .borrow()
            .get(id as usize)
            .cloned()
            .ok_or_else(|| format!("dossrv: bad directory id {id}"))
    }

    fn intern(&self, path: &str) -> u32 {
        let mut dirs = self.dirs.borrow_mut();
        if let Some(index) = dirs.iter().position(|entry| entry == path) {
            return index as u32;
        }
        dirs.push(path.to_string());
        (dirs.len() - 1) as u32
    }

    fn child_path(&self, dir: u32, name: &str) -> Result<String, String> {
        if name.is_empty()
            || name.contains('/')
            || name.contains('\\')
            || name == "."
            || name == ".."
        {
            return Err(format!("dossrv: bad name {name}"));
        }
        let parent = self.path_of(dir)?;
        Ok(if parent.is_empty() { name.to_string() } else { format!("{parent}/{name}") })
    }

    /// The entries of a directory (`ROOT` or a directory id).
    pub fn read_dir(&self, dir: u32) -> Result<Vec<DirEntry>, String> {
        let path = self.path_of(dir)?;
        let root = self.fs.root_dir();
        let listing = if path.is_empty() {
            root
        } else {
            root.open_dir(&path).map_err(|error| format!("dossrv: {path}: {error}"))?
        };
        let mut out = Vec::new();
        for entry in listing.iter() {
            let entry = entry.map_err(|error| format!("dossrv: {path}: {error}"))?;
            let long = entry.file_name();
            let short_name = entry.short_file_name();
            let name = if long.eq_ignore_ascii_case(&short_name) { short_name } else { long };
            if name.is_empty() || name == "." || name == ".." {
                continue;
            }
            let child = if path.is_empty() { name.clone() } else { format!("{path}/{name}") };
            let mut short = [b' '; 11];
            let bytes = entry.short_file_name_as_bytes();
            let count = bytes.len().min(short.len());
            short[..count].copy_from_slice(&bytes[..count]);
            out.push(DirEntry {
                name,
                short,
                attr: entry.attributes().bits(),
                cluster: self.intern(&child),
                size: entry.len().min(u64::from(u32::MAX)) as u32,
            });
        }
        Ok(out)
    }

    fn find(&self, dir: u32, name: &str) -> Result<Option<DirEntry>, String> {
        Ok(self.read_dir(dir)?.into_iter().find(|entry| entry.name.eq_ignore_ascii_case(name)))
    }

    /// Create a file or directory in `dir`; answer its entry.
    pub fn create(&mut self, dir: u32, name: &str, is_dir: bool) -> Result<DirEntry, String> {
        if self.find(dir, name)?.is_some() {
            return Err(format!("dossrv: {name} already exists"));
        }
        let path = self.child_path(dir, name)?;
        {
            let root = self.fs.root_dir();
            if is_dir {
                root.create_dir(&path).map_err(|error| format!("dossrv: {path}: {error}"))?;
            } else {
                root.create_file(&path).map_err(|error| format!("dossrv: {path}: {error}"))?;
            }
        }
        let entry = self.find(dir, name)?.ok_or_else(|| format!("dossrv: lost new {name}"))?;
        self.refresh();
        Ok(entry)
    }

    pub fn read_file(&self, entry: &DirEntry) -> Result<Vec<u8>, String> {
        if entry.is_dir() {
            return Err("dossrv: is a directory".into());
        }
        let path = self.path_of(entry.cluster)?;
        let mut file = self
            .fs
            .root_dir()
            .open_file(&path)
            .map_err(|error| format!("dossrv: {path}: {error}"))?;
        let mut out = Vec::new();
        file.read_to_end(&mut out).map_err(|error| format!("dossrv: {path}: {error}"))?;
        Ok(out)
    }

    pub fn write_file(&mut self, dir: u32, name: &str, data: &[u8]) -> Result<(), String> {
        if self.find(dir, name)?.is_some_and(|entry| entry.is_dir()) {
            return Err("dossrv: is a directory".into());
        }
        if data.len() > u32::MAX as usize {
            return Err("dossrv: file is too large".into());
        }
        let path = self.child_path(dir, name)?;
        {
            let root = self.fs.root_dir();
            let mut file = match root.open_file(&path) {
                Ok(file) => file,
                Err(_) => {
                    root.create_file(&path).map_err(|error| format!("dossrv: {path}: {error}"))?
                }
            };
            file.truncate().map_err(|error| format!("dossrv: {path}: {error}"))?;
            file.write_all(data).map_err(|error| format!("dossrv: {path}: {error}"))?;
        }
        self.refresh();
        Ok(())
    }

    /// Remove a file or directory (a directory must be empty).
    pub fn remove(&mut self, dir: u32, name: &str) -> Result<(), String> {
        let path = self.child_path(dir, name)?;
        self.fs.root_dir().remove(&path).map_err(|error| format!("dossrv: {path}: {error}"))?;
        self.refresh();
        Ok(())
    }
}

/// The 9P handler: `dossrv`.
pub struct DosFs {
    fs: FatFs,
}

#[derive(Clone, Debug)]
pub struct DosAux {
    dir: u32,
    entry: Option<DirEntry>,
}

impl DosFs {
    pub fn new(fs: FatFs) -> DosFs {
        DosFs { fs }
    }

    pub fn into_fs(self) -> FatFs {
        self.fs
    }

    fn qid(aux: &DosAux) -> Qid {
        let dir = aux.entry.as_ref().is_none_or(|entry| entry.is_dir());
        let path = match &aux.entry {
            None => 1,
            Some(entry) => {
                let mut hash = 0xcbf2_9ce4_8422_2325u64;
                if aux.dir != ROOT {
                    hash ^= u64::from(aux.dir);
                }
                for &b in &entry.short {
                    hash = (hash ^ u64::from(b)).wrapping_mul(0x100_0000_01b3);
                }
                hash
            }
        };
        Qid::new(if dir { Qid::QTDIR } else { Qid::QTFILE }, 0, path)
    }

    fn stat_of(&self, aux: &DosAux) -> Stat {
        let (name, mode, length) = match &aux.entry {
            None => ("/", 0o755 | DMDIR, 0),
            Some(entry) if entry.is_dir() => (entry.name.as_str(), 0o755 | DMDIR, 0),
            Some(entry) => (entry.name.as_str(), 0o644, i64::from(entry.size)),
        };
        Stat {
            qid: Self::qid(aux),
            mode,
            length,
            name: name.as_bytes().to_vec(),
            uid: b"dossrv".to_vec(),
            gid: b"dossrv".to_vec(),
            ..Stat::default()
        }
    }

    fn listing(&self, aux: &DosAux) -> Result<Vec<u8>> {
        let dir = Self::dir_cluster(aux);
        let mut out = Vec::new();
        for entry in self.fs.read_dir(dir)? {
            let child = DosAux { dir, entry: Some(entry) };
            if let Some(bytes) = self.stat_of(&child).to_vec() {
                out.extend_from_slice(&bytes);
            }
        }
        Ok(out)
    }

    fn dir_cluster(aux: &DosAux) -> u32 {
        aux.entry.as_ref().map(|entry| entry.cluster).unwrap_or(ROOT)
    }
}

impl Handler for DosFs {
    type Aux = DosAux;

    fn name(&self) -> &str {
        "dossrv"
    }

    fn attach(&mut self, fid: &mut Fid<DosAux>, _uname: &[u8], _aname: &[u8]) -> Result<Qid> {
        let aux = DosAux { dir: ROOT, entry: None };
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
        let dir = Self::dir_cluster(&aux);
        let name = String::from_utf8_lossy(name);
        let entry =
            self.fs.find(dir, &name)?.ok_or_else(|| format!("dossrv: no such file: {name}"))?;
        let next = DosAux { dir, entry: Some(entry) };
        let qid = Self::qid(&next);
        fid.aux = Some(next);
        Ok(qid)
    }

    fn open(&mut self, fid: &mut Fid<DosAux>, mode: u8) -> Result<(Qid, u32)> {
        let aux = fid.aux.clone().ok_or("dossrv: no aux")?;
        if aux.entry.as_ref().is_some_and(|entry| entry.is_dir()) && mode & 3 != 0 {
            return Err("dossrv: is a directory".into());
        }
        Ok((Self::qid(&aux), 0))
    }

    fn create(
        &mut self,
        fid: &mut Fid<DosAux>,
        name: &[u8],
        perm: u32,
        _mode: u8,
    ) -> Result<(Qid, u32)> {
        let aux = fid.aux.clone().ok_or("dossrv: no aux")?;
        let dir = Self::dir_cluster(&aux);
        let name = String::from_utf8_lossy(name);
        let entry = self.fs.create(dir, &name, perm & DMDIR != 0)?;
        let next = DosAux { dir, entry: Some(entry) };
        let qid = Self::qid(&next);
        fid.aux = Some(next);
        Ok((qid, 0))
    }

    fn read(&mut self, fid: &mut Fid<DosAux>, offset: i64, buf: &mut [u8]) -> Result<usize> {
        let aux = fid.aux.clone().ok_or("dossrv: no aux")?;
        let bytes = match &aux.entry {
            None => self.listing(&aux)?,
            Some(entry) if entry.is_dir() => self.listing(&aux)?,
            Some(entry) => self.fs.read_file(entry)?,
        };
        let offset = usize::try_from(offset).map_err(|_| "dossrv: bad offset".to_string())?;
        if offset >= bytes.len() {
            return Ok(0);
        }
        let n = buf.len().min(bytes.len() - offset);
        buf[..n].copy_from_slice(&bytes[offset..offset + n]);
        Ok(n)
    }

    fn write(&mut self, fid: &mut Fid<DosAux>, offset: i64, data: &[u8]) -> Result<u32> {
        let aux = fid.aux.clone().ok_or("dossrv: no aux")?;
        let entry = aux.entry.clone().ok_or("dossrv: write on the root")?;
        if entry.is_dir() {
            return Err("dossrv: is a directory".into());
        }
        let mut bytes = self.fs.read_file(&entry)?;
        let offset = usize::try_from(offset).map_err(|_| "dossrv: bad offset".to_string())?;
        if offset > bytes.len() {
            bytes.resize(offset, 0);
        }
        if offset + data.len() > bytes.len() {
            bytes.resize(offset + data.len(), 0);
        }
        bytes[offset..offset + data.len()].copy_from_slice(data);
        self.fs.write_file(aux.dir, &entry.name, &bytes)?;
        if let Some(updated) = self.fs.find(aux.dir, &entry.name)? {
            fid.aux = Some(DosAux { dir: aux.dir, entry: Some(updated) });
        }
        Ok(data.len() as u32)
    }

    fn remove(&mut self, fid: &mut Fid<DosAux>) -> Result<()> {
        let aux = fid.aux.clone().ok_or("dossrv: no aux")?;
        let entry = aux.entry.ok_or("dossrv: remove on the root")?;
        self.fs.remove(aux.dir, &entry.name)
    }

    fn stat(&mut self, fid: &Fid<DosAux>) -> Result<Stat> {
        let aux = fid.aux.as_ref().ok_or("dossrv: no aux")?;
        Ok(self.stat_of(aux))
    }
}
