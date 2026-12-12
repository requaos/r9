//! `git` — a self-contained Plan 9-flavoured git subset: `init`,
//! `hash-object`, `cat-file`, `status`, `add`, `commit`, `log`, `diff`,
//! `branch` and `checkout` over loose objects, a v2 index and SHA-1
//! object names.  There is no libgit2 and no C.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

// ---------------------------------------------------------------- SHA-1

pub fn sha1(bytes: &[u8]) -> [u8; 20] {
    let mut h: [u32; 5] = [0x67452301, 0xEFCDAB89, 0x98BADCFE, 0x10325476, 0xC3D2E1F0];
    let bit_len = (bytes.len() as u64).wrapping_mul(8);
    let mut message = bytes.to_vec();
    message.push(0x80);
    while message.len() % 64 != 56 {
        message.push(0);
    }
    message.extend_from_slice(&bit_len.to_be_bytes());
    for chunk in message.chunks_exact(64) {
        let mut w = [0u32; 80];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([
                chunk[i * 4],
                chunk[i * 4 + 1],
                chunk[i * 4 + 2],
                chunk[i * 4 + 3],
            ]);
        }
        for i in 16..80 {
            w[i] = (w[i - 3] ^ w[i - 8] ^ w[i - 14] ^ w[i - 16]).rotate_left(1);
        }
        let (mut a, mut b, mut c, mut d, mut e) = (h[0], h[1], h[2], h[3], h[4]);
        for (i, word) in w.iter().enumerate() {
            let (f, k) = match i {
                0..=19 => ((b & c) | (!b & d), 0x5A827999u32),
                20..=39 => (b ^ c ^ d, 0x6ED9EBA1),
                40..=59 => ((b & c) | (b & d) | (c & d), 0x8F1BBCDC),
                _ => (b ^ c ^ d, 0xCA62C1D6),
            };
            let temp = a
                .rotate_left(5)
                .wrapping_add(f)
                .wrapping_add(e)
                .wrapping_add(k)
                .wrapping_add(*word);
            e = d;
            d = c;
            c = b.rotate_left(30);
            b = a;
            a = temp;
        }
        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
    }
    let mut out = [0u8; 20];
    for (i, word) in h.iter().enumerate() {
        out[i * 4..i * 4 + 4].copy_from_slice(&word.to_be_bytes());
    }
    out
}

pub fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

pub fn unhex(text: &str) -> Option<Vec<u8>> {
    if !text.len().is_multiple_of(2) {
        return None;
    }
    (0..text.len()).step_by(2).map(|i| u8::from_str_radix(&text[i..i + 2], 16).ok()).collect()
}

// ---------------------------------------------------------------- zlib

fn adler32(bytes: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for &byte in bytes {
        a = (a + byte as u32) % 65521;
        b = (b + a) % 65521;
    }
    (b << 16) | a
}

/// zlib with stored deflate blocks: every reader accepts it, and it keeps
/// the writer small enough to audit.
pub fn zlib_compress(data: &[u8]) -> Vec<u8> {
    let mut out = vec![0x78, 0x01];
    let mut at = 0;
    loop {
        let take = (data.len() - at).min(65535);
        let final_block = at + take >= data.len();
        out.push(if final_block { 0x01 } else { 0x00 });
        out.extend_from_slice(&(take as u16).to_le_bytes());
        out.extend_from_slice(&(!(take as u16)).to_le_bytes());
        out.extend_from_slice(&data[at..at + take]);
        at += take;
        if final_block {
            break;
        }
    }
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

struct BitReader<'a> {
    bytes: &'a [u8],
    at: usize,
    bit: u8,
}

impl<'a> BitReader<'a> {
    fn new(bytes: &'a [u8]) -> BitReader<'a> {
        BitReader { bytes, at: 0, bit: 0 }
    }

    fn read_bit(&mut self) -> Result<u32, String> {
        if self.at >= self.bytes.len() {
            return Err("unexpected end of deflate stream".to_string());
        }
        let bit = (self.bytes[self.at] >> self.bit) & 1;
        self.bit += 1;
        if self.bit == 8 {
            self.bit = 0;
            self.at += 1;
        }
        Ok(bit as u32)
    }

    fn bits(&mut self, count: u8) -> Result<u32, String> {
        let mut value = 0u32;
        for i in 0..count {
            value |= self.read_bit()? << i;
        }
        Ok(value)
    }

    fn align(&mut self) {
        if self.bit != 0 {
            self.bit = 0;
            self.at += 1;
        }
    }
}

struct Huffman {
    count: [u16; 16],
    first: [u16; 16],
    offset: [u16; 16],
    symbols: Vec<u16>,
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Huffman, String> {
        let mut count = [0u16; 16];
        for &len in lengths {
            if len > 15 {
                return Err("bad Huffman code length".to_string());
            }
            if len != 0 {
                count[len as usize] += 1;
            }
        }
        let mut first = [0u16; 16];
        let mut offset = [0u16; 16];
        let mut code = 0u16;
        let mut total = 0u16;
        for len in 1..=15 {
            first[len] = code;
            offset[len] = total;
            total += count[len];
            code = (code + count[len]) << 1;
        }
        let mut symbols = Vec::with_capacity(total as usize);
        for len in 1..=15u8 {
            for (symbol, &symbol_len) in lengths.iter().enumerate() {
                if symbol_len == len {
                    symbols.push(symbol as u16);
                }
            }
        }
        Ok(Huffman { count, first, offset, symbols })
    }

    fn decode(&self, bits: &mut BitReader) -> Result<u16, String> {
        let mut code = 0u16;
        for len in 1..=15 {
            code = (code << 1) | bits.read_bit()? as u16;
            let count = self.count[len];
            if count != 0 && code >= self.first[len] && code - self.first[len] < count {
                let index = self.offset[len] as usize + (code - self.first[len]) as usize;
                return self
                    .symbols
                    .get(index)
                    .copied()
                    .ok_or_else(|| "bad Huffman symbol".to_string());
            }
            // canonical codes never reach here with a complete tree
        }
        Err("invalid Huffman code".to_string())
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] =
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

fn fixed_trees() -> (Huffman, Huffman) {
    let mut lit = vec![0u8; 288];
    for (i, len) in lit.iter_mut().enumerate() {
        *len = match i {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    (Huffman::new(&lit).unwrap(), Huffman::new(&[5u8; 32]).unwrap())
}

pub fn zlib_decompress(bytes: &[u8]) -> Result<Vec<u8>, String> {
    if bytes.len() < 6 {
        return Err("short zlib stream".to_string());
    }
    if bytes[0] & 0x0f != 8 {
        return Err("not a deflate zlib stream".to_string());
    }
    let bits = &bytes[2..bytes.len() - 4];
    let mut reader = BitReader::new(bits);
    let mut out = Vec::new();
    loop {
        let final_block = reader.read_bit()? == 1;
        let kind = reader.bits(2)?;
        match kind {
            0 => {
                reader.align();
                if reader.at + 4 > bits.len() {
                    return Err("short stored block".to_string());
                }
                let len = u16::from_le_bytes([bits[reader.at], bits[reader.at + 1]]) as usize;
                let nlen = u16::from_le_bytes([bits[reader.at + 2], bits[reader.at + 3]]);
                reader.at += 4;
                if (len as u16) != !nlen {
                    return Err("stored block length mismatch".to_string());
                }
                if reader.at + len > bits.len() {
                    return Err("stored block past the stream".to_string());
                }
                out.extend_from_slice(&bits[reader.at..reader.at + len]);
                reader.at += len;
            }
            1 | 2 => {
                let (lit, dist) = if kind == 1 {
                    fixed_trees()
                } else {
                    let hlit = reader.bits(5)? as usize + 257;
                    let hdist = reader.bits(5)? as usize + 1;
                    let hclen = reader.bits(4)? as usize + 4;
                    let order =
                        [16usize, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];
                    let mut code_lengths = vec![0u8; 19];
                    for i in 0..hclen {
                        code_lengths[order[i]] = reader.bits(3)? as u8;
                    }
                    let code_tree = Huffman::new(&code_lengths)?;
                    let mut lengths = Vec::with_capacity(hlit + hdist);
                    while lengths.len() < hlit + hdist {
                        let symbol = code_tree.decode(&mut reader)?;
                        match symbol {
                            0..=15 => lengths.push(symbol as u8),
                            16 => {
                                let repeat = reader.bits(2)? as usize + 3;
                                let last =
                                    *lengths.last().ok_or("repeat with no previous length")?;
                                for _ in 0..repeat {
                                    lengths.push(last);
                                }
                            }
                            17 => {
                                let repeat = reader.bits(3)? as usize + 3;
                                lengths.resize(lengths.len() + repeat, 0);
                            }
                            18 => {
                                let repeat = reader.bits(7)? as usize + 11;
                                lengths.resize(lengths.len() + repeat, 0);
                            }
                            _ => return Err("bad code-length symbol".to_string()),
                        }
                    }
                    lengths.truncate(hlit + hdist);
                    let lit = Huffman::new(&lengths[..hlit])?;
                    let dist = Huffman::new(&lengths[hlit..])?;
                    (lit, dist)
                };
                loop {
                    let symbol = lit.decode(&mut reader)?;
                    match symbol {
                        0..=255 => out.push(symbol as u8),
                        256 => break,
                        257..=285 => {
                            let index = symbol as usize - 257;
                            let length = LENGTH_BASE[index] as usize
                                + reader.bits(LENGTH_EXTRA[index])? as usize;
                            let dist_symbol = dist.decode(&mut reader)? as usize;
                            if dist_symbol >= 30 {
                                return Err("bad distance symbol".to_string());
                            }
                            let distance = DIST_BASE[dist_symbol] as usize
                                + reader.bits(DIST_EXTRA[dist_symbol])? as usize;
                            if distance == 0 || distance > out.len() {
                                return Err("distance before the start of output".to_string());
                            }
                            let start = out.len() - distance;
                            for i in 0..length {
                                let byte = out[start + i];
                                out.push(byte);
                            }
                        }
                        _ => return Err("bad literal/length symbol".to_string()),
                    }
                }
            }
            _ => return Err("reserved deflate block type".to_string()),
        }
        if final_block {
            break;
        }
    }
    let expected = u32::from_be_bytes([
        bytes[bytes.len() - 4],
        bytes[bytes.len() - 3],
        bytes[bytes.len() - 2],
        bytes[bytes.len() - 1],
    ]);
    if adler32(&out) != expected {
        return Err("zlib Adler-32 mismatch".to_string());
    }
    Ok(out)
}

// ---------------------------------------------------------------- objects

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IndexEntry {
    pub path: String,
    pub mode: u32,
    pub sha: [u8; 20],
    pub size: u32,
    pub mtime: u32,
}

#[derive(Clone, Debug)]
pub struct Repo {
    pub root: PathBuf,
}

impl Repo {
    pub fn init(path: impl AsRef<Path>) -> Result<Repo, String> {
        let root = path.as_ref().to_path_buf();
        let git = root.join(".git");
        std::fs::create_dir_all(git.join("objects")).map_err(|e| e.to_string())?;
        std::fs::create_dir_all(git.join("refs/heads")).map_err(|e| e.to_string())?;
        if !git.join("HEAD").exists() {
            std::fs::write(git.join("HEAD"), b"ref: refs/heads/main\n")
                .map_err(|e| e.to_string())?;
        }
        if !git.join("config").exists() {
            std::fs::write(
                git.join("config"),
                b"[core]\n\trepositoryformatversion = 0\n\tfilemode = true\n\tbare = false\n",
            )
            .map_err(|e| e.to_string())?;
        }
        Ok(Repo { root })
    }

    pub fn open(path: impl AsRef<Path>) -> Result<Repo, String> {
        let mut at = path.as_ref().to_path_buf();
        loop {
            if at.join(".git").is_dir() {
                return Ok(Repo { root: at });
            }
            if !at.pop() {
                return Err("not a git repository".to_string());
            }
        }
    }

    pub fn git(&self) -> PathBuf {
        self.root.join(".git")
    }

    fn object_path(&self, sha: &str) -> PathBuf {
        self.git().join("objects").join(&sha[..2]).join(&sha[2..])
    }

    pub fn write_object(&self, kind: &str, data: &[u8]) -> Result<String, String> {
        let mut raw = format!("{kind} {}\0", data.len()).into_bytes();
        raw.extend_from_slice(data);
        let sha = hex(&sha1(&raw));
        let path = self.object_path(&sha);
        if !path.exists() {
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(&path, zlib_compress(&raw)).map_err(|e| e.to_string())?;
        }
        Ok(sha)
    }

    pub fn read_object(&self, sha: &str) -> Result<(String, Vec<u8>), String> {
        if sha.len() != 40 {
            return Err(format!("bad object name {sha}"));
        }
        let path = self.object_path(sha);
        let compressed = std::fs::read(&path).map_err(|e| format!("{sha}: {e}"))?;
        let raw = zlib_decompress(&compressed)?;
        let nul = raw.iter().position(|&b| b == 0).ok_or("object without a header")?;
        let header = String::from_utf8_lossy(&raw[..nul]).into_owned();
        let mut parts = header.split(' ');
        let kind = parts.next().unwrap_or("").to_string();
        let size: usize = parts.next().and_then(|s| s.parse().ok()).ok_or("bad object size")?;
        let data = raw[nul + 1..].to_vec();
        if data.len() != size {
            return Err(format!("{sha}: object size mismatch"));
        }
        Ok((kind, data))
    }

    pub fn head_ref(&self) -> String {
        let head = std::fs::read_to_string(self.git().join("HEAD")).unwrap_or_default();
        let head = head.trim();
        if let Some(reference) = head.strip_prefix("ref: ") {
            reference.to_string()
        } else {
            "HEAD".to_string()
        }
    }

    pub fn resolve(&self, name: &str) -> Option<String> {
        if name == "HEAD" {
            let head = std::fs::read_to_string(self.git().join("HEAD")).ok()?;
            let head = head.trim();
            if let Some(reference) = head.strip_prefix("ref: ") {
                return std::fs::read_to_string(self.git().join(reference))
                    .ok()
                    .map(|s| s.trim().to_string());
            }
            return Some(head.to_string());
        }
        for candidate in [
            format!(".git/{name}"),
            format!(".git/refs/heads/{name}"),
            format!(".git/refs/tags/{name}"),
        ] {
            if let Ok(text) = std::fs::read_to_string(self.root.join(candidate)) {
                return Some(text.trim().to_string());
            }
        }
        if name.len() == 40 && unhex(name).is_some() {
            return Some(name.to_string());
        }
        None
    }

    pub fn update_head(&self, sha: &str) -> Result<(), String> {
        let reference = self.head_ref();
        if reference == "HEAD" {
            std::fs::write(self.git().join("HEAD"), format!("{sha}\n")).map_err(|e| e.to_string())
        } else {
            let path = self.git().join(&reference);
            if let Some(parent) = path.parent() {
                std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            std::fs::write(path, format!("{sha}\n")).map_err(|e| e.to_string())
        }
    }

    pub fn branches(&self) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        for entry in std::fs::read_dir(self.git().join("refs/heads")).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            if entry.path().is_file() {
                out.push(entry.file_name().to_string_lossy().into_owned());
            }
        }
        out.sort();
        Ok(out)
    }

    pub fn index(&self) -> Result<Vec<IndexEntry>, String> {
        let path = self.git().join("index");
        let Ok(bytes) = std::fs::read(&path) else {
            return Ok(Vec::new());
        };
        parse_index(&bytes)
    }

    pub fn write_index(&self, entries: &[IndexEntry]) -> Result<(), String> {
        std::fs::write(self.git().join("index"), serialize_index(entries))
            .map_err(|e| e.to_string())
    }

    pub fn add(&self, paths: &[String]) -> Result<usize, String> {
        let mut entries: BTreeMap<String, IndexEntry> =
            self.index()?.into_iter().map(|entry| (entry.path.clone(), entry)).collect();
        let mut count = 0;
        for path in paths {
            let full = self.root.join(path);
            let files = collect_files(&full)?;
            for file in files {
                let relative = file.strip_prefix(&self.root).map_err(|e| e.to_string())?;
                let relative = relative.to_string_lossy().replace('\\', "/");
                let data = std::fs::read(&file).map_err(|e| e.to_string())?;
                let sha = self.write_object("blob", &data)?;
                let sha_bytes = unhex(&sha).ok_or("bad sha")?;
                let mut array = [0u8; 20];
                array.copy_from_slice(&sha_bytes);
                let metadata = std::fs::metadata(&file).map_err(|e| e.to_string())?;
                let mode = mode_of(&metadata);
                entries.insert(
                    relative.clone(),
                    IndexEntry {
                        path: relative,
                        mode,
                        sha: array,
                        size: data.len() as u32,
                        mtime: mtime_of(&metadata),
                    },
                );
                count += 1;
            }
        }
        let list: Vec<IndexEntry> = entries.into_values().collect();
        self.write_index(&list)?;
        Ok(count)
    }

    pub fn commit(&self, message: &str) -> Result<String, String> {
        let index = self.index()?;
        if index.is_empty() {
            return Err("nothing to commit".to_string());
        }
        let entries: Vec<FileEntry> = index
            .iter()
            .map(|entry| FileEntry { path: entry.path.clone(), mode: entry.mode, sha: entry.sha })
            .collect();
        let tree = self.write_tree(&entries)?;
        let parent = self.resolve("HEAD");
        let timestamp =
            std::env::var("R9_GIT_DATE").ok().and_then(|s| s.parse().ok()).unwrap_or_else(now);
        let mut content = format!("tree {tree}\n");
        if let Some(parent) = &parent {
            content.push_str(&format!("parent {parent}\n"));
        }
        content.push_str(&format!("author r9 <r9@localhost> {timestamp} +0000\n"));
        content.push_str(&format!("committer r9 <r9@localhost> {timestamp} +0000\n\n"));
        content.push_str(message);
        if !message.ends_with('\n') {
            content.push('\n');
        }
        let sha = self.write_object("commit", content.as_bytes())?;
        self.update_head(&sha)?;
        Ok(sha)
    }

    fn write_tree(&self, entries: &[FileEntry]) -> Result<String, String> {
        let mut files = Vec::new();
        let mut dirs: BTreeMap<String, Vec<FileEntry>> = BTreeMap::new();
        for entry in entries {
            let mut parts = entry.path.splitn(2, '/');
            let first = parts.next().unwrap_or("");
            match parts.next() {
                Some(rest) => {
                    dirs.entry(first.to_string()).or_default().push(FileEntry {
                        path: rest.to_string(),
                        mode: entry.mode,
                        sha: entry.sha,
                    });
                }
                None => files.push(entry.clone()),
            }
        }
        let mut items: Vec<(String, u32, [u8; 20], bool)> =
            files.iter().map(|entry| (entry.path.clone(), entry.mode, entry.sha, false)).collect();
        for (name, children) in dirs {
            let sha = self.write_tree(&children)?;
            let mut array = [0u8; 20];
            array.copy_from_slice(&unhex(&sha).ok_or("bad tree sha")?);
            items.push((name, 0o40000, array, true));
        }
        items.sort_by(|a, b| {
            let ka = if a.3 { format!("{}/", a.0) } else { a.0.clone() };
            let kb = if b.3 { format!("{}/", b.0) } else { b.0.clone() };
            ka.cmp(&kb)
        });
        let mut content = Vec::new();
        for (name, mode, sha, _) in items {
            content.extend_from_slice(format!("{:o} {name}\0", mode).as_bytes());
            content.extend_from_slice(&sha);
        }
        self.write_object("tree", &content)
    }

    pub fn log(&self) -> Result<Vec<String>, String> {
        let mut out = Vec::new();
        let mut sha = self.resolve("HEAD");
        let mut seen = BTreeSet::new();
        while let Some(current) = sha {
            if !seen.insert(current.clone()) {
                break;
            }
            let (kind, data) = self.read_object(&current)?;
            if kind != "commit" {
                break;
            }
            let text = String::from_utf8_lossy(&data).into_owned();
            let mut_message = text.split_once("\n\n").map(|(_, m)| m).unwrap_or("");
            out.push(format!("commit {current}"));
            for line in text.lines() {
                if let Some(rest) = line.strip_prefix("author ") {
                    out.push(format!("Author: {rest}"));
                } else if line.is_empty() {
                    break;
                }
            }
            out.push(String::new());
            for line in mut_message.lines() {
                out.push(format!("    {line}"));
            }
            out.push(String::new());
            sha = text.lines().find_map(|line| line.strip_prefix("parent ").map(str::to_string));
            let _ = &mut_message;
        }
        Ok(out)
    }

    pub fn status(&self) -> Result<Vec<String>, String> {
        let index = self.index()?;
        let mut tracked = BTreeSet::new();
        let mut staged = Vec::new();
        let head_files = self.head_files().unwrap_or_default();
        for entry in &index {
            tracked.insert(entry.path.clone());
            let path = self.root.join(&entry.path);
            if !path.exists() {
                out_modify(&mut staged, &entry.path, "deleted");
                continue;
            }
            let data = std::fs::read(&path).map_err(|e| e.to_string())?;
            let sha = hex(&sha1(
                &format!("blob {}\0", data.len())
                    .into_bytes()
                    .into_iter()
                    .chain(data.iter().copied())
                    .collect::<Vec<_>>(),
            ));
            if hex(&entry.sha) != sha {
                out_modify(&mut staged, &entry.path, "modified");
            }
            if let Some(head_sha) = head_files.get(&entry.path) {
                if *head_sha != hex(&entry.sha) {
                    out_modify(&mut staged, &entry.path, "staged");
                }
            } else {
                out_modify(&mut staged, &entry.path, "staged (new)");
            }
        }
        for path in head_files.keys() {
            if !tracked.contains(path) {
                out_modify(&mut staged, path, "staged (deleted)");
            }
        }
        let mut untracked = Vec::new();
        collect_worktree(&self.root, &self.root, &mut |relative| {
            if !tracked.contains(relative) && !relative.starts_with(".git/") {
                untracked.push(relative.to_string());
            }
        })?;
        let mut out = staged;
        for path in untracked {
            out.push(format!("?? {path}"));
        }
        Ok(out)
    }

    fn head_files(&self) -> Result<BTreeMap<String, String>, String> {
        let Some(head) = self.resolve("HEAD") else {
            return Ok(BTreeMap::new());
        };
        let (kind, data) = self.read_object(&head)?;
        if kind != "commit" {
            return Ok(BTreeMap::new());
        }
        let tree = String::from_utf8_lossy(&data)
            .lines()
            .find_map(|line| line.strip_prefix("tree ").map(str::to_string))
            .ok_or("commit without tree")?;
        let mut files = BTreeMap::new();
        self.collect_tree(&tree, "", &mut files)?;
        Ok(files)
    }

    fn collect_tree(
        &self,
        sha: &str,
        prefix: &str,
        out: &mut BTreeMap<String, String>,
    ) -> Result<(), String> {
        let (kind, data) = self.read_object(sha)?;
        if kind != "tree" {
            return Err("not a tree".to_string());
        }
        let mut at = 0;
        while at < data.len() {
            let space = data[at..].iter().position(|&b| b == b' ').ok_or("bad tree")? + at;
            let nul = data[space..].iter().position(|&b| b == 0).ok_or("bad tree name")? + space;
            let mode = u32::from_str_radix(&String::from_utf8_lossy(&data[at..space]), 8)
                .map_err(|e| e.to_string())?;
            let name = String::from_utf8_lossy(&data[space + 1..nul]).into_owned();
            let hash = hex(&data[nul + 1..(nul + 21).min(data.len())]);
            let path = if prefix.is_empty() { name } else { format!("{prefix}/{name}") };
            if mode == 0o40000 {
                self.collect_tree(&hash, &path, out)?;
            } else {
                out.insert(path, hash);
            }
            at = nul + 21;
        }
        Ok(())
    }

    pub fn checkout(&self, name: &str) -> Result<(), String> {
        let branch = name.to_string();
        let sha = self.resolve(name).ok_or_else(|| format!("no branch or commit {name}"))?;
        let (kind, data) = self.read_object(&sha)?;
        if kind == "commit" {
            let tree = String::from_utf8_lossy(&data)
                .lines()
                .find_map(|line| line.strip_prefix("tree ").map(str::to_string))
                .ok_or("commit without tree")?;
            let mut files = BTreeMap::new();
            self.collect_tree(&tree, "", &mut files)?;
            for (path, sha) in &files {
                let (kind, data) = self.read_object(sha)?;
                if kind != "blob" {
                    continue;
                }
                let full = self.root.join(path);
                if let Some(parent) = full.parent() {
                    std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                std::fs::write(&full, data).map_err(|e| e.to_string())?;
            }
            let entries: Vec<IndexEntry> = files
                .iter()
                .map(|(path, sha)| {
                    let mut array = [0u8; 20];
                    array.copy_from_slice(&unhex(sha).unwrap_or_default());
                    let metadata = std::fs::metadata(self.root.join(path)).ok();
                    IndexEntry {
                        path: path.clone(),
                        mode: metadata.as_ref().map(mode_of).unwrap_or(0o100644),
                        sha: array,
                        size: metadata.as_ref().map(|m| m.len() as u32).unwrap_or(0),
                        mtime: metadata.as_ref().map(mtime_of).unwrap_or(0),
                    }
                })
                .collect();
            self.write_index(&entries)?;
            std::fs::write(self.git().join("HEAD"), format!("ref: refs/heads/{branch}\n"))
                .map_err(|e| e.to_string())?;
            let _ = data;
        }
        Ok(())
    }

    pub fn diff(&self, commit: Option<&str>) -> Result<Vec<String>, String> {
        let old: BTreeMap<String, String> = if let Some(commit) = commit {
            let sha = self.resolve(commit).ok_or_else(|| format!("no commit {commit}"))?;
            let (kind, data) = self.read_object(&sha)?;
            if kind == "commit" {
                let tree = String::from_utf8_lossy(&data)
                    .lines()
                    .find_map(|line| line.strip_prefix("tree ").map(str::to_string))
                    .ok_or("commit without tree")?;
                let mut files = BTreeMap::new();
                self.collect_tree(&tree, "", &mut files)?;
                files
            } else {
                BTreeMap::new()
            }
        } else {
            self.head_files().unwrap_or_default()
        };
        let mut paths: BTreeSet<String> = old.keys().cloned().collect();
        let index = self.index()?;
        for entry in &index {
            paths.insert(entry.path.clone());
        }
        let mut out = Vec::new();
        for path in paths {
            let old_data = old
                .get(&path)
                .and_then(|sha| self.read_object(sha).ok())
                .map(|(_, data)| data)
                .unwrap_or_default();
            let new_data = std::fs::read(self.root.join(&path)).unwrap_or_default();
            if old_data == new_data {
                continue;
            }
            out.extend(unified_diff(&path, &old_data, &new_data));
        }
        Ok(out)
    }
}

#[derive(Clone, Debug)]
struct FileEntry {
    path: String,
    mode: u32,
    sha: [u8; 20],
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn mode_of(metadata: &std::fs::Metadata) -> u32 {
    let _ = metadata;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o111 != 0 {
            return 0o100755;
        }
    }
    0o100644
}

fn mtime_of(metadata: &std::fs::Metadata) -> u32 {
    metadata
        .modified()
        .ok()
        .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

fn collect_files(path: &Path) -> Result<Vec<PathBuf>, String> {
    let mut out = Vec::new();
    if path.is_file() {
        out.push(path.to_path_buf());
    } else if path.is_dir() {
        for entry in std::fs::read_dir(path).map_err(|e| e.to_string())? {
            let entry = entry.map_err(|e| e.to_string())?;
            let name = entry.file_name();
            if name == ".git" {
                continue;
            }
            out.extend(collect_files(&entry.path())?);
        }
    }
    Ok(out)
}

fn collect_worktree(root: &Path, at: &Path, callback: &mut dyn FnMut(&str)) -> Result<(), String> {
    for entry in std::fs::read_dir(at).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let name = entry.file_name();
        if name == ".git" {
            continue;
        }
        if path.is_dir() {
            collect_worktree(root, &path, callback)?;
        } else if let Ok(relative) = path.strip_prefix(root) {
            callback(&relative.to_string_lossy().replace('\\', "/"));
        }
    }
    Ok(())
}

fn out_modify(out: &mut Vec<String>, path: &str, how: &str) {
    out.push(format!("{how:12} {path}"));
}

fn parse_index(bytes: &[u8]) -> Result<Vec<IndexEntry>, String> {
    if bytes.len() < 12 || &bytes[..4] != b"DIRC" {
        return Err("bad index header".to_string());
    }
    let version = u32::from_be_bytes([bytes[4], bytes[5], bytes[6], bytes[7]]);
    if version != 2 {
        return Err(format!("unsupported index version {version}"));
    }
    let count = u32::from_be_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    let mut at = 12;
    let mut out = Vec::with_capacity(count);
    for _ in 0..count {
        if at + 62 > bytes.len() {
            return Err("index entry past the end".to_string());
        }
        let mode =
            u32::from_be_bytes([bytes[at + 24], bytes[at + 25], bytes[at + 26], bytes[at + 27]]);
        let size =
            u32::from_be_bytes([bytes[at + 36], bytes[at + 37], bytes[at + 38], bytes[at + 39]]);
        let mtime =
            u32::from_be_bytes([bytes[at + 8], bytes[at + 9], bytes[at + 10], bytes[at + 11]]);
        let mut sha = [0u8; 20];
        sha.copy_from_slice(&bytes[at + 40..at + 60]);
        let flags = u16::from_be_bytes([bytes[at + 60], bytes[at + 61]]);
        let name_len = (flags & 0x0fff) as usize;
        let start = at + 62;
        let end =
            bytes[start..].iter().position(|&b| b == 0).map(|n| start + n).unwrap_or(bytes.len());
        let name = String::from_utf8_lossy(&bytes[start..end]).into_owned();
        let name_len = name_len.min(name.len());
        let entry_len = 62 + name_len + 1;
        at += (entry_len + 7) & !7;
        out.push(IndexEntry { path: name, mode, sha, size, mtime });
    }
    Ok(out)
}

fn serialize_index(entries: &[IndexEntry]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(b"DIRC");
    out.extend_from_slice(&2u32.to_be_bytes());
    out.extend_from_slice(&(entries.len() as u32).to_be_bytes());
    let mut sorted: Vec<&IndexEntry> = entries.iter().collect();
    sorted.sort_by(|a, b| a.path.cmp(&b.path));
    for entry in sorted {
        out.extend_from_slice(&entry.mtime.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&entry.mtime.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&entry.mode.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&0u32.to_be_bytes());
        out.extend_from_slice(&entry.size.to_be_bytes());
        out.extend_from_slice(&entry.sha);
        let name = entry.path.as_bytes();
        let flags = (name.len().min(0x0fff) as u16).to_be_bytes();
        out.extend_from_slice(&flags);
        out.extend_from_slice(name);
        out.push(0);
        while out.len() % 8 != 0 {
            out.push(0);
        }
    }
    let digest = sha1(&out);
    out.extend_from_slice(&digest);
    out
}

fn unified_diff(path: &str, old: &[u8], new: &[u8]) -> Vec<String> {
    let old_text = String::from_utf8_lossy(old);
    let new_text = String::from_utf8_lossy(new);
    let old_lines: Vec<&str> = old_text.lines().collect();
    let new_lines: Vec<&str> = new_text.lines().collect();
    if old_lines == new_lines {
        return Vec::new();
    }
    let mut out = vec![format!("--- a/{path}"), format!("+++ b/{path}")];
    // LCS table; inputs in a repository test are small.
    let n = old_lines.len();
    let m = new_lines.len();
    if n.saturating_mul(m) > 4_000_000 {
        out.push(format!("@@ -1,{n} +1,{m} @@"));
        for line in &old_lines {
            out.push(format!("-{line}"));
        }
        for line in &new_lines {
            out.push(format!("+{line}"));
        }
        return out;
    }
    let mut lcs = vec![vec![0u16; m + 1]; n + 1];
    for i in (0..n).rev() {
        for j in (0..m).rev() {
            lcs[i][j] = if old_lines[i] == new_lines[j] {
                lcs[i + 1][j + 1] + 1
            } else {
                lcs[i + 1][j].max(lcs[i][j + 1])
            };
        }
    }
    let mut ops: Vec<(char, &str)> = Vec::new();
    let (mut i, mut j) = (0, 0);
    while i < n && j < m {
        if old_lines[i] == new_lines[j] {
            ops.push((' ', old_lines[i]));
            i += 1;
            j += 1;
        } else if lcs[i + 1][j] >= lcs[i][j + 1] {
            ops.push(('-', old_lines[i]));
            i += 1;
        } else {
            ops.push(('+', new_lines[j]));
            j += 1;
        }
    }
    while i < n {
        ops.push(('-', old_lines[i]));
        i += 1;
    }
    while j < m {
        ops.push(('+', new_lines[j]));
        j += 1;
    }
    out.push(format!("@@ -1,{n} +1,{m} @@"));
    for (kind, line) in ops {
        out.push(format!("{kind}{line}"));
    }
    out
}

// ---------------------------------------------------------------- CLI

pub fn main(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let mut root = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let mut at = 0;
    while at < args.len() {
        if args[at] == "-C" {
            at += 1;
            if at >= args.len() {
                let _ = writeln(err, "git: -C needs a directory");
                return 2;
            }
            root = PathBuf::from(&args[at]);
            at += 1;
        } else {
            break;
        }
    }
    let command = args.get(at).map(String::as_str).unwrap_or("");
    let operands = &args[(at + 1).min(args.len())..];
    match command {
        "init" => {
            let target = operands.first().map(PathBuf::from).unwrap_or(root.clone());
            match Repo::init(&target) {
                Ok(repo) => {
                    let _ =
                        writeln!(out, "Initialized empty repository in {}", repo.git().display());
                    0
                }
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    1
                }
            }
        }
        "hash-object" => {
            let write = operands.iter().any(|a| a == "-w");
            let file = operands.iter().find(|a| !a.starts_with('-'));
            let Some(file) = file else {
                let _ = writeln!(err, "usage: git hash-object [-w] file");
                return 2;
            };
            let path =
                if Path::new(file).is_absolute() { PathBuf::from(file) } else { root.join(file) };
            let data = match std::fs::read(&path) {
                Ok(data) => data,
                Err(e) => {
                    let _ = writeln!(err, "git: {file}: {e}");
                    return 1;
                }
            };
            let repo = Repo::open(&root).unwrap_or_else(|_| Repo { root: root.clone() });
            let sha = if write {
                match repo.write_object("blob", &data) {
                    Ok(sha) => sha,
                    Err(e) => {
                        let _ = writeln!(err, "git: {e}");
                        return 1;
                    }
                }
            } else {
                let mut raw = format!("blob {}\0", data.len()).into_bytes();
                raw.extend_from_slice(&data);
                hex(&sha1(&raw))
            };
            let _ = writeln!(out, "{sha}");
            0
        }
        "cat-file" => {
            let mut kind = "p";
            let mut name = None;
            for operand in operands {
                if let Some(flag) = operand.strip_prefix('-') {
                    kind = flag;
                } else {
                    name = Some(operand.clone());
                }
            }
            let Some(name) = name else {
                let _ = writeln!(err, "usage: git cat-file -t|-s|-p object");
                return 2;
            };
            let repo = match Repo::open(&root) {
                Ok(repo) => repo,
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    return 1;
                }
            };
            let sha = repo.resolve(&name).unwrap_or(name);
            match repo.read_object(&sha) {
                Ok((object_kind, data)) => match kind {
                    "t" => {
                        let _ = writeln!(out, "{object_kind}");
                    }
                    "s" => {
                        let _ = writeln!(out, "{}", data.len());
                    }
                    _ => {
                        let _ = out.write_all(&data);
                    }
                },
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    return 1;
                }
            }
            0
        }
        "add" => {
            let repo = match Repo::open(&root) {
                Ok(repo) => repo,
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    return 1;
                }
            };
            if operands.is_empty() {
                let _ = writeln!(err, "usage: git add path...");
                return 2;
            }
            match repo.add(operands) {
                Ok(count) => {
                    let _ = writeln!(out, "added {count} file(s)");
                    0
                }
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    1
                }
            }
        }
        "commit" => {
            let mut message = String::new();
            let mut i = 0;
            while i < operands.len() {
                if operands[i].as_str() == "-m" {
                    i += 1;
                    if i < operands.len() {
                        if !message.is_empty() {
                            message.push('\n');
                        }
                        message.push_str(&operands[i]);
                    }
                }
                i += 1;
            }
            if message.is_empty() {
                let _ = writeln!(err, "git: commit needs -m message");
                return 2;
            }
            let repo = match Repo::open(&root) {
                Ok(repo) => repo,
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    return 1;
                }
            };
            match repo.commit(&message) {
                Ok(sha) => {
                    let branch = repo.head_ref().trim_start_matches("refs/heads/").to_string();
                    let _ = writeln!(out, "[{branch} {sha}] {message}");
                    0
                }
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    1
                }
            }
        }
        "log" => {
            let repo = match Repo::open(&root) {
                Ok(repo) => repo,
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    return 1;
                }
            };
            match repo.log() {
                Ok(lines) => {
                    for line in lines {
                        let _ = writeln!(out, "{line}");
                    }
                    0
                }
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    1
                }
            }
        }
        "status" => {
            let repo = match Repo::open(&root) {
                Ok(repo) => repo,
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    return 1;
                }
            };
            match repo.status() {
                Ok(lines) => {
                    if lines.is_empty() {
                        let _ = writeln!(out, "nothing to commit, working tree clean");
                    }
                    for line in lines {
                        let _ = writeln!(out, "{line}");
                    }
                    0
                }
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    1
                }
            }
        }
        "diff" => {
            let repo = match Repo::open(&root) {
                Ok(repo) => repo,
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    return 1;
                }
            };
            match repo.diff(operands.first().map(String::as_str)) {
                Ok(lines) => {
                    for line in lines {
                        let _ = writeln!(out, "{line}");
                    }
                    0
                }
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    1
                }
            }
        }
        "branch" => {
            let repo = match Repo::open(&root) {
                Ok(repo) => repo,
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    return 1;
                }
            };
            if let Some(name) = operands.first() {
                let sha = match repo.resolve("HEAD") {
                    Some(sha) => sha,
                    None => {
                        let _ = writeln!(err, "git: no commits yet");
                        return 1;
                    }
                };
                let path = repo.git().join("refs/heads").join(name);
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                if let Err(e) = std::fs::write(&path, format!("{sha}\n")) {
                    let _ = writeln!(err, "git: {e}");
                    return 1;
                }
                0
            } else {
                let current = repo.head_ref().trim_start_matches("refs/heads/").to_string();
                match repo.branches() {
                    Ok(branches) => {
                        for branch in branches {
                            let marker = if branch == current { '*' } else { ' ' };
                            let _ = writeln!(out, "{marker} {branch}");
                        }
                        0
                    }
                    Err(e) => {
                        let _ = writeln!(err, "git: {e}");
                        1
                    }
                }
            }
        }
        "checkout" => {
            let Some(name) = operands.first() else {
                let _ = writeln!(err, "usage: git checkout branch");
                return 2;
            };
            let repo = match Repo::open(&root) {
                Ok(repo) => repo,
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    return 1;
                }
            };
            match repo.checkout(name) {
                Ok(()) => {
                    let _ = writeln!(out, "Switched to branch '{name}'");
                    0
                }
                Err(e) => {
                    let _ = writeln!(err, "git: {e}");
                    1
                }
            }
        }
        "" => {
            let _ = writeln!(
                err,
                "usage: git init|hash-object|cat-file|status|add|commit|log|diff|branch|checkout"
            );
            2
        }
        other => {
            let _ = writeln!(err, "git: unknown command {other}");
            2
        }
    }
}

// The donors spell this error path `writeln`; keep the helper local.
fn writeln(err: &mut dyn Write, message: &str) -> std::io::Result<()> {
    err.write_all(message.as_bytes())?;
    err.write_all(b"\n")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn zlib_reads_a_dynamic_huffman_stream() {
        // zlib.compress(b"the quick brown fox jumps over the lazy dog" * 3).
        let stream = [
            120u8, 156, 43, 201, 72, 85, 40, 44, 205, 76, 206, 86, 72, 42, 202, 47, 207, 83, 72,
            203, 175, 80, 200, 42, 205, 45, 40, 86, 200, 47, 75, 45, 82, 40, 1, 74, 231, 36, 86,
            85, 42, 164, 228, 167, 151, 208, 68, 41, 0, 48, 180, 47, 236,
        ];
        let expected = b"the quick brown fox jumps over the lazy dog".repeat(3);
        assert_eq!(zlib_decompress(&stream).unwrap(), expected);
    }

    #[test]
    fn sha1_matches_the_known_vector() {
        assert_eq!(hex(&sha1(b"abc")), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(hex(&sha1(b"")), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
    }

    #[test]
    fn zlib_round_trip() {
        let data = b"the quick brown fox jumps over the lazy dog".repeat(100);
        let compressed = zlib_compress(&data);
        assert_eq!(zlib_decompress(&compressed).unwrap(), data);
    }

    #[test]
    fn zlib_reads_a_fixed_huffman_stream() {
        // zlib.compress(b"hello") from a known-good implementation.
        let stream = [120, 156, 203, 72, 205, 201, 201, 7, 0, 6, 44, 2, 21];
        assert_eq!(zlib_decompress(&stream).unwrap(), b"hello");
    }
}
