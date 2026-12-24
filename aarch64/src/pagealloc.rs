/// Seed the portable frame allocator from DTB memory. Frame zeroing uses a
/// reusable kernel alias. Reclaim tries re-readable pages and then anonymous
/// memory; VM table walks use the non-evicting path so they never take
/// PageCache or run eviction under KernelVm (65).
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};

use crate::vm::Entry;
use crate::vm::PhysPageAllocator;
use crate::vm::RootPageTable;
use crate::vm::RootPageTableType;
use crate::vm::VaMapping;
use crate::vm::VirtPage4K;
use crate::vm::VmTraitImpl;
use port::fdt::DeviceTree;
use port::mem::PhysAddr;
use port::mem::PhysRange;
use crate::param::KZERO;
use port::pagealloc::PageAllocError;
use port::numa::{DomainHint, DomainId};
use port::palloc::{self as palloc, FRAME_SIZE, PageAlloc};
use crate::maplog::ArchFrames;
use port::pagecache::PageCache;
use port::{
    mcslock::{Lock, LockNode},
    mem::PAGE_SIZE_4K,
};

#[cfg(not(test))]
use port::println;

/// The portable Roaring frame allocator.  Its internal pool state
/// runs under an `IrqSpinLock` at `LockRank::PageAlloc` (70).  Constructed at
/// boot because the Roaring/`Vec` pools are not `const`.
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
static PAGE_CACHE: PageCache<ArchFrames> = PageCache::new();

/// The reusable kernel VA used to zero/retarget one frame at a time.
static ZERO_ALIAS_VA: AtomicUsize = AtomicUsize::new(0);
/// 0 = uninitialised, 1 = initialising, 2 = ready.
static ZERO_ALIAS_STATE: AtomicUsize = AtomicUsize::new(0);
/// Serialises the single reusable alias between CPUs.  Unranked: the caller
/// already holds IRQs masked (syscall/trap) or is the single boot CPU, and
/// `PAGE_ALLOC` is never held across `zero_frame`.
static ZERO_ALIAS_LOCK: Lock<()> = Lock::new("palloc_zero_alias", ());

/// Dedicated boot-mapped reusable kernel VA for zero-allocation 4 KiB swap
/// frame and zram arena copies (`vm::retarget_kernel_leaf`).
static SWAP_ALIAS_VA: AtomicUsize = AtomicUsize::new(0);
static SWAP_ALIAS_STATE: AtomicUsize = AtomicUsize::new(0);
static SWAP_ALIAS_LOCK: Lock<()> = Lock::new("palloc_swap_alias", ());

/// The live image page cache.  Always there in the kernel; `None` in a
/// host test, which has no page allocator to take the table's frames from
/// (the cache is `port`'s to test, on heap pages).
pub fn page_cache() -> Option<&'static PageCache<ArchFrames>> {
    if cfg!(test) {
        return None;
    }
    Some(&PAGE_CACHE)
}

/// Seed the Roaring pools from the DTB.
pub fn init_page_allocator(
    dt: &DeviceTree,
    used_ranges: impl Iterator<Item = PhysRange>,
) -> Result<(), PageAllocError> {
    #[cfg(any(platform = "raspi4b", platform = "orangepi5pro"))]
    let (available_mem, bank_holes) = crate::platform::mem::memory_span_and_holes(dt)
        .unwrap_or_else(|err| panic!("error:pagealloc:free_unused_ranges: {err}\n"));
    #[cfg(not(any(platform = "raspi4b", platform = "orangepi5pro")))]
    let (available_mem, bank_holes): (PhysRange, alloc::vec::Vec<PhysRange>) = {
        let Some(available_mem) = dt
            .find_device_type("memory")
            .flat_map(|memory| dt.property_translated_reg_iter(memory).flat_map(|r| r.regblock()))
            .map(|memory| PhysRange::from(&memory))
            .next()
        else {
            panic!("error:pagealloc:free_unused_ranges: can't get memory from dtb\n");
        };
        (available_mem, alloc::vec::Vec::new())
    };

    let max_frames = max_frames_from_dtb(dt);
    let block_reserve = block_reserve_from_dtb(dt);
    let topology = crate::smp::discover_numa(dt);
    let alloc = alloc::boxed::Box::new(PageAlloc::new());
    match topology {
        Some(topology) => alloc.init_ranges_with_topology(
            available_mem,
            bank_holes.into_iter().chain(used_ranges),
            max_frames,
            &topology,
        )?,
        None => alloc.init_ranges(available_mem, bank_holes.into_iter().chain(used_ranges), max_frames)?,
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

    // The High-Water Pager: seed ~15% clean before the first allocation.
    // `zero_frame` establishes the reusable alias on its first call.
    let _ = page_alloc().refill_clean_pool(zero_frame);
    // Pre-map the swap copy alias while memory is plentiful so zram copies
    // never allocate kernel page tables under pressure.
    if let Ok(anchor) = allocate_physpage_no_evict() {
        let _ = ensure_swap_alias(anchor);
        let _ = deallocate_physpage(anchor);
    }

    Ok(())
}

/// Parse `palloc_max_frames=<N>` from DTB `/chosen/bootargs` on the `virt`
/// platform's dev_exec profiles (the small-memory pressure gate).  Every
/// other build leaves the allocator managing all physical RAM: `bootconf`
/// is deliberately gated to `#[cfg(all(platform = "virt", any(test,
/// dev_exec)))]`, so a non-virt `cargo xtask check` or a `--config virt`,
/// `virtpanic`, `virtlowecam` build must not name it.
#[cfg(all(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"), any(test, dev_exec)))]
fn max_frames_from_dtb(dt: &DeviceTree) -> Option<usize> {
    let bootargs = crate::platform::bootconf::read_bootargs(dt);
    core::str::from_utf8(bootargs.as_bytes())
        .ok()
        .and_then(palloc::parse_max_frames_bootarg)
}

#[cfg(not(all(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"), any(test, dev_exec))))]
fn max_frames_from_dtb(_dt: &DeviceTree) -> Option<usize> {
    None
}

#[cfg(all(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"), any(test, dev_exec)))]
fn block_reserve_from_dtb(dt: &DeviceTree) -> Option<usize> {
    let bootargs = crate::platform::bootconf::read_bootargs(dt);
    core::str::from_utf8(bootargs.as_bytes())
        .ok()
        .and_then(palloc::parse_block_reserve_bootarg)
}

#[cfg(not(all(any(platform = "virt", platform = "raspi4b", platform = "orangepi5pro"), any(test, dev_exec))))]
fn block_reserve_from_dtb(_dt: &DeviceTree) -> Option<usize> {
    None
}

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

/// Try to allocate a zeroed physical page, local-first to the calling CPU's
/// domain with remote fallback.  Reclaims re-readable pages (and under swap
/// pressure, anonymous pages) instead of panicking.
pub fn allocate_physpage() -> Result<PhysAddr, PageAllocError> {
    if crate::vm::holding_kernel_vm() {
        return allocate_physpage_no_evict();
    }
    let local = page_alloc().domain_of_cpu(port::smp::current_cpu_id());
    allocate_physpage_local(local)
}

/// Allocate one zeroed physical page with an explicit consumer-domain hint.
/// A missing hint resolves to the calling CPU's topology domain; a local
/// shortage falls back to remote domains before eviction or OOM.
pub(crate) fn allocate_physpage_in_domain(hint: DomainHint) -> Result<PhysAddr, PageAllocError> {
    if crate::vm::holding_kernel_vm() {
        return allocate_physpage_no_evict();
    }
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

/// Temporarily map `pa` at the boot-allocated `SWAP_ALIAS_VA` (zero page-table
/// allocations, zero `KERNEL_VM` lock) and invoke `f(ptr)` for a bounded copy.
pub fn with_swap_alias<R>(pa: PhysAddr, f: impl FnOnce(*mut u8) -> R) -> Option<R> {
    if SWAP_ALIAS_STATE.load(Ordering::Acquire) != 2 {
        let _ = ensure_swap_alias(pa);
    }
    let node = LockNode::new();
    let _guard = SWAP_ALIAS_LOCK.lock(&node);
    if SWAP_ALIAS_STATE.load(Ordering::Acquire) != 2 {
        return None;
    }
    let va = SWAP_ALIAS_VA.load(Ordering::Relaxed);
    crate::vm::retarget_kernel_leaf(va, pa).ok()?;
    Some(f(va as *mut u8))
}

fn ensure_swap_alias(anchor: PhysAddr) -> Option<usize> {
    if SWAP_ALIAS_STATE
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return None;
    }
    let va = crate::vm::next_free_device_page4k().map(anchor);
    let mut physalloc = PhysPageAllocator {};
    let mut vmt = VmTraitImpl {};
    let mapped = crate::vm::kernel_pagetable().map_phys_range(
        &mut physalloc,
        &mut vmt,
        "pallocswap",
        &PhysRange::with_pa_len(anchor, PAGE_SIZE_4K),
        VaMapping::Addr(va),
        Entry::rw_kernel_data(),
        crate::vm::PageSize::Page4K,
        RootPageTableType::Kernel,
    );
    if mapped.is_ok() {
        SWAP_ALIAS_VA.store(va, Ordering::Release);
        SWAP_ALIAS_STATE.store(2, Ordering::Release);
        Some(va)
    } else {
        SWAP_ALIAS_STATE.store(0, Ordering::Release);
        None
    }
}

/// Return a physical page to the allocator's dirty pool.
pub fn deallocate_physpage(pa: PhysAddr) -> Result<(), PageAllocError> {
    page_alloc().free_frame(pa)?;
    ALLOCATED_FRAMES.fetch_sub(1, Ordering::Relaxed);
    Ok(())
}

/// Take a contiguous run for a kernel-heap extent and map it at KZERO+PA.
pub(crate) fn heap_extent(bytes: usize) -> Option<usize> {
    let frames = bytes.div_ceil(FRAME_SIZE);
    if frames == 0 {
        return None;
    }
    let first = page_alloc().take_run(frames)?;
    for frame in 0..frames as u64 {
        let pa = PhysAddr::new(first.addr() + frame * FRAME_SIZE as u64);
        let Ok(alias) = crate::fault::map_kernel_alias(pa) else {
            for rollback in 0..frames as u64 {
                let pa = PhysAddr::new(first.addr() + rollback * FRAME_SIZE as u64);
                let _ = page_alloc().free_frame(pa);
            }
            return None;
        };
        // SAFETY: map_kernel_alias just mapped this exclusively owned frame
        // read/write in the kernel table; the write covers exactly that page.
        unsafe { core::ptr::write_bytes(alias, 0, PAGE_SIZE_4K) };
    }
    ALLOCATED_FRAMES.fetch_add(frames, Ordering::Relaxed);
    Some(KZERO + first.addr() as usize)
}

/// Allocate a physically contiguous, zeroed, page-mapped DMA buffer.
/// Returns the base physical address and frame count.
pub fn allocate_contiguous(bytes: usize, align: usize) -> Option<(PhysAddr, usize)> {
    let frames = bytes.max(1).div_ceil(FRAME_SIZE);
    if frames == 0 {
        return None;
    }
    let align = align.max(FRAME_SIZE).next_power_of_two();
    let align_frames = align.div_ceil(FRAME_SIZE).max(1);
    let extra = if align > FRAME_SIZE { align_frames - 1 } else { 0 };
    let first = page_alloc().take_run(frames + extra)?;
    let first_pfn = first.addr() / FRAME_SIZE as u64;
    let skew = if align > FRAME_SIZE {
        ((align_frames as u64 - (first_pfn % align_frames as u64)) % align_frames as u64) as usize
    } else {
        0
    };
    let base_pfn = first_pfn + skew as u64;
    let base = PhysAddr::new(base_pfn * FRAME_SIZE as u64);
    for i in 0..skew {
        let pa = PhysAddr::new(first.addr() + (i as u64) * FRAME_SIZE as u64);
        let _ = page_alloc().free_frame(pa);
    }
    for i in skew + frames..frames + extra {
        let pa = PhysAddr::new(first.addr() + (i as u64) * FRAME_SIZE as u64);
        let _ = page_alloc().free_frame(pa);
    }
    for i in 0..frames as u64 {
        let pa = PhysAddr::new(base.addr() + i * FRAME_SIZE as u64);
        let Ok(alias) = crate::fault::map_kernel_alias(pa) else {
            for rollback in 0..frames as u64 {
                let pa = PhysAddr::new(base.addr() + rollback * FRAME_SIZE as u64);
                let _ = page_alloc().free_frame(pa);
            }
            return None;
        };
        // SAFETY: map_kernel_alias maps this exclusively owned frame r/w at
        // KZERO+PA; the write covers exactly that 4 KiB page.
        unsafe { core::ptr::write_bytes(alias, 0, PAGE_SIZE_4K) };
        #[cfg(any(dev_exec, dev_gpu, platform = "raspi4b", platform = "orangepi5pro"))]
        crate::cache::clean_invalidate_range(alias as usize, PAGE_SIZE_4K);
    }
    ALLOCATED_FRAMES.fetch_add(frames, Ordering::Relaxed);
    Some((base, frames))
}

/// Return a contiguous allocation from [`allocate_contiguous`].
pub fn deallocate_contiguous(first: PhysAddr, frames: usize) {
    for i in 0..frames as u64 {
        let pa = PhysAddr::new(first.addr() + i * FRAME_SIZE as u64);
        let _ = deallocate_physpage(pa);
    }
}

/// Bounded physically-contiguous allocation whose entire range lies below
/// `limit` (DMA-visible window). Any run above the limit is freed and retried
/// up to a fixed bound; failure is clean and leaves no frames held.
#[allow(dead_code)]
pub fn allocate_contiguous_below(
    bytes: usize,
    align: usize,
    limit: u64,
) -> Option<(PhysAddr, usize)> {
    const MAX_ATTEMPTS: usize = 8;
    if bytes == 0 || limit == 0 {
        return None;
    }
    for _ in 0..MAX_ATTEMPTS {
        let (base, frames) = allocate_contiguous(bytes, align)?;
        let bytes = (frames as u64).checked_mul(FRAME_SIZE as u64);
        let end = bytes.and_then(|len| base.addr().checked_add(len));
        if end.is_some_and(|end| end <= limit) {
            return Some((base, frames));
        }
        deallocate_contiguous(base, frames);
    }
    None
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

/// Pin the frame at `pa` across a sleep.
pub fn pin_frame(pa: u64) -> Result<(), PageAllocError> {
    page_alloc().pin_frame(palloc::phys_to_pfn(PhysAddr::new(pa))?)
}

/// Release one pin of the frame at `pa` (RAII `PinGuard` Drop).
pub fn unpin_frame(pa: u64) -> Result<(), PageAllocError> {
    page_alloc().unpin_frame(palloc::phys_to_pfn(PhysAddr::new(pa))?)
}

/// Whether a physical page is pinned.  A load: it takes no lock, so it is
/// legal wherever it is called (under `PAGE_CACHE`, Rank 20, as the pager
/// calls it page by page).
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

/// The live pool cardinalities for `#c/swap` (diagnostics only).  Takes
/// `PAGE_ALLOC` briefly, so callers must not hold it.
pub fn pool_snapshot() -> port::devcons::PoolSnapshot {
    let (clean, dirty, active, pinned) = page_alloc().pool_lens();
    port::devcons::PoolSnapshot { clean, dirty, active, pinned }
}

/// Zero one dirty frame through the reusable kernel alias.  Best-effort:
/// every consumer of `allocate_physpage` also zero-fills or overwrites its
/// page, so a failed alias setup can never expose stale data to userland.
fn zero_frame(pa: PhysAddr) {
    if ZERO_ALIAS_STATE.load(Ordering::Acquire) != 2 {
        // First call establishes the alias; a re-entrant call from the
        // page-table allocation inside it sees state 1 and only skips (the
        // frame's consumer zero-fills it anyway).
        let _ = ensure_zero_alias(pa);
    }
    let node = LockNode::new();
    let _guard = ZERO_ALIAS_LOCK.lock(&node);
    if ZERO_ALIAS_STATE.load(Ordering::Acquire) != 2 {
        return;
    }
    let va = ZERO_ALIAS_VA.load(Ordering::Relaxed);
    if crate::vm::retarget_kernel_leaf(va, pa).is_ok() {
        // SAFETY: `va` now maps `pa` as one writable 4K kernel page;
        // writing PAGE_SIZE_4K zero bytes is the zero operation.
        unsafe { core::ptr::write_bytes(va as *mut u8, 0, PAGE_SIZE_4K) };
    }
}

/// Establish the one-time reusable alias to `anchor`.  Re-entrant calls
/// (page-table allocation during the mapping) see state 1 and skip.
fn ensure_zero_alias(anchor: PhysAddr) -> Option<usize> {
    if ZERO_ALIAS_STATE
        .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return None;
    }
    let va = crate::vm::next_free_device_page4k().map(anchor);
    let mut physalloc = PhysPageAllocator {};
    let mut vmt = VmTraitImpl {};
    let mapped = crate::vm::kernel_pagetable().map_phys_range(
        &mut physalloc,
        &mut vmt,
        "palloczero",
        &PhysRange::with_pa_len(anchor, PAGE_SIZE_4K),
        VaMapping::Addr(va),
        Entry::rw_kernel_data(),
        crate::vm::PageSize::Page4K,
        RootPageTableType::Kernel,
    );
    if mapped.is_ok() {
        ZERO_ALIAS_VA.store(va, Ordering::Release);
        ZERO_ALIAS_STATE.store(2, Ordering::Release);
        Some(va)
    } else {
        ZERO_ALIAS_STATE.store(0, Ordering::Release);
        None
    }
}

/// Unique handle to a mapped 4 KiB page. Borrows are tied to the handle; the
/// mapping must remain live while the guard exists.
pub struct VirtPage4KGuard(*mut VirtPage4K);

impl core::ops::Deref for VirtPage4KGuard {
    type Target = VirtPage4K;

    fn deref(&self) -> &VirtPage4K {
        // SAFETY: allocate_virtpage supplied a live, aligned page. The guard owns
        // the only handle and ties this borrow to its lifetime.
        unsafe { &*self.0 }
    }
}

impl core::ops::DerefMut for VirtPage4KGuard {
    fn deref_mut(&mut self) -> &mut VirtPage4K {
        // SAFETY: Deref's invariant.
        unsafe { &mut *self.0 }
    }
}

/// Try to allocate a physical page and map it into virtual memory at va.
pub fn allocate_virtpage(
    page_table: &mut RootPageTable,
    debug_name: &str,
    entry: Entry,
    va: VaMapping,
    pgtype: RootPageTableType,
) -> Result<VirtPage4KGuard, PageAllocError> {
    let page_pa = allocate_physpage()?;
    let range = PhysRange::with_pa_len(page_pa, PAGE_SIZE_4K);

    let mut physpage_allocator = PhysPageAllocator {};
    let mut vmtrait_impl = VmTraitImpl {};

    if let Ok(page_va) = page_table.map_phys_range(
        &mut physpage_allocator,
        &mut vmtrait_impl,
        debug_name,
        &range,
        va,
        entry,
        crate::vm::PageSize::Page4K,
        pgtype,
    ) {
        Ok(VirtPage4KGuard(page_va.start() as *mut VirtPage4K))
    } else {
        let _ = deallocate_physpage(page_pa);
        println!("error:pagealloc:allocate_virtpage:unable to map");
        Err(PageAllocError::UnableToMap)
    }
}

/// Return a tuple of (bytes used, total bytes available) based on the page
/// allocator, and emit the one-shot `palloc:` boot marker after the console
/// is live.
pub fn usage_bytes() -> (usize, usize) {
    let used_frames = ALLOCATED_FRAMES.load(Ordering::Relaxed);
    let total_frames = page_alloc().total_managed();
    let low_water = page_alloc().low_water_mark();
    #[cfg(not(test))]
    if !PALLOC_INFO_LOGGED.swap(true, Ordering::AcqRel) {
        // No allocator lock is held here: total_managed/low_water each take
        // and release PAGE_ALLOC (Rank 70) inside their accessor.
        let cache_state = match page_cache() {
            Some(_) => {
                let stats = palloc::cache_stats();
                alloc::format!("present entries={} droppable={}", stats.entries, stats.droppable)
            }
            None => alloc::string::String::from("absent"),
        };
        println!(
            "palloc: managed_frames={total_frames} low_water={low_water} page_cache={cache_state}"
        );
        // The TPHT frames' contract on this machine, proven once now that
        // the console exists: a frame taken is reached at its kernel alias,
        // and given back the alias is gone.
        crate::maplog::selftest();
    }
    (used_frames.saturating_mul(FRAME_SIZE), total_frames.saturating_mul(FRAME_SIZE))
}
