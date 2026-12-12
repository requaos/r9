//! Deterministic big-endian paqfs v1 writer.
//!
//! The layout is Harvey's `sys/src/cmd/paqfs/{paqfs.h,mkpaqfs.c}` and the
//! readers in `port/src/paqfs.rs` and `sys/src/libstd_r9/examples/paqfs`:
//!
//! * header: magic `0x529AB12B`, version 1, `u16` blocksize, `u32` time and
//!   a 32-byte label (44 bytes);
//! * blocks: magic `0x198A1CBF`, `u16` stored size, type, encoding, and the
//!   seed-0 Adler-32 of the full `blocksize`-byte payload (12-byte header);
//! * a `PaqDir` entry is `size u16`, five `u32`s and three length-prefixed
//!   strings (`n = len + 2`);
//! * trailer: magic `0x6B46E688`, `u32` root block offset and 20 bytes of
//!   SHA-1 over everything before the digest (28 bytes).
//!
//! Only the small form is written (`blocksize <= 65535`): the kernel reader
//! `port/src/paqfs.rs` rejects the big-form header and block magics, so a
//! larger `-b` would produce an image the kernel cannot mount.  Identical
//! inputs and timestamps produce byte-identical archives.

use std::borrow::Cow;
use std::fmt;
use std::fs::{self, File, Metadata};
use std::io::{self, Read, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use sha1::{Digest, Sha1};

pub const HEADER_MAGIC: u32 = 0x529A_B12B;
pub const BLOCK_MAGIC: u32 = 0x198A_1CBF;
pub const TRAILER_MAGIC: u32 = 0x6B46_E688;
pub const VERSION: u16 = 1;

pub const HEADER_SIZE: usize = 44;
pub const TRAILER_SIZE: usize = 28;
pub const BLOCK_HEADER_SIZE: usize = 12;

/// Harvey's `MinBlockSize`.
pub const MIN_BLOCKSIZE: u32 = 512;
/// The largest blocksize both readers accept: above this the header and
/// block headers switch to the big form, which the kernel reader rejects.
pub const MAX_BLOCKSIZE: u32 = 65_535;

const DEFAULT_BLOCKSIZE: u32 = 4 * 1024;
const COMPRESSION_LEVEL: u8 = 6;
const OFFSET_SIZE: usize = 4;
const MIN_DIR_SIZE: usize = 28;
const DMDIR: u32 = 0x8000_0000;
const UID: &[u8] = b"none";
const GID: &[u8] = b"none";

const DIR_BLOCK: u8 = 0;
const DATA_BLOCK: u8 = 1;
const POINTER_BLOCK: u8 = 2;
const NO_ENC: u8 = 0;
const DEFLATE_ENC: u8 = 1;

/// A write failure with the offending path in its message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error {
    message: String,
}

impl Error {
    fn new(message: impl Into<String>) -> Self {
        Self { message: message.into() }
    }
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(error: io::Error) -> Self {
        Self::new(error.to_string())
    }
}

pub type Result<T> = std::result::Result<T, Error>;

/// What to write and how.
#[derive(Debug, Clone)]
pub struct Config {
    /// Block payload size; 512..=65535 (the small-form ceiling).
    pub blocksize: u32,
    /// The header label, truncated to 31 bytes as `mkpaqfs` does.
    pub label: Vec<u8>,
    /// Compress blocks when the deflated form is smaller.
    pub compress: bool,
    /// Pin every entry's mtime (`--mtime` / `SOURCE_DATE_EPOCH`).
    pub file_mtime: Option<u32>,
    /// Pin the header time (`--mtime` / `KERNDATE` / `SOURCE_DATE_EPOCH`).
    pub header_time: Option<u32>,
    /// Trace each entry to stderr.
    pub verbose: bool,
}

impl Config {
    /// The defaults `mkpaqfs` uses: 4096-byte blocks, compressed output.
    pub fn new(label: impl Into<Vec<u8>>) -> Self {
        Self {
            blocksize: DEFAULT_BLOCKSIZE,
            label: label.into(),
            compress: true,
            file_mtime: None,
            header_time: None,
            verbose: false,
        }
    }

    fn validate(&self) -> Result<()> {
        if !(MIN_BLOCKSIZE..=MAX_BLOCKSIZE).contains(&self.blocksize) {
            return Err(Error::new(format!(
                "blocksize {} is outside {}..={} (the small-form ceiling; larger blocks need \
                 the big-form header, which port/src/paqfs.rs rejects)",
                self.blocksize, MIN_BLOCKSIZE, MAX_BLOCKSIZE
            )));
        }
        Ok(())
    }
}

/// What one archive write produced.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Summary {
    pub bytes: u64,
    pub blocks: u64,
    pub files: u64,
    pub dirs: u64,
    pub sha1: [u8; 20],
}

/// Write `root` (a directory, or a single file as `mkpaqfs` allows) into
/// `out` as a paqfs v1 image.  The output is complete only on `Ok`; callers
/// writing to a file should discard it on error.
pub fn write_archive<W: Write>(root: &Path, config: &Config, out: W) -> Result<Summary> {
    config.validate()?;
    let metadata =
        fs::metadata(root).map_err(|e| Error::new(format!("stat root {}: {e}", root.display())))?;
    let name = root_name(root, &metadata);
    let time = config.header_time.unwrap_or_else(now_seconds);
    let mut writer = Writer {
        sink: Sink { out, hasher: Sha1::new(), position: 0, blocks: 0 },
        config,
        files: 0,
        dirs: 0,
        next_qid: 1,
    };
    writer.write_header(time)?;
    let entry = if metadata.is_dir() {
        writer.write_dir(root, &name, &metadata)?
    } else if metadata.is_file() {
        writer.write_file(root, &name, &metadata)?
    } else {
        return Err(Error::new(format!(
            "{}: unsupported root file type (want a regular file or directory)",
            root.display()
        )));
    };
    let entry_size = entry.encoded_size();
    if entry_size >= config.blocksize as usize {
        return Err(Error::new(format!(
            "{}: root entry is {entry_size} bytes and does not fit a {}-byte block",
            root.display(),
            config.blocksize
        )));
    }
    let mut block = vec![0u8; config.blocksize as usize];
    entry.encode(&mut block);
    let root_offset = writer.write_block(&block, DIR_BLOCK)?;
    let mut trailer = [0u8; 8];
    trailer[..4].copy_from_slice(&TRAILER_MAGIC.to_be_bytes());
    trailer[4..].copy_from_slice(&root_offset.to_be_bytes());
    writer.sink.write(&trailer)?;
    let bytes = writer.sink.position + (TRAILER_SIZE - 8) as u64;
    let blocks = writer.sink.blocks;
    let digest = writer.sink.finish()?;
    Ok(Summary { bytes, blocks, files: writer.files, dirs: writer.dirs, sha1: digest })
}

fn root_name(root: &Path, metadata: &Metadata) -> Vec<u8> {
    if let Some(name) = root.file_name() {
        let bytes = name.as_bytes();
        if !bytes.is_empty() {
            return bytes.to_vec();
        }
    }
    if metadata.is_dir() { b".".to_vec() } else { b"root".to_vec() }
}

fn now_seconds() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs().min(u64::from(u32::MAX)) as u32)
        .unwrap_or(0)
}

fn entry_mtime(metadata: &Metadata, config: &Config) -> u32 {
    config.file_mtime.unwrap_or_else(|| {
        metadata
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_secs().min(u64::from(u32::MAX)) as u32)
            .unwrap_or(0)
    })
}

/// Harvey libflate's `adler32(0, buf, n)`: seed s1 = s2 = 0, not the RFC
/// seed of 1.
fn paq_adler32(bytes: &[u8]) -> u32 {
    let mut adler = adler2::Adler32::from_checksum(0);
    adler.write_slice(bytes);
    adler.checksum()
}

struct Sink<W> {
    out: W,
    hasher: Sha1,
    position: u64,
    blocks: u64,
}

impl<W: Write> Sink<W> {
    fn write(&mut self, bytes: &[u8]) -> Result<()> {
        let end = self
            .position
            .checked_add(bytes.len() as u64)
            .ok_or_else(|| Error::new("archive length overflow"))?;
        if end > u64::from(u32::MAX) {
            return Err(Error::new(
                "archive exceeds the 4 GiB paqfs offset ceiling (u32 block offsets)",
            ));
        }
        self.out.write_all(bytes)?;
        self.hasher.update(bytes);
        self.position = end;
        Ok(())
    }

    fn finish(mut self) -> Result<[u8; 20]> {
        let digest: [u8; 20] = self.hasher.finalize().into();
        self.out.write_all(&digest)?;
        self.out.flush()?;
        Ok(digest)
    }
}

struct Entry {
    qid: u32,
    mode: u32,
    mtime: u32,
    length: u32,
    name: Vec<u8>,
    offset: u32,
}

impl Entry {
    fn encoded_size(&self) -> usize {
        MIN_DIR_SIZE + self.name.len() + UID.len() + GID.len()
    }

    fn encode(&self, at: &mut [u8]) {
        let size = self.encoded_size();
        debug_assert!(size < 65_536);
        debug_assert!(at.len() >= size);
        at[..2].copy_from_slice(&(size as u16).to_be_bytes());
        put_u32(at, 2, self.qid);
        put_u32(at, 6, self.mode);
        put_u32(at, 10, self.mtime);
        put_u32(at, 14, self.length);
        put_u32(at, 18, self.offset);
        let mut at = &mut at[22..size];
        for string in [&self.name, UID, GID] {
            at[..2].copy_from_slice(&((string.len() + 2) as u16).to_be_bytes());
            at[2..2 + string.len()].copy_from_slice(string);
            at = &mut at[2 + string.len()..];
        }
        debug_assert!(at.is_empty());
    }
}

fn put_u32(at: &mut [u8], offset: usize, value: u32) {
    at[offset..offset + 4].copy_from_slice(&value.to_be_bytes());
}

struct Writer<'a, W> {
    sink: Sink<W>,
    config: &'a Config,
    files: u64,
    dirs: u64,
    next_qid: u32,
}

impl<W: Write> Writer<'_, W> {
    fn write_header(&mut self, time: u32) -> Result<()> {
        let mut header = [0u8; HEADER_SIZE];
        header[..4].copy_from_slice(&HEADER_MAGIC.to_be_bytes());
        header[4..6].copy_from_slice(&VERSION.to_be_bytes());
        header[6..8].copy_from_slice(&(self.config.blocksize as u16).to_be_bytes());
        header[8..12].copy_from_slice(&time.to_be_bytes());
        let label = &self.config.label[..self.config.label.len().min(31)];
        header[12..12 + label.len()].copy_from_slice(label);
        self.sink.write(&header)
    }

    fn take_qid(&mut self) -> Result<u32> {
        let qid = self.next_qid;
        if qid == u32::MAX {
            return Err(Error::new("too many entries: paqfs qids are u32"));
        }
        self.next_qid = qid + 1;
        Ok(qid)
    }

    fn write_block(&mut self, payload: &[u8], kind: u8) -> Result<u32> {
        debug_assert_eq!(payload.len(), self.config.blocksize as usize);
        let adler = paq_adler32(payload);
        let compressed = if self.config.compress {
            Some(miniz_oxide::deflate::compress_to_vec(payload, COMPRESSION_LEVEL))
        } else {
            None
        };
        let (encoding, bytes): (u8, Cow<'_, [u8]>) = match compressed {
            Some(compressed) if !compressed.is_empty() && compressed.len() < payload.len() => {
                (DEFLATE_ENC, Cow::Owned(compressed))
            }
            _ => (NO_ENC, Cow::Borrowed(payload)),
        };
        let offset = self.sink.position;
        debug_assert!(offset <= u64::from(u32::MAX));
        let mut header = [0u8; BLOCK_HEADER_SIZE];
        header[..4].copy_from_slice(&BLOCK_MAGIC.to_be_bytes());
        let stored = u16::try_from(bytes.len())
            .map_err(|_| Error::new("block payload does not fit the small form"))?;
        header[4..6].copy_from_slice(&stored.to_be_bytes());
        header[6] = kind;
        header[7] = encoding;
        header[8..].copy_from_slice(&adler.to_be_bytes());
        self.sink.write(&header)?;
        self.sink.write(&bytes)?;
        self.sink.blocks += 1;
        Ok(offset as u32)
    }

    fn write_file(&mut self, path: &Path, name: &[u8], metadata: &Metadata) -> Result<Entry> {
        let blocksize = self.config.blocksize as usize;
        let slots = blocksize / OFFSET_SIZE;
        let cap = slots as u64 * blocksize as u64;
        let length = metadata.len();
        if length > cap {
            return Err(Error::new(format!(
                "{}: {length} bytes exceeds the {cap}-byte limit for blocksize {} \
                 ({slots} data blocks); raise -b — refusing rather than dropping the file",
                path.display(),
                self.config.blocksize
            )));
        }
        let mut file =
            File::open(path).map_err(|e| Error::new(format!("open {}: {e}", path.display())))?;
        let mut pointer = vec![0u8; blocksize];
        let mut block = vec![0u8; blocksize];
        let mut slots_used = 0usize;
        let mut total = 0u64;
        loop {
            let mut filled = 0usize;
            while filled < blocksize {
                match file.read(&mut block[filled..]) {
                    Ok(0) => break,
                    Ok(n) => filled += n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        return Err(Error::new(format!("read {}: {e}", path.display())));
                    }
                }
            }
            if filled == 0 {
                break;
            }
            if slots_used == slots {
                return Err(Error::new(format!(
                    "{}: file grew past the {cap}-byte limit for blocksize {} while reading; \
                     refusing rather than dropping the file",
                    path.display(),
                    self.config.blocksize
                )));
            }
            total += filled as u64;
            block[filled..].fill(0);
            let offset = self.write_block(&block, DATA_BLOCK)?;
            put_u32(&mut pointer, slots_used * OFFSET_SIZE, offset);
            slots_used += 1;
        }
        let length = u32::try_from(total).map_err(|_| {
            Error::new(format!("{}: length {total} does not fit a paqfs u32", path.display()))
        })?;
        let pointer_offset = self.write_block(&pointer, POINTER_BLOCK)?;
        let qid = self.take_qid()?;
        self.files += 1;
        if self.config.verbose {
            eprintln!(
                "r9-mkpaqfs: file {:o} {length:>9} {qid:>7} {}",
                metadata.permissions().mode() & 0o777,
                path.display()
            );
        }
        Ok(Entry {
            qid,
            mode: metadata.permissions().mode() & 0o777,
            mtime: entry_mtime(metadata, self.config),
            length,
            name: name.to_vec(),
            offset: pointer_offset,
        })
    }

    fn write_dir(&mut self, path: &Path, name: &[u8], metadata: &Metadata) -> Result<Entry> {
        let blocksize = self.config.blocksize as usize;
        let slots = blocksize / OFFSET_SIZE;
        let children = children_of(path)?;
        let mut blocks: Vec<u32> = Vec::new();
        let mut current = vec![0u8; blocksize];
        let mut used = 0usize;
        for child in &children {
            let child_metadata = fs::symlink_metadata(&child.path)
                .map_err(|e| Error::new(format!("stat {}: {e}", child.path.display())))?;
            if child_metadata.file_type().is_symlink() {
                return Err(Error::new(format!(
                    "{}: symbolic links are not representable in paqfs",
                    child.path.display()
                )));
            }
            let entry_size = MIN_DIR_SIZE + child.name.len() + UID.len() + GID.len();
            if entry_size >= blocksize {
                return Err(Error::new(format!(
                    "{}: directory entry is {entry_size} bytes and does not fit a \
                     {blocksize}-byte block",
                    child.path.display()
                )));
            }
            let entry = if child_metadata.is_dir() {
                self.write_dir(&child.path, &child.name, &child_metadata)?
            } else if child_metadata.is_file() {
                self.write_file(&child.path, &child.name, &child_metadata)?
            } else {
                return Err(Error::new(format!(
                    "{}: unsupported file type (want a regular file or directory)",
                    child.path.display()
                )));
            };
            if used + entry.encoded_size() >= blocksize {
                if blocks.len() == slots {
                    return Err(dir_too_big(path, slots, blocksize));
                }
                blocks.push(self.write_block(&current, DIR_BLOCK)?);
                current.fill(0);
                used = 0;
            }
            entry.encode(&mut current[used..]);
            used += entry.encoded_size();
        }
        if used > 0 {
            if blocks.len() == slots {
                return Err(dir_too_big(path, slots, blocksize));
            }
            blocks.push(self.write_block(&current, DIR_BLOCK)?);
        }
        let mut pointer = vec![0u8; blocksize];
        for (slot, offset) in blocks.iter().enumerate() {
            put_u32(&mut pointer, slot * OFFSET_SIZE, *offset);
        }
        let pointer_offset = self.write_block(&pointer, POINTER_BLOCK)?;
        let qid = self.take_qid()?;
        self.dirs += 1;
        if self.config.verbose {
            eprintln!(
                "r9-mkpaqfs: dir  {:o} {:>9} {qid:>7} {}",
                metadata.permissions().mode() & 0o777,
                "-",
                path.display()
            );
        }
        Ok(Entry {
            qid,
            mode: DMDIR | (metadata.permissions().mode() & 0o777),
            mtime: entry_mtime(metadata, self.config),
            length: 0,
            name: name.to_vec(),
            offset: pointer_offset,
        })
    }
}

fn dir_too_big(path: &Path, slots: usize, blocksize: usize) -> Error {
    Error::new(format!(
        "{}: directory needs more than {slots} dir blocks at blocksize {blocksize}; raise -b",
        path.display()
    ))
}

struct Child {
    name: Vec<u8>,
    path: PathBuf,
}

fn children_of(path: &Path) -> Result<Vec<Child>> {
    let read = fs::read_dir(path)
        .map_err(|e| Error::new(format!("read directory {}: {e}", path.display())))?;
    let mut children = Vec::new();
    for item in read {
        let item =
            item.map_err(|e| Error::new(format!("read directory {}: {e}", path.display())))?;
        let name = item.file_name().as_bytes().to_vec();
        if name.is_empty() || name.contains(&0) {
            return Err(Error::new(format!(
                "{}: entry name is empty or contains NUL",
                item.path().display()
            )));
        }
        children.push(Child { name, path: item.path() });
    }
    children.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(children)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn adler_is_the_seed_zero_variant() {
        assert_eq!(paq_adler32(b""), 0);
        assert_eq!(paq_adler32(b"abc"), 0x024a_0126);
        assert_eq!(paq_adler32(&[0u8; 512]), 0);
    }

    #[test]
    fn a_configured_entry_encodes_its_documented_size() {
        let entry = Entry {
            qid: 7,
            mode: DMDIR | 0o755,
            mtime: 123,
            length: 0,
            name: b"proc".to_vec(),
            offset: 0x100,
        };
        let size = entry.encoded_size();
        assert_eq!(size, 28 + 4 + 4 + 4);
        let mut bytes = vec![0u8; size];
        entry.encode(&mut bytes);
        assert_eq!(u16::from_be_bytes([bytes[0], bytes[1]]) as usize, size);
        assert_eq!(u32::from_be_bytes(bytes[2..6].try_into().unwrap()), 7);
        assert_eq!(u32::from_be_bytes(bytes[6..10].try_into().unwrap()), DMDIR | 0o755);
        assert_eq!(u16::from_be_bytes([bytes[22], bytes[23]]) as usize, 6);
        assert_eq!(&bytes[24..28], b"proc");
        assert_eq!(u16::from_be_bytes([bytes[28], bytes[29]]) as usize, 6);
        assert_eq!(&bytes[30..34], b"none");
    }

    #[test]
    fn bad_blocksizes_are_refused() {
        let config = Config { blocksize: 511, ..Config::new("x") };
        assert!(config.validate().is_err());
        let config = Config { blocksize: 65_536, ..Config::new("x") };
        assert!(config.validate().is_err());
        assert!(Config::new("x").validate().is_ok());
    }
}
