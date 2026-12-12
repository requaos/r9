//! FAT12/16/32 — formatter and read/write file system, and `dossrv`'s 9P
//! handler.
//!
//! The formatter writes a boot sector, two FATs, the fixed root directory
//! of FAT12/16 (or the root cluster of FAT32) and an empty data region.
//! The file system reads long names and writes 8.3 names; directories are
//! cluster chains, files are cluster chains whose length is the directory
//! entry's size.

use r9_9p::{DMDIR, Fid, Handler, Qid, Result, Stat};

const BPS: usize = 512;
const FAT_EOC: u32 = 0x0fff_ffff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FatKind {
    Fat12,
    Fat16,
    Fat32,
}

impl FatKind {
    fn eoc_min(self) -> u32 {
        match self {
            FatKind::Fat12 => 0xff8,
            FatKind::Fat16 => 0xfff8,
            FatKind::Fat32 => 0x0fff_fff8,
        }
    }

    fn label(self) -> &'static [u8; 8] {
        match self {
            FatKind::Fat12 => b"FAT12   ",
            FatKind::Fat16 => b"FAT16   ",
            FatKind::Fat32 => b"FAT32   ",
        }
    }
}

/// Format a zeroed image of `sectors` 512-byte sectors.
pub fn format(kind: FatKind, sectors: u64) -> Result<Vec<u8>, String> {
    if sectors < 64 {
        return Err("dossrv: image is too small".into());
    }
    let spc = match kind {
        FatKind::Fat12 => 1,
        FatKind::Fat16 => 1,
        FatKind::Fat32 => 1,
    };
    let root_entries: usize = if kind == FatKind::Fat32 { 0 } else { 512 };
    let root_dir_sectors = (root_entries * 32).div_ceil(BPS);
    let mut spf = 1usize;
    let mut clusters;
    loop {
        let first_data = 1 + 2 * spf + root_dir_sectors;
        if first_data as u64 >= sectors {
            return Err("dossrv: image is too small for the FAT".into());
        }
        clusters = ((sectors as usize - first_data) / spc).max(1);
        let fat_bytes = match kind {
            FatKind::Fat12 => (clusters + 2) * 3 / 2 + 1,
            FatKind::Fat16 => (clusters + 2) * 2,
            FatKind::Fat32 => (clusters + 2) * 4,
        };
        let next = fat_bytes.div_ceil(BPS);
        if next == spf {
            break;
        }
        spf = next;
    }
    let mut image = vec![0u8; sectors as usize * BPS];
    let boot = &mut image[..BPS];
    boot[0..3].copy_from_slice(&[0xeb, 0x3c, 0x90]);
    boot[3..11].copy_from_slice(b"R9FAT   ");
    boot[11..13].copy_from_slice(&(BPS as u16).to_le_bytes());
    boot[13] = spc as u8;
    boot[14..16].copy_from_slice(&1u16.to_le_bytes());
    boot[16] = 2;
    boot[17..19].copy_from_slice(&(root_entries as u16).to_le_bytes());
    boot[19..21].copy_from_slice(&if sectors < 65_536 { sectors as u16 } else { 0 }.to_le_bytes());
    boot[21] = 0xf8;
    if kind == FatKind::Fat32 {
        boot[22..24].copy_from_slice(&0u16.to_le_bytes());
    } else {
        boot[22..24].copy_from_slice(&(spf as u16).to_le_bytes());
    }
    boot[24..26].copy_from_slice(&32u16.to_le_bytes());
    boot[26..28].copy_from_slice(&64u16.to_le_bytes());
    boot[28..32].copy_from_slice(&0u32.to_le_bytes());
    boot[32..36].copy_from_slice(&(sectors as u32).to_le_bytes());
    boot[36..40].copy_from_slice(&if kind == FatKind::Fat32 { spf as u32 } else { 0 }.to_le_bytes());
    boot[44..48].copy_from_slice(&2u32.to_le_bytes());
    boot[48..50].copy_from_slice(&1u16.to_le_bytes());
    boot[50..52].copy_from_slice(&6u16.to_le_bytes());
    boot[64] = 0x80;
    boot[66] = 0x29;
    boot[67..71].copy_from_slice(&0x1234_5678u32.to_le_bytes());
    boot[71..82].copy_from_slice(b"R9         ");
    boot[82..90].copy_from_slice(kind.label());
    boot[510] = 0x55;
    boot[511] = 0xaa;
    let fat_start = BPS;
    let root_start = fat_start + 2 * spf * BPS;
    let data_start = root_start + root_dir_sectors * BPS;
    let mut fat = vec![0u8; spf * BPS];
    set_fat_raw(&mut fat, kind, 0, match kind {
        FatKind::Fat12 => 0xff8,
        FatKind::Fat16 => 0xfff8,
        FatKind::Fat32 => 0x0fff_fff8,
    });
    set_fat_raw(&mut fat, kind, 1, match kind {
        FatKind::Fat12 => 0xfff,
        FatKind::Fat16 => 0xffff,
        FatKind::Fat32 => FAT_EOC,
    });
    if kind == FatKind::Fat32 {
        set_fat_raw(&mut fat, kind, 2, FAT_EOC);
    }
    image[fat_start..fat_start + fat.len()].copy_from_slice(&fat);
    image[fat_start + fat.len()..fat_start + 2 * fat.len()].copy_from_slice(&fat);
    let _ = data_start;
    Ok(image)
}

fn get_fat_raw(fat: &[u8], kind: FatKind, cluster: u32) -> u32 {
    match kind {
        FatKind::Fat12 => {
            let at = cluster as usize * 3 / 2;
            let word = u16::from_le_bytes([fat[at], fat[at + 1]]);
            if cluster & 1 == 0 { u32::from(word & 0x0fff) } else { u32::from(word >> 4) }
        }
        FatKind::Fat16 => {
            let at = cluster as usize * 2;
            u32::from(u16::from_le_bytes([fat[at], fat[at + 1]]))
        }
        FatKind::Fat32 => {
            let at = cluster as usize * 4;
            u32::from_le_bytes([fat[at], fat[at + 1], fat[at + 2], fat[at + 3]]) & 0x0fff_ffff
        }
    }
}

fn set_fat_raw(fat: &mut [u8], kind: FatKind, cluster: u32, value: u32) {
    match kind {
        FatKind::Fat12 => {
            let at = cluster as usize * 3 / 2;
            let word = u16::from_le_bytes([fat[at], fat[at + 1]]);
            let word = if cluster & 1 == 0 {
                (word & 0xf000) | (value as u16 & 0x0fff)
            } else {
                (word & 0x000f) | ((value as u16 & 0x0fff) << 4)
            };
            fat[at..at + 2].copy_from_slice(&word.to_le_bytes());
        }
        FatKind::Fat16 => {
            let at = cluster as usize * 2;
            fat[at..at + 2].copy_from_slice(&(value as u16).to_le_bytes());
        }
        FatKind::Fat32 => {
            let at = cluster as usize * 4;
            let old = u32::from_le_bytes([fat[at], fat[at + 1], fat[at + 2], fat[at + 3]]);
            let value = (old & 0xf000_0000) | (value & 0x0fff_ffff);
            fat[at..at + 4].copy_from_slice(&value.to_le_bytes());
        }
    }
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

/// An opened FAT image.
pub struct FatFs {
    data: Vec<u8>,
    kind: FatKind,
    spc: usize,
    reserved: usize,
    fats: usize,
    root_dir_sectors: usize,
    spf: usize,
    root_cluster: u32,
    total_sectors: usize,
}

pub const ROOT: u32 = 0;

impl FatFs {
    pub fn open(data: Vec<u8>) -> Result<FatFs, String> {
        if data.len() < 4096 || data[510] != 0x55 || data[511] != 0xaa {
            return Err("dossrv: no FAT boot sector".into());
        }
        let bps = usize::from(u16::from_le_bytes([data[11], data[12]]));
        if bps != BPS {
            return Err("dossrv: only 512-byte sectors".into());
        }
        let spc = usize::from(data[13]);
        let reserved = usize::from(u16::from_le_bytes([data[14], data[15]]));
        let fats = usize::from(data[16]);
        let root_entries = usize::from(u16::from_le_bytes([data[17], data[18]]));
        let total16 = u64::from(u16::from_le_bytes([data[19], data[20]]));
        let total = if total16 != 0 {
            total16
        } else {
            u64::from(u32::from_le_bytes([data[32], data[33], data[34], data[35]]))
        } as usize;
        let spf16 = usize::from(u16::from_le_bytes([data[22], data[23]]));
        let spf32 = u32::from_le_bytes([data[36], data[37], data[38], data[39]]) as usize;
        let kind = if spf16 == 0 {
            FatKind::Fat32
        } else {
            let root_dir_sectors = (root_entries * 32).div_ceil(BPS);
            let data_sectors = total.saturating_sub(reserved + fats * spf16 + root_dir_sectors);
            let clusters = data_sectors / spc;
            if clusters < 4085 {
                FatKind::Fat12
            } else {
                FatKind::Fat16
            }
        };
        let spf = if spf16 == 0 { spf32 } else { spf16 };
        if spf == 0 || total == 0 || data.len() < total * BPS {
            return Err("dossrv: bad geometry".into());
        }
        let root_cluster =
            u32::from_le_bytes([data[44], data[45], data[46], data[47]]);
        Ok(FatFs {
            data,
            kind,
            spc,
            reserved,
            fats,
            root_dir_sectors: (root_entries * 32).div_ceil(BPS),
            spf,
            root_cluster,
            total_sectors: total,
        })
    }

    pub fn kind(&self) -> FatKind {
        self.kind
    }

    fn fat_start(&self) -> usize {
        self.reserved * BPS
    }

    fn root_start(&self) -> usize {
        self.fat_start() + self.fats * self.spf * BPS
    }

    fn data_start(&self) -> usize {
        self.root_start() + self.root_dir_sectors * BPS
    }

    fn cluster_count(&self) -> u32 {
        ((self.total_sectors - self.data_start() / BPS) / self.spc) as u32
    }

    fn cluster_at(&self, cluster: u32) -> Result<usize, String> {
        if cluster < 2 || cluster > self.cluster_count() + 1 {
            return Err(format!("dossrv: cluster {cluster} out of range"));
        }
        Ok(self.data_start() + (cluster as usize - 2) * self.spc * BPS)
    }

    fn fat_get(&self, cluster: u32) -> u32 {
        get_fat_raw(&self.data[self.fat_start()..], self.kind, cluster)
    }

    fn fat_set(&mut self, cluster: u32, value: u32) -> Result<(), String> {
        let start = self.fat_start();
        for copy in 0..self.fats {
            let at = start + copy * self.spf * BPS;
            let end = at + self.spf * BPS;
            set_fat_raw(&mut self.data[at..end], self.kind, cluster, value);
        }
        Ok(())
    }

    fn chain(&self, first: u32) -> Result<Vec<u32>, String> {
        if first == 0 {
            return Ok(Vec::new());
        }
        let mut out = Vec::new();
        let mut cluster = first;
        let max = self.cluster_count() + 2;
        loop {
            if cluster < 2 || cluster > self.cluster_count() + 1 {
                break;
            }
            if out.len() as u32 > max {
                return Err("dossrv: cluster chain loops".into());
            }
            out.push(cluster);
            let next = self.fat_get(cluster);
            if next >= self.kind.eoc_min() {
                break;
            }
            cluster = next;
        }
        Ok(out)
    }

    fn alloc_cluster(&mut self) -> Result<u32, String> {
        let count = self.cluster_count();
        for cluster in 2..count + 2 {
            if self.fat_get(cluster) == 0 {
                self.fat_set(cluster, FAT_EOC)?;
                let at = self.cluster_at(cluster)?;
                let size = self.scp();
                self.data[at..at + size].fill(0);
                return Ok(cluster);
            }
        }
        Err("dossrv: no free clusters".into())
    }

    fn free_chain(&mut self, first: u32) -> Result<(), String> {
        for cluster in self.chain(first)? {
            self.fat_set(cluster, 0)?;
        }
        Ok(())
    }

    fn read_cluster_bytes(&self, first: u32) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        for cluster in self.chain(first)? {
            let at = self.cluster_at(cluster)?;
            out.extend_from_slice(&self.data[at..at + self.scp()]);
        }
        Ok(out)
    }

    fn scp(&self) -> usize {
        self.spc * BPS
    }

    fn read_dir_bytes(&self, cluster: u32) -> Result<Vec<u8>, String> {
        if cluster == ROOT && self.kind != FatKind::Fat32 {
            Ok(self.data[self.root_start()..self.root_start() + self.root_dir_sectors * BPS].to_vec())
        } else {
            let first = if cluster == ROOT { self.root_cluster } else { cluster };
            self.read_cluster_bytes(first)
        }
    }

    fn write_dir_bytes(&mut self, cluster: u32, bytes: &[u8]) -> Result<(), String> {
        if cluster == ROOT && self.kind != FatKind::Fat32 {
            let start = self.root_start();
            let end = start + self.root_dir_sectors * BPS;
            if bytes.len() > end - start {
                return Err("dossrv: root directory is full".into());
            }
            self.data[start..start + bytes.len()].copy_from_slice(bytes);
            return Ok(());
        }
        let first = if cluster == ROOT { self.root_cluster } else { cluster };
        let mut chain = self.chain(first)?;
        let scp = self.scp();
        while chain.len() * scp < bytes.len() {
            let next = self.alloc_cluster()?;
            if let Some(&last) = chain.last() {
                self.fat_set(last, next)?;
            }
            chain.push(next);
        }
        for (i, cluster) in chain.iter().enumerate() {
            let at = self.cluster_at(*cluster)?;
            let start = i * scp;
            let end = (start + scp).min(bytes.len());
            self.data[at..at + scp].fill(0);
            if start < bytes.len() {
                self.data[at..at + (end - start)].copy_from_slice(&bytes[start..end]);
            }
        }
        Ok(())
    }

    /// The entries of a directory (`ROOT` or a cluster).
    pub fn read_dir(&self, cluster: u32) -> Result<Vec<DirEntry>, String> {
        let bytes = self.read_dir_bytes(cluster)?;
        let mut out = Vec::new();
        let mut long = String::new();
        for record in bytes.chunks_exact(32) {
            if record[0] == 0 {
                break;
            }
            if record[0] == 0xe5 {
                long.clear();
                continue;
            }
            if record[11] == 0x0f {
                let mut piece = String::new();
                for range in [1..11, 14..26, 28..32] {
                    for pair in record[range].chunks_exact(2) {
                        let code = u16::from_le_bytes([pair[0], pair[1]]);
                        if code == 0 || code == 0xffff {
                            continue;
                        }
                        piece.push(char::from_u32(u32::from(code)).unwrap_or('?'));
                    }
                }
                long = format!("{piece}{long}");
                continue;
            }
            if record[11] & 0x08 != 0 {
                long.clear();
                continue;
            }
            let mut short = [0u8; 11];
            short.copy_from_slice(&record[..11]);
            let name = if long.is_empty() { short_name(&short) } else { std::mem::take(&mut long) };
            let cluster = u32::from(u16::from_le_bytes([record[26], record[27]]))
                | (u32::from(u16::from_le_bytes([record[20], record[21]])) << 16);
            let size = u32::from_le_bytes([record[28], record[29], record[30], record[31]]);
            if name != "." && name != ".." {
                out.push(DirEntry { name, short, attr: record[11], cluster, size });
            }
        }
        Ok(out)
    }

    fn find(&self, dir: u32, name: &str) -> Result<Option<DirEntry>, String> {
        Ok(self
            .read_dir(dir)?
            .into_iter()
            .find(|entry| entry.name.eq_ignore_ascii_case(name)))
    }

    fn add_record(&mut self, dir: u32, name: &str, attr: u8, cluster: u32, size: u32) -> Result<(), String> {
        let short = short_bytes(name)?;
        let mut bytes = self.read_dir_bytes(dir)?;
        let mut made = false;
        let mut record = [0u8; 32];
        record[..11].copy_from_slice(&short);
        record[11] = attr;
        record[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
        record[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
        record[28..32].copy_from_slice(&size.to_le_bytes());
        set_dos_time(&mut record);
        for slot in bytes.chunks_exact_mut(32) {
            if slot[0] == 0 || slot[0] == 0xe5 {
                slot.copy_from_slice(&record);
                made = true;
                break;
            }
        }
        if !made {
            if dir == ROOT && self.kind != FatKind::Fat32 {
                return Err("dossrv: root directory is full".into());
            }
            let old_len = bytes.len();
            bytes.resize(old_len + self.scp(), 0);
            bytes[old_len..old_len + 32].copy_from_slice(&record);
        }
        self.write_dir_bytes(dir, &bytes)
    }

    /// Create a file or directory in `dir`; answer its entry.
    pub fn create(&mut self, dir: u32, name: &str, is_dir: bool) -> Result<DirEntry, String> {
        if self.find(dir, name)?.is_some() {
            return Err(format!("dossrv: {name} already exists"));
        }
        if is_dir {
            let cluster = self.alloc_cluster()?;
            let at = self.cluster_at(cluster)?;
            let size = self.scp();
            self.data[at..at + size].fill(0);
            let mut dot = [0u8; 32];
            dot[..11].copy_from_slice(b".          ");
            dot[11] = 0x10;
            dot[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
            dot[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
            let mut dotdot = [0u8; 32];
            dotdot[..11].copy_from_slice(b"..         ");
            dotdot[11] = 0x10;
            if dir != ROOT {
                dotdot[26..28].copy_from_slice(&(dir as u16).to_le_bytes());
                dotdot[20..22].copy_from_slice(&((dir >> 16) as u16).to_le_bytes());
            }
            self.data[at..at + 32].copy_from_slice(&dot);
            self.data[at + 32..at + 64].copy_from_slice(&dotdot);
            self.add_record(dir, name, 0x10, cluster, 0)?;
            self.find(dir, name)?.ok_or_else(|| "dossrv: lost new directory".to_string())
        } else {
            self.add_record(dir, name, 0x20, 0, 0)?;
            self.find(dir, name)?.ok_or_else(|| "dossrv: lost new file".to_string())
        }
    }

    pub fn read_file(&self, entry: &DirEntry) -> Result<Vec<u8>, String> {
        if entry.is_dir() {
            return Err("dossrv: is a directory".into());
        }
        let mut data = self.read_cluster_bytes(entry.cluster)?;
        data.truncate(entry.size as usize);
        Ok(data)
    }

    pub fn write_file(&mut self, dir: u32, name: &str, data: &[u8]) -> Result<(), String> {
        let entry = match self.find(dir, name)? {
            Some(entry) if !entry.is_dir() => entry,
            Some(_) => return Err("dossrv: is a directory".into()),
            None => self.create(dir, name, false)?,
        };
        self.free_chain(entry.cluster)?;
        let (first, size) = self.write_chain(data)?;
        self.patch_entry(dir, &entry.short, first, size)?;
        Ok(())
    }

    fn write_chain(&mut self, data: &[u8]) -> Result<(u32, u32), String> {
        if data.is_empty() {
            return Ok((0, 0));
        }
        let mut first = 0u32;
        let mut previous = 0u32;
        for chunk in data.chunks(self.scp()) {
            let cluster = self.alloc_cluster()?;
            if first == 0 {
                first = cluster;
            }
            if previous != 0 {
                self.fat_set(previous, cluster)?;
            }
            let at = self.cluster_at(cluster)?;
            self.data[at..at + chunk.len()].copy_from_slice(chunk);
            previous = cluster;
        }
        Ok((first, data.len() as u32))
    }

    fn patch_entry(&mut self, dir: u32, short: &[u8; 11], cluster: u32, size: u32) -> Result<(), String> {
        let mut bytes = self.read_dir_bytes(dir)?;
        for record in bytes.chunks_exact_mut(32) {
            if &record[..11] == short && record[11] != 0x0f && record[0] != 0xe5 {
                record[20..22].copy_from_slice(&((cluster >> 16) as u16).to_le_bytes());
                record[26..28].copy_from_slice(&(cluster as u16).to_le_bytes());
                record[28..32].copy_from_slice(&size.to_le_bytes());
                return self.write_dir_bytes(dir, &bytes);
            }
        }
        Err("dossrv: directory entry vanished".into())
    }

    /// Remove a file or directory (a directory must be empty).
    pub fn remove(&mut self, dir: u32, name: &str) -> Result<(), String> {
        let entry = self.find(dir, name)?.ok_or_else(|| format!("dossrv: no {name}"))?;
        if entry.is_dir() && !self.read_dir(entry.cluster)?.is_empty() {
            return Err("dossrv: directory is not empty".into());
        }
        self.free_chain(entry.cluster)?;
        let mut bytes = self.read_dir_bytes(dir)?;
        for record in bytes.chunks_exact_mut(32) {
            if record[..11] == entry.short && record[0] != 0xe5 {
                record[0] = 0xe5;
                break;
            }
        }
        self.write_dir_bytes(dir, &bytes)
    }

    pub fn root(&self) -> u32 {
        ROOT
    }

    /// The image's bytes.
    pub fn image(&self) -> &[u8] {
        &self.data
    }

    pub fn into_image(self) -> Vec<u8> {
        self.data
    }
}

fn short_bytes(name: &str) -> Result<[u8; 11], String> {
    let upper = name.to_ascii_uppercase();
    let (base, ext) = match upper.rsplit_once('.') {
        Some((base, ext)) if !base.is_empty() => (base, ext),
        _ => (upper.as_str(), ""),
    };
    let clean = |text: &str| -> Vec<u8> {
        text.bytes()
            .filter(|b| b.is_ascii_alphanumeric() || *b == b'_' || *b == b'-')
            .take(8)
            .collect()
    };
    let mut short = [b' '; 11];
    let base = clean(base);
    let ext: Vec<u8> = ext.bytes().filter(|b| b.is_ascii_alphanumeric()).take(3).collect();
    if base.is_empty() {
        return Err("dossrv: empty name".into());
    }
    short[..base.len()].copy_from_slice(&base);
    short[8..8 + ext.len()].copy_from_slice(&ext);
    Ok(short)
}

fn short_name(short: &[u8; 11]) -> String {
    let base = String::from_utf8_lossy(&short[..8]).trim_end().to_string();
    let ext = String::from_utf8_lossy(&short[8..]).trim_end().to_string();
    if ext.is_empty() { base } else { format!("{base}.{ext}") }
}

fn set_dos_time(record: &mut [u8; 32]) {
    // 2026-01-01 00:00:00, a fixed stamp for reproducible images.
    let date = ((2026u16 - 1980) << 9) | (1 << 5) | 1;
    record[24..26].copy_from_slice(&date.to_le_bytes());
    record[22..24].copy_from_slice(&0u16.to_le_bytes());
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
        let dir = aux.entry.as_ref().map(|entry| entry.cluster).unwrap_or(ROOT);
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
        let entry = self
            .fs
            .find(dir, &name)?
            .ok_or_else(|| format!("dossrv: no such file: {name}"))?;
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

    fn create(&mut self, fid: &mut Fid<DosAux>, name: &[u8], perm: u32, _mode: u8) -> Result<(Qid, u32)> {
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
        let entry = aux.entry.ok_or("dossrv: write on the root")?;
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
