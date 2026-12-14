//! ISO 9660 — `mk9660`'s image builder and `9660srv`'s reader.
//!
//! The builder writes a primary volume descriptor, both path tables, one
//! directory record tree with Rock Ridge `NM` (name) and `PX` (mode)
//! entries, and the file extents.  The reader follows the PVD's root record,
//! prefers Rock Ridge names, and falls back to the ISO identifiers.

use std::collections::BTreeMap;

use archivetools::tar::{Entry, Kind};

const SECTOR: usize = 2048;

/// A file or directory to put in an image.
#[derive(Clone, Debug)]
pub struct FileSpec {
    pub path: String,
    pub data: Vec<u8>,
    pub is_dir: bool,
    pub mode: u32,
}

/// Build an ISO 9660 image.
pub fn build(files: &[FileSpec], volume: &str) -> Result<Vec<u8>, String> {
    let mut root = Dir::new("");
    for spec in files {
        root.insert(spec)?;
    }
    let mut dirs = Vec::new();
    collect_dirs(&root, &mut dirs);
    // Directory sizes: grow a sector at a time until the records fit.
    let mut sizes: Vec<usize> = vec![SECTOR; dirs.len()];
    loop {
        assign_lbas(&mut dirs, &sizes);
        let mut changed = false;
        for (i, dir) in dirs.iter().enumerate() {
            let need = dir_records(dir, &dirs, sizes[i], &sizes, &BTreeMap::new()).len();
            let sectors = need.div_ceil(SECTOR).max(1);
            if sectors * SECTOR > sizes[i] {
                sizes[i] = sectors * SECTOR;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
    assign_lbas(&mut dirs, &sizes);
    let mut next: u32 = 20 + (sizes.iter().sum::<usize>() / SECTOR) as u32;
    let mut file_lba: BTreeMap<String, u32> = BTreeMap::new();
    for dir in &dirs {
        for (name, node) in &dir.children {
            if let Node::File(data) = node {
                file_lba.insert(format!("{}/{}", dir.path, name), next);
                next += data.len().div_ceil(SECTOR).max(1) as u32;
            }
        }
    }
    let total_sectors = next.max(20) as usize;
    let mut image = vec![0u8; total_sectors * SECTOR];
    let path_l = path_table(&dirs, false);
    let path_m = path_table(&dirs, true);
    // Layout: PVD 16, terminator 17, L path 18, M path 19, directories 20…
    let path_l_lba = 18u32;
    let path_m_lba = 19u32;
    write_pvd(
        &mut image,
        volume,
        total_sectors as u32,
        &root_record(&dirs, sizes[0]),
        path_l.len() as u32,
        path_l_lba,
        path_m_lba,
    );
    image[17 * SECTOR] = 255;
    image[17 * SECTOR + 1..17 * SECTOR + 6].copy_from_slice(b"CD001");
    image[17 * SECTOR + 6] = 1;
    image[path_l_lba as usize * SECTOR..path_l_lba as usize * SECTOR + path_l.len()]
        .copy_from_slice(&path_l);
    image[path_m_lba as usize * SECTOR..path_m_lba as usize * SECTOR + path_m.len()]
        .copy_from_slice(&path_m);
    for (i, dir) in dirs.iter().enumerate() {
        let records = dir_records(dir, &dirs, sizes[i], &sizes, &file_lba);
        let at = dir.lba as usize * SECTOR;
        image[at..at + records.len()].copy_from_slice(&records);
        for (name, node) in &dir.children {
            if let Node::File(data) = node {
                let key = format!("{}/{}", dir.path, name);
                let lba = file_lba[&key] as usize;
                image[lba * SECTOR..lba * SECTOR + data.len()].copy_from_slice(data);
            }
        }
    }
    Ok(image)
}

#[derive(Clone, Debug)]
enum Node {
    Dir(Dir),
    File(Vec<u8>),
}

#[derive(Clone, Debug)]
struct Dir {
    path: String,
    lba: u32,
    parent: u32,
    children: BTreeMap<String, Node>,
}

impl Dir {
    fn new(path: &str) -> Dir {
        Dir { path: path.into(), lba: 0, parent: 0, children: BTreeMap::new() }
    }

    fn insert(&mut self, spec: &FileSpec) -> Result<(), String> {
        let parts: Vec<&str> =
            spec.path.trim_matches('/').split('/').filter(|p| !p.is_empty()).collect();
        if parts.is_empty() {
            return Ok(());
        }
        let mut dir = self;
        for (i, part) in parts.iter().enumerate() {
            if i + 1 == parts.len() {
                if spec.is_dir {
                    dir.children.entry((*part).to_string()).or_insert_with(|| {
                        Node::Dir(Dir::new(&format!("{}/{}", dir.path, part)))
                    });
                } else {
                    dir.children.insert((*part).to_string(), Node::File(spec.data.clone()));
                }
                return Ok(());
            }
            let child_path = format!("{}/{}", dir.path, part);
            dir = match dir
                .children
                .entry((*part).to_string())
                .or_insert_with(|| Node::Dir(Dir::new(&child_path)))
            {
                Node::Dir(child) => child,
                Node::File(..) => return Err(format!("iso9660: {} is a file and a directory", spec.path)),
            };
        }
        Ok(())
    }
}

fn collect_dirs(root: &Dir, out: &mut Vec<Dir>) {
    out.push(root.clone());
    for node in root.children.values() {
        if let Node::Dir(dir) = node {
            collect_dirs(dir, out);
        }
    }
}

fn assign_lbas(dirs: &mut [Dir], sizes: &[usize]) {
    let parents: Vec<u32> = dirs
        .iter()
        .map(|dir| {
            let parent_path = dir.path.rsplit_once('/').map(|(p, _)| p).unwrap_or("");
            dirs.iter().position(|other| other.path == parent_path).unwrap_or(0) as u32
        })
        .collect();
    let mut lba = 20u32;
    for (i, dir) in dirs.iter_mut().enumerate() {
        dir.lba = lba;
        dir.parent = parents[i];
        lba += (sizes[i] / SECTOR) as u32;
    }
}

fn root_record(dirs: &[Dir], size: usize) -> [u8; 34] {
    let mut record = [0u8; 34];
    record[0] = 34;
    both32(&mut record[2..10], dirs[0].lba);
    both32(&mut record[10..18], size as u32);
    date(&mut record[18..25]);
    record[25] = 2;
    both16(&mut record[28..32], 1);
    record[32] = 1;
    record
}

fn write_pvd(
    image: &mut [u8],
    volume: &str,
    sectors: u32,
    root: &[u8; 34],
    path_size: u32,
    path_l_lba: u32,
    path_m_lba: u32,
) {
    let at = 16 * SECTOR;
    let pvd = &mut image[at..at + SECTOR];
    pvd[0] = 1;
    pvd[1..6].copy_from_slice(b"CD001");
    pvd[6] = 1;
    pvd[8..40].fill(b' ');
    pvd[40..72].fill(b' ');
    let id = volume.to_ascii_uppercase();
    pvd[40..40 + id.len().min(32)].copy_from_slice(&id.as_bytes()[..id.len().min(32)]);
    both32(&mut pvd[80..88], sectors);
    both16(&mut pvd[120..124], 1);
    both16(&mut pvd[124..128], 1);
    both16(&mut pvd[128..132], SECTOR as u16);
    both32(&mut pvd[132..140], path_size);
    pvd[140..144].copy_from_slice(&path_l_lba.to_le_bytes());
    pvd[148..152].copy_from_slice(&path_m_lba.to_be_bytes());
    pvd[156..190].copy_from_slice(root);
    pvd[190..318].fill(b' ');
    pvd[318..446].fill(b' ');
    pvd[446..574].fill(b' ');
    pvd[574..702].fill(b' ');
    pvd[702..739].fill(b' ');
    pvd[739..776].fill(b' ');
    pvd[776..813].fill(b' ');
    pvd[813..830].copy_from_slice(b"0000000000000000\0");
    date(&mut pvd[830..837]);
    date(&mut pvd[837..844]);
    pvd[844] = 0;
    pvd[845] = 0;
    pvd[846] = 1;
}

fn path_table(dirs: &[Dir], big: bool) -> Vec<u8> {
    let mut out = Vec::new();
    for dir in dirs {
        let name = dir.path.rsplit('/').next().unwrap_or("");
        let mut record = Vec::new();
        record.push(1u8);
        record.push(0);
        if big {
            record.extend_from_slice(&dir.lba.to_be_bytes());
        } else {
            record.extend_from_slice(&dir.lba.to_le_bytes());
        }
        if big {
            record.extend_from_slice(&(dir.parent as u16).to_be_bytes());
        } else {
            record.extend_from_slice(&(dir.parent as u16).to_le_bytes());
        }
        let raw = if name.is_empty() { vec![0] } else { iso_name(name, true) };
        record.push(raw.len() as u8);
        record.extend_from_slice(&raw);
        if record.len() % 2 != 0 {
            record.push(0);
        }
        out.extend_from_slice(&record);
    }
    out
}

fn dir_records(
    dir: &Dir,
    dirs: &[Dir],
    size: usize,
    sizes: &[usize],
    file_lba: &BTreeMap<String, u32>,
) -> Vec<u8> {
    let mut out = Vec::new();
    let parent = dirs.get(dir.parent as usize).unwrap_or(dir);
    out.extend_from_slice(&record(&[0], dir.lba, size, true, None, dir.path.is_empty()));
    out.extend_from_slice(&record(&[1], parent.lba, 0, true, None, false));
    for (name, node) in &dir.children {
        match node {
            Node::Dir(child) => {
                let raw = iso_name(name, true);
                let found = dirs.iter().position(|other| other.path == child.path);
                let lba = found.map(|i| dirs[i].lba).unwrap_or(0);
                let length = found.map(|i| sizes[i]).unwrap_or(SECTOR);
                out.extend_from_slice(&record(&raw, lba, length, true, Some(name), false));
            }
            Node::File(data) => {
                let raw = iso_name(name, false);
                let key = format!("{}/{}", dir.path, name);
                let lba = file_lba.get(&key).copied().unwrap_or(0);
                out.extend_from_slice(&record(&raw, lba, data.len(), false, Some(name), false));
            }
        }
    }
    out.resize(size.max(out.len()), 0);
    out
}

fn record(name: &[u8], lba: u32, size: usize, is_dir: bool, long: Option<&str>, sp: bool) -> Vec<u8> {
    let mut rr = Vec::new();
    if sp {
        rr.extend_from_slice(b"SP\x07\x01\xbe\xef\x00");
    }
    if let Some(long) = long {
        let bytes = long.as_bytes();
        if bytes.len() <= 100 && bytes != name {
            rr.push(b'N');
            rr.push(b'M');
            rr.push((5 + bytes.len()) as u8);
            rr.push(1);
            rr.push(0);
            rr.extend_from_slice(bytes);
        }
    }
    rr.extend_from_slice(&[b'P', b'X', 44, 1]);
    let mode: u32 = if is_dir { 0o040755 } else { 0o100644 };
    rr.extend_from_slice(&mode.to_le_bytes());
    rr.extend_from_slice(&mode.to_be_bytes());
    rr.extend_from_slice(&1u32.to_le_bytes());
    rr.extend_from_slice(&1u32.to_be_bytes());
    rr.extend_from_slice(&0u32.to_le_bytes());
    rr.extend_from_slice(&0u32.to_be_bytes());
    rr.extend_from_slice(&0u32.to_le_bytes());
    rr.extend_from_slice(&0u32.to_be_bytes());
    let mut len = 33 + name.len() + rr.len();
    if !(33 + name.len()).is_multiple_of(2) {
        len += 1;
    }
    if !len.is_multiple_of(2) {
        len += 1;
    }
    if len > 255 {
        rr.clear();
        len = 33 + name.len();
        if !len.is_multiple_of(2) {
            len += 1;
        }
    }
    let mut out = vec![0u8; len];
    out[0] = len as u8;
    both32(&mut out[2..10], lba);
    both32(&mut out[10..18], size as u32);
    date(&mut out[18..25]);
    out[25] = if is_dir { 2 } else { 0 };
    both16(&mut out[28..32], 1);
    out[32] = name.len() as u8;
    out[33..33 + name.len()].copy_from_slice(name);
    let rr_at = 33 + name.len() + usize::from(!(33 + name.len()).is_multiple_of(2));
    out[rr_at..rr_at + rr.len()].copy_from_slice(&rr);
    out
}

fn iso_name(name: &str, is_dir: bool) -> Vec<u8> {
    let upper = name.to_ascii_uppercase();
    let (base, ext) = match upper.rsplit_once('.') {
        Some((base, ext)) if !base.is_empty() => (base, ext),
        _ => (upper.as_str(), ""),
    };
    let clean = |text: &str, limit: usize| -> String {
        text.chars()
            .filter(|c| c.is_ascii_alphanumeric() || *c == '_')
            .take(limit)
            .collect()
    };
    let mut name = clean(base, 8);
    if name.is_empty() {
        name.push('_');
    }
    let ext = clean(ext, 3);
    if !ext.is_empty() {
        name.push('.');
        name.push_str(&ext);
    }
    if !is_dir {
        name.push_str(";1");
    }
    name.into_bytes()
}

fn both32(field: &mut [u8], value: u32) {
    field[..4].copy_from_slice(&value.to_le_bytes());
    field[4..8].copy_from_slice(&value.to_be_bytes());
}

fn both16(field: &mut [u8], value: u16) {
    field[..2].copy_from_slice(&value.to_le_bytes());
    field[2..4].copy_from_slice(&value.to_be_bytes());
}

fn date(field: &mut [u8]) {
    field[..7].copy_from_slice(&[126, 1, 1, 0, 0, 0, 0]);
}

/// Read an ISO image to archive entries.
pub fn read(image: &[u8]) -> Result<Vec<Entry>, String> {
    if image.len() < 18 * SECTOR {
        return Err("9660srv: image is too small".into());
    }
    let pvd = &image[16 * SECTOR..17 * SECTOR];
    if pvd[0] != 1 || &pvd[1..6] != b"CD001" {
        return Err("9660srv: no primary volume descriptor".into());
    }
    let root_len = usize::from(pvd[156]);
    if root_len == 0 || 156 + root_len > SECTOR {
        return Err("9660srv: bad root record".into());
    }
    let root = parse_record(&pvd[156..156 + root_len])?;
    let mut out = Vec::new();
    read_dir(image, &root, "", &mut out)?;
    Ok(out)
}

struct Record {
    lba: u32,
    size: u32,
    is_dir: bool,
    name: String,
    mode: u32,
}

fn read_dir(image: &[u8], record: &Record, prefix: &str, out: &mut Vec<Entry>) -> Result<(), String> {
    if out.len() > 100_000 {
        return Err("9660srv: directory tree is too large".into());
    }
    let start = record.lba as usize * SECTOR;
    let end = start + record.size as usize;
    let bytes = image.get(start..end).ok_or("9660srv: directory extent outside the image")?;
    let mut at = 0usize;
    while at < bytes.len() {
        let len = usize::from(bytes[at]);
        if len == 0 {
            at = (at / SECTOR + 1) * SECTOR;
            continue;
        }
        if at + len > bytes.len() {
            break;
        }
        let child = parse_record(&bytes[at..at + len])?;
        at += len;
        if child.name == "." || child.name == ".." || child.name.is_empty() {
            continue;
        }
        let path = if prefix.is_empty() {
            child.name.clone()
        } else {
            format!("{prefix}/{}", child.name)
        };
        if child.is_dir {
            out.push(Entry {
                path: path.clone(),
                mode: child.mode & 0o777,
                kind: Kind::Dir,
                ..Entry::default()
            });
            read_dir(image, &child, &path, out)?;
        } else {
            let start = child.lba as usize * SECTOR;
            let data = image
                .get(start..start + child.size as usize)
                .ok_or("9660srv: file extent outside the image")?
                .to_vec();
            out.push(Entry {
                path,
                mode: child.mode & 0o777,
                kind: Kind::File,
                data,
                ..Entry::default()
            });
        }
    }
    Ok(())
}

#[cfg(test)]
pub fn parse_record_test(bytes: &[u8]) -> Result<(), String> {
    parse_record(bytes).map(|_| ())
}

fn parse_record(bytes: &[u8]) -> Result<Record, String> {
    if bytes.len() < 33 {
        return Err("9660srv: short directory record".into());
    }
    let lba = u32::from_le_bytes(bytes[2..6].try_into().unwrap());
    let size = u32::from_le_bytes(bytes[10..14].try_into().unwrap());
    let is_dir = bytes[25] & 2 != 0;
    let name_len = usize::from(bytes[32]);
    if 33 + name_len > bytes.len() {
        return Err("9660srv: bad name length".into());
    }
    let raw_name = &bytes[33..33 + name_len];
    let mut name = if raw_name == [0] {
        ".".to_string()
    } else if raw_name == [1] {
        "..".to_string()
    } else {
        String::from_utf8_lossy(raw_name).to_string()
    };
    let mut mode = if is_dir { 0o040755 } else { 0o100644 };
    let mut at = 33 + name_len;
    if at < bytes.len() && at % 2 != 0 {
        at += 1;
    }
    while at + 4 <= bytes.len() {
        let len = usize::from(bytes[at + 2]);
        if len < 4 || at + len > bytes.len() {
            break;
        }
        let entry = &bytes[at..at + len];
        match &entry[..2] {
            b"NM" => {
                if len >= 5 {
                    let flags = entry[4];
                    if flags & 0x06 == 0 {
                        name = String::from_utf8_lossy(&entry[5..]).to_string();
                    }
                }
            }
            b"PX" => {
                if len >= 12 {
                    mode = u32::from_le_bytes(entry[4..8].try_into().unwrap());
                }
            }
            _ => {}
        }
        at += len;
    }
    if !is_dir
        && let Some(stem) = name.strip_suffix(";1")
    {
        name = stem.to_string();
    }
    Ok(Record { lba, size, is_dir, name, mode: mode & 0o7777 })
}
