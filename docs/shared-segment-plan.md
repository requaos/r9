# **Plan r9: Shared Segments on the Succinct TPHT & Roaring Bitmaps — Eviction and Swap**

*(Titled until 2026-12-01 "Replacing ProcLog Radix Trees in SHARED\_PAGES with Succinct TPHT & Roaring Bitmaps": there is no radix tree to replace.  The note below says what is.)*

**Target Repository:** requaos/r9 (post-09-05b segshare / Plan r9 v3.0 Baseline) **Architectural Alignment:** Plan r9 v3.0 — standard hardware MMU isolation (CR3 / TTBR0 / satp \+ PTE RO/RW), `#![forbid(unsafe_code)]` in every new `port/` module (the kernel's rule is per module, with four named floor modules that may hold `unsafe`), frame-backed TPHT, and RoaringBitmap set algebra.

**Aligned 2026-12-01** with `main` at `503e232` and the owner's decisions of the same day
(`.planning/phases/17-memory-reclaim-eviction-swap-large-pages/17-CONTEXT.md`, D-01 to D-18).
The implementation plans are `17-01-PLAN.md`, `17-02-PLAN.md` and `17-03-PLAN.md` beside that
file; this document is their input.  What the alignment changed, each checked in the kernel: there
is no ProcLog radix tree — a segment's page map is a `ProcLog` over the Flattened TPHT (plan
09-05b), and `SHARED\_PAGES` is a `BTreeMap<u64, usize>` of counts (Phase 9's D-17); the Flattened
TPHT does not evict by its clock nibbles (zero and unused: plan 17-01 builds the sweep, for the
image page cache); there is no swap subsystem, no `port/src/page.rs`, `inflight.rs`,
`sharedfault.rs` or `pageout.rs`, no `frame\_meta`, no 2 MiB frames and no `spin` crate; anonymous
pages stay in their owner's record (Phase 9's D-18, the lock-free first appearance, stands: the
plan's unified PageCache for them is not taken); the swap index is separate (D-07) and on the
growing frame-backed table; the names are the kernel's (`SharedId { slot: u16, generation: u32 }`,
`attach`, `span\_within`, `partition\_for\_exec`, `AttachedSeg`, `SHARED\_SEGMENTS`); `ProcLog` and
`SHARED\_PAGES` stay and shrink as pages move to swap; 1.25 is the per cent a dense table costs, not
a sizing factor; 2 MiB pages are an allocation class a window earns at its 64th fault, not a
collapse (D-06, D-14); the pager is a kernel process and page-out goes by a zero-IPI epoch (D-05,
D-08).  The listings keep their shape as design; where a name differs, a comment at the listing
says the kernel's.

## **1\. Executive Summary & Root-Cause Diagnosis**

In Plan 09-05b (segshare) a shared segment is one object with one page map:
`SharedId { slot: u16, generation: u32 }` names a slot of `SHARED\_SEGMENTS` (each architecture's
`sharedseg.rs`) whose map is a `ProcLog<PageRecord>` — the succinct table, a growing Flattened
TPHT on frames — from a page's offset to its frame.  Every frame is counted in `SHARED\_PAGES`, a
`BTreeMap<u64, usize>` (Phase 9's D-17).  Its pages are **never in the image page cache and never
evicted**, because nothing can find an anonymous page again once it is dropped: there is no swap.
One record carries three roles today:

> 1. **Hot Virtual-to-Physical Translation:** Resolving (SharedId, offset) \-> frame on demand faults across independent CR3/TTBR0 process roots — one lock-free read (Phase 9's D-18).  
> 2. **Authoritative Lifecycle & Span Tracking:** Enumerating live anonymous pages during `segfree` (syscall 32), `segdetach` (syscall 31), exec (SG\_CEXEC), and the final handle's release — a walk of the pages that exist, never the span.  
> 3. **Implicit Eviction Pinning:** The record is the only copy, so nothing may drop it.  (Not a clock: the Flattened TPHT's clock nibbles are zero and unused; plan 17-01 builds the sweep for the image page cache.)

### **Architectural Resolution (the Resident Record Kept, a Cold Index and a Bitmap Added, a Clock for the Cache)**

Unlocking eviction and swap keeps the resident record where it is and adds two structures beside it:

> * **Hot Resident Translation (the owner's record):** the segment's page map, as plan 09-05b built it — and, for private anonymous pages (D-01), the process's mapping log.  A fault reads it lock-free; a first appearance takes no lock unless the table must grow.  The image page cache (`port/src/pagecache.rs`) holds re-readable file pages only, and plan 17-01 gives it the clock sweep.  
> * **Cold Evicted Translation (SwapIndex in port/src/swapindex.rs):** a separate, non-evicting index mapping PageKey \-> SwapHandle (D-07), on the growing frame-backed table every mapping log is on — two frames to start, lock-free reads.  Entries removed on swap-in, `segfree`, and the final release.  
> * **Per-Segment State (beside the page map):** `swapped\_vpns: RoaringBitmap` and `evicting\_vpns: RoaringBitmap` a segment (and an address space, for private pages); the holders are found through the process table, as `segfree` finds them today.  

**Note on Plan r9 v3.0 Alignment:** Per the v3.0 architecture revision, software RAM encryption on \#PF (ChaCha20 \+ BLAKE3 page sealing) is dropped in favor of pure hardware MMU isolation (CR3/TTBR0 \+ PTE RO/RW).  Swap writeout is LZ4 into compressed RAM with a checksum in every unit (D-02, D-12), later to a block device (Phase 13), without vector register spills or cryptographic tag slabs, preserving full x86\_64, aarch64, and riscv64 parity (the gates of Phase 17 cover q35 and virt: D-04).

## **2\. Subsystem Mapping & Data Flow**

| Former ProcLog / SHARED\_PAGES Role | Replacement Primitive | Crate Location | Operational Invariant |
| :---- | :---- | :---- | :---- |
| SHARED\_PAGES' count & the segment's handle | **The segment object as built (09-05b)**: `SHARED\_SEGMENTS` a slot table, `SharedId { slot: u16, generation: u32 }`, the count in `SHARED\_PAGES` (D-17) | x86\_64/src/sharedseg.rs, aarch64/src/sharedseg.rs, port/src/attach.rs, port/src/proclog.rs | The page map on the Flattened TPHT: lock-free reads; the count shrinks as pages move to swap (D-07).  The 16-shard slab is a later scaling, not Phase 17's.  `#![forbid(unsafe_code)]` is per module in `port/`. |
| Sparse virtual page tracking & segfree/segdetach | **swapped\_vpns \+ evicting\_vpns** (RoaringBitmap) a segment and an address space | ds/src/roaring.rs, port/src/pageout.rs (17-02) | Contiguous heaps/rings compress to 4-byte Run Containers; an empty `swapped` set is one probe on a first touch, and it is what exit, release and `segfree` drain by. |
| Hot (SharedId, vpn) \-> pfn lookup on \#PF | **The segment's page map** (a `ProcLog` over the Flattened TPHT, frame-backed) | ds/src/tpht/, port/src/proclog.rs | One lock-free read; the table grows with the pages that exist.  (The image page cache, `port/src/pagecache.rs`, gets the clock sweep in plan 17-01; 1.25 is the per cent a dense table costs, not a sizing factor.) |
| Cold (SharedId, vpn) \-> SwapHandle lookup | **SwapIndex** (non-evicting, on the growing frame-backed table) | ds/src/tpht/growing.rs, port/src/swapindex.rs (17-02) | Lossless swap retention; entries removed strictly on swap-in, `segfree`, or the final handle's release.  (Not the chained table: it is fixed at construction.) |
| Multi-CR3 reverse mapping (rmap) | **The process table's holders**, as `segfree` finds them today | x86\_64/src/sharedseg.rs, aarch64/src/sharedseg.rs | Holders of a segment are the processes whose `AttachedSeg` names its `SharedId`; `frame\_meta[pfn]` is not built in Phase 17 (MEM-08's residency line serves the 2 MiB block class instead). |
| \#M 9P rings, \#G GPU blobs & \#V guest RAM | **`PageAlloc`'s `pinned` pool** (MEM-10) | port/src/palloc.rs | `Evictable \= Dirty \\ (Pinned \| Active)` holds today; a `PINNED\_DMA` class for those devices is not in Phase 17 (open). |

`flowchart TD`  
    `PF["#PF / Data Abort on Shared VA"] --> ROCheck{"Write to SG_RONLY?"}`  
    `ROCheck -- Yes --> Kill["Kill Process: 'write to a read-only segment'"]`  
    `ROCheck -- No --> FastProbe[\"the segment's page map: get(offset) — one lock-free read\"]`  
    `FastProbe -- Hit --> MapFast[\"map the leaf in the caller's CR3/TTBR0; publish the record last\"]`  
    `FastProbe -- Miss --> Ticket{\"evicting\_vpns has it: map the frame back and cancel; else swapped\_vpns?\"}`  
    `Ticket -- Swapped --> SwapRead[\"alloc a frame -> the swap index: get -> load, checksum -> the record back\"]`  
    `Ticket -- Neither --> ZeroAlloc[\"alloc a zeroed frame -> the record -> the map (D-18: no lock unless the table grows)\"]`  
    `SwapRead --> End[\"install the 4 KiB leaf PTE\"]`  
    `ZeroAlloc --> Promo{\"the window's 64th fault (D-14)?\"}`  
    `Promo -- Yes --> Map2M[\"take an aligned block, copy the pages so far, one 2 MiB leaf for every holder (17-03)\"]`  
    `Promo -- No --> End`  

## **3\. Lossless 64-Bit PageKey & TPHT Pinning Rules**

The keys are 64 bits, and the kernel's own packings are kept (a match on a 16-bit quotient is
verified against the record's full key, as the page cache does):

> * **Bit 63 \= 0 (File / Image Cache):** r9's `PageKey::packed`: \`image\_id << 32 | page\_idx\` (`port/src/pagecache.rs`).  
> * **Bit 63 \= 1 (Shared Segment):** \[1 (1b) \| gen (15b) \| slot (16b) \| vpn (32b)\] — plan 17-02's `AnonKey` for a shared page, as this document packs it.  A private page's key names its address space, not its process: \[0 (1b) \| slot (12b) \| gen (16b) \| vpn (35b)\].  

### **TPHT Value Payload Flags (ds/src/tpht/flattened.rs) — not taken as written**

`/// 64-bit TPHT value payload: [flags: 8b | reserved: 12b | pfn: 44b]`  
`pub const PFN_MASK: u64          = (1u64 << 44) - 1;`  
`pub const ENTRY_DIRTY: u64       = 1 << 63;`  
`pub const ENTRY_SHARED_ANON: u64 = 1 << 62;`  
`pub const ENTRY_PINNED: u64      = 1 << 61;`

Not taken as written.  No value flag is added and no table sweeps anonymous entries: Phase 9's
D-18 stands, so an anonymous page's residency is its owner's record, read lock-free and removed
only by a page-out (plan 17-02).  The clock sweep (plan 17-01) runs over the image page cache,
whose every entry is droppable by construction, and whose pinned frames the consumer checks
outside the sweep's section.  A table never holds more than two blocks' worth of what it
indexes (the growing table's rule since `8dc32e9`), so no \>= 1.25 \\times F\_{\\text{DRAM}} sizing
exists: 1.25 is the per cent a dense table's structure costs of the pages it maps.

## **4\. Authoritative Shared Segment Table (port/src/sharedseg.rs)**

r9's names, for the listing below: the handle is `SharedId { slot: u16, generation: u32 }`
(`port/src/attach.rs`); `place\_segment`, `round\_free\_span`, `split\_for\_exec`, `AttachBacking` and
`AttachedEntry` are the kernel's `attach`, `span\_within`, `partition\_for\_exec` and `AttachedSeg`;
the segment table is `SHARED\_SEGMENTS` in each architecture's `sharedseg.rs`, its lock at rank
`VmShared` and never nested — the sixteen shards below are a later scaling, not Phase 17's;
`SuperpagePromotion` and `is\_superpage\_ready` are not taken (D-06, D-14: plan 17-03 promotes at a
window's 64th fault by taking a block, and a block leaves and returns to swap whole).

`// port/src/sharedseg.rs`  
`#![no_std]`  
`#![forbid(unsafe_code)]`

`extern crate alloc;`

`use alloc::boxed::Box;`  
`use alloc::vec::Vec;`  
`use core::sync::atomic::{AtomicUsize, Ordering};`  
`use ds::roaring::RoaringBitmap;`  
`// r9: port::mcslock::Lock under the rank table (there is no spin crate); every lock below is rank-named.`

`pub const SHARED_SHARDS: usize = 16;`  
`pub const SLOTS_PER_SHARD: usize = 4096; // 65,536 concurrent shared segments`  
`pub const PAGES_PER_SUPERPAGE: u32 = 512; // 2 MiB PMD window`

`#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]`  
`pub struct SharedId {`  
    `pub slot: u16,`  
    `pub gen: u16,`  
`}`

`impl SharedId {`  
    `#[inline(always)]`  
    `pub const fn shard_index(self) -> usize {`  
        `(self.slot >> 12) as usize`  
    `}`

    `#[inline(always)]`  
    `pub const fn local_index(self) -> usize {`  
        `(self.slot & 0x0FFF) as usize`  
    `}`

    `#[inline(always)]`  
    `const fn from_parts(shard: usize, local: usize, gen: u16) -> Self {`  
        `Self {`  
            `slot: (((shard as u16) & 0x000F) << 12) | ((local as u16) & 0x0FFF),`  
            `gen,`  
        `}`  
    `}`  
`}`

`#[repr(transparent)]`  
`#[derive(Copy, Clone, Debug, PartialEq, Eq, Hash)]`  
`pub struct PageKey(pub u64);`

`impl PageKey {`  
    `#[inline(always)]`  
    `pub const fn from_image(image_id: u32, vpn: u32) -> Self {`  
        `Self((((image_id & 0x7FFF_FFFF) as u64) << 32) | (vpn as u64))`  
    `}`

    `#[inline(always)]`  
    `pub const fn from_shared(id: SharedId, vpn: u32) -> Self {`  
        `let owner = 0x8000_0000u64`  
            `| (((id.gen & 0x7FFF) as u64) << 16)`  
            `| (id.slot as u64);`  
        `Self((owner << 32) | (vpn as u64))`  
    `}`

    `#[inline(always)]`  
    `pub const fn is_shared(self) -> bool {`  
        `(self.0 >> 63) != 0`  
    `}`

    `#[inline(always)]`  
    `pub const fn shared_parts(self) -> Option<(SharedId, u32)> {`  
        `if !self.is_shared() {`  
            `return None;`  
        `}`  
        `let hi = (self.0 >> 32) as u32;`  
        `let gen = ((hi >> 16) & 0x7FFF) as u16;`  
        `if gen == 0 {`  
            `return None;`  
        `}`  
        `Some((`  
            `SharedId {`  
                `slot: (hi & 0xFFFF) as u16,`  
                `gen,`  
            `},`  
            `self.0 as u32,`  
        `))`  
    `}`  
`}`

`#[repr(transparent)]`  
`#[derive(Copy, Clone, Debug, PartialEq, Eq)]`  
`pub struct SharedFlags(pub u8);`

`impl SharedFlags {`  
    `pub const NONE: Self          = Self(0);`  
    `pub const PINNED_DMA: Self    = Self(1 << 0); // #M rings, #G blobs, #V guest RAM`  
    `pub const EPHEMERAL: Self     = Self(1 << 1); // Discard on refcnt == 0 without writeout`  
    `pub const READ_ONLY: Self     = Self(1 << 2); // SG_RONLY`  
    `pub const CLOSE_ON_EXEC: Self = Self(1 << 3); // SG_CEXEC`

    `#[inline(always)]`  
    `pub const fn contains(self, other: Self) -> bool {`  
        `(self.0 & other.0) == other.0`  
    `}`

    `#[inline(always)]`  
    `pub const fn union(self, other: Self) -> Self {`  
        `Self(self.0 | other.0)`  
    `}`  
`}`

`#[derive(Copy, Clone, Debug, PartialEq, Eq)]`  
`pub enum SharedSegError {`  
    `ZeroLength,`  
    `TableExhausted,`  
    `StaleOrInvalidHandle,`  
    `VpnOutOfBounds,`  
    `SpanOutOfBounds,`  
    `WriteToReadOnly,`  
`}`

`#[derive(Clone, Debug)]`  
`pub enum AttachedProcs {`  
    `Empty,`  
    `Single(u32),`  
    `Inline { count: u8, pids: [u32; 4] },`  
    `Roaring(Box<RoaringBitmap>),`  
`}`

`impl AttachedProcs {`  
    `pub const fn new() -> Self {`  
        `Self::Empty`  
    `}`

    `pub fn insert(&mut self, pid: u32) -> bool {`  
        `match self {`  
            `Self::Empty => {`  
                `*self = Self::Single(pid);`  
                `true`  
            `}`  
            `Self::Single(existing) if *existing == pid => false,`  
            `Self::Single(existing) => {`  
                `*self = Self::Inline {`  
                    `count: 2,`  
                    `pids: [*existing, pid, 0, 0],`  
                `};`  
                `true`  
            `}`  
            `Self::Inline { count, pids } => {`  
                `let n = *count as usize;`  
                `if pids[..n].contains(&pid) {`  
                    `return false;`  
                `}`  
                `if n < 4 {`  
                    `pids[n] = pid;`  
                    `*count += 1;`  
                `} else {`  
                    `let mut rb = RoaringBitmap::new();`  
                    `for &p in pids.iter() {`  
                        `rb.insert(p);`  
                    `}`  
                    `rb.insert(pid);`  
                    `*self = Self::Roaring(Box::new(rb));`  
                `}`  
                `true`  
            `}`  
            `Self::Roaring(rb) => rb.insert(pid),`  
        `}`  
    `}`

    `pub fn remove(&mut self, pid: u32) -> bool {`  
        `match self {`  
            `Self::Empty => false,`  
            `Self::Single(existing) => {`  
                `if *existing == pid {`  
                    `*self = Self::Empty;`  
                    `true`  
                `} else {`  
                    `false`  
                `}`  
            `}`  
            `Self::Inline { count, pids } => {`  
                `let n = *count as usize;`  
                `let Some(pos) = pids[..n].iter().position(|&p| p == pid) else {`  
                    `return false;`  
                `};`  
                `let last = n - 1;`  
                `pids[pos] = pids[last];`  
                `pids[last] = 0;`  
                `*count -= 1;`  
                `if *count == 1 {`  
                    `*self = Self::Single(pids[0]);`  
                `} else if *count == 0 {`  
                    `*self = Self::Empty;`  
                `}`  
                `true`  
            `}`  
            `Self::Roaring(rb) => {`  
                `if !rb.remove(pid) {`  
                    `return false;`  
                `}`  
                `if rb.len() <= 4 {`  
                    `let mut out = [0u32; 4];`  
                    `let mut k = 0usize;`  
                    `for p in rb.iter() {`  
                        `out[k] = p;`  
                        `k += 1;`  
                    `}`  
                    `*self = match k {`  
                        `0 => Self::Empty,`  
                        `1 => Self::Single(out[0]),`  
                        `_ => Self::Inline {`  
                            `count: k as u8,`  
                            `pids: out,`  
                        `},`  
                    `};`  
                `}`  
                `true`  
            `}`  
        `}`  
    `}`

    `pub fn snapshot(&self) -> AttachedPids {`  
        `match self {`  
            `Self::Empty => AttachedPids::Empty,`  
            `Self::Single(pid) => AttachedPids::Inline {`  
                `count: 1,`  
                `pids: [*pid, 0, 0, 0],`  
            `},`  
            `Self::Inline { count, pids } => AttachedPids::Inline {`  
                `count: *count,`  
                `pids: *pids,`  
            `},`  
            `Self::Roaring(rb) => AttachedPids::Heap(rb.iter().collect()),`  
        `}`  
    `}`  
`}`

`#[derive(Clone, Debug, PartialEq, Eq)]`  
`pub enum AttachedPids {`  
    `Empty,`  
    `Inline { count: u8, pids: [u32; 4] },`  
    `Heap(Vec<u32>),`  
`}`

`impl AttachedPids {`  
    `#[inline]`  
    `pub fn as_slice(&self) -> &[u32] {`  
        `match self {`  
            `Self::Empty => &[],`  
            `Self::Inline { count, pids } => &pids[..(*count as usize)],`  
            `Self::Heap(v) => v.as_slice(),`  
        `}`  
    `}`  
`}`

`#[derive(Copy, Clone, Debug, PartialEq, Eq)]`  
`pub enum FaultRoute {`  
    `ResidentInCache { key: PageKey, flags: SharedFlags },`  
    `FirstTouchZero { key: PageKey, flags: SharedFlags },`  
    `SwapIn { key: PageKey, flags: SharedFlags },`  
    `WaitEvictionInFlight { key: PageKey },`  
`}`

`#[derive(Copy, Clone, Debug, PartialEq, Eq)]`  
`pub enum SuperpagePromotion {`  
    `Keep4K,`  
    `Promote2M { base_vpn: u32 },`  
`}`

`pub enum SpanFreeOutcome {`  
    `Ready(SpanFreePlan),`  
    ``/// At least one VPN in `[vpn_start .. vpn_end]` is mid-eviction; caller parks on `key` and retries.``  
    `RetryAfterEviction { blocking_key: PageKey },`  
`}`

`pub struct SpanFreePlan {`  
    `pub id: SharedId,`  
    `pub flags: SharedFlags,`  
    `pub attached_pids: AttachedPids,`  
    `pub freed_resident_vpns: RoaringBitmap,`  
    `pub freed_swapped_vpns: RoaringBitmap,`  
`}`

`pub struct FinalDropPlan {`  
    `pub id: SharedId,`  
    `pub flags: SharedFlags,`  
    `pub resident_vpns: RoaringBitmap,`  
    `pub swapped_vpns: RoaringBitmap,`  
`}`

`pub enum DetachPlan {`  
    `PartialDetach { resident_vpns: RoaringBitmap },`  
    `FinalDrop(FinalDropPlan),`  
`}`

`pub struct EvictContext {`  
    `pub key: PageKey,`  
    `pub flags: SharedFlags,`  
    `pub attached_pids: AttachedPids,`  
`}`

`pub enum EvictBegin {`  
    `Ready(EvictContext),`  
    `Pinned,`  
    `AlreadyEvicting,`  
    `StaleOrAbsent,`  
`}`

`#[derive(Copy, Clone, Debug, PartialEq, Eq)]`  
`pub enum EvictCommit {`  
    `SwappedOut,`  
    `PageFreedDuringWriteout,`  
    `SegmentDestroyed,`  
`}`

`struct SharedSeg {`  
    `id: SharedId,`  
    `refcnt: u32,`  
    `total_pages: u32,`  
    `flags: SharedFlags,`  
    `resident_vpns: RoaringBitmap,`  
    `swapped_vpns: RoaringBitmap,`  
    `evicting_vpns: RoaringBitmap,`  
    `attached_procs: AttachedProcs,`  
`}`

`impl SharedSeg {`  
    `fn is_superpage_ready(&self, vpn: u32) -> Option<u32> {`  
        `let base_vpn = vpn & !(PAGES_PER_SUPERPAGE - 1);`  
        `let end_vpn = base_vpn.checked_add(PAGES_PER_SUPERPAGE - 1)?;`  
        `if end_vpn >= self.total_pages {`  
            `return None;`  
        `}`  
        `if self.evicting_vpns.range_cardinality(base_vpn..=end_vpn) != 0 {`  
            `return None;`  
        `}`  
        `if self.resident_vpns.range_cardinality(base_vpn..=end_vpn) == u64::from(PAGES_PER_SUPERPAGE)`  
        `{`  
            `Some(base_vpn)`  
        `} else {`  
            `None`  
        `}`  
    `}`  
`}`

`struct SlabSlot {`  
    `gen: u16,`  
    `seg: Option<SharedSeg>,`  
`}`

`struct SharedSegShard {`  
    `free_slots: RoaringBitmap,`  
    `slots: Box<[SlabSlot]>,`  
`}`

`impl SharedSegShard {`  
    `fn new() -> Self {`  
        `let mut free_slots = RoaringBitmap::new();`  
        `free_slots.insert_range(0..=(SLOTS_PER_SHARD as u32 - 1));`  
        `let mut slots = Vec::with_capacity(SLOTS_PER_SHARD);`  
        `for _ in 0..SLOTS_PER_SHARD {`  
            `slots.push(SlabSlot { gen: 1, seg: None });`  
        `}`  
        `Self {`  
            `free_slots,`  
            `slots: slots.into_boxed_slice(),`  
        `}`  
    `}`

    `#[inline(always)]`  
    `fn resolve_mut(&mut self, id: SharedId) -> Option<&mut SharedSeg> {`  
        `let slot = self.slots.get_mut(id.local_index())?;`  
        `if slot.gen != id.gen {`  
            `return None;`  
        `}`  
        `slot.seg.as_mut()`  
    `}`  
`}`

`#[inline(always)]`  
`const fn advance_gen15(cur: u16) -> u16 {`  
    `let next = cur.wrapping_add(1) & 0x7FFF;`  
    `if next == 0 { 1 } else { next }`  
`}`

`pub struct SharedSegTable {`  
    `next_shard: AtomicUsize,`  
    `shards: [Mutex<SharedSegShard>; SHARED_SHARDS],`  
`}`

`impl SharedSegTable {`  
    `pub fn new() -> Self {`  
        `Self {`  
            `next_shard: AtomicUsize::new(0),`  
            `shards: core::array::from_fn(|_| Mutex::new(SharedSegShard::new())),`  
        `}`  
    `}`

    `pub fn create(`  
        `&self,`  
        `total_pages: u32,`  
        `flags: SharedFlags,`  
        `creator_pid: u32,`  
    `) -> Result<SharedId, SharedSegError> {`  
        `if total_pages == 0 {`  
            `return Err(SharedSegError::ZeroLength);`  
        `}`  
        `let start_shard = self.next_shard.fetch_add(1, Ordering::Relaxed) & (SHARED_SHARDS - 1);`  
        `for offset in 0..SHARED_SHARDS {`  
            `let shard_idx = (start_shard + offset) & (SHARED_SHARDS - 1);`  
            `let mut shard = self.shards[shard_idx].lock();`  
            `if let Some(local_u32) = shard.free_slots.min() {`  
                `shard.free_slots.remove(local_u32);`  
                `let local_idx = local_u32 as usize;`  
                `let gen = shard.slots[local_idx].gen;`  
                `let id = SharedId::from_parts(shard_idx, local_idx, gen);`  
                `let mut attached_procs = AttachedProcs::new();`  
                `attached_procs.insert(creator_pid);`

                `shard.slots[local_idx].seg = Some(SharedSeg {`  
                    `id,`  
                    `refcnt: 1,`  
                    `total_pages,`  
                    `flags,`  
                    `resident_vpns: RoaringBitmap::new(),`  
                    `swapped_vpns: RoaringBitmap::new(),`  
                    `evicting_vpns: RoaringBitmap::new(),`  
                    `attached_procs,`  
                `});`  
                `return Ok(id);`  
            `}`  
        `}`  
        `Err(SharedSegError::TableExhausted)`  
    `}`

    `pub fn clone_handle(&self, id: SharedId, child_pid: u32) -> Result<SharedFlags, SharedSegError> {`  
        `let mut shard = self.shards[id.shard_index()].lock();`  
        `let seg = shard`  
            `.resolve_mut(id)`  
            `.ok_or(SharedSegError::StaleOrInvalidHandle)?;`  
        `seg.refcnt = seg`  
            `.refcnt`  
            `.checked_add(1)`  
            `.ok_or(SharedSegError::TableExhausted)?;`  
        `seg.attached_procs.insert(child_pid);`  
        `Ok(seg.flags)`  
    `}`

    `pub fn prepare_fault(`  
        `&self,`  
        `id: SharedId,`  
        `vpn: u32,`  
        `pid: u32,`  
    `) -> Result<FaultRoute, SharedSegError> {`  
        `let mut shard = self.shards[id.shard_index()].lock();`  
        `let seg = shard`  
            `.resolve_mut(id)`  
            `.ok_or(SharedSegError::StaleOrInvalidHandle)?;`  
        `if vpn >= seg.total_pages {`  
            `return Err(SharedSegError::VpnOutOfBounds);`  
        `}`  
        `let key = PageKey::from_shared(id, vpn);`  
        `if seg.evicting_vpns.contains(vpn) {`  
            `return Ok(FaultRoute::WaitEvictionInFlight { key });`  
        `}`  
        `seg.attached_procs.insert(pid);`  
        `if seg.resident_vpns.contains(vpn) {`  
            `Ok(FaultRoute::ResidentInCache {`  
                `key,`  
                `flags: seg.flags,`  
            `})`  
        `} else if seg.swapped_vpns.contains(vpn) {`  
            `Ok(FaultRoute::SwapIn {`  
                `key,`  
                `flags: seg.flags,`  
            `})`  
        `} else {`  
            `Ok(FaultRoute::FirstTouchZero {`  
                `key,`  
                `flags: seg.flags,`  
            `})`  
        `}`  
    `}`

    `pub fn complete_fault(`  
        `&self,`  
        `id: SharedId,`  
        `vpn: u32,`  
        `pid: u32,`  
        `from_swap: bool,`  
    `) -> Result<SuperpagePromotion, SharedSegError> {`  
        `let mut shard = self.shards[id.shard_index()].lock();`  
        `let seg = shard`  
            `.resolve_mut(id)`  
            `.ok_or(SharedSegError::StaleOrInvalidHandle)?;`  
        `if vpn >= seg.total_pages {`  
            `return Err(SharedSegError::VpnOutOfBounds);`  
        `}`  
        `seg.attached_procs.insert(pid);`  
        `if from_swap {`  
            `seg.swapped_vpns.remove(vpn);`  
        `}`  
        `seg.resident_vpns.insert(vpn);`  
        `match seg.is_superpage_ready(vpn) {`  
            `Some(base_vpn) => Ok(SuperpagePromotion::Promote2M { base_vpn }),`  
            `None => Ok(SuperpagePromotion::Keep4K),`  
        `}`  
    `}`

    `// r9: not taken as written.  A hit takes no lock (Phase 9's D-18): the segment's page map  
    `// answers a resident page in one lock-free read, and the swapped and evicting bitmaps  
    `// are the only per-segment state this method would keep.`  
    `pub fn record_cache_hit_attach(`  
        `&self,`  
        `id: SharedId,`  
        `pid: u32,`  
    `) -> Result<SharedFlags, SharedSegError> {`  
        `let mut shard = self.shards[id.shard_index()].lock();`  
        `let seg = shard`  
            `.resolve_mut(id)`  
            `.ok_or(SharedSegError::StaleOrInvalidHandle)?;`  
        `seg.attached_procs.insert(pid);`  
        `Ok(seg.flags)`  
    `}`

    `pub fn free_span(`  
        `&self,`  
        `id: SharedId,`  
        `vpn_start: u32,`  
        `page_count: u32,`  
    `) -> Result<SpanFreeOutcome, SharedSegError> {`  
        `let mut shard = self.shards[id.shard_index()].lock();`  
        `let seg = shard`  
            `.resolve_mut(id)`  
            `.ok_or(SharedSegError::StaleOrInvalidHandle)?;`  
        `if page_count == 0 {`  
            `return Ok(SpanFreeOutcome::Ready(SpanFreePlan {`  
                `id,`  
                `flags: seg.flags,`  
                `attached_pids: AttachedPids::Empty,`  
                `freed_resident_vpns: RoaringBitmap::new(),`  
                `freed_swapped_vpns: RoaringBitmap::new(),`  
            `}));`  
        `}`  
        `let end_excl = vpn_start`  
            `.checked_add(page_count)`  
            `.ok_or(SharedSegError::SpanOutOfBounds)?;`  
        `if end_excl > seg.total_pages {`  
            `return Err(SharedSegError::SpanOutOfBounds);`  
        `}`  
        `let vpn_end = end_excl - 1;`

        `let mut span = RoaringBitmap::new();`  
        `span.insert_range(vpn_start..=vpn_end);`

        `let inflight_overlap = &seg.evicting_vpns & &span;`  
        `if let Some(evicting_vpn) = inflight_overlap.min() {`  
            `return Ok(SpanFreeOutcome::RetryAfterEviction {`  
                `blocking_key: PageKey::from_shared(id, evicting_vpn),`  
            `});`  
        `}`

        `let freed_resident_vpns = &seg.resident_vpns & &span;`  
        `let freed_swapped_vpns = &seg.swapped_vpns & &span;`  
        `seg.resident_vpns -= &freed_resident_vpns;`  
        `seg.swapped_vpns -= &freed_swapped_vpns;`

        `Ok(SpanFreeOutcome::Ready(SpanFreePlan {`  
            `id,`  
            `flags: seg.flags,`  
            `attached_pids: seg.attached_procs.snapshot(),`  
            `freed_resident_vpns,`  
            `freed_swapped_vpns,`  
        `}))`  
    `}`

    `pub fn detach(&self, id: SharedId, pid: u32) -> Result<DetachPlan, SharedSegError> {`  
        `let shard_idx = id.shard_index();`  
        `let local_idx = id.local_index();`  
        `let mut shard = self.shards[shard_idx].lock();`

        `let slot = shard`  
            `.slots`  
            `.get_mut(local_idx)`  
            `.ok_or(SharedSegError::StaleOrInvalidHandle)?;`  
        `if slot.gen != id.gen || slot.seg.is_none() {`  
            `return Err(SharedSegError::StaleOrInvalidHandle);`  
        `}`

        `let should_drop_all = {`  
            `let seg = slot`  
                `.seg`  
                `.as_mut()`  
                `.ok_or(SharedSegError::StaleOrInvalidHandle)?;`  
            `seg.attached_procs.remove(pid);`  
            `seg.refcnt = seg.refcnt.saturating_sub(1);`  
            `seg.refcnt == 0`  
        `};`

        `if !should_drop_all {`  
            `let seg = slot`  
                `.seg`  
                `.as_ref()`  
                `.ok_or(SharedSegError::StaleOrInvalidHandle)?;`  
            `return Ok(DetachPlan::PartialDetach {`  
                `resident_vpns: seg.resident_vpns.clone(),`  
            `});`  
        `}`

        `let mut drained = slot`  
            `.seg`  
            `.take()`  
            `.ok_or(SharedSegError::StaleOrInvalidHandle)?;`  
        `drained.resident_vpns -= &drained.evicting_vpns;`

        `slot.gen = advance_gen15(slot.gen);`  
        `shard.free_slots.insert(local_idx as u32);`

        `Ok(DetachPlan::FinalDrop(FinalDropPlan {`  
            `id,`  
            `flags: drained.flags,`  
            `resident_vpns: drained.resident_vpns,`  
            `swapped_vpns: drained.swapped_vpns,`  
        `}))`  
    `}`

    `pub fn begin_eviction(&self, id: SharedId, vpn: u32) -> EvictBegin {`  
        `let mut shard = self.shards[id.shard_index()].lock();`  
        `let Some(seg) = shard.resolve_mut(id) else {`  
            `return EvictBegin::StaleOrAbsent;`  
        `};`  
        `if seg.flags.contains(SharedFlags::PINNED_DMA) {`  
            `return EvictBegin::Pinned;`  
        `}`  
        `if !seg.resident_vpns.contains(vpn) {`  
            `return EvictBegin::StaleOrAbsent;`  
        `}`  
        `if !seg.evicting_vpns.insert(vpn) {`  
            `return EvictBegin::AlreadyEvicting;`  
        `}`  
        `EvictBegin::Ready(EvictContext {`  
            `key: PageKey::from_shared(id, vpn),`  
            `flags: seg.flags,`  
            `attached_pids: seg.attached_procs.snapshot(),`  
        `})`  
    `}`

    `pub fn abort_eviction(&self, id: SharedId, vpn: u32) {`  
        `let mut shard = self.shards[id.shard_index()].lock();`  
        `if let Some(seg) = shard.resolve_mut(id) {`  
            `seg.evicting_vpns.remove(vpn);`  
        `}`  
    `}`

    `pub fn commit_eviction(&self, id: SharedId, vpn: u32) -> EvictCommit {`  
        `let mut shard = self.shards[id.shard_index()].lock();`  
        `let Some(seg) = shard.resolve_mut(id) else {`  
            `return EvictCommit::SegmentDestroyed;`  
        `};`  
        `seg.evicting_vpns.remove(vpn);`  
        `if !seg.resident_vpns.remove(vpn) {`  
            `return EvictCommit::PageFreedDuringWriteout;`  
        `}`  
        `seg.swapped_vpns.insert(vpn);`  
        `EvictCommit::SwappedOut`  
    `}`  
`}`

## **5\. Demand-Fault, sys\_segfree, and sys\_segdetach Wiring (port/src/pageout.rs — the one engine)**

To avoid duplicating state-machine logic across x86\_64 and aarch64 while keeping \#\!\[forbid(unsafe\_code)\] in every new `port/` module (the kernel's rule is per module), one portable engine — `port/src/pageout.rs`, the pager's module, in plan 17-02 — implements the orchestration for:  

> 1. **Demand Faults (handle\_shared\_fault):** Enforces SG\_RONLY write faults (\"write to a read-only segment\"), reads the segment's page map in one lock-free lookup (Phase 9's D-18), answers an `evicting` page by mapping its frame back and cancelling the page-out, branches on FaultRoute (ResidentInCache, FirstTouchZero, SwapIn), and at a window's 64th fault takes an aligned block and maps one 2 MiB leaf (D-14; plan 17-03).  
> 2. **sys\_segfree (execute\_segfree):** Converts byte-rounded \[va, va \+ len) spans into \[vpn\_start, page\_count), waits out any overlapping RetryAfterEviction, clears every holder's leaf PTEs in one pass and flushes eagerly (an explicit syscall: D-08; a window it cuts is demoted first, plan 17-03), removes resident records, frees physical frames, and revokes swapped slots from the swap index and the store.  Next touch faults through FirstTouchZero, satisfying the segtest zero-fill invariant.  
> 3. **sys\_segdetach / exec / exits (execute\_segdetach):** Unmaps only resident VPNs (a walk of the records that exist) in the detaching process's CR3/TTBR0 — never walking empty multi-gigabyte holes — and on DetachPlan::FinalDrop (the last handle) frees every resident frame and every swapped slot, with no swap writeback I\/O.  

`// port/src/pageout.rs (the engine; plan 17-02 — the plan's sharedfault.rs)`  
`#![no_std]`  
`#![forbid(unsafe_code)]`

`use crate::smp::{epoch_passed, request_epoch}; // D-08: the epoch lives in port/src/smp.rs`  
`use crate::swapindex::{SwapHandle, SwapIndexOps}; // D-07: the separate cold index`  
`use crate::sharedseg::{`  
    `DetachPlan, FaultRoute, FinalDropPlan, PageKey, SharedFlags, SharedId, SharedSegError,`  
    `SharedSegTable, SpanFreeOutcome, PAGES_PER_SUPERPAGE,`  
`};`

`pub const PAGE_SHIFT: usize = 12;`  
`pub const PAGE_SIZE: usize = 1 << PAGE_SHIFT;`

``/// Attached segment descriptor resolved from `Proc.segments.attached` (`port/src/attach.rs`).``  
`#[derive(Copy, Clone, Debug)]`  
`pub struct AttachedSharedDesc {`  
    `pub id: SharedId,`  
    `pub base_va: usize,`  
    `pub top_va: usize,`  
    `pub read_only: bool, // True when attached with SG_RONLY or AttachedReadOnly`  
`}`

`#[derive(Copy, Clone, Debug, PartialEq, Eq)]`  
`pub enum SharedVmError {`  
    `KillReadOnlyWrite, // Caller kills process with "write to a read-only segment"`  
    `OutOfBounds,`  
    `OutOfMemory,`  
    `CorruptSwapState,`  
    `SwapIoFailure,`  
    `StaleSegment,`  
`}`

``/// Ticket state returned by `port/src/inflight.rs` deduplicating concurrent SMP faults.``  
`#[derive(Copy, Clone, Debug, PartialEq, Eq)]`  
`pub enum FaultTicket {`  
    `Leader,`  
    `FollowerResolved,`  
`}`

`pub trait InFlightSyncOps: Send + Sync {`  
    ``/// Returns `Leader` if caller owns resolution for `key`, or parks and returns `FollowerResolved`.``  
    `fn acquire_or_wait(&self, key: PageKey) -> FaultTicket;`  
    ``/// Wakes all followers parked on `key` and removes the ticket.``  
    `fn finish_and_wake(&self, key: PageKey);`  
    ``/// Parks caller until an in-flight `pageout` eviction on `key` commits or aborts.``  
    `fn wait_eviction_turn(&self, key: PageKey);`  
`}`

`pub trait SharedFrameAllocOps: Send + Sync {`  
    ``/// Allocates a zeroed 4 KiB frame (r9: `PageAlloc::alloc_clean`) and marks it active.``  
    ``/// (`pinned` too when `pinned`: MEM-10's pin, in the `pinned` pool of port/src/palloc.rs).``  
    `fn alloc_zeroed_shared(&self, key: PageKey, pinned: bool) -> Result<usize, SharedVmError>;`

    ``/// Allocates a frame for swap-in (overwritten completely before the record is published)``  
    ``/// and marks it active.``  
    `fn alloc_uninit_for_swap(&self, key: PageKey) -> Result<usize, SharedVmError>;`

    ``/// Notes the access on the frame.``  
    `fn mark_frame_accessed(&self, pfn: usize, is_write: bool);`

    ``/// Returns `pfn` to `PageAlloc` (no free_clean pool: a frame returns dirty and the clean pool's refill zeroes it).``  
    `fn free_shared_frame(&self, pfn: usize, key: PageKey);`  
`}`

`pub trait SharedPageCacheOps: Send + Sync {`  
    `// r9: the segment's page map is the resident table, read lock-free; the image page cache  
    `// (port/src/pagecache.rs) holds file pages only (D-01).  No unified PageCache for  
    `// anonymous pages is built.`  
    `fn lookup_page(&self, key: PageKey) -> Option<usize>;`  
    `fn insert_shared_page(&self, key: PageKey, pfn: usize, flags: SharedFlags, dirty: bool);`  
    ``/// Atomically removes `key` and returns its `pfn` if resident.``  
    `fn take_page(&self, key: PageKey) -> Option<usize>;`  
`}`

`pub trait SwapStoreOps: Send + Sync {`  
    ``/// Reads 4096 bytes from `handle` into physical frame `dst_pfn` before PTE installation.``  
    `fn read_page_4k(&self, handle: SwapHandle, dst_pfn: usize) -> Result<(), SharedVmError>;`  
    `fn free_swap_slot(&self, handle: SwapHandle);`  
`}`

`pub trait ArchSharedMmuOps: Send + Sync {`  
    ``/// Installs or upgrades a 4 KiB leaf PTE in `pid`'s live `CR3`/`TTBR0`.``  
    `fn map_caller_leaf_4k(`  
        `&self,`  
        `pid: u32,`  
        `va: usize,`  
        `pfn: usize,`  
        `writable: bool,`  
    `) -> Result<(), SharedVmError>;`

    `/// Not taken (D-06, D-14): plan 17-03's promote_window takes an aligned block at a window's 64th fault,`  
    `/// copies the pages so far and maps one 2 MiB leaf for every holder; nothing is collapsed after the fact.`  
    `/// 512 underlying PFNs are physically 2 MiB-aligned and contiguous. No-op if non-contiguous.`  
    `fn try_promote_caller_2m(&self, pid: u32, superpage_va: usize, writable: bool);`

    ``/// Clears the leaf PTE for `(id, vpn)` in `pid`'s root table (splitting any 2 MiB PMD first),``  
    ``/// returning `(was_mapped, mapped_pfn, active_core_mask)`.``  
    `fn unmap_proc_shared_vpn(&self, pid: u32, id: SharedId, vpn: u32) -> (bool, usize, u64);`

    ``/// Flushes local TLB entry on the calling CPU for `va` during synchronous `segdetach`/`segfree`.``  
    `fn flush_local_va(&self, va: usize);`  
`}`

`pub struct SharedVmEngine<'a, I, A, C, S, W, M> {`  
    `pub segs: &'a SharedSegTable,`  
    `pub epoch: &'a EpochTracker, // r9: port/src/smp.rs's request_epoch / epoch_passed (D-08)`  
    `pub inflight: &'a I,`  
    `pub alloc: &'a A,`  
    `pub cache: &'a C,`  
    `pub swap_idx: &'a S,`  
    `pub swap_store: &'a W,`  
    `pub mmu: &'a M,`  
`}`

`impl<'a, I, A, C, S, W, M> SharedVmEngine<'a, I, A, C, S, W, M>`  
`where`  
    `I: InFlightSyncOps,`  
    `A: SharedFrameAllocOps,`  
    `C: SharedPageCacheOps,`  
    `S: SwapIndexOps,`  
    `W: SwapStoreOps,`  
    `M: ArchSharedMmuOps,`  
`{`  
    ``/// Demand-fault entry invoked by `x86_64/src/fault.rs` and `aarch64/src/fault.rs`.``  
    `pub fn handle_shared_fault(`  
        `&self,`  
        `pid: u32,`  
        `desc: AttachedSharedDesc,`  
        `fault_va: usize,`  
        `is_write: bool,`  
    `) -> Result<(), SharedVmError> {`  
        `if fault_va < desc.base_va || fault_va >= desc.top_va {`  
            `return Err(SharedVmError::OutOfBounds);`  
        `}`  
        `if is_write && desc.read_only {`  
            `return Err(SharedVmError::KillReadOnlyWrite);`  
        `}`

        `let page_va = fault_va & !(PAGE_SIZE - 1);`  
        `let vpn = ((page_va - desc.base_va) >> PAGE_SHIFT) as u32;`  
        `let key = PageKey::from_shared(desc.id, vpn);`

        ``// 1. Fast Path: Single cache-line probe in `Flattened-TPHT` PageCache.``  
        `if let Some(pfn) = self.cache.lookup_page(key) {`  
            `let seg_flags = self`  
                `.segs`  
                `.record_cache_hit_attach(desc.id, pid)`  
                `.map_err(|_| SharedVmError::StaleSegment)?;`  
            `if is_write && seg_flags.contains(SharedFlags::READ_ONLY) {`  
                `return Err(SharedVmError::KillReadOnlyWrite);`  
            `}`  
            `let writable = !desc.read_only && !seg_flags.contains(SharedFlags::READ_ONLY);`  
            `self.alloc.mark_frame_accessed(pfn, is_write);`  
            `return self.mmu.map_caller_leaf_4k(pid, page_va, pfn, writable);`  
        `}`

        `// 2. Slow Path: Deduplicate concurrent sibling faults across SMP cores.`  
        `loop {`  
            `if let FaultTicket::FollowerResolved = self.inflight.acquire_or_wait(key) {`  
                `if let Some(pfn) = self.cache.lookup_page(key) {`  
                    `let seg_flags = self`  
                        `.segs`  
                        `.record_cache_hit_attach(desc.id, pid)`  
                        `.map_err(|_| SharedVmError::StaleSegment)?;`  
                    `let writable = !desc.read_only && !seg_flags.contains(SharedFlags::READ_ONLY);`  
                    `self.alloc.mark_frame_accessed(pfn, is_write);`  
                    `return self.mmu.map_caller_leaf_4k(pid, page_va, pfn, writable);`  
                `}`  
                `continue;`  
            `}`

            ``// Re-check `PageCache` after becoming ticket Leader.``  
            `if let Some(pfn) = self.cache.lookup_page(key) {`  
                `self.inflight.finish_and_wake(key);`  
                `let seg_flags = self`  
                    `.segs`  
                    `.record_cache_hit_attach(desc.id, pid)`  
                    `.map_err(|_| SharedVmError::StaleSegment)?;`  
                `let writable = !desc.read_only && !seg_flags.contains(SharedFlags::READ_ONLY);`  
                `self.alloc.mark_frame_accessed(pfn, is_write);`  
                `return self.mmu.map_caller_leaf_4k(pid, page_va, pfn, writable);`  
            `}`

            `let route = match self.segs.prepare_fault(desc.id, vpn, pid) {`  
                `Ok(r) => r,`  
                `Err(_) => {`  
                    `self.inflight.finish_and_wake(key);`  
                    `return Err(SharedVmError::StaleSegment);`  
                `}`  
            `};`

            `match route {`  
                `FaultRoute::WaitEvictionInFlight { key: ev_key } => {`  
                    `self.inflight.finish_and_wake(key);`  
                    `self.inflight.wait_eviction_turn(ev_key);`  
                    `continue;`  
                `}`

                `FaultRoute::ResidentInCache { flags, .. } => {`  
                    `if is_write && flags.contains(SharedFlags::READ_ONLY) {`  
                        `self.inflight.finish_and_wake(key);`  
                        `return Err(SharedVmError::KillReadOnlyWrite);`  
                    `}`  
                    `if let Some(pfn) = self.cache.lookup_page(key) {`  
                        `self.inflight.finish_and_wake(key);`  
                        `let writable = !desc.read_only && !flags.contains(SharedFlags::READ_ONLY);`  
                        `self.alloc.mark_frame_accessed(pfn, is_write);`  
                        `return self.mmu.map_caller_leaf_4k(pid, page_va, pfn, writable);`  
                    `}`  
                    `// Eviction committed right before lookup; retry loop to take SwapIn arm.`  
                    `self.inflight.finish_and_wake(key);`  
                    `continue;`  
                `}`

                `FaultRoute::FirstTouchZero { flags, .. } => {`  
                    `if is_write && flags.contains(SharedFlags::READ_ONLY) {`  
                        `self.inflight.finish_and_wake(key);`  
                        `return Err(SharedVmError::KillReadOnlyWrite);`  
                    `}`  
                    `let pinned = flags.contains(SharedFlags::PINNED_DMA);`  
                    `let pfn = match self.alloc.alloc_zeroed_shared(key, pinned) {`  
                        `Ok(p) => p,`  
                        `Err(e) => {`  
                            `self.inflight.finish_and_wake(key);`  
                            `return Err(e);`  
                        `}`  
                    `};`  
                    `self.cache.insert_shared_page(key, pfn, flags, true);`  
                    `let promo = self.segs.complete_fault(desc.id, vpn, pid, false);`  
                    `self.inflight.finish_and_wake(key);`

                    `let writable = !desc.read_only && !flags.contains(SharedFlags::READ_ONLY);`  
                    `self.mmu.map_caller_leaf_4k(pid, page_va, pfn, writable)?;`  
                    `// r9: not here — promotion is plan 17-03's, at a window's 64th fault, before the leaf is mapped.`  
                    `if let Ok(SuperpagePromotion::Promote2M { base_vpn }) = promo {`  
                        `let super_va = desc.base_va + ((base_vpn as usize) << PAGE_SHIFT);`  
                        `self.mmu.try_promote_caller_2m(pid, super_va, writable);`  
                    `}`  
                    `return Ok(());`  
                `}`

                `FaultRoute::SwapIn { flags, .. } => {`  
                    `if is_write && flags.contains(SharedFlags::READ_ONLY) {`  
                        `self.inflight.finish_and_wake(key);`  
                        `return Err(SharedVmError::KillReadOnlyWrite);`  
                    `}`  
                    `let Some(swap_handle) = self.swap_idx.remove_swap(key) else {`  
                        `self.inflight.finish_and_wake(key);`  
                        `return Err(SharedVmError::CorruptSwapState);`  
                    `};`  
                    `let pfn = match self.alloc.alloc_uninit_for_swap(key) {`  
                        `Ok(p) => p,`  
                        `Err(e) => {`  
                            `let _ = self.swap_idx.insert_swap(key, swap_handle);`  
                            `self.inflight.finish_and_wake(key);`  
                            `return Err(e);`  
                        `}`  
                    `};`  
                    `if let Err(e) = self.swap_store.read_page_4k(swap_handle, pfn) {`  
                        `let _ = self.swap_idx.insert_swap(key, swap_handle);`  
                        `self.alloc.free_shared_frame(pfn, key);`  
                        `self.inflight.finish_and_wake(key);`  
                        `return Err(e);`  
                    `}`

                    `// Swap block consumed into DRAM; release backing slot immediately.`  
                    `self.swap_store.free_swap_slot(swap_handle);`  
                    `self.cache.insert_shared_page(key, pfn, flags, is_write);`  
                    `let promo = self.segs.complete_fault(desc.id, vpn, pid, true);`  
                    `self.inflight.finish_and_wake(key);`

                    `let writable = !desc.read_only && !flags.contains(SharedFlags::READ_ONLY);`  
                    `self.mmu.map_caller_leaf_4k(pid, page_va, pfn, writable)?;`  
                    `// r9: as above — not here.`  
                    `if let Ok(SuperpagePromotion::Promote2M { base_vpn }) = promo {`  
                        `let super_va = desc.base_va + ((base_vpn as usize) << PAGE_SHIFT);`  
                        `self.mmu.try_promote_caller_2m(pid, super_va, writable);`  
                    `}`  
                    `return Ok(());`  
                `}`  
            `}`  
        `}`  
    `}`

    ``/// Syscall 32 (`sys_segfree`) handler for shared segments: clears leaves across all holders,``  
    `/// batches TLB epoch invalidation, frees resident PFNs, and revokes swapped slots.`  
    `pub fn execute_segfree(`  
        `&self,`  
        `desc: AttachedSharedDesc,`  
        `va_rounded: usize,`  
        `len_rounded: usize,`  
    `) -> Result<(), SharedVmError> {`  
        `if va_rounded < desc.base_va || va_rounded.saturating_add(len_rounded) > desc.top_va {`  
            `return Err(SharedVmError::OutOfBounds);`  
        `}`  
        `if len_rounded == 0 {`  
            `return Ok(());`  
        `}`

        `let vpn_start = ((va_rounded - desc.base_va) >> PAGE_SHIFT) as u32;`  
        `let page_count = (len_rounded >> PAGE_SHIFT) as u32;`

        `let plan = loop {`  
            `match self.segs.free_span(desc.id, vpn_start, page_count) {`  
                `Ok(SpanFreeOutcome::Ready(plan)) => break plan,`  
                `Ok(SpanFreeOutcome::RetryAfterEviction { blocking_key }) => {`  
                    `self.inflight.wait_eviction_turn(blocking_key);`  
                `}`  
                `Err(SharedSegError::SpanOutOfBounds) => return Err(SharedVmError::OutOfBounds),`  
                `Err(_) => return Err(SharedVmError::StaleSegment),`  
            `}`  
        `};`

        `// 1. Clear resident leaf PTEs across all attached processes, flush local VA, and reclaim PFNs.`  
        `for vpn in plan.freed_resident_vpns.iter() {`  
            `let key = PageKey::from_shared(plan.id, vpn);`  
            `let mut combined_cores = 0u64;`

            `for &holder_pid in plan.attached_pids.as_slice() {`  
                `let (was_mapped, _pfn, cores) =`  
                    `self.mmu.unmap_proc_shared_vpn(holder_pid, plan.id, vpn);`  
                `if was_mapped {`  
                    `combined_cores |= cores;`  
                `}`  
            `}`  
            `self.mmu`  
                `.flush_local_va(desc.base_va + ((vpn as usize) << PAGE_SHIFT));`

            `if let Some(pfn) = self.cache.take_page(key) {`  
                `if combined_cores != 0 {`  
                    `let _ = self.tlb.stage_invalidation(combined_cores, pfn as u32);`  
                `}`  
                `self.alloc.free_shared_frame(pfn, key);`  
            `}`  
        `}`

        ``// 2. Revoke swapped VPNs from `SwapIndex` and release their swap backing slots.``  
        `for vpn in plan.freed_swapped_vpns.iter() {`  
            `let key = PageKey::from_shared(plan.id, vpn);`  
            `if let Some(handle) = self.swap_idx.remove_swap(key) {`  
                `self.swap_store.free_swap_slot(handle);`  
            `}`  
        `}`

        `Ok(())`  
    `}`

    ``/// Syscall 31 (`sys_segdetach`), `exec` `SG_CEXEC` teardown, and process `exits` cleanup.``  
    `pub fn execute_segdetach(`  
        `&self,`  
        `pid: u32,`  
        `desc: AttachedSharedDesc,`  
    `) -> Result<(), SharedVmError> {`  
        `let plan = self`  
            `.segs`  
            `.detach(desc.id, pid)`  
            `.map_err(|_| SharedVmError::StaleSegment)?;`

        `match plan {`  
            `DetachPlan::PartialDetach { resident_vpns } => {`  
                `// Only touch resident VPNs—skips unallocated holes in multi-GiB segments in O(runs).`  
                `for vpn in resident_vpns.iter() {`  
                    `let (was_mapped, pfn, cores) =`  
                        `self.mmu.unmap_proc_shared_vpn(pid, desc.id, vpn);`  
                    `if was_mapped {`  
                        `self.mmu`  
                            `.flush_local_va(desc.base_va + ((vpn as usize) << PAGE_SHIFT));`  
                        `if cores != 0 {`  
                            `let _ = self.tlb.stage_invalidation(cores, pfn as u32);`  
                        `}`  
                    `}`  
                `}`  
                `Ok(())`  
            `}`

            `DetachPlan::FinalDrop(FinalDropPlan {`  
                `id,`  
                `resident_vpns,`  
                `swapped_vpns,`  
                `..`  
            `}) => {`  
                `for vpn in resident_vpns.iter() {`  
                    `let key = PageKey::from_shared(id, vpn);`  
                    `let (was_mapped, _mapped_pfn, cores) =`  
                        `self.mmu.unmap_proc_shared_vpn(pid, id, vpn);`  
                    `if was_mapped {`  
                        `self.mmu`  
                            `.flush_local_va(desc.base_va + ((vpn as usize) << PAGE_SHIFT));`  
                    `}`  
                    `if let Some(pfn) = self.cache.take_page(key) {`  
                        `if cores != 0 {`  
                            `let _ = self.tlb.stage_invalidation(cores, pfn as u32);`  
                        `}`  
                        `self.alloc.free_shared_frame(pfn, key);`  
                    `}`  
                `}`

                `for vpn in swapped_vpns.iter() {`  
                    `let key = PageKey::from_shared(id, vpn);`  
                    `if let Some(handle) = self.swap_idx.remove_swap(key) {`  
                        `self.swap_store.free_swap_slot(handle);`  
                    `}`  
                `}`  
                `Ok(())`  
            `}`  
        `}`  
    `}`  
`}`

## **6\. Architecture-Specific Trap & Syscall Integration (x86\_64/ & aarch64/)**

Both architectures share identical port::attach arithmetic (Plan 09-05 / fcb52eb: attr and len masked to 32 bits on the syscall boundary) and delegate shared-segment operations directly to SharedVmEngine.

### **A. x86\_64/src/fault.rs & aarch64/src/fault.rs Hook**

> 1. **Locate Segment:** After checking text, data, bss, and stack, find the `AttachedSeg` whose span contains the fault (port/src/attach.rs: the listing's `find\_containing` is r9's `span\_within`).  
> 2. **Decode Write Syndrome:**  
   * x86\_64: let is\_write \= (error\_code & PF\_ERR\_WRITE) \!= 0;  
   * aarch64: let is\_write \= ec \== EC\_DATA\_ABORT\_LOWER && EsrEl1IssDataAbort(esr).wnr();  
> 3. **Dispatch Shared Class:**  
>    `if let Some(shared_id) = seg_entry.segment { // r9: AttachedSeg.segment: Option<SharedId>`  
>        `let desc = AttachedSharedDesc {`  
>            `id: shared_id,`  
>            `base_va: seg_entry.base,`  
>            `top_va: seg_entry.top,`  
>            `read_only: seg_entry.attr.contains(AttachAttr::SG_RONLY),`  
>        `};`  
>        `match shared_vm_engine().handle_shared_fault(current_pid, desc, fault_va, is_write) {`  
>            `Ok(()) => {`  
>                `// r9: nothing to drain here — a CPU acks the epoch at its table reload or its tick (D-08)`  
>                `// (the plan's drain_local_epoch_tlb is that ack)`  
>                `return;`  
>            `}`  
>            `Err(SharedVmError::KillReadOnlyWrite) => {`  
>                `kill_current_proc("write to a read-only segment");`  
>                `return;`  
>            `}`  
>            `Err(_) => {`  
>                `kill_current_proc("sys: bad address in shared segment");`  
>                `return;`  
>            `}`  
>        `}`  
>    `}`

> 4. **Syscall Buffer Write Refusal (validate-then-deref):** In x86\_64 / aarch64 kernel user-buffer copy helpers (copyout / sys\_read target validation), reject writes into any AttachedSharedDesc where read\_only \=\= true with Errstr(\"write to a read-only segment\"), preserving the 09-05 segtest contract (the mapping log is untouched: it records resident mappings).  

### **B. sys\_segattach (30), sys\_segdetach (31), and sys\_segfree (32)**

> * **sys\_segattach(attr\_raw, class\_ptr, va, len\_raw):**  
  1. Mask attr \= (attr\_raw as u32) and len \= (len\_raw as u32) as usize per Plan 9 C 32-bit ABI (fcb52eb).  
  2. Compute page-rounded \[base\_va, top\_va) via `port::attach::attach` (the listing's `place\_segment`).  
>   3. When class is \"shared\": the segment takes a slot of `SHARED\_SEGMENTS` and the handle is stored in `AttachedSeg.segment` — **zero** eager frame allocations, and no mapping-log record until a page is touched.  (A \#M / \#G / \#V ring attachment is not in Phase 17.)  
> * **sys\_segdetach(va):**  
  1. Remove matching entry from proc.segments.attached.  
  2. For a shared segment, call shared\_vm\_engine().execute\_segdetach(current\_pid, desc) and return 0.  
> * **sys\_segfree(va, len\_raw):**  
  1. Mask len \= (len\_raw as u32) as usize, round the span via `port::attach::span\_within` (the listing's `round\_free\_span`).  
  2. For a shared segment, call shared\_vm\_engine().execute\_segfree(desc, va\_rounded, len\_rounded).  
> * **rfork(RFPROC) & sys\_exec:**  
  * On fork: the child's list carries the handle, and the log walk shares the pages resident in the parent (plan 09-05b); a page neither has touched appears at its first touch by whichever holder touches it.  Swapped pages are aliased at the fork (17-02, section G).  
  * On exec: partition the attached list via `port::attach::partition\_for\_exec` (the listing's `split\_for\_exec`).  Release the handles of SG\_CEXEC or image-overlapping entries and keep the rest, whose pages fault back from the segment's map or the swap index on demand.  

## **7\. The Pager's Eviction (port/src/pageout.rs — Plan r9 v3.0 Clean I\/O)**

The pager — a kernel process (D-05, D-16), in `port/src/pageout.rs` — pages out in two passes  
around the epoch of `port/src/smp.rs` (D-08: zero IPIs, each CPU acknowledging at its table  
reload or its tick), so the store's `write\_page\_4k` never races with a live user write from  
any CR3/TTBR0 sibling.  The listing's `MultiCr3Evictor` and `EpochTlbTracker` are this engine's  
names in the plan.  
`// port/src/pageout.rs (v3.0 Hardware-MMU-Only Swap Writeout Excerpt)`  
`pub trait SwapStoreWriteOps: Send + Sync {`  
    ``/// Writes clean 4096-byte physical frame `pfn` to swap backing storage after TLB quiescence.``  
    `fn write_page_4k(&self, pfn: usize) -> Result<SwapHandle, PagerError>;`  
    `fn free_swap_slot(&self, handle: SwapHandle);`  
`}`

> 1. **Select:** A hand over an owner's records, with the hardware accessed bit for the second chance (17-02, section E); the faulting process's own pages first when the fault path reclaims (D-10).  (`Evictable \= Dirty \\ (Pinned \| Active)` is `PageAlloc`'s rule for *free dirty frames*, not for anonymous pages.)  
> 2. **Resolve:** The key comes from the record itself (no `frame\_meta`: an owner's record names its page and frame), and `SHARED\_SEGS.begin\_eviction(id, vpn)` snapshots the holders without holding the table's lock across `PROC\_TABLE`.  
> 3. **Multi-CR3 PTE Clear & Cluster-Wide Second Chance:** Calls mmu.unmap\_shared\_leaf(pid, id, vpn, pfn) for every pid in AttachedPids. If *any* sibling had PTE\_ACCESSED \== 1, calls abort\_eviction, restores pfn to active\_pool, wakes inflight(key), and aborts eviction.  
> 4. **Zero-IPI Epoch Barrier:** `request_epoch()` bumps the sequence and sends nothing.  r9 has no PCIDs and no ASIDs, so a table reload is a full flush: each CPU acknowledges at its context switch or its tick, and the frame waits in a quarantine until every CPU has (D-08).  
> 5. **Quiescent Commit (drain\_quiescent\_writeouts):** Once `epoch\_passed(target\_epoch)` holds:  
   * Removes the page's record from the owner's map.  
   * Writes pfn via SwapStoreWriteOps::write\_page\_4k(pfn) and inserts (key, swap\_handle) into the SwapIndex (the growing frame-backed table).  
   * Calls SHARED\_SEGS.commit\_eviction(id, vpn):  
     * EvictCommit::SwappedOut: returns pfn to `PageAlloc`, wakes inflight(key).  
     * EvictCommit::PageFreedDuringWriteout \| SegmentDestroyed: immediately revokes the key from the SwapIndex, frees swap\_handle, releases pfn to `PageAlloc`, and wakes inflight(key).  

## **8\. Phased Execution & Gate Verification Checklist**

> The implementation is three plans of Phase 17
> (`.planning/phases/17-memory-reclaim-eviction-swap-large-pages/`, D-15).  What follows maps this
> document onto them; where a step below was the plan's own and is not taken, it says so.
>
> 1. **Step 1 — the sweep and the index: plan 17-01, then plan 17-02 tasks 4 and 5.**
>   * Not taken as written: no entry flag stops a home\-slot eviction of anonymous entries (no
>     table sweeps them), and the index is not a chained table.  The clock sweep is built for the
>     image page cache; the swap index is on the growing frame-backed table.
>   * *Gate:* `cargo test \-p ds` and `\-p port`: a page touched since its block was last swept is
>     not chosen while an older one shares the block; the index grows from two frames and reads
>     lock\-free.
> 2. **Step 2 — the engine: plan 17-02 tasks 1 to 7.**
>   * The kernel process (`port/src/kproc.rs`), the epoch (`port/src/smp.rs`), the store
>     (`port/src/swap.rs`), the engine and the pager (`port/src/pageout.rs`), `#c/swap` — each new
>     `port/` module \#\!\[forbid(unsafe\_code)\].
>   * Not taken: `frame\_meta`, and any 1.25 sizing of the page cache.
>   * *Gate:* `cargo test \-p port` passing multi\-CR3 second\-chance rescue, epoch\-deferred
>     swap\-out, `segfree` mid\-eviction cancel, and final\-release leak checks.
> 3. **Step 3 — the architectures: plan 17-02 task 7 and plan 17-03 tasks 3 to 6.**
>   * The architecture\-local page maps of `e35cfe0` and `48f803d` stay as the resident records;
>     `ProcLog` and `SHARED\_PAGES` stay and shrink as pages move to swap (D-07) — the plan's
>     "remove completely" is not taken.
>   * *Gate:* the std gate (boot\-r9\-std\-x64, its forty stages today) and the aarch64 smoke gate
>     unchanged.
> 4. **Step 4 — SMP Shared Eviction Stress Gate (\-smp 2): plan 17-02 task 10 and plan 17-03 task 7.**
>   * `swapstress` and `bigblock`, raw programs in the chain image: private and shared anonymous
>     memory dirtied past the managed frames, half of it incompressible, verified page by page,
>     `#c/swap` empty after the exit; a window's 64th fault, a whole block out and back, a demotion
>     by `segfree`.  A `PINNED\_DMA` ring is not in Phase 17.
