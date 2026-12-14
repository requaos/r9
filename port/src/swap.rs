//! Compressed swap store in RAM with a block-device seam (`MEM-21`, D-02,
//! D-11, D-12, D-20; plan 17-02 task 6): the swap plan's `Lz4ZramPool` and
//! `TieredSwapStore` with the plan's listed defects mended.
//!
//! - Tier 0 (`TIER_INLINE_FILL`): a page of one repeated 32-bit word costs
//!   nothing — its handle is its content.
//! - Tier 1 (`TIER_ZRAM_ARENA`): an LZ4-compressed unit plus a 4-byte CRC32C
//!   of the *uncompressed* page, in size-classed arenas of sixteen 4 KiB
//!   frames taken anywhere in RAM.  `ZRAM_MAX_COMPRESSED_BYTES` is 3,580 so a
//!   unit never exceeds a 3,584-byte slot with its checksum.
//! - Tier 2 (`TIER_BLOCK_SWAP`): the legacy raw block seam and the
//!   authenticated device of `swap_blk`.  A device is read out of the lock
//!   and called outside it; `attach_block_device` / `attach_authenticated_swap`
//!   are the ways in, and `#c/swap`'s fd write answers "swap: no block
//!   device" while none is attached.
//!
//! Locks are the kernel's (`IrqSpinLock` at `LockRank::SwapStore`, D-19).  No
//! lock of this module is held across a device call or a page's compression;
//! the per-CPU scratch pool is taken by try-lock in order so a preempted
//! compressor's buffer is never waited on.
//!
//! Safe Rust only (mounted under `#[forbid(unsafe_code)]` in `port/src/lib.rs`).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::hint::spin_loop;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicUsize, Ordering};

use ds::lz4::{LZ4_HASH_ENTRIES, LZ4_PAGE_SIZE, compress_4k, decompress_4k};
use ds::roaring::RoaringBitmap;

use crate::framestore::Frames;
use crate::mcslock::{IrqSpinLock, Lock, LockNode};
use crate::smp::LockRank;
use crate::swap_blk::{
    BLOCKS_PER_2M, BLOCK_2M_SIZE, FLAG_BLOCK_2M, SwapBlkError, SwapBlockDev, Tier2Stats, Tier2Swap,
};
use crate::swapindex::{
    AnonKey, SwapEntry, SwapHandle, SwapIndex, TIER_BLOCK_SWAP, TIER_INLINE_FILL, TIER_ZRAM_ARENA,
};

/// Largest compressed unit (with its 4-byte CRC32C) that fits a slot: 3,584
/// less the checksum (D-12).
pub const ZRAM_MAX_COMPRESSED_BYTES: usize = 3580;

/// One arena: sixteen 4 KiB frames, 64 KiB — taken anywhere, no contiguity.
pub const ARENA_BYTES: usize = 65536;

/// Pages in one flash super-block of the block tier (64 KiB).
pub const PAGES_PER_SUPERBLOCK: u32 = 16;

/// Slot sizes, bytes: the smallest that holds a unit goes to that class.
pub const SIZE_CLASSES: [usize; 10] = [128, 256, 512, 768, 1024, 1536, 2048, 2560, 3072, 3584];

/// Why a page could not be paged out, or could not come back.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PagerError {
    /// The page does not shrink below `ZRAM_MAX_COMPRESSED_BYTES` and no block
    /// device is attached: it stays resident.
    Incompressible,
    /// Every arena the quota allows is taken.
    SwapFull,
    /// A stored unit failed its CRC32C, or its LZ4 stream is malformed: it is
    /// never mapped into a process.
    Corrupt,
    /// The block tier's device refused or failed the transfer.
    Device,
}

/// The kernel's alias of a frame and the frame allocator, as copyable hooks
/// (the pipe's `PipeHooks` idiom): registered once by each architecture.
#[derive(Clone, Copy)]
pub struct ZramFrameOps {
    /// The calling CPU's index (the scratch pool is taken by it).
    pub current_core_id: fn() -> usize,
    /// Copy the frame at `pfn` into `dst`.
    pub read_phys_page: fn(src_pfn: usize, dst: &mut [u8; LZ4_PAGE_SIZE]),
    /// Write `src` into the frame at `pfn`.
    pub write_phys_page: fn(dst_pfn: usize, src: &[u8; LZ4_PAGE_SIZE]),
    /// Take an arena's sixteen frames from `PageAlloc` — anywhere in RAM.
    pub alloc_arena_64k: fn() -> Option<usize>,
    /// Give an arena's frames back.
    pub free_arena_64k: fn(arena_token: usize),
    /// Write `src` at `offset` inside the arena.
    pub write_arena_slice: fn(arena_token: usize, offset: usize, src: &[u8]),
    /// Read `dst` from `offset` inside the arena.
    pub read_arena_slice: fn(arena_token: usize, offset: usize, dst: &mut [u8]),
}

/// The legacy raw block tier's device, as copyable hooks (D-02).  Host
/// tests only: production attaches `swap_blk::SwapBlockDev`, whose units are
/// encrypted and authenticated.  The device is read out of the lock and
/// called outside it; no lock of this module is held across a device call.
#[derive(Clone, Copy)]
pub struct BlockSwapDevice {
    pub ctx: usize,
    pub capacity_pages: u32,
    /// Writes up to sixteen contiguous 4 KiB slots in one DMA.
    pub write_contiguous_batch: fn(ctx: usize, base_slot: u32, src_pfns: &[usize]) -> Result<(), PagerError>,
    pub write_single_4k: fn(ctx: usize, slot: u32, src_pfn: usize) -> Result<(), PagerError>,
    pub read_single_4k: fn(ctx: usize, slot: u32, dst_pfn: usize) -> Result<(), PagerError>,
    /// Issues a discard for an emptied super-block.
    pub discard_superblock: fn(ctx: usize, superblock_idx: u32),
}

/// Pre-pinned compression scratch for one CPU: the 8 KiB hash table and two
/// 4 KiB staging buffers (16 KiB).  Taken before any pressure; one a CPU and
/// one more, each under its own try-lock.
pub struct Lz4CoreScratch {
    pub dict: [u16; LZ4_HASH_ENTRIES],
    pub src_stage: [u8; LZ4_PAGE_SIZE],
    pub dst_stage: [u8; LZ4_PAGE_SIZE],
}

impl Lz4CoreScratch {
    pub const fn new_zeroed() -> Self {
        Self { dict: [0; LZ4_HASH_ENTRIES], src_stage: [0; LZ4_PAGE_SIZE], dst_stage: [0; LZ4_PAGE_SIZE] }
    }

    pub fn boxed_zeroed() -> Box<Self> {
        Box::new(Self::new_zeroed())
    }
}

// ---------------------------------------------------------------------------
// CRC32C (Castagnoli, reflected, poly 0x82F63B78) — software table + arch hook
// ---------------------------------------------------------------------------

const CRC32C_POLY: u32 = 0x82F6_3B78;

const CRC32C_TABLE: [u32; 256] = {
    let mut table = [0u32; 256];
    let mut i = 0usize;
    while i < 256 {
        let mut c = i as u32;
        let mut bit = 0;
        while bit < 8 {
            c = if (c & 1) != 0 { (c >> 1) ^ CRC32C_POLY } else { c >> 1 };
            bit += 1;
        }
        table[i] = c;
        i += 1;
    }
    table
};

/// Architecture-provided hardware CRC32C callback.
pub type Crc32cFn = fn(&[u8]) -> u32;

/// Unranked leaf hook registry matching `devpipe` / `kproc` / `pagecache`.
static CRC_HOOK: Lock<Option<Crc32cFn>> = Lock::new("swap_crc_hook", None);

/// Register the architecture's hardware CRC32C (SSE4.2 `crc32`, ARMv8
/// `crc32cx`) once during boot.
pub fn set_crc32c_hook(hook: Crc32cFn) {
    let node = LockNode::new();
    let mut guard = CRC_HOOK.lock(&node);
    assert!(guard.is_none(), "swap: crc32c hook registered twice");
    *guard = Some(hook);
}

/// Pure safe Rust Castagnoli CRC32C (`crc32c_sw(b"123456789") == 0xE306_9283`).
pub fn crc32c_sw(bytes: &[u8]) -> u32 {
    let mut crc = !0u32;
    for &b in bytes {
        let idx = ((crc ^ u32::from(b)) & 0xFF) as usize;
        crc = (crc >> 8) ^ CRC32C_TABLE[idx];
    }
    !crc
}

/// CRC32C of `bytes`: uses the registered hardware hook when present, else
/// [`crc32c_sw`].
pub fn crc32c(bytes: &[u8]) -> u32 {
    let hook = {
        let node = LockNode::new();
        *CRC_HOOK.lock(&node)
    };
    match hook {
        Some(f) => f(bytes),
        None => crc32c_sw(bytes),
    }
}

// ---------------------------------------------------------------------------
// Boot token (`zram=<size>`) and D-20 defaults by machine class
// ---------------------------------------------------------------------------

const GIB: usize = 1 << 30;
const MIB: usize = 1 << 20;
const KIB: usize = 1 << 10;

/// Parse a whitespace-delimited `zram=<N>[K|M|G]` boot token (D-11), mirroring
/// `palloc::parse_max_frames_bootarg`.  Returns `None` when absent or malformed.
pub fn parse_zram_bootarg(cmdline: &str) -> Option<usize> {
    let raw = cmdline.split_whitespace().find_map(|tok| tok.strip_prefix("zram="))?;
    if raw.is_empty() {
        return None;
    }
    let (digits, mult) = match raw.as_bytes().last().copied() {
        Some(b'k' | b'K') => (&raw[..raw.len() - 1], KIB),
        Some(b'm' | b'M') => (&raw[..raw.len() - 1], MIB),
        Some(b'g' | b'G') => (&raw[..raw.len() - 1], GIB),
        _ => (raw, 1usize),
    };
    let n = digits.parse::<usize>().ok()?;
    n.checked_mul(mult)
}

/// Default compressed RAM pool size by machine class (D-20):
/// - up to 4 GiB RAM: 256 MiB
/// - up to 32 GiB RAM: 1 GiB
/// - above 32 GiB RAM: 4 GiB
pub const fn default_zram_bytes(total_ram_bytes: usize) -> usize {
    if total_ram_bytes <= 4 * GIB {
        256 * MIB
    } else if total_ram_bytes <= 32 * GIB {
        GIB
    } else {
        4 * GIB
    }
}

/// Select the smallest size class holding `bytes` (compressed payload + 4-byte CRC).
#[inline]
pub fn select_class(bytes: usize) -> Option<usize> {
    SIZE_CLASSES.iter().position(|&c| bytes <= c)
}

// ---------------------------------------------------------------------------
// Tier 0 (inline fill) + Tier 1 (`Lz4ZramPool`)
// ---------------------------------------------------------------------------

/// RAII checkout guard for one pre-allocated [`Lz4CoreScratch`] buffer.
/// No lock is held while the guard is alive, so compression, CRC, and class
/// allocation never nest two `LockRank::SwapStore` locks.
struct ScratchGuard<'a> {
    pool: &'a IrqSpinLock<Vec<Box<Lz4CoreScratch>>>,
    buf: Option<Box<Lz4CoreScratch>>,
}

impl Deref for ScratchGuard<'_> {
    type Target = Lz4CoreScratch;
    fn deref(&self) -> &Self::Target {
        self.buf.as_deref().expect("scratch buffer present until drop")
    }
}

impl DerefMut for ScratchGuard<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.buf.as_deref_mut().expect("scratch buffer present until drop")
    }
}

impl Drop for ScratchGuard<'_> {
    fn drop(&mut self) {
        if let Some(buf) = self.buf.take() {
            let node = LockNode::new();
            let mut pool = self.pool.lock(&node);
            // Pool was pre-sized with `with_capacity`, so pushing back never allocates.
            pool.push(buf);
        }
    }
}

struct ArenaDesc {
    arena_token: usize,
    live_slots: u16,
}

struct SizeClassPool {
    slot_bytes: usize,
    slots_per_arena: u32,
    arenas: Vec<Option<ArenaDesc>>,
    /// O(1) free-index deque replacing the first listing's linear scan.
    free_arena_idx: VecDeque<u32>,
    free_slots: RoaringBitmap,
}

impl SizeClassPool {
    fn new(slot_bytes: usize) -> Self {
        Self {
            slot_bytes,
            slots_per_arena: (ARENA_BYTES / slot_bytes) as u32,
            arenas: Vec::new(),
            free_arena_idx: VecDeque::new(),
            free_slots: RoaringBitmap::new(),
        }
    }
}

/// Snapshot counters for `#c/swap` and diagnostics.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SwapStoreStats {
    /// Total pages currently stored across Tier 0, Tier 1, and Tier 2.
    pub stored_pages: usize,
    /// Pages stored as Tier 0 inline fills (zero RAM bytes).
    pub inline_fill_pages: usize,
    /// Pages stored in Tier 1 compressed arenas.
    pub zram_pages: usize,
    /// Compressed bytes (including 4-byte CRC per unit) currently live in Tier 1.
    pub zram_compressed_bytes: usize,
    /// Live 64 KiB arenas currently allocated from `PageAlloc`.
    pub zram_arenas: usize,
    /// Maximum 64 KiB arenas allowed by quota (`max_ram_bytes / ARENA_BYTES`).
    pub zram_max_arenas: usize,
    /// Total page capacity of the zram pool (`max_ram_bytes / 4096`).
    pub zram_capacity_pages: usize,
    /// Pages stored in the legacy raw block tier (0 while no raw device is attached).
    pub block_pages: usize,
    /// Total block-tier capacity in 4 KiB pages (legacy + authenticated).
    pub block_capacity_pages: usize,
    /// Live authenticated Tier-2 4 KiB slots.
    pub tier2_used: usize,
    /// Authenticated Tier-2 capacity in 4 KiB slots.
    pub tier2_cap: usize,
    /// Pages written to the authenticated tier.
    pub tier2_spills: u64,
    /// Pages authenticated and decrypted from the authenticated tier.
    pub tier2_faults: u64,
    /// Authenticated frames refused by MAC or stale generation.
    pub tier2_mac_errors: u64,
    /// Blocks trimmed by the authenticated tier.
    pub tier2_discards: u64,
}

impl SwapStoreStats {
    /// The `#c/swap` Tier-2 status line.
    pub fn tier2_status_line(&self) -> Vec<u8> {
        alloc::format!(
            "tier2: used={} cap={} spills={} faults={} mac_errors={} discards={}\n",
            self.tier2_used,
            self.tier2_cap,
            self.tier2_spills,
            self.tier2_faults,
            self.tier2_mac_errors,
            self.tier2_discards,
        )
        .into_bytes()
    }
}

/// Tier 0 (inline repeated-u32 fill) + Tier 1 (frame-backed LZ4 size-class arenas).
pub struct Lz4ZramPool {
    ops: ZramFrameOps,
    scratch_pool: IrqSpinLock<Vec<Box<Lz4CoreScratch>>>,
    classes: [IrqSpinLock<SizeClassPool>; 10],
    max_arenas: usize,
    allocated_arenas: AtomicUsize,
    inline_fill_pages: AtomicUsize,
    zram_pages: AtomicUsize,
    zram_compressed_bytes: AtomicUsize,
}

impl Lz4ZramPool {
    /// Build a new zram pool sized to `max_ram_bytes` with pre-allocated scratch
    /// buffers (`(num_cores * 2).max(4)`) so page-out performs zero heap
    /// allocation under memory pressure.
    pub fn new(ops: ZramFrameOps, num_cores: usize, max_ram_bytes: usize) -> Self {
        let scratch_count = (num_cores.max(1) * 2).max(4);
        let mut scratch = Vec::with_capacity(scratch_count);
        for _ in 0..scratch_count {
            scratch.push(Lz4CoreScratch::boxed_zeroed());
        }
        Self {
            ops,
            scratch_pool: IrqSpinLock::new("swap_scratch", LockRank::SwapStore, scratch),
            classes: core::array::from_fn(|i| {
                IrqSpinLock::new("swap_class", LockRank::SwapStore, SizeClassPool::new(SIZE_CLASSES[i]))
            }),
            max_arenas: max_ram_bytes / ARENA_BYTES,
            allocated_arenas: AtomicUsize::new(0),
            inline_fill_pages: AtomicUsize::new(0),
            zram_pages: AtomicUsize::new(0),
            zram_compressed_bytes: AtomicUsize::new(0),
        }
    }

    fn checkout_scratch(&self) -> ScratchGuard<'_> {
        loop {
            let maybe = {
                let node = LockNode::new();
                self.scratch_pool.lock(&node).pop()
            };
            if let Some(buf) = maybe {
                return ScratchGuard { pool: &self.scratch_pool, buf: Some(buf) };
            }
            crate::smp::poll_shootdown_if_pending();
            spin_loop();
        }
    }

    #[inline]
    fn detect_repeated_u32(page: &[u8; LZ4_PAGE_SIZE]) -> Option<u32> {
        let first = u32::from_le_bytes([page[0], page[1], page[2], page[3]]);
        let pattern64 = (u64::from(first) << 32) | u64::from(first);
        for chunk in page.chunks_exact(8) {
            let word = u64::from_le_bytes([
                chunk[0], chunk[1], chunk[2], chunk[3],
                chunk[4], chunk[5], chunk[6], chunk[7],
            ]);
            if word != pattern64 {
                return None;
            }
        }
        Some(first)
    }

    /// Encode a Tier 0 inline-fill handle (0 RAM bytes allocated).
    #[inline]
    pub const fn encode_inline_handle(pattern: u32) -> SwapHandle {
        SwapHandle((TIER_INLINE_FILL << 62) | (pattern as u64))
    }

    /// Encode a Tier 1 zram arena slot handle.
    #[inline]
    pub const fn encode_arena_handle(class_idx: usize, global_slot: u32, exact_len: usize) -> SwapHandle {
        SwapHandle(
            (TIER_ZRAM_ARENA << 62)
                | (((class_idx as u64) & 0x0F) << 58)
                | ((global_slot as u64) << 12)
                | ((exact_len as u64) & 0x0FFF),
        )
    }

    /// Decode a Tier 1 handle into `(class_idx, global_slot, exact_compressed_len)`.
    #[inline]
    pub const fn decode_arena_handle(handle: SwapHandle) -> (usize, u32, usize) {
        let class_idx = ((handle.0 >> 58) & 0x0F) as usize;
        let global_slot = ((handle.0 >> 12) & 0xFFFF_FFFF) as u32;
        let exact_len = (handle.0 & 0x0FFF) as usize;
        (class_idx, global_slot, exact_len)
    }

    fn reserve_arena_quota(&self) -> bool {
        self.allocated_arenas
            .fetch_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                if cur < self.max_arenas { Some(cur + 1) } else { None }
            })
            .is_ok()
    }

    fn alloc_slot(&self, class_idx: usize) -> Result<(usize, usize, u32), PagerError> {
        // Fast path: reuse a free slot in an already-allocated arena.
        {
            let node = LockNode::new();
            let mut cls = self.classes[class_idx].lock(&node);
            if let Some(global_slot) = cls.free_slots.iter().next() {
                cls.free_slots.remove(global_slot);
                let arena_idx = (global_slot / cls.slots_per_arena) as usize;
                let local_slot = (global_slot % cls.slots_per_arena) as usize;
                let desc = cls.arenas[arena_idx].as_mut().ok_or(PagerError::SwapFull)?;
                desc.live_slots += 1;
                return Ok((desc.arena_token, local_slot * cls.slot_bytes, global_slot));
            }
        }

        // Slow path: reserve quota lock-free and take 16 frames OUTSIDE any lock.
        if !self.reserve_arena_quota() {
            return Err(PagerError::SwapFull);
        }
        let Some(arena_token) = (self.ops.alloc_arena_64k)() else {
            self.allocated_arenas.fetch_sub(1, Ordering::AcqRel);
            return Err(PagerError::SwapFull);
        };

        let node = LockNode::new();
        let mut guard = self.classes[class_idx].lock(&node);
        let cls = &mut *guard;
        let arena_idx = match cls.free_arena_idx.pop_front() {
            Some(i) => i as usize,
            None => {
                cls.arenas.push(None);
                cls.arenas.len() - 1
            }
        };
        let base_slot = (arena_idx as u32) * cls.slots_per_arena;
        if cls.slots_per_arena > 1 {
            cls.free_slots.insert_range((base_slot + 1)..=(base_slot + cls.slots_per_arena - 1));
        }
        cls.arenas[arena_idx] = Some(ArenaDesc { arena_token, live_slots: 1 });
        Ok((arena_token, 0, base_slot))
    }

    /// Compress and store the 4 KiB page at `src_pfn` into Tier 0 or Tier 1.
    ///
    /// Returns `Err(PagerError::Incompressible)` when LZ4 output exceeds
    /// [`ZRAM_MAX_COMPRESSED_BYTES`] (distinct from [`PagerError::SwapFull`]).
    pub fn try_store_4k(&self, src_pfn: usize) -> Result<SwapHandle, PagerError> {
        let mut scratch = self.checkout_scratch();
        let Lz4CoreScratch { dict, src_stage, dst_stage } = &mut *scratch;

        (self.ops.read_phys_page)(src_pfn, src_stage);

        // Tier 0: repeated 32-bit constant page -> zero RAM consumed.
        if let Some(pattern) = Self::detect_repeated_u32(src_stage) {
            self.inline_fill_pages.fetch_add(1, Ordering::Relaxed);
            return Ok(Self::encode_inline_handle(pattern));
        }

        // Tier 1: raw LZ4 block bounded to 3,580 B + 4 B CRC32C = 3,584 B max.
        let comp_len = compress_4k(src_stage, &mut dst_stage[..ZRAM_MAX_COMPRESSED_BYTES], dict)
            .ok_or(PagerError::Incompressible)?;
        let crc = crc32c(src_stage);
        dst_stage[comp_len..comp_len + 4].copy_from_slice(&crc.to_le_bytes());

        let total_len = comp_len + 4;
        let class_idx = select_class(total_len).ok_or(PagerError::Incompressible)?;
        let (arena_token, byte_off, global_slot) = self.alloc_slot(class_idx)?;

        (self.ops.write_arena_slice)(arena_token, byte_off, &dst_stage[..total_len]);
        self.zram_pages.fetch_add(1, Ordering::Relaxed);
        self.zram_compressed_bytes.fetch_add(total_len, Ordering::Relaxed);
        Ok(Self::encode_arena_handle(class_idx, global_slot, comp_len))
    }

    /// Reconstruct a Tier 0 or Tier 1 page into `dst_pfn`, verifying CRC32C
    /// before writing to the destination frame (a corrupt unit is never
    /// written or mapped).
    pub fn load_4k(&self, handle: SwapHandle, dst_pfn: usize) -> Result<(), PagerError> {
        let mut scratch = self.checkout_scratch();
        let Lz4CoreScratch { src_stage, dst_stage, .. } = &mut *scratch;

        if handle.tier() == TIER_INLINE_FILL {
            let pat = (handle.0 as u32).to_le_bytes();
            for chunk in dst_stage.chunks_exact_mut(4) {
                chunk.copy_from_slice(&pat);
            }
            (self.ops.write_phys_page)(dst_pfn, dst_stage);
            return Ok(());
        }

        if handle.tier() != TIER_ZRAM_ARENA {
            return Err(PagerError::Corrupt);
        }

        let (class_idx, global_slot, exact_len) = Self::decode_arena_handle(handle);
        if class_idx >= SIZE_CLASSES.len()
            || exact_len > ZRAM_MAX_COMPRESSED_BYTES
            || exact_len + 4 > SIZE_CLASSES[class_idx]
        {
            return Err(PagerError::Corrupt);
        }

        let (arena_token, byte_off) = {
            let node = LockNode::new();
            let cls = self.classes[class_idx].lock(&node);
            let arena_idx = (global_slot / cls.slots_per_arena) as usize;
            let local_slot = (global_slot % cls.slots_per_arena) as usize;
            let desc = cls
                .arenas
                .get(arena_idx)
                .and_then(Option::as_ref)
                .ok_or(PagerError::Corrupt)?;
            (desc.arena_token, local_slot * cls.slot_bytes)
        };

        (self.ops.read_arena_slice)(arena_token, byte_off, &mut src_stage[..exact_len + 4]);
        let (unit, crc_bytes) = src_stage[..exact_len + 4].split_at(exact_len);
        decompress_4k(unit, dst_stage).map_err(|_| PagerError::Corrupt)?;
        let want_crc = u32::from_le_bytes([crc_bytes[0], crc_bytes[1], crc_bytes[2], crc_bytes[3]]);
        if crc32c(dst_stage) != want_crc {
            return Err(PagerError::Corrupt);
        }
        (self.ops.write_phys_page)(dst_pfn, dst_stage);
        Ok(())
    }

    /// Compress the page at `src_pfn` into `dst` as a Tier-1 unit: LZ4 bytes
    /// followed by the page's CRC32C.  Returns the unit's length.  Used by
    /// the Tier-2 spill path, which stores the same unit shape on disk.
    pub fn compress_unit(&self, src_pfn: usize, dst: &mut [u8; LZ4_PAGE_SIZE]) -> Result<usize, PagerError> {
        let mut scratch = self.checkout_scratch();
        let Lz4CoreScratch { dict, src_stage, dst_stage } = &mut *scratch;
        (self.ops.read_phys_page)(src_pfn, src_stage);
        let comp_len = compress_4k(src_stage, &mut dst_stage[..ZRAM_MAX_COMPRESSED_BYTES], dict)
            .ok_or(PagerError::Incompressible)?;
        let crc = crc32c(src_stage);
        dst[..comp_len].copy_from_slice(&dst_stage[..comp_len]);
        dst[comp_len..comp_len + 4].copy_from_slice(&crc.to_le_bytes());
        Ok(comp_len + 4)
    }

    /// Decompress and CRC32C-verify one stored unit into `dst_pfn`.  The
    /// destination frame is written only after both checks pass.
    pub fn load_compressed_4k(&self, unit: &[u8], dst_pfn: usize) -> Result<(), PagerError> {
        if unit.len() < 5 || unit.len() > ZRAM_MAX_COMPRESSED_BYTES + 4 {
            return Err(PagerError::Corrupt);
        }
        let (compressed, crc_bytes) = unit.split_at(unit.len() - 4);
        let mut scratch = self.checkout_scratch();
        decompress_4k(compressed, &mut scratch.dst_stage).map_err(|_| PagerError::Corrupt)?;
        let want_crc =
            u32::from_le_bytes([crc_bytes[0], crc_bytes[1], crc_bytes[2], crc_bytes[3]]);
        if crc32c(&scratch.dst_stage) != want_crc {
            return Err(PagerError::Corrupt);
        }
        (self.ops.write_phys_page)(dst_pfn, &scratch.dst_stage);
        Ok(())
    }

    /// Copy a Tier-1 unit's stored bytes (compressed payload + CRC) into
    /// `dst` without freeing the slot.  Returns the unit's length.
    pub fn copy_unit(&self, handle: SwapHandle, dst: &mut [u8; LZ4_PAGE_SIZE]) -> Result<usize, PagerError> {
        if handle.tier() != TIER_ZRAM_ARENA {
            return Err(PagerError::Corrupt);
        }
        let (class_idx, global_slot, exact_len) = Self::decode_arena_handle(handle);
        if class_idx >= SIZE_CLASSES.len()
            || exact_len > ZRAM_MAX_COMPRESSED_BYTES
            || exact_len + 4 > SIZE_CLASSES[class_idx]
        {
            return Err(PagerError::Corrupt);
        }
        let (arena_token, byte_off) = {
            let node = LockNode::new();
            let cls = self.classes[class_idx].lock(&node);
            let arena_idx = (global_slot / cls.slots_per_arena) as usize;
            let local_slot = (global_slot % cls.slots_per_arena) as usize;
            let desc = cls
                .arenas
                .get(arena_idx)
                .and_then(Option::as_ref)
                .ok_or(PagerError::Corrupt)?;
            (desc.arena_token, local_slot * cls.slot_bytes)
        };
        (self.ops.read_arena_slice)(arena_token, byte_off, &mut dst[..exact_len + 4]);
        Ok(exact_len + 4)
    }

    /// True once the compressed pool is at 90% of its page capacity; the
    /// store then sends new cold pages straight to an attached Tier 2.
    pub fn at_high_watermark(&self) -> bool {
        let cap = self.max_arenas * (ARENA_BYTES / LZ4_PAGE_SIZE);
        cap > 0 && self.zram_pages.load(Ordering::Relaxed) >= cap * 9 / 10
    }

    /// Release a Tier 0 or Tier 1 handle; when the last slot of an arena frees,
    /// returns the entire 64 KiB arena's 16 frames to `PageAlloc` outside the
    /// class lock.
    pub fn free_handle(&self, handle: SwapHandle) {
        match handle.tier() {
            TIER_INLINE_FILL => {
                self.inline_fill_pages.fetch_sub(1, Ordering::Relaxed);
                return;
            }
            TIER_ZRAM_ARENA => {}
            _ => return,
        }
        let (class_idx, global_slot, exact_len) = Self::decode_arena_handle(handle);
        if class_idx >= SIZE_CLASSES.len() {
            return;
        }

        let mut reclaim_arena = None;
        let mut freed = false;
        {
            let node = LockNode::new();
            let mut guard = self.classes[class_idx].lock(&node);
            let cls = &mut *guard;
            let arena_idx = (global_slot / cls.slots_per_arena) as usize;
            let mut empty_arena = false;
            if let Some(Some(desc)) = cls.arenas.get_mut(arena_idx)
                && cls.free_slots.insert(global_slot)
            {
                freed = true;
                desc.live_slots = desc.live_slots.saturating_sub(1);
                empty_arena = desc.live_slots == 0;
            }
            if empty_arena {
                let base = (arena_idx as u32) * cls.slots_per_arena;
                for s in base..(base + cls.slots_per_arena) {
                    cls.free_slots.remove(s);
                }
                reclaim_arena = cls.arenas[arena_idx].take().map(|d| d.arena_token);
                cls.free_arena_idx.push_back(arena_idx as u32);
            }
        }

        if freed {
            self.zram_pages.fetch_sub(1, Ordering::Relaxed);
            self.zram_compressed_bytes.fetch_sub(exact_len + 4, Ordering::Relaxed);
        }
        if let Some(token) = reclaim_arena {
            (self.ops.free_arena_64k)(token);
            self.allocated_arenas.fetch_sub(1, Ordering::AcqRel);
        }
    }

    /// Current live arena count.
    pub fn allocated_arenas(&self) -> usize {
        self.allocated_arenas.load(Ordering::Acquire)
    }

    /// Maximum arena count allowed by the quota.
    pub fn max_arenas(&self) -> usize {
        self.max_arenas
    }
}

// ---------------------------------------------------------------------------
// Tier 2 seam (`BlockSlotAllocator` + `TieredSwapStore`)
// ---------------------------------------------------------------------------

/// Error text returned by `#c/swap` when attaching an fd while no `#S`/`#M`
/// block swap driver exists (D-02, D-03).
pub const NO_BLOCK_DEVICE_MSG: &str = "swap: no block device";

/// `#c/swap`'s refusal for a channel that is not a raw block partition.
pub const SWAP_BAD_CHANNEL_MSG: &str = "swap: backing channel must be raw #S or dedicated #M ring";

/// The dedicated `#M` ring is Tier-2B and is not implemented this era.
pub const SWAP_M_RING_MSG: &str = "swap: dedicated #M swap ring is not implemented";

struct BlockSlotAllocator {
    total_pages: u32,
    live_pages: usize,
    free_slots: RoaringBitmap,
    /// Fully free 16-page (64 KiB) super-blocks: O(1) superblock allocation.
    free_superblocks: RoaringBitmap,
}

// The raw legacy allocator is reachable only from `attach_block_device`,
// which is host-test-only: production attaches authenticated units.
#[cfg_attr(not(test), allow(dead_code))]
impl BlockSlotAllocator {
    fn new(total_pages: u32) -> Self {
        let aligned = total_pages & !(PAGES_PER_SUPERBLOCK - 1);
        let mut free_slots = RoaringBitmap::new();
        let mut free_superblocks = RoaringBitmap::new();
        if aligned > 0 {
            free_slots.insert_range(0..=(aligned - 1));
            free_superblocks.insert_run(0..(aligned / PAGES_PER_SUPERBLOCK));
        }
        Self { total_pages: aligned, live_pages: 0, free_slots, free_superblocks }
    }

    fn alloc_superblock_run(&mut self) -> Option<u32> {
        let sb_idx = self.free_superblocks.iter().next()?;
        let base = sb_idx * PAGES_PER_SUPERBLOCK;
        for s in base..(base + PAGES_PER_SUPERBLOCK) {
            self.free_slots.remove(s);
        }
        self.free_superblocks.remove(sb_idx);
        self.live_pages += PAGES_PER_SUPERBLOCK as usize;
        Some(base)
    }

    fn alloc_single(&mut self) -> Option<u32> {
        let slot = self.free_slots.iter().next()?;
        self.free_slots.remove(slot);
        self.free_superblocks.remove(slot / PAGES_PER_SUPERBLOCK);
        self.live_pages += 1;
        Some(slot)
    }

    /// Free one slot; returns `Some(superblock_idx)` when all 16 pages in its
    /// 64 KiB super-block become free (triggering TRIM/discard).
    fn free_single(&mut self, slot: u32) -> Option<u32> {
        if slot >= self.total_pages || !self.free_slots.insert(slot) {
            return None;
        }
        self.live_pages = self.live_pages.saturating_sub(1);
        let base = slot & !(PAGES_PER_SUPERBLOCK - 1);
        if (base..(base + PAGES_PER_SUPERBLOCK)).all(|s| self.free_slots.contains(s)) {
            let sb_idx = base / PAGES_PER_SUPERBLOCK;
            self.free_superblocks.insert(sb_idx);
            Some(sb_idx)
        } else {
            None
        }
    }
}

struct BlockTier {
    device: Option<BlockSwapDevice>,
    alloc: Option<BlockSlotAllocator>,
    tier2: Option<Arc<Tier2Swap>>,
}

/// Setting this bit in a `TIER_BLOCK_SWAP` handle marks the slot as one
/// sub-page of an authenticated 2 MiB unit (the low 32 bits stay the slot).
pub const TIER2_2M_FLAG: u64 = 1 << 32;

/// Top-level two-tier swap backend: Tier 0/1 in RAM, the legacy raw block
/// seam, and the authenticated Tier-2 device.
pub struct TieredSwapStore {
    zram: Lz4ZramPool,
    /// Single `LockRank::SwapStore` lock protecting both the attached device
    /// descriptor and its slot allocator (device callbacks always run outside).
    block_tier: IrqSpinLock<BlockTier>,
}

impl TieredSwapStore {
    pub fn new(zram: Lz4ZramPool) -> Self {
        Self {
            zram,
            block_tier: IrqSpinLock::new(
                "swap_block_tier",
                LockRank::SwapStore,
                BlockTier { device: None, alloc: None, tier2: None },
            ),
        }
    }

    /// Attach the legacy raw Tier 2 block device once.  Host tests only:
    /// the production swap writes only authenticated units.
    #[cfg(test)]
    pub fn attach_block_device(&self, dev: BlockSwapDevice) -> Result<(), PagerError> {
        let node = LockNode::new();
        let mut tier = self.block_tier.lock(&node);
        if tier.device.is_some() || tier.tier2.is_some() {
            return Err(PagerError::SwapFull);
        }
        tier.alloc = Some(BlockSlotAllocator::new(dev.capacity_pages));
        tier.device = Some(dev);
        Ok(())
    }

    /// Attach the authenticated Tier-2 device, deriving its per-boot keys
    /// from `entropy` and `boot_nonce`.  `#c/swap`'s fd write is the kernel
    /// entry point once the arch adapter exists.
    pub fn attach_authenticated_swap(
        &self,
        dev: Arc<dyn SwapBlockDev>,
        entropy: &[u8],
        boot_nonce: u64,
    ) -> Result<(), PagerError> {
        let tier2 = Tier2Swap::new(dev, entropy, boot_nonce).map_err(Self::tier2_error)?;
        let node = LockNode::new();
        let mut tier = self.block_tier.lock(&node);
        if tier.device.is_some() || tier.tier2.is_some() {
            return Err(PagerError::SwapFull);
        }
        tier.tier2 = Some(tier2);
        Ok(())
    }

    fn tier2(&self) -> Option<Arc<Tier2Swap>> {
        let node = LockNode::new();
        self.block_tier.lock(&node).tier2.clone()
    }

    /// True while an authenticated Tier-2 device is attached.
    pub fn has_authenticated_swap(&self) -> bool {
        self.tier2().is_some()
    }

    /// True once zram is at its high-watermark (and a Tier 2 is attached).
    pub fn over_high_watermark(&self) -> bool {
        self.has_authenticated_swap() && self.zram.at_high_watermark()
    }

    /// Detach the authenticated tier, trim every live slot, and drop the
    /// per-boot keys.  The caller quiesces the pager and clears index entries
    /// that name Tier-2 handles first.
    pub fn detach_authenticated_swap(&self) -> bool {
        let tier2 = {
            let node = LockNode::new();
            self.block_tier.lock(&node).tier2.take()
        };
        let Some(tier2) = tier2 else {
            return false;
        };
        tier2.drain();
        true
    }

    /// Encode a Tier 2 block slot handle.
    #[inline]
    pub const fn encode_block_slot(slot: u32) -> SwapHandle {
        SwapHandle((TIER_BLOCK_SWAP << 62) | (slot as u64))
    }

    /// Encode one sub-page of an authenticated 2 MiB unit.
    #[inline]
    pub const fn encode_block_slot_2m(slot: u32) -> SwapHandle {
        SwapHandle((TIER_BLOCK_SWAP << 62) | TIER2_2M_FLAG | (slot as u64))
    }

    /// Decode a Tier 2 block slot handle.
    #[inline]
    pub const fn decode_block_slot(handle: SwapHandle) -> Option<u32> {
        if handle.tier() == TIER_BLOCK_SWAP {
            Some((handle.0 & 0xFFFF_FFFF) as u32)
        } else {
            None
        }
    }

    fn tier2_error(err: SwapBlkError) -> PagerError {
        match err {
            SwapBlkError::Io | SwapBlkError::Unsupported => PagerError::Device,
            SwapBlkError::NoSpace => PagerError::SwapFull,
            SwapBlkError::TooLarge => PagerError::Incompressible,
            SwapBlkError::Authentication | SwapBlkError::StaleGeneration | SwapBlkError::BadSlot => {
                PagerError::Corrupt
            }
        }
    }

    fn write_tier2_page(
        &self,
        src_pfn: usize,
        tier2: &Tier2Swap,
    ) -> Result<SwapHandle, PagerError> {
        let mut unit = [0u8; LZ4_PAGE_SIZE];
        let len = self.zram.compress_unit(src_pfn, &mut unit)?;
        let slot = tier2.store_4k(&unit[..len], 0).map_err(Self::tier2_error)?;
        Ok(Self::encode_block_slot(slot))
    }

    /// Write a single 4 KiB page: Tier 0/1 (`Lz4ZramPool`) first.  With an
    /// authenticated Tier 2 attached, the page goes straight to disk once
    /// zram is at its high-watermark, and spills on `Incompressible` or
    /// `SwapFull`.  Without a Tier 2, the Tier 1 error is returned unchanged
    /// so the caller can distinguish an incompressible page from a full pool.
    pub fn write_page_4k(&self, src_pfn: usize) -> Result<SwapHandle, PagerError> {
        if let Some(tier2) = self.tier2()
            && self.zram.at_high_watermark()
            && let Ok(handle) = self.write_tier2_page(src_pfn, &tier2)
        {
            return Ok(handle);
        }
        let zram_err = match self.zram.try_store_4k(src_pfn) {
            Ok(h) => return Ok(h),
            Err(e) => e,
        };
        if let Some(tier2) = self.tier2() {
            return match self.write_tier2_page(src_pfn, &tier2) {
                Ok(handle) => Ok(handle),
                Err(PagerError::Incompressible) => Err(zram_err),
                Err(err) => Err(err),
            };
        }
        let (dev, slot) = {
            let node = LockNode::new();
            let mut tier = self.block_tier.lock(&node);
            let Some(dev) = tier.device else {
                return Err(zram_err);
            };
            let slot = tier
                .alloc
                .as_mut()
                .and_then(BlockSlotAllocator::alloc_single)
                .ok_or(PagerError::SwapFull)?;
            (dev, slot)
        };
        // Device callback runs strictly outside any SwapStore lock.
        if let Err(e) = (dev.write_single_4k)(dev.ctx, slot, src_pfn) {
            let node = LockNode::new();
            let mut tier = self.block_tier.lock(&node);
            if let Some(alloc) = tier.alloc.as_mut() {
                let _ = alloc.free_single(slot);
            }
            return Err(e);
        }
        Ok(Self::encode_block_slot(slot))
    }

    /// Copy a Tier-1 unit to the authenticated tier without freeing its RAM
    /// slot.  The caller remaps the index entry, then calls
    /// [`Self::spill_unit_commit`]; a failed remap aborts with
    /// [`Self::spill_unit_abort`].
    pub fn spill_unit_begin(&self, handle: SwapHandle) -> Result<Option<SwapHandle>, PagerError> {
        if handle.tier() != TIER_ZRAM_ARENA {
            return Ok(None);
        }
        let Some(tier2) = self.tier2() else {
            return Ok(None);
        };
        let mut unit = [0u8; LZ4_PAGE_SIZE];
        let len = self.zram.copy_unit(handle, &mut unit)?;
        let slot = tier2.store_4k(&unit[..len], 0).map_err(Self::tier2_error)?;
        Ok(Some(Self::encode_block_slot(slot)))
    }

    /// Release the Tier-1 slot after a successful remap.
    pub fn spill_unit_commit(&self, old: SwapHandle) {
        self.zram.free_handle(old);
    }

    /// Free a Tier-2 slot written by [`Self::spill_unit_begin`] when the
    /// index remap could not run.
    pub fn spill_unit_abort(&self, handle: SwapHandle) {
        if let (TIER_BLOCK_SWAP, Some(tier2)) = (handle.tier(), self.tier2()) {
            tier2.free_4k((handle.0 & 0xFFFF_FFFF) as u32);
        }
    }

    /// Spill one Tier-1 unit out now (used by a caller that owns the handle).
    pub fn spill_unit(&self, handle: SwapHandle) -> Result<Option<SwapHandle>, PagerError> {
        let Some(new) = self.spill_unit_begin(handle)? else {
            return Ok(None);
        };
        self.spill_unit_commit(handle);
        Ok(Some(new))
    }

    /// Move up to `max_pages` Tier-1 units to the authenticated tier and
    /// remap their index entries.  Disk I/O runs with no swap-store lock
    /// held; the old RAM unit is freed only after the index names the disk
    /// slot.
    pub fn spill_cold_tier1<F: Frames>(&self, index: &SwapIndex<F>, max_pages: usize) -> usize {
        if max_pages == 0 || self.tier2().is_none() {
            return 0;
        }
        let mut candidates: Vec<(AnonKey, SwapHandle)> = Vec::new();
        index.for_each(|key, entry| {
            if candidates.len() >= max_pages {
                return;
            }
            if let SwapEntry::Swapped(handle) = entry
                && handle.tier() == TIER_ZRAM_ARENA
            {
                candidates.push((key, handle));
            }
        });
        let mut spilled = 0;
        for (key, old) in candidates {
            let Ok(Some(new)) = self.spill_unit_begin(old) else {
                continue;
            };
            match index.remap_swapped(key, old, new) {
                Ok(true) => {
                    self.spill_unit_commit(old);
                    spilled += 1;
                }
                _ => self.spill_unit_abort(new),
            }
        }
        spilled
    }

    /// Clustered 16-page (64 KiB Super-Block) writeout for incompressible
    /// batch spills to Tier 2.
    pub fn write_incompressible_superblock(
        &self,
        src_pfns: &[usize; 16],
        out_handles: &mut [SwapHandle; 16],
    ) -> Result<(), PagerError> {
        let (dev, maybe_base, has_tier2) = {
            let node = LockNode::new();
            let mut tier = self.block_tier.lock(&node);
            let dev = tier.device;
            if dev.is_none() && tier.tier2.is_none() {
                return Err(PagerError::Incompressible);
            }
            let base = tier.alloc.as_mut().and_then(BlockSlotAllocator::alloc_superblock_run);
            (dev, base, tier.tier2.is_some())
        };
        let Some(dev) = dev else {
            debug_assert!(has_tier2);
            for (i, &pfn) in src_pfns.iter().enumerate() {
                match self.write_page_4k(pfn) {
                    Ok(h) => out_handles[i] = h,
                    Err(e) => {
                        for &h in &out_handles[..i] {
                            self.free_swap_slot(h);
                        }
                        out_handles[..i].fill(SwapHandle(0));
                        return Err(e);
                    }
                }
            }
            return Ok(());
        };
        if let Some(base_slot) = maybe_base {
            if let Err(e) = (dev.write_contiguous_batch)(dev.ctx, base_slot, src_pfns) {
                let node = LockNode::new();
                let mut tier = self.block_tier.lock(&node);
                if let Some(alloc) = tier.alloc.as_mut() {
                    for i in 0..PAGES_PER_SUPERBLOCK {
                        let _ = alloc.free_single(base_slot + i);
                    }
                }
                return Err(e);
            }
            for (i, slot_out) in out_handles.iter_mut().enumerate() {
                *slot_out = Self::encode_block_slot(base_slot + (i as u32));
            }
            return Ok(());
        }
        // Fragmented fallback: write individually to Tier 2 (or Tier 0/1 if compressible).
        for (i, &pfn) in src_pfns.iter().enumerate() {
            match self.write_page_4k(pfn) {
                Ok(h) => out_handles[i] = h,
                Err(e) => {
                    for &h in &out_handles[..i] {
                        self.free_swap_slot(h);
                    }
                    out_handles[..i].fill(SwapHandle(0));
                    return Err(e);
                }
            }
        }
        Ok(())
    }

    /// Compress 512 pages into one authenticated 2 MiB unit (512 contiguous
    /// sealed frames) and return one handle per sub-page.  Without a Tier 2,
    /// the pages take the ordinary per-page path.
    pub fn write_block_2m(
        &self,
        src_pfns: &[usize],
        out_handles: &mut [SwapHandle],
    ) -> Result<(), PagerError> {
        let units = BLOCKS_PER_2M as usize;
        if src_pfns.len() < units || out_handles.len() < units {
            return Err(PagerError::SwapFull);
        }
        let Some(tier2) = self.tier2() else {
            for i in 0..units {
                match self.write_page_4k(src_pfns[i]) {
                    Ok(h) => out_handles[i] = h,
                    Err(e) => {
                        for &h in &out_handles[..i] {
                            self.free_swap_slot(h);
                        }
                        out_handles[..i].fill(SwapHandle(0));
                        return Err(e);
                    }
                }
            }
            return Ok(());
        };
        let mut packed = Vec::with_capacity(units * (ZRAM_MAX_COMPRESSED_BYTES + 4));
        let mut lens = [0u16; BLOCKS_PER_2M as usize];
        let mut unit = [0u8; LZ4_PAGE_SIZE];
        for i in 0..units {
            let len = self.zram.compress_unit(src_pfns[i], &mut unit)?;
            packed.extend_from_slice(&unit[..len]);
            lens[i] = len as u16;
        }
        let first = tier2.store_2m(&packed, &lens).map_err(Self::tier2_error)?;
        for (i, slot_out) in out_handles.iter_mut().take(units).enumerate() {
            *slot_out = Self::encode_block_slot_2m(first + i as u32);
        }
        Ok(())
    }

    /// Fault in one authenticated 2 MiB unit, decompressing and CRC-checking
    /// every sub-page.  A page is written to its destination frame only after
    /// its own MAC, generation, LZ4 stream, and CRC32C verify.
    pub fn read_block_2m(&self, first: u32, dst_pfns: &[usize]) -> Result<(), PagerError> {
        let units = BLOCKS_PER_2M as usize;
        if dst_pfns.len() < units {
            return Err(PagerError::SwapFull);
        }
        let Some(tier2) = self.tier2() else {
            return Err(PagerError::Device);
        };
        let mut packed = alloc::vec![0u8; BLOCK_2M_SIZE];
        let mut lens = [0u16; BLOCKS_PER_2M as usize];
        let total = tier2
            .load_2m(first, FLAG_BLOCK_2M, &mut packed, &mut lens)
            .map_err(Self::tier2_error)?;
        let mut offset = 0usize;
        for i in 0..units {
            let len = lens[i] as usize;
            if offset + len > total {
                return Err(PagerError::Corrupt);
            }
            self.zram.load_compressed_4k(&packed[offset..offset + len], dst_pfns[i])?;
            offset += len;
        }
        Ok(())
    }

    /// Free all 512 slots of one authenticated 2 MiB unit.
    pub fn free_block_2m(&self, first: u32) -> usize {
        self.tier2().map_or(0, |tier2| tier2.free_run(first, BLOCKS_PER_2M))
    }

    /// The current generation of a live authenticated slot (tests and
    /// diagnostics; the nonce is never reused while generations only rise).
    pub fn tier2_generation(&self, slot: u32) -> Option<u64> {
        self.tier2().and_then(|tier2| tier2.generation(slot))
    }

    /// Reconstruct one 4 KiB page from Tier 0, Tier 1, or Tier 2 into `dst_pfn`.
    pub fn read_page_4k(&self, handle: SwapHandle, dst_pfn: usize) -> Result<(), PagerError> {
        match handle.tier() {
            TIER_INLINE_FILL | TIER_ZRAM_ARENA => self.zram.load_4k(handle, dst_pfn),
            TIER_BLOCK_SWAP => {
                let slot = (handle.0 & 0xFFFF_FFFF) as u32;
                if let Some(tier2) = self.tier2() {
                    let flags = if handle.0 & TIER2_2M_FLAG != 0 { FLAG_BLOCK_2M } else { 0 };
                    let mut unit = [0u8; LZ4_PAGE_SIZE];
                    let len = tier2
                        .load_4k(slot, flags, &mut unit)
                        .map_err(Self::tier2_error)?;
                    return self.zram.load_compressed_4k(&unit[..len], dst_pfn);
                }
                let dev = {
                    let node = LockNode::new();
                    self.block_tier.lock(&node).device.ok_or(PagerError::Device)?
                };
                (dev.read_single_4k)(dev.ctx, slot, dst_pfn)
            }
            _ => Err(PagerError::Corrupt),
        }
    }

    /// Release a swap handle in any tier.  Authenticated slots are freed and
    /// trimmed immediately; the legacy tier discards an emptied 64 KiB
    /// super-block.
    pub fn free_swap_slot(&self, handle: SwapHandle) {
        match handle.tier() {
            TIER_INLINE_FILL | TIER_ZRAM_ARENA => self.zram.free_handle(handle),
            TIER_BLOCK_SWAP => {
                let slot = (handle.0 & 0xFFFF_FFFF) as u32;
                if let Some(tier2) = self.tier2() {
                    tier2.free_4k(slot);
                    return;
                }
                let discard = {
                    let node = LockNode::new();
                    let mut tier = self.block_tier.lock(&node);
                    let dev = tier.device;
                    let sb = tier.alloc.as_mut().and_then(|alloc| alloc.free_single(slot));
                    dev.zip(sb)
                };
                if let (Some(dev), Some(sb_idx)) = (discard.map(|d| d.0), discard.map(|d| d.1)) {
                    (dev.discard_superblock)(dev.ctx, sb_idx);
                }
            }
            _ => {}
        }
    }

    /// Current store counters for `#c/swap`.
    pub fn stats(&self) -> SwapStoreStats {
        let inline_fill_pages = self.zram.inline_fill_pages.load(Ordering::Relaxed);
        let zram_pages = self.zram.zram_pages.load(Ordering::Relaxed);
        let zram_compressed_bytes = self.zram.zram_compressed_bytes.load(Ordering::Relaxed);
        let zram_arenas = self.zram.allocated_arenas();
        let zram_max_arenas = self.zram.max_arenas();
        let (block_pages, block_capacity_pages, tier2) = {
            let node = LockNode::new();
            let tier = self.block_tier.lock(&node);
            let (pages, capacity) = match tier.alloc.as_ref() {
                Some(a) => (a.live_pages, a.total_pages as usize),
                None => (0, 0),
            };
            (pages, capacity, tier.tier2.clone())
        };
        let t2: Tier2Stats = tier2.as_ref().map_or_else(Tier2Stats::default, |t| t.stats());
        SwapStoreStats {
            stored_pages: inline_fill_pages + zram_pages + block_pages + t2.used,
            inline_fill_pages,
            zram_pages,
            zram_compressed_bytes,
            zram_arenas,
            zram_max_arenas,
            zram_capacity_pages: zram_max_arenas * (ARENA_BYTES / LZ4_PAGE_SIZE),
            block_pages,
            block_capacity_pages: block_capacity_pages + t2.capacity,
            tier2_used: t2.used,
            tier2_cap: t2.capacity,
            tier2_spills: t2.spills,
            tier2_faults: t2.faults,
            tier2_mac_errors: t2.mac_errors,
            tier2_discards: t2.discards,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;
    use std::sync::Mutex;

    /// In-memory mock RAM + arenas for testing `Lz4ZramPool` and `TieredSwapStore`.
    struct MockMem {
        pages: Vec<[u8; LZ4_PAGE_SIZE]>,
        arenas: Vec<Option<Vec<u8>>>,
        live_arenas: usize,
        alloc_limit: Option<usize>,
    }

    static MOCK: Mutex<MockMem> = Mutex::new(MockMem {
        pages: Vec::new(),
        arenas: Vec::new(),
        live_arenas: 0,
        alloc_limit: None,
    });
    static MOCK_TEST_LOCK: Mutex<()> = Mutex::new(());

    fn reset_mock(num_pages: usize, alloc_limit: Option<usize>) {
        let mut m = MOCK.lock().unwrap();
        m.pages = vec![[0u8; LZ4_PAGE_SIZE]; num_pages];
        m.arenas.clear();
        m.live_arenas = 0;
        m.alloc_limit = alloc_limit;
    }

    fn mock_ops() -> ZramFrameOps {
        ZramFrameOps {
            current_core_id: || 0,
            read_phys_page: |pfn, dst| {
                let m = MOCK.lock().unwrap();
                dst.copy_from_slice(&m.pages[pfn]);
            },
            write_phys_page: |pfn, src| {
                let mut m = MOCK.lock().unwrap();
                m.pages[pfn].copy_from_slice(src);
            },
            alloc_arena_64k: || {
                let mut m = MOCK.lock().unwrap();
                if let Some(lim) = m.alloc_limit {
                    if m.live_arenas >= lim {
                        return None;
                    }
                }
                let token = m.arenas.len();
                m.arenas.push(Some(vec![0u8; ARENA_BYTES]));
                m.live_arenas += 1;
                Some(token)
            },
            free_arena_64k: |token| {
                let mut m = MOCK.lock().unwrap();
                assert!(m.arenas[token].take().is_some(), "double free of arena {token}");
                m.live_arenas -= 1;
            },
            write_arena_slice: |token, off, src| {
                let mut m = MOCK.lock().unwrap();
                let buf = m.arenas[token].as_mut().expect("live arena");
                buf[off..off + src.len()].copy_from_slice(src);
            },
            read_arena_slice: |token, off, dst| {
                let m = MOCK.lock().unwrap();
                let buf = m.arenas[token].as_ref().expect("live arena");
                dst.copy_from_slice(&buf[off..off + dst.len()]);
            },
        }
    }

    fn fill_compressible_page(page: &mut [u8; LZ4_PAGE_SIZE], seed: u32) {
        let tag = seed.to_le_bytes();
        for (i, b) in page.iter_mut().enumerate() {
            *b = if i < 64 { tag[i % 4] } else if i % 32 < 4 { tag[i % 4] } else { 0x55 };
        }
    }

    fn fill_incompressible_page(page: &mut [u8; LZ4_PAGE_SIZE], mut s: u64) {
        for chunk in page.chunks_exact_mut(8) {
            s = s.wrapping_add(0x9E37_79B9_7F4A_7C15);
            let mut z = s;
            z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
            z ^= z >> 31;
            chunk.copy_from_slice(&z.to_le_bytes());
        }
    }

    #[test]
    fn crc32c_matches_standard_iscsi_vector_and_detects_single_bit_flips() {
        // RFC 3720 / iSCSI check value for ASCII "123456789".
        assert_eq!(crc32c_sw(b"123456789"), 0xE306_9283);
        assert_eq!(crc32c_sw(b""), 0);

        let mut page = [0u8; LZ4_PAGE_SIZE];
        fill_compressible_page(&mut page, 0x1234_5678);
        let base = crc32c_sw(&page);
        for &pos in &[0usize, 1, 7, 63, 1024, 4095] {
            page[pos] ^= 1;
            assert_ne!(crc32c_sw(&page), base, "bit flip at {pos} must change CRC32C");
            page[pos] ^= 1;
        }
    }

    #[test]
    fn size_class_table_and_handle_encoding_round_trip_every_tier() {
        assert_eq!(select_class(1), Some(0));
        assert_eq!(select_class(128), Some(0));
        assert_eq!(select_class(129), Some(1));
        assert_eq!(select_class(3584), Some(9));
        assert_eq!(select_class(3585), None);

        let h0 = Lz4ZramPool::encode_inline_handle(0xDEAD_BEEF);
        assert_eq!(h0.tier(), TIER_INLINE_FILL);
        assert_eq!(h0.0 as u32, 0xDEAD_BEEF);

        let h1 = Lz4ZramPool::encode_arena_handle(9, 0x00AB_CDEF, 3580);
        assert_eq!(h1.tier(), TIER_ZRAM_ARENA);
        assert_eq!(Lz4ZramPool::decode_arena_handle(h1), (9, 0x00AB_CDEF, 3580));

        let h2 = TieredSwapStore::encode_block_slot(0x1234_5678);
        assert_eq!(h2.tier(), TIER_BLOCK_SWAP);
        assert_eq!(TieredSwapStore::decode_block_slot(h2), Some(0x1234_5678));
    }

    #[test]
    fn incompressible_is_distinct_from_swap_full() {
        let _lock = MOCK_TEST_LOCK.lock().unwrap();
        reset_mock(4, None);
        {
            let mut m = MOCK.lock().unwrap();
            fill_incompressible_page(&mut m.pages[0], 0xCAFE_BABE);
            fill_compressible_page(&mut m.pages[1], 1);
            m.pages[2].fill(0x77); // constant fill -> Tier 0
        }

        // Pool with 0 arenas of zram quota: constant page still succeeds (Tier 0),
        // incompressible answers Incompressible, compressible answers SwapFull.
        let store = TieredSwapStore::new(Lz4ZramPool::new(mock_ops(), 2, 0));
        assert_eq!(store.write_page_4k(0), Err(PagerError::Incompressible));
        assert_eq!(store.write_page_4k(1), Err(PagerError::SwapFull));

        let h_const = store.write_page_4k(2).expect("Tier 0 needs zero arenas");
        assert_eq!(h_const.tier(), TIER_INLINE_FILL);
        store.read_page_4k(h_const, 3).expect("Tier 0 loads");
        assert_eq!(MOCK.lock().unwrap().pages[3], [0x77; LZ4_PAGE_SIZE]);
        store.free_swap_slot(h_const);
        assert_eq!(store.stats().stored_pages, 0);
    }

    #[test]
    fn flipped_bit_in_stored_unit_or_crc_returns_corrupt_and_never_writes_dst() {
        let _lock = MOCK_TEST_LOCK.lock().unwrap();
        reset_mock(3, None);
        let original = {
            let mut m = MOCK.lock().unwrap();
            fill_compressible_page(&mut m.pages[0], 42);
            m.pages[1].fill(0xEE); // sentinel that must stay untouched on Corrupt
            m.pages[0]
        };

        let store = TieredSwapStore::new(Lz4ZramPool::new(mock_ops(), 2, 4 * ARENA_BYTES));
        let handle = store.write_page_4k(0).expect("stores in zram");
        assert_eq!(handle.tier(), TIER_ZRAM_ARENA);

        // Clean read succeeds byte-for-byte.
        store.read_page_4k(handle, 2).expect("clean load");
        assert_eq!(MOCK.lock().unwrap().pages[2], original);

        // Flip a bit in the trailing CRC byte inside arena 0.
        let (_, _, comp_len) = Lz4ZramPool::decode_arena_handle(handle);
        MOCK.lock().unwrap().arenas[0].as_mut().unwrap()[comp_len] ^= 0x01;
        assert_eq!(store.read_page_4k(handle, 1), Err(PagerError::Corrupt));
        assert_eq!(
            MOCK.lock().unwrap().pages[1],
            [0xEE; LZ4_PAGE_SIZE],
            "corrupt unit must never overwrite dst frame"
        );

        // Restore CRC, flip a byte in the compressed payload instead -> also Corrupt.
        {
            let mut m = MOCK.lock().unwrap();
            let arena = m.arenas[0].as_mut().unwrap();
            arena[comp_len] ^= 0x01;
            arena[0] ^= 0x80;
        }
        assert_eq!(store.read_page_4k(handle, 1), Err(PagerError::Corrupt));
        assert_eq!(MOCK.lock().unwrap().pages[1], [0xEE; LZ4_PAGE_SIZE]);

        store.free_swap_slot(handle);
        assert_eq!(store.stats().zram_arenas, 0);
        assert_eq!(MOCK.lock().unwrap().live_arenas, 0);
    }

    #[test]
    fn every_arena_returns_when_its_last_slot_is_freed() {
        let _lock = MOCK_TEST_LOCK.lock().unwrap();
        // Enough pages to span multiple arenas in class 0 (512 slots/arena) and class 1+.
        reset_mock(600, None);
        {
            let mut m = MOCK.lock().unwrap();
            for i in 0..600usize {
                fill_compressible_page(&mut m.pages[i], i as u32 + 1);
            }
        }
        let store = TieredSwapStore::new(Lz4ZramPool::new(mock_ops(), 2, 16 * ARENA_BYTES));
        let mut handles = Vec::with_capacity(600);
        for i in 0..600usize {
            handles.push(store.write_page_4k(i).expect("stores"));
        }
        assert!(store.stats().zram_arenas >= 2, "spanned multiple arenas");
        assert_eq!(store.stats().stored_pages, 600);

        for h in handles {
            store.free_swap_slot(h);
        }
        let st = store.stats();
        assert_eq!(st.stored_pages, 0);
        assert_eq!(st.zram_arenas, 0);
        assert_eq!(st.zram_compressed_bytes, 0);
        assert_eq!(MOCK.lock().unwrap().live_arenas, 0, "every arena returned to PageAlloc");
    }

    #[test]
    fn block_device_seam_spills_incompressible_and_discards_empty_superblock() {
        let _lock = MOCK_TEST_LOCK.lock().unwrap();
        reset_mock(32, None);
        {
            let mut m = MOCK.lock().unwrap();
            for i in 0..16usize {
                fill_incompressible_page(&mut m.pages[i], 0x1000 + i as u64);
            }
        }

        static DISK: Mutex<(Vec<[u8; LZ4_PAGE_SIZE]>, Vec<u32>)> = Mutex::new((Vec::new(), Vec::new()));
        {
            let mut d = DISK.lock().unwrap();
            d.0 = vec![[0u8; LZ4_PAGE_SIZE]; 32];
            d.1.clear();
        }

        let dev = BlockSwapDevice {
            ctx: 0,
            capacity_pages: 32,
            write_contiguous_batch: |_, base, pfns| {
                let m = MOCK.lock().unwrap();
                let mut d = DISK.lock().unwrap();
                for (i, &pfn) in pfns.iter().enumerate() {
                    d.0[base as usize + i] = m.pages[pfn];
                }
                Ok(())
            },
            write_single_4k: |_, slot, pfn| {
                let m = MOCK.lock().unwrap();
                let mut d = DISK.lock().unwrap();
                d.0[slot as usize] = m.pages[pfn];
                Ok(())
            },
            read_single_4k: |_, slot, pfn| {
                let d = DISK.lock().unwrap();
                let mut m = MOCK.lock().unwrap();
                m.pages[pfn] = d.0[slot as usize];
                Ok(())
            },
            discard_superblock: |_, sb| {
                DISK.lock().unwrap().1.push(sb);
            },
        };

        let store = TieredSwapStore::new(Lz4ZramPool::new(mock_ops(), 2, 4 * ARENA_BYTES));
        store.attach_block_device(dev).expect("attach once");
        assert_eq!(store.attach_block_device(dev), Err(PagerError::SwapFull));

        // 16-page superblock batch write.
        let pfns: [usize; 16] = core::array::from_fn(|i| i);
        let mut handles = [SwapHandle(0); 16];
        store.write_incompressible_superblock(&pfns, &mut handles).expect("superblock write");
        assert_eq!(store.stats().block_pages, 16);

        // Read every page back and verify byte-for-byte.
        for i in 0..16usize {
            assert_eq!(handles[i].tier(), TIER_BLOCK_SWAP);
            store.read_page_4k(handles[i], 16 + i).expect("block read");
            let m = MOCK.lock().unwrap();
            assert_eq!(m.pages[16 + i], m.pages[i]);
        }

        // Free 15 pages -> no discard yet; free 16th -> discard fires for sb 0!
        for &h in &handles[..15] {
            store.free_swap_slot(h);
        }
        assert!(DISK.lock().unwrap().1.is_empty());
        store.free_swap_slot(handles[15]);
        assert_eq!(DISK.lock().unwrap().1, vec![0u32]);
        assert_eq!(store.stats().block_pages, 0);
    }

    #[test]
    fn zram_bootarg_parse_and_d20_defaults() {
        assert_eq!(parse_zram_bootarg("zram=64M"), Some(64 * MIB));
        assert_eq!(parse_zram_bootarg("quiet zram=512k console=0"), Some(512 * KIB));
        assert_eq!(parse_zram_bootarg("zram=2G"), Some(2 * GIB));
        assert_eq!(parse_zram_bootarg("zram=65536"), Some(65536));
        assert_eq!(parse_zram_bootarg("zram=0"), Some(0));
        assert_eq!(parse_zram_bootarg("xzram=64M"), None);
        assert_eq!(parse_zram_bootarg("zram="), None);
        assert_eq!(parse_zram_bootarg("zram=abcM"), None);
        assert_eq!(parse_zram_bootarg("quiet"), None);

        // D-20 defaults by machine class.
        assert_eq!(default_zram_bytes(256 * MIB), 256 * MIB);
        assert_eq!(default_zram_bytes(4 * GIB), 256 * MIB);
        assert_eq!(default_zram_bytes(4 * GIB + 4096), GIB);
        assert_eq!(default_zram_bytes(32 * GIB), GIB);
        assert_eq!(default_zram_bytes(64 * GIB), 4 * GIB);
    }

    #[test]
    fn partial_superblock_write_failure_rolls_back_already_written_slots() {
        let _guard = MOCK_TEST_LOCK.lock().unwrap();
        reset_mock(32, None);
        {
            let mut m = MOCK.lock().unwrap();
            for p in 0..16usize {
                for (j, b) in m.pages[p].iter_mut().enumerate() {
                    // Non-uniform compressible pattern (~200B compressed) for p < 2,
                    // incompressible pseudo-random noise for p >= 2!
                    if p < 2 {
                        *b = ((p ^ (j >> 5)) & 0xFF) as u8;
                    } else {
                        let mut x = ((p as u64 + 1) << 32) ^ (j as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15);
                        x ^= x >> 30;
                        x = x.wrapping_mul(0xBF58_476D_1CE4_E5B9);
                        x ^= x >> 27;
                        *b = (x & 0xFF) as u8;
                    }
                }
            }
        }
        let disk = crate::swap_blk::RamSwapDisk::new(16);
        let store = TieredSwapStore::new(Lz4ZramPool::new(mock_ops(), 2, 4 * ARENA_BYTES));
        store.attach_authenticated_swap(disk, &[0xAB; 32], 1).unwrap();

        let pfns: [usize; 16] = core::array::from_fn(|i| i);
        let mut handles = [SwapHandle(0); 16];
        assert!(store.write_incompressible_superblock(&pfns, &mut handles).is_err());
        assert_eq!(
            store.stats().stored_pages,
            0,
            "failed superblock write leaked already-written ZRAM slots"
        );
    }
}


