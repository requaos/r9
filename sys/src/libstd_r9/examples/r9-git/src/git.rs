//! Git object model: ids, blob/tree/commit encoding, delta application,
//! index v2, and small deflate/sha1 helpers. Pure Rust, zero `unsafe`.

#![forbid(unsafe_code)]

use std::fmt;
use std::fs::Metadata;
use std::io::{self, Read, Write};
use std::path::Path;

use flate2::read::ZlibDecoder;
use flate2::write::ZlibEncoder;
use flate2::{Compression, Decompress, FlushDecompress, Status};
use sha1::{Digest, Sha1};

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default)]
pub struct Oid(pub [u8; 20]);

impl Oid {
    pub const ZERO: Oid = Oid([0u8; 20]);

    pub fn from_bytes(bytes: &[u8]) -> Option<Oid> {
        if bytes.len() != 20 {
            return None;
        }
        let mut arr = [0u8; 20];
        arr.copy_from_slice(bytes);
        Some(Oid(arr))
    }

    pub fn from_hex(text: &str) -> Result<Oid, String> {
        let bytes = text.as_bytes();
        if bytes.len() != 40 {
            return Err(format!("invalid object id {text:?}"));
        }
        let mut arr = [0u8; 20];
        for i in 0..20 {
            let hi = hex_val(bytes[i * 2])?;
            let lo = hex_val(bytes[i * 2 + 1])?;
            arr[i] = (hi << 4) | lo;
        }
        Ok(Oid(arr))
    }

    pub fn to_hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut out = String::with_capacity(40);
        for b in self.0 {
            out.push(HEX[(b >> 4) as usize] as char);
            out.push(HEX[(b & 0x0f) as usize] as char);
        }
        out
    }

    pub fn short_hex(&self, n: usize) -> String {
        let s = self.to_hex();
        s[..n.min(s.len())].to_string()
    }

    pub fn as_bytes(&self) -> &[u8; 20] {
        &self.0
    }

    pub fn is_null(&self) -> bool {
        self.0 == [0u8; 20]
    }
}

fn hex_val(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err(format!("invalid hex digit {:?}", b as char)),
    }
}

impl fmt::Display for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for Oid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "Oid({})", self.to_hex())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum ObjectKind {
    Commit,
    Tree,
    Blob,
    Tag,
}

impl ObjectKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ObjectKind::Commit => "commit",
            ObjectKind::Tree => "tree",
            ObjectKind::Blob => "blob",
            ObjectKind::Tag => "tag",
        }
    }

    pub fn parse(s: &[u8]) -> Result<ObjectKind, String> {
        match s {
            b"commit" => Ok(ObjectKind::Commit),
            b"tree" => Ok(ObjectKind::Tree),
            b"blob" => Ok(ObjectKind::Blob),
            b"tag" => Ok(ObjectKind::Tag),
            _ => Err(format!("unknown object kind {:?}", String::from_utf8_lossy(s))),
        }
    }

    pub fn pack_type(self) -> u8 {
        match self {
            ObjectKind::Commit => 1,
            ObjectKind::Tree => 2,
            ObjectKind::Blob => 3,
            ObjectKind::Tag => 4,
        }
    }

    pub fn from_pack_type(t: u8) -> Option<ObjectKind> {
        match t {
            1 => Some(ObjectKind::Commit),
            2 => Some(ObjectKind::Tree),
            3 => Some(ObjectKind::Blob),
            4 => Some(ObjectKind::Tag),
            _ => None,
        }
    }
}

pub fn sha1_bytes(data: &[u8]) -> [u8; 20] {
    let mut h = Sha1::new();
    h.update(data);
    let out = h.finalize();
    let mut arr = [0u8; 20];
    arr.copy_from_slice(&out);
    arr
}

pub fn hash_object(kind: ObjectKind, data: &[u8]) -> Oid {
    let mut h = Sha1::new();
    h.update(format!("{} {}\0", kind.as_str(), data.len()).as_bytes());
    h.update(data);
    let out = h.finalize();
    let mut arr = [0u8; 20];
    arr.copy_from_slice(&out);
    Oid(arr)
}

pub fn parse_loose_object(bytes: &[u8]) -> Result<(ObjectKind, Vec<u8>), String> {
    let nul = bytes
        .iter()
        .position(|&b| b == 0)
        .ok_or_else(|| "loose object header has no NUL".to_string())?;
    let header = std::str::from_utf8(&bytes[..nul]).map_err(|_| "invalid loose object header".to_string())?;
    let mut parts = header.splitn(2, ' ');
    let kind = ObjectKind::parse(parts.next().unwrap_or("").as_bytes())?;
    let size: usize = parts
        .next()
        .ok_or_else(|| "loose object header lacks size".to_string())?
        .parse()
        .map_err(|_| "invalid loose object size".to_string())?;
    let body = &bytes[nul + 1..];
    if body.len() != size {
        return Err(format!(
            "loose object size mismatch: header {size}, body {}",
            body.len()
        ));
    }
    Ok((kind, body.to_vec()))
}

pub fn encode_loose_object(kind: ObjectKind, data: &[u8]) -> Vec<u8> {
    let mut out = format!("{} {}\0", kind.as_str(), data.len()).into_bytes();
    out.extend_from_slice(data);
    out
}

pub fn zlib_compress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::default());
    enc.write_all(data).map_err(|e| format!("zlib compress write: {e}"))?;
    enc.finish().map_err(|e| format!("zlib compress finish: {e}"))
}

pub fn zlib_decompress(data: &[u8]) -> Result<Vec<u8>, String> {
    let mut dec = ZlibDecoder::new(data);
    let mut out = Vec::new();
    dec.read_to_end(&mut out)
        .map_err(|e| format!("zlib decompress: {e}"))?;
    Ok(out)
}

/// Inflate a zlib stream starting at `start` inside `input`, returning the
/// decompressed bytes and the compressed byte count consumed.
pub fn inflate_at(input: &[u8], start: usize) -> Result<(Vec<u8>, usize), String> {
    if start > input.len() {
        return Err("inflate start past end".to_string());
    }
    let src = &input[start..];
    let mut dec = Decompress::new(true);
    let mut out = Vec::new();
    let mut buf = vec![0u8; 64 * 1024];
    let mut in_consumed: usize;
    loop {
        let before_in = dec.total_in() as usize;
        let before_out = dec.total_out() as usize;
        let remaining_in = &src[before_in..];
        let status = dec
            .decompress(remaining_in, &mut buf, FlushDecompress::None)
            .map_err(|e| format!("inflate: {e}"))?;
        let now_in = dec.total_in() as usize;
        let now_out = dec.total_out() as usize;
        if now_out > before_out {
            out.extend_from_slice(&buf[..now_out - before_out]);
        }
        in_consumed = now_in;
        match status {
            Status::StreamEnd => break,
            Status::Ok | Status::BufError => {
                if now_in == before_in && now_out == before_out {
                    if now_in >= src.len() {
                        return Err("truncated zlib stream".to_string());
                    }
                    return Err("zlib stream made no progress".to_string());
                }
                if now_in >= src.len() && now_out == before_out {
                    return Err("truncated zlib stream".to_string());
                }
            }
        }
    }
    Ok((out, in_consumed))
}

/// Apply a Git delta (base size, result size, copy/insert commands).
pub fn apply_delta(base: &[u8], delta: &[u8]) -> Result<Vec<u8>, String> {
    let mut pos = 0usize;
    let base_size = read_delta_varint(delta, &mut pos)?;
    if base_size != base.len() as u64 {
        return Err(format!(
            "delta base size mismatch: expected {base_size}, got {}",
            base.len()
        ));
    }
    let result_size = read_delta_varint(delta, &mut pos)?;
    let mut out = Vec::with_capacity(result_size as usize);
    while pos < delta.len() {
        let cmd = delta[pos];
        pos += 1;
        if cmd & 0x80 != 0 {
            let mut cp_off = 0u64;
            let mut cp_size = 0u64;
            if cmd & 0x01 != 0 {
                cp_off |= delta_byte(delta, &mut pos)? as u64;
            }
            if cmd & 0x02 != 0 {
                cp_off |= (delta_byte(delta, &mut pos)? as u64) << 8;
            }
            if cmd & 0x04 != 0 {
                cp_off |= (delta_byte(delta, &mut pos)? as u64) << 16;
            }
            if cmd & 0x08 != 0 {
                cp_off |= (delta_byte(delta, &mut pos)? as u64) << 24;
            }
            if cmd & 0x10 != 0 {
                cp_size |= delta_byte(delta, &mut pos)? as u64;
            }
            if cmd & 0x20 != 0 {
                cp_size |= (delta_byte(delta, &mut pos)? as u64) << 8;
            }
            if cmd & 0x40 != 0 {
                cp_size |= (delta_byte(delta, &mut pos)? as u64) << 16;
            }
            if cp_size == 0 {
                cp_size = 0x10000;
            }
            let start = cp_off as usize;
            let end = start
                .checked_add(cp_size as usize)
                .ok_or_else(|| "delta copy overflow".to_string())?;
            if end > base.len() {
                return Err("delta copy past base end".to_string());
            }
            out.extend_from_slice(&base[start..end]);
        } else if cmd != 0 {
            let n = cmd as usize;
            if pos + n > delta.len() {
                return Err("delta insert past delta end".to_string());
            }
            out.extend_from_slice(&delta[pos..pos + n]);
            pos += n;
        } else {
            return Err("invalid delta opcode 0".to_string());
        }
    }
    if out.len() as u64 != result_size {
        return Err(format!(
            "delta result size mismatch: expected {result_size}, got {}",
            out.len()
        ));
    }
    Ok(out)
}

fn delta_byte(delta: &[u8], pos: &mut usize) -> Result<u8, String> {
    let b = *delta
        .get(*pos)
        .ok_or_else(|| "truncated delta instruction".to_string())?;
    *pos += 1;
    Ok(b)
}

fn read_delta_varint(delta: &[u8], pos: &mut usize) -> Result<u64, String> {
    let mut value = 0u64;
    let mut shift = 0u32;
    loop {
        let b = delta_byte(delta, pos)?;
        value |= ((b & 0x7f) as u64) << shift;
        if b & 0x80 == 0 {
            return Ok(value);
        }
        shift += 7;
        if shift > 63 {
            return Err("delta varint overflow".to_string());
        }
    }
}

// ---------- trees ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TreeEntry {
    pub mode: u32,
    pub name: String,
    pub oid: Oid,
}

impl TreeEntry {
    pub fn is_dir(&self) -> bool {
        self.mode == 0o040000
    }
}

pub fn parse_tree(data: &[u8]) -> Result<Vec<TreeEntry>, String> {
    let mut out = Vec::new();
    let mut pos = 0usize;
    while pos < data.len() {
        let sp = data[pos..]
            .iter()
            .position(|&b| b == b' ')
            .ok_or_else(|| "tree entry lacks space".to_string())?
            + pos;
        let mode_text = std::str::from_utf8(&data[pos..sp]).map_err(|_| "tree mode not utf8".to_string())?;
        let mode = u32::from_str_radix(mode_text, 8).map_err(|_| format!("bad tree mode {mode_text}"))?;
        pos = sp + 1;
        let nul = data[pos..]
            .iter()
            .position(|&b| b == 0)
            .ok_or_else(|| "tree entry lacks NUL".to_string())?
            + pos;
        let name = String::from_utf8_lossy(&data[pos..nul]).into_owned();
        pos = nul + 1;
        if pos + 20 > data.len() {
            return Err("tree entry truncated oid".to_string());
        }
        let oid = Oid::from_bytes(&data[pos..pos + 20]).expect("20 bytes");
        pos += 20;
        out.push(TreeEntry { mode, name, oid });
    }
    Ok(out)
}

pub fn tree_sort_key(entry: &TreeEntry) -> Vec<u8> {
    let mut key = entry.name.as_bytes().to_vec();
    if entry.is_dir() {
        key.push(b'/');
    }
    key
}

pub fn encode_tree(entries: &mut [TreeEntry]) -> Vec<u8> {
    entries.sort_by(|a, b| tree_sort_key(a).cmp(&tree_sort_key(b)));
    let mut out = Vec::new();
    for e in entries.iter() {
        out.extend_from_slice(format!("{:o} ", e.mode).as_bytes());
        out.extend_from_slice(e.name.as_bytes());
        out.push(0);
        out.extend_from_slice(&e.oid.0);
    }
    out
}

// ---------- commits ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Commit {
    pub tree: Oid,
    pub parents: Vec<Oid>,
    pub author: String,
    pub committer: String,
    pub message: String,
}

impl Commit {
    pub fn parse(data: &[u8]) -> Result<Commit, String> {
        let text = String::from_utf8_lossy(data);
        let split = text
            .find("\n\n")
            .ok_or_else(|| "commit lacks header/body separator".to_string())?;
        let header = &text[..split];
        let message = text[split + 2..].to_string();
        let mut tree = None;
        let mut parents = Vec::new();
        let mut author = String::new();
        let mut committer = String::new();
        for line in header.lines() {
            if let Some(rest) = line.strip_prefix("tree ") {
                tree = Some(Oid::from_hex(rest.trim())?);
            } else if let Some(rest) = line.strip_prefix("parent ") {
                parents.push(Oid::from_hex(rest.trim())?);
            } else if let Some(rest) = line.strip_prefix("author ") {
                author = rest.to_string();
            } else if let Some(rest) = line.strip_prefix("committer ") {
                committer = rest.to_string();
            }
        }
        let tree = tree.ok_or_else(|| "commit lacks tree".to_string())?;
        Ok(Commit {
            tree,
            parents,
            author,
            committer,
            message,
        })
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = String::new();
        out.push_str(&format!("tree {}\n", self.tree.to_hex()));
        for p in &self.parents {
            out.push_str(&format!("parent {}\n", p.to_hex()));
        }
        out.push_str(&format!("author {}\n", self.author));
        out.push_str(&format!("committer {}\n", self.committer));
        out.push('\n');
        out.push_str(&self.message);
        out.into_bytes()
    }

    pub fn subject(&self) -> &str {
        self.message.lines().next().unwrap_or("")
    }
}

// ---------- index v2 ----------

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    pub ctime_sec: u32,
    pub ctime_nsec: u32,
    pub mtime_sec: u32,
    pub mtime_nsec: u32,
    pub dev: u32,
    pub ino: u32,
    pub mode: u32,
    pub uid: u32,
    pub gid: u32,
    pub size: u32,
    pub oid: Oid,
    pub flags: u16,
    pub path: String,
}

impl IndexEntry {
    pub fn new(path: String, oid: Oid, mode: u32, size: u32, stat: FileStat) -> IndexEntry {
        let flags = (path.len().min(0x0fff)) as u16;
        if mode == 0o100644 || mode == 0o100755 {
            // flags bit 15 (assume-valid) intentionally clear.
        }
        IndexEntry {
            ctime_sec: stat.ctime_sec,
            ctime_nsec: stat.ctime_nsec,
            mtime_sec: stat.mtime_sec,
            mtime_nsec: stat.mtime_nsec,
            dev: stat.dev,
            ino: stat.ino,
            mode,
            uid: stat.uid,
            gid: stat.gid,
            size,
            oid,
            flags,
            path,
        }
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FileStat {
    pub ctime_sec: u32,
    pub ctime_nsec: u32,
    pub mtime_sec: u32,
    pub mtime_nsec: u32,
    pub dev: u32,
    pub ino: u32,
    pub uid: u32,
    pub gid: u32,
}

#[cfg(unix)]
pub fn file_stat(path: &Path) -> io::Result<FileStat> {
    use std::os::unix::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path)?;
    Ok(FileStat {
        ctime_sec: meta.ctime() as u32,
        ctime_nsec: meta.ctime_nsec() as u32,
        mtime_sec: meta.mtime() as u32,
        mtime_nsec: meta.mtime_nsec() as u32,
        dev: meta.dev() as u32,
        ino: meta.ino() as u32,
        uid: meta.uid(),
        gid: meta.gid(),
    })
}

#[cfg(not(unix))]
pub fn file_stat(path: &Path) -> io::Result<FileStat> {
    use std::os::r9::fs::MetadataExt;
    let meta = std::fs::symlink_metadata(path)?;
    let qid = meta.qid();
    Ok(FileStat {
        ctime_sec: meta.mtime(),
        ctime_nsec: 0,
        mtime_sec: meta.mtime(),
        mtime_nsec: 0,
        dev: meta.dev(),
        ino: qid.path as u32,
        uid: 0,
        gid: 0,
    })
}

#[cfg(windows)]
pub fn file_stat(_path: &Path) -> io::Result<FileStat> {
    Ok(FileStat::default())
}

pub fn file_mode(meta: &Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if meta.is_symlink() {
            return 0o120000;
        }
        if meta.mode() & 0o111 != 0 {
            return 0o100755;
        }
        return 0o100644;
    }
    #[cfg(not(unix))]
    {
        use std::os::r9::fs::MetadataExt;
        if meta.is_symlink() {
            return 0o120000;
        }
        if meta.mode() & 0o111 != 0 {
            return 0o100755;
        }
        return 0o100644;
    }
    #[cfg(windows)]
    {
        let _ = meta;
        0o100644
    }
}

pub fn parse_index(bytes: &[u8]) -> Result<Vec<IndexEntry>, String> {
    if bytes.len() < 12 + 20 {
        return Err("index too short".to_string());
    }
    if &bytes[0..4] != b"DIRC" {
        return Err("index magic is not DIRC".to_string());
    }
    let version = u32::from_be_bytes(bytes[4..8].try_into().unwrap());
    if version != 2 {
        return Err(format!("unsupported index version {version}"));
    }
    let body = &bytes[..bytes.len() - 20];
    let checksum = &bytes[bytes.len() - 20..];
    if sha1_bytes(body) != *checksum {
        return Err("index checksum mismatch".to_string());
    }
    let count = u32::from_be_bytes(bytes[8..12].try_into().unwrap()) as usize;
    let mut pos = 12usize;
    let limit = body.len();
    let mut entries = Vec::with_capacity(count);
    for _ in 0..count {
        if pos + 62 > limit {
            return Err("index entry header truncated".to_string());
        }
        let e = &body[pos..pos + 62];
        let ctime_sec = be_u32(&e[0..4]);
        let ctime_nsec = be_u32(&e[4..8]);
        let mtime_sec = be_u32(&e[8..12]);
        let mtime_nsec = be_u32(&e[12..16]);
        let dev = be_u32(&e[16..20]);
        let ino = be_u32(&e[20..24]);
        let mode = be_u32(&e[24..28]);
        let uid = be_u32(&e[28..32]);
        let gid = be_u32(&e[32..36]);
        let size = be_u32(&e[36..40]);
        let oid = Oid::from_bytes(&e[40..60]).expect("20 bytes");
        let flags = u16::from_be_bytes([e[60], e[61]]);
        let name_start = pos + 62;
        let stated_len = (flags & 0x0fff) as usize;
        let (name_len, name_end) = if stated_len < 0x0fff {
            if name_start + stated_len > limit {
                return Err("index entry name truncated".to_string());
            }
            (stated_len, name_start + stated_len)
        } else {
            let nul = body[name_start..]
                .iter()
                .position(|&b| b == 0)
                .ok_or_else(|| "index entry name lacks NUL".to_string())?;
            (nul, name_start + nul)
        };
        let path = String::from_utf8_lossy(&body[name_start..name_end]).into_owned();
        let consumed = 62 + name_len;
        let rem = consumed % 8;
        let padding = if rem == 0 { 8 } else { 8 - rem };
        let next = pos + consumed + padding;
        if next > limit {
            return Err("index entry padding truncated".to_string());
        }
        entries.push(IndexEntry {
            ctime_sec,
            ctime_nsec,
            mtime_sec,
            mtime_nsec,
            dev,
            ino,
            mode,
            uid,
            gid,
            size,
            oid,
            flags,
            path,
        });
        pos = next;
    }
    Ok(entries)
}

fn be_u32(b: &[u8]) -> u32 {
    u32::from_be_bytes(b.try_into().expect("4 bytes"))
}

pub fn encode_index(entries: &[IndexEntry]) -> Vec<u8> {
    let mut sorted: Vec<&IndexEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.path.as_bytes().cmp(b.path.as_bytes()));
    let mut out = Vec::new();
    out.extend_from_slice(b"DIRC");
    out.extend_from_slice(&2u32.to_be_bytes());
    out.extend_from_slice(&(sorted.len() as u32).to_be_bytes());
    for entry in sorted {
        let start = out.len();
        out.extend_from_slice(&entry.ctime_sec.to_be_bytes());
        out.extend_from_slice(&entry.ctime_nsec.to_be_bytes());
        out.extend_from_slice(&entry.mtime_sec.to_be_bytes());
        out.extend_from_slice(&entry.mtime_nsec.to_be_bytes());
        out.extend_from_slice(&entry.dev.to_be_bytes());
        out.extend_from_slice(&entry.ino.to_be_bytes());
        out.extend_from_slice(&entry.mode.to_be_bytes());
        out.extend_from_slice(&entry.uid.to_be_bytes());
        out.extend_from_slice(&entry.gid.to_be_bytes());
        out.extend_from_slice(&entry.size.to_be_bytes());
        out.extend_from_slice(&entry.oid.0);
        let name_bytes = entry.path.as_bytes();
        let flags = if name_bytes.len() >= 0x0fff {
            0x0fff
        } else {
            name_bytes.len() as u16
        };
        out.extend_from_slice(&flags.to_be_bytes());
        out.extend_from_slice(name_bytes);
        let consumed = out.len() - start;
        let rem = consumed % 8;
        let padding = if rem == 0 { 8 } else { 8 - rem };
        out.extend(std::iter::repeat_n(0u8, padding));
    }
    let sum = sha1_bytes(&out);
    out.extend_from_slice(&sum);
    out
}
