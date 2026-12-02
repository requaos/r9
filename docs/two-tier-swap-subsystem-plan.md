# **Plan r9: Two-Tier LZ4 Swap Backing Store (ZramPool \+ \#S / \#M Super-Block Overflow)**

**Target Repository:** requaos/r9 (Plan r9 v3.0 Baseline) **Architectural Alignment:** `#![forbid(unsafe_code)]` in `ds/src/lz4.rs` and in every new `port/` module (the kernel's rule is per module, with four named floor modules that may hold `unsafe`: `globalalloc`, `mcslock`, `devip_waker`, `framestore`), arenas of page frames taken from the frame allocator — not the kernel heap, which grows — RoaringBitmap free-slot and discard tracking, and hardware-MMU-only isolation (no software RAM `#PF` encryption).

**Aligned 2026-12-01** with `main` at `503e232` and the owner's decisions of the same day
(`.planning/phases/17-memory-reclaim-eviction-swap-large-pages/17-CONTEXT.md`, D-01 to D-18).
The implementation plan is `17-02-PLAN.md` beside that file; this document is its input.  What
the alignment changed: the kernel's names (`PageAlloc` in `port/src/palloc.rs`, the `pinned`
bitmap, `port::mcslock` under the rank table — there is no `spin` crate); the swap index on
the growing frame-backed table rather than the fixed chained table (D-07's separate index, the
structure plan 17-02 chose); `#c/swap` in place of `sys_swap(fd)` (D-03); the pool as a size,
not 20% of RAM (D-11); a checksum in every unit now and authenticated disk units later
(D-12); the faulting process killed at exhaustion, not the largest (D-13); the block tier,
the file-server tier and the board deferred (D-02, D-04); a kernel pager process, allowed
against "r9 has no kprocs by design" (D-05, D-16); and page-out under a zero-IPI epoch
(D-08).  The listing's defects the alignment mended are named where they were.

## **1\. Why LZ4 \+ Two-Tier SwapBackend Is the Right Fit for r9**

Standardizing Tier 1 frontswap on **LZ4** (with inline zero/constant-fill page elision) ahead of a **64 KiB Super-Block raw block tier (\#S / \#M — with Phase 13's driver, D-02)** hits the optimal reliability, stack-safety, and latency envelope for r9:

| Design Dimension | LZ4 (ds/src/lz4.rs) Advantage in Kernel Space |
| :---- | :---- |
| **Maturity & Code Auditability** | The entire raw 4 KiB LZ4 block encoder \+ bounded decoder fits in **\~170 lines of 100% safe, \#\!\[forbid(unsafe\_code)\] Rust** with zero external dependencies and zero FSE/Huffman state tables. |
| **Page-fault latency** | Decompresses a 4 KiB page at **3.5–5.0 GB/s/core (\~0.8–1.1 µs)**—roughly 3\\times faster than Zstd decode and 25\\text{--}80\\times faster than an NVMe read.  The figure is the decoder's: the encoder is a plain hash-table search that clears its 8 KiB table per page, and its rate is measured on the host in plan 17-02 before anything depends on it. |
| **Tiny Per-CPU Scratch Footprint** | Needs only a **8 KiB hash table (\[u16; 4096\])** a CPU core (vs. 64–220 KiB for Zstd), allocated once before any pressure — a pool of one a CPU and one more, each under its own lock, since the tick can preempt the pager mid-page and the next process on that CPU reclaims too.  Zero kstack pressure; the page-out path allocates nothing. |
| **Zero-I/O CI & Diskless Parity** | The QEMU gates on q35 and virt at \\-smp 2 get working swap in RAM before any disk is attached (D-04); it is started through `#c/swap` (D-03).  A disk partition is attached the same way when Phase 13's block driver exists (D-02). |

### **Two-Tier Backing Store Hierarchy**

`flowchart TD`  
    `Evict["MultiCr3Evictor::drain_quiescent_writeouts(pfn)"] --> ConstCheck{"All 512 u64 words == pattern?"}`  
    `ConstCheck -- "Yes (~80 cycles)" --> Inline["Tier 0: Inline Pattern Handle (tier = 0b11)\n0 bytes RAM, 0 I/O"]`  
    `ConstCheck -- No --> LZ4["Tier 1: LZ4 Compress 4 KiB (per-CPU 8 KiB hash table)"]`  
    `LZ4 --> Ratio{"compressed_len <= 3,584 B\n& Zram under RAM cap?"}`  
    `Ratio -- Yes --> Zram["Pack into Frame-Backed 64 KiB Size-Class Arena (tier = 0b01)\nTracked via RoaringBitmap"]`  
    `Ratio -- "No (Incompressible / Full)" --> HasDisk{"#S or #M Swap Chan Attached?"}`  
    `HasDisk -- No --> Abort["The page stays resident: Incompressible, or SwapFull; a fault that finds nothing to page dies naming the tier (D-13)"]`  
    `HasDisk -- Yes --> Block["Tier 2: Claim Slot(s) in BlockSlotAllocator (tier = 0b10)\n64 KiB Super-Block Coalesced Writeout (#S virtio-blk / NVMe or #M Tstream) — with Phase 13's driver (D-02)"]`

### **Explicit Non-Goals (Rejected Targets)**

> * **Never swap to a userspace Fossil file:** Fossil runs in userspace; if pageout blocks on a Fossil write while Fossil faults on RAM, the kernel deadlocks permanently.  
> * **Never swap to Venti:** Ephemeral anonymous swap has near-zero cross-epoch deduplication and pollutes Venti's Chained-TPHT BLAKE3 score index.  
> * **Never cross the trap-context RPC boundary on a fault** (the kernel's recorded rule, `port/src/devmnt.rs`: "the trap-context pager must never RPC"):** Tier 2B (\#M 9P2000.aead remote swap for diskless nodes), deferred by D-02, would execute strictly over a dedicated kernel P0\_CONTROL ring with pre-pinned TX/RX frames—never reusing a general user Mnt mutex from trap context.

## **2\. Unified 64-Bit SwapHandle Encoding**

SwapIndex maps PageKey \-> SwapHandle (u64) without caring which tier holds the page.  It is a separate cold index (D-07) built on the growing frame-backed table over the Flattened TPHT that every mapping log is on (`ds/src/tpht/growing.rs` over `port/src/framestore.rs`): two frames to start, lock-free reads, doubling at 85%.  The chained table (`ds/src/tpht/chained.rs`) is fixed at construction — 255 nodes a bank, `BanksFull` when they are gone — and a 4 GiB pool whose pages compress to 128 bytes would need 32 million nodes before the first page is stored.  The key is 64 bits and the value one word:  
`SwapHandle (64 bits):`  
`┌───────────┬──────────────────────────────────────────────────────────────────┐`  
`│ bits 63:62│ bits 61:0 (Tier-Specific Payload)                                │`  
`├───────────┼──────────────────────────────────────────────────────────────────┤`  
`│ 0b11 (3)  │ [reserved: 30b | repeated_u32_pattern: 32b]  (0 bytes allocated) │`  
`│ 0b01 (1)  │ [class_idx: 4b | global_slot: 46b | exact_compressed_len: 12b]   │`  
`│ 0b10 (2)  │ [reserved: 30b | block_4k_slot: 32b] (sb_id = slot >> 4)         │`  
`└───────────┴──────────────────────────────────────────────────────────────────┘`

### **Size-Class Binning (\>92% Arena Packing Density)**

Variable-length compressed pages fragment naive slab allocators. Lz4ZramPool partitions frame-backed **64 KiB arenas** (sixteen 4 KiB frames from `PageAlloc` (`port/src/palloc.rs`) — anywhere in RAM, since a pool in RAM needs no contiguity — never the kernel heap) into **10 fixed size classes**; four bytes of every slot are the unit's CRC32C of its page (D-12), so a page compressing past 3,580 bytes spills:  

| Class Index | Slot Bytes | Slots / 64 KiB Arena | Worst-Case Internal Waste |
| :---- | :---- | :---- | :---- |
| 0 | 128 B | 512 | \< 128 B |
| 1 | 256 B | 256 | \< 128 B |
| 2 | 512 B | 128 | \< 256 B |
| 3 | 768 B | 85 | \< 256 B (128 B tail) |
| 4 | 1,024 B | 64 | \< 256 B |
| 5 | 1,536 B | 42 | \< 512 B (1,024 B tail) |
| 6 | 2,048 B | 32 | \< 512 B |
| 7 | 2,560 B | 25 | \< 512 B (1,536 B tail) |
| 8 | 3,072 B | 21 | \< 512 B (1,024 B tail) |
| 9 | 3,584 B | 18 | \< 512 B (1,024 B tail) |

Pages compressing past 3,580 bytes (3,584 less the checksum) save less than 12.5% and bypass Lz4ZramPool to Tier 2 (BlockSwap) — or stay resident until a block device is attached (D-02). When free\_compressed drops an arena's live\_slots count to 0, all 16 frames of that 64 KiB arena are returned immediately to PhysicalFrameManager.

## **3\. Pure-Rust Safe 4 KiB LZ4 Block Codec (ds/src/lz4.rs)**

Because every input is strictly 4,096 bytes (\<= 65,535), the LZ4 hash table stores **u16 byte offsets** (\[u16; 4096\] \= **8 KiB** per CPU core, half the size of standard u32 LZ4 tables), and malformed/corrupted compressed streams return Err(Lz4DecodeError) via checked slice indexing with zero unsafe blocks.  
`// ds/src/lz4.rs`  
`#![no_std]`  
`#![forbid(unsafe_code)]`

`pub const LZ4_PAGE_SIZE: usize = 4096;`  
`pub const LZ4_HASH_LOG: usize = 12;`  
`pub const LZ4_HASH_ENTRIES: usize = 1 << LZ4_HASH_LOG; // 4,096 * u16 = 8 KiB`

`const MIN_MATCH: usize = 4;`  
`const LAST_LITERALS: usize = 5; // LZ4 spec: final 5 bytes are unconditionally literals`  
`const MFLIMIT: usize = 12;      // LZ4 spec: no match search within final 12 bytes`  
`const LZ4_PRIME: u32 = 2_654_435_761;`

`#[derive(Copy, Clone, Debug, PartialEq, Eq)]`  
`pub enum Lz4DecodeError {`  
    `UnexpectedEof,`  
    `OutputOverflow,`  
    `InvalidOffset,`  
    `SizeMismatch,`  
`}`

`#[inline(always)]`  
`fn read_u32_le(buf: &[u8], idx: usize) -> u32 {`  
    `u32::from_le_bytes([buf[idx], buf[idx + 1], buf[idx + 2], buf[idx + 3]])`  
`}`

`#[inline(always)]`  
`fn hash4(val: u32) -> usize {`  
    `((val.wrapping_mul(LZ4_PRIME)) >> (32 - LZ4_HASH_LOG)) as usize`  
`}`

`#[inline(always)]`  
`fn write_len_ext(dst: &mut [u8], mut op: usize, mut rem: usize) -> Option<usize> {`  
    `while rem >= 255 {`  
        `*dst.get_mut(op)? = 255;`  
        `op += 1;`  
        `rem -= 255;`  
    `}`  
    `*dst.get_mut(op)? = rem as u8;`  
    `Some(op + 1)`  
`}`

``/// Compresses a 4,096-byte page into `dst` (up to `dst.len()`, e.g. 3,584 bytes).``  
``/// Returns `Some(compressed_len)` if it fits in `dst`, or `None` if incompressible.``  
`pub fn compress_4k(`  
    `src: &[u8; LZ4_PAGE_SIZE],`  
    `dst: &mut [u8],`  
    `dict: &mut [u16; LZ4_HASH_ENTRIES],`  
`) -> Option<usize> {`  
    `dict.fill(0);`

    `let mut ip: usize = 0;`  
    `let mut anchor: usize = 0;`  
    `let mut op: usize = 0;`  
    `let ip_limit = LZ4_PAGE_SIZE - MFLIMIT;`  
    `let match_limit = LZ4_PAGE_SIZE - LAST_LITERALS;`

    ``// Seed byte 0 and begin scanning at byte 1 so `cand == 0` is a valid match target.``  
    `dict[hash4(read_u32_le(src, 0))] = 0;`  
    `ip += 1;`

    `while ip <= ip_limit {`  
        `let mut step = 1usize;`  
        `let mut search_match_nb = 1usize << 6;`  
        `let mut match_pos: usize;`

        `// 1. Find a 4-byte match via step-accelerated skipping on incompressible runs.`  
        `'find_match: loop {`  
            `let h = hash4(read_u32_le(src, ip));`  
            `let cand = dict[h] as usize;`  
            `dict[h] = ip as u16;`

            `if cand < ip && read_u32_le(src, cand) == read_u32_le(src, ip) {`  
                `match_pos = cand;`  
                `break 'find_match;`  
            `}`

            `ip += step;`  
            `if ip > ip_limit {`  
                `return emit_trailing_literals(src, anchor, dst, op);`  
            `}`  
            `search_match_nb += 1;`  
            `step = search_match_nb >> 6;`  
        `}`

        `// Extend match backward if preceding bytes also match.`  
        `while ip > anchor && match_pos > 0 && src[ip - 1] == src[match_pos - 1] {`  
            `ip -= 1;`  
            `match_pos -= 1;`  
        `}`

        `// 2. Encode literal length + match token.`  
        `let lit_len = ip - anchor;`  
        `let token_idx = op;`  
        `op += 1;`  
        `if op > dst.len() {`  
            `return None;`  
        `}`

        `let mut token = if lit_len >= 15 {`  
            `op = write_len_ext(dst, op, lit_len - 15)?;`  
            `0xF0u8`  
        `} else {`  
            `(lit_len as u8) << 4`  
        `};`

        `// Copy literals.`  
        `let lit_end = op.checked_add(lit_len)?;`  
        `dst.get_mut(op..lit_end)?`  
            `.copy_from_slice(&src[anchor..anchor + lit_len]);`  
        `op = lit_end;`

        ``// 3. Encode 16-bit little-endian match offset (`1..=4095`).``  
        `let offset = (ip - match_pos) as u16;`  
        `let off_bytes = offset.to_le_bytes();`  
        `dst.get_mut(op..op + 2)?.copy_from_slice(&off_bytes);`  
        `op += 2;`

        ``// 4. Count forward match length beyond `MIN_MATCH`.``  
        `ip += MIN_MATCH;`  
        `let mut mp = match_pos + MIN_MATCH;`  
        `let match_start = ip;`  
        `while ip < match_limit && src[ip] == src[mp] {`  
            `ip += 1;`  
            `mp += 1;`  
        `}`  
        `let match_extra = ip - match_start;`

        `if match_extra >= 15 {`  
            `token |= 0x0F;`  
            `op = write_len_ext(dst, op, match_extra - 15)?;`  
        `} else {`  
            `token |= match_extra as u8;`  
        `}`  
        `dst[token_idx] = token;`

        `anchor = ip;`  
        `if ip > ip_limit {`  
            `break;`  
        `}`

        `// Seed recent positions before resuming match search.`  
        `dict[hash4(read_u32_le(src, ip - 2))] = (ip - 2) as u16;`  
        `let h = hash4(read_u32_le(src, ip));`  
        `dict[h] = ip as u16;`  
        `ip += 1;`  
    `}`

    `emit_trailing_literals(src, anchor, dst, op)`  
`}`

`#[inline]`  
`fn emit_trailing_literals(`  
    `src: &[u8; LZ4_PAGE_SIZE],`  
    `anchor: usize,`  
    `dst: &mut [u8],`  
    `mut op: usize,`  
`) -> Option<usize> {`  
    `let lit_len = LZ4_PAGE_SIZE - anchor;`  
    `let token_idx = op;`  
    `op += 1;`  
    `if op > dst.len() {`  
        `return None;`  
    `}`

    `if lit_len >= 15 {`  
        `dst[token_idx] = 0xF0;`  
        `op = write_len_ext(dst, op, lit_len - 15)?;`  
    `} else {`  
        `dst[token_idx] = (lit_len as u8) << 4;`  
    `}`

    `let lit_end = op.checked_add(lit_len)?;`  
    `dst.get_mut(op..lit_end)?.copy_from_slice(&src[anchor..]);`  
    `Some(lit_end)`  
`}`

``/// Decompresses an LZ4 raw block into `dst`, requiring exact 4,096-byte reconstruction.``  
`pub fn decompress_4k(src: &[u8], dst: &mut [u8; LZ4_PAGE_SIZE]) -> Result<(), Lz4DecodeError> {`  
    `let mut ip = 0usize;`  
    `let mut op = 0usize;`

    `while ip < src.len() {`  
        `let token = src[ip];`  
        `ip += 1;`

        `// 1. Decode literal length and copy literals.`  
        `let mut lit_len = (token >> 4) as usize;`  
        `if lit_len == 15 {`  
            `loop {`  
                `let s = *src.get(ip).ok_or(Lz4DecodeError::UnexpectedEof)? as usize;`  
                `ip += 1;`  
                `lit_len = lit_len`  
                    `.checked_add(s)`  
                    `.ok_or(Lz4DecodeError::OutputOverflow)?;`  
                `if s != 255 {`  
                    `break;`  
                `}`  
            `}`  
        `}`

        `let src_lit_end = ip`  
            `.checked_add(lit_len)`  
            `.ok_or(Lz4DecodeError::UnexpectedEof)?;`  
        `let dst_lit_end = op`  
            `.checked_add(lit_len)`  
            `.ok_or(Lz4DecodeError::OutputOverflow)?;`  
        `let lit_slice = src`  
            `.get(ip..src_lit_end)`  
            `.ok_or(Lz4DecodeError::UnexpectedEof)?;`  
        `dst.get_mut(op..dst_lit_end)`  
            `.ok_or(Lz4DecodeError::OutputOverflow)?`  
            `.copy_from_slice(lit_slice);`  
        `ip = src_lit_end;`  
        `op = dst_lit_end;`

        `// End of block occurs strictly right after the final literal run.`  
        `if ip == src.len() {`  
            `break;`  
        `}`

        `// 2. Decode 16-bit match offset.`  
        `let off_lo = *src.get(ip).ok_or(Lz4DecodeError::UnexpectedEof)? as usize;`  
        `let off_hi = *src.get(ip + 1).ok_or(Lz4DecodeError::UnexpectedEof)? as usize;`  
        `ip += 2;`  
        `let offset = off_lo | (off_hi << 8);`  
        `if offset == 0 || offset > op {`  
            `return Err(Lz4DecodeError::InvalidOffset);`  
        `}`

        `// 3. Decode match length.`  
        `let mut match_len = ((token & 0x0F) as usize) + MIN_MATCH;`  
        `if (token & 0x0F) == 15 {`  
            `loop {`  
                `let s = *src.get(ip).ok_or(Lz4DecodeError::UnexpectedEof)? as usize;`  
                `ip += 1;`  
                `match_len = match_len`  
                    `.checked_add(s)`  
                    `.ok_or(Lz4DecodeError::OutputOverflow)?;`  
                `if s != 255 {`  
                    `break;`  
                `}`  
            `}`  
        `}`

        `let match_end = op`  
            `.checked_add(match_len)`  
            `.ok_or(Lz4DecodeError::OutputOverflow)?;`  
        `if match_end > LZ4_PAGE_SIZE {`  
            `return Err(Lz4DecodeError::OutputOverflow);`  
        `}`

        ``// Fast non-overlapping `copy_within` when `offset >= match_len`, else byte-wise RLE overlap.``  
        `let match_src = op - offset;`  
        `if offset >= match_len {`  
            `dst.copy_within(match_src..match_src + match_len, op);`  
            `op = match_end;`  
        `} else {`  
            `for i in 0..match_len {`  
                `dst[op + i] = dst[match_src + i];`  
            `}`  
            `op = match_end;`  
        `}`  
    `}`

    `if op == LZ4_PAGE_SIZE {`  
        `Ok(())`  
    `} else {`  
        `Err(Lz4DecodeError::SizeMismatch)`  
    `}`  
`}`

## **4\. Frame-Backed Lz4ZramPool & Two-Tier TieredSwapStore (port/src/swap.rs)**

port/src/swap.rs implements Tier 0/1 (Lz4ZramPool) under `#![forbid(unsafe_code)]`, and Tier 2's seam — the BlockSwapDevice hooks, 64 KiB write-behind batching and RoaringBitmap discard tracking — which answers "no block device" until Phase 13's driver (D-02).  Locks are the kernel's (`port::mcslock`, placed in the rank table by the owner's word: proposed `SwapStore` 55, `SwapIndex` 56, `PageOut` 57, plan 17-02 section H); there is no `spin` crate.  
`// port/src/swap.rs`  
`#![no_std]`  
`#![forbid(unsafe_code)]`

`extern crate alloc;`

`use alloc::boxed::Box;`  
`use alloc::vec::Vec;`  
`use alloc::collections::VecDeque;`  
`use ds::lz4::{compress_4k, decompress_4k, LZ4_HASH_ENTRIES, LZ4_PAGE_SIZE};`  
`use ds::roaring::RoaringBitmap;`  
`// r9: every Mutex below is a port::mcslock::Lock, with a LockNode a call and a rank the`
`// owner places.  No lock of this module is held across a device call or a page's compression.`

`use crate::pageout::{PagerError, SwapHandle};`

`pub const ZRAM_MAX_COMPRESSED_BYTES: usize = 3580; // 3,584 less the 4-byte CRC32C (D-12):`  
`                                               // spill past 87.5% of 4 KiB`  
`pub const ARENA_BYTES: usize = 65536;              // 16 * 4 KiB frame-backed arena`  
`pub const PAGES_PER_SUPERBLOCK: u32 = 16;          // 16 * 4 KiB = 64 KiB flash Super-Block`

`const TIER_ZRAM_ARENA: u64  = 1;`  
`const TIER_BLOCK_SWAP: u64  = 2;`  
`const TIER_INLINE_FILL: u64 = 3;`

`const SIZE_CLASSES: [usize; 10] = [128, 256, 512, 768, 1024, 1536, 2048, 2560, 3072, 3584];`

`/// Pre-pinned per-CPU LZ4 scratchpad (8 KiB hash table + two 4 KiB page staging buffers = 16 KiB).`  
``/// Allocated once before any pressure — zero `kstack` usage, and zero runtime heap allocs on the page-out path.``  
`pub struct Lz4CoreScratch {`  
    `pub dict: [u16; LZ4_HASH_ENTRIES],`  
    `pub src_stage: [u8; LZ4_PAGE_SIZE],`  
    `pub dst_stage: [u8; LZ4_PAGE_SIZE],`  
`}`

`impl Lz4CoreScratch {`  
    `pub fn new_zeroed() -> Box<Self> {`  
        `Box::new(Self {`  
            `dict: [0u16; LZ4_HASH_ENTRIES],`  
            `src_stage: [0u8; LZ4_PAGE_SIZE],`  
            `dst_stage: [0u8; LZ4_PAGE_SIZE],`  
        `})`  
    `}`  
`}`

``/// Narrow architecture seam over the kernel's alias of a frame (the direct map, the``  
``/// KZERO window) and `PageAlloc` (`port/src/palloc.rs`).``  
`pub trait ZramFrameOps: Send + Sync {`  
    `fn current_core_id(&self) -> usize;`  
    `fn read_phys_page(&self, src_pfn: usize, dst: &mut [u8; LZ4_PAGE_SIZE]);`  
    `fn write_phys_page(&self, dst_pfn: usize, src: &[u8; LZ4_PAGE_SIZE]);`

    ``/// Takes an arena's sixteen 4 KiB frames from `PageAlloc` — anywhere in RAM: a pool``  
    ``/// in RAM needs no contiguity (the first listing asked for contiguous frames).``  
    `fn alloc_arena_64k(&self) -> Option<usize>;`  
    `fn free_arena_64k(&self, arena_token: usize);`  
    `fn write_arena_slice(&self, arena_token: usize, offset: usize, src: &[u8]);`  
    `fn read_arena_slice(&self, arena_token: usize, offset: usize, dst: &mut [u8]);`  
`}`

``/// The block tier's device, as copyable hooks — r9's idiom (the pipe's `PipeHooks`):``  
``/// attached once by `#c/swap`'s fd write, read out of the lock, called outside it.``  
``/// No lock of this module is ever held across a device call: a completion may sleep``  
``/// (the first listing ran its reads and writes holding `block_tier`).  Nothing``  
``/// implements it until Phase 13's driver (D-02).``  
`#[derive(Clone, Copy)]`  
`pub struct BlockSwapDevice {`  
    `pub ctx: usize,`  
    `pub capacity_pages: u32,`  
    ``/// Writes up to 16 contiguous 4 KiB slots (one 64 KiB Super-Block) in one DMA.``  
    `pub write_contiguous_batch: fn(ctx: usize, base_slot: u32, src_pfns: &[usize]) -> Result<(), PagerError>,`  
    `pub write_single_4k: fn(ctx: usize, slot: u32, src_pfn: usize) -> Result<(), PagerError>,`  
    `pub read_single_4k: fn(ctx: usize, slot: u32, dst_pfn: usize) -> Result<(), PagerError>,`  
    ``/// Issues `VIRTIO_BLK_T_DISCARD` or NVMe DSM `Deallocate` for an emptied Super-Block.``  
    `pub discard_superblock: fn(ctx: usize, superblock_idx: u32),`  
`}`  

`struct ArenaDesc {`  
    `arena_token: usize,`  
    `live_slots: u16,`  
`}`

`struct SizeClassPool {`  
    `slot_bytes: usize,`  
    `slots_per_arena: u32,`  
    `arenas: Vec<Option<ArenaDesc>>,`  
    `free_arena_idx: VecDeque<u32>,`  
    `free_slots: RoaringBitmap,`  
`}`

`impl SizeClassPool {`  
    `fn new(slot_bytes: usize) -> Self {`  
        `Self {`  
            `slot_bytes,`  
            `slots_per_arena: (ARENA_BYTES / slot_bytes) as u32,`  
            `arenas: Vec::new(),`  
            `free_slots: RoaringBitmap::new(),`  
            `free_arena_idx: VecDeque::new(),`  
        `}`  
    `}`

    `#[inline]`  
    `fn select_class(compressed_len: usize) -> Option<usize> {`  
        `SIZE_CLASSES.iter().position(|&c| compressed_len <= c)`  
    `}`  
`}`

`struct ArenaQuota {`  
    `allocated_arenas: usize,`  
    `max_arenas: usize,`  
`}`

`/// Tier 0 (inline fill) + Tier 1 (frame-backed LZ4 size-class arenas).`  
`pub struct Lz4ZramPool<O: ZramFrameOps> {`  
    `ops: O,`  
    `per_cpu_scratch: Box<[Mutex<Box<Lz4CoreScratch>>]>,`  
    `classes: [Mutex<SizeClassPool>; 10],`  
    `quota: Mutex<ArenaQuota>,`  
`}`

`impl<O: ZramFrameOps> Lz4ZramPool<O> {`  
    `pub fn new(ops: O, num_cores: usize, max_ram_bytes: usize) -> Self {`  
        `let cores = num_cores.max(1);`  
        `let mut scratch = Vec::with_capacity(cores);`  
        `for _ in 0..cores {`  
            `scratch.push(Mutex::new(Lz4CoreScratch::new_zeroed()));`  
        `}`  
        `Self {`  
            `ops,`  
            `per_cpu_scratch: scratch.into_boxed_slice(),`  
            `classes: core::array::from_fn(|i| Mutex::new(SizeClassPool::new(SIZE_CLASSES[i]))),`  
            `quota: Mutex::new(ArenaQuota {`  
                `allocated_arenas: 0,`  
                `max_arenas: max_ram_bytes / ARENA_BYTES,`  
            `}),`  
        `}`  
    `}`

    `#[inline]`  
    `fn detect_repeated_u32(page: &[u8; LZ4_PAGE_SIZE]) -> Option<u32> {`  
        `let first = u32::from_le_bytes([page[0], page[1], page[2], page[3]]);`  
        `let pattern64 = (u64::from(first) << 32) | u64::from(first);`  
        `for chunk in page.chunks_exact(8) {`  
            `let word = u64::from_le_bytes([`  
                `chunk[0], chunk[1], chunk[2], chunk[3],`  
                `chunk[4], chunk[5], chunk[6], chunk[7],`  
            `]);`  
            `if word != pattern64 {`  
                `return None;`  
            `}`  
        `}`  
        `Some(first)`  
    `}`

    `#[inline(always)]`  
    `fn encode_arena_handle(class_idx: usize, global_slot: u32, exact_len: usize) -> SwapHandle {`  
        `SwapHandle(`  
            `(TIER_ZRAM_ARENA << 62)`  
                `| (((class_idx as u64) & 0x0F) << 58)`  
                `| (u64::from(global_slot) << 12)`  
                `| ((exact_len as u64) & 0x0FFF),`  
        `)`  
    `}`

    `#[inline(always)]`  
    `fn decode_arena_handle(handle: SwapHandle) -> (usize, u32, usize) {`  
        `let class_idx = ((handle.0 >> 58) & 0x0F) as usize;`  
        `let global_slot = ((handle.0 >> 12) & 0xFFFF_FFFF) as u32;`  
        `let exact_len = (handle.0 & 0x0FFF) as usize;`  
        `(class_idx, global_slot, exact_len)`  
    `}`

    `fn alloc_slot(&self, class_idx: usize) -> Result<(usize, usize, u32), PagerError> {`  
        `let mut cls = self.classes[class_idx].lock();`

        `if let Some(global_slot) = cls.free_slots.min() {`  
            `cls.free_slots.remove(global_slot);`  
            `let arena_idx = (global_slot / cls.slots_per_arena) as usize;`  
            `let local_slot = (global_slot % cls.slots_per_arena) as usize;`  
            `let desc = cls.arenas[arena_idx]`  
                `.as_mut()`  
                `.ok_or(PagerError::SwapFull)?;`  
            `desc.live_slots += 1;`  
            `return Ok((desc.arena_token, local_slot * cls.slot_bytes, global_slot));`  
        `}`

        `{`  
            `let mut q = self.quota.lock();`  
            `if q.allocated_arenas >= q.max_arenas {`  
                `return Err(PagerError::SwapFull);`  
            `}`  
            `q.allocated_arenas += 1;`  
        `}`

        `let Some(arena_token) = self.ops.alloc_arena_64k() else {`  
            `self.quota.lock().allocated_arenas -= 1;`  
            `return Err(PagerError::SwapFull);`  
        `};`

        ``// A hole left by a reclaimed arena, in constant time (the first listing scanned``  
        ``// the arena vector under the class lock).``  
        `let arena_idx = match cls.free_arena_idx.pop_front() {`  
            `Some(i) => i as usize,`  
            `None => {`  
                `cls.arenas.push(None);`  
                `cls.arenas.len() - 1`  
            `}`  
        `};`  

        `let base_slot = (arena_idx as u32) * cls.slots_per_arena;`  
        `if cls.slots_per_arena > 1 {`  
            `cls.free_slots`  
                `.insert_range((base_slot + 1)..=(base_slot + cls.slots_per_arena - 1));`  
        `}`  
        `cls.arenas[arena_idx] = Some(ArenaDesc {`  
            `arena_token,`  
            `live_slots: 1,`  
        `});`  
        `Ok((arena_token, 0, base_slot))`  
    `}`

    `pub fn try_store_4k(&self, src_pfn: usize) -> Result<SwapHandle, PagerError> {`  
        `let core = self.ops.current_core_id() % self.per_cpu_scratch.len();`  
        `let mut scratch = self.per_cpu_scratch[core].lock();`  
        `let Lz4CoreScratch {`  
            `dict,`  
            `src_stage,`  
            `dst_stage,`  
        `} = &mut *scratch;`

        `self.ops.read_phys_page(src_pfn, src_stage);`

        `// Tier 0: Zero / constant-pattern page -> 0 bytes allocated!`  
        `if let Some(pattern) = Self::detect_repeated_u32(src_stage) {`  
            `return Ok(SwapHandle((TIER_INLINE_FILL << 62) | u64::from(pattern)));`  
        `}`

        ``// Tier 1: Raw 4 KiB LZ4 bounded to `ZRAM_MAX_COMPRESSED_BYTES` (3,580 B).  A page``  
        ``// past the bound is incompressible, which the caller spills; only a full pool is``  
        ``// SwapFull (the first listing answered SwapFull for both).``  
        `let comp_len = compress_4k(src_stage, &mut dst_stage[..ZRAM_MAX_COMPRESSED_BYTES], dict)`  
            `.ok_or(PagerError::Incompressible)?;`  
        ``// The unit's checksum is the CRC32C of the page, riding in the slot (D-12).``  
        `let crc = crc32c(src_stage);`  
        `dst_stage[comp_len..comp_len + 4].copy_from_slice(&crc.to_le_bytes());`  

        `let class_idx = SizeClassPool::select_class(comp_len + 4).ok_or(PagerError::Incompressible)?;`  
        `let (arena_token, byte_off, global_slot) = self.alloc_slot(class_idx)?;`

        `self.ops`  
            `.write_arena_slice(arena_token, byte_off, &dst_stage[..comp_len + 4]);`  
        `Ok(Self::encode_arena_handle(class_idx, global_slot, comp_len))`  
    `}`

    `pub fn load_4k(&self, handle: SwapHandle, dst_pfn: usize) -> Result<(), PagerError> {`  
        `let tier = handle.0 >> 62;`  
        `let core = self.ops.current_core_id() % self.per_cpu_scratch.len();`  
        `let mut scratch = self.per_cpu_scratch[core].lock();`  
        `let Lz4CoreScratch {`  
            `src_stage,`  
            `dst_stage,`  
            `..`  
        `} = &mut *scratch;`

        `if tier == TIER_INLINE_FILL {`  
            `let pat = (handle.0 as u32).to_le_bytes();`  
            `for chunk in dst_stage.chunks_exact_mut(4) {`  
                `chunk.copy_from_slice(&pat);`  
            `}`  
            `self.ops.write_phys_page(dst_pfn, dst_stage);`  
            `return Ok(());`  
        `}`

        `let (class_idx, global_slot, exact_len) = Self::decode_arena_handle(handle);`  
        `if class_idx >= SIZE_CLASSES.len() || exact_len > SIZE_CLASSES[class_idx] {`  
            `return Err(PagerError::SwapFull);`  
        `}`

        `let (arena_token, byte_off) = {`  
            `let cls = self.classes[class_idx].lock();`  
            `let arena_idx = (global_slot / cls.slots_per_arena) as usize;`  
            `let local_slot = (global_slot % cls.slots_per_arena) as usize;`  
            `let desc = cls`  
                `.arenas`  
                `.get(arena_idx)`  
                `.and_then(Option::as_ref)`  
                `.ok_or(PagerError::SwapFull)?;`  
            `(desc.arena_token, local_slot * cls.slot_bytes)`  
        `};`

        `self.ops`  
            `.read_arena_slice(arena_token, byte_off, &mut src_stage[..exact_len + 4]);`  
        `let (unit, crc) = src_stage.split_at(exact_len);`  
        `decompress_4k(unit, dst_stage).map_err(|_| PagerError::Corrupt)?;`  
        `if u32::from_le_bytes([crc[0], crc[1], crc[2], crc[3]]) != crc32c(dst_stage) {`  
            `return Err(PagerError::Corrupt); // never mapped into a process`  
        `}`  
        `self.ops.write_phys_page(dst_pfn, dst_stage);`  
        `Ok(())`  
    `}`

    `pub fn free_handle(&self, handle: SwapHandle) {`  
        `if (handle.0 >> 62) != TIER_ZRAM_ARENA {`  
            `return;`  
        `}`  
        `let (class_idx, global_slot, _) = Self::decode_arena_handle(handle);`  
        `if class_idx >= SIZE_CLASSES.len() {`  
            `return;`  
        `}`

        `let mut reclaim_arena = None;`  
        `{`  
            `let mut cls = self.classes[class_idx].lock();`  
            `let arena_idx = (global_slot / cls.slots_per_arena) as usize;`  
            `if let Some(Some(desc)) = cls.arenas.get_mut(arena_idx) {`  
                `if cls.free_slots.insert(global_slot) {`  
                    `desc.live_slots = desc.live_slots.saturating_sub(1);`  
                    `if desc.live_slots == 0 {`  
                        `let base = (arena_idx as u32) * cls.slots_per_arena;`  
                        `cls.free_slots`  
                            `.remove_range(base..=(base + cls.slots_per_arena - 1));`  
                        `reclaim_arena = cls.arenas[arena_idx].take().map(|d| d.arena_token);`  
                        `cls.free_arena_idx.push_back(arena_idx as u32);`  
                    `}`  
                `}`  
            `}`  
        `}`

        `if let Some(token) = reclaim_arena {`  
            `self.ops.free_arena_64k(token);`  
            `let mut q = self.quota.lock();`  
            `q.allocated_arenas = q.allocated_arenas.saturating_sub(1);`  
        `}`  
    `}`  
`}`

`struct BlockSlotAllocator {`  
    `total_pages: u32,`  
    `next_sb_cursor: u32,`  
    `free_slots: RoaringBitmap,`  
    ``/// Every superblock whose sixteen slots are all free: a run is one lookup, not a scan``  
    ``/// (the first listing scanned them all with `range_cardinality`, O(n log n) once the``  
    ``/// disk fragments).``  
    `free_superblocks: RoaringBitmap,`  
`}`  
  
`impl BlockSlotAllocator {`  
    `fn new(total_pages: u32) -> Self {`  
        `let aligned = total_pages & !(PAGES_PER_SUPERBLOCK - 1);`  
        `let mut free_slots = RoaringBitmap::new();`  
        `let mut free_superblocks = RoaringBitmap::new();`  
        `if aligned > 0 {`  
            `free_slots.insert_range(0..=(aligned - 1));`  
            `free_superblocks.insert_range(0..(aligned / PAGES_PER_SUPERBLOCK));`  
        `}`  
        `Self {`  
            `total_pages: aligned,`  
            `next_sb_cursor: 0,`  
            `free_slots,`  
            `free_superblocks,`  
        `}`  
    `}`  
  
    ``/// A full aligned 16-page (64 KiB) Super-Block run for flash write coalescing, in``  
    ``/// constant time: the set of fully free superblocks is kept as pages are freed.``  
    `fn alloc_superblock_run(&mut self) -> Option<u32> {`  
        `let sb_idx = self.free_superblocks.min()?;`  
        `let base = sb_idx * PAGES_PER_SUPERBLOCK;`  
        `self.free_slots.remove_range(base..base + PAGES_PER_SUPERBLOCK);`  
        `self.free_superblocks.remove(sb_idx);`  
        `Some(base)`  
    `}`  
  
    `fn alloc_single(&mut self) -> Option<u32> {`  
        `let slot = self.free_slots.min()?;`  
        `self.free_slots.remove(slot);`  
        `Some(slot)`  
    `}`  
  
    ``/// Returns `Some(superblock_idx)` when all 16 pages in the 64 KiB Super-Block become free.``  
    `fn free_single(&mut self, slot: u32) -> Option<u32> {`  
        `if slot >= self.total_pages || !self.free_slots.insert(slot) {`  
            `return None;`  
        `}`  
        `let base = slot & !(PAGES_PER_SUPERBLOCK - 1);`  
        `let end = base + (PAGES_PER_SUPERBLOCK - 1);`  
        `if self.free_slots.range_cardinality(base..=end) == u64::from(PAGES_PER_SUPERBLOCK) {`  
            `self.free_superblocks.insert(base / PAGES_PER_SUPERBLOCK);`  
            `Some(base / PAGES_PER_SUPERBLOCK)`  
        `} else {`  
            `None`  
        `}`  
    `}`  
`}`  
  
``/// Top-level two-tier swap backend: Tier 0/1 in RAM now; Tier 2's seam designed now (D-02).``  
`pub struct TieredSwapStore<O: ZramFrameOps> {`  
    `zram: Lz4ZramPool<O>,`  
    `block_dev: Lock<Option<BlockSwapDevice>>,`  
    `block_slots: Lock<Option<BlockSlotAllocator>>,`  
`}`  
  
`impl<O: ZramFrameOps> TieredSwapStore<O> {`  
    `pub fn new(zram: Lz4ZramPool<O>) -> Self {`  
        `Self {`  
            `zram,`  
            `block_dev: Lock::new("swap-dev", None),`  
            `block_slots: Lock::new("swap-slots", None),`  
        `}`  
    `}`  
  
    ``/// `#c/swap`'s fd write, once a raw #S partition or a dedicated #M ring can be named;``  
    ``/// until then the write answers "swap: no block device" (D-02, D-03).``  
    `pub fn attach_block_device(&self, dev: BlockSwapDevice) -> Result<(), PagerError> {`  
        `let mut guard = self.block_dev.lock();`  
        `if guard.is_some() {`  
            `return Err(PagerError::SwapFull);`  
        `}`  
        `*self.block_slots.lock() = Some(BlockSlotAllocator::new(dev.capacity_pages));`  
        `*guard = Some(dev);`  
        `Ok(())`  
    `}`  
  
    ``#[inline(always)]``  
    `fn encode_block_slot(slot: u32) -> SwapHandle {`  
        `SwapHandle((TIER_BLOCK_SWAP << 62) | u64::from(slot))`  
    `}`  
  
    ``/// The attached device, copied out under the lock and called outside it.``  
    `fn device(&self) -> Result<BlockSwapDevice, PagerError> {`  
        `self.block_dev.lock().as_ref().copied().ok_or(PagerError::SwapFull)`  
    `}`  
  
    ``/// Single-frame writeout: Tiers 0/1 (`Lz4ZramPool`) first; an incompressible page spills``  
    ``/// to Tier 2 (`#S` / `#M`), and with no device attached it stays resident — the caller``  
    ``/// maps it back; a fault dies naming the tier only when nothing can be paged (D-13).``  
    `pub fn write_page_4k(&self, src_pfn: usize) -> Result<SwapHandle, PagerError> {`  
        `match self.zram.try_store_4k(src_pfn) {`  
            `Ok(h) => return Ok(h),`  
            `Err(PagerError::Incompressible) => {}`  
            `Err(e) => return Err(e),`  
        `}`  
        `let dev = self.device()?;`  
        `let slot = {`  
            `let mut guard = self.block_slots.lock();`  
            `guard.as_mut().ok_or(PagerError::SwapFull)?.alloc_single().ok_or(PagerError::SwapFull)?`  
        `};`  
        `if let Err(e) = (dev.write_single_4k)(dev.ctx, slot, src_pfn) {`  
            `if let Some(alloc) = self.block_slots.lock().as_mut() {`  
                `let _ = alloc.free_single(slot);`  
            `}`  
            `return Err(e);`  
        `}`  
        `Ok(Self::encode_block_slot(slot))`  
    `}`  
  
    ``/// Clustered 16-page (64 KiB Super-Block) writeout for incompressible batch spills.``  
    `pub fn write_incompressible_superblock(`  
        `&self,`  
        `src_pfns: &[usize; 16],`  
        `out_handles: &mut [SwapHandle; 16],`  
    `) -> Result<(), PagerError> {`  
        `let dev = self.device()?;`  
        `let maybe_base = {`  
            `let mut guard = self.block_slots.lock();`  
            `guard.as_mut().ok_or(PagerError::SwapFull)?.alloc_superblock_run()`  
        `};`  
        `if let Some(base_slot) = maybe_base {`  
            `if let Err(e) = (dev.write_contiguous_batch)(dev.ctx, base_slot, src_pfns) {`  
                `if let Some(alloc) = self.block_slots.lock().as_mut() {`  
                    `for i in 0..PAGES_PER_SUPERBLOCK {`  
                        `let _ = alloc.free_single(base_slot + i);`  
                    `}`  
                `}`  
                `return Err(e);`  
            `}`  
            `for i in 0..16 {`  
                `out_handles[i] = Self::encode_block_slot(base_slot + (i as u32));`  
            `}`  
            `return Ok(());`  
        `}`  
        `// Fragmented: written individually.`  
        `for i in 0..16 {`  
            `out_handles[i] = self.write_page_4k(src_pfns[i])?;`  
        `}`  
        `Ok(())`  
    `}`  
  
    ``/// Single-page 4 KiB fault-in (zero read-ahead amplification): the handle read under no lock.``  
    `pub fn read_page_4k(&self, handle: SwapHandle, dst_pfn: usize) -> Result<(), PagerError> {`  
        `match handle.0 >> 62 {`  
            `TIER_INLINE_FILL | TIER_ZRAM_ARENA => self.zram.load_4k(handle, dst_pfn),`  
            `TIER_BLOCK_SWAP => {`  
                `let slot = (handle.0 & 0xFFFF_FFFF) as u32;`  
                `let dev = self.device()?;`  
                `(dev.read_single_4k)(dev.ctx, slot, dst_pfn)`  
            `}`  
            `_ => Err(PagerError::SwapFull),`  
        `}`  
    `}`  
  
    `pub fn free_swap_slot(&self, handle: SwapHandle) {`  
        `match handle.0 >> 62 {`  
            `TIER_INLINE_FILL => {}`  
            `TIER_ZRAM_ARENA => self.zram.free_handle(handle),`  
            `TIER_BLOCK_SWAP => {`  
                `let slot = (handle.0 & 0xFFFF_FFFF) as u32;`  
                `let dev = self.device();`  
                `let sb = self.block_slots.lock().as_mut().and_then(|alloc| alloc.free_single(slot));`  
                `if let (Ok(dev), Some(sb_idx)) = (dev, sb) {`  
                    `(dev.discard_superblock)(dev.ctx, sb_idx);`  
                `}`  
            `}`  
            `_ => {}`  
        `}`  
    `}`  
`}`  

## **5\. The `#c/swap` Binding & Its Rules**

The donor's interface is `#c/swap` (Harvey's `port/devcons.c`: a status block to read, whose swap line is in pages; a write of `start` kicks the pager; a write of a decimal fd attaches the swap channel, hostowner only), and r9 takes it as it is (D-03): no `swap(2)`, and the syscall list stays closed.  A boot token `zram=<size>` sizes the compressed pool, with defaults by machine class (D-11).  The first two rules apply when Tier 2 is bound:  

> 1. **Direct Device Validation (\#S or Dedicated \#M Only):** On the fd write, inspect the channel through `port/src/namec.rs` / `dat.rs`. Accept only a raw \#S partition channel or a dedicated \#M swap ring channel; reject union directories, pipes (\#\|), and userspace-mounted file trees with the error string "swap: backing channel must be raw \#S or dedicated \#M ring".  Until Phase 13's driver exists the write answers "swap: no block device" (D-02).  
> 2. **Pre-Pinned Emergency Descriptor Ring:** At attach\_block\_device time, pre-allocate 32 virtio-blk request headers / status bytes (1 physical frame) and mark its PFN in the `pinned` bitmap (the kernel's `pinned` pool, `port/src/palloc.rs`). BlockSwapDevice::write\_contiguous\_batch and read\_single\_4k pull strictly from this pre-pinned ring so pageout performs **zero** heap or frame allocations under OOM pressure.  
> 3. **The pool is a size, not a share of RAM (D-11):** a boot token `zram=<size>`, with defaults by machine class — up to 4 GiB of RAM 256 MiB, up to 32 GiB 1 GiB, above 4 GiB — as the clean pool's High-Water target is a size on a large machine.  A 20% share is not taken: 20 GiB on a 100 GiB machine, held for one purpose.  
> 4. **A checksum in every unit now; authenticated disk later (D-12):** every compressed unit carries a CRC32C of its page, in RAM and on disk, and a unit that fails it is never mapped.  The XOR-stream scrub is not taken.  ChaCha20-Poly1305 per unit on \#S waits, by the owner's word, "until after we get the in-memory stuff done, finalize the rust std lib for r9 and get factotum written in Rust" — the key source.  
> 5. **Who pages, and how a frame is freed (D-05, D-08, D-09):** the pager is a kernel process — the recorded decision that reverses "r9 has no kprocs by design" — background, with the fault path falling back on its own process's pages first; a frame a pager clears waits in a quarantine until every CPU has passed the epoch (each CPU acknowledges at its table reload or its tick), while an explicit unmap keeps the eager shootdown; a fault may sleep on a local device's completion, never on an RPC.  
> 6. **At exhaustion, the faulting process (D-13):** the donor kills the largest (`killbig`); r9 ends the process whose fault found nothing to page, with the tier named.  

## **6\. Phased Rollout & CI Gate Plan**

> The implementation is three plans of Phase 17
> (`.planning/phases/17-memory-reclaim-eviction-swap-large-pages/`, D-15): 17-01 the clock
> sweep in the page cache first, 17-02 swap at 4 KiB, 17-03 the 2 MiB block class.  What
> follows maps this document onto them.

> 1. **Step 1 — Safe 4 KiB LZ4 Codec (ds/src/lz4.rs): plan 17-02, task 4.**
>   * `#![forbid(unsafe_code)]`: a new module in ds/ that holds no unsafe.
>   * *Gate (cargo test \-p ds):* Property-test 10,000 synthetic 4 KiB pages (all-zeros, RLE
>     runs, sparse structs, ELF/a.out text slices, CSPRNG incompressible noise, and corrupted
>     byte fuzzing) verifying bit\-exact round\-trips and panic\-free Err(Lz4DecodeError)
>     rejection on truncated/forged inputs; and, if the host has an LZ4 block decoder, its
>     output decoded by it.  The codec's compress and decompress rates measured on the host
>     and recorded.
> 2. **Step 2 — Lz4ZramPool & TieredSwapStore (port/src/swap.rs): plan 17-02.**
>   * With the swap index (port/src/swapindex.rs), the kernel process (port/src/kproc.rs),
>     the epoch (port/src/smp.rs) and the pager (port/src/pageout.rs — the one engine; the
>     MultiCr3Evictor and SharedVmEngine of the shared\-segment plan are its names for it).
>   * Started by `#c/swap`'s `start` or at boot, sized by `zram=<size>`, on x86\_64 q35 and
>     aarch64 virt (D-04).
>   * *Gate:* a new boot gate at \-smp 2 on each, `swap\-r9`: a raw program in the chain
>     image dirties 1.4\times the managed frames across a private heap and a shared segment,
>     half of it incompressible, with **no block device attached**; every page verified; Tier 0
>     inline elision + Tier 1 LZ4 compression sustain the workload with zero page corruption;
>     and after the worker exits `#c/swap` shows no stored page and
>     allocated\_arenas \=\= 0.
> 3. **Step 3 — \#S virtio\-blk Tier 2 Overflow & VIRTIO\_BLK\_T\_DISCARD: deferred to Phase 13 (D-02).**
>   * No \#S, sd or NVMe driver exists today; `port/src/virtio.rs` is the transport, with
>     virtio\-net as its only consumer.  The BlockSwapDevice hooks, the handle layout and the
>     slot allocator are designed here and land with the driver: 64 KiB write\_contiguous\_batch,
>     4 KiB read\_single\_4k, discard\_superblock; attachment through `#c/swap`'s fd write,
>     rejecting userspace file\-server channels.
>   * *Gate (when it lands):* a 128 MiB virtio\-blk swap image, 2.5\times RAM dirtied including
>     incompressible PRNG pages to force Tier 2 Super\-Block spills, `segfree` + `segdetach`,
>     then free\_slots.len() \=\= capacity\_pages and the discard counter above zero.
> 4. **Step 4 — Diskless Tier 2B (\#M 9P2000.aead P0\_CONTROL Swap Ring): deferred (D-02).**
>   * Over a dedicated kernel ring with pre\-pinned TX/RX frames, never an RPC from a fault;
>     it needs the kernel\-process primitive of plan 17-02 (D-16).
