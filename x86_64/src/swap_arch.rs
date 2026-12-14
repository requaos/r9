//! x86_64/src/swap_arch.rs — architecture glue for Phase 17 plan 17-02
//! (MEM-21/MEM-22/MEM-23: zram frame ops, Pass A/B anonymous page-out,
//! fault cancel/page-in/fallback, fork aliasing + RFMEM `Resident(pa)`,
//! and `#c/swap` hooks).

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};

use port::attach::SharedId;
use port::devcons::{SwapHooks, SwapSnapshot};
use port::mcslock::{Lock, LockNode};
use port::mem::{PAGE_SIZE_2M, PAGE_SIZE_4K, PhysAddr};
use port::pageout::{
    EvictCandidate, FALLBACK_BATCH_PAGES, HandleTableHooks, OOM_NOTHING_TO_PAGE, OOM_ZRAM_FULL,
    OwnerId, PAGER_BATCH_PAGES, PageInLookup, PageOutEngine, PagerHooks, PassBResult,
    SWAP_CORRUPT_PAGE,
};
use port::swap::{
    ARENA_BYTES, Lz4ZramPool, NO_BLOCK_DEVICE_MSG, PagerError, TieredSwapStore, ZramFrameOps,
    default_zram_bytes, parse_zram_bootarg,
};
use port::swapindex::SpaceId;

use crate::maplog::{ArchFramesNoEvict, kind_code, kind_of};
use crate::proc::fault::{map_user_leaf, record_mapping};
use crate::proc::{
    self, MappingRecord, PROC_TABLE, PTE_2M_ADDR_MASK, PTE_A, PTE_D, PTE_P, PTE_PA_MASK, PTE_PS,
    Proc, ProcState, SegKind, alloc_phys_block, alloc_phys_page, alloc_phys_page_no_evict,
    free_phys_block, free_phys_page, invlpg, phys_ptr, phys_ptr_mut, pml4_leaf_slot,
    pml4_leaf_slot_with_size, pml4_map_user, pml4_pd_slot, pml4_unmap_user, pte_clear_retiring,
    pte_load, pte_retire, pte_retire_block, pte_restore, pte_test_and_clear_accessed,
    pte_unretire, release_user_page, share_new_user_page, share_user_page,
};
use crate::sharedseg;

/// Exact D-13 OOM death string when no 2 MiB block can be reclaimed for a
/// whole-block page-in (D-06, MEM-24).
pub(crate) const OOM_NO_2M_BLOCK: &str = "out of memory: no 2 MiB block";

/// Global x86_64 swap engine, published once during boot (null before `init`,
/// including in host tests that do not initialize swap).
static ENGINE: AtomicPtr<PageOutEngine<ArchFramesNoEvict>> = AtomicPtr::new(ptr::null_mut());

/// Get the initialized global swap engine, or `None` before `init`.
#[inline]
pub(crate) fn engine() -> Option<&'static PageOutEngine<ArchFramesNoEvict>> {
    #[cfg(test)]
    if let Some(e) = test_engine() {
        return Some(e);
    }
    let p = ENGINE.load(Ordering::Acquire);
    if p.is_null() {
        return None;
    }
    // SAFETY: `ENGINE` is published once in `init` from `Box::into_raw` and
    // lives for the lifetime of the kernel.
    Some(unsafe { &*p })
}

/// A host test's own engine: `engine()` serves it on the installing thread
/// until the [`TestEngine`] guard drops, so the paths that read the global
/// engine (a fault's cancel, `settle`'s re-check) run against the test's.
#[cfg(test)]
thread_local! {
    static TEST_ENGINE: core::cell::Cell<*const PageOutEngine<ArchFramesNoEvict>> =
        const { core::cell::Cell::new(ptr::null()) };
}

#[cfg(test)]
fn test_engine() -> Option<&'static PageOutEngine<ArchFramesNoEvict>> {
    let p = TEST_ENGINE.with(core::cell::Cell::get);
    // SAFETY: `TestEngine::new` stores a live engine's address and the guard's
    // drop clears it before that engine can go; only this thread reads it.
    (!p.is_null()).then(|| unsafe { &*p })
}

/// Publishes a host test's engine to `engine()` on this thread.
#[cfg(test)]
struct TestEngine;

#[cfg(test)]
impl TestEngine {
    fn new(eng: &PageOutEngine<ArchFramesNoEvict>) -> Self {
        TEST_ENGINE.with(|slot| slot.set(eng as *const _));
        Self
    }
}

#[cfg(test)]
impl Drop for TestEngine {
    fn drop(&mut self) {
        TEST_ENGINE.with(|slot| slot.set(ptr::null()));
    }
}

// ---------------------------------------------------------------------------
// Taking a leaf (plan 17-03: the look-then-use gap)
// ---------------------------------------------------------------------------

/// A host test's hand between a taker's first look at the pins and its mark:
/// what runs there may pin the frame it is about to take.
#[cfg(test)]
thread_local! {
    static TAKE_HOOK: core::cell::RefCell<Option<Box<dyn FnMut(u64)>>> =
        const { core::cell::RefCell::new(None) };
}

/// Arm the host test's hand ([`take_hook`]) until the guard drops.
#[cfg(test)]
pub(crate) struct TakeHook;

#[cfg(test)]
impl TakeHook {
    pub(crate) fn new(hook: impl FnMut(u64) + 'static) -> Self {
        TAKE_HOOK.with(|slot| *slot.borrow_mut() = Some(Box::new(hook)));
        Self
    }
}

#[cfg(test)]
impl Drop for TakeHook {
    fn drop(&mut self) {
        TAKE_HOOK.with(|slot| *slot.borrow_mut() = None);
    }
}

/// The hand ([`TakeHook`]), at every take before its first mark.
#[cfg(test)]
pub(crate) fn take_hook(pa: u64) {
    TAKE_HOOK.with(|slot| {
        if let Some(hook) = slot.borrow_mut().as_mut() {
            hook(pa);
        }
    });
}

#[cfg(not(test))]
pub(crate) fn take_hook(_pa: u64) {}

/// The second look at the pins, past a full barrier from the marks: whether
/// `pa`, or any of the 512 frames of a 2 MiB block at `pa`, holds one.
///
/// A pin is taken and then confirmed: the count up, then a `SeqCst` read of
/// the leaf, and a pin whose leaf reads marked lets go of the frame.  A
/// taker marks the leaf, barriers, and reads the counts here.  Whichever of
/// the two reads comes second sees the other's write: a pin that read its
/// leaf unmarked was taken before the mark, so the count is read here; a
/// pin taken before that is not read here, and so read the mark.
pub(crate) fn pinned_after_mark(pa: u64, block: bool) -> bool {
    core::sync::atomic::fence(Ordering::SeqCst);
    let frames = if block { port::palloc::FRAMES_PER_BLOCK } else { 1 };
    (0..frames).any(|i| crate::pagealloc::is_pinned(PhysAddr::new(pa + (i * PAGE_SIZE_4K) as u64)))
}

/// A holder walk: names, for a taker, each leaf slot that may map its frame.
type LeafWalk<'a> = &'a mut dyn FnMut(&mut dyn FnMut(*mut u64));

/// Pass A's take of one candidate's leaves, under `PROC_TABLE` and after
/// `mark_evicting`: `leaves` walks the holders and names each leaf slot that
/// may map `pa` (`proc::PTE_RETIRING` has the protocol).  Every leaf that
/// maps it is marked and left present, the pins are read once more, and a
/// pin lets the whole take go: marks off, `evicting` cleared, every leaf as
/// it stood.  With none, the marked leaves are cleared and the caller owns
/// the candidate.  A leaf that maps the frame but is not marked when the
/// clears come was installed after the mark pass, by a path that re-checks
/// `evicting` and undoes itself; it is left to that path.
pub(crate) fn take_leaves(
    e: &PageOutEngine<ArchFramesNoEvict>,
    owner: OwnerId,
    vpn: u64,
    pa: u64,
    block: bool,
    leaves: LeafWalk,
) -> bool {
    take_hook(pa);
    if block {
        leaves(&mut |slot| {
            pte_retire_block(slot, pa);
        });
    } else {
        leaves(&mut |slot| {
            pte_retire(slot, pa);
        });
    }
    if pinned_after_mark(pa, block) {
        leaves(&mut pte_unretire);
        e.clear_evicting_stay_resident(owner, vpn);
        return false;
    }
    leaves(&mut |slot| {
        pte_clear_retiring(slot);
    });
    true
}

/// The 4 KiB leaves of a shared segment page, one per holder that has the
/// segment attached: the slot whatever its state (`pte_retire` picks the
/// ones that map the frame).  With `PROC_TABLE` held.
fn holders_leaves(
    table: &crate::proc::ProcTable,
    id: SharedId,
    offset: usize,
    on: &mut dyn FnMut(*mut u64),
) {
    for p in table.procs.iter().flatten() {
        if p.state == ProcState::Moribund {
            continue;
        }
        let Some(base) = sharedseg::attached_base(p, id) else { continue };
        if let Some(slot) = pml4_leaf_slot(p.pml4_pa, base + offset) {
            on(slot);
        }
    }
}

/// [`holders_leaves`] for a promoted window: the 2 MiB leaves.
fn holders_block_leaves(
    table: &crate::proc::ProcTable,
    id: SharedId,
    offset: usize,
    on: &mut dyn FnMut(*mut u64),
) {
    for p in table.procs.iter().flatten() {
        if p.state == ProcState::Moribund {
            continue;
        }
        let Some(base) = sharedseg::attached_base(p, id) else { continue };
        if let Some((slot, size)) = pml4_leaf_slot_with_size(p.pml4_pa, base + offset)
            && size == PAGE_SIZE_2M
        {
            on(slot);
        }
    }
}

/// The leaves of an RFMEM family's page at `va`.
fn family_leaves(
    table: &crate::proc::ProcTable,
    fam: u64,
    va: usize,
    on: &mut dyn FnMut(*mut u64),
) {
    for m in table.procs.iter().flatten() {
        if m.rfmem_family != Some(fam) || m.state == ProcState::Moribund {
            continue;
        }
        if let Some(slot) = pml4_leaf_slot(m.pml4_pa, va) {
            on(slot);
        }
    }
}

/// A host test's hold on the pager's scan ([`ScanOnly`]): the processes
/// and the one segment it may visit.
#[cfg(test)]
thread_local! {
    static SCAN_ONLY: core::cell::Cell<Option<([Option<u64>; 2], Option<SharedId>)>> =
        const { core::cell::Cell::new(None) };
}

/// While the guard lives, a scan on this thread visits only the process
/// `pid` and the segment `seg` (either may be `None`: nothing of that kind;
/// [`ScanOnly::two`] names two processes); with none, every scan is loose.
/// The host suite's processes share one table, so a scan left loose would
/// take their pages under their own tests.
#[cfg(test)]
pub(crate) struct ScanOnly;

#[cfg(test)]
impl ScanOnly {
    pub(crate) fn new(pid: Option<u64>, seg: Option<SharedId>) -> Self {
        Self::two(pid, None, seg)
    }

    pub(crate) fn two(a: Option<u64>, b: Option<u64>, seg: Option<SharedId>) -> Self {
        SCAN_ONLY.with(|hold| hold.set(Some(([a, b], seg))));
        Self
    }
}

#[cfg(test)]
impl Drop for ScanOnly {
    fn drop(&mut self) {
        SCAN_ONLY.with(|hold| hold.set(None));
    }
}

#[cfg(test)]
fn scan_takes_pid(pid: u64) -> bool {
    SCAN_ONLY.with(|hold| hold.get().is_none_or(|(only, _)| only.contains(&Some(pid))))
}

#[cfg(not(test))]
fn scan_takes_pid(_pid: u64) -> bool {
    true
}

#[cfg(test)]
fn scan_takes_seg(id: SharedId) -> bool {
    SCAN_ONLY.with(|hold| hold.get().is_none_or(|(_, only)| only == Some(id)))
}

#[cfg(not(test))]
fn scan_takes_seg(_id: SharedId) -> bool {
    true
}

// ---------------------------------------------------------------------------
// 64 KiB (16-frame) zram arena table over non-contiguous PageAlloc frames
// ---------------------------------------------------------------------------

const FRAMES_PER_ARENA: usize = ARENA_BYTES / PAGE_SIZE_4K;

struct ArenaTable {
    slots: Vec<Option<[u64; FRAMES_PER_ARENA]>>,
    free: Vec<usize>,
}

impl ArenaTable {
    const fn new() -> Self {
        Self { slots: Vec::new(), free: Vec::new() }
    }
}

/// Unranked leaf lock guarding only the `[u64; 16]` arena frame table (never
/// held across `allocate_physpage_no_evict`, `deallocate_physpage`, or memcpy).
static ARENAS: Lock<ArenaTable> = Lock::new("x64_zram_arenas", ArenaTable::new());

fn current_core_id() -> usize {
    #[cfg(not(test))]
    {
        crate::dat::this_mach().cpu_id as usize
    }
    #[cfg(test)]
    {
        0
    }
}

fn read_phys_page(src_pfn: usize, dst: &mut [u8; PAGE_SIZE_4K]) {
    let pa = (src_pfn as u64) << 12;
    let src = phys_ptr(pa);
    // SAFETY: `src_pfn` names an owned physical page mapped through KZERO or
    // the direct map; `dst` is a non-overlapping stack/scratch 4 KiB buffer.
    unsafe { ptr::copy_nonoverlapping(src, dst.as_mut_ptr(), PAGE_SIZE_4K) };
}

fn write_phys_page(dst_pfn: usize, src: &[u8; PAGE_SIZE_4K]) {
    let pa = (dst_pfn as u64) << 12;
    let dst = phys_ptr_mut(pa);
    // SAFETY: `dst_pfn` names a freshly allocated owned physical page mapped
    // through KZERO or the direct map; `src` is non-overlapping.
    unsafe { ptr::copy_nonoverlapping(src.as_ptr(), dst, PAGE_SIZE_4K) };
}

fn alloc_arena_64k() -> Option<usize> {
    let mut frames = [0u64; FRAMES_PER_ARENA];
    for i in 0..FRAMES_PER_ARENA {
        match alloc_phys_page_no_evict() {
            Ok(pa) => frames[i] = pa,
            Err(_) => {
                for &pa in &frames[..i] {
                    free_phys_page(pa);
                }
                return None;
            }
        }
    }
    let node = LockNode::new();
    let mut tbl = ARENAS.lock(&node);
    if let Some(idx) = tbl.free.pop() {
        tbl.slots[idx] = Some(frames);
        Some(idx)
    } else {
        let idx = tbl.slots.len();
        tbl.slots.push(Some(frames));
        Some(idx)
    }
}

fn free_arena_64k(token: usize) {
    let frames = {
        let node = LockNode::new();
        let mut tbl = ARENAS.lock(&node);
        let taken = tbl.slots.get_mut(token).and_then(Option::take);
        if taken.is_some() {
            tbl.free.push(token);
        }
        taken
    };
    if let Some(frames) = frames {
        for pa in frames {
            free_phys_page(pa);
        }
    }
}

fn arena_frames(token: usize) -> [u64; FRAMES_PER_ARENA] {
    let node = LockNode::new();
    let tbl = ARENAS.lock(&node);
    tbl.slots[token].expect("zram: live arena token")
}

fn write_arena_slice(token: usize, offset: usize, src: &[u8]) {
    let frames = arena_frames(token);
    let mut done = 0usize;
    while done < src.len() {
        let pos = offset + done;
        let page_idx = pos / PAGE_SIZE_4K;
        let in_page = pos % PAGE_SIZE_4K;
        let chunk = (PAGE_SIZE_4K - in_page).min(src.len() - done);
        let dst = phys_ptr_mut(frames[page_idx]);
        // SAFETY: `frames[page_idx]` is a live zram arena frame owned by the
        // swap store; `in_page + chunk <= PAGE_SIZE_4K` and `src` is disjoint.
        unsafe { ptr::copy_nonoverlapping(src.as_ptr().add(done), dst.add(in_page), chunk) };
        done += chunk;
    }
}

fn read_arena_slice(token: usize, offset: usize, dst: &mut [u8]) {
    let frames = arena_frames(token);
    let mut done = 0usize;
    while done < dst.len() {
        let pos = offset + done;
        let page_idx = pos / PAGE_SIZE_4K;
        let in_page = pos % PAGE_SIZE_4K;
        let chunk = (PAGE_SIZE_4K - in_page).min(dst.len() - done);
        let src = phys_ptr(frames[page_idx]);
        // SAFETY: `frames[page_idx]` is a live zram arena frame owned by the
        // swap store; `in_page + chunk <= PAGE_SIZE_4K` and `dst` is disjoint.
        unsafe { ptr::copy_nonoverlapping(src.add(in_page), dst.as_mut_ptr().add(done), chunk) };
        done += chunk;
    }
}

fn zram_ops() -> ZramFrameOps {
    ZramFrameOps {
        current_core_id,
        read_phys_page,
        write_phys_page,
        alloc_arena_64k,
        free_arena_64k,
        write_arena_slice,
        read_arena_slice,
    }
}

// ---------------------------------------------------------------------------
// Initialization, `#c/swap` hooks, and pager kproc startup
// ---------------------------------------------------------------------------

/// Initialize the x86_64 swap subsystem from the Multiboot2 command line,
/// register `#c/swap` and pager hooks, and print the zram boot line.
pub(crate) fn init(cmdline: &[u8]) {
    if !ENGINE.load(Ordering::Acquire).is_null() {
        return;
    }
    let total_ram_bytes = crate::pagealloc::total_managed_frames() * PAGE_SIZE_4K;
    let zram_bytes = core::str::from_utf8(cmdline)
        .ok()
        .and_then(parse_zram_bootarg)
        .unwrap_or_else(|| default_zram_bytes(total_ram_bytes));
    // Allocate scratch buffers for up to 16 CPUs (+1 extra inside Lz4ZramPool)
    // so preemption mid-compression never blocks or allocates.
    let cores = port::smp::num_online_cpus().clamp(4, 16);
    let pool = Lz4ZramPool::new(zram_ops(), cores, zram_bytes);
    let max_arenas = pool.max_arenas();
    let mut engine_box = Box::new(PageOutEngine::new(TieredSwapStore::new(pool)));
    engine_box.set_handle_table_hooks(HandleTableHooks {
        read_frame: read_handle_table_frame,
        free_frame: free_handle_table_frame,
    });
    let raw = Box::into_raw(engine_box);
    ENGINE.store(raw, Ordering::Release);

    port::pageout::set_pager_hooks(PagerHooks {
        deficit_to_target: crate::pagealloc::deficit_to_target,
        drain_quarantine: drain_quarantine_now,
        quarantine_len,
        reclaim_clean_batch: pager_reclaim_clean_batch,
        reclaim_anon_batch: pager_reclaim_anon_batch,
        spill_tier1: |want| engine().map_or(0, |e| e.spill_tier1(want)),
        record_pass: || {
            if let Some(e) = engine() {
                e.record_pass();
            }
        },
    });

    port::devcons::set_swap_hooks(SwapHooks {
        snapshot: swap_snapshot,
        kick_pager,
        attach_fd: attach_swap_fd,
        detach: detach_swap,
    });

    port::println!(
        "swap: zram={} bytes ({} arenas, {} pages cap)",
        zram_bytes,
        max_arenas,
        zram_bytes / PAGE_SIZE_4K
    );
}

/// Start the kernel pager process once (idempotent).
pub(crate) fn start_pager() {
    if let Err(err) = port::pageout::start_pager() {
        port::println!("swap: pager kproc start failed: {err}");
    }
}

fn kick_pager() {
    let _ = port::pageout::start_pager();
    port::pageout::wake_pager();
}

/// `#c/swap`'s fd write: resolve the calling process's fd, require a raw
/// `#S` partition open ORDWR, and attach it as the authenticated tier.
fn attach_swap_fd(fd: u32) -> port::Result<()> {
    let Some(chan) = proc::current_fd_resolve(u64::from(fd)) else {
        return Err("swap: bad fd");
    };
    let dev = port::devsd::open_swap_device(&chan)?;
    let Some(e) = engine() else {
        return Err(NO_BLOCK_DEVICE_MSG);
    };
    let mut entropy = [0u8; 32];
    for chunk in entropy.chunks_exact_mut(8) {
        chunk.copy_from_slice(&port::devcons::random_u64().to_le_bytes());
    }
    let boot_nonce = port::devcons::random_u64();
    e.store.attach_authenticated_swap(dev, &entropy, boot_nonce).map_err(|err| match err {
        PagerError::SwapFull => "swap: a block device is already attached",
        PagerError::Device => "swap: block device attach failed",
        _ => "swap: authenticated tier refused",
    })
}

/// `#c/swap`'s `detach`: clear Tier-2 index entries, drain and TRIM the
/// slots, drop the per-boot keys, and leave the pager on zram.
fn detach_swap() -> port::Result<()> {
    let Some(e) = engine() else { return Ok(()) };
    e.detach_tier2();
    Ok(())
}

fn swap_snapshot() -> SwapSnapshot {
    let pool = crate::pagealloc::pool_snapshot();
    let total_pages = crate::pagealloc::total_managed_frames() as u64;
    let free_pages = pool.clean + pool.dirty + (crate::pagealloc::free_blocks() as u64) * 512;
    let used_pages = total_pages.saturating_sub(free_pages);
    let (kheap_used, kheap_max) = crate::pagealloc::usage_bytes();
    let (store_st, pager_st, qlen) = match engine() {
        Some(e) => (e.store_stats(), e.pager_stats(), e.quarantine_len() as u64),
        None => (Default::default(), Default::default(), 0),
    };
    let zram_cap_pages = (store_st.zram_max_arenas * ARENA_BYTES / PAGE_SIZE_4K) as u64;
    SwapSnapshot {
        total_mem_bytes: total_pages * PAGE_SIZE_4K as u64,
        kernel_pages: 0,
        user_used_pages: used_pages,
        user_total_pages: total_pages,
        swap_used_pages: store_st.stored_pages as u64,
        swap_total_pages: zram_cap_pages + store_st.block_capacity_pages as u64,
        kheap_used_bytes: kheap_used as u64,
        kheap_max_bytes: kheap_max as u64,
        zram_bytes: store_st.zram_compressed_bytes as u64,
        zram_arenas: store_st.zram_arenas as u64,
        passes: pager_st.passes,
        pages_out: pager_st.pages_out,
        pages_in: pager_st.pages_in,
        incompressible: pager_st.incompressible,
        swap_full: pager_st.swap_full,
        quarantine_len: qlen,
        epoch_seq: port::smp::current_epoch(),
        tier2_used: store_st.tier2_used as u64,
        tier2_cap: store_st.tier2_cap as u64,
        tier2_spills: store_st.tier2_spills,
        tier2_faults: store_st.tier2_faults,
        tier2_mac_errors: store_st.tier2_mac_errors,
        tier2_discards: store_st.tier2_discards,
    }
}

pub(crate) fn drain_quarantine_now() -> usize {
    let Some(e) = engine() else { return 0 };
    e.drain_quarantine(|pa| {
        #[cfg(not(test))]
        match crate::pagealloc::deallocate_physpage(pa) {
            Ok(()) => port::palloc::record_evict_reclaimed(),
            Err(_) => port::palloc::record_evict_free_failure(),
        }
        #[cfg(test)]
        free_phys_page(pa.addr());
    })
}

fn quarantine_len() -> usize {
    engine().map_or(0, |e| e.quarantine_len())
}

#[cfg(test)]
thread_local! {
    static TEST_QUARANTINE: core::cell::RefCell<alloc::vec::Vec<(u64, u64)>> =
        const { core::cell::RefCell::new(alloc::vec::Vec::new()) };
}

/// Queue a freed 4 KiB frame (e.g., an old frame retired by 2 MiB promotion,
/// MEM-24) into the epoch quarantine so it returns to `PAGE_ALLOC` only after
/// `epoch_passed(seq)`.
pub(crate) fn quarantine_frame(pa: u64, seq: u64) {
    #[cfg(test)]
    {
        TEST_QUARANTINE.with(|q| q.borrow_mut().push((pa, seq)));
    }
    #[cfg(not(test))]
    {
        if let Some(e) = engine() {
            if e.quarantine_push(PhysAddr::new(pa), seq) {
                return;
            }
            let _ = drain_quarantine_now();
            if e.quarantine_push(PhysAddr::new(pa), seq) {
                return;
            }
            while !port::smp::epoch_passed(seq) {
                let _ = port::kproc::sleep_ms(1);
            }
        }
        let _ = crate::pagealloc::deallocate_physpage(PhysAddr::new(pa));
    }
}

#[cfg(test)]
pub(crate) fn test_quarantine_len() -> usize {
    TEST_QUARANTINE.with(|q| q.borrow().len())
}

#[cfg(test)]
pub(crate) fn drain_test_quarantine() {
    let frames: alloc::vec::Vec<(u64, u64)> =
        TEST_QUARANTINE.with(|q| core::mem::take(&mut *q.borrow_mut()));
    for (pa, _) in frames {
        free_phys_page(pa);
    }
}

// ---------------------------------------------------------------------------
// Owner / space lifecycle & teardown drains
// ---------------------------------------------------------------------------

pub(crate) fn alloc_space() -> Option<SpaceId> {
    engine().and_then(|e| e.alloc_space().ok())
}

pub(crate) fn acquire_space(id: SpaceId) -> Result<(), &'static str> {
    let Some(e) = engine() else { return Ok(()) };
    e.acquire_space(id)
}

fn release_resident_anchor(pa: u64) {
    if release_user_page(pa) {
        free_phys_page(pa);
    }
}

pub(crate) fn release_space(id: SpaceId) {
    let Some(e) = engine() else { return };
    e.release_space(id, release_resident_anchor);
}

pub(crate) fn release_proc_spaces(proc: &mut Proc) {
    if let Some(space) = proc.private_space.take() {
        release_space(space);
    }
    if let Some(space) = proc.shared_data_space.take() {
        release_space(space);
    }
}

pub(crate) fn destroy_shared_seg(id: SharedId) {
    if let Some(e) = engine() {
        e.destroy_shared_seg(id);
    }
}

pub(crate) fn drain_proc_span(proc: &Proc, start_va: usize, end_va: usize) {
    let Some(e) = engine() else { return };
    if start_va >= end_va {
        return;
    }
    let start_vpn = (start_va >> 12) as u64;
    let end_vpn = (end_va.div_ceil(PAGE_SIZE_4K)) as u64;
    if let Some(space) = proc.private_space {
        e.drain_span(OwnerId::Private(space), start_vpn, end_vpn, release_resident_anchor);
    }
    if let Some(space) = proc.shared_data_space {
        e.drain_span(OwnerId::Private(space), start_vpn, end_vpn, release_resident_anchor);
    }
}

pub(crate) fn drain_shared_span(id: SharedId, from_offset: usize, to_offset: usize) {
    let Some(e) = engine() else { return };
    if from_offset >= to_offset {
        return;
    }
    let start_vpn = (from_offset >> 12) as u64;
    let end_vpn = (to_offset.div_ceil(PAGE_SIZE_4K)) as u64;
    e.drain_span(OwnerId::Shared(id), start_vpn, end_vpn, |_| {});
}

/// Owner of `(proc, page_va, kind)` in the swap engine.
fn owner_for_proc_page(proc: &Proc, page_va: usize, kind: SegKind) -> Option<(OwnerId, u64)> {
    if matches!(kind, SegKind::Attached | SegKind::AttachedReadOnly)
        && let Some(seg) = proc.segments.as_ref().and_then(|s| s.attached_at(page_va))
        && let Some(id) = seg.segment
    {
        return Some((OwnerId::Shared(id), ((page_va - seg.base) >> 12) as u64));
    }
    let space = proc.swap_space_for(kind)?;
    Some((OwnerId::Private(space), (page_va >> 12) as u64))
}

// ---------------------------------------------------------------------------
// Fault path: cancel Pass A, page-in swapped pages, bounded self-reclaim
// ---------------------------------------------------------------------------

/// Allocate one non-evicting 4 KiB frame for a 2 MiB block's 512-entry handle
/// table and pin it in `PAGE_ALLOC` (D-06, MEM-10).
fn alloc_handle_table_frame() -> Option<PhysAddr> {
    let pa = alloc_phys_page_no_evict().ok()?;
    #[cfg(not(test))]
    {
        if crate::pagealloc::pin_frame(pa).is_err() {
            free_phys_page(pa);
            return None;
        }
    }
    Some(PhysAddr::new(pa))
}

fn write_handle_table_frame(pa: PhysAddr, src: &[u8; PAGE_SIZE_4K]) {
    // SAFETY: `pa` is a pinned 4 KiB frame owned exclusively by this handle table.
    unsafe { ptr::copy_nonoverlapping(src.as_ptr(), phys_ptr_mut(pa.addr()), PAGE_SIZE_4K) };
}

fn read_handle_table_frame(pa: PhysAddr, dst: &mut [u8; PAGE_SIZE_4K]) {
    // SAFETY: `pa` is a pinned 4 KiB handle-table frame live in `SwapIndex`.
    unsafe { ptr::copy_nonoverlapping(phys_ptr(pa.addr()), dst.as_mut_ptr(), PAGE_SIZE_4K) };
}

fn free_handle_table_frame(pa: PhysAddr) {
    #[cfg(not(test))]
    {
        let _ = crate::pagealloc::unpin_frame(pa.addr());
    }
    free_phys_page(pa.addr());
}

/// If `page_va` is still in `proc.mapping_log` (4 KiB or 2 MiB block) with an
/// absent hardware leaf (Pass A in flight), cancel `evicting` under
/// `PROC_TABLE(50) -> PageOut(57)` and restore the hardware leaf PTE(s).
/// The fault path's settle, and the fork's (`proc::pin_source`): the proc
/// is read, never written.
pub(crate) fn try_cancel_evicting(proc: &Proc, page_va: usize) -> bool {
    let Some(e) = engine() else { return false };
    try_cancel_evicting_with(e, proc, page_va)
}

fn try_cancel_evicting_with(
    e: &PageOutEngine<ArchFramesNoEvict>,
    proc: &Proc,
    page_va: usize,
) -> bool {
    // Lock-free fast path: a present leaf is not being evicted (Pass A
    // clears it when it marks the page, under `PROC_TABLE`).  Every syscall
    // that touches a resident user page comes here once per page through
    // `ensure_user_resident`; until 2026-12-03 each took `PROC_TABLE` and
    // the engine's state lock to learn that.  A leaf Pass A clears just
    // after this look makes the access fault again, and that fault — the
    // leaf absent — takes the lock below.
    if proc.pml4_pa != 0
        && pml4_leaf_slot_with_size(proc.pml4_pa, page_va)
            .is_some_and(|(slot, _)| pte_load(slot) & PTE_P != 0)
    {
        return false;
    }
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    let Some(rec) = crate::maplog::lookup_mapping(&proc.mapping_log, page_va) else {
        drop(table);
        return false;
    };
    if rec.size == PAGE_SIZE_2M {
        let present = pml4_leaf_slot_with_size(proc.pml4_pa, rec.va)
            .is_some_and(|(slot, sz)| sz == PAGE_SIZE_2M && pte_load(slot) & PTE_P != 0);
        if present {
            drop(table);
            return false;
        }
        let Some((OwnerId::Shared(id), base_vpn)) = owner_for_proc_page(proc, rec.va, rec.kind)
        else {
            drop(table);
            return false;
        };
        if !e.cancel_evicting(OwnerId::Shared(id), base_vpn) {
            drop(table);
            return false;
        }
        // Restore EVERY holder's 2 MiB PD entry so no sibling holder faults on
        // an un-evicting zero PD slot.
        let win_off = (base_vpn << 12) as usize;
        for p in table.procs.iter().flatten() {
            let Some(base) = sharedseg::attached_base(p, id) else { continue };
            let va_win = base + win_off;
            if let Some(hrec) = p.mapping_log.get(va_win)
                && hrec.size == PAGE_SIZE_2M
                && hrec.phys == rec.phys
                && let Some(pd_slot) = pml4_pd_slot(p.pml4_pa, va_win)
            {
                let entry = (rec.phys as u64 & PTE_2M_ADDR_MASK) | PTE_PS | hrec.kind.pte() | PTE_A;
                pte_restore(pd_slot, entry);
            }
        }
        drop(table);
        return true;
    }
    let present = pml4_leaf_slot(proc.pml4_pa, page_va)
        .is_some_and(|slot| pte_load(slot) & PTE_P != 0);
    if present {
        drop(table);
        return false;
    }
    let Some((owner, vpn)) = owner_for_proc_page(proc, page_va, rec.kind) else {
        drop(table);
        return false;
    };
    if !e.cancel_evicting(owner, vpn) {
        drop(table);
        return false;
    }
    match owner {
        OwnerId::Shared(id) => {
            let offset = (vpn << 12) as usize;
            for p in table.procs.iter().flatten() {
                let Some(base) = sharedseg::attached_base(p, id) else { continue };
                let va = base + offset;
                if let Some(hrec) = p.mapping_log.get(va)
                    && hrec.phys == rec.phys
                    && let Some(slot) = pml4_leaf_slot(p.pml4_pa, va)
                {
                    pte_restore(slot, (rec.phys as u64 & PTE_PA_MASK) | hrec.kind.pte() | PTE_A);
                }
            }
        }
        OwnerId::Private(space)
            if proc.shared_data_space == Some(space)
                && matches!(rec.kind, SegKind::Data | SegKind::Bss) =>
        {
            for p in table.procs.iter().flatten() {
                if p.shared_data_space == Some(space)
                    && let Some(hrec) = p.mapping_log.get(page_va)
                    && hrec.phys == rec.phys
                    && let Some(slot) = pml4_leaf_slot(p.pml4_pa, page_va)
                {
                    pte_restore(slot, (rec.phys as u64 & PTE_PA_MASK) | hrec.kind.pte() | PTE_A);
                }
            }
        }
        OwnerId::Private(_) => {
            let leaf = (rec.phys as u64 & PTE_PA_MASK) | rec.kind.pte() | PTE_A;
            if let Some(slot) = pml4_leaf_slot(proc.pml4_pa, page_va) {
                pte_restore(slot, leaf);
            }
        }
    }
    drop(table);
    true
}

/// Check if `(proc, page_va)` is swapped out (private or RFMEM); if so, bring
/// it back, verify CRC32C (killing on `Corrupt`), map it, and return `Ok(true)`.
/// Returns `Ok(false)` in O(1) when not swapped.
pub(crate) fn try_page_in_private(
    proc: &mut Proc,
    page_va: usize,
    kind: SegKind,
) -> Result<bool, &'static str> {
    let Some(e) = engine() else { return Ok(false) };
    let Some(space) = proc.swap_space_for(kind) else { return Ok(false) };
    let owner = OwnerId::Private(space);
    let vpn = (page_va >> 12) as u64;
    let is_rfmem_data =
        matches!(kind, SegKind::Data | SegKind::Bss) && proc.rfmem_family.is_some() && proc.shared_data_space == Some(space);

    loop {
        match e.begin_page_in(owner, vpn) {
            PageInLookup::NotSwapped => return Ok(false),
            PageInLookup::Busy => {
                let _ = port::kproc::sleep_ms(1);
                if proc.mapping_log.get(page_va).is_some() {
                    return Ok(true);
                }
            }
            PageInLookup::Resident(pa) => {
                // RFMEM sibling already loaded `pa` into RAM and left `Resident(pa)`.
                if proc.mapping_log.get(page_va).is_some() {
                    e.abort_page_in(owner, vpn);
                    return Ok(true);
                }
                share_user_page(pa);
                if let Err(err) = map_user_leaf(proc, page_va, pa, kind.pte() | PTE_A) {
                    if release_user_page(pa) {
                        free_phys_page(pa);
                    }
                    e.abort_page_in(owner, vpn);
                    return Err(err);
                }
                if let Err(err) = record_mapping(proc, page_va, pa, kind) {
                    pml4_unmap_user(proc.pml4_pa, page_va);
                    if release_user_page(pa) {
                        free_phys_page(pa);
                    }
                    e.abort_page_in(owner, vpn);
                    return Err(err);
                }
                if let Some(fam) = proc.rfmem_family {
                    let arm = proc::rfmem_family_members(fam);
                    // SAFETY: `arm` holds `FAMILY_ARMS` keeping all live members valid.
                    let all_mapped = arm.members().iter().all(|&m| unsafe { (*m).mapping_log.get(page_va).is_some() });
                    drop(arm);
                    if all_mapped {
                        e.finish_rfmem_all_mapped(space, vpn);
                        release_resident_anchor(pa);
                    } else {
                        e.abort_page_in(owner, vpn);
                    }
                } else {
                    e.finish_rfmem_all_mapped(space, vpn);
                    release_resident_anchor(pa);
                }
                return Ok(true);
            }
            PageInLookup::HandleTable(_) => {
                e.abort_page_in(owner, vpn);
                return Ok(false);
            }
            PageInLookup::Swapped(handle) => {
                let pa = match alloc_phys_page_for_fault(proc, page_va) {
                    Ok(pa) => pa,
                    Err(err) => {
                        e.abort_page_in(owner, vpn);
                        return Err(err);
                    }
                };
                if let Err(err) = e.load_swapped_page(handle, (pa >> 12) as usize) {
                    free_phys_page(pa);
                    e.abort_page_in(owner, vpn);
                    return Err(match err {
                        PagerError::Corrupt => SWAP_CORRUPT_PAGE,
                        _ => "swap: read failed",
                    });
                }

                if is_rfmem_data && let Some(fam) = proc.rfmem_family {
                    // Two initial refs: 1 for this faulting process + 1 anchor for `Resident(pa)`.
                    let leaf = kind.pte() | PTE_A;
                    if let Err(err) = map_user_leaf(proc, page_va, pa, leaf) {
                        free_phys_page(pa);
                        e.abort_page_in(owner, vpn);
                        return Err(err);
                    }
                    if let Err(err) = record_mapping(proc, page_va, pa, kind) {
                        pml4_unmap_user(proc.pml4_pa, page_va);
                        free_phys_page(pa);
                        e.abort_page_in(owner, vpn);
                        return Err(err);
                    }
                    share_new_user_page(pa, 2);
                    if let Err(err) = e.publish_rfmem_resident(space, vpn, pa, handle) {
                        // Our mapping stays live; drop only the unused anchor ref.
                        release_resident_anchor(pa);
                        e.abort_page_in(owner, vpn);
                        return Err(err);
                    }
                    let arm = proc::rfmem_family_members(fam);
                    let mut all_mapped = true;
                    for &member_ptr in arm.members() {
                        // SAFETY: `FamilyArm` holds `FAMILY_ARMS` so every member stays live.
                        let member = unsafe { &mut *member_ptr };
                        if member.mapping_log.get(page_va).is_some() {
                            continue;
                        }
                        share_user_page(pa);
                        if map_user_leaf(member, page_va, pa, leaf).is_ok() {
                            if record_mapping(member, page_va, pa, kind).is_err() {
                                pml4_unmap_user(member.pml4_pa, page_va);
                                release_resident_anchor(pa);
                                all_mapped = false;
                            }
                        } else {
                            release_resident_anchor(pa);
                            all_mapped = false;
                        }
                    }
                    drop(arm);
                    if all_mapped {
                        e.finish_rfmem_all_mapped(space, vpn);
                        release_resident_anchor(pa);
                    } else {
                        e.abort_page_in(owner, vpn);
                    }
                    return Ok(true);
                }

                // Private count-1 page: map, publish record, finish swap-in.
                let leaf = kind.pte() | PTE_A;
                if let Err(err) = map_user_leaf(proc, page_va, pa, leaf) {
                    free_phys_page(pa);
                    e.abort_page_in(owner, vpn);
                    return Err(err);
                }
                if let Err(err) = record_mapping(proc, page_va, pa, kind) {
                    pml4_unmap_user(proc.pml4_pa, page_va);
                    free_phys_page(pa);
                    e.abort_page_in(owner, vpn);
                    return Err(err);
                }
                e.finish_page_in_swapped(owner, vpn, handle);
                return Ok(true);
            }
        }
    }
}

/// Check if `(id, offset)` in a `SharedSegment` is swapped out (either as a
/// whole 2 MiB block handle table or as a single 4 KiB page); if so, bring it
/// back into `segment.pages` + `proc`, returning `Ok(true)`.
pub(crate) fn try_page_in_shared(
    proc: &mut Proc,
    page_va: usize,
    kind: SegKind,
    id: SharedId,
    offset: usize,
) -> Result<bool, &'static str> {
    let Some(e) = engine() else { return Ok(false) };
    try_page_in_shared_with(e, proc, page_va, kind, id, offset)
}

fn try_page_in_shared_with(
    e: &PageOutEngine<ArchFramesNoEvict>,
    proc: &mut Proc,
    page_va: usize,
    kind: SegKind,
    id: SharedId,
    offset: usize,
) -> Result<bool, &'static str> {
    let owner = OwnerId::Shared(id);
    let page = offset & !(PAGE_SIZE_4K - 1);
    let vpn = (page >> 12) as u64;

    // Whole-block check (D-06): if the faulting page lies inside an eligible
    // 2 MiB window whose base VPN is swapped as a `HandleTable`, restore all
    // 512 units into a fresh aligned 2 MiB block.
    if let Some((va_win, win_off)) = sharedseg::window_for_va(proc, id, page_va) {
        let base_vpn = (win_off >> 12) as u64;
        if e.is_swapped(owner, base_vpn) {
            match e.begin_page_in(owner, base_vpn) {
                PageInLookup::HandleTable(ht_pa) => {
                    return page_in_whole_block(e, proc, va_win, kind, id, win_off, base_vpn, ht_pa);
                }
                PageInLookup::Busy => {
                    let _ = port::kproc::sleep_ms(1);
                    return Ok(false);
                }
                PageInLookup::Swapped(handle) if base_vpn == vpn => {
                    return page_in_shared_4k(e, proc, page_va, kind, id, page, vpn, handle);
                }
                PageInLookup::Swapped(_) | PageInLookup::Resident(_) => {
                    e.abort_page_in(owner, base_vpn);
                }
                PageInLookup::NotSwapped => {}
            }
        }
    }

    match e.begin_page_in(owner, vpn) {
        PageInLookup::NotSwapped => Ok(false),
        PageInLookup::Busy => {
            let _ = port::kproc::sleep_ms(1);
            Ok(false) // let `sharedseg::first_touch` re-probe `segment.pages`
        }
        PageInLookup::Resident(_) => {
            e.abort_page_in(owner, vpn);
            Ok(false)
        }
        PageInLookup::HandleTable(ht_pa) => {
            if let Some((va_win, win_off)) = sharedseg::window_for_va(proc, id, page_va)
                && ((win_off >> 12) as u64) == vpn
            {
                page_in_whole_block(e, proc, va_win, kind, id, win_off, vpn, ht_pa)
            } else {
                e.abort_page_in(owner, vpn);
                Ok(false)
            }
        }
        PageInLookup::Swapped(handle) => {
            page_in_shared_4k(e, proc, page_va, kind, id, page, vpn, handle)
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn page_in_shared_4k(
    e: &PageOutEngine<ArchFramesNoEvict>,
    proc: &mut Proc,
    page_va: usize,
    kind: SegKind,
    id: SharedId,
    page: usize,
    vpn: u64,
    handle: port::swapindex::SwapHandle,
) -> Result<bool, &'static str> {
    let owner = OwnerId::Shared(id);
    let pa = match alloc_phys_page_for_fault(proc, page_va) {
        Ok(pa) => pa,
        Err(err) => {
            e.abort_page_in(owner, vpn);
            return Err(err);
        }
    };
    if let Err(err) = e.load_swapped_page(handle, (pa >> 12) as usize) {
        free_phys_page(pa);
        e.abort_page_in(owner, vpn);
        return Err(match err {
            PagerError::Corrupt => SWAP_CORRUPT_PAGE,
            _ => "swap: read failed",
        });
    }
    if let Err(err) = sharedseg::install_restored_page(proc, page_va, kind, id, page, pa) {
        free_phys_page(pa);
        e.abort_page_in(owner, vpn);
        return Err(err);
    }
    e.finish_page_in_swapped(owner, vpn, handle);
    Ok(true)
}

/// Whole-block page-in (D-06, D-10, D-13): take a fresh aligned 2 MiB block
/// (paging out another whole block — own space first — if none is free, else
/// waiting briefly for the pager, else dying with `out of memory: no 2 MiB block`),
/// decompress + CRC32C-verify all 512 units, install the block record and 2 MiB
/// leaf, and free the handle table and all 512 swap slots.
#[allow(clippy::too_many_arguments)]
fn page_in_whole_block(
    e: &PageOutEngine<ArchFramesNoEvict>,
    proc: &mut Proc,
    va_win: usize,
    kind: SegKind,
    id: SharedId,
    win_off: usize,
    base_vpn: u64,
    ht_pa: PhysAddr,
) -> Result<bool, &'static str> {
    let owner = OwnerId::Shared(id);
    let block_pa = match alloc_phys_block_for_page_in(e, proc, Some((id, win_off))) {
        Ok(pa) => pa,
        Err(err) => {
            e.abort_page_in(owner, base_vpn);
            return Err(err);
        }
    };
    if let Err(err) = e.load_swapped_block(ht_pa, (block_pa >> 12) as usize, read_handle_table_frame)
    {
        free_phys_block(block_pa);
        e.abort_page_in(owner, base_vpn);
        return Err(match err {
            PagerError::Corrupt => SWAP_CORRUPT_PAGE,
            _ => "swap: block read failed",
        });
    }
    if let Err(err) = sharedseg::install_restored_block(proc, va_win, kind, id, win_off, block_pa) {
        free_phys_block(block_pa);
        e.abort_page_in(owner, base_vpn);
        return Err(err);
    }
    e.finish_page_in_block(owner, base_vpn, ht_pa, read_handle_table_frame, free_handle_table_frame);
    Ok(true)
}

/// True if `(Shared(id), vpn)` is currently marked `evicting`; caller already
/// holds `PROC_TABLE(50)` (`50 < 57`).
pub(crate) fn is_shared_evicting_held(id: SharedId, vpn: u64) -> bool {
    engine().is_some_and(|e| e.is_evicting(OwnerId::Shared(id), vpn))
}

/// Cancel an in-flight Pass A/B eviction of `(Shared(id), offset)` and restore
/// any live holders' cleared leaves under `PROC_TABLE(50)` before another holder
/// maps the same page or 2 MiB block.
pub(crate) fn cancel_shared_evicting(id: SharedId, offset: usize, pa: u64, is_block: bool) {
    let Some(e) = engine() else { return };
    let owner = OwnerId::Shared(id);
    let vpn = (offset >> 12) as u64;
    if !e.is_evicting(owner, vpn) {
        return;
    }
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    if !e.cancel_evicting(owner, vpn) {
        return;
    }
    for p in table.procs.iter().flatten() {
        let Some(base) = sharedseg::attached_base(p, id) else { continue };
        let va = base + offset;
        if let Some(rec) = p.mapping_log.get(va)
            && rec.phys as u64 == pa
        {
            if is_block {
                if rec.size == PAGE_SIZE_2M
                    && let Some(pd_slot) = pml4_pd_slot(p.pml4_pa, va)
                {
                    let entry = (pa & PTE_2M_ADDR_MASK) | PTE_PS | rec.kind.pte() | PTE_A;
                    pte_restore(pd_slot, entry);
                }
            } else if let Some(slot) = pml4_leaf_slot(p.pml4_pa, va) {
                pte_restore(slot, (pa & PTE_PA_MASK) | rec.kind.pte() | PTE_A);
            }
        }
    }
}

/// Wait until no 4 KiB page (nor the base 2 MiB block) inside `win_off..win_off+2MiB`
/// of shared segment `id` is mid-eviction (`evicting`).  Called by `promote_window`
/// and `demote_window` right after raising `PromoFlight` so no new Pass A scan can
/// mark additional pages in this segment.
pub(crate) fn wait_evicting_window_clear(id: SharedId, win_off: usize) {
    let Some(e) = engine() else { return };
    let owner = OwnerId::Shared(id);
    let base_vpn = (win_off >> 12) as u64;
    loop {
        let mut any = false;
        for i in 0..port::palloc::FRAMES_PER_BLOCK as u64 {
            if e.is_evicting(owner, base_vpn + i) {
                any = true;
                break;
            }
        }
        if !any {
            return;
        }
        #[cfg(not(test))]
        let _ = port::kproc::sleep_ms(1);
        #[cfg(test)]
        return;
    }
}

/// Restore every swapped-out 4 KiB page inside `win_off..win_off+2MiB` of
/// shared segment `id` directly into the freshly allocated 2 MiB block at
/// `block_pa`, removing each 4 KiB swap entry and freeing its zram slot.
pub(crate) fn restore_swapped_window_into_block(
    id: SharedId,
    win_off: usize,
    block_pa: u64,
) -> Result<(), &'static str> {
    let Some(e) = engine() else { return Ok(()) };
    let owner = OwnerId::Shared(id);
    let base_vpn = (win_off >> 12) as u64;
    let base_pfn = (block_pa >> 12) as usize;
    for i in 0..port::palloc::FRAMES_PER_BLOCK {
        let vpn = base_vpn + i as u64;
        loop {
            match e.begin_page_in(owner, vpn) {
                PageInLookup::NotSwapped => break,
                PageInLookup::Busy => {
                    #[cfg(not(test))]
                    let _ = port::kproc::sleep_ms(1);
                    #[cfg(test)]
                    break;
                }
                PageInLookup::Swapped(handle) => {
                    if let Err(err) = e.load_swapped_page(handle, base_pfn + i) {
                        e.abort_page_in(owner, vpn);
                        return Err(match err {
                            PagerError::Corrupt => SWAP_CORRUPT_PAGE,
                            _ => "swap: promote page-in failed",
                        });
                    }
                    e.finish_page_in_swapped(owner, vpn, handle);
                    break;
                }
                PageInLookup::HandleTable(_) | PageInLookup::Resident(_) => {
                    e.abort_page_in(owner, vpn);
                    break;
                }
            }
        }
    }
    Ok(())
}

fn alloc_phys_block_for_page_in(
    e: &PageOutEngine<ArchFramesNoEvict>,
    proc: &Proc,
    exclude: Option<(SharedId, usize)>,
) -> Result<u64, &'static str> {
    if let Ok(pa) = alloc_phys_block() {
        return Ok(pa);
    }
    let _ = drain_quarantine_now();
    if let Ok(pa) = alloc_phys_block() {
        return Ok(pa);
    }
    // No 2 MiB block free: page out another whole block (own space first, D-10).
    if page_out_one_block_for_self(e, proc, exclude)
        && let Ok(pa) = alloc_phys_block()
    {
        return Ok(pa);
    }
    // Retry briefly while waking the background pager (live kernel only).
    #[cfg(not(test))]
    {
        port::pageout::wake_pager();
        for _ in 0..20 {
            let _ = drain_quarantine_now();
            if let Ok(pa) = alloc_phys_block() {
                return Ok(pa);
            }
            let _ = port::kproc::sleep_ms(1);
        }
    }
    port::palloc::record_no_block();
    Err(OOM_NO_2M_BLOCK)
}

/// Per-CPU re-entrancy guard for [`evict_re_readable_then_anon`].
static IN_ALLOC_RECLAIM: [AtomicBool; port::smp::MAX_CPUS] =
    [const { AtomicBool::new(false) }; port::smp::MAX_CPUS];

/// The fork in flight on each CPU: its process's pid, and how many pages
/// that process had resident when the copy began.  A fork copies its
/// parent's pages page for page, and under pressure each copy's frame comes
/// from the parent's own pages (D-10's self-reclaim), so the parent's log
/// falls as the copy goes — while the child's, which is what those pages
/// became, counts for nothing until the fork is done.  A pass inside that
/// window found the largest log at 336 pages, made a heavy floor of 84,
/// and paged out the cold stack pages of `rc` (103 resident) and `paqfs`
/// (129): the swap gate's post-exit reading of `4/2048` and `7/2048`,
/// about one run in fifteen.  [`pager_reclaim_anon_batch`] reads these
/// under `PROC_TABLE`; the fork enters before its first step that takes
/// the table, and leaves after its last.
#[cfg(not(test))]
static FORK_IN_FLIGHT: [AtomicU64; port::smp::MAX_CPUS] =
    [const { AtomicU64::new(0) }; port::smp::MAX_CPUS];
#[cfg(not(test))]
static FORK_ENTRY_RES: [AtomicUsize; port::smp::MAX_CPUS] =
    [const { AtomicUsize::new(0) }; port::smp::MAX_CPUS];

/// A fork's mark: `rfork_clone` holds it around the copy, so it is
/// cleared on every way out.  A host test's is its thread's own (the
/// suite's threads share the table and fork under one another).
pub(crate) struct ForkInFlight {
    #[cfg_attr(test, allow(dead_code))]
    cpu: usize,
}

#[cfg(test)]
thread_local! {
    static TEST_FORK: core::cell::Cell<(u64, usize)> = const { core::cell::Cell::new((0, 0)) };
}

impl ForkInFlight {
    pub(crate) fn enter(pid: u64, entry_res: usize) -> Self {
        let cpu = current_core_id().min(port::smp::MAX_CPUS - 1);
        #[cfg(test)]
        TEST_FORK.with(|fork| fork.set((pid, entry_res)));
        #[cfg(not(test))]
        {
            FORK_ENTRY_RES[cpu].store(entry_res, Ordering::Relaxed);
            FORK_IN_FLIGHT[cpu].store(pid, Ordering::Release);
        }
        Self { cpu }
    }
}

impl Drop for ForkInFlight {
    fn drop(&mut self) {
        #[cfg(test)]
        TEST_FORK.with(|fork| fork.set((0, 0)));
        #[cfg(not(test))]
        FORK_IN_FLIGHT[self.cpu].store(0, Ordering::Release);
    }
}

/// Whether the frames a batch was asked for are still wanting at its
/// commit ([`pager_reclaim_anon_batch`]): none is now.  A host test says so
/// itself (`test_pressure_gone`): the host has no allocator.
#[cfg(test)]
thread_local! {
    static TEST_PRESSURE: core::cell::Cell<Option<usize>> = const { core::cell::Cell::new(None) };
}

/// A host test's word on the pressure: gone, or (the default) still there.
#[cfg(test)]
pub(crate) fn test_pressure_gone(gone: bool) {
    TEST_PRESSURE.with(|p| p.set(if gone { Some(0) } else { None }));
}

fn pressure_gone() -> bool {
    #[cfg(test)]
    {
        return TEST_PRESSURE.with(|p| p.get() == Some(0));
    }
    #[cfg(not(test))]
    {
        crate::pagealloc::deficit_to_target() == 0
    }
}

/// The most any fork in flight began with (0 with none), and the pids of
/// those in flight (0 where none).
fn forks_in_flight() -> (usize, [u64; port::smp::MAX_CPUS]) {
    let mut pids = [0u64; port::smp::MAX_CPUS];
    #[cfg(test)]
    {
        let (pid, entry_res) = TEST_FORK.with(|fork| fork.get());
        pids[0] = pid;
        return (if pid == 0 { 0 } else { entry_res }, pids);
    }
    #[cfg(not(test))]
    {
        let mut entry_res = 0;
        for (cpu, pid) in pids.iter_mut().enumerate() {
            *pid = FORK_IN_FLIGHT[cpu].load(Ordering::Acquire);
            if *pid != 0 {
                entry_res = entry_res.max(FORK_ENTRY_RES[cpu].load(Ordering::Relaxed));
            }
        }
        (entry_res, pids)
    }
}

/// D-13 named OOM death string when swap is active, or `fallback` when no swap
/// engine is installed (keeps non-swap fault paths unchanged).
pub(crate) fn oom_reason(fallback: &'static str) -> &'static str {
    let Some(e) = engine() else {
        return fallback;
    };
    let st = e.store_stats();
    if st.zram_max_arenas == 0 || st.zram_arenas >= st.zram_max_arenas {
        OOM_ZRAM_FULL
    } else {
        OOM_NOTHING_TO_PAGE
    }
}

/// Minimum droppable clean text/image pages left resident during proactive
/// reserve-cushion and background clean reclaim while `free > 16`.  Prevents
/// executing code that spans two text pages from ping-pong evicting its own
/// text while free frames remain.  True exhaustion (`alloc_clean` at 0 free)
/// still calls `evict_re_readable_then_anon` and evicts all droppable pages.
const RESERVE_CLEAN_FLOOR: usize = 8;

/// Proactive reserve-cushion reclaim called from `allocate_physpage` when
/// `free_frames_approx() <= SWAP_RESERVE_FRAMES`.  No-op when swap is inactive;
/// keeps `RESERVE_CLEAN_FLOOR` hot text pages in `PAGE_CACHE` and falls through
/// to inline anonymous reclaim whenever clean eviction falls short of `target`.
pub(crate) fn evict_for_swap_reserve(target: usize) -> usize {
    if engine().is_none() {
        return 0;
    }
    let droppable = port::palloc::cache_stats().droppable as usize;
    let clean = if droppable > RESERVE_CLEAN_FLOOR {
        proc::evict_re_readable_pages((droppable - RESERVE_CLEAN_FLOOR).min(target))
    } else {
        0
    };
    if clean >= target {
        return clean;
    }
    clean + reclaim_anon_inline(target.saturating_sub(clean).max(FALLBACK_BATCH_PAGES))
}

/// Unified `PageAlloc::alloc_clean` evictor callback: reclaims clean image
/// pages first (cheapest); if clean eviction did not satisfy `target` and swap
/// is active, falls through to inline anonymous reclaim (quarantine drain,
/// bounded self-reclaim of count-1 anonymous pages / whole self blocks, and a
/// brief pager wait).
pub(crate) fn evict_re_readable_then_anon(target: usize) -> usize {
    let clean = proc::evict_re_readable_pages(target);
    if clean >= target {
        return clean;
    }
    clean + reclaim_anon_inline(target.saturating_sub(clean).max(FALLBACK_BATCH_PAGES))
}

fn reclaim_anon_inline(target: usize) -> usize {
    let Some(e) = engine() else {
        return 0;
    };
    let cpu = current_core_id().min(port::smp::MAX_CPUS - 1);
    if IN_ALLOC_RECLAIM[cpu]
        .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        return 0;
    }

    // To its return a user proc here is waiting for frames: count it
    // (`Proc::frame_wait`), so the pager ages none of its pages meanwhile.
    // The call never leaves the proc's context, so the same proc uncounts.
    let mut waiter = false;
    if let Some(cur) = proc::current() && !cur.is_kproc {
        cur.frame_wait.fetch_add(1, Ordering::Relaxed);
        waiter = true;
    }
    let mut reclaimed = drain_quarantine_now();
    if reclaimed == 0
        && let Some(mut cur) = proc::current()
        && !cur.is_kproc
    {
        let (own, _zram_full) =
            reclaim_own_anon_pages(e, &mut cur, usize::MAX, target.max(FALLBACK_BATCH_PAGES));
        reclaimed = own;
        if reclaimed < 4 && page_out_one_block_for_self(e, &cur, None) {
            reclaimed = reclaimed.saturating_add(port::palloc::FRAMES_PER_BLOCK);
        }
        if reclaimed == 0 {
            let (shared_own, _) =
                reclaim_own_shared_pages(e, &cur, usize::MAX, target.max(FALLBACK_BATCH_PAGES));
            reclaimed = shared_own;
        }
    }
    IN_ALLOC_RECLAIM[cpu].store(false, Ordering::Release);

    if reclaimed == 0 && proc::current().is_some_and(|cur| !cur.is_kproc) {
        // Wake the background pager (which can reclaim SharedSegments and
        // other processes' anonymous pages) and wait briefly if free frames
        // are critically low (< 16, one 64 KiB zram arena).
        port::pageout::wake_pager();
        for _ in 0..5 {
            reclaimed = drain_quarantine_now();
            if reclaimed > 0 || crate::pagealloc::free_frames_approx() > 16 {
                reclaimed = reclaimed.max(1);
                break;
            }
            port::pageout::wake_pager();
            let _ = port::kproc::sleep_ms(2);
        }
    }
    if waiter && let Some(cur) = proc::current() {
        cur.frame_wait.fetch_sub(1, Ordering::Relaxed);
    }

    reclaimed
}

/// Allocate one zeroed physical page for a user fault (or `brk` growth):
/// 1. Fast path via `alloc_phys_page()` (which already runs clean-cache eviction).
/// 2. Drain any ready epoch-quarantined frames and retry.
/// 3. Bounded self-reclaim of up to 32 of `proc`'s own count-1 private anonymous
///    pages (D-10: local `invlpg`, zero IPI, zero epoch) and retry.
/// 4. Brief wait (up to 20 ms, D-05) for background pager / shared-segment
///    reclaim and retry.
/// 5. Fail with the exact D-13 death string (`OOM_ZRAM_FULL` or
///    `OOM_NOTHING_TO_PAGE`).
pub(crate) fn alloc_phys_page_for_fault(proc: &mut Proc, exclude_va: usize) -> Result<u64, &'static str> {
    if let Ok(pa) = alloc_phys_page() {
        return Ok(pa);
    }
    // The slow path is a wait for frames: the proc is counted
    // (`Proc::frame_wait`) until it returns, whichever way.
    proc.frame_wait.fetch_add(1, Ordering::Relaxed);
    let got = alloc_phys_page_for_fault_slow(proc, exclude_va);
    proc.frame_wait.fetch_sub(1, Ordering::Relaxed);
    got
}

fn alloc_phys_page_for_fault_slow(proc: &mut Proc, exclude_va: usize) -> Result<u64, &'static str> {
    let Some(e) = engine() else {
        return Err("fault: phys page alloc failed");
    };

    port::pageout::wake_pager();
    if drain_quarantine_now() > 0 && let Ok(pa) = alloc_phys_page() {
        return Ok(pa);
    }

    let (reclaimed, _saw_zram_full) = reclaim_own_anon_pages(e, proc, exclude_va, FALLBACK_BATCH_PAGES);
    if reclaimed > 0 && let Ok(pa) = alloc_phys_page() {
        return Ok(pa);
    }
    if reclaimed == 0 {
        if page_out_one_block_for_self(e, proc, None)
            && let Ok(pa) = alloc_phys_page()
        {
            return Ok(pa);
        }
        let (shared_reclaimed, _) =
            reclaim_own_shared_pages(e, proc, exclude_va, FALLBACK_BATCH_PAGES);
        if shared_reclaimed > 0 && let Ok(pa) = alloc_phys_page() {
            return Ok(pa);
        }
    }

    if let Some(pa) = port::pageout::wait_for_pager_briefly(|| {
        alloc_phys_page().ok().map(PhysAddr::new)
    }) {
        return Ok(pa.addr());
    }

    let st = e.store_stats();
    let zram_full = st.zram_max_arenas == 0 || st.zram_arenas >= st.zram_max_arenas;
    Err(if zram_full { OOM_ZRAM_FULL } else { OOM_NOTHING_TO_PAGE })
}

/// Self-reclaim up to `limit` 4 KiB pages from `SharedSegment`s attached by
/// `proc` when private self-reclaim finds nothing compressible (uses one eager
/// shootdown for the batch, identical to `page_out_one_block_for_self`).
fn reclaim_own_shared_pages(
    e: &PageOutEngine<ArchFramesNoEvict>,
    proc: &Proc,
    exclude_va: usize,
    limit: usize,
) -> (usize, bool) {
    let mut own_ids: Vec<SharedId> = Vec::new();
    if let Some(segs) = proc.segments.as_ref() {
        for seg in &segs.attached {
            if let Some(id) = seg.segment
                && !own_ids.contains(&id)
            {
                own_ids.push(id);
            }
        }
    }
    if own_ids.is_empty() {
        return (0, false);
    }
    let max_pick = limit.min(FALLBACK_BATCH_PAGES);
    let mut total_freed = 0usize;
    let mut saw_zram_full = false;

    for id in own_ids {
        let owner = OwnerId::Shared(id);
        let my_base = sharedseg::attached_base(proc, id);
        for _round in 0..4 {
            let mut cands = [None::<EvictCandidate>; FALLBACK_BATCH_PAGES];
            let mut ncand = 0usize;
            let mut scanned_all = false;
            sharedseg::with_segment_for_pass_a_scan(id, |seg_pages| {
                let node = LockNode::new();
                let table = PROC_TABLE.lock(&node);
                let blocks = seg_pages.block_count();
                if blocks == 0 {
                    scanned_all = true;
                    return;
                }
                let start = e.clock_hand(owner) % blocks;
                let mut hand = start;
                let mut visited = 0usize;
                while visited < blocks && ncand < max_pick {
                    let blk = hand;
                    hand = (hand + 1) % blocks;
                    visited += 1;
                    seg_pages.for_each_in_block_held(blk, |rec| {
                        if ncand >= max_pick || rec.is_block {
                            return;
                        }
                        if my_base.is_some_and(|b| b + rec.offset == exclude_va) {
                            return;
                        }
                        let pa = rec.frame;
                        if crate::pagealloc::is_pinned(PhysAddr::new(pa)) {
                            return;
                        }
                        let vpn = (rec.offset >> 12) as u64;
                        if !e.mark_evicting(owner, vpn) {
                            return;
                        }
                        // The leaves of every holder; this CPU's own flushed.
                        let mine = sharedseg::attached_base(proc, id).map(|base| base + rec.offset);
                        if !take_leaves(e, owner, vpn, pa, false, &mut |on| {
                            holders_leaves(&table, id, rec.offset, &mut *on)
                        }) {
                            return;
                        }
                        if let Some(va) = mine {
                            invlpg(va);
                        }
                        cands[ncand] = Some(EvictCandidate {
                            owner,
                            vpn,
                            va: rec.offset,
                            pa,
                            kind_code: kind_code(SegKind::Attached) as u8,
                            pid: 0,
                            is_rfmem: false,
                        });
                        ncand += 1;
                    });
                }
                scanned_all = visited >= blocks;
                e.set_clock_hand(owner, hand);
            });

            if ncand == 0 {
                break;
            }
            port::smp::request_shootdown(None);
            for cand in cands[..ncand].iter().flatten() {
                let mut refs_to_release = 0usize;
                match e.finish_pass_b_one(
                    cand,
                    true,
                    || commit_pass_b_candidate(e, cand, &mut refs_to_release),
                    || restore_pass_b_candidate(e, cand),
                ) {
                    PassBResult::SwappedOut => {
                        let mut last = false;
                        for _ in 0..refs_to_release {
                            if release_user_page(cand.pa) {
                                last = true;
                            }
                        }
                        if last {
                            free_phys_page(cand.pa);
                        }
                        total_freed += 1;
                    }
                    PassBResult::SwapFull => {
                        saw_zram_full = true;
                    }
                    PassBResult::Incompressible | PassBResult::Canceled => {}
                }
            }
            if total_freed > 0 || saw_zram_full || scanned_all {
                break;
            }
        }
        if total_freed >= max_pick || saw_zram_full {
            break;
        }
    }
    (total_freed, saw_zram_full)
}

/// Self-reclaim up to `limit` count-1 private anonymous pages belonging to the
/// CURRENT process (`proc` is running on this CPU alone; local `invlpg` is
/// sufficient with no epoch or IPI, plan 17-02 section B & E).
fn reclaim_own_anon_pages(
    e: &PageOutEngine<ArchFramesNoEvict>,
    proc: &mut Proc,
    exclude_va: usize,
    limit: usize,
) -> (usize, bool) {
    let Some(space) = proc.private_space else { return (0, false) };
    let owner = OwnerId::Private(space);
    let max_pick = limit.min(FALLBACK_BATCH_PAGES);
    let mut total_freed = 0usize;
    let mut saw_zram_full = false;

    // Up to 4 bounded rounds when a batch hits clustered incompressible noise,
    // stopping as soon as any frames are freed or zram fills.
    for _round in 0..4 {
        let mut cands = [None::<EvictCandidate>; FALLBACK_BATCH_PAGES];
        let mut ncand = 0usize;
        let mut scanned_all = false;

        // Pick candidates under PROC_TABLE(50) -> PageOut(57).
        {
            let node = LockNode::new();
            let _table = PROC_TABLE.lock(&node);
            let blocks = proc.mapping_log.block_count();
            if blocks > 0 {
                let start = e.clock_hand(owner) % blocks;
                let mut visited = 0usize;
                let mut hand = start;
                while visited < blocks && ncand < max_pick {
                    let blk = hand;
                    hand = (hand + 1) % blocks;
                    visited += 1;
                    proc.mapping_log.for_each_in_block_held(blk, |rec| {
                        if ncand >= max_pick || rec.va == exclude_va {
                            return;
                        }
                        if !is_own_private_anon(proc, &rec) {
                            return;
                        }
                        let pa = rec.phys as u64;
                        if crate::pagealloc::is_pinned(PhysAddr::new(pa)) {
                            return;
                        }
                        let Some(slot) = pml4_leaf_slot(proc.pml4_pa, rec.va) else { return };
                        let pte = pte_load(slot);
                        if pte & PTE_P == 0 || (pte & PTE_PA_MASK) != pa {
                            return;
                        }
                        // Untouched Data belongs to PAGE_CACHE, not anonymous swap.
                        if rec.kind == SegKind::Data && (pte & PTE_D) == 0 {
                            return;
                        }
                        let Some(cand_space) = proc.swap_space_for(rec.kind) else { return };
                        let cand_owner = OwnerId::Private(cand_space);
                        let vpn = (rec.va >> 12) as u64;
                        if !e.mark_evicting(cand_owner, vpn) {
                            return;
                        }
                        if !take_leaves(e, cand_owner, vpn, pa, false, &mut |on| on(slot)) {
                            return;
                        }
                        invlpg(rec.va);
                        cands[ncand] = Some(EvictCandidate {
                            owner: cand_owner,
                            vpn,
                            va: rec.va,
                            pa,
                            kind_code: kind_code(rec.kind) as u8,
                            pid: proc.pid,
                            is_rfmem: false,
                        });
                        ncand += 1;
                    });
                }
                scanned_all = visited >= blocks;
                e.set_clock_hand(owner, hand);
            }
        }

        if ncand == 0 {
            break;
        }
        for cand in cands[..ncand].iter().flatten() {
            let res = e.finish_pass_b_one(
                cand,
                true,
                || {
                    let node = LockNode::new();
                    let _table = PROC_TABLE.lock(&node);
                    if proc.mapping_log.get(cand.va).is_none_or(|r| r.phys as u64 != cand.pa) {
                        return false;
                    }
                    if e.commit_evicting_to_swapped(cand.owner, cand.vpn) {
                        proc.mapping_log.remove(cand.va);
                        true
                    } else {
                        false
                    }
                },
                || {
                    let node = LockNode::new();
                    let _table = PROC_TABLE.lock(&node);
                    if e.clear_evicting_stay_resident(cand.owner, cand.vpn)
                        && let Some(slot) = pml4_leaf_slot(proc.pml4_pa, cand.va)
                    {
                        let kind = kind_of(u64::from(cand.kind_code));
                        pte_restore(slot, (cand.pa & PTE_PA_MASK) | kind.pte() | PTE_A);
                    }
                },
            );
            match res {
                PassBResult::SwappedOut => {
                    if kind_of(u64::from(cand.kind_code)) == SegKind::Data
                        && let Some(cache) = crate::pagealloc::page_cache()
                    {
                        cache.mark_data_dirty(PhysAddr::new(cand.pa));
                    }
                    free_phys_page(cand.pa);
                    total_freed += 1;
                }
                PassBResult::SwapFull => {
                    saw_zram_full = true;
                }
                PassBResult::Incompressible | PassBResult::Canceled => {}
            }
        }
        if total_freed > 0 || saw_zram_full || scanned_all {
            break;
        }
    }
    (total_freed, saw_zram_full)
}

/// True if `rec` is a count-1 private anonymous page owned exclusively by `proc`
/// (not `Text`, not a `SharedSegment`, not an RFMEM-shared `Data`/`Bss` page).
fn is_own_private_anon(proc: &Proc, rec: &MappingRecord) -> bool {
    match rec.kind {
        // Never synchronously self-evict our own live text, stack, or TOS
        // page (reclaim_own_anon_pages does not check PTE_A and evicting the
        // active stack triggers an immediate text <-> stack fault ping-pong).
        SegKind::Text | SegKind::Rodata | SegKind::Stack | SegKind::Tos => false,
        SegKind::Data | SegKind::Bss => proc.rfmem_family.is_none(),
        SegKind::Attached | SegKind::AttachedReadOnly => proc
            .segments
            .as_ref()
            .and_then(|s| s.attached_at(rec.va))
            .is_none_or(|seg| !seg.shared && seg.segment.is_none()),
    }
}

// ---------------------------------------------------------------------------
// Background pager stages (clean epoch-quarantine + anonymous Pass A/B)
// ---------------------------------------------------------------------------

/// Stage 1 & 2 of the background pager: reclaim clean page-cache frames via
/// plan 17-01's clock sweep.  Unmapped frames return immediately with zero
/// flush; mapped frames enter `Quarantine` under ONE zero-IPI epoch (D-08).
fn pager_reclaim_clean_batch(want: usize) -> usize {
    let Some(cache) = crate::pagealloc::page_cache() else { return 0 };
    let Some(e) = engine() else { return 0 };
    let budget = if crate::pagealloc::free_frames_approx() > 4 {
        let droppable = port::palloc::cache_stats().droppable as usize;
        if droppable <= RESERVE_CLEAN_FLOOR {
            return 0;
        }
        (droppable - RESERVE_CLEAN_FLOOR).min(want)
    } else {
        want
    };
    let victims = cache.reclaim(crate::pagealloc::is_pinned, proc::evict_user_frame, budget);
    if victims.is_empty() {
        return 0;
    }
    port::palloc::record_evict_call();

    let mut mapped = [PhysAddr::new(0); PAGER_BATCH_PAGES];
    let mut nmapped = 0usize;
    let mut freed_now = 0usize;
    for (cand, _flush_va) in victims {
        if cand.rmaps.is_empty() {
            match crate::pagealloc::deallocate_physpage(cand.pa) {
                Ok(()) => port::palloc::record_evict_reclaimed(),
                Err(_) => port::palloc::record_evict_free_failure(),
            }
            freed_now += 1;
        } else if nmapped < mapped.len() {
            mapped[nmapped] = cand.pa;
            nmapped += 1;
        } else {
            port::smp::request_shootdown(None);
            match crate::pagealloc::deallocate_physpage(cand.pa) {
                Ok(()) => port::palloc::record_evict_reclaimed(),
                Err(_) => port::palloc::record_evict_free_failure(),
            }
            freed_now += 1;
        }
    }
    if freed_now > 0 {
        e.record_clean_unmapped(freed_now as u64);
    }
    if nmapped > 0 {
        let seq = port::smp::request_epoch();
        let mut quarantined = 0usize;
        for &pa in &mapped[..nmapped] {
            if e.quarantine_push(pa, seq) {
                quarantined += 1;
            } else {
                // Quarantine full: fall back to eager shootdown so frame is never leaked.
                port::smp::request_shootdown(None);
                match crate::pagealloc::deallocate_physpage(pa) {
                    Ok(()) => port::palloc::record_evict_reclaimed(),
                    Err(_) => port::palloc::record_evict_free_failure(),
                }
                freed_now += 1;
            }
        }
        e.record_clean_mapped(nmapped as u64);
        return freed_now + quarantined;
    }
    freed_now
}

#[derive(Clone, Copy)]
struct BlockEvictCandidate {
    id: SharedId,
    win_off: usize,
    base_vpn: u64,
    block_pa: u64,
}

/// Stage 3 of the background pager: Pass A (clock second-chance via `PTE_A`,
/// clear leaves, set `evicting`) -> ONE `request_epoch()` -> wait `epoch_passed`
/// (1 ms sleeps) -> Pass B (compress, index, commit, free frames immediately).
/// The pager's second chance on `proc`'s leaf `slot`: true when the page
/// is left alone this sweep.  A running owner's accessed page is skipped
/// and its bit cleared for the next sweep; a process blocked waiting for
/// a frame (`Proc::frame_wait`) keeps an accessed page AND its bit.  It
/// cannot touch its pages meanwhile, so clearing would only make its
/// working set look cold: the frames the pager took from it were spent
/// on the page-in they made necessary, and the probe that went without
/// a frame never learned it (2026-12-03).  A 2 MiB block is not covered
/// ([`second_chance_keeps_block`]).
fn second_chance_keeps(proc: &Proc, slot: *mut u64) -> bool {
    if proc.waiting_for_frame() {
        pte_load(slot) & PTE_A != 0
    } else {
        pte_test_and_clear_accessed(slot)
    }
}

/// The pager's second chance on a holder's 2 MiB leaf: any holder's
/// block is aged the same way, waiting or not.  [`second_chance_keeps`]
/// is for a page the waiter may run next.  A block's page-out frees 512
/// frames for the one page-in it answers, so there is nothing to cycle;
/// and a process that faults on every step of its work is waiting
/// whenever the pager looks.  Under the page's rule its blocks were never
/// aged, the pager fed on the program's cold text instead, and no block
/// ever went out (the aarch64 swap gate's bigblock stage, one run in
/// 2026-12-03: `expected whole-block swap (block_out=0->0 block_in=0->0)`,
/// the guest's console a page-in of the program's text a line).
fn second_chance_keeps_block(_proc: &Proc, slot: *mut u64) -> bool {
    pte_test_and_clear_accessed(slot)
}

fn pager_reclaim_anon_batch(want: usize) -> usize {
    let Some(e) = engine() else { return 0 };
    const ANON_BATCH_MAX: usize = 128;
    let floor = want.clamp(1, ANON_BATCH_MAX);
    let max_pick = crate::pagealloc::deficit_to_target().clamp(floor, ANON_BATCH_MAX);
    let mut cands = alloc::vec![None::<EvictCandidate>; max_pick];
    let mut ncand = 0usize;
    let mut block_cands = [None::<BlockEvictCandidate>; 2];
    let mut nblocks = 0usize;
    let cursor = e.next_rr_cursor();

    // Estimate the largest resident SharedSegment (counting 512 pages per 2 MiB
    // block) so D-10 proportional tiering never treats small idle daemons
    // (`init`, `rc`, `paqfs`) as heavy consumers while a process holds large
    // promoted 2 MiB shared blocks.
    let mut seg_ids = [None::<SharedId>; 64];
    let nsegs = sharedseg::collect_live_ids(&mut seg_ids);
    let mut max_shared_pages = 0usize;
    for id in seg_ids[..nsegs].iter().flatten().copied() {
        if !scan_takes_seg(id) {
            continue;
        }
        sharedseg::with_segment_for_pass_a(id, |seg_pages| {
            let node = LockNode::new();
            let _table = PROC_TABLE.lock(&node);
            let mut count = 0usize;
            for blk in 0..seg_pages.block_count() {
                seg_pages.for_each_in_block_held(blk, |rec| {
                    count += if rec.is_block { port::palloc::FRAMES_PER_BLOCK } else { 1 };
                });
            }
            if count > max_shared_pages {
                max_shared_pages = count;
            }
        });
    }

    // Pass A (part 1): heavy private and RFMEM processes (`res_len >= heavy_floor`,
    // D-10 proportional).  Small idle procs (`< heavy_floor`) only run in the
    // fallback tier below if neither heavy private procs nor SharedSegments
    // produced any candidates or clock clears.
    let mut cleared_heavy = false;
    let fork_dominates;
    {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let nslots = table.procs.len();
        let max_proc_res = table
            .procs
            .iter()
            .flatten()
            .filter(|p| !p.is_kproc && p.state != ProcState::Moribund && p.segments.is_some())
            .map(|p| p.mapping_log.len())
            .max()
            .unwrap_or(0);
        // A fork's pages go into its child as the copy goes, and the
        // child's count for nothing until it is done: the floor keeps a
        // quarter of what the fork began with, and the forking process
        // stays heavy whatever it holds now.
        let (fork_entry_res, forkers) = forks_in_flight();
        let table_res = max_proc_res.max(max_shared_pages);
        fork_dominates = fork_entry_res > table_res;
        let heavy_floor = (table_res.max(fork_entry_res) / 4).max(64);
        let tier = 0usize;
        let min_res = heavy_floor;
        let priv_pick = if nsegs > 0 { (max_pick / 2).max(1) } else { max_pick };
        {
            for offset in 0..nslots {
                if ncand >= priv_pick {
                    break;
                }
                let idx = (cursor + offset) % nslots;
                let Some(proc) = table.procs[idx].as_ref() else { continue };
                if !scan_takes_pid(proc.pid) {
                    continue;
                }
                if proc.is_kproc || proc.state == ProcState::Moribund || proc.segments.is_none() {
                    continue;
                }
                let res_len = proc.mapping_log.len();
                if res_len < min_res && !forkers.contains(&proc.pid) {
                    continue;
                }
                let blocks = proc.mapping_log.block_count();
                if blocks == 0 {
                    continue;
                }
                let Some(priv_space) = proc.private_space else { continue };
                let start = e.clock_hand(OwnerId::Private(priv_space)) % blocks;
                let mut hand = start;
                let max_blocks = blocks.min(32);
                let mut picked_this_proc = 0usize;
                let proc_quota = (res_len / 32).max(2).min(priv_pick - ncand);

                for _ in 0..max_blocks {
                    if ncand >= priv_pick || picked_this_proc >= proc_quota {
                        break;
                    }
                    let blk = hand;
                    hand = (hand + 1) % blocks;
                    proc.mapping_log.for_each_in_block_held(blk, |rec| {
                        if ncand >= priv_pick || picked_this_proc >= proc_quota {
                            return;
                        }
                        if matches!(rec.kind, SegKind::Text | SegKind::Rodata) {
                            return;
                        }
                        // SharedSegment pages are handled in part 2 below.
                        if matches!(rec.kind, SegKind::Attached | SegKind::AttachedReadOnly)
                            && proc
                                .segments
                                .as_ref()
                                .and_then(|s| s.attached_at(rec.va))
                                .is_some_and(|seg| seg.shared || seg.segment.is_some())
                        {
                            return;
                        }
                        // An `rfork(RFSTACK)` made this proc's stack-segment
                        // pages one frame in two tables (plan 09-16): the
                        // copy a swap would free is the other's page.
                        if rec.kind == SegKind::Stack && proc.stack_shared {
                            return;
                        }
                        let pa = rec.phys as u64;
                        if crate::pagealloc::is_pinned(PhysAddr::new(pa)) {
                            return;
                        }
                        let Some(slot) = pml4_leaf_slot(proc.pml4_pa, rec.va) else { return };
                        let pte = pte_load(slot);
                        if pte & PTE_P == 0 || (pte & PTE_PA_MASK) != pa {
                            return;
                        }
                        if rec.kind == SegKind::Data && (pte & PTE_D) == 0 {
                            return;
                        }

                        let is_rfmem_data = matches!(rec.kind, SegKind::Data | SegKind::Bss)
                            && proc.rfmem_family.is_some();
                        let Some(space) = proc.swap_space_for(rec.kind) else { return };
                        let owner = OwnerId::Private(space);
                        let vpn = (rec.va >> 12) as u64;

                        if is_rfmem_data {
                            let fam = proc.rfmem_family.unwrap();
                            let mut any_accessed = false;
                            for m in table.procs.iter().flatten() {
                                if m.rfmem_family != Some(fam) || m.state == ProcState::Moribund {
                                    continue;
                                }
                                if let Some(mslot) = pml4_leaf_slot(m.pml4_pa, rec.va) {
                                    let mpte = pte_load(mslot);
                                    if mpte & PTE_P != 0
                                        && (mpte & PTE_PA_MASK) == pa
                                        && second_chance_keeps(m, mslot)
                                    {
                                        any_accessed = true;
                                    }
                                }
                            }
                            if any_accessed {
                                if tier == 0 {
                                    cleared_heavy = true;
                                }
                                return;
                            }
                            if !e.mark_evicting(owner, vpn) {
                                return;
                            }
                            if !take_leaves(e, owner, vpn, pa, false, &mut |on| {
                                family_leaves(&table, fam, rec.va, &mut *on)
                            }) {
                                return;
                            }
                        } else {
                            if second_chance_keeps(proc, slot) {
                                if tier == 0 {
                                    cleared_heavy = true;
                                }
                                return;
                            }
                            if !e.mark_evicting(owner, vpn) {
                                return;
                            }
                            if !take_leaves(e, owner, vpn, pa, false, &mut |on| on(slot)) {
                                return;
                            }
                        }

                        cands[ncand] = Some(EvictCandidate {
                            owner,
                            vpn,
                            va: rec.va,
                            pa,
                            kind_code: kind_code(rec.kind) as u8,
                            pid: proc.pid,
                            is_rfmem: is_rfmem_data,
                        });
                        ncand += 1;
                        picked_this_proc += 1;
                    });
                }
                e.set_clock_hand(OwnerId::Private(priv_space), hand);
            }
        }
    }

    // Pass A (part 2): SharedSegments (lock order VmShared(30) -> ProcTable(50) -> PageOut(57)).
    let mut cleared_shared = false;
    if ncand < max_pick || nblocks < block_cands.len() {
        for offset in 0..nsegs {
            if ncand >= max_pick && nblocks >= block_cands.len() {
                break;
            }
            let Some(id) = seg_ids[(cursor + offset) % nsegs] else { continue };
            if !scan_takes_seg(id) {
                continue;
            }
            let owner = OwnerId::Shared(id);
            if sharedseg::with_segment_for_pass_a_scan(id, |seg_pages| {
                let node = LockNode::new();
                let table = PROC_TABLE.lock(&node);
                let blocks = seg_pages.block_count();
                if blocks == 0 {
                    return;
                }
                let start = e.clock_hand(owner) % blocks;
                let mut hand = start;
                let max_blocks = blocks.min(64);
                for _ in 0..max_blocks {
                    if ncand >= max_pick && nblocks >= block_cands.len() {
                        break;
                    }
                    let blk = hand;
                    hand = (hand + 1) % blocks;
                    seg_pages.for_each_in_block_held(blk, |rec| {
                        let pa = rec.frame;
                        if rec.is_block {
                            if nblocks >= block_cands.len() {
                                return;
                            }
                            if crate::pagealloc::is_pinned(PhysAddr::new(pa)) {
                                return;
                            }
                            let mut any_accessed = false;
                            for p in table.procs.iter().flatten() {
                                if p.state == ProcState::Moribund {
                                    continue;
                                }
                                let Some(base) = sharedseg::attached_base(p, id) else { continue };
                                let va = base + rec.offset;
                                if let Some((slot, sz)) = pml4_leaf_slot_with_size(p.pml4_pa, va)
                                    && sz == PAGE_SIZE_2M
                                {
                                    let pte = pte_load(slot);
                                    if pte & PTE_P != 0
                                        && (pte & PTE_2M_ADDR_MASK) == pa
                                        && second_chance_keeps_block(p, slot)
                                    {
                                        any_accessed = true;
                                    }
                                }
                            }
                            if any_accessed {
                                cleared_shared = true;
                                return;
                            }
                            let base_vpn = (rec.offset >> 12) as u64;
                            if !e.mark_evicting(owner, base_vpn) {
                                return;
                            }
                            if !take_leaves(e, owner, base_vpn, pa, true, &mut |on| {
                                holders_block_leaves(&table, id, rec.offset, &mut *on)
                            }) {
                                return;
                            }
                            block_cands[nblocks] = Some(BlockEvictCandidate {
                                id,
                                win_off: rec.offset,
                                base_vpn,
                                block_pa: pa,
                            });
                            nblocks += 1;
                            return;
                        }
                        if ncand >= max_pick {
                            return;
                        }
                        if crate::pagealloc::is_pinned(PhysAddr::new(pa)) {
                            return;
                        }
                        let mut any_accessed = false;
                        for p in table.procs.iter().flatten() {
                            if p.state == ProcState::Moribund {
                                continue;
                            }
                            let Some(base) = sharedseg::attached_base(p, id) else { continue };
                            let va = base + rec.offset;
                            if let Some(slot) = pml4_leaf_slot(p.pml4_pa, va) {
                                let pte = pte_load(slot);
                                if pte & PTE_P != 0 && (pte & PTE_PA_MASK) == pa && second_chance_keeps(p, slot) {
                                    any_accessed = true;
                                }
                            }
                        }
                        if any_accessed {
                            cleared_shared = true;
                            return;
                        }
                        let vpn = (rec.offset >> 12) as u64;
                        if !e.mark_evicting(owner, vpn) {
                            return;
                        }
                        if !take_leaves(e, owner, vpn, pa, false, &mut |on| {
                            holders_leaves(&table, id, rec.offset, &mut *on)
                        }) {
                            return;
                        }
                        cands[ncand] = Some(EvictCandidate {
                            owner,
                            vpn,
                            va: rec.offset,
                            pa,
                            kind_code: kind_code(SegKind::Attached) as u8,
                            pid: 0,
                            is_rfmem: false,
                        });
                        ncand += 1;
                    });
                }
                e.set_clock_hand(owner, hand);
            })
            .is_none()
            {
                cleared_shared = true;
            }
        }
    }

    // Pass A (part 3 — fallback tier): only touch small idle procs when no
    // heavy private consumer and no SharedSegment yielded any candidates or
    // second-chance clears — nor while a fork that began with more than
    // the table shows is in flight: its pages are going into the child,
    // and the small processes beside it are not the heavy consumer's
    // stand-in.  A fork that began small leaves the tier as it was.
    if ncand == 0 && nblocks == 0 && !cleared_heavy && !cleared_shared && !fork_dominates {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let nslots = table.procs.len();
        for offset in 0..nslots {
            if ncand >= max_pick {
                break;
            }
            let idx = (cursor + offset) % nslots;
            let Some(proc) = table.procs[idx].as_ref() else { continue };
            if !scan_takes_pid(proc.pid) {
                continue;
            }
            if proc.is_kproc || proc.state == ProcState::Moribund || proc.segments.is_none() {
                continue;
            }
            let res_len = proc.mapping_log.len();
            if res_len == 0 {
                continue;
            }
            let blocks = proc.mapping_log.block_count();
            if blocks == 0 {
                continue;
            }
            let Some(priv_space) = proc.private_space else { continue };
            let start = e.clock_hand(OwnerId::Private(priv_space)) % blocks;
            let mut hand = start;
            let max_blocks = blocks.min(16);
            let mut picked_this_proc = 0usize;
            // Never above the picks left (the heavy tier's form): the
            // bound may be one short of filled when this process comes, and
            // a clamp there asked min > max.
            let proc_quota = (res_len / 32).max(2).min(max_pick - ncand);
            for _ in 0..max_blocks {
                if ncand >= max_pick || picked_this_proc >= proc_quota {
                    break;
                }
                let blk = hand;
                hand = (hand + 1) % blocks;
                proc.mapping_log.for_each_in_block_held(blk, |rec| {
                    if ncand >= max_pick || picked_this_proc >= proc_quota {
                        return;
                    }
                    if matches!(rec.kind, SegKind::Text | SegKind::Rodata) {
                        return;
                    }
                    if matches!(rec.kind, SegKind::Attached | SegKind::AttachedReadOnly)
                        && proc
                            .segments
                            .as_ref()
                            .and_then(|s| s.attached_at(rec.va))
                            .is_some_and(|seg| seg.shared || seg.segment.is_some())
                    {
                        return;
                    }
                    // An `rfork(RFSTACK)` made this proc's stack-segment
                    // pages one frame in two tables (plan 09-16): the
                    // copy a swap would free is the other's page.
                    if rec.kind == SegKind::Stack && proc.stack_shared {
                        return;
                    }
                    let pa = rec.phys as u64;
                    if crate::pagealloc::is_pinned(PhysAddr::new(pa)) {
                        return;
                    }
                    let Some(slot) = pml4_leaf_slot(proc.pml4_pa, rec.va) else { return };
                    let pte = pte_load(slot);
                    if pte & PTE_P == 0 || (pte & PTE_PA_MASK) != pa {
                        return;
                    }
                    if rec.kind == SegKind::Data && (pte & PTE_D) == 0 {
                        return;
                    }
                    let is_rfmem_data = matches!(rec.kind, SegKind::Data | SegKind::Bss)
                        && proc.rfmem_family.is_some()
                        && proc.shared_data_space.is_some();
                    if is_rfmem_data {
                        return;
                    }
                    if second_chance_keeps(proc, slot) {
                        return;
                    }
                    let Some(cand_space) = proc.swap_space_for(rec.kind) else { return };
                    let owner = OwnerId::Private(cand_space);
                    let vpn = (rec.va >> 12) as u64;
                    if !e.mark_evicting(owner, vpn) {
                        return;
                    }
                    if !take_leaves(e, owner, vpn, pa, false, &mut |on| on(slot)) {
                        return;
                    }
                    cands[ncand] = Some(EvictCandidate {
                        owner,
                        vpn,
                        va: rec.va,
                        pa,
                        kind_code: kind_code(rec.kind) as u8,
                        pid: proc.pid,
                        is_rfmem: false,
                    });
                    ncand += 1;
                    picked_this_proc += 1;
                });
            }
            e.set_clock_hand(OwnerId::Private(priv_space), hand);
        }
    }

    if ncand == 0 && nblocks == 0 {
        return 0;
    }

    // One epoch covers the entire Pass A batch (MEM-23, D-08): the other
    // CPUs are asked to flush now, and the rest is waited for by the tick.
    let seq = port::smp::request_epoch();
    crate::smp::wait_for_epoch(seq, |ms| {
        let _ = port::kproc::sleep_ms(ms);
    });

    // The frames this batch was asked for may have come back while the
    // epoch was waited for: a process's exit or a segment's release
    // returns thousands in that time, and while they go back the largest
    // log can be a few hundred pages — swapstress's parent, as the fork's
    // child exits — a floor the small processes stand above.  Then nothing
    // is paged out: every leaf Pass A marked goes back as it stood.  A
    // faulter waiting the while gets its frame from the pool at its next
    // poll, as it does whenever no deficit stands.  A deficit that shrank
    // but stands is answered by the whole batch, as before.
    if pressure_gone() {
        for cand in cands[..ncand].iter().flatten() {
            restore_pass_b_candidate(e, cand);
        }
        for bcand in block_cands[..nblocks].iter().flatten() {
            restore_pass_b_block(e, bcand);
        }
        return 0;
    }

    // Pass B: compress, index, commit under lock, and free frames immediately.
    let mut freed = 0usize;
    for cand in cands[..ncand].iter().flatten() {
        let mut refs_to_release = 0usize;
        let res = e.finish_pass_b_one(
            cand,
            false,
            || commit_pass_b_candidate(e, cand, &mut refs_to_release),
            || restore_pass_b_candidate(e, cand),
        );
        if res == PassBResult::SwappedOut {
            match cand.owner {
                OwnerId::Private(_) if !cand.is_rfmem => {
                    if kind_of(u64::from(cand.kind_code)) == SegKind::Data
                        && let Some(cache) = crate::pagealloc::page_cache()
                    {
                        cache.mark_data_dirty(PhysAddr::new(cand.pa));
                    }
                    free_phys_page(cand.pa);
                }
                OwnerId::Private(_) => {
                    // RFMEM: release one SHARED_PAGES ref per removed member mapping.
                    if kind_of(u64::from(cand.kind_code)) == SegKind::Data
                        && let Some(cache) = crate::pagealloc::page_cache()
                    {
                        cache.mark_data_dirty(PhysAddr::new(cand.pa));
                    }
                    let mut last = refs_to_release == 0;
                    for _ in 0..refs_to_release {
                        if release_user_page(cand.pa) {
                            last = true;
                        }
                    }
                    if last {
                        free_phys_page(cand.pa);
                    }
                }
                OwnerId::Shared(_) => {
                    // SharedSegment: 1 segment ref + 1 per holder mapping ref.
                    let mut last = false;
                    for _ in 0..refs_to_release {
                        if release_user_page(cand.pa) {
                            last = true;
                        }
                    }
                    if last {
                        free_phys_page(cand.pa);
                    }
                }
            }
            freed += 1;
        }
    }

    // Pass B for whole 2 MiB blocks (D-06, MEM-24): compress 512 units into
    // one pinned handle-table frame, commit one index entry, call `free_block`
    // once.
    for bcand in block_cands[..nblocks].iter().flatten() {
        let mut refs_to_release = 0usize;
        let res = e.finish_pass_b_block(
            OwnerId::Shared(bcand.id),
            bcand.base_vpn,
            bcand.block_pa,
            false,
            alloc_handle_table_frame,
            write_handle_table_frame,
            free_handle_table_frame,
            || commit_pass_b_block(e, bcand, &mut refs_to_release),
            || restore_pass_b_block(e, bcand),
        );
        if res == PassBResult::SwappedOut {
            let mut last = false;
            for _ in 0..refs_to_release {
                if release_user_page(bcand.block_pa) {
                    last = true;
                }
            }
            if last {
                free_phys_block(bcand.block_pa);
            }
            freed += port::palloc::FRAMES_PER_BLOCK;
        } else if (res == PassBResult::Incompressible
            || (res == PassBResult::SwapFull && {
                let st = e.store_stats();
                st.zram_arenas < st.zram_max_arenas
            }))
            && sharedseg::demote_incompressible_block(bcand.id, bcand.win_off, bcand.block_pa)
        {
            freed += 1;
        }
    }
    freed
}

fn commit_pass_b_block(
    e: &PageOutEngine<ArchFramesNoEvict>,
    cand: &BlockEvictCandidate,
    refs_to_release: &mut usize,
) -> bool {
    let owner = OwnerId::Shared(cand.id);
    let mut ok = false;
    sharedseg::with_segment_for_pass_a(cand.id, |seg_pages| {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        if seg_pages
            .get(cand.win_off)
            .is_none_or(|r| !r.is_block || r.frame != cand.block_pa)
        {
            return;
        }
        // A holder's block leaf still in is marked before the commit's
        // look at the pins, and cleared by that hand below.
        take_hook(cand.block_pa);
        holders_block_leaves(&table, cand.id, cand.win_off, &mut |slot| {
            pte_retire_block(slot, cand.block_pa);
        });
        if pinned_after_mark(cand.block_pa, true) {
            holders_block_leaves(&table, cand.id, cand.win_off, &mut pte_unretire);
            restore_pass_b_block_held(e, &table, cand);
            return;
        }
        if !e.commit_evicting_to_swapped(owner, cand.base_vpn) {
            return;
        }
        let mut count = 0usize;
        if seg_pages.remove(cand.win_off).is_some() {
            count += 1;
        }
        for p in table.procs.iter().flatten() {
            let Some(base) = sharedseg::attached_base(p, cand.id) else { continue };
            let va_win = base + cand.win_off;
            if p.mapping_log
                .get(va_win)
                .is_some_and(|r| r.size == PAGE_SIZE_2M && r.phys as u64 == cand.block_pa)
            {
                if let Some((slot, sz)) = pml4_leaf_slot_with_size(p.pml4_pa, va_win)
                    && sz == PAGE_SIZE_2M
                    && pte_clear_retiring(slot).is_some()
                {
                    invlpg(va_win);
                }
                p.mapping_log.remove(va_win);
                count += 1;
            }
        }
        *refs_to_release = count;
        ok = true;
    });
    ok
}

fn restore_pass_b_block(e: &PageOutEngine<ArchFramesNoEvict>, cand: &BlockEvictCandidate) {
    sharedseg::with_segment_for_pass_a(cand.id, |_seg_pages| {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        restore_pass_b_block_held(e, &table, cand);
    });
}

/// [`restore_pass_b_block`] with the segment's table and `PROC_TABLE` held
/// (a commit that lets the block go).
fn restore_pass_b_block_held(
    e: &PageOutEngine<ArchFramesNoEvict>,
    table: &crate::proc::ProcTable,
    cand: &BlockEvictCandidate,
) {
    if !e.clear_evicting_stay_resident(OwnerId::Shared(cand.id), cand.base_vpn) {
        return;
    }
    for p in table.procs.iter().flatten() {
        let Some(base) = sharedseg::attached_base(p, cand.id) else { continue };
        let va_win = base + cand.win_off;
        if let Some(rec) = p.mapping_log.get(va_win)
            && rec.size == PAGE_SIZE_2M
            && rec.phys as u64 == cand.block_pa
            && let Some(pd_slot) = pml4_pd_slot(p.pml4_pa, va_win)
        {
            let entry = (cand.block_pa & PTE_2M_ADDR_MASK) | PTE_PS | rec.kind.pte() | PTE_A;
            pte_restore(pd_slot, entry);
        }
    }
}

/// Fault-path whole-block eviction (D-06, D-10): page out ONE resident 2 MiB
/// block — preferring `proc`'s own attached shared segments first, then any
/// other live shared segment — using an eager shootdown so `free_phys_block`
/// returns a free 2 MiB block immediately.
fn page_out_one_block_for_self(
    e: &PageOutEngine<ArchFramesNoEvict>,
    proc: &Proc,
    exclude: Option<(SharedId, usize)>,
) -> bool {
    let mut order: Vec<SharedId> = Vec::new();
    if let Some(segs) = proc.segments.as_ref() {
        for seg in &segs.attached {
            if let Some(id) = seg.segment
                && !order.contains(&id)
            {
                order.push(id);
            }
        }
    }
    let mut all_ids = [None::<SharedId>; 64];
    let nsegs = sharedseg::collect_live_ids(&mut all_ids);
    for id in all_ids[..nsegs].iter().flatten().copied() {
        if !order.contains(&id) {
            order.push(id);
        }
    }

    for id in order {
        if !scan_takes_seg(id) {
            continue;
        }
        let owner = OwnerId::Shared(id);
        for _attempt in 0..8 {
            let mut picked: Option<BlockEvictCandidate> = None;
            sharedseg::with_segment_for_pass_a_scan(id, |seg_pages| {
                let node = LockNode::new();
                let table = PROC_TABLE.lock(&node);
                let blocks = seg_pages.block_count();
                for blk in 0..blocks {
                    if picked.is_some() {
                        break;
                    }
                    seg_pages.for_each_in_block_held(blk, |rec| {
                        if picked.is_some() || !rec.is_block {
                            return;
                        }
                        if exclude == Some((id, rec.offset)) {
                            return;
                        }
                        let pa = rec.frame;
                        if crate::pagealloc::is_pinned(PhysAddr::new(pa)) {
                            return;
                        }
                        let base_vpn = (rec.offset >> 12) as u64;
                        if !e.mark_evicting(owner, base_vpn) {
                            return;
                        }
                        let mine = sharedseg::attached_base(proc, id).map(|base| base + rec.offset);
                        if !take_leaves(e, owner, base_vpn, pa, true, &mut |on| {
                            holders_block_leaves(&table, id, rec.offset, &mut *on)
                        }) {
                            return;
                        }
                        if let Some(va) = mine {
                            invlpg(va);
                        }
                        picked = Some(BlockEvictCandidate {
                            id,
                            win_off: rec.offset,
                            base_vpn,
                            block_pa: pa,
                        });
                    });
                }
            });

            let Some(bcand) = picked else { break };
            port::smp::request_shootdown(None);
            let mut refs_to_release = 0usize;
            let res = e.finish_pass_b_block(
                owner,
                bcand.base_vpn,
                bcand.block_pa,
                true,
                alloc_handle_table_frame,
                write_handle_table_frame,
                free_handle_table_frame,
                || commit_pass_b_block(e, &bcand, &mut refs_to_release),
                || restore_pass_b_block(e, &bcand),
            );
            if res == PassBResult::SwappedOut {
                let mut last = false;
                for _ in 0..refs_to_release {
                    if release_user_page(bcand.block_pa) {
                        last = true;
                    }
                }
                if last {
                    free_phys_block(bcand.block_pa);
                }
                return true;
            } else if (res == PassBResult::Incompressible
                || (res == PassBResult::SwapFull && {
                    let st = e.store_stats();
                    st.zram_arenas < st.zram_max_arenas
                }))
                && sharedseg::demote_incompressible_block(bcand.id, bcand.win_off, bcand.block_pa)
            {
                continue;
            }
            break;
        }
    }
    false
}

fn commit_pass_b_candidate(
    e: &PageOutEngine<ArchFramesNoEvict>,
    cand: &EvictCandidate,
    refs_to_release: &mut usize,
) -> bool {
    match cand.owner {
        OwnerId::Private(space) => {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            if !cand.is_rfmem {
                let Some(proc) = table.procs.iter().flatten().find(|p| p.pid == cand.pid && p.private_space == Some(space)) else {
                    return false;
                };
                if proc.mapping_log.get(cand.va).is_none_or(|r| r.phys as u64 != cand.pa) {
                    return false;
                }
                if !e.commit_evicting_to_swapped(cand.owner, cand.vpn) {
                    return false;
                }
                proc.mapping_log.remove(cand.va);
                *refs_to_release = 1;
                true
            } else {
                let any_live = table.procs.iter().flatten().any(|p| {
                    p.shared_data_space == Some(space)
                        && p.mapping_log.get(cand.va).is_some_and(|r| r.phys as u64 == cand.pa)
                });
                if !any_live || !e.commit_evicting_to_swapped(cand.owner, cand.vpn) {
                    return false;
                }
                let mut count = 0usize;
                for p in table.procs.iter().flatten() {
                    if p.shared_data_space == Some(space)
                        && p.mapping_log.get(cand.va).is_some_and(|r| r.phys as u64 == cand.pa)
                    {
                        p.mapping_log.remove(cand.va);
                        count += 1;
                    }
                }
                *refs_to_release = count;
                true
            }
        }
        OwnerId::Shared(id) => {
            let mut ok = false;
            sharedseg::with_segment_for_pass_a(id, |seg_pages| {
                let node = LockNode::new();
                let table = PROC_TABLE.lock(&node);
                if seg_pages.get(cand.va).is_none_or(|r| r.frame != cand.pa) {
                    return;
                }
                // A holder's leaf still in is marked before the commit's look
                // at the pins, and cleared by that hand below.
                take_hook(cand.pa);
                holders_leaves(&table, id, cand.va, &mut |slot| {
                    pte_retire(slot, cand.pa);
                });
                if pinned_after_mark(cand.pa, false) {
                    holders_leaves(&table, id, cand.va, &mut pte_unretire);
                    restore_pass_b_shared_held(e, &table, id, cand);
                    return;
                }
                if !e.commit_evicting_to_swapped(cand.owner, cand.vpn) {
                    return;
                }
                let mut count = 0usize;
                if seg_pages.remove(cand.va).is_some() {
                    count += 1;
                }
                for p in table.procs.iter().flatten() {
                    let Some(base) = sharedseg::attached_base(p, id) else { continue };
                    let va = base + cand.va;
                    if p.mapping_log.get(va).is_some_and(|r| r.phys as u64 == cand.pa) {
                        if let Some((slot, sz)) = pml4_leaf_slot_with_size(p.pml4_pa, va)
                            && sz == PAGE_SIZE_4K
                            && pte_clear_retiring(slot).is_some()
                        {
                            invlpg(va);
                        }
                        p.mapping_log.remove(va);
                        count += 1;
                    }
                }
                *refs_to_release = count;
                ok = true;
            });
            ok
        }
    }
}

fn restore_pass_b_candidate(e: &PageOutEngine<ArchFramesNoEvict>, cand: &EvictCandidate) {
    match cand.owner {
        OwnerId::Private(space) => {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            if !e.clear_evicting_stay_resident(cand.owner, cand.vpn) {
                return;
            }
            for p in table.procs.iter().flatten() {
                let matches_owner = if cand.is_rfmem {
                    p.shared_data_space == Some(space)
                } else {
                    p.pid == cand.pid && p.private_space == Some(space)
                };
                if !matches_owner {
                    continue;
                }
                if let Some(rec) = p.mapping_log.get(cand.va)
                    && rec.phys as u64 == cand.pa
                    && let Some(slot) = pml4_leaf_slot(p.pml4_pa, cand.va)
                {
                    pte_restore(slot, (cand.pa & PTE_PA_MASK) | rec.kind.pte() | PTE_A);
                }
            }
        }
        OwnerId::Shared(id) => {
            sharedseg::with_segment_for_pass_a(id, |_seg_pages| {
                let node = LockNode::new();
                let table = PROC_TABLE.lock(&node);
                restore_pass_b_shared_held(e, &table, id, cand);
            });
        }
    }
}

/// [`restore_pass_b_candidate`]'s shared-segment branch with the segment's
/// table and `PROC_TABLE` held (a commit that lets the page go).
fn restore_pass_b_shared_held(
    e: &PageOutEngine<ArchFramesNoEvict>,
    table: &crate::proc::ProcTable,
    id: SharedId,
    cand: &EvictCandidate,
) {
    if !e.clear_evicting_stay_resident(cand.owner, cand.vpn) {
        return;
    }
    for p in table.procs.iter().flatten() {
        let Some(base) = sharedseg::attached_base(p, id) else { continue };
        let va = base + cand.va;
        if let Some(rec) = p.mapping_log.get(va)
            && rec.phys as u64 == cand.pa
            && let Some(slot) = pml4_leaf_slot(p.pml4_pa, va)
        {
            pte_restore(slot, (cand.pa & PTE_PA_MASK) | rec.kind.pte() | PTE_A);
        }
    }
}

// ---------------------------------------------------------------------------
// Fork integration (Task 8: non-RFMEM alias + RFMEM shared_data_space)
// ---------------------------------------------------------------------------

/// `rfork(RFSTACK)`'s page-in, before the walk (`proc::rfork_copy`): the
/// stack pages the child will share must be in the parent's log then.
/// A page the pager holds is not — the walk never sees it, and
/// `fork_alias_swapped` gives the child a copy that faults in as its
/// own — and a thread that borrowed the spawner's frame would read a
/// copy.  So every swapped page of the stack segment, and of the
/// attached segment the parent runs on (its range, when
/// `proc::rfstack_prepare` made it shared; `None` when it is of the
/// shared class already, whose pages the pager never takes), comes back
/// first.  Nothing to do while the parent holds no swapped page at all
/// — the common case, one count's look.
pub(crate) fn fork_rfstack_page_in(
    parent: &mut Proc,
    stack: Option<(usize, usize)>,
    running: Option<(usize, usize)>,
) -> Result<(), &'static str> {
    let Some(e) = engine() else { return Ok(()) };
    let Some(space) = parent.private_space else { return Ok(()) };
    let owner = OwnerId::Private(space);
    if e.swapped_count(owner) == 0 {
        return Ok(());
    }
    let mut spans: [(usize, usize, SegKind); 2] = [(0, 0, SegKind::Stack); 2];
    let mut nspans = 0;
    if let Some((start, end)) = stack {
        spans[nspans] = (start, end.next_multiple_of(PAGE_SIZE_4K), SegKind::Stack);
        nspans += 1;
    }
    if let Some((start, end)) = running {
        spans[nspans] = (start, end.next_multiple_of(PAGE_SIZE_4K), SegKind::Attached);
        nspans += 1;
    }
    for &(start, end, kind) in &spans[..nspans] {
        let mut va = start;
        while va < end {
            if e.is_swapped(owner, (va >> 12) as u64) {
                let _ = try_page_in_private(parent, va, kind)?;
            }
            va += PAGE_SIZE_4K;
        }
    }
    Ok(())
}

/// Cancel any in-flight Pass A evictions on `parent` (restoring their leaves)
/// before `rfork_copy` walks `parent.mapping_log`, so every parent page is
/// cleanly either resident or swapped.
pub(crate) fn fork_prepare_parent(parent: &Proc) {
    let Some(e) = engine() else { return };
    let node = LockNode::new();
    let _table = PROC_TABLE.lock(&node);
    for space in [parent.private_space, parent.shared_data_space].into_iter().flatten() {
        for vpn in e.cancel_all_evicting(OwnerId::Private(space)) {
            let va = (vpn << 12) as usize;
            if let Some(rec) = parent.mapping_log.get(va)
                && let Some(slot) = pml4_leaf_slot(parent.pml4_pa, va)
            {
                pte_restore(slot, (rec.phys as u64 & PTE_PA_MASK) | rec.kind.pte() | PTE_A);
            }
        }
    }
}

/// Prepare `shared_data_space` for an `rfork(RFMEM)`: allocates one on the
/// first RFMEM fork (moving any swapped `Data`/`Bss` VPNs from
/// `parent.private_space`), and increments its refcount for `child`.
pub(crate) fn fork_rfmem_setup(parent: &mut Proc, child: &mut Proc) -> Result<(), &'static str> {
    let Some(e) = engine() else { return Ok(()) };
    match parent.shared_data_space {
        Some(ds) => {
            e.acquire_space(ds)?;
            child.shared_data_space = Some(ds);
            Ok(())
        }
        None => {
            let ds = e.alloc_space()?;
            if let (Some(p_space), Some(segs)) = (parent.private_space, parent.segments.as_ref()) {
                // Every private page's (plan 09-18): each writable load's,
                // and the heap's, wherever it lies.
                for range in segs.image.private_page_ranges(&segs.heap) {
                    let start_vpn = (range.start() >> 12) as u64;
                    let end_vpn = (range.end() >> 12) as u64;
                    if let Err(err) = e.move_swapped_vpns(p_space, ds, start_vpn, end_vpn) {
                        let _ = e.move_swapped_vpns(ds, p_space, 0, u64::MAX);
                        e.release_space(ds, release_resident_anchor);
                        return Err(err);
                    }
                }
            }
            if let Err(err) = e.acquire_space(ds) {
                if let Some(p_space) = parent.private_space {
                    let _ = e.move_swapped_vpns(ds, p_space, 0, u64::MAX);
                }
                e.release_space(ds, release_resident_anchor);
                return Err(err);
            }
            parent.shared_data_space = Some(ds);
            child.shared_data_space = Some(ds);
            Ok(())
        }
    }
}

/// Undo `fork_rfmem_setup` on the founding parent when its first `rfork(RFMEM)`
/// fails mid-copy before `rfmem_join`: move any swapped `Data`/`Bss` VPNs back
/// into `parent.private_space` and release `parent`'s reference to `ds` (the
/// unrun child's reference is released by `unwind_unrun_child`).
pub(crate) fn fork_rfmem_undo(parent: &mut Proc) {
    let Some(e) = engine() else { return };
    let Some(ds) = parent.shared_data_space.take() else { return };
    if let Some(p_space) = parent.private_space {
        let _ = e.move_swapped_vpns(ds, p_space, 0, u64::MAX);
    }
    e.release_space(ds, release_resident_anchor);
}

/// True when `va` in `parent`'s `Data`/`Bss` is already swapped in its
/// `shared_data_space` (so the `RFMEM` zero-fill sweep must skip it!).
pub(crate) fn is_rfmem_data_swapped(proc: &Proc, va: usize) -> bool {
    let Some(e) = engine() else { return false };
    let Some(ds) = proc.shared_data_space else { return false };
    e.is_swapped(OwnerId::Private(ds), (va >> 12) as u64)
}

/// Alias `parent`'s swapped private pages into `child.private_space` (zero
/// frames allocated for swapped pages; copy semantics preserved on fault).
pub(crate) fn fork_alias_swapped(
    parent: &Proc,
    child: &mut Proc,
    rfmem: bool,
) -> Result<(), &'static str> {
    let Some(e) = engine() else { return Ok(()) };
    let Some(dst) = child.private_space else { return Ok(()) };
    // Ensure SwapIndex (non-evicting ArchFramesNoEvict) has enough free frames
    // for a full doubling if `rfork_copy` drove the pool down to the reserve.
    let need = (e.index.blocks() / 2).clamp(128, 512);
    for _ in 0..10 {
        if crate::pagealloc::free_frames_approx() >= need {
            break;
        }
        if evict_re_readable_then_anon(64) == 0 {
            break;
        }
    }
    // Skip SharedSegment ranges (owned by SharedId) AND any VA already copied
    // resident into `child.mapping_log` (if `parent` swapped that page out
    // after `for_each` already copied it into `child`, aliasing it would
    // duplicate the entry and orphan the alias if `child` later swaps it out).
    let child_log = &child.mapping_log;
    let skip_vpn = |vpn: u64| {
        let va = (vpn << 12) as usize;
        if child_log.get(va).is_some() {
            return true;
        }
        parent
            .segments
            .as_ref()
            .and_then(|s| s.attached_at(va))
            .is_some_and(|seg| seg.shared || seg.segment.is_some())
    };
    let mut copy_res_list: Vec<(u64, u64)> = Vec::new();
    let mut collect_res = |vpn: u64, src_pa: u64| -> Result<(), &'static str> {
        copy_res_list.push((vpn, src_pa));
        Ok(())
    };

    if let Some(p_space) = parent.private_space {
        e.fork_alias_swapped(OwnerId::Private(p_space), dst, skip_vpn, &mut collect_res)?;
    }
    if !rfmem && let Some(ds) = parent.shared_data_space {
        e.fork_alias_swapped(OwnerId::Private(ds), dst, skip_vpn, &mut collect_res)?;
    }
    for (vpn, src_pa) in copy_res_list {
        let va = (vpn << 12) as usize;
        let kind = parent
            .segments
            .as_ref()
            .and_then(|s| s.classify(va))
            .unwrap_or(SegKind::Bss);
        let new_pa = alloc_phys_page().map_err(|_| "rfork: resident swap copy alloc failed")?;
        // SAFETY: `src_pa` is a live `Resident(pa)` frame and `new_pa` is a
        // freshly allocated owned frame, both mapped via KZERO/direct map.
        unsafe { ptr::copy_nonoverlapping(phys_ptr(src_pa), phys_ptr_mut(new_pa), PAGE_SIZE_4K) };
        let created = match pml4_map_user(child.pml4_pa, va, new_pa, kind.pte()) {
            Ok(c) => c,
            Err(_) => {
                free_phys_page(new_pa);
                return Err("rfork: resident swap copy map failed");
            }
        };
        for c in created.into_iter().flatten() {
            child.mapping_tables.push(c);
        }
        if let Err(err) = child.mapping_log.insert(MappingRecord::at(va, new_pa as usize, kind)) {
            pml4_unmap_user(child.pml4_pa, va);
            free_phys_page(new_pa);
            return Err(err);
        }
    }
    Ok(())
}

/// Ensure any swapped pages in a private `SG_CEXEC`-kept attached segment are
/// brought resident before `exec_replace` releases the old `private_space`.
pub(crate) fn ensure_kept_private_attached_resident(
    proc: &mut Proc,
    kept: &[port::attach::AttachedSeg],
) -> Result<(), &'static str> {
    let Some(e) = engine() else { return Ok(()) };
    let Some(space) = proc.private_space else { return Ok(()) };
    for seg in kept {
        if seg.shared || seg.segment.is_some() {
            continue;
        }
        let kind = if seg.ronly { SegKind::AttachedReadOnly } else { SegKind::Attached };
        let mut va = seg.base;
        while va < seg.top {
            if e.is_swapped(OwnerId::Private(space), (va >> 12) as u64) {
                let _ = try_page_in_private(proc, va, kind)?;
            }
            va += PAGE_SIZE_4K;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::{
        ProcGuard, ProcState, blocks_outstanding, frames_outstanding, free_dead_slot,
        new_user_proc, pte_swap_zero, pte_swap_zero_block, set_mock_block_limit,
    };
    use port::attach::{Class, attach as attach_segment};
    use port::mem::VirtRange;

    const BASE: usize = 0x3000_0000;

    fn test_holder(name: &str, id: SharedId, windows: usize) -> ProcGuard {
        let mut proc = new_user_proc(name).expect("proc");
        let empty = VirtRange::with_end(0x1000_0000, 0x1000_0000);
        let mut segments = crate::proc::aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0x40_0000, 0x40_1000),
            VirtRange::with_end(0x40_1000, 0x40_2000),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            empty,
        );
        let mut seg = attach_segment(
            &segments.image_ranges(),
            &[],
            Class::Shared,
            0,
            BASE,
            windows * PAGE_SIZE_2M,
            usize::MAX,
        )
        .expect("attach");
        seg.segment = Some(id);
        segments.attached.push(seg);
        proc.segments = Some(segments);
        proc
    }

    fn retire_holder(mut proc: ProcGuard) {
        let pid = proc.pid;
        proc.free_user_mappings();
        proc.state = ProcState::Moribund;
        let entry = proc.take_reap_record();
        free_phys_page(entry.pml4_pa);
        if entry.kstack_pa != 0 {
            crate::kstack::free(entry.kstack_pa);
        }
        free_dead_slot(entry.slot, pid);
    }

    fn test_engine(zram_bytes: usize) -> PageOutEngine<ArchFramesNoEvict> {
        let pool = Lz4ZramPool::new(zram_ops(), 4, zram_bytes);
        let mut eng = PageOutEngine::new(TieredSwapStore::new(pool));
        eng.set_handle_table_hooks(HandleTableHooks {
            read_frame: read_handle_table_frame,
            free_frame: free_handle_table_frame,
        });
        eng
    }

    /// The pager's second chance for a process blocked waiting for a
    /// frame (`Proc::frame_wait`): an accessed page is left alone AND its
    /// bit stays — the next sweep sees it accessed again, as it will be
    /// the first thing the process runs when its frame comes.  A running
    /// owner gets the usual chance: skipped once, its bit cleared, taken
    /// by the next sweep.
    #[test]
    fn a_waiter_keeps_its_accessed_page() {
        let mut p = new_user_proc("waitkeep").expect("proc");
        let base = 0x1000_0000usize;
        p.segments = Some(crate::proc::aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(base, base + 0x1000),
            VirtRange::with_end(base + 0x2000, base + 0x2100),
            VirtRange::with_end(base + 0x2100, base + 0x5000),
            VirtRange::with_end(0x7f00_0000_0000, 0x7f00_0010_0000),
            VirtRange::with_end(0x7f00_0000_0000 - 0x2000, 0x7f00_0000_0000 - 0x1000),
        ));
        let va = base + 0x3000;
        let pa = alloc_phys_page().expect("a frame");
        crate::proc::fault::record_mapping(&mut p, va, pa, SegKind::Bss).expect("the record");
        crate::proc::fault::map_user_leaf(&mut p, va, pa, SegKind::Bss.pte()).expect("the leaf");
        let slot = pml4_leaf_slot(p.pml4_pa, va).expect("the leaf slot");
        pte_restore(slot, (pa & PTE_PA_MASK) | SegKind::Bss.pte() | PTE_A);

        p.frame_wait.store(1, Ordering::Relaxed);
        assert!(second_chance_keeps(&p, slot), "a waiter's accessed page is left alone");
        assert!(pte_load(slot) & PTE_A != 0, "and its accessed bit is not cleared");
        assert!(second_chance_keeps(&p, slot), "the next sweep sees it the same way");

        p.frame_wait.store(0, Ordering::Relaxed);
        assert!(second_chance_keeps(&p, slot), "a running owner's accessed page gets its chance");
        assert!(pte_load(slot) & PTE_A == 0, "its bit cleared for the next sweep");
        assert!(!second_chance_keeps(&p, slot), "which may take it");

        retire_holder(p);
    }

    /// A 2 MiB block is not covered by the waiter's rule (2026-12-03).  A
    /// block's page-out frees 512 frames for the one page-in it answers,
    /// so there is nothing to cycle; and a process that faults on every
    /// step is waiting whenever the pager looks — under the rule its
    /// blocks were never aged, the pager fed on the program's cold text
    /// instead, and no block ever went out (the aarch64 swap gate's
    /// bigblock stage: `expected whole-block swap (block_out=0->0 ...)`).
    #[test]
    fn a_block_is_aged_though_its_holder_waits() {
        let mut p = new_user_proc("waitkeep-block").expect("proc");
        let base = 0x1000_0000usize;
        p.segments = Some(crate::proc::aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(base, base + 0x1000),
            VirtRange::with_end(base + 0x2000, base + 0x2100),
            VirtRange::with_end(base + 0x2100, base + 0x5000),
            VirtRange::with_end(0x7f00_0000_0000, 0x7f00_0010_0000),
            VirtRange::with_end(0x7f00_0000_0000 - 0x2000, 0x7f00_0000_0000 - 0x1000),
        ));
        let va = base + 0x3000;
        let pa = alloc_phys_page().expect("a frame");
        crate::proc::fault::record_mapping(&mut p, va, pa, SegKind::Bss).expect("the record");
        crate::proc::fault::map_user_leaf(&mut p, va, pa, SegKind::Bss.pte()).expect("the leaf");
        let slot = pml4_leaf_slot(p.pml4_pa, va).expect("the leaf slot");

        p.frame_wait.store(1, Ordering::Relaxed);
        pte_restore(slot, (pa & PTE_PA_MASK) | SegKind::Bss.pte() | PTE_A);
        assert!(second_chance_keeps_block(&p, slot), "an accessed block gets its one chance, as anyone's");
        assert!(pte_load(slot) & PTE_A == 0, "a waiting holder's block is aged: its accessed bit cleared");
        assert!(
            !second_chance_keeps_block(&p, slot),
            "and the next sweep may take it, though its holder still waits"
        );

        // And the page's rule is the page's still: the same holder, a page.
        pte_restore(slot, (pa & PTE_PA_MASK) | SegKind::Bss.pte() | PTE_A);
        assert!(second_chance_keeps(&p, slot), "a waiter's accessed page is left alone");
        assert!(pte_load(slot) & PTE_A != 0, "and its accessed bit is not cleared");

        p.frame_wait.store(0, Ordering::Relaxed);
        pte_restore(slot, (pa & PTE_PA_MASK) | SegKind::Bss.pte() | PTE_A);
        assert!(second_chance_keeps_block(&p, slot), "a running holder's block gets its one chance");
        assert!(pte_load(slot) & PTE_A == 0);
        assert!(!second_chance_keeps_block(&p, slot), "and is taken by the next");
        retire_holder(p);
    }

    /// Plan 17-03 Task 5 arch pins (x86_64):
    /// 1. Pass A cancel restores the cleared 2 MiB PD entry and keeps the block
    ///    resident;
    /// 2. Whole-block page-out frees the 2 MiB block once (`blocks_outstanding`
    ///    drops by 1) and page-in restores all 512 units into a fresh block;
    /// 3. With 0 free 2 MiB blocks, faulting on a swapped block pages out
    ///    another resident 2 MiB block in the proc's own space (D-10) and
    ///    succeeds;
    /// 4. With 0 free 2 MiB blocks and no other resident block anywhere,
    ///    faulting on a swapped block fails with `"out of memory: no 2 MiB block"`
    ///    (D-13).
    #[test]
    fn whole_block_pass_a_cancel_swap_out_evict_peer_block_and_oom_string() {
        drain_test_quarantine();
        let before_frames = frames_outstanding();
        let before_blocks = blocks_outstanding();
        let eng = test_engine(16 * ARENA_BYTES);

        let id = sharedseg::attach().expect("slot");
        let mut p = test_holder("blkswap", id, 2);

        // Promote window 0 (at BASE) and window 1 (at BASE + 2 MiB), writing a
        // verifiable pattern into both.
        for w in 0..2usize {
            let w_off = w * PAGE_SIZE_2M;
            for i in 0..64usize {
                let off = w_off + i * PAGE_SIZE_4K;
                sharedseg::first_touch(&mut p, BASE + off, SegKind::Attached, id, off).unwrap();
                if i < 63 {
                    let rec = crate::maplog::lookup_mapping(&p.mapping_log, BASE + off).unwrap();
                    let pa = rec.phys as u64 + ((BASE + off - rec.va) as u64);
                    // SAFETY: host mock frame.
                    unsafe { phys_ptr_mut(pa).cast::<u64>().write(0x5500_0000 | ((w as u64) << 16) | i as u64) };
                }
            }
        }
        assert_eq!(blocks_outstanding(), before_blocks + 2, "two promoted 2 MiB blocks");

        // Pin 1: Pass A cancel on window 0 restores its 2 MiB PD entry.
        let w0_rec = p.mapping_log.get(BASE).expect("w0 2m record");
        assert_eq!(w0_rec.size, PAGE_SIZE_2M);
        assert!(eng.mark_evicting(OwnerId::Shared(id), 0));
        let (slot0, sz0) = pml4_leaf_slot_with_size(p.pml4_pa, BASE).expect("w0 slot");
        assert_eq!(sz0, PAGE_SIZE_2M);
        assert_ne!(pte_swap_zero_block(slot0), 0);
        assert!(pml4_leaf_slot_with_size(p.pml4_pa, BASE).is_none(), "PD entry cleared");
        assert!(try_cancel_evicting_with(&eng, &p, BASE + 7 * PAGE_SIZE_4K));
        let (slot0_restored, sz0_restored) =
            pml4_leaf_slot_with_size(p.pml4_pa, BASE + 7 * PAGE_SIZE_4K).expect("w0 restored");
        assert_eq!(sz0_restored, PAGE_SIZE_2M);
        assert_eq!(pte_load(slot0_restored) & PTE_2M_ADDR_MASK, w0_rec.phys as u64);

        // Pin 2: Page out window 0 -> frees 1 block (`blocks_outstanding` drops by 1).
        assert!(page_out_one_block_for_self(&eng, &p, Some((id, PAGE_SIZE_2M))));
        assert_eq!(blocks_outstanding(), before_blocks + 1, "free_block called once for w0");
        assert!(p.mapping_log.get(BASE).is_none());
        assert!(eng.is_swapped(OwnerId::Shared(id), 0));

        // Pin 3: Cap blocks at current outstanding (0 free blocks!). Faulting
        // on swapped window 0 must page out resident window 1 (D-10) and
        // restore window 0 intact!
        set_mock_block_limit(Some(blocks_outstanding()));
        assert!(try_page_in_shared_with(&eng, &mut p, BASE + 5 * PAGE_SIZE_4K, SegKind::Attached, id, 5 * PAGE_SIZE_4K).unwrap());
        assert_eq!(blocks_outstanding(), before_blocks + 1, "still 1 resident block (w0 in, w1 out)");
        assert!(p.mapping_log.get(BASE).is_some(), "w0 resident again");
        assert!(p.mapping_log.get(BASE + PAGE_SIZE_2M).is_none(), "w1 paged out");
        assert!(eng.is_swapped(OwnerId::Shared(id), (PAGE_SIZE_2M >> 12) as u64));
        let restored_w0_pa = p.mapping_log.get(BASE).unwrap().phys as u64;
        for i in 0..63usize {
            let val = unsafe { phys_ptr(restored_w0_pa + (i * PAGE_SIZE_4K) as u64).cast::<u64>().read() };
            assert_eq!(val, 0x5500_0000 | i as u64, "w0 page {i} restored byte-for-byte");
        }

        // Pin 4: Page out window 0 too (now BOTH windows are swapped and 0
        // resident blocks exist anywhere). With 0 free blocks allowed, paging
        // in window 0 must fail with the exact D-13 string.
        assert!(page_out_one_block_for_self(&eng, &p, None));
        assert_eq!(blocks_outstanding(), before_blocks, "both blocks swapped out");
        set_mock_block_limit(Some(before_blocks));
        let oom = try_page_in_shared_with(&eng, &mut p, BASE, SegKind::Attached, id, 0);
        assert_eq!(oom, Err(OOM_NO_2M_BLOCK));
        set_mock_block_limit(None);

        // Clean up segment + swap engine -> zero leaked frames or blocks.
        retire_holder(p);
        sharedseg::release(id);
        eng.destroy_shared_seg(id);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(blocks_outstanding(), before_blocks);
        assert_eq!(frames_outstanding(), before_frames);
    }

    fn sharers(frame: u64) -> Option<usize> {
        let node = LockNode::new();
        crate::proc::SHARED_PAGES.lock(&node).sharers(frame)
    }

    /// The 4 KiB leaf at `va`, as the table has it: 0 once cleared.
    fn leaf(proc: &Proc, va: usize) -> Option<u64> {
        pml4_leaf_slot(proc.pml4_pa, va).map(|slot| {
            // SAFETY: the slot is a leaf of this proc's table, named by the
            // walk of its own address; the read is 8 bytes inside it.
            unsafe { slot.read() }
        })
    }

    /// The 2 MiB leaf covering `va_win`: absent once its PD entry is cleared.
    fn block_leaf(proc: &Proc, va_win: usize) -> Option<u64> {
        // SAFETY: as `leaf`: the slot is this proc's own, named by its address.
        unsafe {
            pml4_leaf_slot_with_size(proc.pml4_pa, va_win)
                .filter(|&(_, sz)| sz == PAGE_SIZE_2M)
                .map(|(slot, _)| slot.read())
        }
    }

    fn page_candidate(id: SharedId, offset: usize, pa: u64) -> EvictCandidate {
        EvictCandidate {
            owner: OwnerId::Shared(id),
            vpn: (offset >> 12) as u64,
            va: offset,
            pa,
            kind_code: kind_code(SegKind::Attached) as u8,
            pid: 0,
            is_rfmem: false,
        }
    }

    /// Pass A on one shared 4 KiB page as `pager_reclaim_anon_batch`'s part 2
    /// runs it for a page no holder touched since its leaf went in: mark
    /// `evicting`, then clear every holder's leaf.  The epoch wait before
    /// Pass B is the window the tests act inside.
    fn pass_a_shared_page(
        eng: &PageOutEngine<ArchFramesNoEvict>,
        id: SharedId,
        holders: &[&Proc],
        offset: usize,
    ) -> EvictCandidate {
        let frame = sharedseg::with_segment_for_pass_a(id, |pages| {
            pages.get(offset).expect("the page's record").frame
        })
        .expect("held");
        assert!(eng.mark_evicting(OwnerId::Shared(id), (offset >> 12) as u64));
        let node = LockNode::new();
        let _table = PROC_TABLE.lock(&node);
        for p in holders {
            if let Some(slot) = pml4_leaf_slot(p.pml4_pa, BASE + offset)
                && pte_load(slot) & PTE_P != 0
                && (pte_load(slot) & PTE_PA_MASK) == frame
            {
                pte_swap_zero(slot);
            }
        }
        page_candidate(id, offset, frame)
    }

    /// Pass A on one shared 2 MiB block, the same way: mark the window
    /// `evicting`, then clear every holder's PD entry.
    fn pass_a_shared_block(
        eng: &PageOutEngine<ArchFramesNoEvict>,
        id: SharedId,
        holders: &[&Proc],
        win_off: usize,
    ) -> BlockEvictCandidate {
        let block_pa = sharedseg::with_segment_for_pass_a(id, |pages| {
            pages.get(win_off).expect("the block's record").frame
        })
        .expect("held");
        let base_vpn = (win_off >> 12) as u64;
        assert!(eng.mark_evicting(OwnerId::Shared(id), base_vpn));
        let node = LockNode::new();
        let _table = PROC_TABLE.lock(&node);
        for p in holders {
            if let Some((slot, sz)) = pml4_leaf_slot_with_size(p.pml4_pa, BASE + win_off)
                && sz == PAGE_SIZE_2M
                && pte_load(slot) & PTE_P != 0
                && (pte_load(slot) & PTE_2M_ADDR_MASK) == block_pa
            {
                pte_swap_zero_block(slot);
            }
        }
        BlockEvictCandidate { id, win_off, base_vpn, block_pa }
    }

    /// Pass B for one shared page as the pager runs it: compress and commit
    /// under `PROC_TABLE`, then give back one reference per removed record
    /// and free the frame on the last.
    fn pass_b_shared_page(
        eng: &PageOutEngine<ArchFramesNoEvict>,
        cand: &EvictCandidate,
    ) -> PassBResult {
        let mut refs_to_release = 0usize;
        let res = eng.finish_pass_b_one(
            cand,
            false,
            || commit_pass_b_candidate(eng, cand, &mut refs_to_release),
            || restore_pass_b_candidate(eng, cand),
        );
        if res == PassBResult::SwappedOut {
            let mut last = false;
            for _ in 0..refs_to_release {
                if release_user_page(cand.pa) {
                    last = true;
                }
            }
            if last {
                free_phys_page(cand.pa);
            }
        }
        res
    }

    /// Pass B for one shared 2 MiB block, the same way: 512 units into one
    /// handle-table frame, commit, then the references and `free_phys_block`.
    fn pass_b_shared_block(
        eng: &PageOutEngine<ArchFramesNoEvict>,
        cand: &BlockEvictCandidate,
    ) -> PassBResult {
        let mut refs_to_release = 0usize;
        let res = eng.finish_pass_b_block(
            OwnerId::Shared(cand.id),
            cand.base_vpn,
            cand.block_pa,
            false,
            alloc_handle_table_frame,
            write_handle_table_frame,
            free_handle_table_frame,
            || commit_pass_b_block(eng, cand, &mut refs_to_release),
            || restore_pass_b_block(eng, cand),
        );
        if res == PassBResult::SwappedOut {
            let mut last = false;
            for _ in 0..refs_to_release {
                if release_user_page(cand.block_pa) {
                    last = true;
                }
            }
            if last {
                free_phys_block(cand.block_pa);
            }
        }
        res
    }

    /// A second holder's first touch of a shared page inside the pager's
    /// Pass A -> Pass B window — what every sub-page of a demoted 2 MiB block
    /// is for its holder:
    ///
    /// 1. the touch cancels the eviction and restores the leaf Pass A
    ///    cleared, and the Pass B that follows commits nothing;
    /// 2. a commit that finds a holder's leaf still naming the frame takes
    ///    the leaf with the record: none is left mapping a freed frame.
    #[test]
    fn first_touch_in_the_pass_a_window_cancels_the_pages_eviction() {
        drain_test_quarantine();
        let before = frames_outstanding();
        let eng = test_engine(16 * ARENA_BYTES);
        let _engine = TestEngine::new(&eng);
        let id = sharedseg::attach().expect("slot");
        let mut a = test_holder("touchpassa", id, 1);
        let mut b = test_holder("touchpassb", id, 1);
        sharedseg::first_touch(&mut a, BASE, SegKind::Attached, id, 0).expect("a's touch");
        let frame = a.mapping_log.get(BASE).expect("recorded").phys as u64;
        assert!(b.mapping_log.get(BASE).is_none(), "b has not touched the page");
        assert_eq!(sharers(frame), Some(2), "the segment and a");

        // 1. Pass A marks and clears a's leaf; b has none to clear.
        let cand = pass_a_shared_page(&eng, id, &[&a, &b], 0);
        assert_eq!(leaf(&a, BASE), Some(0), "a's leaf is cleared");
        sharedseg::first_touch(&mut b, BASE, SegKind::Attached, id, 0).expect("b's touch");
        assert!(!eng.is_evicting(OwnerId::Shared(id), 0), "the touch cancelled the eviction");
        assert_eq!(leaf(&a, BASE).map(|pte| pte & PTE_PA_MASK), Some(frame), "a's leaf is back");
        assert_eq!(leaf(&b, BASE).map(|pte| pte & PTE_PA_MASK), Some(frame), "b maps the page");
        assert_eq!(sharers(frame), Some(3), "the segment, a and b");
        let held = frames_outstanding();
        assert_eq!(pass_b_shared_page(&eng, &cand), PassBResult::Canceled);
        assert!(!eng.is_swapped(OwnerId::Shared(id), 0));
        let recorded =
            sharedseg::with_segment_for_pass_a(id, |pages| pages.get(0).map(|rec| rec.frame));
        assert_eq!(recorded, Some(Some(frame)), "the page's record stands");
        for p in [&a, &b] {
            assert_eq!(leaf(p, BASE).map(|pte| pte & PTE_PA_MASK), Some(frame), "still mapped");
            assert!(p.mapping_log.get(BASE).is_some(), "the record stands");
        }
        assert_eq!(sharers(frame), Some(3));
        assert_eq!(frames_outstanding(), held, "nothing was freed");

        // 2. Marked evicting with both leaves still in — the state the touch
        //    used to leave — the commit takes the leaves with the records.
        assert!(eng.mark_evicting(OwnerId::Shared(id), 0));
        let cand = page_candidate(id, 0, frame);
        assert_eq!(pass_b_shared_page(&eng, &cand), PassBResult::SwappedOut);
        assert!(eng.is_swapped(OwnerId::Shared(id), 0));
        for p in [&a, &b] {
            assert_eq!(leaf(p, BASE), Some(0), "no holder keeps a leaf to the freed frame");
            assert!(p.mapping_log.get(BASE).is_none(), "nor a record");
        }
        assert_eq!(sharers(frame), None, "the page's frame is nobody's");

        retire_holder(b);
        retire_holder(a);
        sharedseg::release(id);
        eng.destroy_shared_seg(id);
        drop(_engine);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(frames_outstanding(), before, "every frame is back");
    }

    /// The 2 MiB block's turn at the same two pins: a second holder's first
    /// touch of a window Pass A is evicting cancels the eviction (1), and a
    /// commit that finds a holder's PD entry still naming the block takes it
    /// with the record (2).
    #[test]
    fn first_touch_of_an_evicting_block_window_cancels_its_eviction() {
        drain_test_quarantine();
        let before_frames = frames_outstanding();
        let before_blocks = blocks_outstanding();
        let eng = test_engine(16 * ARENA_BYTES);
        let _engine = TestEngine::new(&eng);
        let id = sharedseg::attach().expect("slot");
        let mut a = test_holder("blockpassa", id, 1);
        let mut b = test_holder("blockpassb", id, 1);
        // a's 64th fault promotes window 0.
        for i in 0..64usize {
            let off = i * PAGE_SIZE_4K;
            sharedseg::first_touch(&mut a, BASE + off, SegKind::Attached, id, off).expect("a's touch");
        }
        let block = a.mapping_log.get(BASE).expect("the 2 MiB record").phys as u64;
        assert_eq!(a.mapping_log.get(BASE).expect("recorded").size, PAGE_SIZE_2M);
        assert_eq!(blocks_outstanding(), before_blocks + 1, "one promoted block");
        assert_eq!(sharers(block), Some(2), "the segment and a");

        // 1. Pass A on the block clears a's PD entry; b has no mapping in
        //    the window, so its sub-page fault is a first touch.
        let cand = pass_a_shared_block(&eng, id, &[&a, &b], 0);
        assert_eq!(block_leaf(&a, BASE), None, "a's PD entry is cleared");
        let off = 7 * PAGE_SIZE_4K;
        sharedseg::first_touch(&mut b, BASE + off, SegKind::Attached, id, off).expect("b's touch");
        assert!(!eng.is_evicting(OwnerId::Shared(id), 0), "the touch cancelled the eviction");
        for p in [&a, &b] {
            assert_eq!(
                block_leaf(p, BASE).map(|pte| pte & PTE_2M_ADDR_MASK),
                Some(block),
                "a 2 MiB leaf names the block"
            );
            assert_eq!(p.mapping_log.get(BASE).expect("recorded").phys as u64, block);
        }
        assert_eq!(sharers(block), Some(3), "the segment, a and b");
        let held = frames_outstanding();
        assert_eq!(pass_b_shared_block(&eng, &cand), PassBResult::Canceled);
        assert!(!eng.is_swapped(OwnerId::Shared(id), 0));
        for p in [&a, &b] {
            assert_eq!(block_leaf(p, BASE).map(|pte| pte & PTE_2M_ADDR_MASK), Some(block));
        }
        assert_eq!(sharers(block), Some(3));
        assert_eq!(blocks_outstanding(), before_blocks + 1, "the block is still a's and b's");
        assert_eq!(frames_outstanding(), held, "nothing else was freed");

        // 2. Marked evicting with both PD entries in, the commit takes them.
        assert!(eng.mark_evicting(OwnerId::Shared(id), 0));
        let cand = BlockEvictCandidate { id, win_off: 0, base_vpn: 0, block_pa: block };
        assert_eq!(pass_b_shared_block(&eng, &cand), PassBResult::SwappedOut);
        assert!(eng.is_swapped(OwnerId::Shared(id), 0));
        for p in [&a, &b] {
            assert_eq!(block_leaf(p, BASE), None, "no holder keeps a leaf to the freed block");
            assert!(p.mapping_log.get(BASE).is_none(), "nor a record");
        }
        assert_eq!(sharers(block), None, "the block is nobody's");

        retire_holder(b);
        retire_holder(a);
        sharedseg::release(id);
        eng.destroy_shared_seg(id);
        drop(_engine);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(blocks_outstanding(), before_blocks);
        assert_eq!(frames_outstanding(), before_frames);
    }

    // --- Taking a leaf: the look-then-use gap -------------------------------

    /// A process with one BSS page mapped, its accessed bit clear: the
    /// pager's fallback tier may take it at once.  `(va, pa, slot)`.
    fn proc_with_a_private_page(name: &str) -> (ProcGuard, usize, u64, *mut u64) {
        let mut p = new_user_proc(name).expect("proc");
        let base = 0x1000_0000usize;
        p.segments = Some(crate::proc::aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(base, base + 0x1000),
            VirtRange::with_end(base + 0x2000, base + 0x2100),
            VirtRange::with_end(base + 0x2100, base + 0x5000),
            VirtRange::with_end(0x7f00_0000_0000, 0x7f00_0010_0000),
            VirtRange::with_end(0x7f00_0000_0000 - 0x2000, 0x7f00_0000_0000 - 0x1000),
        ));
        let va = base + 0x3000;
        let pa = alloc_phys_page().expect("a frame");
        crate::proc::fault::record_mapping(&mut p, va, pa, SegKind::Bss).expect("the record");
        crate::proc::fault::map_user_leaf(&mut p, va, pa, SegKind::Bss.pte()).expect("the leaf");
        let slot = pml4_leaf_slot(p.pml4_pa, va).expect("the leaf slot");
        pte_restore(slot, (pa & PTE_PA_MASK) | SegKind::Bss.pte());
        (p, va, pa, slot)
    }

    /// The pin a taker must respect: a frame pinned after its first look at
    /// the counts and before its mark (the hand runs between the two).
    fn pin_under_the_taker(pa: u64) -> crate::swap_arch::TakeHook {
        TakeHook::new(move |taken| {
            if taken == pa {
                crate::pagealloc::test_pin(taken);
            }
        })
    }

    /// A leaf left by a refused take: present, mapping its frame, unmarked.
    fn assert_leaf_stands(proc: &Proc, va: usize, pa: u64) {
        let entry = leaf(proc, va).expect("the leaf stands");
        assert_eq!(entry & PTE_P, PTE_P, "present");
        assert_eq!(entry & PTE_PA_MASK, pa, "mapping its frame");
        assert_eq!(entry & crate::proc::PTE_RETIRING, 0, "not left marked");
    }

    /// The control for the scan's tests: through the real scan, the pager's
    /// fallback tier takes a small process's page, clears its leaf, drops
    /// its record and frees its frame.
    #[test]
    fn the_scan_takes_an_unpinned_private_page() {
        let before = frames_outstanding();
        let eng = test_engine(16 * ARENA_BYTES);
        let _engine = TestEngine::new(&eng);
        let (p, va, pa, _slot) = proc_with_a_private_page("scanplain");
        let _only = ScanOnly::new(Some(p.pid), None);
        let space = p.private_space.expect("a swap space");
        assert!(pager_reclaim_anon_batch(1) >= 1, "the page went out");
        assert_eq!(leaf(&p, va), Some(0), "its leaf is cleared");
        assert!(p.mapping_log.get(va).is_none(), "and its record");
        assert!(eng.is_swapped(OwnerId::Private(space), (va >> 12) as u64));
        drop(_only);
        retire_holder(p);
        drop(_engine);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(frames_outstanding(), before, "the pager freed the frame");
    }

    /// A process with `count` stack pages mapped, their accessed bits
    /// clear: the pager may take them, either tier.  `(the first page's
    /// address, its frame)`.
    fn proc_with_stack_pages(name: &str, count: usize) -> (ProcGuard, usize, u64) {
        let mut p = new_user_proc(name).expect("proc");
        let base = 0x1000_0000usize;
        p.segments = Some(crate::proc::aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(base, base + 0x1000),
            VirtRange::with_end(base + 0x2000, base + 0x2100),
            VirtRange::with_end(base + 0x2100, base + 0x5000),
            VirtRange::with_end(0x7f00_0000_0000, 0x7f00_0010_0000),
            VirtRange::with_end(0x7f00_0000_0000 - 0x2000, 0x7f00_0000_0000 - 0x1000),
        ));
        let first = 0x7f00_0000_1000;
        for i in 0..count {
            let va = first + i * PAGE_SIZE_4K;
            let pa = alloc_phys_page().expect("a frame");
            crate::proc::fault::record_mapping(&mut p, va, pa, SegKind::Stack).expect("the record");
            crate::proc::fault::map_user_leaf(&mut p, va, pa, SegKind::Stack.pte())
                .expect("the leaf");
            let slot = pml4_leaf_slot(p.pml4_pa, va).expect("the leaf slot");
            pte_restore(slot, (pa & PTE_PA_MASK) | SegKind::Stack.pte());
        }
        let pa = p.mapping_log.get(first).expect("the first record").phys as u64;
        (p, first, pa)
    }

    /// The stack pages an `rfork(RFSTACK)` shares are one frame in two
    /// tables: a swap frees the frame under the other's leaf.  The pager
    /// takes none of them while the flag stands — 300 pages, over any
    /// floor the table makes, so the heavy tier is asked before the
    /// fallback.  Control: the same pages with the flag down (an exec's)
    /// go out.
    #[test]
    fn the_pager_never_takes_a_stack_page_an_rfstack_fork_shares() {
        let before = frames_outstanding();
        let eng = test_engine(16 * ARENA_BYTES);
        let _engine = TestEngine::new(&eng);
        let (mut p, va, pa) = proc_with_stack_pages("rfstackpager", 300);
        let space = p.private_space.expect("a swap space");
        p.stack_shared = true;
        let _only = ScanOnly::new(Some(p.pid), None);
        for _ in 0..3 {
            assert_eq!(
                pager_reclaim_anon_batch(64),
                0,
                "nothing goes out while the pages are shared"
            );
        }
        assert_leaf_stands(&p, va, pa);
        assert_eq!(p.mapping_log.len(), 300, "every record stands");
        assert_eq!(eng.swapped_count(OwnerId::Private(space)), 0, "nothing was written");
        // The control: the flag down, the pages are the pager's again.
        p.stack_shared = false;
        assert!(pager_reclaim_anon_batch(64) >= 1, "the pages go out");
        assert!(p.mapping_log.len() < 300, "and their records with them");
        drop(_only);
        retire_holder(p);
        drop(_engine);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(frames_outstanding(), before, "the pager freed the frames");
    }

    /// A batch whose pressure is gone by its commit takes nothing.  The
    /// frames come back while the epoch is waited for — a process's exit,
    /// a segment's release — and in that time the largest log can be a few
    /// hundred pages, with the small processes above the floor it makes:
    /// swapstress's fork child exiting made a floor of 104 and cost `paqfs`
    /// four pages (once in sixty runs with the fork's mark in place).  The
    /// leaf goes back as a refused commit puts it — accessed, so the page
    /// has its second chance — the record stays, nothing is paged out; the
    /// pressure back, the page goes.
    #[test]
    fn a_batch_whose_pressure_is_gone_by_its_commit_takes_nothing() {
        let before = frames_outstanding();
        let eng = test_engine(16 * ARENA_BYTES);
        let _engine = TestEngine::new(&eng);
        let (p, va, pa, _slot) = proc_with_a_private_page("pressure");
        let space = p.private_space.expect("a swap space");
        let vpn = (va >> 12) as u64;
        let _only = ScanOnly::new(Some(p.pid), None);
        test_pressure_gone(true);
        assert_eq!(pager_reclaim_anon_batch(1), 0, "nothing goes out");
        test_pressure_gone(false);
        assert_leaf_stands(&p, va, pa);
        assert_ne!(leaf(&p, va).unwrap_or(0) & PTE_A, 0, "back as a refused commit leaves it");
        assert!(p.mapping_log.get(va).is_some(), "the record stays");
        assert!(!eng.is_evicting(OwnerId::Private(space), vpn), "nothing left evicting");
        assert!(!eng.is_swapped(OwnerId::Private(space), vpn));
        assert_eq!(pager_reclaim_anon_batch(1), 0, "its second chance");
        assert!(pager_reclaim_anon_batch(1) >= 1, "the pressure back, the page goes out");
        assert!(p.mapping_log.get(va).is_none());
        retire_holder(p);
        drop(_engine);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(frames_outstanding(), before, "the pager freed the frame");
    }

    /// The fork's copy arm confirms its pin, as a syscall's pin does.  The
    /// pager had this page in Pass A — evicting, its leaf cleared, its
    /// record still in the log — when the arm came to it.  Until 2026-12-04
    /// the arm pinned the frame after the pager's look at the counts and
    /// copied: Pass B then committed the page and refused the frame to the
    /// pool for the pin, and nothing freed it after — in the swap gate
    /// under TCG, 28 frames in 68 runs, inside swapstress's fork (`proc:
    /// deallocate page …: NotAllocated`, the pager's own print).  Now the
    /// pager is waited out, the page is made resident again, and no pin is
    /// taken until its leaf stands: the copy is taken from a leaf that
    /// stands, under the one pin.  (A pin taken on the cleared leaf and
    /// given back at once still met the commit's free: nine frames in 69
    /// runs with the look after the pin alone.)
    #[test]
    fn the_fork_copy_arm_confirms_its_pin() {
        let before = frames_outstanding();
        let pins_before = crate::pagealloc::test_pins_taken();
        let eng = test_engine(16 * ARENA_BYTES);
        let _engine = TestEngine::new(&eng);
        let (p, va, pa, slot) = proc_with_a_private_page("forksrc");
        let space = p.private_space.expect("a swap space");
        let vpn = (va >> 12) as u64;
        // Pass A, as the pager leaves a page: evicting, its leaf cleared.
        assert!(eng.mark_evicting(OwnerId::Private(space), vpn));
        assert!(pte_retire(slot, pa).is_some());
        assert!(pte_clear_retiring(slot).is_some());
        assert_eq!(leaf(&p, va), Some(0), "cleared");

        let mut child = new_user_proc("forkchild").expect("the child");
        let rec = p.mapping_log.get(va).expect("the record");
        crate::proc::rfork_copy_mapping(&p, &mut child, &rec).expect("the copy arm");

        let copied = child.mapping_log.get(va).expect("the child has its copy");
        assert_ne!(copied.phys as u64, pa);
        assert!(!eng.is_evicting(OwnerId::Private(space), vpn), "the page is the pager's no longer");
        assert_leaf_stands(&p, va, pa);
        assert!(!crate::pagealloc::is_pinned(PhysAddr::new(pa)), "the arm's pin is gone with it");
        // One pin, taken on the leaf that stands: none on the one the pager
        // had cleared.  A pin taken there is one the arm gives back at once,
        // and the pager's commit frees the frame inside that moment.
        assert_eq!(crate::pagealloc::test_pins_taken() - pins_before, 1, "the pins the arm took");

        retire_holder(child);
        retire_holder(p);
        drop(_engine);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(frames_outstanding(), before, "every frame came back");
    }

    /// A fork in flight keeps the pager off the processes beside it.  The
    /// copy's frames come from the forking process's own pages, so its log
    /// falls as the copy goes, and the child's counts for nothing until the
    /// fork is done: a pass in that window made its heavy floor from what
    /// was left — 336 pages, a floor of 84 — and `rc` (103 pages) and
    /// `paqfs` (129) stood above it.  Here the fork began with 4,000 pages
    /// and the forker holds one: its page goes, the bystander's keeps its
    /// leaf and its record while the fork lasts, and the fork done the
    /// floor is the table's own again.
    #[test]
    fn a_fork_in_flight_keeps_the_pager_off_the_bystanders() {
        let before = frames_outstanding();
        let eng = test_engine(16 * ARENA_BYTES);
        let _engine = TestEngine::new(&eng);
        let (forker, fva, _fpa, _slot) = proc_with_a_private_page("forker");
        let (bystander, bva, bpa, _) = proc_with_a_private_page("bystander");
        let f_space = forker.private_space.expect("a swap space");
        let b_space = bystander.private_space.expect("a swap space");
        let f_vpn = (fva >> 12) as u64;
        let b_vpn = (bva >> 12) as u64;
        let _only = ScanOnly::two(Some(forker.pid), Some(bystander.pid), None);
        {
            let _fork = ForkInFlight::enter(forker.pid, 4_000);
            assert!(pager_reclaim_anon_batch(1) >= 1, "the forker's page goes out");
            assert!(forker.mapping_log.get(fva).is_none(), "and it is the forker's that went");
            assert!(eng.is_swapped(OwnerId::Private(f_space), f_vpn));
            assert_leaf_stands(&bystander, bva, bpa);
            assert!(bystander.mapping_log.get(bva).is_some(), "the bystander's record stays");
            assert!(!eng.is_swapped(OwnerId::Private(b_space), b_vpn));
            assert_eq!(pager_reclaim_anon_batch(1), 0, "nothing more while the fork lasts");
            assert_leaf_stands(&bystander, bva, bpa);
            assert!(bystander.mapping_log.get(bva).is_some());
        }
        assert!(pager_reclaim_anon_batch(1) >= 1, "the fork done, the bystander's page is the fallback tier's");
        assert!(bystander.mapping_log.get(bva).is_none());
        assert!(eng.is_swapped(OwnerId::Private(b_space), b_vpn));
        retire_holder(forker);
        retire_holder(bystander);
        drop(_engine);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(frames_outstanding(), before, "the pager freed both frames");
    }

    /// The look-then-use gap, at the pager's scan: a pin taken after its
    /// first look at the counts and before its mark.  The page keeps its
    /// leaf — present and unmarked, so a syscall reading through it neither
    /// faults nor reads a freed frame — and its record; nothing is left
    /// `evicting`, nothing goes out, the frame is not freed under the pin.
    /// The pin gone, the next scan takes the page.
    #[test]
    fn a_page_pinned_under_the_scan_keeps_its_leaf() {
        let before = frames_outstanding();
        let eng = test_engine(16 * ARENA_BYTES);
        let _engine = TestEngine::new(&eng);
        let (p, va, pa, _slot) = proc_with_a_private_page("scanpin");
        let space = p.private_space.expect("a swap space");
        let vpn = (va >> 12) as u64;
        {
            let _hook = pin_under_the_taker(pa);
            let _only = ScanOnly::new(Some(p.pid), None);
            assert_eq!(pager_reclaim_anon_batch(1), 0, "nothing goes out under the pin");
            assert!(crate::pagealloc::is_pinned(PhysAddr::new(pa)), "the pin is the test's, still held");
        }
        crate::pagealloc::test_unpin(pa);
        assert_leaf_stands(&p, va, pa);
        assert!(p.mapping_log.get(va).is_some(), "the record stays");
        assert!(!eng.is_evicting(OwnerId::Private(space), vpn), "nothing is left evicting");
        assert!(!eng.is_swapped(OwnerId::Private(space), vpn));

        let _only = ScanOnly::new(Some(p.pid), None);
        assert!(pager_reclaim_anon_batch(1) >= 1, "the pin gone, the page goes out");
        assert!(p.mapping_log.get(va).is_none());
        drop(_only);
        retire_holder(p);
        drop(_engine);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(frames_outstanding(), before);
    }

    /// The same take on a shared segment's page, through the real scan:
    /// every holder's leaf stands under a pin, the page's record stays in
    /// the segment, and the pin gone the scan takes the page for both.
    #[test]
    fn a_shared_page_pinned_under_the_scan_keeps_its_leaves() {
        let before = frames_outstanding();
        let eng = test_engine(16 * ARENA_BYTES);
        let _engine = TestEngine::new(&eng);
        let id = sharedseg::attach().expect("slot");
        let mut a = test_holder("scanpinshare", id, 1);
        let mut b = test_holder("scanpinshare2", id, 1);
        sharedseg::first_touch(&mut a, BASE, SegKind::Attached, id, 0).expect("a's touch");
        sharedseg::first_touch(&mut b, BASE, SegKind::Attached, id, 0).expect("b's touch");
        let pa = a.mapping_log.get(BASE).expect("the page").phys as u64;
        {
            let _hook = pin_under_the_taker(pa);
            let _only = ScanOnly::new(None, Some(id));
            assert_eq!(pager_reclaim_anon_batch(1), 0, "nothing goes out under the pin");
        }
        crate::pagealloc::test_unpin(pa);
        for p in [&a, &b] {
            assert_leaf_stands(p, BASE, pa);
            assert!(p.mapping_log.get(BASE).is_some(), "the holder's record stays");
        }
        assert_eq!(
            sharedseg::with_segment_for_pass_a(id, |pages| pages.get(0).map(|rec| rec.frame)),
            Some(Some(pa)),
            "the page is still the segment's"
        );
        assert!(!eng.is_evicting(OwnerId::Shared(id), 0));
        assert!(!eng.is_swapped(OwnerId::Shared(id), 0));

        let _only = ScanOnly::new(None, Some(id));
        assert!(pager_reclaim_anon_batch(1) >= 1, "the pin gone, the page goes out");
        assert!(eng.is_swapped(OwnerId::Shared(id), 0));
        for p in [&a, &b] {
            assert_eq!(leaf(p, BASE), Some(0), "no holder keeps a leaf to the freed frame");
            assert!(p.mapping_log.get(BASE).is_none(), "nor a record");
        }
        drop(_only);
        retire_holder(b);
        retire_holder(a);
        sharedseg::release(id);
        eng.destroy_shared_seg(id);
        drop(_engine);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(frames_outstanding(), before);
    }

    /// A pin on any frame of a 2 MiB block holds the whole block: until
    /// 2026-12-03 the block tier looked at the base frame alone, so a pin on
    /// a page inside one freed 512 frames under it.  The fault path's
    /// whole-block page-out leaves the block under such a pin — every
    /// holder's 2 MiB leaf stands, no block is freed — and takes it once the
    /// pin is gone.
    #[test]
    fn a_block_with_a_pinned_frame_inside_is_left_alone() {
        let before = frames_outstanding();
        let before_blocks = blocks_outstanding();
        let eng = test_engine(16 * ARENA_BYTES);
        let id = sharedseg::attach().expect("slot");
        let mut a = test_holder("pinblock", id, 1);
        for i in 0..64usize {
            let off = i * PAGE_SIZE_4K;
            sharedseg::first_touch(&mut a, BASE + off, SegKind::Attached, id, off).expect("a's touch");
        }
        let block = a.mapping_log.get(BASE).expect("the 2 MiB record").phys as u64;
        assert_eq!(blocks_outstanding(), before_blocks + 1, "one promoted block");
        {
            let _hook = TakeHook::new(move |taken| {
                if taken == block {
                    crate::pagealloc::test_pin(block + 7 * PAGE_SIZE_4K as u64);
                }
            });
            let _only = ScanOnly::new(None, Some(id));
            assert!(
                !page_out_one_block_for_self(&eng, &a, None),
                "a frame inside the block is pinned: the block stays"
            );
            assert!(crate::pagealloc::is_pinned(PhysAddr::new(block + 7 * PAGE_SIZE_4K as u64)));
        }
        crate::pagealloc::test_unpin(block + 7 * PAGE_SIZE_4K as u64);
        assert_leaf_stands(&a, BASE, block);
        assert!(a.mapping_log.get(BASE).is_some(), "the record stays");
        assert!(!eng.is_evicting(OwnerId::Shared(id), 0));
        assert!(!eng.is_swapped(OwnerId::Shared(id), 0));
        assert_eq!(blocks_outstanding(), before_blocks + 1, "the block is still held");

        let _only = ScanOnly::new(None, Some(id));
        assert!(page_out_one_block_for_self(&eng, &a, None), "the pin gone, the block goes out");
        assert!(eng.is_swapped(OwnerId::Shared(id), 0));
        assert!(a.mapping_log.get(BASE).is_none());
        assert_eq!(blocks_outstanding(), before_blocks, "freed once");
        drop(_only);
        retire_holder(a);
        sharedseg::release(id);
        eng.destroy_shared_seg(id);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(blocks_outstanding(), before_blocks);
        assert_eq!(frames_outstanding(), before);
    }

    /// The clean sweep's evictor is a taker too: a pinned page is `Skipped`
    /// with its leaf and record as they were, and dropped once the pin is
    /// gone.
    #[test]
    fn the_clean_sweep_leaves_a_pinned_page_mapped() {
        use port::pagecache::{EvictOutcome, EvictionCandidate, PageKey, PageKind, RmapEntry};
        let (p, va, pa, _slot) = proc_with_a_private_page("pinsweep");
        let candidate = EvictionCandidate {
            key: PageKey::new(7, 3),
            pa: PhysAddr::new(pa),
            kind: PageKind::UntouchedData,
            rmaps: vec![RmapEntry { proc_slot: p.table_slot, page_va: va }],
        };
        {
            let _hook = pin_under_the_taker(pa);
            assert_eq!(proc::evict_user_frame(&candidate), EvictOutcome::Skipped, "pinned: left alone");
        }
        crate::pagealloc::test_unpin(pa);
        assert_leaf_stands(&p, va, pa);
        assert!(p.mapping_log.get(va).is_some(), "the record stays");
        assert_eq!(
            proc::evict_user_frame(&candidate),
            EvictOutcome::Dropped(Some(va)),
            "the pin gone, the sweep drops it"
        );
        assert_eq!(leaf(&p, va), Some(0));
        assert!(p.mapping_log.get(va).is_none());
        free_phys_page(pa);
        retire_holder(p);
    }

    /// A commit that finds a holder's leaf still naming the frame (a state
    /// Pass A's clear leaves only by a path this suite sets up by hand)
    /// takes the leaf with the record — unless a pin holds the frame: then
    /// the commit is refused, the eviction is let go and the page stays
    /// resident, its leaf unmarked.
    #[test]
    fn a_commit_that_finds_a_pinned_leaf_leaves_the_page_resident() {
        let before = frames_outstanding();
        let eng = test_engine(16 * ARENA_BYTES);
        let _engine = TestEngine::new(&eng);
        let id = sharedseg::attach().expect("slot");
        let mut a = test_holder("pincommit", id, 1);
        sharedseg::first_touch(&mut a, BASE, SegKind::Attached, id, 0).expect("a's touch");
        let pa = a.mapping_log.get(BASE).expect("the page").phys as u64;
        let cand = page_candidate(id, 0, pa);
        // Marked evicting with the leaf still in.
        assert!(eng.mark_evicting(OwnerId::Shared(id), 0));
        let _hook = pin_under_the_taker(pa);
        assert_eq!(pass_b_shared_page(&eng, &cand), PassBResult::Canceled, "refused under the pin");
        drop(_hook);
        crate::pagealloc::test_unpin(pa);
        assert_leaf_stands(&a, BASE, pa);
        assert!(a.mapping_log.get(BASE).is_some(), "the record stays");
        assert!(!eng.is_evicting(OwnerId::Shared(id), 0), "the eviction is let go");
        assert!(!eng.is_swapped(OwnerId::Shared(id), 0));
        retire_holder(a);
        sharedseg::release(id);
        eng.destroy_shared_seg(id);
        drop(_engine);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(frames_outstanding(), before);
    }

    #[test]
    fn fork_rfmem_undo_restores_swapped_bss_to_parent_private_space() {
        let before = frames_outstanding();
        let eng = test_engine(16 * ARENA_BYTES);
        let _engine = TestEngine::new(&eng);
        let mut parent = new_user_proc("rfundo_p").expect("parent");
        let mut child = new_user_proc("rfundo_c").expect("child");
        parent.private_space = alloc_space();
        child.private_space = alloc_space();
        let empty = VirtRange::with_end(0x10_0000, 0x10_0000);
        parent.segments = Some(crate::proc::aout_shaped(
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0x40_0000, 0x40_1000),
            VirtRange::with_end(0x40_1000, 0x40_2000),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f001_0000),
            empty,
        ));
        let bss_va = 0x40_1000;
        let pa = parent.map_user_page(bss_va, SegKind::Bss).expect("bss page");
        // SAFETY: `pa` is a freshly allocated mock frame; writing 8 bytes is in bounds.
        unsafe { (phys_ptr_mut(pa) as *mut u64).write(0xCAFE_BABE_1234_5678) };
        let (reclaimed, _) = reclaim_own_anon_pages(&parent, 0);
        assert_eq!(reclaimed, 1);
        assert!(parent.mapping_log.get(bss_va).is_none());

        fork_rfmem_setup(&mut parent, &mut child).expect("rfmem setup");
        assert!(parent.shared_data_space.is_some());

        // Simulate mid-copy failure before `rfmem_join`: undo on parent, release child spaces.
        fork_rfmem_undo(&mut parent);
        release_proc_spaces(&mut child);
        assert!(parent.shared_data_space.is_none());

        // Parent's swapped Bss page must still fault back in with its exact contents!
        assert!(try_page_in_private(&mut parent, bss_va, SegKind::Bss).expect("page in"));
        let new_pa = parent.mapping_log.get(bss_va).expect("resident again").phys as u64;
        // SAFETY: `new_pa` is the resident frame mapped into `parent`.
        let word = unsafe { (phys_ptr(new_pa) as *const u64).read() };
        assert_eq!(word, 0xCAFE_BABE_1234_5678);

        retire_holder(child);
        retire_holder(parent);
        drop(_engine);
        drop(eng);
        drain_test_quarantine();
        assert_eq!(frames_outstanding(), before);
    }
}
