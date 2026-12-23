//! Anonymous page-out, fault cancellation and page-in, fork and RFMEM swap
//! ownership, and `#c/swap` hooks. Zram uses `SWAP_ALIAS_VA`; a software
//! Access Flag supplies second-chance sampling.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU64, AtomicUsize, Ordering};

use port::attach::SharedId;
use port::devcons::{SwapHooks, SwapSnapshot};
use port::mcslock::{Lock, LockNode};
use port::mem::{PAGE_SIZE_2M, PAGE_SIZE_4K, PhysAddr};
use port::numa::DomainHint;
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

use crate::fault::{map_active_user, record_mapping};
use crate::maplog::{ArchFramesNoEvict, kind_code, kind_of};
use crate::pagealloc;
use crate::proc::{
    self, MappingRecord, PROC_TABLE, Proc, ProcState, ProcTable, SegKind, release_user_page,
    share_new_user_page, share_user_page,
};
use crate::sharedseg;
use crate::vm::{self, AccessPermission, Entry, PageSize, PhysPageAllocator, RootPageTableType, VmTraitImpl};

pub(crate) const OOM_NO_2M_BLOCK: &str = "out of memory: no 2 MiB block";

/// Global aarch64 swap engine, published once during boot (null before `init`).
static ENGINE: AtomicPtr<PageOutEngine<ArchFramesNoEvict>> = AtomicPtr::new(ptr::null_mut());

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

static ARENAS: Lock<ArenaTable> = Lock::new("a64_zram_arenas", ArenaTable::new());

fn current_core_id() -> usize {
    #[cfg(not(test))]
    {
        crate::smp::this_cpu().cpu_id as usize
    }
    #[cfg(test)]
    {
        0
    }
}

fn free_phys_page(pa: u64) {
    let _ = pagealloc::deallocate_physpage(PhysAddr::new(pa));
}

fn read_phys_page(src_pfn: usize, dst: &mut [u8; PAGE_SIZE_4K]) {
    let pa = PhysAddr::new((src_pfn as u64) << 12);
    let ok = pagealloc::with_swap_alias(pa, |va| {
        // SAFETY: `va` maps `pa` as one readable 4 KiB kernel page via
        // `SWAP_ALIAS_VA`; `dst` is a disjoint 4 KiB scratch buffer.
        unsafe { ptr::copy_nonoverlapping(va as *const u8, dst.as_mut_ptr(), PAGE_SIZE_4K) };
    });
    assert!(ok.is_some(), "swap: read_phys_page alias unavailable");
}

fn write_phys_page(dst_pfn: usize, src: &[u8; PAGE_SIZE_4K]) {
    let pa = PhysAddr::new((dst_pfn as u64) << 12);
    let ok = pagealloc::with_swap_alias(pa, |va| {
        // SAFETY: `va` maps `pa` as one writable 4 KiB kernel page via
        // `SWAP_ALIAS_VA`; `src` is a disjoint 4 KiB scratch buffer.
        unsafe { ptr::copy_nonoverlapping(src.as_ptr(), va, PAGE_SIZE_4K) };
    });
    assert!(ok.is_some(), "swap: write_phys_page alias unavailable");
}

fn alloc_arena_64k() -> Option<usize> {
    let mut frames = [0u64; FRAMES_PER_ARENA];
    for i in 0..FRAMES_PER_ARENA {
        match pagealloc::allocate_physpage_no_evict() {
            Ok(pa) => frames[i] = pa.addr(),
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
        let pa = PhysAddr::new(frames[page_idx]);
        let ok = pagealloc::with_swap_alias(pa, |va| {
            // SAFETY: `va` maps `frames[page_idx]` read/write for 4 KiB;
            // `in_page + chunk <= PAGE_SIZE_4K` and `src` is disjoint.
            unsafe { ptr::copy_nonoverlapping(src.as_ptr().add(done), va.add(in_page), chunk) };
        });
        assert!(ok.is_some(), "swap: write_arena_slice alias unavailable");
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
        let pa = PhysAddr::new(frames[page_idx]);
        let ok = pagealloc::with_swap_alias(pa, |va| {
            // SAFETY: `va` maps `frames[page_idx]` readable for 4 KiB;
            // `in_page + chunk <= PAGE_SIZE_4K` and `dst` is disjoint.
            unsafe { ptr::copy_nonoverlapping((va as *const u8).add(in_page), dst.as_mut_ptr().add(done), chunk) };
        });
        assert!(ok.is_some(), "swap: read_arena_slice alias unavailable");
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

pub(crate) fn init(bootargs: &str) {
    if !ENGINE.load(Ordering::Acquire).is_null() {
        return;
    }
    let total_ram_bytes = pagealloc::total_managed_frames() * PAGE_SIZE_4K;
    let zram_bytes =
        parse_zram_bootarg(bootargs).unwrap_or_else(|| default_zram_bytes(total_ram_bytes));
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
        deficit_to_target: pagealloc::deficit_to_target,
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

pub(crate) fn start_pager() {
    if let Err(err) = port::pageout::start_pager() {
        port::println!("swap: pager kproc start failed: {err}");
    }
}

fn kick_pager() {
    let _ = port::pageout::start_pager();
    port::pageout::wake_pager();
}

fn attach_swap_chan(chan: port::dat::Chan) -> port::Result<()> {
    let res = (|| {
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
    })();
    port::namec::close_chan(&chan);
    res
}

/// `#c/swap`'s fd write: resolve the calling process's fd, require a raw
/// `#S` partition open ORDWR, and attach it as the authenticated tier.
fn attach_swap_fd(fd: u32) -> port::Result<()> {
    let Some(chan) = proc::current_fd_resolve(u64::from(fd)) else {
        return Err("swap: bad fd");
    };
    attach_swap_chan(chan)
}

/// `#c/swap`'s `detach`: clear Tier-2 index entries, drain and TRIM the
/// slots, drop the per-boot keys, and leave the pager on zram.
fn detach_swap() -> port::Result<()> {
    let Some(e) = engine() else { return Ok(()) };
    e.detach_tier2();
    Ok(())
}

fn swap_snapshot() -> SwapSnapshot {
    let pool = pagealloc::pool_snapshot();
    let total_pages = pagealloc::total_managed_frames() as u64;
    let free_pages = pool.clean + pool.dirty + (pagealloc::free_blocks() as u64) * 512;
    let used_pages = total_pages.saturating_sub(free_pages);
    let (kheap_used, kheap_max) = pagealloc::usage_bytes();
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
    e.drain_quarantine(|pa| match pagealloc::deallocate_physpage(pa) {
        Ok(()) => port::palloc::record_evict_reclaimed(),
        Err(_) => port::palloc::record_evict_free_failure(),
    })
}

fn quarantine_len() -> usize {
    engine().map_or(0, |e| e.quarantine_len())
}

/// Queue a retired 4 KiB frame (e.g., from 2 MiB promotion, MEM-24) into the
/// epoch quarantine so it returns to `PAGE_ALLOC` only after `epoch_passed(seq)`.
pub(crate) fn quarantine_frame(pa: u64, seq: u64) {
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
        let _ = pagealloc::deallocate_physpage(PhysAddr::new(pa));
    }
    #[cfg(test)]
    let _ = (pa, seq);
}

// ---------------------------------------------------------------------------
// Owner / space lifecycle & teardown drains
// ---------------------------------------------------------------------------

pub(crate) fn alloc_space() -> Option<SpaceId> {
    engine().and_then(|e| e.alloc_space().ok())
}

fn release_resident_anchor(pa: u64) {
    if release_user_page(pa) {
        free_phys_page(pa);
    }
}

pub(crate) fn release_space(id: SpaceId) {
    if let Some(e) = engine() {
        e.release_space(id, release_resident_anchor);
    }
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
    let end_vpn = end_va.div_ceil(PAGE_SIZE_4K) as u64;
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
    let end_vpn = to_offset.div_ceil(PAGE_SIZE_4K) as u64;
    e.drain_span(OwnerId::Shared(id), start_vpn, end_vpn, |_| {});
}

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

fn map_into_proc_root(proc: &mut Proc, va: usize, entry: Entry) -> Result<(), &'static str> {
    if proc.root_table.is_null() {
        return Err("swap: null root table");
    }
    let mut physalloc = PhysPageAllocator {};
    let mut vmt = VmTraitImpl {};
    // SAFETY: `proc.root_table` is this live process's pagealloc'd root table;
    // `map_to` uses its temp-recursive slot 511 dance safely whether active or inactive.
    unsafe {
        (*proc.root_table)
            .map_to(&mut physalloc, &mut vmt, entry, va, PageSize::Page4K, RootPageTableType::User)
            .map_err(|_| "fault: user map failed")
    }
}

fn unmap_from_proc_root(proc: &mut Proc, va: usize) {
    let _ = map_into_proc_root(proc, va, Entry::empty());
}

fn restore_proc_leaf(proc: &Proc, va: usize, pa: u64, kind: SegKind) {
    if proc.root_table.is_null() {
        return;
    }
    let entry = kind.entry().with_phys_addr(PhysAddr::new(pa)).with_page_or_table(true);
    // SAFETY: `proc.root_table` is live under `PROC_TABLE`; `with_user_leaf_mut`
    // walks the existing L3 descriptor without allocating and flushes on exit.
    unsafe {
        let _ = (*proc.root_table).with_user_leaf_mut(va, |slot| {
            ptr::write_volatile(slot, entry);
        });
    }
}

fn alloc_handle_table_frame() -> Option<PhysAddr> {
    let pa = pagealloc::allocate_physpage_no_evict().ok()?;
    if pagealloc::pin_frame(pa.addr()).is_err() {
        let _ = pagealloc::deallocate_physpage(pa);
        return None;
    }
    Some(pa)
}

fn write_handle_table_frame(pa: PhysAddr, src: &[u8; PAGE_SIZE_4K]) {
    let _ = pagealloc::with_swap_alias(pa, |dst| {
        // SAFETY: `dst` maps the pinned 4 KiB handle-table frame at `pa`.
        unsafe { ptr::copy_nonoverlapping(src.as_ptr(), dst, PAGE_SIZE_4K) };
    });
}

fn read_handle_table_frame(pa: PhysAddr, dst: &mut [u8; PAGE_SIZE_4K]) {
    let _ = pagealloc::with_swap_alias(pa, |src| {
        // SAFETY: `src` maps the pinned 4 KiB handle-table frame at `pa`.
        unsafe { ptr::copy_nonoverlapping(src, dst.as_mut_ptr(), PAGE_SIZE_4K) };
    });
}

fn free_handle_table_frame(pa: PhysAddr) {
    let _ = pagealloc::unpin_frame(pa.addr());
    let _ = pagealloc::deallocate_physpage(pa);
}

fn restore_proc_leaf_2m(proc: &Proc, va_win: usize, block_pa: u64, kind: SegKind) {
    if proc.root_table.is_null() {
        return;
    }
    let entry = kind
        .entry()
        .with_phys_addr(PhysAddr::new(block_pa))
        .with_page_or_table(false);
    // SAFETY: `proc.root_table` is live under `PROC_TABLE`; `with_user_l2_slot_mut`
    // restores the Level 2 2 MiB block slot even when currently empty.
    unsafe {
        let _ = (*proc.root_table).with_user_l2_slot_mut(va_win, |slot| {
            ptr::write_volatile(slot, entry);
        });
    }
}

// ---------------------------------------------------------------------------
// Fault path: cancel Pass A, page-in swapped pages, bounded self-reclaim
// ---------------------------------------------------------------------------

pub(crate) fn try_cancel_evicting(proc: &Proc, page_va: usize) -> bool {
    let Some(e) = engine() else { return false };
    // Pass A clears the leaf under PROC_TABLE. Check the active TTBR0 first so a
    // resident page takes neither that lock nor the engine lock. The pin path
    // rechecks for a concurrent clear.
    if crate::fault::leaf_present(page_va) {
        return false;
    }
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    let Some(rec) = crate::maplog::lookup_mapping(&proc.mapping_log, page_va) else {
        drop(table);
        return false;
    };
    if rec.size == PAGE_SIZE_2M {
        let Some((OwnerId::Shared(id), base_vpn)) = owner_for_proc_page(proc, rec.va, rec.kind)
        else {
            drop(table);
            return false;
        };
        if !e.cancel_evicting(OwnerId::Shared(id), base_vpn) {
            drop(table);
            return false;
        }
        let win_off = (base_vpn << 12) as usize;
        for p in table.procs.iter().flatten() {
            let Some(base) = sharedseg::attached_base(p, id) else { continue };
            let va_win = base + win_off;
            if let Some(hrec) = p.mapping_log.get(va_win)
                && hrec.size == PAGE_SIZE_2M
                && hrec.phys == rec.phys
            {
                restore_proc_leaf_2m(p, va_win, rec.phys as u64, hrec.kind);
            }
        }
        drop(table);
        return true;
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
                {
                    restore_proc_leaf(p, va, rec.phys as u64, hrec.kind);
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
                {
                    restore_proc_leaf(p, page_va, rec.phys as u64, hrec.kind);
                }
            }
        }
        OwnerId::Private(_) => {
            restore_proc_leaf(proc, page_va, rec.phys as u64, rec.kind);
        }
    }
    drop(table);
    true
}

pub(crate) fn try_page_in_private(
    proc: &mut Proc,
    page_va: usize,
    kind: SegKind,
) -> Result<bool, &'static str> {
    let Some(e) = engine() else { return Ok(false) };
    let Some(space) = proc.swap_space_for(kind) else { return Ok(false) };
    let owner = OwnerId::Private(space);
    let vpn = (page_va >> 12) as u64;
    let is_rfmem_data = matches!(kind, SegKind::Data | SegKind::Bss)
        && proc.rfmem_family.is_some()
        && proc.shared_data_space == Some(space);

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
                if proc.mapping_log.get(page_va).is_some() {
                    e.abort_page_in(owner, vpn);
                    return Ok(true);
                }
                share_user_page(pa);
                let entry = kind.entry().with_phys_addr(PhysAddr::new(pa));
                if let Err(err) = map_active_user(page_va, entry) {
                    if release_user_page(pa) {
                        free_phys_page(pa);
                    }
                    e.abort_page_in(owner, vpn);
                    return Err(err);
                }
                if let Err(err) = record_mapping(proc, page_va, PhysAddr::new(pa), kind) {
                    let _ = map_active_user(page_va, Entry::empty());
                    if release_user_page(pa) {
                        free_phys_page(pa);
                    }
                    e.abort_page_in(owner, vpn);
                    return Err(err);
                }
                if let Some(fam) = proc.rfmem_family {
                    let arm = proc::rfmem_family_members(fam);
                    // SAFETY: `arm` holds `FAMILY_ARMS`, keeping live member pointers valid.
                    let all_mapped = arm
                        .members()
                        .iter()
                        .all(|&m| unsafe { (*m).mapping_log.get(page_va).is_some() });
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
                if let Err(err) = e.load_swapped_page(handle, (pa.addr() >> 12) as usize) {
                    free_phys_page(pa.addr());
                    e.abort_page_in(owner, vpn);
                    return Err(match err {
                        PagerError::Corrupt => SWAP_CORRUPT_PAGE,
                        _ => "swap: read failed",
                    });
                }

                let entry = kind.entry().with_phys_addr(pa);
                if is_rfmem_data && let Some(fam) = proc.rfmem_family {
                    if let Err(err) = map_active_user(page_va, entry) {
                        free_phys_page(pa.addr());
                        e.abort_page_in(owner, vpn);
                        return Err(err);
                    }
                    if let Err(err) = record_mapping(proc, page_va, pa, kind) {
                        let _ = map_active_user(page_va, Entry::empty());
                        free_phys_page(pa.addr());
                        e.abort_page_in(owner, vpn);
                        return Err(err);
                    }
                    share_new_user_page(pa.addr(), 2);
                    if let Err(err) = e.publish_rfmem_resident(space, vpn, pa.addr(), handle) {
                        release_resident_anchor(pa.addr());
                        e.abort_page_in(owner, vpn);
                        return Err(err);
                    }
                    let arm = proc::rfmem_family_members(fam);
                    let mut all_mapped = true;
                    for &member_ptr in arm.members() {
                        // SAFETY: `FamilyArm` holds `FAMILY_ARMS`, keeping members live.
                        let member = unsafe { &mut *member_ptr };
                        if member.mapping_log.get(page_va).is_some() {
                            continue;
                        }
                        share_user_page(pa.addr());
                        if map_into_proc_root(member, page_va, entry).is_ok() {
                            if record_mapping(member, page_va, pa, kind).is_err() {
                                unmap_from_proc_root(member, page_va);
                                release_resident_anchor(pa.addr());
                                all_mapped = false;
                            }
                        } else {
                            release_resident_anchor(pa.addr());
                            all_mapped = false;
                        }
                    }
                    drop(arm);
                    if all_mapped {
                        e.finish_rfmem_all_mapped(space, vpn);
                        release_resident_anchor(pa.addr());
                    } else {
                        e.abort_page_in(owner, vpn);
                    }
                    return Ok(true);
                }

                if let Err(err) = map_active_user(page_va, entry) {
                    free_phys_page(pa.addr());
                    e.abort_page_in(owner, vpn);
                    return Err(err);
                }
                if let Err(err) = record_mapping(proc, page_va, pa, kind) {
                    let _ = map_active_user(page_va, Entry::empty());
                    free_phys_page(pa.addr());
                    e.abort_page_in(owner, vpn);
                    return Err(err);
                }
                e.finish_page_in_swapped(owner, vpn, handle);
                return Ok(true);
            }
        }
    }
}

pub(crate) fn try_page_in_shared(
    proc: &mut Proc,
    page_va: usize,
    kind: SegKind,
    id: SharedId,
    offset: usize,
) -> Result<bool, &'static str> {
    let Some(e) = engine() else { return Ok(false) };
    let owner = OwnerId::Shared(id);
    let page = offset & !(PAGE_SIZE_4K - 1);
    let vpn = (page >> 12) as u64;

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
            Ok(false)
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
    if let Err(err) = e.load_swapped_page(handle, (pa.addr() >> 12) as usize) {
        free_phys_page(pa.addr());
        e.abort_page_in(owner, vpn);
        return Err(match err {
            PagerError::Corrupt => SWAP_CORRUPT_PAGE,
            _ => "swap: read failed",
        });
    }
    if let Err(err) = sharedseg::install_restored_page(proc, page_va, kind, id, page, pa) {
        free_phys_page(pa.addr());
        e.abort_page_in(owner, vpn);
        return Err(err);
    }
    e.finish_page_in_swapped(owner, vpn, handle);
    Ok(true)
}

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
    if let Err(err) =
        e.load_swapped_block(ht_pa, (block_pa.addr() >> 12) as usize, read_handle_table_frame)
    {
        let _ = pagealloc::deallocate_physblock(block_pa);
        e.abort_page_in(owner, base_vpn);
        return Err(match err {
            PagerError::Corrupt => SWAP_CORRUPT_PAGE,
            _ => "swap: block read failed",
        });
    }
    if let Err(err) = sharedseg::install_restored_block(proc, va_win, kind, id, win_off, block_pa) {
        let _ = pagealloc::deallocate_physblock(block_pa);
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
                if rec.size == port::mem::PAGE_SIZE_2M {
                    restore_proc_leaf_2m(p, va, pa, rec.kind);
                }
            } else {
                restore_proc_leaf(p, va, pa, rec.kind);
            }
        }
    }
}

/// Wait until no 4 KiB page (nor the base 2 MiB block) inside `win_off..win_off+2MiB`
/// of shared segment `id` is mid-eviction (`evicting`).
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
) -> Result<PhysAddr, &'static str> {
    if let Ok(pa) = pagealloc::allocate_physblock() {
        return Ok(pa);
    }
    let _ = drain_quarantine_now();
    if let Ok(pa) = pagealloc::allocate_physblock() {
        return Ok(pa);
    }
    if page_out_one_block_for_self(e, proc, exclude)
        && let Ok(pa) = pagealloc::allocate_physblock()
    {
        return Ok(pa);
    }
    port::pageout::wake_pager();
    for _ in 0..20 {
        let _ = drain_quarantine_now();
        if let Ok(pa) = pagealloc::allocate_physblock() {
            return Ok(pa);
        }
        let _ = port::kproc::sleep_ms(1);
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
/// window (seen on x86_64; the scan is the same here) found the largest
/// log at 336 pages, made a heavy floor of 84, and paged out the cold
/// stack pages of `rc` (103 resident) and `paqfs` (129).
/// [`pager_reclaim_anon_batch`] reads these under `PROC_TABLE`; the fork
/// enters before its first step that takes the table, and leaves after
/// its last.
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

/// A pass's heavy floor, and whether its fallback tier waits: a quarter of
/// the larger of what the table shows and what a fork in flight began
/// with, and at least 64 pages; the tier waits while such a fork began
/// with more than the table shows (its pages are going into the child,
/// which counts for nothing until it is done, and the small processes
/// beside it are not the heavy consumer's stand-in).
fn pass_floor(table_res: usize, fork_entry_res: usize) -> (usize, bool) {
    ((table_res.max(fork_entry_res) / 4).max(64), fork_entry_res > table_res)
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
/// reserve-cushion and background clean reclaim while `free > 16`.
const RESERVE_CLEAN_FLOOR: usize = 8;

/// Proactive reserve-cushion reclaim called from `allocate_physpage` when
/// `free_frames_approx() <= SWAP_RESERVE_FRAMES`.  No-op when swap is inactive;
/// preserves `RESERVE_CLEAN_FLOOR` hot text pages in `PAGE_CACHE` and falls
/// through to inline anonymous reclaim whenever clean eviction falls short.
pub(crate) fn evict_for_swap_reserve(target: usize) -> usize {
    if engine().is_none() {
        return 0;
    }
    let droppable = port::palloc::cache_stats().droppable as usize;
    let clean = if droppable > RESERVE_CLEAN_FLOOR {
        crate::fault::evict_re_readable_pages((droppable - RESERVE_CLEAN_FLOOR).min(target))
    } else {
        0
    };
    if clean >= target {
        return clean;
    }
    clean + reclaim_anon_inline(target.saturating_sub(clean).max(FALLBACK_BATCH_PAGES))
}

/// Unified `PageAlloc::alloc_clean` evictor callback: reclaims clean image
/// pages first; if clean eviction did not satisfy `target` and swap is active,
/// falls through to inline anonymous reclaim.
pub(crate) fn evict_re_readable_then_anon(target: usize) -> usize {
    let clean = crate::fault::evict_re_readable_pages(target);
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
        port::pageout::wake_pager();
        for _ in 0..5 {
            reclaimed = drain_quarantine_now();
            if reclaimed > 0 || pagealloc::free_frames_approx() > 16 {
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

pub(crate) fn alloc_phys_page_for_fault(
    proc: &mut Proc,
    exclude_va: usize,
) -> Result<PhysAddr, &'static str> {
    alloc_phys_page_for_fault_in_domain(proc, exclude_va, pagealloc::fault_domain_hint())
}

/// Fault allocation with an explicit consumer-domain hint.  Out-of-place
/// materialization keeps the allocated frame (local-first, remote fallback);
/// in-place callers discard it and keep their staging frame's placement.
pub(crate) fn alloc_phys_page_for_fault_in_domain(
    proc: &mut Proc,
    exclude_va: usize,
    hint: DomainHint,
) -> Result<PhysAddr, &'static str> {
    if let Ok(pa) = pagealloc::allocate_physpage_in_domain(hint) {
        return Ok(pa);
    }
    // The slow path is a wait for frames: the proc is counted
    // (`Proc::frame_wait`) until it returns, whichever way.
    proc.frame_wait.fetch_add(1, Ordering::Relaxed);
    let got = alloc_phys_page_for_fault_slow(proc, exclude_va, hint);
    proc.frame_wait.fetch_sub(1, Ordering::Relaxed);
    got
}

fn alloc_phys_page_for_fault_slow(
    proc: &mut Proc,
    exclude_va: usize,
    hint: DomainHint,
) -> Result<PhysAddr, &'static str> {
    let Some(e) = engine() else {
        return Err("fault: phys page alloc failed");
    };

    port::pageout::wake_pager();
    if drain_quarantine_now() > 0 && let Ok(pa) = pagealloc::allocate_physpage_in_domain(hint) {
        return Ok(pa);
    }

    let (reclaimed, _saw_zram_full) = reclaim_own_anon_pages(e, proc, exclude_va, FALLBACK_BATCH_PAGES);
    if reclaimed > 0 && let Ok(pa) = pagealloc::allocate_physpage_in_domain(hint) {
        return Ok(pa);
    }
    if reclaimed == 0 {
        if page_out_one_block_for_self(e, proc, None)
            && let Ok(pa) = pagealloc::allocate_physpage_in_domain(hint)
        {
            return Ok(pa);
        }
        let (shared_reclaimed, _) =
            reclaim_own_shared_pages(e, proc, exclude_va, FALLBACK_BATCH_PAGES);
        if shared_reclaimed > 0 && let Ok(pa) = pagealloc::allocate_physpage_in_domain(hint) {
            return Ok(pa);
        }
    }

    if let Some(pa) = port::pageout::wait_for_pager_briefly(|| pagealloc::allocate_physpage_in_domain(hint).ok()) {
        return Ok(pa);
    }

    let st = e.store_stats();
    let zram_full = st.zram_max_arenas == 0 || st.zram_arenas >= st.zram_max_arenas;
    Err(if zram_full { OOM_ZRAM_FULL } else { OOM_NOTHING_TO_PAGE })
}

/// Self-reclaim up to `limit` 4 KiB pages from `SharedSegment`s attached by
/// `proc` when private self-reclaim finds nothing compressible.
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
                        if pagealloc::is_pinned(PhysAddr::new(pa)) {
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

fn reclaim_own_anon_pages(
    e: &PageOutEngine<ArchFramesNoEvict>,
    proc: &mut Proc,
    exclude_va: usize,
    limit: usize,
) -> (usize, bool) {
    let Some(space) = proc.private_space else { return (0, false) };
    if proc.root_table.is_null() {
        return (0, false);
    }
    let owner = OwnerId::Private(space);
    let max_pick = limit.min(FALLBACK_BATCH_PAGES);
    let mut total_freed = 0usize;
    let mut saw_zram_full = false;

    for _round in 0..4 {
        let mut cands = [None::<EvictCandidate>; FALLBACK_BATCH_PAGES];
        let mut ncand = 0usize;
        let mut scanned_all = false;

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
                        if ncand >= max_pick || rec.va == exclude_va || !is_own_private_anon(proc, &rec) {
                            return;
                        }
                        let pa = rec.phys as u64;
                        if pagealloc::is_pinned(PhysAddr::new(pa)) {
                            return;
                        }
                        let vpn = (rec.va >> 12) as u64;
                        let mut eligible = false;
                        // SAFETY: `proc.root_table` is live under `PROC_TABLE`.
                        unsafe {
                            let _ = (*proc.root_table).with_user_leaf_mut(rec.va, |slot| {
                                let cur = *slot;
                                if !cur.valid() || cur.phys_addr().addr() != pa {
                                    return;
                                }
                                if rec.kind == SegKind::Data
                                    && !matches!(cur.access_permission(), AccessPermission::AllRw)
                                {
                                    return;
                                }
                                eligible = true;
                            });
                        }
                        // The take marks the leaf, reads the pins once more
                        // past a barrier, and clears it; a pin puts it back.
                        let cleared = eligible
                            && e.mark_evicting(owner, vpn)
                            && take_leaves(e, owner, vpn, pa, false, &mut |on| on(proc, rec.va));
                        if cleared {
                            vm::tlbi_vae1is(rec.va);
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
                        }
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
                    if e.clear_evicting_stay_resident(cand.owner, cand.vpn) {
                        restore_proc_leaf(proc, cand.va, cand.pa, kind_of(u64::from(cand.kind_code)));
                    }
                },
            );
            match res {
                PassBResult::SwappedOut => {
                    if kind_of(u64::from(cand.kind_code)) == SegKind::Data
                        && let Some(cache) = pagealloc::page_cache()
                    {
                        cache.mark_data_dirty(PhysAddr::new(cand.pa));
                    }
                    free_phys_page(cand.pa);
                    total_freed += 1;
                }
                PassBResult::SwapFull => saw_zram_full = true,
                PassBResult::Incompressible | PassBResult::Canceled => {}
            }
        }
        if total_freed > 0 || saw_zram_full || scanned_all {
            break;
        }
    }
    (total_freed, saw_zram_full)
}

fn is_own_private_anon(proc: &Proc, rec: &MappingRecord) -> bool {
    match rec.kind {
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

fn pager_reclaim_clean_batch(want: usize) -> usize {
    let Some(cache) = pagealloc::page_cache() else { return 0 };
    let Some(e) = engine() else { return 0 };
    let budget = if pagealloc::free_frames_approx() > 4 {
        let droppable = port::palloc::cache_stats().droppable as usize;
        if droppable <= RESERVE_CLEAN_FLOOR {
            return 0;
        }
        (droppable - RESERVE_CLEAN_FLOOR).min(want)
    } else {
        want
    };
    let victims = cache.reclaim(pagealloc::is_pinned, proc::evict_user_frame, budget);
    if victims.is_empty() {
        return 0;
    }
    port::palloc::record_evict_call();

    let mut mapped = [PhysAddr::new(0); PAGER_BATCH_PAGES];
    let mut nmapped = 0usize;
    let mut freed_now = 0usize;
    for (cand, _flush_va) in victims {
        if cand.rmaps.is_empty() {
            match pagealloc::deallocate_physpage(cand.pa) {
                Ok(()) => port::palloc::record_evict_reclaimed(),
                Err(_) => port::palloc::record_evict_free_failure(),
            }
            freed_now += 1;
        } else if nmapped < mapped.len() {
            mapped[nmapped] = cand.pa;
            nmapped += 1;
        } else {
            port::smp::request_shootdown(None);
            match pagealloc::deallocate_physpage(cand.pa) {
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
                port::smp::request_shootdown(None);
                match pagealloc::deallocate_physpage(pa) {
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

fn check_and_clear_af_on_proc(proc: &Proc, va: usize, pa: u64, data_must_be_rw: bool) -> Option<bool> {
    if proc.root_table.is_null() {
        return None;
    }
    let mut result = None;
    // SAFETY: `proc.root_table` is live under `PROC_TABLE`.
    unsafe {
        let _ = (*proc.root_table).with_user_leaf_mut(va, |slot| {
            let cur = *slot;
            if !cur.valid() || cur.phys_addr().addr() != pa {
                return;
            }
            if data_must_be_rw && !matches!(cur.access_permission(), AccessPermission::AllRw) {
                return;
            }
            if cur.accessed() {
                // A waiter keeps the flag (`Proc::frame_wait`): the page is
                // left alone, and must look accessed to the next sweep too.
                if !proc.waiting_for_frame() {
                    // The clear-then-look protocol: the pinner counts up
                    // (SeqCst), then reads the leaf; a pin whose leaf reads
                    // AF=0 retries.  A pin that lands between the clear and
                    // this look is restored here, so a pinned page is never
                    // left AF=0 for the kernel's own access (an EL1 AF
                    // fault).
                    let atomic = &*(slot as *const Entry as *const AtomicU64);
                    atomic.store(cur.with_accessed(false).0, Ordering::SeqCst);
                    if pinned_after_mark(pa, false) {
                        atomic.store(cur.0, Ordering::SeqCst);
                        core::arch::asm!("dsb ishst", "isb", options(nostack, preserves_flags));
                    }
                }
                result = Some(true);
            } else {
                result = Some(false);
            }
        });
    }
    result
}

// ---------------------------------------------------------------------------
// Taking a leaf (plan 17-03: the look-then-use gap; x86_64's twin)
// ---------------------------------------------------------------------------

/// The pager's hold on a leaf it means to clear: a software bit of a block
/// or page descriptor (bits [58:55] are the software's; the hardware ignores
/// them) which leaves the leaf valid and mapping.  A taker marks every leaf
/// that maps a frame before it looks at the pins once more, and clears only
/// marked leaves; a pin confirms on an unmarked leaf only.  So a leaf a
/// confirmed pin stands on is never made absent: the kernel reads a pinned
/// user buffer through the proc's own tables, and a kernel-origin fault on a
/// user address parks the kernel.
pub(crate) const ENTRY_RETIRING: u64 = 1 << 55;

/// Take `proc`'s 4 KiB leaf at `va` for the pager: marked if it is valid and
/// maps `pa`.  Whether it was.
pub(crate) fn leaf_retire(proc: &Proc, va: usize, pa: u64) -> bool {
    leaf_retire_sized(proc, va, false, pa)
}

/// [`leaf_retire`] for the 2 MiB block descriptor at `va_win`.
pub(crate) fn leaf_retire_2m(proc: &Proc, va_win: usize, block_pa: u64) -> bool {
    leaf_retire_sized(proc, va_win, true, block_pa)
}

fn leaf_retire_sized(proc: &Proc, va: usize, block: bool, pa: u64) -> bool {
    if proc.root_table.is_null() {
        return false;
    }
    // SAFETY: `proc.root_table` is live under `PROC_TABLE`; the walk
    // allocates nothing.
    unsafe {
        (*proc.root_table)
            .with_user_leaf_with_size_mut(va, |slot, size| {
                let cur = *slot;
                if (size == PageSize::Page2M) != block || !cur.valid() || cur.phys_addr().addr() != pa {
                    return false;
                }
                ptr::write_volatile(slot, Entry(cur.0 | ENTRY_RETIRING));
                true
            })
            .unwrap_or(false)
    }
}

/// Clear the 4 KiB leaf at `va` if the pager marked it ([`leaf_retire`]):
/// whether one was cleared.
pub(crate) fn leaf_clear_retiring(proc: &Proc, va: usize) -> bool {
    leaf_clear_retiring_sized(proc, va, false)
}

/// [`leaf_clear_retiring`] for the 2 MiB block descriptor at `va_win`.
pub(crate) fn leaf_clear_retiring_2m(proc: &Proc, va_win: usize) -> bool {
    leaf_clear_retiring_sized(proc, va_win, true)
}

fn leaf_clear_retiring_sized(proc: &Proc, va: usize, block: bool) -> bool {
    if proc.root_table.is_null() {
        return false;
    }
    // SAFETY: `proc.root_table` is live under `PROC_TABLE`.
    unsafe {
        (*proc.root_table)
            .with_user_leaf_with_size_mut(va, |slot, size| {
                let cur = *slot;
                if (size == PageSize::Page2M) != block || cur.0 & ENTRY_RETIRING == 0 {
                    return false;
                }
                ptr::write_volatile(slot, Entry::empty());
                true
            })
            .unwrap_or(false)
    }
}

/// Give the 4 KiB leaf at `va` back to its process: the mark off, the leaf
/// as it stood.
pub(crate) fn leaf_unretire(proc: &Proc, va: usize) {
    leaf_unretire_sized(proc, va, false);
}

/// [`leaf_unretire`] for the 2 MiB block descriptor at `va_win`.
pub(crate) fn leaf_unretire_2m(proc: &Proc, va_win: usize) {
    leaf_unretire_sized(proc, va_win, true);
}

fn leaf_unretire_sized(proc: &Proc, va: usize, block: bool) {
    if proc.root_table.is_null() {
        return;
    }
    // SAFETY: `proc.root_table` is live under `PROC_TABLE`.
    unsafe {
        let _ = (*proc.root_table).with_user_leaf_with_size_mut(va, |slot, size| {
            let cur = *slot;
            if (size == PageSize::Page2M) == block && cur.0 & ENTRY_RETIRING != 0 {
                ptr::write_volatile(slot, Entry(cur.0 & !ENTRY_RETIRING));
            }
        });
    }
}

/// The second look at the pins, past a full barrier from the marks: whether
/// `pa`, or any of the 512 frames of a 2 MiB block at `pa`, holds one.
/// The barrier is what makes the look past the marks: they are plain
/// stores here, where x86_64's are locked instructions.
///
/// A pin is taken and then confirmed: the count up, then a `SeqCst` read of
/// the leaf, and a pin whose leaf reads marked lets go of the frame.  A
/// taker marks the leaf, barriers, and reads the counts here.  Whichever of
/// the two reads comes second sees the other's write.
pub(crate) fn pinned_after_mark(pa: u64, block: bool) -> bool {
    core::sync::atomic::fence(Ordering::SeqCst);
    let frames = if block { port::palloc::FRAMES_PER_BLOCK } else { 1 };
    (0..frames).any(|i| pagealloc::is_pinned(PhysAddr::new(pa + (i * PAGE_SIZE_4K) as u64)))
}

/// A holder walk: names, for a taker, each leaf that may map its frame, as
/// the process and the address.
type LeafWalk<'a> = &'a mut dyn FnMut(&mut dyn FnMut(&Proc, usize));

/// Pass A's take of one candidate's leaves, under `PROC_TABLE` and after
/// `mark_evicting`: `leaves` walks the holders and names each leaf that may
/// map `pa` ([`ENTRY_RETIRING`] has the protocol).  Every leaf that maps it
/// is marked and left valid, the pins are read once more, and a pin lets the
/// whole take go: marks off, `evicting` cleared, every leaf as it stood.
/// With none, the marked leaves are cleared and the caller owns the
/// candidate.
pub(crate) fn take_leaves(
    e: &PageOutEngine<ArchFramesNoEvict>,
    owner: OwnerId,
    vpn: u64,
    pa: u64,
    block: bool,
    leaves: LeafWalk,
) -> bool {
    leaves(&mut |proc, va| {
        if block {
            leaf_retire_2m(proc, va, pa);
        } else {
            leaf_retire(proc, va, pa);
        }
    });
    if pinned_after_mark(pa, block) {
        leaves(&mut |proc, va| {
            if block {
                leaf_unretire_2m(proc, va);
            } else {
                leaf_unretire(proc, va);
            }
        });
        e.clear_evicting_stay_resident(owner, vpn);
        return false;
    }
    leaves(&mut |proc, va| {
        if block {
            leaf_clear_retiring_2m(proc, va);
        } else {
            leaf_clear_retiring(proc, va);
        }
    });
    true
}

/// The leaves of a shared segment page at `offset`: one per holder that has
/// the segment attached.  With `PROC_TABLE` held.
fn holders_leaves(table: &ProcTable, id: SharedId, offset: usize, on: &mut dyn FnMut(&Proc, usize)) {
    for p in table.procs.iter().flatten() {
        if p.state == ProcState::Moribund {
            continue;
        }
        let Some(base) = sharedseg::attached_base(p, id) else { continue };
        on(p, base + offset);
    }
}

/// The leaves of an RFMEM family's page at `va`.
fn family_leaves(table: &ProcTable, fam: u64, va: usize, on: &mut dyn FnMut(&Proc, usize)) {
    for m in table.procs.iter().flatten() {
        if m.rfmem_family != Some(fam) || m.state == ProcState::Moribund {
            continue;
        }
        on(m, va);
    }
}

#[derive(Clone, Copy)]
struct BlockEvictCandidate {
    id: SharedId,
    win_off: usize,
    base_vpn: u64,
    block_pa: u64,
}

fn check_and_clear_af_on_proc_2m(proc: &Proc, va_win: usize, block_pa: u64) -> Option<bool> {
    if proc.root_table.is_null() {
        return None;
    }
    let mut result = None;
    // SAFETY: `proc.root_table` is live under `PROC_TABLE`.
    unsafe {
        let _ = (*proc.root_table).with_user_leaf_with_size_mut(va_win, |slot, sz| {
            let cur = *slot;
            if sz != PageSize::Page2M || !cur.valid() || cur.phys_addr().addr() != block_pa {
                return;
            }
            if cur.accessed() {
                // A waiter keeps the flag of a page (`Proc::frame_wait`,
                // `check_and_clear_af_on_proc`); not of a block: any
                // holder's block is aged the same way, waiting or not
                // (x86_64's `second_chance_keeps_block` says why).  A pin
                // on any of the block's frames leaves AF=1 (the same
                // clear-then-look protocol as the 4 KiB leaf).
                let atomic = &*(slot as *const Entry as *const AtomicU64);
                atomic.store(cur.with_accessed(false).0, Ordering::SeqCst);
                if pinned_after_mark(block_pa, true) {
                    atomic.store(cur.0, Ordering::SeqCst);
                    core::arch::asm!("dsb ishst", "isb", options(nostack, preserves_flags));
                }
                result = Some(true);
            } else {
                result = Some(false);
            }
        });
    }
    result
}

fn pager_reclaim_anon_batch(want: usize) -> usize {
    let Some(e) = engine() else { return 0 };
    const ANON_BATCH_MAX: usize = 128;
    let floor = want.clamp(1, ANON_BATCH_MAX);
    let max_pick = pagealloc::deficit_to_target().clamp(floor, ANON_BATCH_MAX);
    let mut cands = alloc::vec![None::<EvictCandidate>; max_pick];
    let mut ncand = 0usize;
    let mut block_cands = [None::<BlockEvictCandidate>; 2];
    let mut nblocks = 0usize;
    let cursor = e.next_rr_cursor();

    let mut seg_ids = [None::<SharedId>; 64];
    let nsegs = sharedseg::collect_live_ids(&mut seg_ids);
    let mut max_shared_pages = 0usize;
    for id in seg_ids[..nsegs].iter().flatten().copied() {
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
    // D-10 proportional); smaller idle procs run only in part 3 below if neither
    // heavy private procs nor SharedSegments yielded work.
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
        let (heavy_floor, dominates) = pass_floor(max_proc_res.max(max_shared_pages), fork_entry_res);
        fork_dominates = dominates;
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
                        // The Tos is the kernel's own page: its cyclefreq
                        // and the thread-locals' slot are seeded at exec, and
                        // no image or zero-fill restores them (the same rule
                        // `is_own_private_anon` keeps).
                        if matches!(rec.kind, SegKind::Text | SegKind::Rodata | SegKind::Tos) {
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
                        // pages one frame in two tables: the
                        // copy a swap would free is the other's page.
                        if rec.kind == SegKind::Stack && proc.stack_shared {
                            return;
                        }
                        let pa = rec.phys as u64;
                        if pagealloc::is_pinned(PhysAddr::new(pa)) {
                            return;
                        }
                        let data_rw = rec.kind == SegKind::Data;
                        let is_rfmem_data = matches!(rec.kind, SegKind::Data | SegKind::Bss)
                            && proc.rfmem_family.is_some();
                        let Some(space) = proc.swap_space_for(rec.kind) else { return };
                        let owner = OwnerId::Private(space);
                        let vpn = (rec.va >> 12) as u64;

                        if is_rfmem_data {
                            let fam = proc.rfmem_family.unwrap();
                            let mut any_valid = false;
                            let mut any_accessed = false;
                            for m in table.procs.iter().flatten() {
                                if m.rfmem_family != Some(fam) || m.state == ProcState::Moribund {
                                    continue;
                                }
                                if let Some(acc) = check_and_clear_af_on_proc(m, rec.va, pa, data_rw) {
                                    any_valid = true;
                                    if acc {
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
                            if !any_valid || !e.mark_evicting(owner, vpn) {
                                return;
                            }
                            if !take_leaves(e, owner, vpn, pa, false, &mut |on| {
                                family_leaves(&table, fam, rec.va, &mut *on)
                            }) {
                                return;
                            }
                        } else {
                            match check_and_clear_af_on_proc(proc, rec.va, pa, data_rw) {
                                Some(false) => {}
                                Some(true) => {
                                    if tier == 0 {
                                        cleared_heavy = true;
                                    }
                                    return;
                                }
                                None => return,
                            }
                            if !e.mark_evicting(owner, vpn) {
                                return;
                            }
                            if !take_leaves(e, owner, vpn, pa, false, &mut |on| on(proc, rec.va)) {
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

    // Pass A (part 2): SharedSegments (VmShared(30) -> ProcTable(50) -> PageOut(57)).
    let mut cleared_shared = false;
    if ncand < max_pick || nblocks < block_cands.len() {
        for offset in 0..nsegs {
            if ncand >= max_pick && nblocks >= block_cands.len() {
                break;
            }
            let Some(id) = seg_ids[(cursor + offset) % nsegs] else { continue };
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
                            if pagealloc::is_pinned(PhysAddr::new(pa)) {
                                return;
                            }
                            let mut any_accessed = false;
                            for p in table.procs.iter().flatten() {
                                if p.state == ProcState::Moribund {
                                    continue;
                                }
                                let Some(base) = sharedseg::attached_base(p, id) else { continue };
                                let va = base + rec.offset;
                                if check_and_clear_af_on_proc_2m(p, va, pa) == Some(true) {
                                    any_accessed = true;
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
                                holders_leaves(&table, id, rec.offset, &mut *on)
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
                        if pagealloc::is_pinned(PhysAddr::new(pa)) {
                            return;
                        }
                        let mut any_accessed = false;
                        for p in table.procs.iter().flatten() {
                            if p.state == ProcState::Moribund {
                                continue;
                            }
                            let Some(base) = sharedseg::attached_base(p, id) else { continue };
                            let va = base + rec.offset;
                            if check_and_clear_af_on_proc(p, va, pa, false) == Some(true) {
                                any_accessed = true;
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
    // heavy private consumer and no SharedSegment yielded candidates or clears
    // — nor while a fork that began with more than the table shows is in
    // flight (`pass_floor`).  A fork that began small leaves the tier as
    // it was.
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
                    // The Tos is the kernel's own page: its cyclefreq
                    // and the thread-locals' slot are seeded at exec, and
                    // no image or zero-fill restores them (the same rule
                    // `is_own_private_anon` keeps).
                    if matches!(rec.kind, SegKind::Text | SegKind::Rodata | SegKind::Tos) {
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
                    // pages one frame in two tables: the
                    // copy a swap would free is the other's page.
                    if rec.kind == SegKind::Stack && proc.stack_shared {
                        return;
                    }
                    let pa = rec.phys as u64;
                    if pagealloc::is_pinned(PhysAddr::new(pa)) {
                        return;
                    }
                    let is_rfmem_data = matches!(rec.kind, SegKind::Data | SegKind::Bss)
                        && proc.rfmem_family.is_some()
                        && proc.shared_data_space.is_some();
                    if is_rfmem_data {
                        return;
                    }
                    let data_rw = rec.kind == SegKind::Data;
                    match check_and_clear_af_on_proc(proc, rec.va, pa, data_rw) {
                        Some(false) => {}
                        _ => return,
                    }
                    let owner = OwnerId::Private(priv_space);
                    let vpn = (rec.va >> 12) as u64;
                    if !e.mark_evicting(owner, vpn) {
                        return;
                    }
                    if !take_leaves(e, owner, vpn, pa, false, &mut |on| on(proc, rec.va)) {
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

    // One epoch covers the entire Pass A batch: the other
    // CPUs are asked to ack now, and the rest is waited for by the tick.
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
                        && let Some(cache) = pagealloc::page_cache()
                    {
                        cache.mark_data_dirty(PhysAddr::new(cand.pa));
                    }
                    free_phys_page(cand.pa);
                }
                OwnerId::Private(_) => {
                    if kind_of(u64::from(cand.kind_code)) == SegKind::Data
                        && let Some(cache) = pagealloc::page_cache()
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
                let _ = pagealloc::deallocate_physblock(PhysAddr::new(bcand.block_pa));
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
        // A holder's block leaf still in is marked before the commit's look
        // at the pins, and cleared by that hand below.
        holders_leaves(&table, cand.id, cand.win_off, &mut |p, va_win| {
            leaf_retire_2m(p, va_win, cand.block_pa);
        });
        if pinned_after_mark(cand.block_pa, true) {
            holders_leaves(&table, cand.id, cand.win_off, &mut |p, va_win| {
                leaf_unretire_2m(p, va_win);
            });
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
                leaf_clear_retiring_2m(p, va_win);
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
    table: &ProcTable,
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
        {
            restore_proc_leaf_2m(p, va_win, cand.block_pa, rec.kind);
        }
    }
}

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
                        if pagealloc::is_pinned(PhysAddr::new(pa)) {
                            return;
                        }
                        let base_vpn = (rec.offset >> 12) as u64;
                        if !e.mark_evicting(owner, base_vpn) {
                            return;
                        }
                        if !take_leaves(e, owner, base_vpn, pa, true, &mut |on| {
                            holders_leaves(&table, id, rec.offset, &mut *on)
                        }) {
                            return;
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
                    let _ = pagealloc::deallocate_physblock(PhysAddr::new(bcand.block_pa));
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
                let Some(proc) = table
                    .procs
                    .iter()
                    .flatten()
                    .find(|p| p.pid == cand.pid && p.private_space == Some(space))
                else {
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
                holders_leaves(&table, id, cand.va, &mut |p, va| {
                    leaf_retire(p, va, cand.pa);
                });
                if pinned_after_mark(cand.pa, false) {
                    holders_leaves(&table, id, cand.va, &mut |p, va| {
                        leaf_unretire(p, va);
                    });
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
                        leaf_clear_retiring(p, va);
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
                {
                    restore_proc_leaf(p, cand.va, cand.pa, rec.kind);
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
    table: &ProcTable,
    id: SharedId,
    cand: &EvictCandidate,
) {
    if !e.clear_evicting_stay_resident(cand.owner, cand.vpn) {
        return;
    }
    for p in table.procs.iter().flatten() {
        let Some(base) = sharedseg::attached_base(p, id) else { continue };
        let va = base + cand.va;
        if let Some(rec) = p.mapping_log.get(va) && rec.phys as u64 == cand.pa {
            restore_proc_leaf(p, va, cand.pa, rec.kind);
        }
    }
}

// ---------------------------------------------------------------------------
// Fork integration (Task 8)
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

pub(crate) fn fork_prepare_parent(parent: &Proc) {
    let Some(e) = engine() else { return };
    let node = LockNode::new();
    let _table = PROC_TABLE.lock(&node);
    for space in [parent.private_space, parent.shared_data_space].into_iter().flatten() {
        for vpn in e.cancel_all_evicting(OwnerId::Private(space)) {
            let va = (vpn << 12) as usize;
            if let Some(rec) = parent.mapping_log.get(va) {
                restore_proc_leaf(parent, va, rec.phys as u64, rec.kind);
            }
        }
    }
}

pub(crate) fn fork_rfmem_setup(parent: &mut Proc, child: &mut Proc) -> Result<(), &'static str> {
    let Some(e) = engine() else { return Ok(()) };
    let ds = match parent.shared_data_space {
        Some(ds) => ds,
        None => {
            let ds = e.alloc_space()?;
            if let (Some(p_space), Some(segs)) = (parent.private_space, parent.segments.as_ref()) {
                // Every private page's: each writable load's,
                // and the heap's, wherever it lies.
                for range in segs.image.private_page_ranges(&segs.heap) {
                    let start_vpn = (range.start() >> 12) as u64;
                    let end_vpn = (range.end() >> 12) as u64;
                    if let Err(err) = e.move_swapped_vpns(p_space, ds, start_vpn, end_vpn) {
                        e.release_space(ds, release_resident_anchor);
                        return Err(err);
                    }
                }
            }
            parent.shared_data_space = Some(ds);
            ds
        }
    };
    e.acquire_space(ds)?;
    child.shared_data_space = Some(ds);
    Ok(())
}

pub(crate) fn is_rfmem_data_swapped(proc: &Proc, va: usize) -> bool {
    let Some(e) = engine() else { return false };
    let Some(ds) = proc.shared_data_space else { return false };
    e.is_swapped(OwnerId::Private(ds), (va >> 12) as u64)
}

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
        if pagealloc::free_frames_approx() >= need {
            break;
        }
        if evict_re_readable_then_anon(64) == 0 {
            break;
        }
    }
    // Skip SharedSegment ranges (owned by SharedId) AND any VA already copied
    // resident into `child.mapping_log`.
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
        let new_pa = pagealloc::allocate_physpage().map_err(|_| "rfork: resident swap copy alloc failed")?;
        let mut page_buf = [0u8; PAGE_SIZE_4K];
        read_phys_page((src_pa >> 12) as usize, &mut page_buf);
        write_phys_page((new_pa.addr() >> 12) as usize, &page_buf);
        let entry = kind.entry().with_phys_addr(new_pa);
        if let Err(err) = map_into_proc_root(child, va, entry) {
            free_phys_page(new_pa.addr());
            return Err(err);
        }
        if let Err(err) = child.mapping_log.insert(MappingRecord::at(va, new_pa.addr() as usize, kind)) {
            unmap_from_proc_root(child, va);
            free_phys_page(new_pa.addr());
            return Err(err);
        }
    }
    Ok(())
}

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
    use crate::proc::{free_dead_slot, test_support::mock_in_table};
    use port::attach::{Class, MAX_ATTACHED, attach as attach_segment};
    use port::mem::VirtRange;

    const BASE: usize = 0x3000_0000;

    /// A holder of `id` in the table with a 4 KiB record for the page at
    /// `offset`, naming `frame`.  A host test here has no page tables (the
    /// mock's root table is null): the leaf is the gate's to prove; the
    /// records and the engine's state are this test's.
    fn holder_with_record(name: &str, id: SharedId, offset: usize, frame: u64) -> (u16, u64) {
        let (slot, pid) = mock_in_table(name);
        let mut segments = crate::proc::aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0x40_0000, 0x40_1000),
            VirtRange::with_end(0x40_1000, 0x40_2000),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            VirtRange::with_end(0x1000_0000, 0x1000_0000),
        );
        assert!(segments.attached.len() < MAX_ATTACHED);
        let mut segment =
            attach_segment(&segments.image_ranges(), &[], Class::Shared, 0, BASE, 4 * PAGE_SIZE_4K, usize::MAX)
                .expect("the segment attaches");
        segment.segment = Some(id);
        segments.attached.push(segment);
        let pointer = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let proc = table.procs[usize::from(slot)]
                .as_mut()
                .filter(|proc| proc.pid == pid)
                .expect("the mock is in its slot");
            proc.segments = Some(segments);
            core::ptr::addr_of!(*proc) as *mut Proc
        };
        // SAFETY: the mock is this test's alone; no other thread touches it,
        // and the table's lock is let go before the log's own is taken.
        let proc = unsafe { &mut *pointer };
        proc.mapping_log
            .insert(MappingRecord::at(BASE + offset, frame as usize, SegKind::Attached))
            .expect("the record");
        (slot, pid)
    }

    /// The holder's exit: its records go, then its slot.
    fn retire(slot: u16, pid: u64) {
        let pointer = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let proc = table.procs[usize::from(slot)]
                .as_mut()
                .filter(|proc| proc.pid == pid)
                .expect("the mock is in its slot");
            core::ptr::addr_of!(*proc) as *mut Proc
        };
        // SAFETY: the mock is this test's alone; no other thread touches it.
        let proc = unsafe { &mut *pointer };
        drop(proc.mapping_log.take());
        proc.segments = None;
        proc.state = ProcState::Moribund;
        free_dead_slot(slot, pid);
    }

    fn sharers(frame: u64) -> Option<usize> {
        let node = LockNode::new();
        crate::proc::SHARED_PAGES.lock(&node).sharers(frame)
    }

    /// The segment's record for the page at `offset`, if any.
    fn segment_record(id: SharedId, offset: usize) -> Option<Option<u64>> {
        sharedseg::with_segment_for_pass_a(id, |pages| pages.get(offset).map(|rec| rec.frame))
    }

    /// The holder's record for `va`, if any.
    fn holder_record(holder: (u16, u64), va: usize) -> Option<u64> {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        table.procs[usize::from(holder.0)]
            .as_ref()
            .filter(|proc| proc.pid == holder.1)
            .expect("the mock is in its slot")
            .mapping_log
            .get(va)
            .map(|rec| rec.phys as u64)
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

    /// The floor a fork in flight keeps.  x86_64 pins the whole scan over
    /// two processes; the aarch64 host has no leaf for a mock's page, so
    /// this is the floor's arithmetic and the mark's mechanics.  In the
    /// fork window the table showed 336 pages: the floor was 84, and `rc`
    /// (103) and `paqfs` (129) stood above it.  With what the fork began
    /// with it is 644 and the fallback tier waits; a fork that began
    /// small, or none, changes nothing.
    #[test]
    fn a_fork_in_flight_raises_the_floor_and_holds_the_fallback() {
        assert_eq!(pass_floor(336, 0), (84, false), "no fork: the table's own");
        assert_eq!(pass_floor(336, 2_576), (644, true), "the fork window");
        assert_eq!(pass_floor(2_576, 2_576), (644, false), "the fork done: the child counts");
        assert_eq!(pass_floor(336, 300), (84, false), "a fork that began small");
        assert_eq!(pass_floor(1_000, 0), (250, false));
        assert_eq!(pass_floor(10, 0), (64, false), "the least floor");
        assert_eq!(pass_floor(10, 100), (64, true));
    }

    #[test]
    fn a_fork_mark_is_its_thread_s_and_goes_with_its_guard() {
        let (entry_res, pids) = forks_in_flight();
        assert_eq!(entry_res, 0);
        assert!(pids.iter().all(|&pid| pid == 0));
        {
            let _fork = ForkInFlight::enter(76, 2_576);
            let (entry_res, pids) = forks_in_flight();
            assert_eq!(entry_res, 2_576);
            assert!(pids.contains(&76));
            assert!(!pids.contains(&5));
        }
        let (entry_res, pids) = forks_in_flight();
        assert_eq!(entry_res, 0);
        assert!(!pids.contains(&76));
    }

    /// A batch whose pressure is gone by its commit takes nothing.  x86_64
    /// pins it over a page; this host has no page tables and no scan over a
    /// mock's page, so here is the word a test holds over the pressure:
    /// it stands unless a test says it is gone, and stands again after.
    #[test]
    fn a_batch_s_pressure_is_the_test_s_word() {
        assert!(!pressure_gone(), "the pressure stands");
        test_pressure_gone(true);
        assert!(pressure_gone(), "gone: the batch takes nothing");
        test_pressure_gone(false);
        assert!(!pressure_gone(), "and it stands again");
    }

    /// The engine's side of the fix on this architecture (the leaf is the
    /// gate's to prove: this host has no page tables):
    ///
    /// 1. `cancel_shared_evicting` — what a first touch runs before it maps
    ///    a page Pass A marked — cancels the mark and leaves the segment's
    ///    record and the holder's standing, and the commit that follows
    ///    refuses;
    /// 2. the commit of a live candidate takes the segment's record and the
    ///    holder's with it: two references, none left behind.
    #[test]
    fn a_cancel_keeps_the_records_and_a_commit_takes_them() {
        let pool = Lz4ZramPool::new(zram_ops(), 4, 4 * ARENA_BYTES);
        let eng = PageOutEngine::new(TieredSwapStore::new(pool));
        let _engine = TestEngine::new(&eng);
        let id = sharedseg::attach().expect("slot");
        // A frame of the segment's own, counted for the segment and for the
        // holder: never the allocator's on this host.
        let frame = ((u64::from(id.slot) & 0xFF) << 40) | ((u64::from(id.generation) & 0xFFFF) << 24);
        let placed = sharedseg::with_segment_for_pass_a(id, |pages| {
            pages.get_or_insert(sharedseg::PageRecord::page(0, frame))
        })
        .expect("held")
        .expect("placed");
        assert_eq!(placed, sharedseg::PageRecord::page(0, frame), "the segment's record is this test's");
        {
            let node = LockNode::new();
            crate::proc::SHARED_PAGES.lock(&node).share_new(frame, 2);
        }
        let holder = holder_with_record("cancelpass", id, 0, frame);

        // 1. The cancel.
        let cand = page_candidate(id, 0, frame);
        assert!(eng.mark_evicting(cand.owner, cand.vpn));
        cancel_shared_evicting(id, 0, frame, false);
        assert!(!eng.is_evicting(cand.owner, cand.vpn), "the mark is cancelled");
        assert_eq!(segment_record(id, 0), Some(Some(frame)), "the segment's record stands");
        assert_eq!(holder_record(holder, BASE), Some(frame), "the holder's record stands");
        let mut refs_to_release = 0usize;
        assert!(!commit_pass_b_candidate(&eng, &cand, &mut refs_to_release), "the commit refuses");
        assert_eq!(refs_to_release, 0, "nothing was removed");
        assert!(!eng.is_swapped(cand.owner, cand.vpn));
        assert_eq!(segment_record(id, 0), Some(Some(frame)));
        assert_eq!(holder_record(holder, BASE), Some(frame));
        assert_eq!(sharers(frame), Some(2), "the segment and the holder");

        // 2. The commit of a live candidate.
        assert!(eng.mark_evicting(cand.owner, cand.vpn));
        assert!(commit_pass_b_candidate(&eng, &cand, &mut refs_to_release));
        assert_eq!(refs_to_release, 2, "the segment's reference and the holder's");
        assert!(eng.is_swapped(cand.owner, cand.vpn));
        assert_eq!(segment_record(id, 0), Some(None), "the segment's record is out");
        assert_eq!(holder_record(holder, BASE), None, "the holder's record is out");
        for _ in 0..refs_to_release {
            release_user_page(frame);
        }
        assert_eq!(sharers(frame), None, "the page's frame is nobody's");

        retire(holder.0, holder.1);
        sharedseg::release(id);
        eng.destroy_shared_seg(id);
        drop(_engine);
        drop(eng);
    }

    #[test]
    fn attach_swap_chan_closes_resolved_fd_clone_on_bad_channel() {
        let dir = port::devpipe::attach();
        let c0 = port::devpipe::walk(&dir, b"data").expect("walk data");
        let c1 = port::devpipe::walk(&dir, b"data1").expect("walk data1");
        let reader = port::namec::open_chan(&c0, port::dat::ORDWR).expect("open data");
        let mut writer = port::namec::open_chan(&c1, port::dat::ORDWR).expect("open data1");

        // `current_fd_resolve` returns `fd_ref_clone`, which calls `Chan::dup()`
        // and bumps the pipe open count; `attach_swap_chan` must close-dispatch
        // its owned clone before returning.
        let fd_clone = reader.dup();
        assert!(super::attach_swap_chan(fd_clone).is_err());
        port::namec::close_chan(&reader);
        assert!(
            port::devpipe::write(&mut writer, b"x", 0).is_err(),
            "attach_swap_chan must close its resolved fd clone so pipe peer sees hangup",
        );
        port::namec::close_chan(&writer);
    }
}
