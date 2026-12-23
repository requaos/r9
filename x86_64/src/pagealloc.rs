/// Build the direct map from reserved low memory before seeding the portable
/// allocator from Multiboot type-1 ranges. Keep uncovered edges, ACPI tables,
/// reserved memory, boot tables and stack slots out of the free pool. Every
/// managed frame must be reachable for zeroing.
///
/// Ordinary allocations can reclaim image pages and anonymous memory.
/// Page-out metadata uses the non-evicting path to avoid recursive reclaim.
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

use port::mem::{PhysAddr, PhysRange};
use port::pagealloc::PageAllocError;
use port::numa::{DomainHint, DomainId};
use port::palloc::{self as palloc, FRAME_SIZE, PageAlloc};
use port::pagecache::PageCache;

use crate::platform::q35::mb2::{self, Facts};

/// The most type-1 ranges the seeding considers: the firmware map's own
/// cap (mb2::MAX_RANGES).
const MAX_AVAIL: usize = mb2::MAX_RANGES;

/// The portable Roaring frame allocator.  Its internal pool state
/// runs under an `IrqSpinLock` at `LockRank::PageAlloc` (70).  Constructed
/// at boot because the Roaring/`Vec` pools are not `const`.
static PAGE_ALLOC: AtomicPtr<PageAlloc> = AtomicPtr::new(core::ptr::null_mut());

/// The live allocator (boot installs it before any `allocate_physpage`).
fn page_alloc() -> &'static PageAlloc {
    let ptr = PAGE_ALLOC.load(Ordering::Acquire);
    assert!(!ptr.is_null(), "pagealloc: allocate before init_page_allocator");
    // SAFETY: `init_page_allocator` stores a `Box::into_raw` pointer exactly
    // once at boot and never frees it; the `'static` borrow is valid.
    unsafe { &*ptr }
}

/// Frames handed out and not yet returned, for `usage_bytes()`.
static ALLOCATED_FRAMES: AtomicUsize = AtomicUsize::new(0);

/// One-shot boot marker guard (the marker prints after the console exists).
static PALLOC_INFO_LOGGED: AtomicBool = AtomicBool::new(false);

/// Frame-backed image page cache. Its table grows on demand outside the
/// kernel heap.
static PAGE_CACHE: PageCache<crate::maplog::ArchFrames> = PageCache::new();

/// The live image page cache.  Always there in the kernel; `None` in a
/// host test, which has no page allocator to take the table's frames from
/// (the cache is `port`'s to test, on heap pages).
pub fn page_cache() -> Option<&'static PageCache<crate::maplog::ArchFrames>> {
    if cfg!(test) {
        return None;
    }
    Some(&PAGE_CACHE)
}

/// Why the seeding failed: the frame allocator's error, and — when the
/// direct map is what failed — its own words.  The caller prints it once
/// the console is up (the seeding runs before anything can print).
#[derive(Debug)]
pub struct InitError {
    kind: PageAllocError,
    detail: Option<&'static str>,
}

impl InitError {
    fn alloc(kind: PageAllocError) -> InitError {
        InitError { kind, detail: None }
    }
}

impl core::fmt::Display for InitError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{:?}", self.kind)?;
        if let Some(detail) = self.detail {
            write!(f, ": {detail}")?;
        }
        Ok(())
    }
}

/// Round a physical address down to a frame boundary.
fn floor_frame(addr: u64) -> u64 {
    addr & !(FRAME_SIZE as u64 - 1)
}

/// Round a physical address up to a frame boundary (saturating).
fn ceil_frame(addr: u64) -> u64 {
    floor_frame(addr.saturating_add(FRAME_SIZE as u64 - 1))
}

/// A cursor over low RAM for the kernel's own boot reservations.  Each
/// one takes the lowest span that is aligned as asked, lies inside ONE
/// available range, starts at or above the kernel image and every
/// earlier reservation, and stays below the first gibibyte — the RAM
/// the boot tables already reach at KZERO, so a reservation needs no
/// page table of its own.  None when no range has room: the boot then
/// fails loudly rather than starting without it.
struct LowRam<'a> {
    avail: &'a [(u64, u64)],
    next: u64,
}

impl<'a> LowRam<'a> {
    fn new(avail: &'a [(u64, u64)], kernel_phys_end: u64) -> LowRam<'a> {
        LowRam { avail, next: ceil_frame(kernel_phys_end) }
    }

    /// Reserve `bytes` at an address that is a multiple of `align`;
    /// the span's start.
    fn reserve(&mut self, bytes: u64, align: u64) -> Option<u64> {
        let start = self.avail.iter().find_map(|&(lo, end)| {
            let start = lo.max(self.next).div_ceil(align) * align;
            let end = end.min(crate::proc::KZERO_MAP_LIMIT);
            start.checked_add(bytes).filter(|&top| top <= end).map(|_| start)
        })?;
        self.next = start + bytes;
        Some(start)
    }
}

/// Seed the Roaring pools from the mb2 type-1 map, build the direct map
/// of the RAM above the first gibibyte, and create the image page cache.
/// `kernel_phys_end` is the physical end of the kernel image (the `end`
/// link symbol's VA minus KZERO).  Everything from physical 0 up to that
/// end is marked used in one range.
///
/// Returns Err when the map declares no type-1 range at all, or when a
/// kernel reservation or the direct map cannot be made — the caller
/// prints that loudly once the console is up (there is nothing to boot
/// on).
pub fn init_page_allocator(facts: &Facts, kernel_phys_end: u64) -> Result<(), InitError> {
    // Collect and sort the type-1 ranges: GRUB passes the BIOS e820 order
    // through, which is NOT address-sorted.
    let mut avail = [(0u64, 0u64); MAX_AVAIL];
    let mut navail = 0;
    for r in facts.available_ranges() {
        if navail == MAX_AVAIL {
            return Err(InitError::alloc(PageAllocError::OutOfBounds));
        }
        avail[navail] = (r.base, r.base + r.len);
        navail += 1;
    }
    if navail == 0 {
        return Err(InitError::alloc(PageAllocError::OutOfBounds));
    }
    avail[..navail].sort_unstable_by_key(|r| r.0);

    // The seeding span: first type-1 start to last type-1 end.
    let span_start = avail[0].0;
    let mut span_end = avail[0].1;
    for r in &avail[1..navail] {
        if r.1 > span_end {
            span_end = r.1;
        }
    }
    // The palloc contract is PAGE-GRANULAR ranges: every span and used
    // range must be FRAME_SIZE-aligned (init_ranges returns
    // MisalignedAddr otherwise).  The firmware map is byte-accurate — the
    // first type-1 range ends at 0x9FC00 (the EBDA boundary), which is not
    // a page multiple — so align at the boundary: floor the available
    // span's ends (never claim a partial page is fully free) and grow
    // every used range outward (never leave a used byte in a free page).
    // Conservative in both directions, exact in page terms.
    let span_start = floor_frame(span_start);
    let span_end = floor_frame(span_end);
    if span_end <= span_start {
        return Err(InitError::alloc(PageAllocError::OutOfBounds));
    }
    let span = PhysRange::with_end(span_start, span_end);

    // The kernel's own reservations in low RAM, in order: the
    // kernel-stack arena (kstack.rs: MAX_PROCS contiguous slots,
    // withheld from the pools like the kernel image; 2 MiB-aligned so
    // the kernel alias can be split around it and a guard page left
    // below every stack), the page-table pages that split takes, then
    // the direct map's table pages — bounded before anything is built,
    // so exactly what each takes is withheld below and the rest returns
    // to the pools.
    let mut low = LowRam::new(&avail[..navail], kernel_phys_end);
    let arena_bytes = crate::kstack::arena_bytes();
    let arena_base = low
        .reserve(arena_bytes, 2 << 20)
        .ok_or(PageAllocError::OutOfBounds)
        .map_err(InitError::alloc)?;
    let guard_bytes = crate::directmap::guard_table_pages(arena_bytes) as u64 * FRAME_SIZE as u64;
    let guard_lo = low
        .reserve(guard_bytes, FRAME_SIZE as u64)
        .ok_or(PageAllocError::OutOfBounds)
        .map_err(InitError::alloc)?;
    let table_bytes = crate::directmap::table_pages_bound(navail, span_end) as u64 * FRAME_SIZE as u64;
    let table_lo = low
        .reserve(table_bytes, FRAME_SIZE as u64)
        .ok_or(PageAllocError::OutOfBounds)
        .map_err(InitError::alloc)?;

    // The direct map of the RAM above the first gibibyte (directmap.rs),
    // built BEFORE the seeding: its table pages come from the
    // reservation above, and the RAM it cannot reach is withheld below
    // like the kernel image — a frame is never handed out that the
    // kernel has no address for.
    #[cfg(not(test))]
    let (beyond_map, table_pages) = crate::directmap::init(
        crate::proc::boot_pml4_pa(),
        &avail[..navail],
        (table_lo, table_lo + table_bytes),
    )
    .map_err(|detail| InitError { kind: PageAllocError::OutOfBounds, detail: Some(detail) })?;
    #[cfg(test)]
    let (beyond_map, table_pages): (alloc::vec::Vec<PhysRange>, usize) = (alloc::vec::Vec::new(), 0);

    // The used set: [0, kernel_phys_end) first, then the gaps between the
    // type-1 ranges (every non-type-1 entry and undeclared hole inside the
    // span lands in a gap — that keeps them out of the pool), then the
    // kernel-stack arena, the table pages the map took, and the RAM the
    // map cannot reach.
    let mut used: Vec<PhysRange> = Vec::new();
    used.push(PhysRange::with_end(0, ceil_frame(kernel_phys_end)));
    let mut prev_end = span_start;
    for r in &avail[..navail] {
        let (start, end) = *r;
        if start > prev_end {
            used.push(PhysRange::with_end(floor_frame(prev_end), ceil_frame(start)));
        }
        if end > prev_end {
            prev_end = end;
        }
    }
    used.push(PhysRange::with_end(arena_base, arena_base + arena_bytes));
    used.push(PhysRange::with_end(guard_lo, guard_lo + guard_bytes));
    used.push(PhysRange::with_end(table_lo, table_lo + table_pages as u64 * FRAME_SIZE as u64));
    for r in &beyond_map {
        used.push(PhysRange::with_end(floor_frame(r.start().addr()), ceil_frame(r.end().addr())));
    }

    let max_frames = max_frames_from_facts(facts);
    let high_first = high_first_from_facts(facts);
    let block_reserve = block_reserve_from_facts(facts);
    let topology = {
        #[cfg(not(test))]
        {
            let acpi = crate::platform::q35::acpi::discover(
                &crate::platform::q35::acpi::IdentityMem,
                facts.acpi_root,
            );
            let bsp_apic_id = crate::cpu::cpuid(1, 0).1 >> 24;
            crate::smp::numa_topology(&acpi, bsp_apic_id)
        }
        #[cfg(test)]
        {
            None
        }
    };
    let alloc = alloc::boxed::Box::new(PageAlloc::new());
    match topology {
        Some(topology) => alloc
            .init_ranges_with_topology(span, used.iter().cloned(), max_frames, &topology)
            .map_err(InitError::alloc)?,
        None => alloc.init_ranges(span, used.iter().cloned(), max_frames).map_err(InitError::alloc)?,
    }
    if high_first {
        alloc.set_high_first();
    }
    if let Some(blocks) = block_reserve {
        alloc.set_block_reserve(blocks);
    }
    PAGE_ALLOC.store(alloc::boxed::Box::into_raw(alloc), Ordering::Release);

    // The page cache's reclaim hooks and its cap: the
    // hooks it reclaims with on its own — a pin's test and a frame's return
    // — and one home block per twelve managed frames for the table, rounded
    // down to a power of two: the home slots at the load where the table
    // doubles holding every frame the machine has.  Set before the first
    // insert; the cap is refused once a table is built.
    port::pagecache::set_reclaim_hooks(port::pagecache::ReclaimHooks {
        is_pinned,
        free_frame: |pa| {
            if let Err(err) = deallocate_physpage(pa) {
                port::println!("pagealloc: a swept page's frame {:#x}: {err:?}", pa.addr());
            }
        },
    });
    let cap = port::pagecache::cache_cap_for(page_alloc().total_managed());
    if let Err(error) = PAGE_CACHE.set_max_blocks(cap) {
        port::println!("pagealloc: the page cache's cap of {cap} blocks: {error:?}");
    }
    // The guard page below every kernel stack, then the arena itself
    // (its zeroing runs through the split alias: the proof every page
    // but the guards is still reachable).
    #[cfg(not(test))]
    crate::kstack::arm(arena_base, (guard_lo, guard_lo + guard_bytes))
        .map_err(|detail| InitError { kind: PageAllocError::OutOfBounds, detail: Some(detail) })?;
    #[cfg(not(test))]
    crate::kstack::init(arena_base);

    // The High-Water Pager: seed the clean pool to its target before the
    // first allocation.
    let _ = page_alloc().refill_clean_pool(zero_frame);

    Ok(())
}

/// The `palloc_high_first=1` token from the mb2 command line: the pools hand
/// the machine's highest frames out first (SCALE-AUDIT M12's leg).
fn high_first_from_facts(facts: &Facts) -> bool {
    core::str::from_utf8(facts.cmdline()).map(palloc::high_first_bootarg).unwrap_or(false)
}

/// Parse `palloc_max_frames=<N>` from the mb2 command line (the small-memory
/// pressure gate).  An absent or malformed token leaves the allocator
/// managing all usable RAM.
fn max_frames_from_facts(facts: &Facts) -> Option<usize> {
    core::str::from_utf8(facts.cmdline())
        .ok()
        .and_then(palloc::parse_max_frames_bootarg)
}

/// Parse `block_reserve=<N>` from the mb2 command line.
fn block_reserve_from_facts(facts: &Facts) -> Option<usize> {
    core::str::from_utf8(facts.cmdline())
        .ok()
        .and_then(palloc::parse_block_reserve_bootarg)
}

/// The live pool cardinalities for `#c/swap` (diagnostics only).  Takes
/// `PAGE_ALLOC` briefly, so callers must not hold it.
pub fn pool_snapshot() -> port::devcons::PoolSnapshot {
    let (clean, dirty, active, pinned) = page_alloc().pool_lens();
    port::devcons::PoolSnapshot { clean, dirty, active, pinned }
}

/// One-shot markers for a large-memory leg's log: the first frame the
/// kernel hands out above 1 GiB (the direct map's first use) and the
/// first above 4 GiB.
static FIRST_ABOVE_1G: AtomicBool = AtomicBool::new(false);
static FIRST_ABOVE_4G: AtomicBool = AtomicBool::new(false);

/// Reserve cushion (frames) kept available for non-evicting swap metadata
/// (`SwapIndex` 64-frame table doubling + `alloc_arena_64k` 16-frame zram
/// arenas + handle-table frames) so an emergency fault reclaim never starves
/// its own index/arena allocation.
const SWAP_RESERVE_FRAMES: usize = 96;

/// Free 4 KiB frames (`clean + dirty`, excluding uncarved 2 MiB blocks).
pub fn free_4k_frames() -> usize {
    let ptr = PAGE_ALLOC.load(Ordering::Acquire);
    if ptr.is_null() {
        return 0;
    }
    let (clean, dirty, _, _) = page_alloc().pool_lens();
    (clean + dirty) as usize
}

/// The consumer-domain placement hint for a fault on the calling CPU.
/// `None` (single-domain/default) keeps the original allocator path.
pub(crate) fn fault_domain_hint() -> DomainHint {
    let ptr = PAGE_ALLOC.load(Ordering::Acquire);
    if ptr.is_null() {
        return DomainHint::NONE;
    }
    page_alloc().domain_hint_for_cpu(port::smp::current_cpu_id())
}

/// Allocate one zeroed physical page, local-first to the calling CPU's
/// domain with remote fallback.
pub fn allocate_physpage() -> Result<PhysAddr, PageAllocError> {
    let local = page_alloc().domain_of_cpu(port::smp::current_cpu_id());
    allocate_physpage_local(local)
}

/// Allocate one zeroed physical page with an explicit consumer-domain hint.
/// A missing hint resolves to the calling CPU's topology domain; a local
/// shortage falls back to remote domains before eviction or OOM.
pub(crate) fn allocate_physpage_in_domain(hint: DomainHint) -> Result<PhysAddr, PageAllocError> {
    let local = hint
        .domain()
        .unwrap_or_else(|| page_alloc().domain_of_cpu(port::smp::current_cpu_id()));
    allocate_physpage_local(local)
}

fn allocate_physpage_local(local: DomainId) -> Result<PhysAddr, PageAllocError> {
    // Sample the pool once for both the reserve check and the pager wake. If
    // this allocation crosses the target, the periodic check catches the new
    // deficit.
    let below_target = page_alloc().deficit_to_target() > 0;
    if below_target && free_4k_frames() <= SWAP_RESERVE_FRAMES {
        let _ = crate::swap_arch::evict_for_swap_reserve(32);
    }
    let res = page_alloc().alloc_clean_in_domain(
        local,
        zero_frame,
        crate::swap_arch::evict_re_readable_then_anon,
    );
    if below_target {
        port::pageout::wake_pager();
    }
    let pa = res?;
    ALLOCATED_FRAMES.fetch_add(1, Ordering::Relaxed);
    // Printed with no lock held: the pool's went back inside alloc_clean.
    let addr = pa.addr();
    let marker = if addr >= 1u64 << 32 {
        (!FIRST_ABOVE_4G.swap(true, Ordering::Relaxed))
            .then_some("palloc: first frame above 4 GiB handed out")
    } else if addr >= crate::proc::KZERO_MAP_LIMIT {
        (!FIRST_ABOVE_1G.swap(true, Ordering::Relaxed))
            .then_some("palloc: first frame above 1 GiB handed out")
    } else {
        None
    };
    if let Some(line) = marker {
        port::println!("{line}: {addr:#x}");
    }
    Ok(pa)
}

/// Allocate without reclaim. Swap metadata and zram backing allocations must
/// not recurse into the page-out path that requested them.
pub fn allocate_physpage_no_evict() -> Result<PhysAddr, PageAllocError> {
    let pa = page_alloc().alloc_clean_no_evict(zero_frame)?;
    ALLOCATED_FRAMES.fetch_add(1, Ordering::Relaxed);
    Ok(pa)
}

/// Frames needed to restore free memory back to the High-Water target (~15%).
pub fn deficit_to_target() -> usize {
    let ptr = PAGE_ALLOC.load(Ordering::Acquire);
    if ptr.is_null() {
        return 0;
    }
    page_alloc().deficit_to_target()
}

/// Total frames managed by `PAGE_ALLOC`.
pub fn total_managed_frames() -> usize {
    let ptr = PAGE_ALLOC.load(Ordering::Acquire);
    if ptr.is_null() {
        return 0;
    }
    page_alloc().total_managed()
}

/// Approximate free frames currently available (`clean + evictable dirty`).
pub fn free_frames_approx() -> usize {
    let ptr = PAGE_ALLOC.load(Ordering::Acquire);
    if ptr.is_null() {
        return 0;
    }
    page_alloc().free_frames_approx()
}

/// Return a physical page to the allocator's dirty pool.
pub fn deallocate_physpage(pa: PhysAddr) -> Result<(), PageAllocError> {
    page_alloc().free_frame(pa)?;
    ALLOCATED_FRAMES.fetch_sub(1, Ordering::Relaxed);
    Ok(())
}

/// Allocate one 2 MiB-aligned, zeroed block of 512 frames.
pub fn allocate_physblock() -> Result<PhysAddr, PageAllocError> {
    let pa = page_alloc().alloc_block(zero_frame)?;
    ALLOCATED_FRAMES.fetch_add(palloc::FRAMES_PER_BLOCK, Ordering::Relaxed);
    Ok(pa)
}

/// Return a live 2 MiB block to the block class.
pub fn deallocate_physblock(base: PhysAddr) -> Result<(), PageAllocError> {
    page_alloc().free_block(base)?;
    ALLOCATED_FRAMES.fetch_sub(palloc::FRAMES_PER_BLOCK, Ordering::Relaxed);
    Ok(())
}

/// Demote a live 2 MiB block in place into 512 active 4 KiB frames.
pub fn demote_physblock(base: PhysAddr) -> Result<(), PageAllocError> {
    page_alloc().demote_block(base)
}

/// Current number of free 2 MiB blocks.
pub fn free_blocks() -> usize {
    let ptr = PAGE_ALLOC.load(Ordering::Acquire);
    if ptr.is_null() {
        return 0;
    }
    page_alloc().free_blocks()
}

/// Live 2 MiB block-class snapshot for `#c/swap`.
#[cfg(dev_exec)]
pub fn block_stats() -> palloc::BlockStats {
    let ptr = PAGE_ALLOC.load(Ordering::Acquire);
    if ptr.is_null() {
        return palloc::block_event_stats();
    }
    page_alloc().block_stats()
}

/// The host tests' pin counts.  No `PageAlloc` is installed there, so the
/// counts live in this thread's set, keyed by a frame's address: the tests'
/// "frames" are host pointers, past `phys_to_pfn`'s bound.
#[cfg(test)]
thread_local! {
    static TEST_PINS: core::cell::RefCell<alloc::collections::BTreeMap<u64, usize>> =
        const { core::cell::RefCell::new(alloc::collections::BTreeMap::new()) };
    /// How many pins this thread's host tests have taken, held or given back.
    static TEST_PINS_TAKEN: core::cell::Cell<u64> = const { core::cell::Cell::new(0) };
}

/// Hold one more pin of the frame at `pa` (a host test's).
#[cfg(test)]
pub(crate) fn test_pin(pa: u64) {
    TEST_PINS_TAKEN.with(|n| n.set(n.get() + 1));
    TEST_PINS.with(|pins| *pins.borrow_mut().entry(pa & !0xfff).or_default() += 1);
}

/// Give back a pin of the frame at `pa` (a host test's).
#[cfg(test)]
pub(crate) fn test_unpin(pa: u64) {
    TEST_PINS.with(|pins| {
        let mut pins = pins.borrow_mut();
        if let Some(count) = pins.get_mut(&(pa & !0xfff)) && *count > 0 {
            *count -= 1;
            if *count == 0 {
                pins.remove(&(pa & !0xfff));
            }
        }
    });
}

/// The pins this thread's host test holds, counted per holder.
#[cfg(test)]
pub(crate) fn test_pins_held() -> usize {
    TEST_PINS.with(|pins| pins.borrow().values().sum())
}

/// How many pins this thread's host tests have taken.
#[cfg(test)]
pub(crate) fn test_pins_taken() -> u64 {
    TEST_PINS_TAKEN.with(|n| n.get())
}

/// Pin the frame at `pa` across a sleep.
#[cfg(not(test))]
pub fn pin_frame(pa: u64) -> Result<(), PageAllocError> {
    page_alloc().pin_frame(palloc::phys_to_pfn(PhysAddr::new(pa))?)
}

/// Release one pin of the frame at `pa` (RAII `PinGuard` Drop).
#[cfg(not(test))]
pub fn unpin_frame(pa: u64) -> Result<(), PageAllocError> {
    page_alloc().unpin_frame(palloc::phys_to_pfn(PhysAddr::new(pa))?)
}

/// Whether a physical page is pinned.  A load: it takes no lock, so it is
/// legal wherever it is called (under `PAGE_CACHE`, Rank 20, as the pager
/// calls it page by page).
#[cfg(not(test))]
pub fn is_pinned(pa: PhysAddr) -> bool {
    let ptr = PAGE_ALLOC.load(Ordering::Acquire);
    if ptr.is_null() {
        return false;
    }
    match palloc::phys_to_pfn(pa) {
        Ok(pfn) => page_alloc().is_pinned(pfn),
        Err(_) => false,
    }
}

/// Pin the frame at `pa` across a sleep: the host tests'
/// count.
#[cfg(test)]
pub fn pin_frame(pa: u64) -> Result<(), PageAllocError> {
    test_pin(pa);
    Ok(())
}

/// Release one pin of the frame at `pa` (RAII `PinGuard` Drop): the host
/// tests' count.
#[cfg(test)]
pub fn unpin_frame(pa: u64) -> Result<(), PageAllocError> {
    test_unpin(pa);
    Ok(())
}

/// Whether a physical page is pinned (a host test's count).
#[cfg(test)]
pub fn is_pinned(pa: PhysAddr) -> bool {
    TEST_PINS.with(|pins| pins.borrow().get(&(pa.addr() & !0xfff)).is_some_and(|&count| count > 0))
}

/// Zero one dirty frame through the kernel's map of RAM (the KZERO alias
/// below the first gibibyte, the direct map above it), so this needs no
/// page-table edit; `phys_ptr_mut` refuses a frame that is in neither.
fn zero_frame(pa: PhysAddr) {
    // SAFETY: `pa` is a managed frame, and the seeding withheld every
    // frame the kernel cannot reach; writing FRAME_SIZE zero bytes is the
    // zero operation.
    unsafe { core::ptr::write_bytes(crate::proc::phys_ptr_mut(pa.addr()), 0, FRAME_SIZE) };
}

/// Take `bytes` of consecutive frames for the kernel heap's next extent
/// (SCALE-AUDIT M6) and return the kernel address of their first byte
/// (the KZERO alias below the first gibibyte, the direct map above it);
/// `None` when no such run is free.  The frames are zeroed — a frame
/// may carry a freed page's bytes, and the heap hands its memory out
/// uninitialized — and counted as allocated.
pub(crate) fn heap_extent(bytes: usize) -> Option<usize> {
    let frames = bytes.div_ceil(FRAME_SIZE);
    let first = page_alloc().take_run(frames)?;
    for frame in 0..frames as u64 {
        zero_frame(PhysAddr::new(first.addr() + frame * FRAME_SIZE as u64));
    }
    ALLOCATED_FRAMES.fetch_add(frames, Ordering::Relaxed);
    Some(crate::proc::phys_ptr_mut(first.addr()) as usize)
}

/// Return a tuple of (bytes used, total bytes available) based on the page
/// allocator, and emit the one-shot `palloc:` boot marker after the console
/// is live.
pub fn usage_bytes() -> (usize, usize) {
    let used_frames = ALLOCATED_FRAMES.load(Ordering::Relaxed);
    let total_frames = page_alloc().total_managed();
    let low_water = page_alloc().low_water_mark();
    // No allocator lock is held here: each accessor takes and releases
    // PAGE_ALLOC (Rank 70) before the UART write.
    if !PALLOC_INFO_LOGGED.swap(true, Ordering::AcqRel) {
        port::println!("palloc: managed_frames={total_frames} low_water={low_water}");
        if page_alloc().high_first() {
            port::println!("palloc: the machine's highest frames are handed out first (palloc_high_first=1)");
        }
    }
    (used_frames.saturating_mul(FRAME_SIZE), total_frames.saturating_mul(FRAME_SIZE))
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::{LowRam, MAX_AVAIL};
    use crate::directmap::{guard_table_pages, table_pages_bound};
    use crate::kstack::SLOT_BYTES;

    /// The arena's reservation alignment: 2 MiB, so the kernel alias can
    /// be split around it.
    const SLOT: u64 = 2 << 20;
    const K: u64 = 4096;

    /// The gate guest's map: the 640 KiB low range, then everything
    /// from 1 MiB to just under 1 GiB.
    fn qavail() -> Vec<(u64, u64)> {
        vec![(0, 0x9fc00), (0x100000, 0x3ffdf000)]
    }

    #[test]
    fn the_stack_arena_goes_above_the_kernel_image_in_2mib_pages() {
        let avail = qavail();
        let mut low = LowRam::new(&avail, 0xcb61001);
        let base = low.reserve(8 << 20, SLOT).unwrap();
        assert_eq!(base % SLOT, 0, "2 MiB-aligned, so the kernel alias can be split around it");
        assert!(base >= 0xcb61001, "never over the kernel image");
        assert_eq!(base, 0x0cc0_0000, "the lowest 2 MiB boundary past the image");
        // The low 640 KiB range has no room above a 200 MiB image.
    }

    #[test]
    fn a_reservation_skips_a_range_that_cannot_hold_it() {
        let avail = [(0x100000, 0x200000), (0x4000000, 0x8000000)];
        let base = LowRam::new(&avail, 0x180000).reserve(8 << 20, SLOT).unwrap();
        assert_eq!(base, 0x4000000, "the first range has 512 KiB; the second holds it");
    }

    #[test]
    fn a_reservation_stays_below_the_alias_ceiling() {
        // A range running past the first gibibyte (0x4000_0000) that the
        // boot tables reach at KZERO: the reservation must fit in the
        // covered part, or fail.
        let avail = [(0x3e000000u64, 0x140000000u64)];
        assert_eq!(LowRam::new(&avail, 0x100000).reserve(16 << 20, SLOT), Some(0x3e000000));
        // A range with only 4 MiB below the ceiling: it would fit
        // without the ceiling.
        let avail = [(0x3fc00000u64, 0x140000000u64)];
        assert!(
            LowRam::new(&avail, 0x100000).reserve(8 << 20, SLOT).is_none(),
            "only 4 MiB is covered"
        );
    }

    #[test]
    fn a_reservation_fails_loudly_when_nothing_fits() {
        assert!(LowRam::new(&[], 0x100000).reserve(8 << 20, SLOT).is_none());
        assert!(LowRam::new(&[(0x100000, 0x200000)], 0x100000).reserve(8 << 20, SLOT).is_none());
    }

    #[test]
    fn reservations_never_overlap_and_follow_the_alignment_asked() {
        // The arena, then page-aligned table pages, then another
        // arena-aligned span: each starts where the last ended, rounded
        // up.
        let avail = [(0x100000u64, 0x4000_0000u64)];
        let mut low = LowRam::new(&avail, 0xcb61001);
        let arena = low.reserve(8 << 20, SLOT).unwrap();
        assert_eq!(arena, 0x0cc0_0000);
        let tables = low.reserve(5 * K, K).unwrap();
        assert_eq!(tables, 0x0d40_0000, "the page after the arena's last");
        let next = low.reserve(SLOT, SLOT).unwrap();
        assert_eq!(next, 0x0d60_0000, "after the five pages, rounded up to 2 MiB");
        // The kernel image itself is never handed out.
        let mut low = LowRam::new(&avail, 0x4000_0000 - K);
        assert!(low.reserve(2 * K, K).is_none(), "one page is left above a kernel ending a page short of the gibibyte");
        assert_eq!(low.reserve(K, K), Some(0x3fff_f000));
    }

    #[test]
    fn the_guard_table_pages_are_one_pd_and_one_pt_per_2mib_of_arena() {
        let bytes = crate::kstack::arena_bytes();
        assert!(bytes.is_multiple_of(2 << 20), "the arena is whole 2 MiB pages");
        assert_eq!(guard_table_pages(bytes), 1 + (bytes >> 21) as usize);
    }

    #[test]
    fn the_table_page_bound_is_two_per_range_plus_one_per_512g() {
        // It only ever bounds a build (directmap.rs pins it against real
        // builds); here: two ranges, RAM under 512 GiB.
        assert_eq!(table_pages_bound(2, 0x19_8000_0000), 5);
        assert_eq!(table_pages_bound(MAX_AVAIL, 512 << 30), 2 * MAX_AVAIL + 2);
    }
}
