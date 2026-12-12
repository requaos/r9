//! `aux/olefs`: a reader for OLE2 compound documents (the `.doc`,
//! `.xls` and `.ppt` container) and a read-only 9P view of their streams.

use std::collections::BTreeMap;

use r9_9p::{DMDIR, Fid, Handler, Qid, Result as P9Result, Stat};

/// The compound-file magic.
pub const MAGIC: [u8; 8] = [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1];
const ENDOFCHAIN: u32 = 0xffff_fffe;
const FREESECT: u32 = 0xffff_ffff;

/// A parsed compound file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct OleFile {
    /// Streams by their slash-separated path.
    pub streams: BTreeMap<String, Vec<u8>>,
}

impl OleFile {
    /// Parse a compound file.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        if bytes.len() < 512 || bytes[..8] != MAGIC {
            return Err(String::from("not an OLE compound file"));
        }
        let sector_shift = u16::from_le_bytes([bytes[30], bytes[31]]) as u32;
        let mini_shift = u16::from_le_bytes([bytes[32], bytes[33]]) as u32;
        if !(7..=16).contains(&sector_shift) || mini_shift > sector_shift {
            return Err(String::from("bad sector shift"));
        }
        let sector_size = 1usize << sector_shift;
        let mini_size = 1usize << mini_shift;
        let num_fat = u32::from_le_bytes(read4(bytes, 44)) as usize;
        let first_dir = u32::from_le_bytes(read4(bytes, 48));
        let mini_cutoff = u32::from_le_bytes(read4(bytes, 56)) as usize;
        let first_mini_fat = u32::from_le_bytes(read4(bytes, 60));
        let num_mini_fat = u32::from_le_bytes(read4(bytes, 64)) as usize;
        let first_difat = u32::from_le_bytes(read4(bytes, 68));
        let num_difat = u32::from_le_bytes(read4(bytes, 72)) as usize;

        let mut difat = Vec::new();
        for index in 0..109 {
            let sector = u32::from_le_bytes(read4(bytes, 76 + index * 4));
            if sector == FREESECT {
                break;
            }
            difat.push(sector);
        }
        let mut next = first_difat;
        for _ in 0..num_difat {
            if next == ENDOFCHAIN || next == FREESECT {
                break;
            }
            let sector = sector_slice(bytes, next, sector_size)?;
            for index in 0..sector_size / 4 - 1 {
                let value = u32::from_le_bytes(read4(sector, index * 4));
                if value != FREESECT {
                    difat.push(value);
                }
            }
            next = u32::from_le_bytes(read4(sector, sector_size - 4));
        }
        if difat.len() < num_fat {
            return Err(String::from("short DIFAT"));
        }
        let mut fat = Vec::new();
        for &sector in &difat[..num_fat] {
            let data = sector_slice(bytes, sector, sector_size)?;
            for index in 0..sector_size / 4 {
                fat.push(u32::from_le_bytes(read4(data, index * 4)));
            }
        }

        let directory = read_chain(bytes, first_dir, &fat, sector_size)?;
        let entries = parse_directory(&directory)?;
        if entries.is_empty() {
            return Err(String::from("empty directory"));
        }
        let root = &entries[0];
        let mini_stream = if root.size > 0 && root.start != ENDOFCHAIN {
            read_chain(bytes, root.start, &fat, sector_size)?
        } else {
            Vec::new()
        };
        let mut mini_fat = Vec::new();
        let mut next = first_mini_fat;
        for _ in 0..num_mini_fat {
            if next == ENDOFCHAIN || next == FREESECT {
                break;
            }
            let data = sector_slice(bytes, next, sector_size)?;
            for index in 0..sector_size / 4 {
                mini_fat.push(u32::from_le_bytes(read4(data, index * 4)));
            }
            next = fat.get(next as usize).copied().unwrap_or(ENDOFCHAIN);
        }

        let mut file = OleFile::default();
        let mut visited = std::collections::BTreeSet::new();
        walk_entry(
            bytes,
            0,
            "",
            &entries,
            &fat,
            &mini_fat,
            &mini_stream,
            sector_size,
            mini_size,
            mini_cutoff,
            &mut visited,
            &mut file,
        );
        Ok(file)
    }
}

#[derive(Clone, Debug)]
struct DirEntry {
    name: String,
    kind: u8,
    left: u32,
    right: u32,
    child: u32,
    start: u32,
    size: u64,
}

fn parse_directory(data: &[u8]) -> Result<Vec<DirEntry>, String> {
    let mut entries = Vec::new();
    for chunk in data.chunks_exact(128) {
        let name_len = u16::from_le_bytes([chunk[64], chunk[65]]) as usize;
        let name_len = name_len.saturating_sub(2).min(62) / 2;
        let name: String = (0..name_len)
            .map(|index| u16::from_le_bytes([chunk[index * 2], chunk[index * 2 + 1]]) as u32)
            .map(|code| char::from_u32(code).unwrap_or('\u{fffd}'))
            .collect();
        entries.push(DirEntry {
            name,
            kind: chunk[66],
            left: u32::from_le_bytes(read4(chunk, 68)),
            right: u32::from_le_bytes(read4(chunk, 72)),
            child: u32::from_le_bytes(read4(chunk, 76)),
            start: u32::from_le_bytes(read4(chunk, 116)),
            size: u64::from_le_bytes(read8(chunk, 120)),
        });
    }
    Ok(entries)
}

#[allow(clippy::too_many_arguments)]
fn walk_entry(
    bytes: &[u8],
    index: usize,
    prefix: &str,
    entries: &[DirEntry],
    fat: &[u32],
    mini_fat: &[u32],
    mini_stream: &[u8],
    sector_size: usize,
    mini_size: usize,
    mini_cutoff: usize,
    visited: &mut std::collections::BTreeSet<usize>,
    out: &mut OleFile,
) {
    if index >= entries.len() || !visited.insert(index) {
        return;
    }
    let entry = &entries[index];
    match entry.kind {
        1 | 5 => {
            let mut child = entry.child;
            while (child as usize) < entries.len() && child != FREESECT {
                walk_entry(
                    bytes,
                    child as usize,
                    prefix,
                    entries,
                    fat,
                    mini_fat,
                    mini_stream,
                    sector_size,
                    mini_size,
                    mini_cutoff,
                    visited,
                    out,
                );
                child = entries[child as usize].right;
            }
        }
        2 => {
            let mut data = if entry.size < mini_cutoff as u64 && !mini_stream.is_empty() {
                read_mini_chain(mini_stream, entry.start, mini_fat, mini_size, entry.size as usize)
            } else {
                read_chain(bytes, entry.start, fat, sector_size).unwrap_or_default()
            };
            data.truncate(entry.size as usize);
            let path = if prefix.is_empty() {
                entry.name.clone()
            } else {
                format!("{prefix}/{}", entry.name)
            };
            out.streams.insert(path, data);
            let mut left = entry.left;
            while (left as usize) < entries.len() && left != FREESECT {
                walk_entry(
                    bytes,
                    left as usize,
                    prefix,
                    entries,
                    fat,
                    mini_fat,
                    mini_stream,
                    sector_size,
                    mini_size,
                    mini_cutoff,
                    visited,
                    out,
                );
                left = entries[left as usize].right;
            }
        }
        _ => {}
    }
}

fn read_mini_chain(
    mini_stream: &[u8],
    start: u32,
    mini_fat: &[u32],
    mini_size: usize,
    want: usize,
) -> Vec<u8> {
    let mut out = Vec::new();
    let mut sector = start;
    let mut seen = std::collections::BTreeSet::new();
    while sector != ENDOFCHAIN && sector != FREESECT {
        if !seen.insert(sector) {
            break;
        }
        let offset = sector as usize * mini_size;
        if offset + mini_size > mini_stream.len() {
            break;
        }
        out.extend_from_slice(&mini_stream[offset..offset + mini_size]);
        sector = mini_fat.get(sector as usize).copied().unwrap_or(ENDOFCHAIN);
    }
    out.truncate(want);
    out
}

fn read_chain(
    bytes: &[u8],
    start: u32,
    fat: &[u32],
    sector_size: usize,
) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut sector = start;
    let mut seen = std::collections::BTreeSet::new();
    while sector != ENDOFCHAIN && sector != FREESECT {
        if !seen.insert(sector) {
            return Err(String::from("FAT cycle"));
        }
        let data = sector_slice(bytes, sector, sector_size)?;
        out.extend_from_slice(data);
        sector = fat
            .get(sector as usize)
            .copied()
            .ok_or_else(|| String::from("FAT index out of range"))?;
    }
    Ok(out)
}

fn sector_slice(bytes: &[u8], sector: u32, sector_size: usize) -> Result<&[u8], String> {
    let offset = 512usize
        .checked_add(
            (sector as usize)
                .checked_mul(sector_size)
                .ok_or_else(|| String::from("sector overflow"))?,
        )
        .ok_or_else(|| String::from("sector overflow"))?;
    let end = offset.checked_add(sector_size).ok_or_else(|| String::from("sector overflow"))?;
    if bytes.len() < end {
        return Err(String::from("sector out of range"));
    }
    Ok(&bytes[offset..end])
}

fn read4(bytes: &[u8], at: usize) -> [u8; 4] {
    [bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]
}

fn read8(bytes: &[u8], at: usize) -> [u8; 8] {
    [
        bytes[at],
        bytes[at + 1],
        bytes[at + 2],
        bytes[at + 3],
        bytes[at + 4],
        bytes[at + 5],
        bytes[at + 6],
        bytes[at + 7],
    ]
}

/// A read-only 9P view of a compound file's streams.
#[derive(Clone, Debug)]
pub struct OleFs {
    /// The streams.
    pub file: OleFile,
}

impl OleFs {
    /// A filesystem.
    pub fn new(file: OleFile) -> Self {
        Self { file }
    }

    /// Parse and serve a file's bytes.
    pub fn parse(bytes: &[u8]) -> Result<Self, String> {
        Ok(Self::new(OleFile::parse(bytes)?))
    }

    fn qid(&self, name: &str) -> Qid {
        if name == "/" {
            Qid::new(Qid::QTDIR, 0, 1)
        } else {
            Qid::new(Qid::QTFILE, 0, 2 + hash(name))
        }
    }

    fn stat_of(&self, name: &str) -> Stat {
        let file = name != "/";
        Stat {
            qid: self.qid(name),
            mode: if file { 0o444 } else { DMDIR | 0o555 },
            length: self.file.streams.get(name).map(|data| data.len() as i64).unwrap_or(0),
            name: if file { name.as_bytes().to_vec() } else { b"/".to_vec() },
            uid: b"ole".to_vec(),
            gid: b"ole".to_vec(),
            muid: b"ole".to_vec(),
            ..Stat::default()
        }
    }
}

fn hash(text: &str) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for byte in text.bytes() {
        hash ^= u64::from(byte);
        hash = hash.wrapping_mul(0x100_0000_01b3);
    }
    hash & 0xffff
}

impl Handler for OleFs {
    type Aux = String;

    fn name(&self) -> &str {
        "olefs"
    }

    fn attach(&mut self, fid: &mut Fid<String>, _uname: &[u8], _aname: &[u8]) -> P9Result<Qid> {
        fid.aux = Some(String::from("/"));
        Ok(self.qid("/"))
    }

    fn clone(&mut self, from: &Fid<String>, to: &mut Fid<String>) -> P9Result<()> {
        to.aux = from.aux.clone();
        Ok(())
    }

    fn walk1(&mut self, fid: &mut Fid<String>, name: &[u8]) -> P9Result<Qid> {
        let name = String::from_utf8_lossy(name).into_owned();
        if name == ".." {
            fid.aux = Some(String::from("/"));
            return Ok(self.qid("/"));
        }
        let path = match fid.aux.as_deref() {
            Some("/") | None => name,
            Some(prefix) => format!("{prefix}/{name}"),
        };
        if self.file.streams.contains_key(&path) {
            fid.aux = Some(path.clone());
            return Ok(self.qid(&path));
        }
        // A storage directory is implicit when a stream has the prefix.
        let prefix = format!("{path}/");
        if self.file.streams.keys().any(|name| name.starts_with(&prefix)) {
            fid.aux = Some(path.clone());
            return Ok(Qid::new(Qid::QTDIR, 0, 2 + hash(&path)));
        }
        Err(format!("no such stream: {path}"))
    }

    fn read(&mut self, fid: &mut Fid<String>, offset: i64, buf: &mut [u8]) -> P9Result<usize> {
        let name = fid.aux.clone().ok_or_else(|| String::from("unknown fid"))?;
        let data = if name == "/" {
            let mut all = Vec::new();
            for stream in self.file.streams.keys() {
                if let Some(record) = self.stat_of(stream).to_vec() {
                    all.extend_from_slice(&record);
                }
            }
            all
        } else {
            self.file.streams.get(&name).cloned().unwrap_or_default()
        };
        let offset = usize::try_from(offset).map_err(|_| String::from("bad offset"))?;
        if offset >= data.len() {
            return Ok(0);
        }
        let count = (data.len() - offset).min(buf.len());
        buf[..count].copy_from_slice(&data[offset..offset + count]);
        Ok(count)
    }

    fn write(&mut self, _fid: &mut Fid<String>, _offset: i64, _data: &[u8]) -> P9Result<u32> {
        Err(String::from("read-only compound file"))
    }

    fn stat(&mut self, fid: &Fid<String>) -> P9Result<Stat> {
        Ok(self.stat_of(fid.aux.as_deref().unwrap_or("/")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn utf16_name(name: &str) -> Vec<u8> {
        let mut out = Vec::new();
        for unit in name.encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out.extend_from_slice(&0u16.to_le_bytes());
        out.resize(64, 0);
        out
    }

    fn entry(name: &str, kind: u8, start: u32, size: u64, child: u32) -> Vec<u8> {
        let mut out = vec![0u8; 128];
        out[..64].copy_from_slice(&utf16_name(name));
        let name_len = ((name.encode_utf16().count() + 1) * 2) as u16;
        out[64..66].copy_from_slice(&name_len.to_le_bytes());
        out[66] = kind;
        out[68..72].copy_from_slice(&FREESECT.to_le_bytes());
        out[72..76].copy_from_slice(&FREESECT.to_le_bytes());
        out[76..80].copy_from_slice(&child.to_le_bytes());
        out[116..120].copy_from_slice(&start.to_le_bytes());
        out[120..128].copy_from_slice(&size.to_le_bytes());
        out
    }

    fn synthetic() -> Vec<u8> {
        let mut bytes = vec![0u8; 512 + 3 * 512];
        bytes[..8].copy_from_slice(&MAGIC);
        bytes[24..26].copy_from_slice(&0x003eu16.to_le_bytes());
        bytes[26..28].copy_from_slice(&3u16.to_le_bytes());
        bytes[28..30].copy_from_slice(&0xfffeu16.to_le_bytes());
        bytes[30..32].copy_from_slice(&9u16.to_le_bytes());
        bytes[32..34].copy_from_slice(&6u16.to_le_bytes());
        bytes[44..48].copy_from_slice(&1u32.to_le_bytes());
        bytes[48..52].copy_from_slice(&1u32.to_le_bytes());
        bytes[56..60].copy_from_slice(&4096u32.to_le_bytes());
        bytes[60..64].copy_from_slice(&ENDOFCHAIN.to_le_bytes());
        bytes[68..72].copy_from_slice(&ENDOFCHAIN.to_le_bytes());
        bytes[76..80].copy_from_slice(&0u32.to_le_bytes());
        for index in 1..109 {
            bytes[76 + index * 4..80 + index * 4].copy_from_slice(&FREESECT.to_le_bytes());
        }
        // FAT sector 0: sector 0 is the FAT, sector 1 the directory end, sector 2 data end.
        let fat = 512;
        bytes[fat..fat + 4].copy_from_slice(&0xffff_fffdu32.to_le_bytes());
        bytes[fat + 4..fat + 8].copy_from_slice(&ENDOFCHAIN.to_le_bytes());
        bytes[fat + 8..fat + 12].copy_from_slice(&ENDOFCHAIN.to_le_bytes());
        for index in 3..128 {
            bytes[fat + index * 4..fat + index * 4 + 4].copy_from_slice(&FREESECT.to_le_bytes());
        }
        // Directory sector 1.
        let dir = 512 + 512;
        let root = entry("Root Entry", 5, ENDOFCHAIN, 0, 1);
        let stream = entry("hello", 2, 2, 5, FREESECT);
        bytes[dir..dir + 128].copy_from_slice(&root);
        bytes[dir + 128..dir + 256].copy_from_slice(&stream);
        // Data sector 2.
        let data = 512 + 2 * 512;
        bytes[data..data + 5].copy_from_slice(b"hello");
        bytes
    }

    #[test]
    fn compound_files_list_and_read_streams() {
        let file = OleFile::parse(&synthetic()).unwrap();
        assert_eq!(file.streams.len(), 1);
        assert_eq!(file.streams["hello"], b"hello");
    }

    #[test]
    fn malformed_files_are_refused() {
        assert!(OleFile::parse(b"short").is_err());
        let mut bytes = synthetic();
        bytes[0] = 0;
        assert!(OleFile::parse(&bytes).is_err());
        let mut bytes = synthetic();
        bytes[48..52].copy_from_slice(&999u32.to_le_bytes());
        assert!(OleFile::parse(&bytes).is_err());
    }

    #[test]
    fn fs_serves_streams() {
        use r9_9p::{Msg, NOFID, Server};
        let mut fs = OleFs::parse(&synthetic()).unwrap();
        let mut server = Server::new();
        server.handle(
            Msg::Tattach { tag: 1, fid: 0, afid: NOFID, uname: b"u".to_vec(), aname: Vec::new() },
            &mut fs,
        );
        server.handle(
            Msg::Twalk { tag: 2, fid: 0, newfid: 1, wname: vec![b"hello".to_vec()] },
            &mut fs,
        );
        server.handle(Msg::Topen { tag: 3, fid: 1, mode: 0 }, &mut fs);
        let Msg::Rread { data, .. } =
            server.handle(Msg::Tread { tag: 4, fid: 1, offset: 0, count: 100 }, &mut fs)
        else {
            panic!()
        };
        assert_eq!(data, b"hello");
    }
}
