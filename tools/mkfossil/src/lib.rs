#![forbid(unsafe_code)]

//! Host packer for Fossil root images.
//!
//! Fossil records carry a `u64` mtime and no separate mode field, so the
//! packer stores the low nine permission bits in the top bits of that word.

pub mod filedev;

use std::collections::BTreeMap;
use std::fmt;
use std::fs::{self, File};
use std::io::Read;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crypto::mac::Blake3;
use fossil::FossilError;
use fossil::dir::{Dir, DirEntry, KIND_DIR, KIND_FILE};
use fossil::fs::{Fs, FsOptions};
use venti::VentiError;
use venti::blockdev::BlockDevice;
use venti::compress::CompressLevel;
use venti::format as venti_format;
use venti::index::WORDS;
use venti::score::Score;
use venti::store::{OpenOptions, VentiStore};
use venti::tag::BlockType;

use crate::filedev::FileBlockDev;

pub const MIN_SIZE_MIB: u64 = 16;
pub const DEFAULT_BUDGET_MIB: u64 = 64;
pub const CHUNK: usize = 64 * 1024;
pub const MODE_SHIFT: u32 = 52;
pub const MTIME_MASK: u64 = (1u64 << MODE_SHIFT) - 1;
const CACHE_BYTES: usize = 4 * 1024 * 1024;

pub fn pack_meta(mode: u32, mtime: u64) -> u64 {
    (((mode & 0o777) as u64) << MODE_SHIFT) | (mtime & MTIME_MASK)
}

pub fn decode_mode(packed: u64) -> u32 {
    ((packed >> MODE_SHIFT) as u32) & 0o777
}

pub fn decode_mtime(packed: u64) -> u64 {
    packed & MTIME_MASK
}

#[derive(Debug)]
pub enum Error {
    Io(std::io::Error),
    Fossil(FossilError),
    Venti(VentiError),
    Message(String),
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(error) => write!(f, "{error}"),
            Error::Fossil(error) => write!(f, "{error}"),
            Error::Venti(error) => write!(f, "venti: {error:?}"),
            Error::Message(message) => f.write_str(message),
        }
    }
}

impl std::error::Error for Error {}

impl From<std::io::Error> for Error {
    fn from(error: std::io::Error) -> Error {
        Error::Io(error)
    }
}

impl From<FossilError> for Error {
    fn from(error: FossilError) -> Error {
        Error::Fossil(error)
    }
}

impl From<VentiError> for Error {
    fn from(error: VentiError) -> Error {
        Error::Venti(error)
    }
}

pub type Result<T> = std::result::Result<T, Error>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PackStats {
    pub dirs: u64,
    pub files: u64,
    pub bytes: u64,
}

type BoxedFs = Fs<FileBlockDev, ds::tpht::store::BoxedStore<{ WORDS }>>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Dir,
    File,
}

struct StageNode {
    kind: Kind,
    mode: u32,
    mtime: u64,
    size: u64,
    digest: [u8; 32],
    host: PathBuf,
}

struct FsNode {
    kind: Kind,
    mode: u32,
    mtime: u64,
    size: u64,
    digest: [u8; 32],
}

pub fn pack(
    from: &Path,
    out: &Path,
    size_mib: u64,
    budget_mib: u64,
    run_verify: bool,
) -> Result<PackStats> {
    pack_with_index(from, out, size_mib, budget_mib, None, run_verify)
}

pub fn pack_with_index(
    from: &Path,
    out: &Path,
    size_mib: u64,
    budget_mib: u64,
    index: Option<(&Path, u64)>,
    run_verify: bool,
) -> Result<PackStats> {
    if size_mib < MIN_SIZE_MIB {
        return Err(Error::Message(format!(
            "--size-mib must be at least {MIN_SIZE_MIB} MiB (got {size_mib})"
        )));
    }
    if budget_mib == 0 {
        return Err(Error::Message("--budget-mib must be at least 1 MiB".into()));
    }
    if let Some((_, index_mib)) = index
        && index_mib == 0
    {
        return Err(Error::Message("--index-mib must be at least 1 MiB".into()));
    }
    let root_meta = fs::metadata(from).map_err(|error| {
        Error::Message(format!("cannot read --from {}: {error}", from.display()))
    })?;
    if !root_meta.is_dir() {
        return Err(Error::Message(format!("--from is not a directory: {}", from.display())));
    }
    let entries = scan_stage(from)?;
    let mut stats = PackStats { dirs: 0, files: 0, bytes: 0 };
    for node in entries.values() {
        match node.kind {
            Kind::Dir => stats.dirs += 1,
            Kind::File => {
                stats.files += 1;
                stats.bytes += node.size;
            }
        }
    }
    let size = size_mib
        .checked_mul(1024 * 1024)
        .ok_or_else(|| Error::Message("image size overflows u64".into()))?;
    let budget_bytes = budget_mib
        .checked_mul(1024 * 1024)
        .ok_or_else(|| Error::Message("budget overflows u64".into()))?;
    let fs_options = FsOptions::new(budget_bytes, CACHE_BYTES);

    if let Some((index_out, index_mib)) = index {
        let index_size = index_mib
            .checked_mul(1024 * 1024)
            .ok_or_else(|| Error::Message("index image size overflows u64".into()))?;
        let dev = FileBlockDev::create(out, size)?;
        let index_dev = FileBlockDev::create(index_out, index_size)?;
        let fs = Fs::format_with_disk_index(dev, index_dev, fs_options)?;
        let mut store = fs.into_store();
        let (root_score, _) = build_dir(&mut store, &entries, b"")?;
        store.set_user_root(&root_score)?;
        let mut fs = Fs::from_store(store, fs_options)?;
        fs.commit(b"initial", 0, CompressLevel::Three)?;
        let mut store = fs.into_store();
        store.flush()?;
        let mut dev = store.into_device();
        dev.flush().map_err(|error| Error::Message(format!("device flush failed: {error:?}")))?;
        drop(dev);
    } else {
        let dev = FileBlockDev::create(out, size)?;
        let mut dev = dev;
        venti_format::format(&mut dev)?;
        let (mut store, _) =
            VentiStore::open_heap(dev, OpenOptions { budget_bytes, sizing: None })?;

        let (root_score, _) = build_dir(&mut store, &entries, b"")?;
        store.set_user_root(&root_score)?;
        let mut fs = Fs::from_store(store, fs_options)?;
        fs.commit(b"initial", 0, CompressLevel::Three)?;
        let mut store = fs.into_store();
        store.flush()?;
        let mut dev = store.into_device();
        dev.flush().map_err(|error| Error::Message(format!("device flush failed: {error:?}")))?;
        drop(dev);
    }

    if run_verify {
        verify_with_index(from, out, index.map(|(path, _)| path), budget_mib)?;
    }
    Ok(stats)
}

fn immediate_name<'a>(prefix: &[u8], rel: &'a [u8]) -> Option<&'a [u8]> {
    if prefix.is_empty() {
        if rel.contains(&b'/') {
            return None;
        }
        return Some(rel);
    }
    if rel.len() <= prefix.len() || !rel.starts_with(prefix) || rel[prefix.len()] != b'/' {
        return None;
    }
    let rest = &rel[prefix.len() + 1..];
    if rest.contains(&b'/') { None } else { Some(rest) }
}

fn build_dir(
    store: &mut VentiStore<FileBlockDev, ds::tpht::store::BoxedStore<{ WORDS }>>,
    entries: &BTreeMap<Vec<u8>, StageNode>,
    prefix: &[u8],
) -> Result<(Score, u64)> {
    let mut dir = Dir::new();
    for (rel, node) in entries {
        let Some(name) = immediate_name(prefix, rel) else {
            continue;
        };
        let packed = pack_meta(node.mode, node.mtime);
        let entry = if node.kind == Kind::Dir {
            let (score, size) = build_dir(store, entries, rel)?;
            DirEntry::dir(name.to_vec(), score, size, packed)
        } else {
            let score = write_file(store, &node.host, node.size)?;
            DirEntry::file(name.to_vec(), score, node.size, packed)
        };
        dir.push(&entry)?;
    }
    let (score, size) = fossil::tree::build(store, dir.bytes())?;
    Ok((score, size))
}

fn write_file(
    store: &mut VentiStore<FileBlockDev, ds::tpht::store::BoxedStore<{ WORDS }>>,
    host: &Path,
    expected_size: u64,
) -> Result<Score> {
    let mut file = File::open(host)?;
    let mut buf = vec![0u8; venti::tag::BLOCK_SIZE];
    let mut scores: Vec<Score> = Vec::new();
    let mut total = 0u64;
    loop {
        let mut filled = 0usize;
        while filled < buf.len() {
            let n = file.read(&mut buf[filled..])?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            break;
        }
        if filled < buf.len() {
            buf[filled..].fill(0);
        }
        let outcome = store.put(BlockType::Data, &buf)?;
        scores.push(outcome.score);
        total += filled as u64;
        if filled < buf.len() {
            break;
        }
    }
    if total != expected_size {
        return Err(Error::Message(format!("{host:?} changed size during packing")));
    }
    if scores.is_empty() {
        return Ok([0u8; 32]);
    }
    let mut level = scores;
    let mut block = vec![0u8; venti::tag::BLOCK_SIZE];
    while level.len() > 1 {
        let mut next = Vec::with_capacity(level.len().div_ceil(fossil::tree::SCORES_PER_BLOCK));
        for group in level.chunks(fossil::tree::SCORES_PER_BLOCK) {
            block.fill(0);
            for (index, score) in group.iter().enumerate() {
                block[index * 32..index * 32 + 32].copy_from_slice(score);
            }
            next.push(store.put(BlockType::Pointer, &block)?.score);
        }
        level = next;
    }
    Ok(level[0])
}

pub fn verify(from: &Path, image: &Path, budget_mib: u64) -> Result<()> {
    verify_with_index(from, image, None, budget_mib)
}

pub fn verify_with_index(
    from: &Path,
    image: &Path,
    index_image: Option<&Path>,
    budget_mib: u64,
) -> Result<()> {
    if budget_mib == 0 {
        return Err(Error::Message("--budget-mib must be at least 1 MiB".into()));
    }
    let stage = scan_stage(from)?;
    let budget_bytes = budget_mib
        .checked_mul(1024 * 1024)
        .ok_or_else(|| Error::Message("budget overflows u64".into()))?;
    let dev = FileBlockDev::open(image)
        .map_err(|error| Error::Message(format!("cannot open {}: {error}", image.display())))?;
    let options = FsOptions::new(budget_bytes, CACHE_BYTES);
    let mut fs = match index_image {
        Some(index_image) => {
            let index_dev = FileBlockDev::open(index_image).map_err(|error| {
                Error::Message(format!("cannot open {}: {error}", index_image.display()))
            })?;
            Fs::open_with_disk_index(dev, index_dev, options).map_err(|error| {
                Error::Message(format!(
                    "cannot open Fossil image {} with index {}: {error}",
                    image.display(),
                    index_image.display()
                ))
            })?
        }
        None => Fs::open(dev, options).map_err(|error| {
            Error::Message(format!("cannot open Fossil image {}: {error}", image.display()))
        })?,
    };
    let mut actual = BTreeMap::new();
    collect_fs(&mut fs, b"", &mut actual)?;

    let stage_keys: Vec<&Vec<u8>> = stage.keys().collect();
    let fs_keys: Vec<&Vec<u8>> = actual.keys().collect();
    for key in &stage_keys {
        if !actual.contains_key(*key) {
            return Err(Error::Message(format!(
                "verify: missing entry /{}",
                String::from_utf8_lossy(key)
            )));
        }
    }
    for key in &fs_keys {
        if !stage.contains_key(*key) {
            return Err(Error::Message(format!(
                "verify: unexpected entry /{}",
                String::from_utf8_lossy(key)
            )));
        }
    }
    for (rel, expected) in &stage {
        let got = &actual[rel];
        let label = String::from_utf8_lossy(rel);
        if expected.kind != got.kind {
            return Err(Error::Message(format!("verify: kind mismatch at /{label}")));
        }
        if expected.mode != got.mode {
            return Err(Error::Message(format!(
                "verify: mode mismatch at /{label}: expected {:o}, got {:o}",
                expected.mode, got.mode
            )));
        }
        if expected.mtime != got.mtime {
            return Err(Error::Message(format!(
                "verify: mtime mismatch at /{label}: expected {}, got {}",
                expected.mtime, got.mtime
            )));
        }
        if expected.kind == Kind::File {
            if expected.size != got.size {
                return Err(Error::Message(format!(
                    "verify: size mismatch at /{label}: expected {}, got {}",
                    expected.size, got.size
                )));
            }
            if expected.digest != got.digest {
                return Err(Error::Message(format!("verify: BLAKE3 mismatch at /{label}")));
            }
        }
    }
    Ok(())
}

fn scan_stage(from: &Path) -> Result<BTreeMap<Vec<u8>, StageNode>> {
    let mut out = BTreeMap::new();
    scan_dir(from, from, b"", &mut out)?;
    Ok(out)
}

fn scan_dir(
    root: &Path,
    dir: &Path,
    prefix: &[u8],
    out: &mut BTreeMap<Vec<u8>, StageNode>,
) -> Result<()> {
    let mut children = Vec::new();
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        let name = entry.file_name();
        let bytes = name.as_encoded_bytes().to_vec();
        if bytes.is_empty() || bytes.contains(&b'/') {
            return Err(Error::Message(format!("unsupported file name under {}", root.display())));
        }
        children.push((bytes, entry.path()));
    }
    children.sort_by(|a, b| a.0.cmp(&b.0));
    for (name, path) in children {
        let meta = fs::symlink_metadata(&path)?;
        let file_type = meta.file_type();
        if file_type.is_symlink() {
            return Err(Error::Message(format!(
                "symlinks are not supported in stage tree: {}",
                path.display()
            )));
        }
        let mut rel = prefix.to_vec();
        if !rel.is_empty() {
            rel.push(b'/');
        }
        rel.extend_from_slice(&name);
        let mode = meta.mode() & 0o777;
        let mtime = u64::try_from(meta.mtime()).unwrap_or(0);
        if file_type.is_dir() {
            out.insert(
                rel.clone(),
                StageNode {
                    kind: Kind::Dir,
                    mode,
                    mtime,
                    size: 0,
                    digest: [0u8; 32],
                    host: path.clone(),
                },
            );
            scan_dir(root, &path, &rel, out)?;
        } else if file_type.is_file() {
            let digest = hash_host_file(&path)?;
            out.insert(
                rel,
                StageNode { kind: Kind::File, mode, mtime, size: meta.len(), digest, host: path },
            );
        } else {
            return Err(Error::Message(format!(
                "unsupported file type in stage tree: {}",
                path.display()
            )));
        }
    }
    Ok(())
}

fn hash_host_file(path: &Path) -> Result<[u8; 32]> {
    let mut file = File::open(path)?;
    let mut hasher = Blake3::new();
    let mut buf = vec![0u8; CHUNK];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize())
}

fn collect_fs(fs: &mut BoxedFs, dir: &[u8], out: &mut BTreeMap<Vec<u8>, FsNode>) -> Result<()> {
    let mut children = Vec::new();
    fs.list(dir, |entry| children.push(entry.clone()))?;
    children.sort_by(|a, b| a.name.cmp(&b.name));
    for entry in children {
        let mut rel = dir.to_vec();
        if !rel.is_empty() {
            rel.push(b'/');
        }
        rel.extend_from_slice(&entry.name);
        let mode = decode_mode(entry.mtime);
        let mtime = decode_mtime(entry.mtime);
        if entry.kind == KIND_DIR {
            out.insert(
                rel.clone(),
                FsNode { kind: Kind::Dir, mode, mtime, size: 0, digest: [0u8; 32] },
            );
            collect_fs(fs, &rel, out)?;
        } else if entry.kind == KIND_FILE {
            let digest = hash_fs_file(fs, &rel, entry.size)?;
            out.insert(rel, FsNode { kind: Kind::File, mode, mtime, size: entry.size, digest });
        } else {
            return Err(Error::Message(format!("corrupt directory entry kind {}", entry.kind)));
        }
    }
    Ok(())
}

fn hash_fs_file(fs: &mut BoxedFs, path: &[u8], size: u64) -> Result<[u8; 32]> {
    let mut hasher = Blake3::new();
    let mut buf = vec![0u8; CHUNK];
    let mut offset = 0u64;
    while offset < size {
        let want = (size - offset).min(CHUNK as u64) as usize;
        let n = fs.read(path, offset, &mut buf[..want])?;
        if n == 0 {
            return Err(Error::Message(format!(
                "short read while hashing /{}",
                String::from_utf8_lossy(path)
            )));
        }
        hasher.update(&buf[..n]);
        offset += n as u64;
    }
    Ok(hasher.finalize())
}
