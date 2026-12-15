//! vac — directory trees packed into r9 Venti blocks.
//!
//! Every block is content-addressed by [`venti::score::score_of`] (BLAKE3
//! over the plaintext).  A directory block names its children; a file's
//! node names a pointer block of data-chunk scores.  [`pack`] walks a host
//! tree into a [`BlockSink`] and answers the root score; [`unpack`] writes
//! a score's tree back out; [`VacFs`] serves it over 9P2000.
//!
//! The block payloads carry a four-byte `VAC1` tag and a kind byte, so a
//! block fetched under the wrong score or type is refused.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};

use venti::blockdev::BlockDevice;
use venti::index::WORDS;
use venti::store::{OpenOptions, VentiStore};
use venti::tag::BlockType;
use venti::VentiError;

/// A content address.
pub type Score = [u8; 32];

const MAGIC: &[u8; 4] = b"VAC1";
const CHUNK: usize = 8192;
const DIR: u8 = b'd';
const FILE: u8 = b'p';
const DATA: u8 = b'f';

/// Where packed blocks go.
pub trait BlockSink {
    fn put(&mut self, kind: BlockType, plaintext: &[u8]) -> Result<Score, String>;
}

/// Where a tree's blocks come from.
pub trait BlockSource {
    fn get(&self, score: &Score) -> Result<Vec<u8>, String>;
}

/// An in-memory block store: the host tests' Venti and a pack file's model.
#[derive(Default, Clone)]
pub struct MemStore {
    blocks: BTreeMap<Score, (BlockType, Vec<u8>)>,
}

impl MemStore {
    pub fn new() -> MemStore {
        MemStore::default()
    }

    pub fn len(&self) -> usize {
        self.blocks.len()
    }

    pub fn is_empty(&self) -> bool {
        self.blocks.is_empty()
    }

    /// Every block, sorted by score.
    pub fn blocks(&self) -> impl Iterator<Item = (&Score, BlockType, &[u8])> {
        self.blocks.iter().map(|(score, (kind, data))| (score, *kind, data.as_slice()))
    }
}

impl BlockSink for MemStore {
    fn put(&mut self, kind: BlockType, plaintext: &[u8]) -> Result<Score, String> {
        let score = venti::score::score_of(plaintext);
        self.blocks.entry(score).or_insert_with(|| (kind, plaintext.to_vec()));
        Ok(score)
    }
}

impl BlockSource for MemStore {
    fn get(&self, score: &Score) -> Result<Vec<u8>, String> {
        self.blocks.get(score).map(|(_, data)| data.clone()).ok_or_else(|| {
            format!("vac: no block {}", hex(score))
        })
    }
}

/// A Venti store over a block device: the real `vac`/`vacfs` backing.
pub struct VentiBlocks<D: BlockDevice> {
    store: VentiStore<D, ds::tpht::store::BoxedStore<WORDS>>,
}

impl<D: BlockDevice> VentiBlocks<D> {
    /// Open a formatted Venti device.
    pub fn open(dev: D, budget: u64) -> Result<VentiBlocks<D>, String> {
        let (store, _) = VentiStore::open_heap(dev, OpenOptions { budget_bytes: budget, sizing: None })
            .map_err(|error| format!("vac: venti open: {error:?}"))?;
        Ok(VentiBlocks { store })
    }

    pub fn into_device(self) -> D {
        self.store.into_device()
    }
}

impl<D: BlockDevice> BlockSink for VentiBlocks<D> {
    fn put(&mut self, kind: BlockType, plaintext: &[u8]) -> Result<Score, String> {
        self.store
            .put(kind, plaintext)
            .map(|outcome| outcome.score)
            .map_err(|error: VentiError| format!("vac: venti put: {error:?}"))
    }
}

impl<D: BlockDevice> BlockSource for VentiBlocks<D> {
    fn get(&self, score: &Score) -> Result<Vec<u8>, String> {
        self.store.get(score).map_err(|error: VentiError| format!("vac: venti get: {error:?}"))
    }
}

/// Pack the host tree at `root` into `sink`; answer the root directory's
/// score.
pub fn pack(root: &Path, sink: &mut dyn BlockSink) -> Result<Score, String> {
    let mut children = Vec::new();
    let mut names: Vec<_> = std::fs::read_dir(root)
        .map_err(|error| format!("vac: {}: {error}", root.display()))?
        .collect::<Result<_, _>>()
        .map_err(|error| format!("vac: {}: {error}", root.display()))?;
    names.sort_by_key(|entry| entry.file_name());
    for entry in names {
        let name = entry.file_name().to_string_lossy().into_owned();
        let meta = entry
            .metadata()
            .map_err(|error| format!("vac: {}: {error}", entry.path().display()))?;
        if meta.is_dir() {
            let score = pack(&entry.path(), sink)?;
            children.push(NodeRef {
                name,
                kind: NodeKind::Dir,
                mode: unix_mode(&meta),
                mtime: mtime(&meta),
                length: 0,
                score,
            });
        } else {
            let mut data = Vec::new();
            std::fs::File::open(entry.path())
                .and_then(|mut file| file.read_to_end(&mut data))
                .map_err(|error| format!("vac: {}: {error}", entry.path().display()))?;
            let mut chunks = Vec::new();
            for chunk in data.chunks(CHUNK) {
                let mut block = Vec::with_capacity(chunk.len() + 5);
                block.extend_from_slice(MAGIC);
                block.push(DATA);
                block.extend_from_slice(chunk);
                chunks.push(sink.put(BlockType::Data, &block)?);
            }
            let pointer = pointer_block(&chunks);
            let score = sink.put(BlockType::Pointer, &pointer)?;
            children.push(NodeRef {
                name,
                kind: NodeKind::File,
                mode: unix_mode(&meta),
                mtime: mtime(&meta),
                length: data.len() as u64,
                score,
            });
        }
    }
    let block = dir_block(&children);
    sink.put(BlockType::Dir, &block)
}

fn unix_mode(meta: &std::fs::Metadata) -> u32 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = meta.permissions().mode() & 0o777;
        if meta.is_dir() { mode | 0x8000_0000 } else { mode }
    }
    #[cfg(not(unix))]
    {
        if meta.is_dir() { 0o755 | 0x8000_0000 } else { 0o644 }
    }
}

fn mtime(meta: &std::fs::Metadata) -> u64 {
    meta.modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

#[derive(Clone, Debug)]
pub struct NodeRef {
    pub name: String,
    pub kind: NodeKind,
    pub mode: u32,
    pub mtime: u64,
    pub length: u64,
    pub score: Score,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NodeKind {
    File,
    Dir,
}

fn dir_block(children: &[NodeRef]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.push(DIR);
    out.extend_from_slice(&(children.len() as u32).to_le_bytes());
    for child in children {
        out.push(match child.kind {
            NodeKind::File => 0,
            NodeKind::Dir => 1,
        });
        out.extend_from_slice(&child.mode.to_le_bytes());
        out.extend_from_slice(&child.mtime.to_le_bytes());
        out.extend_from_slice(&child.length.to_le_bytes());
        out.extend_from_slice(&child.score);
        out.extend_from_slice(&(child.name.len() as u16).to_le_bytes());
        out.extend_from_slice(child.name.as_bytes());
    }
    out
}

fn pointer_block(chunks: &[Score]) -> Vec<u8> {
    let mut out = Vec::new();
    out.extend_from_slice(MAGIC);
    out.push(FILE);
    out.extend_from_slice(&(chunks.len() as u32).to_le_bytes());
    for score in chunks {
        out.extend_from_slice(score);
    }
    out
}

/// One directory's entries.
#[derive(Clone, Debug, Default)]
pub struct DirBlock {
    pub children: Vec<NodeRef>,
}

impl DirBlock {
    pub fn decode(bytes: &[u8]) -> Result<DirBlock, String> {
        let mut reader = BlockReader::new(bytes, DIR)?;
        let count = reader.u32()? as usize;
        let mut children = Vec::with_capacity(count.min(4096));
        for _ in 0..count {
            let kind = match reader.u8()? {
                0 => NodeKind::File,
                1 => NodeKind::Dir,
                other => return Err(format!("vac: bad node kind {other}")),
            };
            let mode = reader.u32()?;
            let mtime = reader.u64()?;
            let length = reader.u64()?;
            let score = reader.score()?;
            let name_len = reader.u16()? as usize;
            let name = String::from_utf8(reader.bytes(name_len)?.to_vec())
                .map_err(|_| "vac: name is not UTF-8".to_string())?;
            children.push(NodeRef { name, kind, mode, mtime, length, score });
        }
        if !reader.done() {
            return Err("vac: trailing bytes in a directory block".into());
        }
        Ok(DirBlock { children })
    }
}

/// A file's chunk scores.
pub fn decode_pointer(bytes: &[u8]) -> Result<Vec<Score>, String> {
    let mut reader = BlockReader::new(bytes, FILE)?;
    let count = reader.u32()? as usize;
    if count > 1_000_000 {
        return Err("vac: implausible pointer count".into());
    }
    let mut scores = Vec::with_capacity(count);
    for _ in 0..count {
        scores.push(reader.score()?);
    }
    if !reader.done() {
        return Err("vac: trailing bytes in a pointer block".into());
    }
    Ok(scores)
}

pub fn decode_data(bytes: &[u8]) -> Result<&[u8], String> {
    let reader = BlockReader::new(bytes, DATA)?;
    Ok(reader.rest())
}

struct BlockReader<'a> {
    data: &'a [u8],
    at: usize,
}

impl<'a> BlockReader<'a> {
    fn new(data: &'a [u8], kind: u8) -> Result<BlockReader<'a>, String> {
        if data.len() < 5 || &data[..4] != MAGIC {
            return Err("vac: bad block magic".into());
        }
        if data[4] != kind {
            return Err(format!("vac: block is not a {} block", kind as char));
        }
        Ok(BlockReader { data, at: 5 })
    }

    fn bytes(&mut self, n: usize) -> Result<&'a [u8], String> {
        let end = self.at.checked_add(n).ok_or("vac: block length overflow")?;
        let slice = self.data.get(self.at..end).ok_or("vac: truncated block")?;
        self.at = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.bytes(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        Ok(u16::from_le_bytes(self.bytes(2)?.try_into().unwrap()))
    }

    fn u32(&mut self) -> Result<u32, String> {
        Ok(u32::from_le_bytes(self.bytes(4)?.try_into().unwrap()))
    }

    fn u64(&mut self) -> Result<u64, String> {
        Ok(u64::from_le_bytes(self.bytes(8)?.try_into().unwrap()))
    }

    fn score(&mut self) -> Result<Score, String> {
        Ok(self.bytes(32)?.try_into().unwrap())
    }

    fn done(&self) -> bool {
        self.at == self.data.len()
    }

    fn rest(&self) -> &'a [u8] {
        &self.data[self.at..]
    }
}

/// A file's bytes, fetched chunk by chunk.
pub fn read_file(source: &dyn BlockSource, score: &Score, length: u64) -> Result<Vec<u8>, String> {
    let pointer = source.get(score)?;
    let chunks = decode_pointer(&pointer)?;
    let mut out = Vec::with_capacity(length as usize);
    for chunk_score in chunks {
        let block = source.get(&chunk_score)?;
        out.extend_from_slice(decode_data(&block)?);
    }
    if out.len() as u64 != length {
        return Err("vac: file length does not match its chunks".into());
    }
    Ok(out)
}

/// Extract the tree at `score` under `destination`.
pub fn unpack(
    source: &dyn BlockSource,
    score: &Score,
    destination: &Path,
) -> Result<(), String> {
    std::fs::create_dir_all(destination)
        .map_err(|error| format!("vac: {}: {error}", destination.display()))?;
    unpack_dir(source, score, destination)
}

fn unpack_dir(source: &dyn BlockSource, score: &Score, destination: &Path) -> Result<(), String> {
    let block = source.get(score)?;
    let dir = DirBlock::decode(&block)?;
    for child in dir.children {
        if child.name.is_empty()
            || child.name.starts_with('/')
            || child.name.starts_with('\\')
            || child.name.split('/').any(|part| part == ".." || part.is_empty())
        {
            return Err(format!("vac: refusing unsafe path {}", child.name));
        }
        let path = destination.join(&child.name);
        match child.kind {
            NodeKind::Dir => {
                std::fs::create_dir_all(&path)
                    .map_err(|error| format!("vac: {}: {error}", path.display()))?;
                unpack_dir(source, &child.score, &path)?;
            }
            NodeKind::File => {
                let data = read_file(source, &child.score, child.length)?;
                let mut file = std::fs::File::create(&path)
                    .map_err(|error| format!("vac: {}: {error}", path.display()))?;
                file.write_all(&data)
                    .map_err(|error| format!("vac: {}: {error}", path.display()))?;
            }
        }
        set_mode(&path, child.mode);
    }
    Ok(())
}

fn set_mode(path: &Path, mode: u32) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let permissions = std::fs::Permissions::from_mode(mode & 0o777);
        let _ = std::fs::set_permissions(path, permissions);
    }
    #[cfg(not(unix))]
    let _ = (path, mode);
}

/// The hex of a score, as `vac` prints it.
pub fn hex(score: &Score) -> String {
    score.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A score from 64 hex digits.
pub fn parse_score(text: &str) -> Result<Score, String> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return Err("vac: a score is 64 hex digits".into());
    }
    let mut score = [0u8; 32];
    for (i, chunk) in bytes.chunks(2).enumerate() {
        let text = std::str::from_utf8(chunk).map_err(|_| "vac: bad score")?;
        score[i] = u8::from_str_radix(text, 16).map_err(|_| "vac: bad score")?;
    }
    Ok(score)
}

/// The host path a node's name would name, kept inside a parent.
pub fn child_path(parent: &Path, name: &str) -> PathBuf {
    parent.join(name)
}
