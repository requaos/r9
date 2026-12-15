//! The paqfs image — Harvey `sys/src/cmd/paqfs/{paqfs.h,mkpaqfs.c}` read
//! exactly: a big-endian header, blocks with a header of their own, a
//! trailer naming the root, and `PaqDir` records in the directory blocks.
//!
//! Every offset is checked before it is sliced, and every failure is a
//! typed message: a hostile image is refused, never a panic.

use std::cell::RefCell;
use std::fmt;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};

use crate::sha1::Sha1;

pub const HEADER_MAGIC: u32 = 0x529a_b12b;
pub const BLOCK_MAGIC: u32 = 0x198a_1cbf;
pub const TRAILER_MAGIC: u32 = 0x6b46_e688;
pub const VERSION: u16 = 1;

const HEADER_SIZE: usize = 44;
const TRAILER_SIZE: usize = 28;
const BLOCK_HEADER_SIZE: usize = 12;
/// Maximum entries read from one directory's pointer block, bounding memory on
/// corrupt images with repeated pointer slots.
const MAX_DIR_ENTRIES: usize = 65_536;

const MIN_DIR_SIZE: usize = 28;
/// The small form's magics: a `u16` where the `u32` would be.
const BIG_HEADER_MAGIC: u16 = 0x25a9;
const BIG_BLOCK_MAGIC: u16 = 0x91a8;

/// The largest block `mkpaqfs` may write (512 KiB).
pub const MAX_BLOCK_SIZE: usize = 512 * 1024;

/// The block kind at a block header's seventh byte.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockType {
    DirBlock = 0,
    DataBlock = 1,
    PointerBlock = 2,
}

impl BlockType {
    fn from_u8(value: u8) -> Result<BlockType, String> {
        match value {
            0 => Ok(BlockType::DirBlock),
            1 => Ok(BlockType::DataBlock),
            2 => Ok(BlockType::PointerBlock),
            _ => Err("paqfs: unknown block type".into()),
        }
    }
}

/// One `PaqDir`: a directory entry's fields and the offset of its content
/// (a pointer block for a file or a directory).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub qid: u32,
    pub mode: u32,
    pub mtime: u32,
    pub length: u32,
    pub offset: u32,
    pub name: Vec<u8>,
    pub uid: Vec<u8>,
    pub gid: Vec<u8>,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.mode & r9_9p::DMDIR != 0
    }

    pub fn qid(&self) -> r9_9p::Qid {
        r9_9p::Qid::new((self.mode >> 24) as u8, 0, self.qid as u64)
    }
}

impl fmt::Display for Entry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", String::from_utf8_lossy(&self.name))
    }
}

fn be16(bytes: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(bytes.get(at..at + 2)?.try_into().ok()?))
}

fn be32(bytes: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(bytes.get(at..at + 4)?.try_into().ok()?))
}

/// Harvey libflate's `adler32(0, buf, n)`: the seed-0 variant `mkpaqfs`
/// writes and `paqfs` checks.
pub fn paq_adler32(bytes: &[u8]) -> u32 {
    let mut a = 0u32;
    let mut b = 0u32;
    for &byte in bytes {
        a = (a + byte as u32) % 65_521;
        b = (b + a) % 65_521;
    }
    (b << 16) | a
}

/// Where the archive's bytes come from: the whole image in memory (the
/// tests, and a stdio caller that already has it), or the raw file read
/// at block offsets — a 300 TiB store's image, or the boot image, must
/// never be resident whole.
enum Image {
    Memory(Vec<u8>),
    File { file: RefCell<File>, len: usize },
}

impl Image {
    fn len(&self) -> usize {
        match self {
            Image::Memory(image) => image.len(),
            Image::File { len, .. } => *len,
        }
    }

    fn read_at(&self, offset: usize, buf: &mut [u8]) -> Result<(), String> {
        let end = offset.checked_add(buf.len()).ok_or("paqfs: image offset overflow")?;
        if end > self.len() {
            return Err("paqfs: read outside the image".into());
        }
        match self {
            Image::Memory(image) => buf.copy_from_slice(&image[offset..end]),
            Image::File { file, .. } => {
                let mut file = file.borrow_mut();
                file.seek(SeekFrom::Start(offset as u64))
                    .map_err(|e| format!("paqfs: seek: {e}"))?;
                file.read_exact(buf).map_err(|e| format!("paqfs: read: {e}"))?;
            }
        }
        Ok(())
    }
}

/// A validated paqfs image.
pub struct Archive {
    image: Image,
    blocksize: usize,
    root: u32,
    time: u32,
    label: Vec<u8>,
    big_header: bool,
}

impl Archive {
    /// Parse and validate the header and trailer of an in-memory image.
    /// Blocks are decoded on demand, each with its own magic, size, type,
    /// encoding and adler32.
    pub fn open(image: Vec<u8>) -> Result<Archive, String> {
        Archive::from_image(Image::Memory(image))
    }

    /// Parse and validate a file-backed image: blocks are read at their
    /// offsets, so the archive is never resident whole.
    pub fn open_file(file: File) -> Result<Archive, String> {
        let len = usize::try_from(file.metadata().map_err(|e| format!("paqfs: stat: {e}"))?.len())
            .map_err(|_| "paqfs: image too large".to_string())?;
        Archive::from_image(Image::File { file: RefCell::new(file), len })
    }

    fn from_image(image: Image) -> Result<Archive, String> {
        let len = image.len();
        if len < HEADER_SIZE + TRAILER_SIZE {
            return Err("paqfs: image smaller than header and trailer".into());
        }
        let mut header = [0u8; HEADER_SIZE];
        image.read_at(0, &mut header)?;
        let (version, blocksize, big_header) = if be32(&header, 0) == Some(HEADER_MAGIC) {
            (be16(&header, 4), be16(&header, 6).map(usize::from), false)
        } else if be16(&header, 0) == Some(BIG_HEADER_MAGIC) {
            (be16(&header, 2), be32(&header, 4).map(|n| n as usize), true)
        } else {
            return Err("paqfs: bad header magic".into());
        };
        if version != Some(VERSION) {
            return Err("paqfs: unsupported header version".into());
        }
        let blocksize = blocksize.ok_or("paqfs: header truncated")?;
        if !(512..=MAX_BLOCK_SIZE).contains(&blocksize) {
            return Err("paqfs: bad block size".into());
        }
        let time = be32(&header, 8).ok_or("paqfs: header truncated")?;
        let label = header[12..44].to_vec();
        let mut trailer = [0u8; TRAILER_SIZE];
        image.read_at(len - TRAILER_SIZE, &mut trailer)?;
        if be32(&trailer, 0) != Some(TRAILER_MAGIC) {
            return Err("paqfs: bad trailer magic".into());
        }
        let root = be32(&trailer, 4).ok_or("paqfs: trailer truncated")?;
        Ok(Archive { image, blocksize, root, time, label, big_header })
    }

    pub fn blocksize(&self) -> usize {
        self.blocksize
    }

    pub fn time(&self) -> u32 {
        self.time
    }

    pub fn label(&self) -> &[u8] {
        &self.label
    }

    /// The header's small or big form, as it was read.
    pub fn big_header(&self) -> bool {
        self.big_header
    }

    /// The trailer's digest against a SHA-1 of every preceding byte, read
    /// in chunks so a file-backed image stays non-resident.
    pub fn verify_sha1(&self) -> bool {
        let len = self.image.len();
        if len < 20 {
            return false;
        }
        let covered = len - 20;
        let mut state = Sha1::new();
        let mut chunk = [0u8; 64 * 1024];
        let mut offset = 0usize;
        while offset < covered {
            let n = (covered - offset).min(chunk.len());
            if self.image.read_at(offset, &mut chunk[..n]).is_err() {
                return false;
            }
            state.update(&chunk[..n]);
            offset += n;
        }
        let mut trailer = [0u8; 20];
        if self.image.read_at(covered, &mut trailer).is_err() {
            return false;
        }
        state.finish() == trailer
    }

    /// Decode the block at `offset`, which must be of `expected`'s kind.
    /// NoEnc blocks are `blocksize` bytes on disk; DeflateEnc blocks
    /// inflate to exactly `blocksize`, a hard cap on a decompression bomb.
    pub fn read_block(&self, offset: u32, expected: BlockType) -> Result<Vec<u8>, String> {
        let offset = offset as usize;
        let mut header = [0u8; BLOCK_HEADER_SIZE];
        self.image
            .read_at(offset, &mut header)
            .map_err(|_| "paqfs: block offset outside the image".to_string())?;
        let (size, kind, encoding, adler) = if be32(&header, 0) == Some(BLOCK_MAGIC) {
            (
                be16(&header, 4).map(usize::from),
                header[6],
                header[7],
                be32(&header, 8),
            )
        } else if be16(&header, 0) == Some(BIG_BLOCK_MAGIC) {
            (
                be32(&header, 2).map(|n| n as usize),
                header[6],
                header[7],
                be32(&header, 8),
            )
        } else {
            return Err("paqfs: bad block magic".into());
        };
        let size = size.ok_or("paqfs: block header truncated")?;
        let kind = BlockType::from_u8(kind)?;
        if kind != expected {
            return Err("paqfs: block type mismatch".into());
        }
        if size > self.blocksize {
            return Err("paqfs: block size exceeds blocksize".into());
        }
        let adler = adler.ok_or("paqfs: block header truncated")?;
        let payload = offset.checked_add(BLOCK_HEADER_SIZE).ok_or("paqfs: block size overflow")?;
        let decoded = match encoding {
            0 => {
                let mut data = vec![0u8; self.blocksize];
                self.image.read_at(payload, &mut data)?;
                data
            }
            1 => {
                let mut compressed = vec![0u8; size];
                self.image.read_at(payload, &mut compressed)?;
                let inflated = miniz_oxide::inflate::decompress_to_vec_with_limit(
                    &compressed,
                    self.blocksize,
                )
                .map_err(|_| "paqfs: inflate failed".to_string())?;
                if inflated.len() != self.blocksize {
                    return Err("paqfs: inflate length mismatch".into());
                }
                inflated
            }
            _ => return Err("paqfs: unknown block encoding".into()),
        };
        if paq_adler32(&decoded) != adler {
            return Err("paqfs: adler32 mismatch".into());
        }
        Ok(decoded)
    }

    /// The root's entry: the first record of the trailer's DirBlock.
    pub fn root_entry(&self) -> Result<Entry, String> {
        let block = self.read_block(self.root, BlockType::DirBlock)?;
        parse_entry(&block, 0)?.map(|(entry, _)| entry).ok_or("paqfs: empty root block".into())
    }

    /// All entries of a directory, in the image's order.
    pub fn read_dir(&self, dir: &Entry) -> Result<Vec<Entry>, String> {
        if !dir.is_dir() {
            return Err("paqfs: not a directory".into());
        }
        let pointer = self.read_block(dir.offset, BlockType::PointerBlock)?;
        let mut entries = Vec::new();
        for slot in 0..self.blocksize / 4 {
            let offset = be32(&pointer, slot * 4).ok_or("paqfs: pointer block truncated")?;
            if offset == 0 {
                break;
            }
            let block = self.read_block(offset, BlockType::DirBlock)?;
            let mut at = 0usize;
            while let Some((entry, next)) = parse_entry(&block, at)? {
                if entries.len() >= MAX_DIR_ENTRIES {
                    return Err("paqfs: directory too large".into());
                }
                entries.push(entry);
                at = next;
            }
        }
        Ok(entries)
    }

    /// Up to `buf.len()` bytes of a file at byte offset `offset`, clamped
    /// to the entry's length.
    pub fn read_at(&self, entry: &Entry, offset: u64, buf: &mut [u8]) -> Result<usize, String> {
        if entry.is_dir() {
            return Err("paqfs: is a directory".into());
        }
        let length = u64::from(entry.length);
        if offset >= length {
            return Ok(0);
        }
        let want = (length - offset).min(buf.len() as u64) as usize;
        let blocksize = self.blocksize as u64;
        let pointer = self.read_block(entry.offset, BlockType::PointerBlock)?;
        let mut done = 0usize;
        while done < want {
            let position = offset + done as u64;
            let index = (position / blocksize) as usize;
            let inside = (position % blocksize) as usize;
            if index >= self.blocksize / 4 {
                return Err("paqfs: file offset past the pointer block".into());
            }
            let block_offset = be32(&pointer, index * 4).ok_or("paqfs: pointer block truncated")?;
            if block_offset == 0 {
                return Err("paqfs: pointer block shorter than the file".into());
            }
            let data = self.read_block(block_offset, BlockType::DataBlock)?;
            let n = (want - done).min(self.blocksize - inside);
            buf[done..done + n].copy_from_slice(&data[inside..inside + n]);
            done += n;
        }
        Ok(done)
    }
}

/// One `PaqDir` at `at`: its size counts itself and its three strings.
/// `Ok(None)` ends a block's scan at clean zero padding; a non-zero malformed
/// record is a corruption error.
fn parse_entry(block: &[u8], at: usize) -> Result<Option<(Entry, usize)>, String> {
    if at >= block.len() {
        return Ok(None);
    }
    if at + 1 == block.len() {
        return if block[at] == 0 {
            Ok(None)
        } else {
            Err("paqfs: corrupt directory entry".into())
        };
    }
    let size = be16(block, at)
        .map(usize::from)
        .ok_or("paqfs: corrupt directory entry")?;
    if size == 0 {
        return Ok(None);
    }
    if size < MIN_DIR_SIZE {
        return Err("paqfs: corrupt directory entry".into());
    }
    let end = at.checked_add(size).ok_or("paqfs: directory entry overflow")?;
    if end > block.len() {
        return Err("paqfs: corrupt directory entry".into());
    }
    let qid = be32(block, at + 2).ok_or("paqfs: directory entry truncated")?;
    let mode = be32(block, at + 6).ok_or("paqfs: directory entry truncated")?;
    let mtime = be32(block, at + 10).ok_or("paqfs: directory entry truncated")?;
    let length = be32(block, at + 14).ok_or("paqfs: directory entry truncated")?;
    let offset = be32(block, at + 18).ok_or("paqfs: directory entry truncated")?;
    let mut strings = Vec::with_capacity(3);
    let mut p = at + 22;
    for _ in 0..3 {
        let count = be16(block, p)
            .map(usize::from)
            .ok_or("paqfs: corrupt directory entry")?;
        if count < 2 || p + count > end {
            return Err("paqfs: corrupt directory entry".into());
        }
        strings.push(block[p + 2..p + count].to_vec());
        p += count;
    }
    if p != end {
        return Err("paqfs: corrupt directory entry".into());
    }
    let mut strings = strings.into_iter();
    let (Some(name), Some(uid), Some(gid)) = (strings.next(), strings.next(), strings.next())
    else {
        return Err("paqfs: corrupt directory entry".into());
    };
    Ok(Some((Entry { qid, mode, mtime, length, offset, name, uid, gid }, end)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_adler_variant_is_the_seeded_zero_one() {
        assert_eq!(paq_adler32(b""), 0);
        // zlib's adler32 with the RFC seed would be 1 for the empty input.
        assert_eq!(paq_adler32(b"abc"), 0x024a_0126);
        assert_eq!(paq_adler32(&[0u8; 512]), 0);
    }

    #[test]
    fn header_and_trailer_are_checked_before_any_block() {
        let mut image = vec![0u8; HEADER_SIZE + TRAILER_SIZE];
        image[..4].copy_from_slice(&HEADER_MAGIC.to_be_bytes());
        image[4..6].copy_from_slice(&VERSION.to_be_bytes());
        image[6..8].copy_from_slice(&512u16.to_be_bytes());
        let trailer = image.len() - TRAILER_SIZE;
        image[trailer..trailer + 4].copy_from_slice(&TRAILER_MAGIC.to_be_bytes());
        assert!(Archive::open(image.clone()).is_ok());

        let mut bad = image.clone();
        bad[0] = 0;
        assert_eq!(Archive::open(bad).err().unwrap(), "paqfs: bad header magic");
        let mut bad = image.clone();
        bad[4..6].copy_from_slice(&2u16.to_be_bytes());
        assert_eq!(Archive::open(bad).err().unwrap(), "paqfs: unsupported header version");
        let mut bad = image.clone();
        bad[6..8].copy_from_slice(&0u16.to_be_bytes());
        assert_eq!(Archive::open(bad).err().unwrap(), "paqfs: bad block size");
        let mut bad = image;
        bad[trailer] = 0;
        assert_eq!(Archive::open(bad).err().unwrap(), "paqfs: bad trailer magic");
        assert_eq!(
            Archive::open(vec![0; 10]).err().unwrap(),
            "paqfs: image smaller than header and trailer"
        );
    }

    #[test]
    fn the_big_header_form_is_read_too() {
        let mut image = vec![0u8; HEADER_SIZE + TRAILER_SIZE];
        image[..2].copy_from_slice(&BIG_HEADER_MAGIC.to_be_bytes());
        image[2..4].copy_from_slice(&VERSION.to_be_bytes());
        image[4..8].copy_from_slice(&65_536u32.to_be_bytes());
        let trailer = image.len() - TRAILER_SIZE;
        image[trailer..trailer + 4].copy_from_slice(&TRAILER_MAGIC.to_be_bytes());
        let archive = Archive::open(image).unwrap();
        assert!(archive.big_header());
        assert_eq!(archive.blocksize(), 65_536);
    }

    #[test]
    fn a_truncated_or_wrong_kind_block_is_an_error() {
        let mut image = vec![0u8; HEADER_SIZE + TRAILER_SIZE];
        image[..4].copy_from_slice(&HEADER_MAGIC.to_be_bytes());
        image[4..6].copy_from_slice(&VERSION.to_be_bytes());
        image[6..8].copy_from_slice(&512u16.to_be_bytes());
        let trailer = image.len() - TRAILER_SIZE;
        image[trailer..trailer + 4].copy_from_slice(&TRAILER_MAGIC.to_be_bytes());
        let archive = Archive::open(image).unwrap();
        assert_eq!(
            archive.read_block(0, BlockType::DirBlock).unwrap_err(),
            "paqfs: bad block magic"
        );
        assert_eq!(
            archive.read_block(u32::MAX, BlockType::DirBlock).unwrap_err(),
            "paqfs: block offset outside the image"
        );
    }

    #[test]
    fn malformed_nonzero_dir_entries_error_instead_of_silently_truncating() {
        let mut block = vec![0u8; 512];
        // Non-zero size smaller than MIN_DIR_SIZE (28) is corruption, not clean padding.
        block[..2].copy_from_slice(&10u16.to_be_bytes());
        assert!(parse_entry(&block, 0).is_err());

        // Valid size header (30 bytes), but strings only consume 28 bytes (p != end).
        let mut mismatch = vec![0u8; 512];
        mismatch[..2].copy_from_slice(&30u16.to_be_bytes());
        mismatch[22..24].copy_from_slice(&2u16.to_be_bytes());
        mismatch[24..26].copy_from_slice(&2u16.to_be_bytes());
        mismatch[26..28].copy_from_slice(&2u16.to_be_bytes());
        assert!(parse_entry(&mismatch, 0).is_err());
    }
}
