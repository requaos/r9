//! tag — the 64-byte tag record, its explicit codec and the tag slab (D-10,
//! STOR-03, STOR-08).
//!
//! One tag per stored block names the score, the byte offset of the payload
//! inside its 64 KiB super-block, the stored and original sizes, the block
//! type and the compression algorithm.  The record is exactly 64 bytes: the
//! guide's 12-byte nonce is dropped because encryption at rest is not this
//! layer (D-10).  The 80-byte reversible alternative is recorded in
//! `13-CONTEXT.md`, not built.
//!
//! The codec is explicit little-endian reads and writes, never a pointer
//! cast: the crate holds the forbid attribute, and every decoded field is
//! bounds-checked before a caller can allocate from it (T-13-01, T-13-03).

/// The data super-block size: 64 KiB, sixteen 4 KiB pages.
pub const BLOCK_SIZE: usize = 65_536;
/// The page size the super-block is built from.
pub const PAGE_SIZE: usize = 4_096;
/// How many 4 KiB pages one data super-block holds.
pub const SUPERBLOCK_PAGES: usize = BLOCK_SIZE / PAGE_SIZE;
/// The tag record's size in bytes (D-10).
pub const TAG_ENTRY_SIZE: usize = 64;
/// How many tags one 1 KiB slab holds.
pub const TAGS_PER_SLAB: usize = 16;
/// The tag slab's size: one slab per data super-block.
pub const TAG_SLAB_SIZE: usize = TAGS_PER_SLAB * TAG_ENTRY_SIZE;

/// No compression: the payload is the plaintext.
pub const COMPRESS_NONE: u8 = 0;
/// Zstandard, reserved for plan 13-05 (the codec decision).
pub const COMPRESS_ZSTD: u8 = 1;
/// LZ4, reserved.
pub const COMPRESS_LZ4: u8 = 2;

/// What a stored block is for.  `Meta` is the engine's own metadata (the
/// snapshot table and friends) and a leaf for GC.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum BlockType {
    /// File data.
    Data = 0,
    /// A pointer block, naming other blocks' scores.
    Pointer = 1,
    /// A directory block.
    Dir = 2,
    /// Engine metadata: the snapshot table and the like.
    Meta = 3,
}

impl BlockType {
    /// The block type whose byte is `value`, or `None`.
    pub fn from_u8(value: u8) -> Option<BlockType> {
        match value {
            0 => Some(BlockType::Data),
            1 => Some(BlockType::Pointer),
            2 => Some(BlockType::Dir),
            3 => Some(BlockType::Meta),
            _ => None,
        }
    }
}

/// How a stored payload is encoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum CompressionAlgo {
    /// The payload is the plaintext.
    None = 0,
    /// Zstandard; carried now, built in plan 13-05.
    Zstd = 1,
    /// LZ4; carried now, reserved.
    Lz4 = 2,
}

impl CompressionAlgo {
    /// The algorithm whose byte is `value`, or `None`.
    pub fn from_u8(value: u8) -> Option<CompressionAlgo> {
        match value {
            0 => Some(CompressionAlgo::None),
            1 => Some(CompressionAlgo::Zstd),
            2 => Some(CompressionAlgo::Lz4),
            _ => None,
        }
    }
}

/// One block's tag: exactly 64 bytes (D-10).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TagEntry {
    /// The block's score, BLAKE3 over its plaintext.
    pub blake3_tag: [u8; 32],
    /// The payload's byte offset inside its 64 KiB super-block.
    pub offset: u64,
    /// The stored payload's size in bytes.
    pub compressed_size: u64,
    /// The plaintext's size in bytes.
    pub original_size: u64,
    /// A [`BlockType`] byte.
    pub block_type: u8,
    /// A [`CompressionAlgo`] byte.
    pub compression_algo: u8,
    /// Reserved, encoded as zero; a future field must not need a new size.
    pub _reserved: [u8; 6],
}

const _: () = assert!(core::mem::size_of::<TagEntry>() == TAG_ENTRY_SIZE);

impl TagEntry {
    /// Encode the record little-endian into exactly 64 bytes.
    pub fn encode(&self, out: &mut [u8; TAG_ENTRY_SIZE]) {
        out[0..32].copy_from_slice(&self.blake3_tag);
        out[32..40].copy_from_slice(&self.offset.to_le_bytes());
        out[40..48].copy_from_slice(&self.compressed_size.to_le_bytes());
        out[48..56].copy_from_slice(&self.original_size.to_le_bytes());
        out[56] = self.block_type;
        out[57] = self.compression_algo;
        out[58..64].fill(0);
    }

    /// Decode and validate a 64-byte record.
    ///
    /// Every field a caller could allocate from is bounded here, before any
    /// allocation: `offset + compressed_size <= 65,536` and
    /// `original_size <= 65,536` (T-13-03).  The reserved bytes are not
    /// required to be zero on decode, so a later field can use them.
    pub fn decode(bytes: &[u8; TAG_ENTRY_SIZE]) -> Result<TagEntry, TagError> {
        let mut blake3_tag = [0u8; 32];
        blake3_tag.copy_from_slice(&bytes[0..32]);
        let offset = u64::from_le_bytes(bytes[32..40].try_into().expect("eight bytes"));
        let compressed_size = u64::from_le_bytes(bytes[40..48].try_into().expect("eight bytes"));
        let original_size = u64::from_le_bytes(bytes[48..56].try_into().expect("eight bytes"));
        let block_type = bytes[56];
        let compression_algo = bytes[57];
        let mut _reserved = [0u8; 6];
        _reserved.copy_from_slice(&bytes[58..64]);

        if offset >= BLOCK_SIZE as u64 {
            return Err(TagError::BlockBounds);
        }
        let end = offset.checked_add(compressed_size).ok_or(TagError::BlockBounds)?;
        if end > BLOCK_SIZE as u64 {
            return Err(TagError::BlockBounds);
        }
        if original_size > BLOCK_SIZE as u64 {
            return Err(TagError::OriginalTooLarge);
        }
        if BlockType::from_u8(block_type).is_none() {
            return Err(TagError::BadBlockType);
        }
        if CompressionAlgo::from_u8(compression_algo).is_none() {
            return Err(TagError::BadCompressionAlgo);
        }
        Ok(TagEntry {
            blake3_tag,
            offset,
            compressed_size,
            original_size,
            block_type,
            compression_algo,
            _reserved,
        })
    }
}

/// What a tag read can refuse.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TagError {
    /// The slot number is not `0..16`.
    SlotOutOfRange,
    /// The slab is shorter than 1 KiB.
    ShortSlab,
    /// The slot holds no tag (all 64 bytes are zero).
    Empty,
    /// `offset + compressed_size` reaches past the 64 KiB super-block.
    BlockBounds,
    /// `original_size` is above 64 KiB.
    OriginalTooLarge,
    /// The block-type byte names no [`BlockType`].
    BadBlockType,
    /// The compression byte names no [`CompressionAlgo`].
    BadCompressionAlgo,
}

/// One data super-block's 1 KiB tag slab: sixteen 64-byte records.
#[derive(Debug)]
pub struct TagTable<'a> {
    slab: &'a mut [u8],
}

impl<'a> TagTable<'a> {
    /// Wrap a 1 KiB slab; a shorter slice is [`TagError::ShortSlab`].
    pub fn new(slab: &'a mut [u8]) -> Result<TagTable<'a>, TagError> {
        if slab.len() < TAG_SLAB_SIZE {
            return Err(TagError::ShortSlab);
        }
        Ok(TagTable { slab })
    }

    /// The bytes of `slot`, bounds-checked.
    fn slot_bytes(&self, slot: u8) -> Result<&[u8], TagError> {
        if slot as usize >= TAGS_PER_SLAB {
            return Err(TagError::SlotOutOfRange);
        }
        let start = slot as usize * TAG_ENTRY_SIZE;
        Ok(&self.slab[start..start + TAG_ENTRY_SIZE])
    }

    /// Whether `slot` holds no tag.
    pub fn is_empty(&self, slot: u8) -> Result<bool, TagError> {
        Ok(self.slot_bytes(slot)?.iter().all(|&byte| byte == 0))
    }

    /// Read and validate `slot`'s tag.
    pub fn entry(&self, slot: u8) -> Result<TagEntry, TagError> {
        let bytes = self.slot_bytes(slot)?;
        if bytes.iter().all(|&byte| byte == 0) {
            return Err(TagError::Empty);
        }
        let record: &[u8; TAG_ENTRY_SIZE] = bytes.try_into().expect("a slot is exactly 64 bytes");
        TagEntry::decode(record)
    }

    /// Write `entry` into `slot`.
    pub fn set(&mut self, slot: u8, entry: &TagEntry) -> Result<(), TagError> {
        let mut record = [0u8; TAG_ENTRY_SIZE];
        entry.encode(&mut record);
        self.slab_mut(slot)?.copy_from_slice(&record);
        Ok(())
    }

    /// Zero `slot`.
    pub fn clear(&mut self, slot: u8) -> Result<(), TagError> {
        self.slab_mut(slot)?.fill(0);
        Ok(())
    }

    fn slab_mut(&mut self, slot: u8) -> Result<&mut [u8], TagError> {
        if slot as usize >= TAGS_PER_SLAB {
            return Err(TagError::SlotOutOfRange);
        }
        let start = slot as usize * TAG_ENTRY_SIZE;
        Ok(&mut self.slab[start..start + TAG_ENTRY_SIZE])
    }
}

/// The device address of tag `slot` of `block`: the slab's `block`-th 1 KiB
/// range, `slot` 64-byte records in.  Checked: `slot >= 16` and any overflow
/// are `None`.
pub fn tag_addr(tag_start: u64, block: u64, slot: u8) -> Option<u64> {
    if slot as usize >= TAGS_PER_SLAB {
        return None;
    }
    tag_start
        .checked_add(block.checked_mul(TAG_SLAB_SIZE as u64)?)?
        .checked_add(slot as u64 * TAG_ENTRY_SIZE as u64)
}

/// The block and slot a tag address names, or `None` when the address is
/// before the tag region, unaligned to a 64-byte record, or past its slab.
pub fn block_slot_of_tag_addr(tag_start: u64, addr: u64) -> Option<(u64, u8)> {
    let delta = addr.checked_sub(tag_start)?;
    let block = delta / TAG_SLAB_SIZE as u64;
    let within = delta % TAG_SLAB_SIZE as u64;
    if !within.is_multiple_of(TAG_ENTRY_SIZE as u64) {
        return None;
    }
    Some((block, (within / TAG_ENTRY_SIZE as u64) as u8))
}
