//! format — the on-disk geometry: a 4 KiB header, 64 KiB of zero padding,
//! one 1 KiB tag slab per 64 KiB data super-block and the arena (D-12).
//!
//! The header is BLAKE3-checksummed over its whole 4 KiB with the checksum
//! field zeroed, so a stale or hostile image is refused as `BadHeader`
//! rather than trusted (T-13-01).  The geometry makes a block's arena and
//! arena-local index a shift and a mask, not a table: that is the shape GC's
//! per-arena sets need at 300 TiB.
//!
//! Two named-root slots hang in the header: Fossil's filesystem root
//! (13-03) and the snapshot table (13-04).  The engine does not interpret
//! them, which is why they land now rather than as a format change later.

use crypto::mac::blake3_hash;

use crate::VentiError;
use crate::blockdev::BlockDevice;
use crate::tag::{BLOCK_SIZE, TAG_SLAB_SIZE, block_slot_of_tag_addr, tag_addr};

/// The header's size: one 4 KiB page at offset 0.
pub const HEADER_SIZE: usize = 4096;
/// The header region: 4 KiB of header and 60 KiB of zero padding, so the tag
/// region starts 64 KiB-aligned.
pub const HEADER_REGION: u64 = 65_536;
/// The header's magic: `R9VENTI1`.
pub const MAGIC: [u8; 8] = *b"R9VENTI1";
/// The header's version.
pub const VERSION: u32 = 1;
/// The default arena width: 1 TiB of 64 KiB blocks.
pub const DEFAULT_ARENA_SHIFT: u8 = 24;
/// The arena shift's lower bound.
pub const MIN_ARENA_SHIFT: u8 = 8;
/// The arena shift's upper bound.
pub const MAX_ARENA_SHIFT: u8 = 32;
/// The smallest device the format accepts: the header region plus 64
/// super-blocks with their slabs.
pub const MIN_DEVICE_SIZE: u64 = HEADER_REGION + 64 * (BLOCK_SIZE as u64 + TAG_SLAB_SIZE as u64);

const O_MAGIC: usize = 0;
const O_VERSION: usize = 8;
const O_BLOCK_SIZE: usize = 12;
const O_ARENA_SHIFT: usize = 16;
const O_BLOCK_COUNT: usize = 64;
const O_TAG_START: usize = 72;
const O_ARENA_START: usize = 80;
const O_NEXT_BLOCK: usize = 88;
const O_USER_SET: usize = 96;
const O_USER_ROOT: usize = 97;
const O_AUX_SET: usize = 129;
const O_AUX_ROOT: usize = 130;
const O_CHECKSUM: usize = HEADER_SIZE - 32;

/// The store's fixed on-disk shape.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Geometry {
    /// The data super-block size: 65,536.
    pub block_size: u32,
    /// `log2` of blocks in one arena.
    pub arena_shift: u8,
    /// Data super-blocks the device holds.
    pub block_count: u64,
    /// The tag region's first byte: 65,536.
    pub tag_start: u64,
    /// The arena's first byte: 64 KiB-aligned.
    pub arena_start: u64,
}

impl Geometry {
    /// The geometry of a `device_size`-byte device with `arena_shift`.
    ///
    /// `block_count = floor((size - 64 KiB) / (64 KiB + 1 KiB))`, rounded
    /// down to a multiple of 64 so the tag region is a whole number of 64 KiB
    /// spans and the arena is 64 KiB-aligned.
    pub fn new(device_size: u64, arena_shift: u8) -> Result<Geometry, VentiError> {
        if !(MIN_ARENA_SHIFT..=MAX_ARENA_SHIFT).contains(&arena_shift) {
            return Err(VentiError::BadGeometry("arena shift outside 8..=32"));
        }
        if device_size < MIN_DEVICE_SIZE {
            return Err(VentiError::TooSmall { needed: MIN_DEVICE_SIZE, device: device_size });
        }
        let per_block = BLOCK_SIZE as u64 + TAG_SLAB_SIZE as u64;
        let mut block_count = (device_size - HEADER_REGION) / per_block;
        block_count -= block_count % 64;
        if block_count == 0 {
            return Err(VentiError::TooSmall { needed: MIN_DEVICE_SIZE, device: device_size });
        }
        let tag_start = HEADER_REGION;
        let arena_start = tag_start
            .checked_add(
                block_count
                    .checked_mul(TAG_SLAB_SIZE as u64)
                    .ok_or(VentiError::BadGeometry("tag region"))?,
            )
            .ok_or(VentiError::BadGeometry("tag region"))?;
        Ok(Geometry {
            block_size: BLOCK_SIZE as u32,
            arena_shift,
            block_count,
            tag_start,
            arena_start,
        })
    }

    /// The geometry decoded from a header, checked against the device.
    pub fn validate(&self, device_size: u64) -> Result<(), VentiError> {
        if self.block_size != BLOCK_SIZE as u32 {
            return Err(VentiError::BadHeader("block size"));
        }
        if !(MIN_ARENA_SHIFT..=MAX_ARENA_SHIFT).contains(&self.arena_shift) {
            return Err(VentiError::BadHeader("arena shift"));
        }
        if self.block_count == 0 || !self.block_count.is_multiple_of(64) {
            return Err(VentiError::BadHeader("block count"));
        }
        if self.tag_start != HEADER_REGION {
            return Err(VentiError::BadHeader("tag start"));
        }
        let arena_start = self
            .tag_start
            .checked_add(
                self.block_count
                    .checked_mul(TAG_SLAB_SIZE as u64)
                    .ok_or(VentiError::BadHeader("tag region"))?,
            )
            .ok_or(VentiError::BadHeader("tag region"))?;
        if self.arena_start != arena_start {
            return Err(VentiError::BadHeader("arena start"));
        }
        let end = self
            .arena_start
            .checked_add(
                self.block_count
                    .checked_mul(BLOCK_SIZE as u64)
                    .ok_or(VentiError::BadHeader("arena"))?,
            )
            .ok_or(VentiError::BadHeader("arena"))?;
        if end > device_size {
            return Err(VentiError::BadHeader("device smaller than its geometry"));
        }
        Ok(())
    }

    /// The address of tag `slot` of `block`; `None` past the block count or
    /// overflow.
    pub fn tag_addr(&self, block: u64, slot: u8) -> Option<u64> {
        if block >= self.block_count {
            return None;
        }
        tag_addr(self.tag_start, block, slot)
    }

    /// The block and slot a tag address names; `None` outside the tag region
    /// or past the block count.
    pub fn block_slot_of_tag_addr(&self, addr: u64) -> Option<(u64, u8)> {
        let (block, slot) = block_slot_of_tag_addr(self.tag_start, addr)?;
        if block >= self.block_count { None } else { Some((block, slot)) }
    }

    /// The address of `offset` in `block`'s super-block; `None` past the
    /// block count or the super-block.
    pub fn payload_addr(&self, block: u64, offset: u64) -> Option<u64> {
        if block >= self.block_count || offset >= BLOCK_SIZE as u64 {
            return None;
        }
        self.arena_start.checked_add(block.checked_mul(BLOCK_SIZE as u64)?)?.checked_add(offset)
    }

    /// The arena `block` belongs to: a shift, never a table lookup.
    pub fn arena_of(&self, block: u64) -> u64 {
        block >> self.arena_shift
    }

    /// `block`'s index inside its arena: a mask, never a table lookup.
    pub fn local_block(&self, block: u64) -> u32 {
        (block & ((1u64 << self.arena_shift) - 1)) as u32
    }
}

/// The store's header: the geometry, `next_block` and the two named roots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Header {
    /// The store's shape.
    pub geometry: Geometry,
    /// The first super-block that has not been opened.
    pub next_block: u64,
    /// Fossil's filesystem root (13-03).
    pub user_root: Option<[u8; 32]>,
    /// The snapshot table's root (13-04).
    pub aux_root: Option<[u8; 32]>,
    /// BLAKE3 over the 4 KiB header with this field zeroed.
    pub checksum: [u8; 32],
}

impl Header {
    /// A fresh header at `next_block = 0` with no roots.
    pub fn new(geometry: Geometry) -> Header {
        Header { geometry, next_block: 0, user_root: None, aux_root: None, checksum: [0; 32] }
    }

    /// Encode the 4 KiB header, checksum included.
    pub fn encode(&self, out: &mut [u8; HEADER_SIZE]) {
        out.fill(0);
        out[O_MAGIC..O_MAGIC + 8].copy_from_slice(&MAGIC);
        out[O_VERSION..O_VERSION + 4].copy_from_slice(&VERSION.to_le_bytes());
        out[O_BLOCK_SIZE..O_BLOCK_SIZE + 4]
            .copy_from_slice(&self.geometry.block_size.to_le_bytes());
        out[O_ARENA_SHIFT] = self.geometry.arena_shift;
        out[O_BLOCK_COUNT..O_BLOCK_COUNT + 8]
            .copy_from_slice(&self.geometry.block_count.to_le_bytes());
        out[O_TAG_START..O_TAG_START + 8].copy_from_slice(&self.geometry.tag_start.to_le_bytes());
        out[O_ARENA_START..O_ARENA_START + 8]
            .copy_from_slice(&self.geometry.arena_start.to_le_bytes());
        out[O_NEXT_BLOCK..O_NEXT_BLOCK + 8].copy_from_slice(&self.next_block.to_le_bytes());
        if let Some(root) = &self.user_root {
            out[O_USER_SET] = 1;
            out[O_USER_ROOT..O_USER_ROOT + 32].copy_from_slice(root);
        }
        if let Some(root) = &self.aux_root {
            out[O_AUX_SET] = 1;
            out[O_AUX_ROOT..O_AUX_ROOT + 32].copy_from_slice(root);
        }
        let checksum = blake3_hash(out);
        out[O_CHECKSUM..O_CHECKSUM + 32].copy_from_slice(&checksum);
    }

    /// Decode and validate a 4 KiB header.  The checksum is verified last,
    /// after the fields it covers are known to be well-formed.
    pub fn decode(bytes: &[u8; HEADER_SIZE]) -> Result<Header, VentiError> {
        if bytes[O_MAGIC..O_MAGIC + 8] != MAGIC {
            return Err(VentiError::BadHeader("magic"));
        }
        let version =
            u32::from_le_bytes(bytes[O_VERSION..O_VERSION + 4].try_into().expect("four bytes"));
        if version != VERSION {
            return Err(VentiError::BadHeader("version"));
        }
        let block_size = u32::from_le_bytes(
            bytes[O_BLOCK_SIZE..O_BLOCK_SIZE + 4].try_into().expect("four bytes"),
        );
        let arena_shift = bytes[O_ARENA_SHIFT];
        let geometry = Geometry {
            block_size,
            arena_shift,
            block_count: u64::from_le_bytes(
                bytes[O_BLOCK_COUNT..O_BLOCK_COUNT + 8].try_into().expect("eight bytes"),
            ),
            tag_start: u64::from_le_bytes(
                bytes[O_TAG_START..O_TAG_START + 8].try_into().expect("eight bytes"),
            ),
            arena_start: u64::from_le_bytes(
                bytes[O_ARENA_START..O_ARENA_START + 8].try_into().expect("eight bytes"),
            ),
        };
        let next_block = u64::from_le_bytes(
            bytes[O_NEXT_BLOCK..O_NEXT_BLOCK + 8].try_into().expect("eight bytes"),
        );
        if next_block > geometry.block_count {
            return Err(VentiError::BadHeader("next block past the block count"));
        }
        // The tag region and the arena are derived from the block count, so
        // they must agree with it; validate does that and the device check.
        geometry.validate(u64::MAX)?;

        let user_root = read_root(bytes, O_USER_SET, O_USER_ROOT)?;
        let aux_root = read_root(bytes, O_AUX_SET, O_AUX_ROOT)?;

        let mut covered = *bytes;
        covered[O_CHECKSUM..O_CHECKSUM + 32].fill(0);
        let computed = blake3_hash(&covered);
        let stored: [u8; 32] =
            bytes[O_CHECKSUM..O_CHECKSUM + 32].try_into().expect("thirty-two bytes");
        if computed != stored {
            return Err(VentiError::BadHeader("checksum"));
        }
        Ok(Header { geometry, next_block, user_root, aux_root, checksum: stored })
    }
}

fn read_root(
    bytes: &[u8; HEADER_SIZE],
    set_at: usize,
    root_at: usize,
) -> Result<Option<[u8; 32]>, VentiError> {
    let root: [u8; 32] = bytes[root_at..root_at + 32].try_into().expect("thirty-two bytes");
    match bytes[set_at] {
        0 => Ok(None),
        1 => Ok(Some(root)),
        _ => Err(VentiError::BadHeader("root set flag")),
    }
}

/// Format `dev` with the default arena width.
pub fn format<D: BlockDevice>(dev: &mut D) -> Result<Geometry, VentiError> {
    format_with_arena_shift(dev, DEFAULT_ARENA_SHIFT)
}

/// Format `dev`: write the header (checksum included) and zero the rest of
/// the 64 KiB header region, with `arena_shift` as the arena width.
///
/// The tag region is not zeroed here — a 300 TiB image would need 4.9 GB of
/// slab pages — so every new super-block zeroes its own 1 KiB slab before
/// its first tag, and replay below `next_block` can never read a stale tag.
/// A shift other than the default is the tests' small-arena knob (D-24).
pub fn format_with_arena_shift<D: BlockDevice>(
    dev: &mut D,
    arena_shift: u8,
) -> Result<Geometry, VentiError> {
    let geometry = Geometry::new(dev.size(), arena_shift)?;
    let header = Header::new(geometry);
    let mut bytes = [0u8; HEADER_SIZE];
    header.encode(&mut bytes);
    dev.write_at(0, &bytes)?;
    let zeros = [0u8; HEADER_SIZE];
    let mut at = HEADER_SIZE as u64;
    while at < HEADER_REGION {
        dev.write_at(at, &zeros)?;
        at += HEADER_SIZE as u64;
    }
    dev.flush()?;
    Ok(geometry)
}

/// Read and validate an existing image's header and geometry.
pub fn open<D: BlockDevice>(dev: &D) -> Result<(Geometry, Header), VentiError> {
    if dev.size() < HEADER_REGION {
        return Err(VentiError::BadHeader("device shorter than the header region"));
    }
    let mut bytes = [0u8; HEADER_SIZE];
    dev.read_at(0, &mut bytes)?;
    let header = Header::decode(&bytes)?;
    header.geometry.validate(dev.size())?;
    Ok((header.geometry, header))
}
