//! Authenticated Tier-2 block-device swap units (MEM-25).
//!
//! A 4 KiB disk slot holds one authenticated frame:
//!
//! ```text
//! 0..4    magic "R9SW"
//! 4..6    format version
//! 6..8    flags (bit 0: frame is one sub-page of a 2 MiB unit)
//! 8..16   slot id
//! 16..24  per-slot monotonic generation
//! 24..28  compressed payload length
//! 28..32  reserved
//! 32..n   ChaCha20 ciphertext
//! n..n+32 Keyed BLAKE3 tag over bytes 0..n
//! ```
//!
//! The key is derived per boot with HKDF-SHA256 and zeroized on drop.  A
//! `(slot, generation)` pair is the ChaCha20 nonce, and a slot's generation
//! only rises, so a nonce is never reused for two writes even after the slot
//! is freed and handed out again.  The MAC covers the ciphertext and every
//! metadata field, including the slot id: a frame moved to another slot, a
//! bit flipped in place, and an old frame replayed into the same slot all
//! fail closed.
//!
//! A 2 MiB unit is 512 contiguous 4 KiB frames, each sealed and verified on
//! its own; the batch is one device write/read but no page's authentication
//! depends on another's.
//!
//! Safe Rust only.

use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crypto::kdf::{hkdf_expand, hkdf_extract};
use crypto::page::chacha20_xor;
use ds::roaring::RoaringBitmap;
use zeroize::Zeroizing;

use crate::mcslock::{IrqSpinLock, Lock, LockNode};
use crate::smp::LockRank;

/// A device's logical sector size; swap addressing stays in 4 KiB blocks.
pub const SECTOR_SIZE: usize = 512;

/// One authenticated swap slot.
pub const BLOCK_SIZE: usize = 4096;

/// One Tier-2 large unit: 512 contiguous slots.
pub const BLOCK_2M_SIZE: usize = 2 * 1024 * 1024;

/// Slots in one 2 MiB unit.
pub const BLOCKS_PER_2M: u32 = (BLOCK_2M_SIZE / BLOCK_SIZE) as u32;

/// Header bytes before the ciphertext.
pub const UNIT_HEADER_LEN: usize = 32;

/// Keyed BLAKE3 tag bytes after the ciphertext.
pub const UNIT_TAG_LEN: usize = 32;

/// Header plus tag: the room a payload gives up in every slot.
pub const UNIT_OVERHEAD: usize = UNIT_HEADER_LEN + UNIT_TAG_LEN;

/// Largest compressed unit that fits one sealed 4 KiB slot.
pub const MAX_PAYLOAD_4K: usize = BLOCK_SIZE - UNIT_OVERHEAD;

/// The frame belongs to a 2 MiB unit.
pub const FLAG_BLOCK_2M: u16 = 1 << 0;

const MAGIC: [u8; 4] = *b"R9SW";
const VERSION: u16 = 1;
const RESERVED: u32 = 0x5253_5732;
const KEY_LEN: usize = 32;
const NONCE_LEN: usize = 12;

/// Why a Tier-2 unit could not be stored, loaded, or freed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwapBlkError {
    /// The device failed or refused the transfer.
    Io,
    /// The MAC, header, or slot id did not verify.
    Authentication,
    /// The frame is genuine but belongs to an older write of this slot.
    StaleGeneration,
    /// The slot allocator has no room.
    NoSpace,
    /// A payload or frame is larger than one authenticated unit.
    TooLarge,
    /// The slot is outside the device or is not live.
    BadSlot,
    /// The device's sector geometry is not usable.
    Unsupported,
}

impl SwapBlkError {
    /// True for a MAC/header/stale-generation refusal: the caller must not
    /// use the bytes it asked for.
    pub const fn is_authentication(self) -> bool {
        matches!(self, Self::Authentication | Self::StaleGeneration)
    }
}

/// A raw block device behind the Tier-2 swap tier.  The kernel adapter is
/// thin: address in 4 KiB blocks, transfer whole blocks, discard one block.
///
/// `total_blocks` counts 4 KiB blocks.  `read_block`/`write_block` move
/// `buf.len()` bytes, a non-zero multiple of [`BLOCK_SIZE`], starting at
/// `slot`.  No method is called while a swap-store lock is held.
pub trait SwapBlockDev: Send + Sync {
    /// The device's logical sector size (512 for virtio-blk).
    fn sector_size(&self) -> usize;
    /// Device capacity in 4 KiB blocks.
    fn total_blocks(&self) -> u64;
    /// Read one 4 KiB block, or a contiguous run of them.
    fn read_block(&self, slot: u64, buf: &mut [u8]) -> Result<(), SwapBlkError>;
    /// Write one 4 KiB block, or a contiguous run of them.
    fn write_block(&self, slot: u64, buf: &[u8]) -> Result<(), SwapBlkError>;
    /// Explicit device cache flush / durability barrier.  Implementations
    /// that cannot provide one return [`SwapBlkError::Unsupported`]; callers
    /// that require persistence (the P5B burst journal) must not treat an
    /// unsupported flush as durable.
    fn flush(&self) -> Result<(), SwapBlkError> {
        Err(SwapBlkError::Unsupported)
    }
    /// Write with FUA semantics: the caller requires the write to be durable
    /// when this returns `Ok`.  The default is write-then-flush; a device
    /// with a native FUA command overrides it.  This is a block primitive,
    /// not a journal guarantee: `#S` still owns no burst journal semantics.
    fn write_block_fua(&self, slot: u64, buf: &[u8]) -> Result<(), SwapBlkError> {
        self.write_block(slot, buf)?;
        self.flush()
    }
    /// Discard (TRIM) one 4 KiB block.
    fn discard_block(&self, slot: u64) -> Result<(), SwapBlkError>;
}

/// Per-boot ChaCha20 encryption key and Keyed BLAKE3 authentication key.
/// Both are `Zeroizing`, so dropping the swap tier scrubs them.
#[derive(Clone)]
pub struct SwapCrypto {
    enc_key: Zeroizing<[u8; KEY_LEN]>,
    mac_key: Zeroizing<[u8; KEY_LEN]>,
}

impl SwapCrypto {
    /// Derive the swap keys from boot entropy.  `boot_nonce` separates
    /// otherwise identical entropy on two boots; the key never leaves this
    /// object and is wiped on drop.
    pub fn derive_per_boot(entropy: &[u8], boot_nonce: u64) -> Self {
        let mut salt = [0u8; 24];
        salt[..16].copy_from_slice(b"r9 swap tier2 v1");
        salt[16..].copy_from_slice(&boot_nonce.to_le_bytes());
        let prk = hkdf_extract(&salt, entropy);
        let mut enc_key = Zeroizing::new([0u8; KEY_LEN]);
        let mut mac_key = Zeroizing::new([0u8; KEY_LEN]);
        hkdf_expand(&prk, b"r9 swap tier2 enc", &mut *enc_key)
            .expect("a 32-byte HKDF output is within the RFC 5869 limit");
        hkdf_expand(&prk, b"r9 swap tier2 mac", &mut *mac_key)
            .expect("a 32-byte HKDF output is within the RFC 5869 limit");
        Self { enc_key, mac_key }
    }

    /// The 12-byte nonce `(slot_id, generation)`.  Generation is per slot and
    /// strictly rises, so no two writes to a slot share a nonce.
    fn nonce(slot: u32, generation: u64) -> [u8; NONCE_LEN] {
        let mut nonce = [0u8; NONCE_LEN];
        nonce[..4].copy_from_slice(&slot.to_le_bytes());
        nonce[4..].copy_from_slice(&generation.to_le_bytes());
        nonce
    }

    /// Seal `plaintext` into one 4 KiB frame.  The frame's header fields and
    /// ciphertext are covered by the tag.
    pub fn seal_4k(
        &self,
        slot: u32,
        generation: u64,
        flags: u16,
        plaintext: &[u8],
        frame: &mut [u8],
    ) -> Result<(), SwapBlkError> {
        if frame.len() < BLOCK_SIZE || plaintext.is_empty() || plaintext.len() > MAX_PAYLOAD_4K {
            return Err(SwapBlkError::TooLarge);
        }
        if flags & !FLAG_BLOCK_2M != 0 {
            return Err(SwapBlkError::Unsupported);
        }
        let len = plaintext.len();
        let end = UNIT_HEADER_LEN + len;
        frame[..4].copy_from_slice(&MAGIC);
        frame[4..6].copy_from_slice(&VERSION.to_le_bytes());
        frame[6..8].copy_from_slice(&flags.to_le_bytes());
        frame[8..16].copy_from_slice(&u64::from(slot).to_le_bytes());
        frame[16..24].copy_from_slice(&generation.to_le_bytes());
        frame[24..28].copy_from_slice(&(len as u32).to_le_bytes());
        frame[28..32].copy_from_slice(&RESERVED.to_le_bytes());
        frame[UNIT_HEADER_LEN..end].copy_from_slice(plaintext);
        chacha20_xor(&self.enc_key, &Self::nonce(slot, generation), 0, &mut frame[UNIT_HEADER_LEN..end])
            .map_err(|_| SwapBlkError::TooLarge)?;
        let tag = crypto::mac::blake3_keyed(&self.mac_key, &frame[..end]);
        frame[end..end + UNIT_TAG_LEN].copy_from_slice(&tag);
        frame[end + UNIT_TAG_LEN..BLOCK_SIZE].fill(0);
        Ok(())
    }

    /// Verify and decrypt one 4 KiB frame into `out`, returning the payload
    /// length.  `out` is written only after the tag verifies; a stale
    /// generation, a moved frame, or a flipped bit leaves it untouched.
    pub fn open_4k(
        &self,
        slot: u32,
        generation: u64,
        flags: u16,
        frame: &[u8],
        out: &mut [u8],
    ) -> Result<usize, SwapBlkError> {
        if frame.len() < BLOCK_SIZE {
            return Err(SwapBlkError::Authentication);
        }
        if frame[..4] != MAGIC {
            return Err(SwapBlkError::Authentication);
        }
        let version = u16::from_le_bytes([frame[4], frame[5]]);
        if version != VERSION {
            return Err(SwapBlkError::Authentication);
        }
        let frame_flags = u16::from_le_bytes([frame[6], frame[7]]);
        if frame_flags != flags {
            return Err(SwapBlkError::Authentication);
        }
        let frame_slot = u64::from_le_bytes(frame[8..16].try_into().expect("eight bytes"));
        if frame_slot != u64::from(slot) {
            return Err(SwapBlkError::Authentication);
        }
        let frame_generation = u64::from_le_bytes(frame[16..24].try_into().expect("eight bytes"));
        if frame_generation != generation {
            return Err(SwapBlkError::StaleGeneration);
        }
        let len = u32::from_le_bytes(frame[24..28].try_into().expect("four bytes")) as usize;
        if len == 0 || len > MAX_PAYLOAD_4K {
            return Err(SwapBlkError::Authentication);
        }
        let end = UNIT_HEADER_LEN + len;
        if out.len() < len {
            return Err(SwapBlkError::TooLarge);
        }
        let tag = &frame[end..end + UNIT_TAG_LEN];
        crypto::mac::verify_keyed(&self.mac_key, &frame[..end], tag)
            .map_err(|_| SwapBlkError::Authentication)?;
        out[..len].copy_from_slice(&frame[UNIT_HEADER_LEN..end]);
        chacha20_xor(&self.enc_key, &Self::nonce(slot, generation), 0, &mut out[..len])
            .map_err(|_| SwapBlkError::TooLarge)?;
        Ok(len)
    }
}

/// Free 4 KiB slots plus the per-slot generation watermark that makes each
/// write's nonce unique.
pub struct SwapSlotAllocator {
    total_blocks: u32,
    free: RoaringBitmap,
    /// The last generation written to each 4 KiB slot: 8 bytes a slot,
    /// 0.2% of the device's bytes.  The on-disk frame does not depend on
    /// this representation; a sparse form can replace it for very large
    /// swap partitions without changing the format.
    generations: Vec<u64>,
    live: usize,
}

impl SwapSlotAllocator {
    /// A new allocator over `total_blocks` 4 KiB blocks.
    pub fn new(total_blocks: u64) -> Self {
        let total = total_blocks.min(u64::from(u32::MAX)) as u32;
        let mut free = RoaringBitmap::new();
        if total > 0 {
            free.insert_run(0..total);
        }
        Self { total_blocks: total, free, generations: vec![0; total as usize], live: 0 }
    }

    /// Capacity in 4 KiB slots.
    pub fn capacity(&self) -> u32 {
        self.total_blocks
    }

    /// Live slots.
    pub fn live(&self) -> usize {
        self.live
    }

    /// Allocate one slot, bumping its generation.
    pub fn alloc_single(&mut self) -> Option<(u32, u64)> {
        let slot = self.free.iter().next()?;
        let generation = self.bump(slot)?;
        self.free.remove(slot);
        self.live += 1;
        Some((slot, generation))
    }

    /// Allocate `len` contiguous slots, bumping every generation.
    pub fn alloc_run(&mut self, len: u32) -> Option<u32> {
        if len == 0 || u64::from(len) > self.free.len() {
            return None;
        }
        let empty = RoaringBitmap::new();
        let start = self.free.find_run_excluding(len as usize, &empty, &empty)?;
        for i in 0..len {
            let slot = start + i;
            let generation = self.generations.get_mut(slot as usize)?;
            *generation = generation.checked_add(1)?;
        }
        for i in 0..len {
            if !self.free.remove(start + i) {
                return None;
            }
        }
        self.live += len as usize;
        Some(start)
    }

    fn bump(&mut self, slot: u32) -> Option<u64> {
        let generation = self.generations.get_mut(slot as usize)?;
        *generation = generation.checked_add(1)?;
        Some(*generation)
    }

    /// Free one slot; `false` when it was already free or out of range.
    /// The generation stays, so the next allocation writes a higher nonce.
    pub fn free_single(&mut self, slot: u32) -> bool {
        if slot >= self.total_blocks || !self.free.insert(slot) {
            return false;
        }
        self.live = self.live.saturating_sub(1);
        true
    }

    /// Free `len` slots from `start`; returns how many were live.
    pub fn free_run(&mut self, start: u32, len: u32) -> usize {
        let mut freed = 0;
        for i in 0..len {
            let Some(slot) = start.checked_add(i) else {
                break;
            };
            if self.free_single(slot) {
                freed += 1;
            }
        }
        freed
    }

    /// Free every live slot and return them.  Generations stay, so a
    /// reattached device can never see a nonce reused for the same slot.
    pub fn drain_live(&mut self) -> Vec<u32> {
        let mut live = Vec::with_capacity(self.live);
        for slot in 0..self.total_blocks {
            if !self.free.contains(slot) {
                live.push(slot);
            }
        }
        self.free = RoaringBitmap::new();
        if self.total_blocks > 0 {
            self.free.insert_run(0..self.total_blocks);
        }
        self.live = 0;
        live
    }

    /// Whether `slot` is allocated.
    pub fn is_live(&self, slot: u32) -> bool {
        slot < self.total_blocks && !self.free.contains(slot)
    }

    /// The current generation of a live slot.
    pub fn generation(&self, slot: u32) -> Option<u64> {
        if self.is_live(slot) {
            self.generations.get(slot as usize).copied()
        } else {
            None
        }
    }
}

/// A lock-free snapshot of the Tier-2 tier.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tier2Stats {
    /// Live 4 KiB slots.
    pub used: usize,
    /// Device capacity in 4 KiB slots.
    pub capacity: usize,
    /// Pages (4 KiB units) written to the tier.
    pub spills: u64,
    /// Pages authenticated and decrypted from the tier.
    pub faults: u64,
    /// Frames refused by MAC, header, or stale generation.
    pub mac_errors: u64,
    /// Blocks trimmed after being freed.
    pub discards: u64,
}

/// The authenticated block tier: one device, one per-boot key, one slot
/// allocator.  Every method takes the slot lock only for bookkeeping and
/// releases it before touching the device.
pub struct Tier2Swap {
    dev: Arc<dyn SwapBlockDev>,
    crypto: SwapCrypto,
    alloc: IrqSpinLock<SwapSlotAllocator>,
    capacity: u32,
    used: AtomicUsize,
    spills: AtomicU64,
    faults: AtomicU64,
    mac_errors: AtomicU64,
    discards: AtomicU64,
}

impl Tier2Swap {
    /// Build the authenticated tier over `dev`.  The keys are derived from
    /// `entropy` and `boot_nonce`; no key bytes are persisted.
    pub fn new(
        dev: Arc<dyn SwapBlockDev>,
        entropy: &[u8],
        boot_nonce: u64,
    ) -> Result<Arc<Self>, SwapBlkError> {
        let sector = dev.sector_size();
        if sector < SECTOR_SIZE || !sector.is_multiple_of(SECTOR_SIZE) {
            return Err(SwapBlkError::Unsupported);
        }
        if dev.total_blocks() == 0 {
            return Err(SwapBlkError::NoSpace);
        }
        let alloc = SwapSlotAllocator::new(dev.total_blocks());
        let capacity = alloc.capacity();
        Ok(Arc::new(Self {
            dev,
            crypto: SwapCrypto::derive_per_boot(entropy, boot_nonce),
            alloc: IrqSpinLock::new("swap_tier2_slots", LockRank::SwapStore, alloc),
            capacity,
            used: AtomicUsize::new(0),
            spills: AtomicU64::new(0),
            faults: AtomicU64::new(0),
            mac_errors: AtomicU64::new(0),
            discards: AtomicU64::new(0),
        }))
    }

    /// Store one compressed unit in a fresh slot.
    pub fn store_4k(&self, payload: &[u8], flags: u16) -> Result<u32, SwapBlkError> {
        if payload.len() > MAX_PAYLOAD_4K {
            return Err(SwapBlkError::TooLarge);
        }
        let (slot, generation) = {
            let node = LockNode::new();
            let mut alloc = self.alloc.lock(&node);
            alloc.alloc_single().ok_or(SwapBlkError::NoSpace)?
        };
        let mut frame = [0u8; BLOCK_SIZE];
        if let Err(err) = self.crypto.seal_4k(slot, generation, flags, payload, &mut frame) {
            self.free_unwritten(slot);
            return Err(err);
        }
        if let Err(err) = self.dev.write_block(u64::from(slot), &frame) {
            self.free_unwritten(slot);
            return Err(err);
        }
        self.used.fetch_add(1, Ordering::Relaxed);
        self.spills.fetch_add(1, Ordering::Relaxed);
        Ok(slot)
    }

    /// Read, authenticate, and decrypt one slot into `out`.
    pub fn load_4k(
        &self,
        slot: u32,
        flags: u16,
        out: &mut [u8],
    ) -> Result<usize, SwapBlkError> {
        let generation = {
            let node = LockNode::new();
            let alloc = self.alloc.lock(&node);
            alloc.generation(slot).ok_or(SwapBlkError::BadSlot)?
        };
        let mut frame = [0u8; BLOCK_SIZE];
        self.dev.read_block(u64::from(slot), &mut frame)?;
        match self.crypto.open_4k(slot, generation, flags, &frame, out) {
            Ok(len) => {
                self.faults.fetch_add(1, Ordering::Relaxed);
                Ok(len)
            }
            Err(err) => {
                if err.is_authentication() {
                    self.mac_errors.fetch_add(1, Ordering::Relaxed);
                }
                Err(err)
            }
        }
    }

    /// Free one slot and TRIM it.  The device call runs outside the lock.
    pub fn free_4k(&self, slot: u32) -> bool {
        let freed = {
            let node = LockNode::new();
            self.alloc.lock(&node).free_single(slot)
        };
        if freed {
            self.used.fetch_sub(1, Ordering::Relaxed);
            if self.dev.discard_block(u64::from(slot)).is_ok() {
                self.discards.fetch_add(1, Ordering::Relaxed);
            }
        }
        freed
    }

    /// Free `len` slots starting at `start`, trimming each slot that was live.
    pub fn free_run(&self, start: u32, len: u32) -> usize {
        let mut freed_slots = Vec::new();
        {
            let node = LockNode::new();
            let mut alloc = self.alloc.lock(&node);
            for i in 0..len {
                let Some(slot) = start.checked_add(i) else {
                    break;
                };
                if alloc.free_single(slot) {
                    freed_slots.push(slot);
                }
            }
        }
        let freed = freed_slots.len();
        if freed > 0 {
            self.used.fetch_sub(freed, Ordering::Relaxed);
            for slot in freed_slots {
                if self.dev.discard_block(u64::from(slot)).is_ok() {
                    self.discards.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        freed
    }

    fn free_unwritten(&self, slot: u32) {
        let node = LockNode::new();
        let _ = self.alloc.lock(&node).free_single(slot);
    }

    /// Store a 2 MiB unit: 512 contiguous sealed frames written in one
    /// device call.  `packed` holds the compressed payloads back to back
    /// and `lens` their lengths.
    pub fn store_2m(
        &self,
        packed: &[u8],
        lens: &[u16; BLOCKS_PER_2M as usize],
    ) -> Result<u32, SwapBlkError> {
        let (first, generations) = {
            let node = LockNode::new();
            let mut alloc = self.alloc.lock(&node);
            let first = alloc.alloc_run(BLOCKS_PER_2M).ok_or(SwapBlkError::NoSpace)?;
            let mut generations = [0u64; BLOCKS_PER_2M as usize];
            for (i, generation) in generations.iter_mut().enumerate() {
                *generation = alloc
                    .generation(first + i as u32)
                    .ok_or(SwapBlkError::BadSlot)?;
            }
            (first, generations)
        };
        let mut frames = vec![0u8; BLOCK_2M_SIZE];
        let mut offset = 0usize;
        for i in 0..BLOCKS_PER_2M as usize {
            let len = lens[i] as usize;
            if len > MAX_PAYLOAD_4K || offset + len > packed.len() {
                self.free_run(first, BLOCKS_PER_2M);
                return Err(SwapBlkError::TooLarge);
            }
            let frame = &mut frames[i * BLOCK_SIZE..(i + 1) * BLOCK_SIZE];
            if let Err(err) = self.crypto.seal_4k(
                first + i as u32,
                generations[i],
                FLAG_BLOCK_2M,
                &packed[offset..offset + len],
                frame,
            ) {
                self.free_run(first, BLOCKS_PER_2M);
                return Err(err);
            }
            offset += len;
        }
        if let Err(err) = self.dev.write_block(u64::from(first), &frames) {
            self.free_run(first, BLOCKS_PER_2M);
            return Err(err);
        }
        self.used.fetch_add(BLOCKS_PER_2M as usize, Ordering::Relaxed);
        self.spills.fetch_add(u64::from(BLOCKS_PER_2M), Ordering::Relaxed);
        Ok(first)
    }

    /// Verify and decrypt a 2 MiB unit into `out`, returning the packed
    /// length.  Nothing is freed here; the caller frees the run.
    pub fn load_2m(
        &self,
        first: u32,
        flags: u16,
        out: &mut [u8],
        lens_out: &mut [u16; BLOCKS_PER_2M as usize],
    ) -> Result<usize, SwapBlkError> {
        let generations = {
            let node = LockNode::new();
            let alloc = self.alloc.lock(&node);
            let mut generations = [0u64; BLOCKS_PER_2M as usize];
            for (i, generation) in generations.iter_mut().enumerate() {
                let slot = first.checked_add(i as u32).ok_or(SwapBlkError::BadSlot)?;
                *generation = alloc.generation(slot).ok_or(SwapBlkError::BadSlot)?;
            }
            generations
        };
        let mut frames = vec![0u8; BLOCK_2M_SIZE];
        self.dev.read_block(u64::from(first), &mut frames)?;
        let mut total = 0usize;
        for i in 0..BLOCKS_PER_2M as usize {
            let slot = first.checked_add(i as u32).ok_or(SwapBlkError::BadSlot)?;
            let frame = &frames[i * BLOCK_SIZE..(i + 1) * BLOCK_SIZE];
            if total > out.len() {
                return Err(SwapBlkError::TooLarge);
            }
            let len = match self
                .crypto
                .open_4k(slot, generations[i], flags, frame, &mut out[total..])
            {
                Ok(len) => len,
                Err(err) => {
                    if err.is_authentication() {
                        self.mac_errors.fetch_add(1, Ordering::Relaxed);
                    }
                    return Err(err);
                }
            };
            lens_out[i] = len as u16;
            total += len;
        }
        self.faults.fetch_add(u64::from(BLOCKS_PER_2M), Ordering::Relaxed);
        Ok(total)
    }

    /// Free and TRIM every live slot.  The keys are dropped with the tier;
    /// this is the shutdown/hot-detach drain.
    pub fn drain(&self) -> usize {
        let live = {
            let node = LockNode::new();
            self.alloc.lock(&node).drain_live()
        };
        let n = live.len();
        if n > 0 {
            self.used.fetch_sub(n, Ordering::Relaxed);
            for slot in live {
                if self.dev.discard_block(u64::from(slot)).is_ok() {
                    self.discards.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        n
    }

    /// A live slot's current generation.
    pub fn generation(&self, slot: u32) -> Option<u64> {
        let node = LockNode::new();
        self.alloc.lock(&node).generation(slot)
    }

    /// Current counters.
    pub fn stats(&self) -> Tier2Stats {
        Tier2Stats {
            used: self.used.load(Ordering::Relaxed),
            capacity: self.capacity as usize,
            spills: self.spills.load(Ordering::Relaxed),
            faults: self.faults.load(Ordering::Relaxed),
            mac_errors: self.mac_errors.load(Ordering::Relaxed),
            discards: self.discards.load(Ordering::Relaxed),
        }
    }
}

/// An in-memory `SwapBlockDev` for host tests and bring-up.  Blocks are
/// trimmed to zero, and every discard is recorded.
pub struct RamSwapDisk {
    total: u32,
    blocks: Lock<Vec<[u8; BLOCK_SIZE]>>,
    discarded: Lock<Vec<u32>>,
    reads: AtomicU64,
    writes: AtomicU64,
    flushes: AtomicU64,
    fua_writes: AtomicU64,
}

impl RamSwapDisk {
    /// A zeroed disk of `total` 4 KiB blocks.
    pub fn new(total: u32) -> Arc<Self> {
        Arc::new(Self {
            total,
            blocks: Lock::new("ram_swap_blocks", vec![[0u8; BLOCK_SIZE]; total as usize]),
            discarded: Lock::new("ram_swap_discards", Vec::new()),
            reads: AtomicU64::new(0),
            writes: AtomicU64::new(0),
            flushes: AtomicU64::new(0),
            fua_writes: AtomicU64::new(0),
        })
    }

    /// Capacity in 4 KiB blocks.
    pub fn total(&self) -> u32 {
        self.total
    }

    /// Slots trimmed so far, in order.
    pub fn discarded(&self) -> Vec<u32> {
        let node = LockNode::new();
        self.discarded.lock(&node).clone()
    }

    /// One block's bytes, for ciphertext and tamper assertions.
    pub fn snapshot_block(&self, slot: u32) -> Option<[u8; BLOCK_SIZE]> {
        if slot >= self.total {
            return None;
        }
        let node = LockNode::new();
        let blocks = self.blocks.lock(&node);
        Some(blocks[slot as usize])
    }

    /// Overwrite a block with an old image or a forged one.
    pub fn write_raw_block(&self, slot: u32, bytes: &[u8; BLOCK_SIZE]) -> bool {
        if slot >= self.total {
            return false;
        }
        let node = LockNode::new();
        self.blocks.lock(&node)[slot as usize] = *bytes;
        true
    }

    /// Flip `mask` into byte `offset` of `slot`.
    pub fn poke(&self, slot: u32, offset: usize, mask: u8) -> bool {
        if slot >= self.total || offset >= BLOCK_SIZE {
            return false;
        }
        let node = LockNode::new();
        self.blocks.lock(&node)[slot as usize][offset] ^= mask;
        true
    }

    /// Reads served.
    pub fn reads(&self) -> u64 {
        self.reads.load(Ordering::Relaxed)
    }

    /// Writes served.
    pub fn writes(&self) -> u64 {
        self.writes.load(Ordering::Relaxed)
    }

    /// Explicit flushes served.
    pub fn flushes(&self) -> u64 {
        self.flushes.load(Ordering::Relaxed)
    }

    /// FUA writes served.
    pub fn fua_writes(&self) -> u64 {
        self.fua_writes.load(Ordering::Relaxed)
    }
}

impl SwapBlockDev for RamSwapDisk {
    fn sector_size(&self) -> usize {
        SECTOR_SIZE
    }

    fn total_blocks(&self) -> u64 {
        u64::from(self.total)
    }

    fn read_block(&self, slot: u64, buf: &mut [u8]) -> Result<(), SwapBlkError> {
        if buf.is_empty() || !buf.len().is_multiple_of(BLOCK_SIZE) {
            return Err(SwapBlkError::BadSlot);
        }
        let start = usize::try_from(slot).map_err(|_| SwapBlkError::BadSlot)?;
        let count = buf.len() / BLOCK_SIZE;
        let end = start.checked_add(count).ok_or(SwapBlkError::BadSlot)?;
        if end > self.total as usize {
            return Err(SwapBlkError::BadSlot);
        }
        let node = LockNode::new();
        let blocks = self.blocks.lock(&node);
        for i in 0..count {
            buf[i * BLOCK_SIZE..(i + 1) * BLOCK_SIZE].copy_from_slice(&blocks[start + i]);
        }
        self.reads.fetch_add(count as u64, Ordering::Relaxed);
        Ok(())
    }

    fn write_block(&self, slot: u64, buf: &[u8]) -> Result<(), SwapBlkError> {
        if buf.is_empty() || !buf.len().is_multiple_of(BLOCK_SIZE) {
            return Err(SwapBlkError::BadSlot);
        }
        let start = usize::try_from(slot).map_err(|_| SwapBlkError::BadSlot)?;
        let count = buf.len() / BLOCK_SIZE;
        let end = start.checked_add(count).ok_or(SwapBlkError::BadSlot)?;
        if end > self.total as usize {
            return Err(SwapBlkError::BadSlot);
        }
        let node = LockNode::new();
        let mut blocks = self.blocks.lock(&node);
        for i in 0..count {
            blocks[start + i].copy_from_slice(&buf[i * BLOCK_SIZE..(i + 1) * BLOCK_SIZE]);
        }
        self.writes.fetch_add(count as u64, Ordering::Relaxed);
        Ok(())
    }

    fn flush(&self) -> Result<(), SwapBlkError> {
        self.flushes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn write_block_fua(&self, slot: u64, buf: &[u8]) -> Result<(), SwapBlkError> {
        self.write_block(slot, buf)?;
        self.fua_writes.fetch_add(1, Ordering::Relaxed);
        Ok(())
    }

    fn discard_block(&self, slot: u64) -> Result<(), SwapBlkError> {
        let slot = u32::try_from(slot).map_err(|_| SwapBlkError::BadSlot)?;
        if slot >= self.total {
            return Err(SwapBlkError::BadSlot);
        }
        {
            let node = LockNode::new();
            self.blocks.lock(&node)[slot as usize] = [0u8; BLOCK_SIZE];
        }
        let node = LockNode::new();
        self.discarded.lock(&node).push(slot);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tier2_and_ram_disk_reject_u32_and_usize_slot_overflows() {
        let disk = RamSwapDisk::new(8);
        let mut buf = [0u8; 2 * BLOCK_SIZE];
        assert_eq!(disk.read_block(usize::MAX as u64, &mut buf), Err(SwapBlkError::BadSlot));
        assert_eq!(disk.write_block(usize::MAX as u64, &buf), Err(SwapBlkError::BadSlot));

        let tier2 = Tier2Swap::new(disk, &[0x55; 32], 7).unwrap();
        let mut lens = [0u16; BLOCKS_PER_2M as usize];
        assert_eq!(tier2.load_2m(u32::MAX, 0, &mut [], &mut lens), Err(SwapBlkError::BadSlot));
        assert_eq!(tier2.free_run(u32::MAX, 4), 0);
    }
}
