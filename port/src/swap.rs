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
//! - Tier 2 (`TIER_BLOCK_SWAP`): the seam for Phase 13's driver (D-02).  The
//!   device is read out of the lock and called outside it, and nothing
//!   implements it until then: `attach_block_device` is the only way in, and
//!   `#c/swap`'s fd write answers "swap: no block device" while none is.
//!
//! Locks are the kernel's (`IrqSpinLock` at `LockRank::SwapStore`, D-19).  No
//! lock of this module is held across a device call or a page's compression;
//! the per-CPU scratch pool is taken by try-lock in order so a preempted
//! compressor's buffer is never waited on.
//!
//! Safe Rust only (mounted under `#[forbid(unsafe_code)]` in `port/src/lib.rs`).

use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use core::hint::spin_loop;
use core::ops::{Deref, DerefMut};
use core::sync::atomic::{AtomicUsize, Ordering};

use ds::lz4::{LZ4_HASH_ENTRIES, LZ4_PAGE_SIZE, compress_4k, decompress_4k};
use ds::roaring::RoaringBitmap;

use crate::mcslock::{IrqSpinLock, Lock, LockNode};
use crate::smp::LockRank;
use crate::swapindex::{SwapHandle, TIER_BLOCK_SWAP, TIER_INLINE_FILL, TIER_ZRAM_ARENA};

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

/// The block tier's device, as copyable hooks (D-02): attached once by
/// `#c/swap`'s fd write, read out of the lock, called outside it.  No lock of
/// this module is ever held across a device call: a completion may sleep.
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
    /// Pages stored in Tier 2 block swap (0 while no device is attached).
    pub block_pages: usize,
    /// Block tier capacity in 4 KiB pages (0 while no device is attached).
    pub block_capacity_pages: usize,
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

struct BlockSlotAllocator {
    total_pages: u32,
    live_pages: usize,
    free_slots: RoaringBitmap,
    /// Fully free 16-page (64 KiB) super-blocks: O(1) superblock allocation.
    free_superblocks: RoaringBitmap,
}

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
}

/// Top-level two-tier swap backend: Tier 0/1 in RAM now; Tier 2 block-device
/// seam designed now for Phase 13's driver (D-02).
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
                BlockTier { device: None, alloc: None },
            ),
        }
    }

    /// Attach a Tier 2 block device once (`#c/swap` fd write once Phase 13's
    /// block driver lands).  Returns `Err(PagerError::SwapFull)` if one is
    /// already attached.
    pub fn attach_block_device(&self, dev: BlockSwapDevice) -> Result<(), PagerError> {
        let node = LockNode::new();
        let mut tier = self.block_tier.lock(&node);
        if tier.device.is_some() {
            return Err(PagerError::SwapFull);
        }
        tier.alloc = Some(BlockSlotAllocator::new(dev.capacity_pages));
        tier.device = Some(dev);
        Ok(())
    }

    /// Encode a Tier 2 block slot handle.
    #[inline]
    pub const fn encode_block_slot(slot: u32) -> SwapHandle {
        SwapHandle((TIER_BLOCK_SWAP << 62) | (slot as u64))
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

    /// Write a single 4 KiB page: Tier 0/1 (`Lz4ZramPool`) first; on
    /// `Incompressible` or `SwapFull`, spill to Tier 2 if a block device is
    /// attached, otherwise return the Tier 1 error unchanged so the caller can
    /// distinguish an incompressible page from a full zram pool.
    pub fn write_page_4k(&self, src_pfn: usize) -> Result<SwapHandle, PagerError> {
        let zram_err = match self.zram.try_store_4k(src_pfn) {
            Ok(h) => return Ok(h),
            Err(e) => e,
        };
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

    /// Clustered 16-page (64 KiB Super-Block) writeout for incompressible
    /// batch spills to Tier 2.
    pub fn write_incompressible_superblock(
        &self,
        src_pfns: &[usize; 16],
        out_handles: &mut [SwapHandle; 16],
    ) -> Result<(), PagerError> {
        let (dev, maybe_base) = {
            let node = LockNode::new();
            let mut tier = self.block_tier.lock(&node);
            let dev = tier.device.ok_or(PagerError::Incompressible)?;
            let base = tier.alloc.as_mut().and_then(BlockSlotAllocator::alloc_superblock_run);
            (dev, base)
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
            out_handles[i] = self.write_page_4k(pfn)?;
        }
        Ok(())
    }

    /// Reconstruct one 4 KiB page from Tier 0, Tier 1, or Tier 2 into `dst_pfn`.
    pub fn read_page_4k(&self, handle: SwapHandle, dst_pfn: usize) -> Result<(), PagerError> {
        match handle.tier() {
            TIER_INLINE_FILL | TIER_ZRAM_ARENA => self.zram.load_4k(handle, dst_pfn),
            TIER_BLOCK_SWAP => {
                let slot = (handle.0 & 0xFFFF_FFFF) as u32;
                let dev = {
                    let node = LockNode::new();
                    self.block_tier.lock(&node).device.ok_or(PagerError::Device)?
                };
                (dev.read_single_4k)(dev.ctx, slot, dst_pfn)
            }
            _ => Err(PagerError::Corrupt),
        }
    }

    /// Release a swap handle in any tier, issuing a superblock discard outside
    /// locks if the last page of a 64 KiB Tier 2 super-block freed.
    pub fn free_swap_slot(&self, handle: SwapHandle) {
        match handle.tier() {
            TIER_INLINE_FILL | TIER_ZRAM_ARENA => self.zram.free_handle(handle),
            TIER_BLOCK_SWAP => {
                let slot = (handle.0 & 0xFFFF_FFFF) as u32;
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
        let (block_pages, block_capacity_pages) = {
            let node = LockNode::new();
            let tier = self.block_tier.lock(&node);
            match tier.alloc.as_ref() {
                Some(a) => (a.live_pages, a.total_pages as usize),
                None => (0, 0),
            }
        };
        SwapStoreStats {
            stored_pages: inline_fill_pages + zram_pages + block_pages,
            inline_fill_pages,
            zram_pages,
            zram_compressed_bytes,
            zram_arenas,
            zram_max_arenas,
            zram_capacity_pages: zram_max_arenas * (ARENA_BYTES / LZ4_PAGE_SIZE),
            block_pages,
            block_capacity_pages,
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
}


