//! A shared attachment has one frame-backed `ProcLog` keyed by segment
//! offset. Fork shares resident pages; the first holder to touch a hole
//! installs the frame all holders will see. Zero a new frame through its
//! kernel alias before publishing a user mapping.
//!
//! *The references.*  A shared segment's frame is counted in
//! [`SHARED_PAGES`](crate::proc::SHARED_PAGES): the segment holds one
//! reference a page and each mapping one.  Every count is taken or given
//! under that table's lock, each with a look at the page map:
//!
//! - the first touch of a page takes a frame, zeroes it, counts it for
//!   the segment and for its own mapping BEFORE the map can name it, and
//!   places the record lock-free ([`ProcLog::get_or_insert`]); a touch
//!   that finds the page there takes its mapping's reference only while
//!   the map still names the frame it saw;
//! - `segfree` takes each record of its span out and gives the segment's
//!   reference back in one section, so no later touch can take a
//!   reference on a frame the free is about to give;
//! - a touch whose mapping lands after a `segfree` passed under it finds
//!   the record gone at one re-check after its own record is published,
//!   undoes the mapping, and touches the page again (D-16).
//!
//! *Who frees.*  `segfree` clears every holder's leaf under `PROC_TABLE`,
//! the evictor's way, and one shootdown follows; then the mappings'
//! references go, and the frame with the last of them.  A holder that
//! detaches, execs or exits gives its mappings' references and its
//! handle back; the last handle's release scans the process table under
//! `PROC_TABLE`, finds no holder, and drains the map.
//!
//! Host tests cover slot and reference accounting. Leaf updates require the
//! guest's active user translation table.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::collections::btree_map::Entry as MapEntry;
use alloc::vec::Vec;
#[cfg(test)]
use core::cell::Cell;

use port::attach::{AttachedSeg, SharedId};
use port::mcslock::{IrqSpinLock, LockNode};
use port::mem::{PAGE_SIZE_2M, PAGE_SIZE_4K, PhysAddr, VirtRange};
use port::proclog::{ProcLog, Record};
use port::smp::LockRank;

use crate::fault::{
    map_active_user, map_active_user_2m, map_kernel_alias, record_mapping, record_mapping_2m,
};
use crate::maplog::{ArchFrames, Procs};
use crate::pagealloc;
use crate::proc::{
    MappingRecord, PROC_TABLE, Proc, ProcState, SHARED_PAGES, SegKind, Segments, unmap_user,
    unmap_user_2m,
};
use crate::vm::{Entry, PageSize, PhysPageAllocator, RootPageTableType, VmTraitImpl};

const BLOCK_BIT: u64 = 1 << 51;
const FRAME_MASK: u64 = (1u64 << 48) - 1;
const PAGE_MASK_2M: usize = PAGE_SIZE_2M - 1;
const PROMOTE_THRESHOLDS: [u16; 5] = [64, 128, 256, 384, 448];

/// One page (4 KiB) or promoted block (2 MiB) of a shared segment: its offset
/// from the segment's base, its physical address, and whether it is a 2 MiB
/// block.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PageRecord {
    pub offset: usize,
    pub frame: u64,
    pub is_block: bool,
}

impl PageRecord {
    pub const fn page(offset: usize, frame: u64) -> Self {
        Self { offset, frame, is_block: false }
    }

    pub const fn block(offset: usize, frame: u64) -> Self {
        Self { offset, frame, is_block: true }
    }
}

impl Record for PageRecord {
    fn page(&self) -> usize {
        self.offset
    }

    fn words(&self) -> [u64; 2] {
        let tag = if self.is_block { BLOCK_BIT } else { 0 };
        [(self.offset >> 12) as u64, (self.frame & FRAME_MASK) | tag]
    }

    fn from_words(key: u64, word: u64) -> Self {
        PageRecord {
            offset: (key << 12) as usize,
            frame: word & FRAME_MASK,
            is_block: (word & BLOCK_BIT) != 0,
        }
    }
}

/// A shared segment's page map.
pub type PageMap = ProcLog<PageRecord, ArchFrames, Procs>;

struct PromoState {
    fault_counts: BTreeMap<usize, u16>,
    promoting: BTreeMap<usize, Vec<u64>>,
    active_ops: usize,
    forks_in_flight: usize,
}

impl PromoState {
    const fn new() -> Self {
        Self {
            fault_counts: BTreeMap::new(),
            promoting: BTreeMap::new(),
            active_ops: 0,
            forks_in_flight: 0,
        }
    }
}

/// One shared segment: its generation in its slot, its page map, and its
/// adaptive promotion state.
pub struct SharedSegment {
    generation: u32,
    pages: PageMap,
    promo: IrqSpinLock<PromoState>,
    /// Non-zero while a 2 MiB promotion or demotion is in flight on this
    /// segment; Pass A pager scans skip the segment while non-zero so page-out
    /// never races with promotion or demotion.
    promo_in_flight: core::sync::atomic::AtomicUsize,
    /// Non-zero while a native GPU BO owns the segment's pages.
    external_refs: core::sync::atomic::AtomicUsize,
}

impl SharedSegment {
    fn is_promoting(&self, win_off: usize) -> bool {
        let node = LockNode::new();
        self.promo.lock(&node).promoting.contains_key(&win_off)
    }

    fn record_window_fault(&self, win_off: usize) -> bool {
        let node = LockNode::new();
        let mut promo = self.promo.lock(&node);
        let count = promo.fault_counts.entry(win_off).or_insert(0);
        *count = count.saturating_add(1);
        PROMOTE_THRESHOLDS.contains(count)
    }

    #[cfg(test)]
    pub(crate) fn begin_promoting_for_test(&self, win_off: usize) {
        let node = LockNode::new();
        self.promo.lock(&node).promoting.entry(win_off).or_default();
    }

    #[cfg(test)]
    pub(crate) fn finish_promoting_for_test(&self, win_off: usize) {
        let waiters = {
            let node = LockNode::new();
            self.promo.lock(&node).promoting.remove(&win_off).unwrap_or_default()
        };
        if !waiters.is_empty() {
            crate::proc::pipe_wake(&waiters);
        }
    }
}

struct OpArm<'a>(&'a SharedSegment);

impl<'a> OpArm<'a> {
    fn enter(segment: &'a SharedSegment) -> Self {
        let node = LockNode::new();
        segment.promo.lock(&node).active_ops += 1;
        Self(segment)
    }
}

impl Drop for OpArm<'_> {
    fn drop(&mut self) {
        let node = LockNode::new();
        let mut promo = self.0.promo.lock(&node);
        promo.active_ops -= 1;
    }
}

/// RAII barrier preventing new Pass A pager scans from selecting pages of
/// `segment` while a 2 MiB promotion or demotion is in flight.
struct PromoFlight<'a>(&'a SharedSegment);

impl<'a> PromoFlight<'a> {
    fn enter(segment: &'a SharedSegment) -> Self {
        segment.promo_in_flight.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
        {
            let node = LockNode::new();
            let _barrier = SHARED_SEGMENTS.lock(&node);
        }
        Self(segment)
    }
}

impl Drop for PromoFlight<'_> {
    fn drop(&mut self) {
        self.0.promo_in_flight.fetch_sub(1, core::sync::atomic::Ordering::SeqCst);
    }
}

/// RAII guard preventing 2 MiB promotions or demotions on `parent`'s attached
/// shared segments while `rfork_copy` walks `parent.mapping_log` and publishes
/// `child.segments`.
pub(crate) struct ForkSegmentPins {
    segments: Vec<&'static SharedSegment>,
}

impl Drop for ForkSegmentPins {
    fn drop(&mut self) {
        for seg in &self.segments {
            let node = LockNode::new();
            let mut promo = seg.promo.lock(&node);
            promo.forks_in_flight -= 1;
        }
    }
}

pub(crate) fn enter_fork_for_segments(segments: Option<&Segments>) -> ForkSegmentPins {
    let mut pinned = Vec::new();
    let Some(segments) = segments else {
        return ForkSegmentPins { segments: pinned };
    };
    let mut seen: Vec<SharedId> = Vec::new();
    for seg in &segments.attached {
        let Some(id) = seg.segment else { continue };
        if seen.contains(&id) {
            continue;
        }
        seen.push(id);
        let Some(shared) = segment(id) else { continue };
        loop {
            let ok = {
                let node = LockNode::new();
                let mut promo = shared.promo.lock(&node);
                if promo.promoting.is_empty() {
                    promo.forks_in_flight += 1;
                    true
                } else {
                    false
                }
            };
            if ok {
                pinned.push(shared);
                break;
            }
            #[cfg(not(test))]
            crate::proc::kproc_sleep_ms(1);
            #[cfg(test)]
            core::hint::spin_loop();
        }
    }
    ForkSegmentPins { segments: pinned }
}

pub(crate) fn wait_ops_idle_for_segments(segments: Option<&Segments>) {
    let Some(segments) = segments else { return };
    for seg in &segments.attached {
        let Some(id) = seg.segment else { continue };
        let Some(shared) = segment(id) else { continue };
        loop {
            let active = {
                let node = LockNode::new();
                shared.promo.lock(&node).active_ops
            };
            if active == 0 {
                break;
            }
            port::smp::poll_shootdown_if_pending();
            core::hint::spin_loop();
        }
    }
}

/// A slot in the table: the generation rises each time the slot is taken,
/// so a handle left from an earlier segment names nothing.
struct Slot {
    generation: u32,
    segment: Option<Box<SharedSegment>>,
}

// Test seam, per thread: armed, the next mapping's re-check meets a
// `segfree` that passed under it — the page's record is taken out of the
// map before the check, as the free's first section does.  One shot.
#[cfg(test)]
thread_local! {
    static A_FREE_PASSES_UNDER: Cell<bool> = const { Cell::new(false) };
}

/// The shared segments, by slot.  `VmShared`: taken briefly in a fault and
/// a syscall, with nothing else held and nothing taken under it (D-26).
static SHARED_SEGMENTS: IrqSpinLock<Vec<Slot>> =
    IrqSpinLock::new("segshared", LockRank::VmShared, Vec::new());

/// Take a slot for a new shared segment; the handle the attached segment
/// carries.  No frame is taken: the first page builds the map's table.
pub(crate) fn attach() -> Result<SharedId, &'static str> {
    // Built before the lock: no allocation under it.
    let mut segment = Box::new(SharedSegment {
        generation: 0,
        pages: ProcLog::new(),
        promo: IrqSpinLock::new("segpromo", LockRank::VmShared, PromoState::new()),
        promo_in_flight: core::sync::atomic::AtomicUsize::new(0),
        external_refs: core::sync::atomic::AtomicUsize::new(0),
    });
    let node = LockNode::new();
    let mut slots = SHARED_SEGMENTS.lock(&node);
    let at = slots.iter().position(|slot| slot.segment.is_none()).unwrap_or(slots.len());
    if at >= usize::from(u16::MAX) {
        return Err("segattach: virtual memory exhausted");
    }
    if at == slots.len() {
        slots.push(Slot { generation: 0, segment: None });
    }
    let slot = &mut slots[at];
    slot.generation = slot.generation.wrapping_add(1);
    segment.generation = slot.generation;
    slot.segment = Some(segment);
    Ok(SharedId { slot: at as u16, generation: slot.generation })
}

/// The segment a handle names, for as long as the caller holds the handle.
/// Create a fresh shared segment for a file-backed ring node.
#[cfg(dev_exec)]
pub(crate) fn create() -> Result<SharedId, &'static str> {
    attach()
}

/// A fresh guest-RAM segment for `#V`'s `<id>/mem` (the `"vm"` segattach
/// class): demand-zero pages the hypervisor maps into the guest.
#[cfg(dev_vm)]
pub(crate) fn vm_attach() -> Result<SharedId, &'static str> {
    attach()
}

/// Whether `id` still names a live shared segment.
#[cfg(dev_exec)]
pub(crate) fn alive(id: SharedId) -> bool {
    segment(id).is_some()
}

#[cfg(any(test, dev_exec))]
fn install_ring_page_in_map(
    segment: &SharedSegment,
    page: usize,
    pa: PhysAddr,
    dealloc: impl FnOnce(PhysAddr),
) -> Option<u64> {
    // A kernel-created ring page starts with a single owner (`segment.pages`)
    // and zero user `mapping_log` holders, represented in `SharedPages` by
    // absence from the map until a user process or concurrent accessor calls
    // `counts.share(...)`.
    match segment.pages.get_or_insert(PageRecord::page(page, pa.addr())) {
        Ok(found) if !found.is_block && found.frame == pa.addr() => Some(pa.addr()),
        Ok(found) => {
            dealloc(pa);
            (!found.is_block).then_some(found.frame)
        }
        Err(_) => {
            dealloc(pa);
            None
        }
    }
}

fn settle_with_rollback<T>(
    frame: u64,
    is_block: bool,
    f: impl FnOnce() -> Result<T, &'static str>,
) -> Result<T, &'static str> {
    let out = f();
    if out.is_err() {
        if is_block {
            let _ = give_block(frame);
        } else {
            let _ = give(frame);
        }
    }
    out
}

/// Pin `id` and invoke `f` on the kernel's alias of the 4-byte ring word at
/// `index`, allocating and zeroing its backing page on first use.
#[cfg(dev_exec)]
fn with_ring_word<R>(id: SharedId, index: usize, f: impl FnOnce(*mut u32) -> R) -> Option<R> {
    let offset = index.checked_mul(4)?;
    let page = offset & !(PAGE_SIZE_4K - 1);
    let win_off = offset & !(PAGE_SIZE_2M - 1);
    let within = offset & (PAGE_SIZE_4K - 1);
    let (segment, _flight) = pin_for_pager(id)?;
    let already_present = segment.pages.get(win_off).is_some_and(|r| r.is_block)
        || segment.pages.get(page).is_some_and(|r| !r.is_block);
    if !already_present {
        let pa = crate::pagealloc::allocate_physpage().ok()?;
        let Ok(alias) = map_kernel_alias(pa) else {
            let _ = crate::pagealloc::deallocate_physpage(pa);
            return None;
        };
        // SAFETY: the frame is ours alone until it enters the page map.
        unsafe { core::slice::from_raw_parts_mut(alias, PAGE_SIZE_4K) }.fill(0);
        let _ = install_ring_page_in_map(segment, page, pa, |unused| {
            let _ = crate::pagealloc::deallocate_physpage(unused);
        });
    }
    let (pin_key, is_block, page_pa) = {
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        if let Some(blk) = segment.pages.get(win_off).filter(|r| r.is_block) {
            counts.share(blk.frame);
            (blk.frame, true, blk.frame + (page - win_off) as u64)
        } else if let Some(pg) = segment.pages.get(page).filter(|r| !r.is_block) {
            counts.share(pg.frame);
            (pg.frame, false, pg.frame)
        } else {
            return None;
        }
    };
    let out = map_kernel_alias(PhysAddr::new(page_pa)).ok().map(|alias| {
        // SAFETY: `alias` maps the 4 KiB page at `page_pa`, kept alive across `f`
        // by `pin_key`'s `SHARED_PAGES` share; `within` is 4-byte-aligned inside it.
        let ptr = unsafe { alias.add(within) as *mut u32 };
        f(ptr)
    });
    if is_block {
        let _ = give_block(pin_key);
    } else {
        let _ = give(pin_key);
    }
    out
}

/// Read one ring word from the kernel's alias.
#[cfg(dev_exec)]
pub(crate) fn ring_read(id: SharedId, index: usize) -> Option<u32> {
    // SAFETY: `with_ring_word` pins the segment and backing frame across the read.
    with_ring_word(id, index, |ptr| unsafe { ptr.read_volatile() })
}

/// Write one ring word through the kernel's alias.
#[cfg(dev_exec)]
pub(crate) fn ring_write(id: SharedId, index: usize, value: u32) {
    // SAFETY: `with_ring_word` pins the segment and backing frame across the write.
    let _ = with_ring_word(id, index, |ptr| unsafe { ptr.write_volatile(value) });
}

pub(crate) fn segment(id: SharedId) -> Option<&'static SharedSegment> {
    let node = LockNode::new();
    let slots = SHARED_SEGMENTS.lock(&node);
    let found = slots
        .get(usize::from(id.slot))?
        .segment
        .as_deref()
        .filter(|segment| segment.generation == id.generation)?;
    let pointer = found as *const SharedSegment;
    // SAFETY: the box stands until `release` takes it, and only when the
    // scan finds no holder of the handle; the caller holds the handle (a
    // fault, a segfree, a detach).  While it stands nothing moves it: the
    // table holds the box by pointer.
    Some(unsafe { &*pointer })
}

/// Whether a process's attached list carries the handle.
fn carries(proc: &Proc, id: SharedId) -> bool {
    proc.segments.as_ref().is_some_and(|segments| segments.attached.iter().any(|seg| seg.segment == Some(id)))
}

/// Test seam: at each change of an attached-segment list, whether
/// `PROC_TABLE` was taken on the changing thread at that point (a
/// `try_lock` from inside the holder answers `None` on an MCS lock).
#[cfg(test)]
thread_local! {
    static ATTACHED_CHANGE_UNDER_TABLE: Cell<Option<bool>> = const { Cell::new(None) };
}

#[cfg(test)]
fn note_attached_change() {
    let node = LockNode::new();
    let held = PROC_TABLE.try_lock(&node).is_none();
    ATTACHED_CHANGE_UNDER_TABLE.with(|seen| seen.set(Some(held)));
}

/// Whether the last attached-list change made on this thread found
/// `PROC_TABLE` taken (`None` until one was made).
#[cfg(test)]
pub(crate) fn attached_change_under_table() -> Option<bool> {
    ATTACHED_CHANGE_UNDER_TABLE.with(Cell::get)
}

/// Put `segment` on `proc`'s attached-segment list (`segattach`).  The list
/// is read on other CPUs under `PROC_TABLE` — the pager's Pass A and each
/// of its commits, through [`attached_base`] — so it changes under
/// `PROC_TABLE` too: a reader that met a half-moved element or a buffer
/// being let go would page a holder's page out under another's key, or
/// miss the holder and leave its leaf on a freed frame.
pub(crate) fn push_attached(proc: &mut Proc, segment: AttachedSeg) {
    let Some(segments) = proc.segments.as_mut() else { return };
    // The new list is built BEFORE the lock (nothing is allocated under
    // it) and goes in whole; the old one is held past the lock and drops
    // with `_old`, so no reader is ever in a buffer this CPU has let go.
    let mut list = Vec::with_capacity(segments.attached.len() + 1);
    list.extend_from_slice(&segments.attached);
    list.push(segment);
    let _old = {
        let node = LockNode::new();
        let _table = PROC_TABLE.lock(&node);
        let old = core::mem::replace(&mut segments.attached, list);
        #[cfg(test)]
        note_attached_change();
        old
    };
}

/// Take the attached segment at `at` off `proc`'s list (`segdetach`), for
/// the reason above.  Nothing is allocated or freed here: `remove` shifts
/// the tail in place and keeps the buffer.
pub(crate) fn remove_attached(proc: &mut Proc, at: usize) -> AttachedSeg {
    let segments = proc.segments.as_mut().expect("the list is the one just searched");
    let node = LockNode::new();
    let _table = PROC_TABLE.lock(&node);
    let segment = segments.attached.remove(at);
    #[cfg(test)]
    note_attached_change();
    segment
}

/// Give one reference back under the count's lock; whether the frame is
/// nobody's now, and so went back to the allocator.
fn give(frame: u64) -> bool {
    let node = LockNode::new();
    if SHARED_PAGES.lock(&node).release(frame) {
        let _ = pagealloc::deallocate_physpage(PhysAddr::new(frame));
        return true;
    }
    false
}

/// Give one reference back on a 2 MiB block; returns the block to the block
/// class when its last reference leaves.
fn give_block(frame: u64) -> bool {
    let node = LockNode::new();
    if SHARED_PAGES.lock(&node).release(frame) {
        let _ = pagealloc::deallocate_physblock(PhysAddr::new(frame));
        return true;
    }
    false
}

/// Pin `SharedSegment` `id` against concurrent `release(id)` for a caller that
/// does not hold a process handle (e.g., pager-driven `demote_incompressible_block`).
/// Increments `promo_in_flight` while holding `SHARED_SEGMENTS(30)` so `release`
/// cannot take or drop the `Box<SharedSegment>` until the returned `PromoFlight`
/// guard drops.
fn pin_for_pager(id: SharedId) -> Option<(&'static SharedSegment, PromoFlight<'static>)> {
    let node = LockNode::new();
    let slots = SHARED_SEGMENTS.lock(&node);
    let found = slots
        .get(usize::from(id.slot))?
        .segment
        .as_deref()
        .filter(|segment| segment.generation == id.generation)?;
    found.promo_in_flight.fetch_add(1, core::sync::atomic::Ordering::SeqCst);
    let pointer = found as *const SharedSegment;
    // SAFETY: `promo_in_flight` was incremented under `SHARED_SEGMENTS`; `release`
    // refuses to take `slot.segment` while `promo_in_flight != 0`, so the boxed
    // `SharedSegment` stays alive and unmoved until `PromoFlight` drops.
    let seg = unsafe { &*pointer };
    Some((seg, PromoFlight(seg)))
}

/// Create a native GPU BO segment backed by `frames` (one record per 4 KiB
/// page). The segment is externally owned until [`release_gpu_bo`].
#[cfg(dev_exec)]
pub(crate) fn gpu_bo_attach(frames: &[u64]) -> Result<SharedId, &'static str> {
    let id = attach()?;
    let Some(seg) = segment(id) else {
        return Err("gpu-bo: segment vanished");
    };
    for (i, &frame) in frames.iter().enumerate() {
        let page = i * PAGE_SIZE_4K;
        let placed = seg.pages.get_or_insert(PageRecord::page(page, frame));
        if !matches!(placed, Ok(found) if !found.is_block && found.frame == frame) {
            for j in 0..i {
                let _ = seg.pages.remove(j * PAGE_SIZE_4K);
            }
            release(id);
            return Err("gpu-bo: page map allocation failed");
        }
    }
    seg.external_refs.store(1, core::sync::atomic::Ordering::Release);
    Ok(id)
}

/// Drop the native GPU BO's external reference to a segment.
#[cfg(dev_exec)]
pub(crate) fn release_gpu_bo(id: SharedId) {
    let Some(seg) = segment(id) else { return };
    if seg.external_refs.swap(0, core::sync::atomic::Ordering::AcqRel) > 0 {
        release(id);
    }
}

/// Release a handle: with no holder left, the segment goes — its frames,
/// then its map's — and says so, in the exit sweep's style.  The caller
/// has taken the handle off its own list first.
pub(crate) fn release(id: SharedId) {
    {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        // A holder in flight has a parent in the table: a fork publishes
        // its child under this lock.  So once a scan finds no holder, none
        // can appear, and the take below needs no lock held over it.
        if table.procs.iter().flatten().any(|proc| carries(proc, id)) {
            return;
        }
    }
    // Not under PROC_TABLE: a lock is never taken under one of a higher
    // rank (D-26), and the scan above made this safe without it.  Wait for any
    // pager-pinned `PromoFlight` (e.g. `demote_incompressible_block`) to drop
    // before taking and freeing the box.
    let taken = loop {
        let node = LockNode::new();
        let mut slots = SHARED_SEGMENTS.lock(&node);
        let Some(slot) = slots
            .get_mut(usize::from(id.slot))
            .filter(|slot| slot.generation == id.generation)
        else {
            return;
        };
        let Some(seg) = slot.segment.as_deref() else {
            return;
        };
        if seg.promo_in_flight.load(core::sync::atomic::Ordering::SeqCst) != 0 {
            drop(slots);
            port::smp::poll_shootdown_if_pending();
            #[cfg(not(test))]
            crate::proc::kproc_sleep_ms(1);
            #[cfg(test)]
            core::hint::spin_loop();
            continue;
        }
        if seg.external_refs.load(core::sync::atomic::Ordering::Acquire) != 0 {
            return;
        }
        break slot.segment.take();
    };
    let Some(segment) = taken else { return };
    let generation = segment.generation;
    let mut pages = 0;
    let mut back = 0;
    segment.pages.for_each(|record| {
        if record.is_block {
            pages += port::palloc::FRAMES_PER_BLOCK;
            if give_block(record.frame) {
                back += port::palloc::FRAMES_PER_BLOCK;
            }
        } else {
            pages += 1;
            if give(record.frame) {
                back += 1;
            }
        }
    });
    drop(segment);
    crate::swap_arch::destroy_shared_seg(id);
    // Avoid walking an empty segment's entire virtual range.
    if pages > 0 {
        port::println!("shared segment {}.{generation}: released, pages {pages}, frames back {back}", id.slot);
    }
}

/// Collect live `SharedId`s into `out` without allocating (used by pager Pass A).
pub(crate) fn collect_live_ids(out: &mut [Option<SharedId>]) -> usize {
    let node = LockNode::new();
    let table = SHARED_SEGMENTS.lock(&node);
    let mut n = 0usize;
    for (idx, slot) in table.iter().enumerate() {
        if n >= out.len() {
            break;
        }
        if slot.segment.is_some() {
            out[n] = Some(SharedId { slot: idx as u16, generation: slot.generation });
            n += 1;
        }
    }
    n
}

/// Run `f` with the live `SharedSegment`'s `PageMap` while holding
/// `SHARED_SEGMENTS(30)` so `f` may safely acquire `PROC_TABLE(50) -> PageOut(57)`
/// in ascending rank order without the segment disappearing underneath it.
pub(crate) fn with_segment_for_pass_a<R>(id: SharedId, f: impl FnOnce(&PageMap) -> R) -> Option<R> {
    let node = LockNode::new();
    let table = SHARED_SEGMENTS.lock(&node);
    let seg = table
        .get(usize::from(id.slot))
        .filter(|slot| slot.generation == id.generation)
        .and_then(|slot| slot.segment.as_deref())?;
    Some(f(&seg.pages))
}

/// Like [`with_segment_for_pass_a`], but skips the segment while a 2 MiB
/// promotion or demotion is in flight (`promo_in_flight != 0`).
pub(crate) fn with_segment_for_pass_a_scan<R>(id: SharedId, f: impl FnOnce(&PageMap) -> R) -> Option<R> {
    let node = LockNode::new();
    let table = SHARED_SEGMENTS.lock(&node);
    let seg = table
        .get(usize::from(id.slot))
        .filter(|slot| slot.generation == id.generation)
        .and_then(|slot| slot.segment.as_deref())?;
    if seg.promo_in_flight.load(core::sync::atomic::Ordering::SeqCst) != 0 {
        return None;
    }
    Some(f(&seg.pages))
}

/// Base virtual address where `proc` attaches shared segment `id`, if any.
pub(crate) fn attached_base(proc: &Proc, id: SharedId) -> Option<usize> {
    proc.segments
        .as_ref()?
        .attached
        .iter()
        .find(|seg| seg.segment == Some(id))
        .map(|seg| seg.base)
}

/// Eligible 2 MiB window `(va_win, win_off)` covering `va` inside `proc`'s
/// attachment of `id`, or `None` if the 2 MiB window extends past segment bounds.
pub(crate) fn window_for_va(proc: &Proc, id: SharedId, va: usize) -> Option<(usize, usize)> {
    window_bounds(proc, id, va).and_then(|(_, _, w)| w)
}

/// Publish a 2 MiB block restored from swap into `SharedSegment` `id` at
/// `win_off` and map its single Level 2 block descriptor into `proc` at `va_win`.
pub(crate) fn install_restored_block(
    proc: &mut Proc,
    va_win: usize,
    kind: SegKind,
    id: SharedId,
    win_off: usize,
    block_pa: PhysAddr,
) -> Result<(), &'static str> {
    let Some(segment) = segment(id) else { return Err("fault: segment gone") };
    {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).share_new(block_pa.addr(), 2);
    }
    match segment.pages.get_or_insert(PageRecord::block(win_off, block_pa.addr())) {
        Ok(found) if found.is_block && found.frame == block_pa.addr() => {
            match settle_block(proc, id, segment, va_win, win_off, block_pa.addr(), kind) {
                Ok(Settled::Mapped) | Ok(Settled::Again) => Ok(()),
                Err(reason) => {
                    let ours = {
                        let node = LockNode::new();
                        let _table = PROC_TABLE.lock(&node);
                        segment.pages.get(win_off) == Some(found)
                            && segment.pages.remove(win_off).is_some()
                    };
                    let node = LockNode::new();
                    let mut counts = SHARED_PAGES.lock(&node);
                    if ours {
                        counts.release(block_pa.addr());
                    }
                    let last = counts.release(block_pa.addr());
                    drop(counts);
                    if last {
                        let _ = pagealloc::deallocate_physblock(block_pa);
                    }
                    Err(reason)
                }
            }
        }
        Ok(found) => {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            let still = found.is_block && segment.pages.get(win_off) == Some(found);
            if still {
                counts.share(found.frame);
            }
            counts.release(block_pa.addr());
            let _ = counts.release(block_pa.addr());
            drop(counts);
            let _ = pagealloc::deallocate_physblock(block_pa);
            if still {
                let _ = settle_with_rollback(found.frame, true, || {
                    settle_block(proc, id, segment, va_win, win_off, found.frame, kind)
                })?;
            }
            Ok(())
        }
        Err(reason) => {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            counts.release(block_pa.addr());
            let _ = counts.release(block_pa.addr());
            drop(counts);
            let _ = pagealloc::deallocate_physblock(block_pa);
            Err(reason)
        }
    }
}

/// Publish a frame restored from swap into `SharedSegment` `id` at `page` and
/// map it into `proc` at `va` from swap.
pub(crate) fn install_restored_page(
    proc: &mut Proc,
    va: usize,
    kind: SegKind,
    id: SharedId,
    page: usize,
    frame: PhysAddr,
) -> Result<(), &'static str> {
    let Some(segment) = segment(id) else { return Err("fault: segment gone") };
    {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).share_new(frame.addr(), 2);
    }
    let win_off_opt = window_bounds(proc, id, va).and_then(|(_, _, w)| w.map(|(_, off)| off));
    match segment.pages.get_or_insert(PageRecord::page(page, frame.addr())) {
        Ok(found) if !found.is_block && found.frame == frame.addr() => {
            match settle(proc, id, segment, va, page, frame.addr(), kind, win_off_opt) {
                Ok(Settled::Mapped) | Ok(Settled::Again) => Ok(()),
                Err(reason) => {
                    let ours = {
                        let node = LockNode::new();
                        let _table = PROC_TABLE.lock(&node);
                        segment.pages.get(page) == Some(found)
                            && segment.pages.remove(page).is_some()
                    };
                    let node = LockNode::new();
                    let mut counts = SHARED_PAGES.lock(&node);
                    if ours {
                        counts.release(frame.addr());
                    }
                    let last = counts.release(frame.addr());
                    drop(counts);
                    if last {
                        let _ = pagealloc::deallocate_physpage(frame);
                    }
                    Err(reason)
                }
            }
        }
        Ok(found) => {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            let still = !found.is_block && segment.pages.get(page) == Some(found);
            if still {
                counts.share(found.frame);
            }
            counts.release(frame.addr());
            let _ = counts.release(frame.addr());
            drop(counts);
            let _ = pagealloc::deallocate_physpage(frame);
            if still {
                let _ = settle_with_rollback(found.frame, false, || {
                    settle(proc, id, segment, va, page, found.frame, kind, win_off_opt)
                })?;
            }
            Ok(())
        }
        Err(reason) => {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            counts.release(frame.addr());
            let _ = counts.release(frame.addr());
            drop(counts);
            let _ = pagealloc::deallocate_physpage(frame);
            Err(reason)
        }
    }
}

/// Outcome of one non-blocking attempt to resolve a first touch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TouchOutcome {
    Mapped,
    Again,
}

/// What a touch's mapping came to.
#[derive(PartialEq, Eq)]
enum Settled {
    Mapped,
    Again,
}

/// A 2 MiB window of an attachment: its first address and its offset from
/// the attachment's base.
type Window = (usize, usize);

/// `(seg_base, seg_top, window)` for `va` inside `proc`'s attachment of
/// `id`.  A 2 MiB VA window `[va_win, va_win + 2 MiB)` is eligible only
/// when it lies wholly inside `[seg_base, seg_top)`.
type WindowBounds = (usize, usize, Option<Window>);

fn window_bounds(proc: &Proc, id: SharedId, va: usize) -> Option<WindowBounds> {
    let seg = proc
        .segments
        .as_ref()?
        .attached
        .iter()
        .find(|s| s.segment == Some(id))?;
    let va_win = va & !PAGE_MASK_2M;
    let eligible = if va_win >= seg.base && va_win.checked_add(PAGE_SIZE_2M).is_some_and(|end| end <= seg.top) {
        Some((va_win, va_win - seg.base))
    } else {
        None
    };
    Some((seg.base, seg.top, eligible))
}

fn seg_kind_for(proc: &Proc, id: SharedId) -> SegKind {
    let ronly = proc
        .segments
        .as_ref()
        .and_then(|s| s.attached.iter().find(|a| a.segment == Some(id)))
        .is_some_and(|a| a.ronly);
    if ronly { SegKind::AttachedReadOnly } else { SegKind::Attached }
}

/// Block `proc` if `page_va` lies inside a shared segment window currently
/// undergoing promotion (D-05 / MEM-24).
pub(crate) fn wait_if_promoting(proc: &Proc, page_va: usize) -> bool {
    let Some(attached) = proc.segments.as_ref().and_then(|s| s.attached_at(page_va)) else {
        return false;
    };
    let Some(id) = attached.segment else { return false };
    let va_win = page_va & !PAGE_MASK_2M;
    if va_win < attached.base
        || va_win.checked_add(PAGE_SIZE_2M).is_none_or(|end| end > attached.top)
    {
        return false;
    }
    let win_off = va_win - attached.base;
    let Some(seg) = segment(id) else { return false };
    wait_for_promotion(proc, seg, win_off)
}

fn wait_for_promotion(proc: &Proc, seg: &SharedSegment, win_off: usize) -> bool {
    let registered = {
        let node = LockNode::new();
        let mut promo = seg.promo.lock(&node);
        if let Some(waiters) = promo.promoting.get_mut(&win_off) {
            #[cfg(not(test))]
            port::smp::prepare_block();
            if !waiters.contains(&proc.pid) {
                waiters.push(proc.pid);
            }
            true
        } else {
            false
        }
    };
    if !registered {
        return false;
    }
    #[cfg(not(test))]
    crate::proc::pipe_block_current();
    true
}

pub(crate) fn first_touch_step(
    proc: &mut Proc,
    va: usize,
    kind: SegKind,
    id: SharedId,
    offset: usize,
) -> Result<TouchOutcome, &'static str> {
    let Some(segment) = segment(id) else { return Err("fault: segment gone") };
    let page = offset & !(PAGE_SIZE_4K - 1);
    let bounds = window_bounds(proc, id, va);
    let eligible_win = bounds.and_then(|(_, _, w)| w);
    let win_off_opt = eligible_win.map(|(_, off)| off);

    if let Some(win_off) = win_off_opt
        && segment.is_promoting(win_off)
    {
        return Ok(TouchOutcome::Again);
    }

    if crate::maplog::lookup_mapping(&proc.mapping_log, va).is_some() {
        return Ok(TouchOutcome::Mapped);
    }

    // 1. Existing promoted 2 MiB block covering this window.
    if let Some((va_win, win_off)) = eligible_win
        && let Some(found) = segment.pages.get(win_off).filter(|r| r.is_block)
    {
        crate::swap_arch::cancel_shared_evicting(id, win_off, found.frame, true);
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        let still = segment.pages.get(win_off) == Some(found);
        if still {
            counts.share(found.frame);
        }
        drop(counts);
        if !still {
            return Ok(TouchOutcome::Again);
        }
        return match settle_with_rollback(found.frame, true, || {
            settle_block(proc, id, segment, va_win, win_off, found.frame, kind)
        })? {
            Settled::Mapped => Ok(TouchOutcome::Mapped),
            Settled::Again => Ok(TouchOutcome::Again),
        };
    }

    // 2. Existing 4 KiB page another holder touched.
    if let Some(found) = segment.pages.get(page).filter(|r| !r.is_block) {
        if win_off_opt.is_some_and(|w| segment.is_promoting(w)) {
            return Ok(TouchOutcome::Again);
        }
        crate::swap_arch::cancel_shared_evicting(id, page, found.frame, false);
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        let still = segment.pages.get(page) == Some(found);
        if still {
            counts.share(found.frame);
        }
        drop(counts);
        if !still {
            return Ok(TouchOutcome::Again);
        }
        return match settle_with_rollback(found.frame, false, || {
            settle(proc, id, segment, va, page, found.frame, kind, win_off_opt)
        })? {
            Settled::Mapped => Ok(TouchOutcome::Mapped),
            Settled::Again => Ok(TouchOutcome::Again),
        };
    }

    // 3. Swap backing.
    if crate::swap_arch::try_page_in_shared(proc, va, kind, id, page)? {
        return Ok(TouchOutcome::Mapped);
    }
    if segment.pages.get(page).is_some()
        || win_off_opt.is_some_and(|w| segment.pages.get(w).is_some_and(|r| r.is_block))
    {
        return Ok(TouchOutcome::Again);
    }

    // 4. Adaptive promotion (D-14).
    if let Some((seg_base, _, Some((va_win, win_off)))) = bounds
        && segment.record_window_fault(win_off)
    {
        match promote_window(proc, segment, id, seg_base, va_win, win_off, kind)? {
            PromoteOutcome::Promoted => return Ok(TouchOutcome::Mapped),
            PromoteOutcome::Race => return Ok(TouchOutcome::Again),
            PromoteOutcome::NoBlock | PromoteOutcome::Deferred => {}
        }
    }

    // 5. Ordinary 4 KiB first touch.
    let frame = crate::swap_arch::alloc_phys_page_for_fault(proc, va)?;
    let alias = match map_kernel_alias(frame) {
        Ok(ptr) => ptr,
        Err(err) => {
            let _ = pagealloc::deallocate_physpage(frame);
            return Err(err);
        }
    };
    // SAFETY: the alias is one page of a frame this touch holds alone.
    unsafe { core::slice::from_raw_parts_mut(alias, PAGE_SIZE_4K).fill(0) };
    if win_off_opt.is_some_and(|w| {
        segment.is_promoting(w) || segment.pages.get(w).is_some_and(|r| r.is_block)
    }) {
        let _ = pagealloc::deallocate_physpage(frame);
        return Ok(TouchOutcome::Again);
    }
    {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).share_new(frame.addr(), 2);
    }
    let placed = segment.pages.get_or_insert(PageRecord::page(page, frame.addr()));
    match placed {
        Ok(found) if !found.is_block && found.frame == frame.addr() => {
            match settle(proc, id, segment, va, page, frame.addr(), kind, win_off_opt) {
                Ok(Settled::Mapped) => Ok(TouchOutcome::Mapped),
                Ok(Settled::Again) => {
                    if win_off_opt.is_some_and(|w| {
                        segment.is_promoting(w) || segment.pages.get(w).is_some_and(|r| r.is_block)
                    }) {
                        let ours = {
                            let node = LockNode::new();
                            let _table = PROC_TABLE.lock(&node);
                            segment.pages.get(page) == Some(found)
                                && segment.pages.remove(page).is_some()
                        };
                        if ours {
                            let last = {
                                let node = LockNode::new();
                                SHARED_PAGES.lock(&node).release(frame.addr())
                            };
                            if last {
                                let _ = pagealloc::deallocate_physpage(frame);
                            }
                        }
                    }
                    Ok(TouchOutcome::Again)
                }
                Err(reason) => {
                    let ours = {
                        let node = LockNode::new();
                        let _table = PROC_TABLE.lock(&node);
                        segment.pages.get(page) == Some(found)
                            && segment.pages.remove(page).is_some()
                    };
                    let node = LockNode::new();
                    let mut counts = SHARED_PAGES.lock(&node);
                    if ours {
                        counts.release(frame.addr());
                    }
                    let last = counts.release(frame.addr());
                    drop(counts);
                    if last {
                        let _ = pagealloc::deallocate_physpage(frame);
                    }
                    Err(reason)
                }
            }
        }
        Ok(found) => {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            let still = !found.is_block && segment.pages.get(page) == Some(found);
            if still {
                counts.share(found.frame);
            }
            counts.release(frame.addr());
            let last = counts.release(frame.addr());
            drop(counts);
            debug_assert!(last, "a frame the map never named has this touch's two references only");
            let _ = pagealloc::deallocate_physpage(frame);
            if !still {
                return Ok(TouchOutcome::Again);
            }
            match settle_with_rollback(found.frame, false, || {
                settle(proc, id, segment, va, page, found.frame, kind, win_off_opt)
            })? {
                Settled::Mapped => Ok(TouchOutcome::Mapped),
                Settled::Again => Ok(TouchOutcome::Again),
            }
        }
        Err(reason) => {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            counts.release(frame.addr());
            let last = counts.release(frame.addr());
            drop(counts);
            debug_assert!(last);
            let _ = pagealloc::deallocate_physpage(frame);
            Err(reason)
        }
    }
}

/// How many times a first touch asks again before each further retry costs
/// a tick asleep ([`first_touch`]).
///
/// Faults run IRQ-masked. A demotion can hold the segment's promotion pin
/// while awaiting an epoch acknowledgement or a timer wake from this CPU.
/// Bound local retries, then sleep so the scheduler can service the
/// dependency even when this particular window has no waitable mark.
///
/// A step that resolves on this cpu alone asks again once or twice: a
/// Pass A the next step cancels, a record the next step finds.  One that
/// needs another cpu gets the tick, and the tick reaches what it waits for.
const AGAIN_SPINS: u32 = 8;

/// [`first_touch`]'s count of retries: the ones up to [`AGAIN_SPINS`] spin,
/// every later one costs a tick asleep, and a wait that blocked on a
/// window's mark and was woken starts the count again.
#[derive(Default)]
struct Again(u32);

impl Again {
    /// Count a retry; whether this one is asleep.
    fn retry(&mut self) -> bool {
        self.0 = self.0.saturating_add(1);
        self.0 > AGAIN_SPINS
    }

    /// A wait on a window's mark ended: the count starts again.
    fn woken(&mut self) {
        self.0 = 0;
    }
}

/// The page's first touch by this process, through the segment's map.
pub(crate) fn first_touch(
    proc: &mut Proc,
    va: usize,
    kind: SegKind,
    id: SharedId,
    offset: usize,
) -> Result<(), &'static str> {
    let Some(seg) = segment(id) else { return Err("fault: segment gone") };
    let eligible_win_off = window_bounds(proc, id, va).and_then(|(_, _, w)| w.map(|(_, off)| off));
    let mut again = Again::default();
    loop {
        match first_touch_step(proc, va, kind, id, offset)? {
            TouchOutcome::Mapped => return Ok(()),
            TouchOutcome::Again => {
                // A promotion on this window: blocked on its mark, woken
                // by its end — a fresh count.
                if let Some(win_off) = eligible_win_off
                    && wait_for_promotion(proc, seg, win_off)
                {
                    again.woken();
                    continue;
                }
                if again.retry() {
                    #[cfg(not(test))]
                    crate::proc::kproc_sleep_ms(1);
                }
            }
        }
    }
}

enum PromoteOutcome {
    Promoted,
    Race,
    NoBlock,
    /// A pin held an old frame of the window: the leaves were put back and
    /// the block given back; tried again at the next threshold, as with no
    /// block.
    Deferred,
}

#[allow(clippy::too_many_arguments)]
fn promote_window(
    proc: &mut Proc,
    segment: &SharedSegment,
    id: SharedId,
    _seg_base: usize,
    va_win: usize,
    win_off: usize,
    kind: SegKind,
) -> Result<PromoteOutcome, &'static str> {
    {
        let node = LockNode::new();
        let mut promo = segment.promo.lock(&node);
        if promo.promoting.contains_key(&win_off) {
            return Ok(PromoteOutcome::Race);
        }
        if promo.forks_in_flight > 0 {
            return Ok(PromoteOutcome::Deferred);
        }
        promo.promoting.insert(win_off, Vec::new());
    }

    let wake_and_clear = |segment: &SharedSegment, reset_count: bool| {
        let waiters = {
            let node = LockNode::new();
            let mut promo = segment.promo.lock(&node);
            if reset_count {
                promo.fault_counts.remove(&win_off);
            }
            promo.promoting.remove(&win_off).unwrap_or_default()
        };
        if !waiters.is_empty() {
            crate::proc::pipe_wake(&waiters);
        }
    };

    if segment.pages.get(win_off).is_some_and(|r| r.is_block) {
        wake_and_clear(segment, true);
        return Ok(PromoteOutcome::Race);
    }

    let Ok(block_pa_addr) = pagealloc::allocate_physblock() else {
        port::palloc::record_no_block();
        wake_and_clear(segment, false);
        return Ok(PromoteOutcome::NoBlock);
    };
    let block_pa = block_pa_addr.addr();

    // Exclude new Pass A pager scans on this segment and wait for any
    // already-marked `evicting` 4 KiB pages in this window to settle.
    let _flight = PromoFlight::enter(segment);
    crate::swap_arch::wait_evicting_window_clear(id, win_off);

    let win_end = win_off + PAGE_SIZE_2M;
    let mut old_pages: Vec<(usize, u64)> = Vec::new();
    segment.pages.for_each(|rec| {
        if !rec.is_block && rec.offset >= win_off && rec.offset < win_end {
            old_pages.push((rec.offset, rec.frame));
        }
    });

    // Take every holder's 4 KiB leaves in the window under PROC_TABLE,
    // leaving mapping_log intact so concurrent resident faults block in
    // `wait_if_promoting`.  The take is a taker's (`swap_arch::ENTRY_RETIRING`
    // has the protocol): the leaves are marked first — left valid — and a
    // pin on any old frame, taken since promotion's first look, puts them
    // back and defers the promotion; the old frames are freed once the block
    // holds them, so a syscall reading one through a leaf must keep that
    // leaf.
    let (seq, taken) = {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let each = |on: &mut dyn FnMut(&Proc, usize, u64)| {
            for p in table.procs.iter().flatten() {
                if p.state == ProcState::Moribund || !carries(p, id) || p.root_table.is_null() {
                    continue;
                }
                let Some(hbase) = attached_base(p, id) else { continue };
                for &(off, frame) in &old_pages {
                    let pva = hbase + off;
                    if p.mapping_log.get(pva).is_some_and(|r| r.phys as u64 == frame) {
                        on(p, pva, frame);
                    }
                }
            }
        };
        each(&mut |p, pva, frame| {
            crate::swap_arch::leaf_retire(p, pva, frame);
        });
        let pinned = old_pages
            .iter()
            .any(|&(_, frame)| crate::swap_arch::pinned_after_mark(frame, false));
        if pinned {
            each(&mut |p, pva, _| crate::swap_arch::leaf_unretire(p, pva));
        } else {
            each(&mut |p, pva, _| {
                crate::swap_arch::leaf_clear_retiring(p, pva);
            });
        }
        (port::smp::request_epoch(), !pinned)
    };
    if !taken {
        let _ = pagealloc::deallocate_physblock(PhysAddr::new(block_pa));
        drop(_flight);
        wake_and_clear(segment, false);
        return Ok(PromoteOutcome::Deferred);
    }

    crate::smp::wait_for_epoch(seq, crate::proc::kproc_sleep_ms);

    // Copy every resident 4 KiB page into the fresh 2 MiB block through the
    // boot-mapped swap alias + one 4 KiB heap bounce buffer (zero kernel stack
    // bloat, zero page-table allocations), then restore any swapped-out 4 KiB
    // pages of this window from zram so no data is silently lost.
    let mut bounce = alloc::vec![0u8; PAGE_SIZE_4K];
    for &(off, frame) in &old_pages {
        let sub = off - win_off;
        let copied = pagealloc::with_swap_alias(PhysAddr::new(frame), |src| {
            // SAFETY: `src` maps the 4 KiB frozen source frame.
            unsafe { core::ptr::copy_nonoverlapping(src, bounce.as_mut_ptr(), PAGE_SIZE_4K) };
        })
        .is_some();
        if copied {
            let _ = pagealloc::with_swap_alias(PhysAddr::new(block_pa + sub as u64), |dst| {
                // SAFETY: `dst` maps the exclusive 4 KiB sub-frame of `block_pa`.
                unsafe { core::ptr::copy_nonoverlapping(bounce.as_ptr(), dst, PAGE_SIZE_4K) };
            });
        }
    }
    if let Err(err) = crate::swap_arch::restore_swapped_window_into_block(id, win_off, block_pa) {
        let _ = pagealloc::deallocate_physblock(PhysAddr::new(block_pa));
        drop(_flight);
        wake_and_clear(segment, false);
        return Err(err);
    }

    {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).share_new(block_pa, 2);
    }
    let mut to_quarantine: Vec<u64> = Vec::new();
    for &(off, frame) in &old_pages {
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        if segment.pages.remove(off).is_some() && counts.release(frame) {
            to_quarantine.push(frame);
        }
    }
    if segment.pages.get_or_insert(PageRecord::block(win_off, block_pa)).is_err() {
        {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            counts.release(block_pa);
            let _ = counts.release(block_pa);
        }
        let _ = pagealloc::deallocate_physblock(PhysAddr::new(block_pa));
        let q_seq = port::smp::request_epoch();
        for frame in to_quarantine {
            crate::swap_arch::quarantine_frame(frame, q_seq);
        }
        wake_and_clear(segment, false);
        return Err("promote: page map insert failed");
    }

    let promoter_pid = proc.pid;
    let mut old_mapping_frames: Vec<u64> = Vec::new();
    let mut old_l3s: Vec<u64> = Vec::new();

    for i in 0..port::palloc::FRAMES_PER_BLOCK {
        let pva = va_win + i * PAGE_SIZE_4K;
        if let Some(old) = proc.mapping_log.get(pva)
            && old.size == PAGE_SIZE_4K
        {
            proc.mapping_log.remove(pva);
            old_mapping_frames.push(old.phys as u64);
        }
    }
    let block_entry = kind.entry().with_phys_addr(PhysAddr::new(block_pa));
    match map_active_user_2m(va_win, block_entry) {
        Ok(replaced_l3) => {
            if let Some(l3) = replaced_l3 {
                old_l3s.push(l3.addr());
            }
            if let Err(err) = record_mapping_2m(proc, va_win, PhysAddr::new(block_pa), kind) {
                unmap_user_2m(proc.root_table, va_win);
                let _ = give_block(block_pa);
                let q_seq = port::smp::request_epoch();
                for frame in old_mapping_frames {
                    let node = LockNode::new();
                    if SHARED_PAGES.lock(&node).release(frame) {
                        to_quarantine.push(frame);
                    }
                }
                for frame in to_quarantine.into_iter().chain(old_l3s) {
                    crate::swap_arch::quarantine_frame(frame, q_seq);
                }
                wake_and_clear(segment, true);
                return Err(err);
            }
        }
        Err(err) => {
            let _ = give_block(block_pa);
            let q_seq = port::smp::request_epoch();
            for frame in old_mapping_frames {
                let node = LockNode::new();
                if SHARED_PAGES.lock(&node).release(frame) {
                    to_quarantine.push(frame);
                }
            }
            for frame in to_quarantine.into_iter().chain(old_l3s) {
                crate::swap_arch::quarantine_frame(frame, q_seq);
            }
            wake_and_clear(segment, true);
            return Err(err);
        }
    }

    // Update every OTHER live holder under `OpArm` outside `PROC_TABLE`.
    {
        let _arm = OpArm::enter(segment);
        let mut other_holders: Vec<(*mut Proc, SegKind, usize)> = Vec::new();
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            for p in table.procs.iter_mut().flatten() {
                if p.pid == promoter_pid
                    || p.state == ProcState::Moribund
                    || !carries(p, id)
                    || p.root_table.is_null()
                {
                    continue;
                }
                let Some(hbase) = attached_base(p, id) else { continue };
                let hva_win = hbase + win_off;
                let mut had_any = false;
                for i in 0..port::palloc::FRAMES_PER_BLOCK {
                    let pva = hva_win + i * PAGE_SIZE_4K;
                    if let Some(old) = p.mapping_log.get(pva)
                        && old.size == PAGE_SIZE_4K
                    {
                        p.mapping_log.remove(pva);
                        old_mapping_frames.push(old.phys as u64);
                        had_any = true;
                    }
                }
                if had_any {
                    let hkind = seg_kind_for(p, id);
                    other_holders.push((p as *mut Proc, hkind, hva_win));
                }
            }
        }
        for (p_ptr, hkind, hva_win) in other_holders {
            // SAFETY: `_arm` keeps holders' page tables alive until `_arm` drops.
            let holder_proc = unsafe { &mut *p_ptr };
            {
                let node = LockNode::new();
                SHARED_PAGES.lock(&node).share(block_pa);
            }
            let hentry = hkind.entry().with_phys_addr(PhysAddr::new(block_pa));
            // SAFETY: `holder_proc.root_table` is a live user root table pinned
            // by `_arm`; `hva_win` is 2 MiB-aligned in the user half and `block_pa`
            // is a live 2 MiB block whose share count was just incremented.
            let mapped = unsafe {
                let mut physalloc = PhysPageAllocator {};
                let mut vmt = VmTraitImpl {};
                (*holder_proc.root_table).map_user_2m_replacing_l3(
                    &mut physalloc,
                    &mut vmt,
                    hentry,
                    hva_win,
                    RootPageTableType::User,
                )
            };
            match mapped {
                Ok(replaced_l3) => {
                    if let Some(l3) = replaced_l3 {
                        old_l3s.push(l3.addr());
                    }
                    if record_mapping_2m(holder_proc, hva_win, PhysAddr::new(block_pa), hkind).is_err() {
                        unmap_user_2m(holder_proc.root_table, hva_win);
                        let _ = give_block(block_pa);
                    }
                }
                Err(_) => {
                    let _ = give_block(block_pa);
                }
            }
        }
    }

    let q_seq = port::smp::request_epoch();
    for frame in old_mapping_frames {
        let node = LockNode::new();
        if SHARED_PAGES.lock(&node).release(frame) {
            to_quarantine.push(frame);
        }
    }
    for frame in to_quarantine {
        crate::swap_arch::quarantine_frame(frame, q_seq);
    }
    for l3 in old_l3s {
        crate::swap_arch::quarantine_frame(l3, q_seq);
    }

    port::palloc::record_block_promotion();
    wake_and_clear(segment, true);
    Ok(PromoteOutcome::Promoted)
}

fn settle_block(
    proc: &mut Proc,
    id: SharedId,
    segment: &SharedSegment,
    va_win: usize,
    win_off: usize,
    block_pa: u64,
    kind: SegKind,
) -> Result<Settled, &'static str> {
    let pa = PhysAddr::new(block_pa);
    let replaced_l3 = map_active_user_2m(va_win, kind.entry().with_phys_addr(pa))?;
    let mut stale_frames: Vec<u64> = Vec::new();
    for i in 0..port::palloc::FRAMES_PER_BLOCK {
        let pva = va_win + i * PAGE_SIZE_4K;
        if let Some(old) = proc.mapping_log.get(pva)
            && old.size == PAGE_SIZE_4K
        {
            proc.mapping_log.remove(pva);
            stale_frames.push(old.phys as u64);
        }
    }
    if replaced_l3.is_some() || !stale_frames.is_empty() {
        let q_seq = port::smp::request_epoch();
        if let Some(l3) = replaced_l3 {
            crate::swap_arch::quarantine_frame(l3.addr(), q_seq);
        }
        for frame in stale_frames {
            let last = {
                let node = LockNode::new();
                SHARED_PAGES.lock(&node).release(frame)
            };
            if last {
                crate::swap_arch::quarantine_frame(frame, q_seq);
            }
        }
    }
    if let Err(reason) = record_mapping_2m(proc, va_win, pa, kind) {
        unmap_user_2m(proc.root_table, va_win);
        return Err(reason);
    }
    let (still, removed) = {
        let node = LockNode::new();
        let _table = PROC_TABLE.lock(&node);
        let ok = segment.promo_in_flight.load(core::sync::atomic::Ordering::SeqCst) == 0
            && segment
                .pages
                .get(win_off)
                .is_some_and(|found| found.is_block && found.frame == block_pa)
            && !crate::swap_arch::is_shared_evicting_held(id, (win_off >> 12) as u64);
        if ok {
            (true, false)
        } else {
            if !proc.root_table.is_null() {
                // SAFETY: `proc.root_table` is live under `PROC_TABLE`; we clear
                // only our own 2 MiB leaf descriptor without allocating.
                unsafe {
                    let _ = (*proc.root_table).with_user_leaf_with_size_mut(va_win, |slot, sz| {
                        if sz == PageSize::Page2M
                            && slot.valid()
                            && slot.phys_addr().addr() == block_pa
                        {
                            core::ptr::write_volatile(slot, Entry::empty());
                        }
                    });
                }
            }
            let ours = proc
                .mapping_log
                .get(va_win)
                .is_some_and(|r| r.size == PAGE_SIZE_2M && r.phys as u64 == block_pa);
            if ours {
                proc.mapping_log.remove(va_win);
            }
            (false, ours)
        }
    };
    if still {
        return Ok(Settled::Mapped);
    }
    crate::vm::tlbi_vae1is(va_win);
    if removed {
        give_block(block_pa);
    }
    Ok(Settled::Again)
}

#[allow(clippy::too_many_arguments)]
fn settle(
    proc: &mut Proc,
    id: SharedId,
    segment: &SharedSegment,
    va: usize,
    page: usize,
    frame: u64,
    kind: SegKind,
    win_off_opt: Option<usize>,
) -> Result<Settled, &'static str> {
    let pa = PhysAddr::new(frame);
    map_active_user(va, kind.entry().with_phys_addr(pa))?;
    if let Err(reason) = record_mapping(proc, va, pa, kind) {
        unmap_user(proc.root_table, va);
        return Err(reason);
    }
    #[cfg(test)]
    if A_FREE_PASSES_UNDER.with(|armed| armed.replace(false)) {
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        if segment.pages.get(page).is_some_and(|found| !found.is_block && found.frame == frame)
            && segment.pages.remove(page).is_some()
        {
            counts.release(frame);
        }
    }
    // Check `seg.promo` (rank 30) BEFORE acquiring `PROC_TABLE` (rank 50).
    let promo_busy = win_off_opt.is_some_and(|w| segment.is_promoting(w));
    let (still, removed) = {
        let node = LockNode::new();
        let _table = PROC_TABLE.lock(&node);
        let ok = !promo_busy
            && segment.promo_in_flight.load(core::sync::atomic::Ordering::SeqCst) == 0
            && !win_off_opt.is_some_and(|w| segment.pages.get(w).is_some_and(|r| r.is_block))
            && segment
                .pages
                .get(page)
                .is_some_and(|found| !found.is_block && found.frame == frame)
            && !crate::swap_arch::is_shared_evicting_held(id, (page >> 12) as u64);
        if ok {
            (true, false)
        } else {
            if !proc.root_table.is_null() {
                // SAFETY: `proc.root_table` is live under `PROC_TABLE`; we clear
                // only our own 4 KiB leaf descriptor without allocating.
                unsafe {
                    let _ = (*proc.root_table).with_user_leaf_mut(va, |slot| {
                        if slot.valid() && slot.phys_addr().addr() == frame {
                            core::ptr::write_volatile(slot, Entry::empty());
                        }
                    });
                }
            }
            let ours = proc.mapping_log.get(va).is_some_and(|r| r.phys as u64 == frame);
            if ours {
                proc.mapping_log.remove(va);
            }
            (false, ours)
        }
    };
    if still {
        return Ok(Settled::Mapped);
    }
    crate::vm::tlbi_vae1is(va);
    if removed {
        give(frame);
    }
    Ok(Settled::Again)
}

/// True if `[span_start, span_end)` overlaps 2 MiB window
/// `[win_start, win_start + 2 MiB)` without covering it completely.
pub(crate) fn span_partially_cuts_window(span_start: usize, span_end: usize, win_start: usize) -> bool {
    let win_end = win_start.saturating_add(PAGE_SIZE_2M);
    let overlaps = span_start < win_end && win_start < span_end;
    let covers_whole = span_start <= win_start && span_end >= win_end;
    overlaps && !covers_whole
}

fn demote_window(
    caller: Option<&mut Proc>,
    segment: &SharedSegment,
    id: SharedId,
    seg_base: usize,
    win_off: usize,
    block_pa: u64,
) -> Result<(), &'static str> {
    loop {
        let (claimed, has_forks) = {
            let node = LockNode::new();
            let mut promo = segment.promo.lock(&node);
            if promo.forks_in_flight > 0 {
                (false, true)
            } else if let MapEntry::Vacant(slot) = promo.promoting.entry(win_off) {
                slot.insert(Vec::new());
                (true, false)
            } else {
                (false, false)
            }
        };
        if claimed {
            break;
        }
        if !has_forks && let Some(ref p) = caller {
            let _ = wait_for_promotion(p, segment, win_off);
        } else if caller.is_some() {
            #[cfg(not(test))]
            crate::proc::kproc_sleep_ms(1);
            #[cfg(test)]
            core::hint::spin_loop();
        } else {
            port::smp::poll_shootdown_if_pending();
            core::hint::spin_loop();
        }
    }

    let finish_mark = |segment: &SharedSegment| {
        let waiters = {
            let node = LockNode::new();
            segment.promo.lock(&node).promoting.remove(&win_off).unwrap_or_default()
        };
        if !waiters.is_empty() {
            crate::proc::pipe_wake(&waiters);
        }
    };

    let _flight = PromoFlight::enter(segment);
    crate::swap_arch::wait_evicting_window_clear(id, win_off);

    if !segment
        .pages
        .get(win_off)
        .is_some_and(|r| r.is_block && r.frame == block_pa)
    {
        drop(_flight);
        finish_mark(segment);
        return Ok(());
    }

    let va_win = seg_base + win_off;
    let caller_pid = caller.as_ref().map(|p| p.pid);
    let _arm = OpArm::enter(segment);

    let caller_maps = caller.as_ref().is_some_and(|p| {
        p.mapping_log
            .get(va_win)
            .is_some_and(|r| r.size == PAGE_SIZE_2M && r.phys as u64 == block_pa)
    });
    let caller_kind = caller.as_ref().map(|p| seg_kind_for(p, id));
    let mut other_holders: Vec<(*mut Proc, SegKind)> = Vec::new();
    {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        for p in table.procs.iter_mut().flatten() {
            if Some(p.pid) == caller_pid
                || p.state == ProcState::Moribund
                || !carries(p, id)
                || p.root_table.is_null()
            {
                continue;
            }
            if p.mapping_log
                .get(va_win)
                .is_some_and(|r| r.size == PAGE_SIZE_2M && r.phys as u64 == block_pa)
            {
                let hkind = seg_kind_for(p, id);
                other_holders.push((p as *mut Proc, hkind));
            }
        }
    }

    let total_holders = other_holders.len() + usize::from(caller_maps);
    let mut l3_pages: Vec<PhysAddr> = Vec::with_capacity(total_holders);
    for _ in 0..total_holders {
        match pagealloc::allocate_physpage() {
            Ok(l3) => l3_pages.push(l3),
            Err(_) => {
                for l3 in l3_pages {
                    let _ = pagealloc::deallocate_physpage(l3);
                }
                drop(_arm);
                finish_mark(segment);
                return Err("out of memory");
            }
        }
    }

    let _ = pagealloc::demote_physblock(PhysAddr::new(block_pa));

    if total_holders >= 1 {
        let refs = 1 + total_holders;
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        for i in 1..port::palloc::FRAMES_PER_BLOCK {
            let sub_pa = block_pa + (i as u64) * PAGE_SIZE_4K as u64;
            counts.share_new(sub_pa, refs);
        }
    }

    let _ = segment.pages.remove(win_off);
    for i in 0..port::palloc::FRAMES_PER_BLOCK {
        let off = win_off + i * PAGE_SIZE_4K;
        let sub_pa = block_pa + (i as u64) * PAGE_SIZE_4K as u64;
        let _ = segment.pages.get_or_insert(PageRecord::page(off, sub_pa));
    }

    let mut l3_iter = l3_pages.into_iter();
    if caller_maps
        && let (Some(p), Some(ckind), Some(l3_pa)) = (caller, caller_kind, l3_iter.next())
    {
        let ok = if !p.root_table.is_null() {
            let mut vmt = VmTraitImpl {};
            // SAFETY: `p.root_table` is live; `l3_pa` is a fresh table page.
            unsafe {
                (*p.root_table)
                    .demote_2m_with_table(&mut vmt, l3_pa, va_win, RootPageTableType::User)
                    .is_ok()
            }
        } else {
            false
        };
        if ok {
            p.mapping_log.remove(va_win);
            for i in 0..port::palloc::FRAMES_PER_BLOCK {
                let va = va_win + i * PAGE_SIZE_4K;
                let sub_pa = block_pa + (i as u64) * PAGE_SIZE_4K as u64;
                let _ = p.mapping_log.insert(MappingRecord::at(va, sub_pa as usize, ckind));
            }
        } else {
            let _ = pagealloc::deallocate_physpage(l3_pa);
        }
    }
    for (p_ptr, hkind) in other_holders {
        let Some(l3_pa) = l3_iter.next() else { break };
        // SAFETY: `_arm` keeps holders alive and `p_ptr` excludes `caller`.
        let hp = unsafe { &mut *p_ptr };
        let mut vmt = VmTraitImpl {};
        // SAFETY: `hp.root_table` is a live user root table pinned by `_arm`,
        // `l3_pa` is a freshly allocated zeroed 4 KiB frame, and `va_win` is
        // 2 MiB-aligned in the user half.
        let ok = unsafe {
            (*hp.root_table)
                .demote_2m_with_table(&mut vmt, l3_pa, va_win, RootPageTableType::User)
                .is_ok()
        };
        if ok {
            hp.mapping_log.remove(va_win);
            for i in 0..port::palloc::FRAMES_PER_BLOCK {
                let va = va_win + i * PAGE_SIZE_4K;
                let sub_pa = block_pa + (i as u64) * PAGE_SIZE_4K as u64;
                let _ = hp.mapping_log.insert(MappingRecord::at(va, sub_pa as usize, hkind));
            }
        } else {
            let _ = pagealloc::deallocate_physpage(l3_pa);
        }
    }

    drop(_arm);
    port::smp::request_shootdown(None);
    port::palloc::record_block_demotion();
    finish_mark(segment);
    Ok(())
}

/// Pager-driven in-place demotion of a zram-only 2 MiB block whose whole-block
/// page-out returned `PassBResult::Incompressible`: converts the block into 512
/// unmapped 4 KiB `PageRecord`s in `segment.pages` without touching any live
/// holder's page-table structure, so compressible sub-pages can swap out
/// individually at 4 KiB granularity while holders re-fault remaining pages on
/// their own CPUs.
pub(crate) fn demote_incompressible_block(id: SharedId, win_off: usize, block_pa: u64) -> bool {
    #[cfg(not(test))]
    if pagealloc::free_frames_approx() < 8 {
        return false;
    }
    // Pin the segment under `SHARED_SEGMENTS` (`promo_in_flight += 1`) before
    // dropping the lock so a last-holder `release(id)` cannot free the box
    // while this demotion runs or sleeps for `epoch_passed`.
    let Some((segment, _flight)) = pin_for_pager(id) else {
        return false;
    };
    let claimed = {
        let node = LockNode::new();
        let mut promo = segment.promo.lock(&node);
        if promo.forks_in_flight == 0
            && let MapEntry::Vacant(slot) = promo.promoting.entry(win_off)
        {
            slot.insert(Vec::new());
            true
        } else {
            false
        }
    };
    if !claimed {
        return false;
    }

    let finish_mark = |segment: &SharedSegment| {
        let waiters = {
            let node = LockNode::new();
            segment.promo.lock(&node).promoting.remove(&win_off).unwrap_or_default()
        };
        if !waiters.is_empty() {
            crate::proc::pipe_wake(&waiters);
        }
    };

    crate::swap_arch::wait_evicting_window_clear(id, win_off);

    let seq = {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        for p in table.procs.iter().flatten() {
            if p.state == ProcState::Moribund || !carries(p, id) || p.root_table.is_null() {
                continue;
            }
            let Some(hbase) = attached_base(p, id) else { continue };
            let hva_win = hbase + win_off;
            // SAFETY: `p.root_table` is live under `PROC_TABLE`; we only clear
            // the existing 2 MiB block descriptor at `hva_win`.
            unsafe {
                let _ = (*p.root_table).with_user_leaf_with_size_mut(hva_win, |slot, sz| {
                    if sz == PageSize::Page2M && slot.valid() && slot.phys_addr().addr() == block_pa {
                        core::ptr::write_volatile(slot, Entry::empty());
                    }
                });
            }
        }
        port::smp::request_epoch()
    };

    // No holder can reach the block's frames through a stale leaf after
    // the epoch; the other CPUs are asked to ack now.
    crate::smp::wait_for_epoch(seq, crate::proc::kproc_sleep_ms);

    if !segment
        .pages
        .get(win_off)
        .is_some_and(|r| r.is_block && r.frame == block_pa)
    {
        finish_mark(segment);
        drop(_flight);
        return false;
    }

    let _ = pagealloc::demote_physblock(PhysAddr::new(block_pa));

    let mut holder_refs = 0usize;
    {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        for p in table.procs.iter().flatten() {
            let Some(hbase) = attached_base(p, id) else { continue };
            let hva_win = hbase + win_off;
            if p.mapping_log
                .get(hva_win)
                .is_some_and(|r| r.size == PAGE_SIZE_2M && r.phys as u64 == block_pa)
            {
                p.mapping_log.remove(hva_win);
                holder_refs += 1;
            }
        }
    }
    if holder_refs > 0 {
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        for _ in 0..holder_refs {
            let _ = counts.release(block_pa);
        }
    }

    let _ = segment.pages.remove(win_off);
    for i in 0..port::palloc::FRAMES_PER_BLOCK {
        let off = win_off + i * PAGE_SIZE_4K;
        let sub_pa = block_pa + (i as u64) * PAGE_SIZE_4K as u64;
        if segment.pages.get_or_insert(PageRecord::page(off, sub_pa)).is_err() {
            let _ = pagealloc::deallocate_physpage(PhysAddr::new(sub_pa));
        }
    }

    port::palloc::record_block_demotion();
    finish_mark(segment);
    drop(_flight);
    true
}

pub(crate) fn prepare_exec_partition(
    proc: &mut Proc,
    attached: &[AttachedSeg],
    image: &[VirtRange],
) -> Result<(Vec<AttachedSeg>, Vec<AttachedSeg>), &'static str> {
    let (kept, released) = port::attach::partition_for_exec(attached, image);
    for seg in &released {
        let Some(id) = seg.segment else { continue };
        let Some(shared) = segment(id) else { continue };
        let mut cut_blocks: Vec<(usize, u64)> = Vec::new();
        shared.pages.for_each(|rec| {
            if !rec.is_block {
                return;
            }
            let va_win = seg.base + rec.offset;
            if image
                .iter()
                .any(|r| span_partially_cuts_window(r.0.start, r.0.end, va_win))
            {
                cut_blocks.push((rec.offset, rec.frame));
            }
        });
        for (win_off, block_pa) in cut_blocks {
            demote_window(Some(proc), shared, id, seg.base, win_off, block_pa)?;
        }
    }
    Ok((kept, released))
}

pub(crate) fn free_span(id: SharedId, base: usize, start: usize, end: usize) -> Result<usize, &'static str> {
    let Some(segment) = segment(id) else { return Err("segfree: segment gone") };
    let (from, to) = (start - base, end - base);
    let mut partial_blocks: Vec<(usize, u64)> = Vec::new();
    segment.pages.for_each(|record| {
        if record.is_block && span_partially_cuts_window(from, to, record.offset) {
            partial_blocks.push((record.offset, record.frame));
        }
    });
    for (win_off, block_pa) in partial_blocks {
        demote_window(None, segment, id, base, win_off, block_pa)?;
    }

    // Hold Pass A scans off this segment while draining swap entries and
    // removing page records so `commit_pass_b_*` cannot race `free_span`.
    let _flight = PromoFlight::enter(segment);
    crate::swap_arch::drain_shared_span(id, from, to);
    {
        let node = LockNode::new();
        let mut promo = segment.promo.lock(&node);
        promo.fault_counts.retain(|&w, _| w + PAGE_SIZE_2M <= from || w >= to);
    }
    let mut pairs: Vec<(usize, u64, bool)> = Vec::new();
    segment.pages.for_each(|record| {
        if record.is_block {
            if record.offset >= from && record.offset + PAGE_SIZE_2M <= to {
                pairs.push((record.offset, record.frame, true));
            }
        } else if record.offset >= from && record.offset < to {
            pairs.push((record.offset, record.frame, false));
        }
    });
    for &(offset, frame, is_block) in &pairs {
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        if segment.pages.remove(offset).is_some() && counts.release(frame) {
            if is_block {
                let _ = pagealloc::deallocate_physblock(PhysAddr::new(frame));
            } else {
                let _ = pagealloc::deallocate_physpage(PhysAddr::new(frame));
            }
        }
    }
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let mut mappings: Vec<(u64, bool)> = Vec::new();
    for proc in table.procs.iter_mut().flatten() {
        if !carries(proc, id) {
            continue;
        }
        for &(offset, frame, is_block) in &pairs {
            let va = base + offset;
            if proc.mapping_log.get(va).is_none_or(|record| record.phys as u64 != frame) {
                continue;
            }
            if is_block {
                unmap_user_2m(proc.root_table, va);
            } else {
                // SAFETY: `proc.root_table` names this proc's pagealloc'd root
                // table; PROC_TABLE (50) is held.
                unsafe {
                    let mut physalloc = PhysPageAllocator {};
                    let mut vmt = VmTraitImpl {};
                    let _ = (*proc.root_table).map_to(
                        &mut physalloc,
                        &mut vmt,
                        Entry::empty(),
                        va,
                        PageSize::Page4K,
                        RootPageTableType::User,
                    );
                }
            }
            proc.mapping_log.remove(va);
            mappings.push((frame, is_block));
        }
    }
    drop(table);
    if !mappings.is_empty() {
        port::smp::request_shootdown(None);
    }
    let freed = mappings.len();
    for (frame, is_block) in mappings {
        if is_block {
            give_block(frame);
        } else {
            give(frame);
        }
    }
    Ok(freed)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proc::{Proc, free_dead_slot, test_support::mock_in_table};
    use port::attach::{Class, MAX_ATTACHED, attach as attach_segment};
    use port::mem::VirtRange;

    const P: usize = PAGE_SIZE_4K;

    /// A process in the table holding a shared segment at `BASE`, `pages`
    /// pages, with its handle on its list — as a fork's child does.
    fn holder(name: &str, id: SharedId, pages: usize) -> (u16, u64) {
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
            attach_segment(&segments.image_ranges(), &[], Class::Shared, 0, BASE, pages * P, usize::MAX)
                .expect("the segment attaches");
        segment.segment = Some(id);
        segments.attached.push(segment);
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let proc = table.procs[usize::from(slot)]
            .as_mut()
            .filter(|proc| proc.pid == pid)
            .expect("the mock is in its slot");
        proc.segments = Some(segments);
        (slot, pid)
    }

    /// The holder's exit: its list goes, then its slot — the sweep's
    /// last step.
    fn retire(slot: u16, pid: u64) {
        // The mock is this test's alone: reached by pointer, with the
        // table's lock let go before the log's own lock is taken.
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
        proc.state = crate::proc::ProcState::Moribund;
        free_dead_slot(slot, pid);
    }

    /// A process in the table with its segments and no attached one, as a
    /// syscall's `proc`: reached by pointer, the table's lock let go.
    fn unlisted(name: &str) -> (u16, u64, *mut Proc) {
        let (slot, pid) = mock_in_table(name);
        let segments = crate::proc::aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0x40_0000, 0x40_1000),
            VirtRange::with_end(0x40_1000, 0x40_2000),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            VirtRange::with_end(0x1000_0000, 0x1000_0000),
        );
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
        (slot, pid, pointer)
    }

    /// `segattach`'s push and `segdetach`'s removal change the list under
    /// `PROC_TABLE`, which every reader on another CPU holds: the pager
    /// finds a holder's base through this list in Pass A and in each of
    /// its commits, and a holder it misses there keeps a leaf to a frame
    /// the commit frees.
    #[test]
    fn an_attached_list_changes_under_proc_table() {
        let (slot, pid, pointer) = unlisted("attached-list");
        // SAFETY: the mock is this test's alone; no other thread touches it.
        let proc = unsafe { &mut *pointer };
        let first = AttachedSeg {
            base: BASE,
            top: BASE + P,
            shared: false,
            ronly: false,
            cexec: false,
            segment: None,
        };
        let second = AttachedSeg { base: BASE + P, top: BASE + 2 * P, ..first };
        push_attached(proc, first);
        assert_eq!(attached_change_under_table(), Some(true), "the first segment's push");
        push_attached(proc, second);
        assert_eq!(attached_change_under_table(), Some(true), "the second segment's push");
        assert_eq!(remove_attached(proc, 0), first);
        assert_eq!(attached_change_under_table(), Some(true), "the removal");
        assert_eq!(proc.segments.as_ref().unwrap().attached, vec![second]);
        drop(proc);
        retire(slot, pid);
    }

    /// The test's own reference on a page, given back at the end: the
    /// frame numbers are the tests' own, and the table must not keep them.
    fn forget(frame: u64) {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).release(frame);
    }

    fn sharers(frame: u64) -> Option<usize> {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).sharers(frame)
    }

    /// A page in the segment's map with a frame of its own, counted for
    /// the segment and once for this test — so that a give on this host
    /// never reaches the allocator, which a test has none of (the free
    /// itself is the x86_64 seam's to prove).
    fn page(id: SharedId, offset: usize) -> u64 {
        // Frames of this segment's own — slot, generation, byte offset, high
        // to low — so neither the tests running beside each other nor a
        // segment that had the slot before share a number.
        let frame = ((u64::from(id.slot) & 0xFF) << 40)
            | ((u64::from(id.generation) & 0xFFFF) << 24)
            | (offset as u64 & 0xFF_F000);
        segment(id)
            .expect("held")
            .pages
            .get_or_insert(PageRecord::page(offset, frame))
            .expect("placed");
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        counts.share_new(frame, 2);
        drop(counts);
        frame
    }

    const BASE: usize = 0x3000_0000;

    /// A slot is taken again with a new generation: a handle left from
    /// the segment that was there names nothing.  (The tests run beside
    /// each other on one table, so which slot is free when is not this
    /// test's to say; the generation is.)
    #[test]
    fn a_slot_taken_again_gets_a_new_generation() {
        let first = attach().expect("a slot");
        let second = attach().expect("a slot");
        assert_ne!(first, second, "two segments, two handles");
        release(first);
        assert!(segment(first).is_none(), "released: no holder");
        let third = attach().expect("a slot");
        assert_ne!(third, first, "a new handle, never the released one");
        if third.slot == first.slot {
            assert_eq!(third.generation, first.generation.wrapping_add(1), "the slot again, the next generation");
        }
        assert!(segment(first).is_none(), "the old handle still names nothing");
        assert!(segment(third).is_some());
        assert!(segment(second).is_some(), "the other stands");
        release(second);
        release(third);
        assert!(segment(third).is_none() && segment(second).is_none());
    }

    /// The release keeps the segment while a holder is in the table; with
    /// the last handle gone the map drains and the segment goes.
    #[test]
    fn release_keeps_the_segment_while_a_holder_is_in_the_table() {
        let id = attach().expect("a slot");
        let (slot, pid) = holder("sharea", id, 2);
        let frame = page(id, 0);
        assert_eq!(sharers(frame), Some(2), "the segment's and the test's");
        release(id);
        assert!(segment(id).is_some(), "held: nothing goes");
        assert_eq!(sharers(frame), Some(2), "and no reference moved");
        retire(slot, pid);
        release(id);
        assert!(segment(id).is_none(), "released with its last handle");
        assert_eq!(sharers(frame), Some(1), "the segment's reference went; the test's stays");
        forget(frame);
    }

    /// `segfree` takes the span's records out of the map — a walk of the
    /// pages that exist — and leaves the rest; a span with no holder's
    /// mapping clears no leaf.
    #[test]
    fn free_span_takes_the_spans_records_out_and_leaves_the_rest() {
        let id = attach().expect("a slot");
        let frames = [page(id, 0), page(id, P), page(id, 2 * P)];
        assert_eq!(free_span(id, BASE, BASE + P, BASE + 2 * P).expect("the free"), 0, "no holder maps a page");
        let map = segment(id).expect("held");
        assert!(map.pages.get(P).is_none(), "the span's record is out");
        assert!(map.pages.get(0).is_some() && map.pages.get(2 * P).is_some(), "the others stay");
        assert_eq!(sharers(frames[1]), Some(1), "the freed page's segment reference went");
        assert_eq!(sharers(frames[0]), Some(2), "the others' did not");
        release(id);
        assert!(segment(id).is_none());
        assert_eq!(sharers(frames[0]), Some(1), "the drain gave the segment's references");
        assert_eq!(sharers(frames[2]), Some(1));
        for frame in frames {
            forget(frame);
        }
    }

    /// `PageRecord` block encoding,
    /// adaptive promotion thresholds (64/128/256/384/448), and the `promoting`
    /// mark / waiter wake protocol.
    #[test]
    fn promotion_thresholds_block_record_and_waiter_wakeup() {
        let rec = PageRecord::block(0x20_0000, 0x8040_0000);
        let words = rec.words();
        assert_eq!(PageRecord::from_words(words[0], words[1]), rec);
        assert!(rec.is_block);

        let id = attach().expect("a slot");
        let (slot, pid) = holder("promoa64", id, 512);
        let seg = segment(id).unwrap();

        // Threshold progression: 1..63 do not trigger; 64, 128, 256, 384, 448 do.
        for n in 1u16..=450 {
            let hit = seg.record_window_fault(0);
            let expected = matches!(n, 64 | 128 | 256 | 384 | 448);
            assert_eq!(hit, expected, "fault {n}");
        }

        // Promoting mark registers waiter and wakes it on completion.
        seg.begin_promoting_for_test(0);
        assert!(seg.is_promoting(0));
        let proc_ptr = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let p = table.procs[usize::from(slot)].as_mut().unwrap();
            core::ptr::addr_of!(*p)
        };
        // SAFETY: test owns this mock proc exclusively.
        assert!(wait_if_promoting(unsafe { &*proc_ptr }, BASE));
        seg.finish_promoting_for_test(0);
        assert!(!seg.is_promoting(0));
        assert!(unsafe { (*proc_ptr).wake_pending.load(core::sync::atomic::Ordering::Acquire) });

        retire(slot, pid);
        release(id);
    }

    /// If another window holds the promotion pin, retries must eventually sleep
    /// instead of spinning indefinitely with IRQs masked.
    #[test]
    fn again_spins_a_few_times_then_sleeps() {
        let mut again = Again::default();
        for _ in 0..AGAIN_SPINS {
            assert!(!again.retry(), "the first retries spin");
        }
        assert!(again.retry(), "the next is asleep");
        assert!(again.retry(), "and each one after it");
        again.woken();
        for _ in 0..AGAIN_SPINS {
            assert!(!again.retry(), "woken: the first retries spin again");
        }
        assert!(again.retry());
    }

    /// The window-cut predicate distinguishes
    /// partial cuts (demote) from whole-window coverage and disjoint ranges (no
    /// demote).
    #[test]
    fn window_cut_predicate_matches_partial_cuts_only() {
        let win_start = BASE;
        let win_end = BASE + PAGE_SIZE_2M;
        // Whole-window coverage: NOT a partial cut.
        assert!(!span_partially_cuts_window(win_start, win_end, win_start));
        assert!(!span_partially_cuts_window(win_start - P, win_end + P, win_start));
        // Disjoint: NOT a partial cut.
        assert!(!span_partially_cuts_window(win_end, win_end + P, win_start));
        assert!(!span_partially_cuts_window(win_start - P, win_start, win_start));
        // Partial cuts (head, interior, tail): MUST demote.
        assert!(span_partially_cuts_window(win_start, win_start + P, win_start));
        assert!(span_partially_cuts_window(win_start + 5 * P, win_start + 6 * P, win_start));
        assert!(span_partially_cuts_window(win_end - P, win_end, win_start));
        assert!(span_partially_cuts_window(win_start - P, win_start + P, win_start));
    }

    #[test]
    fn ring_page_install_carries_only_the_segments_single_reference() {
        let id = attach().expect("a slot");
        let seg = segment(id).expect("held");
        let frame = ((u64::from(id.slot) & 0xFF) << 40)
            | ((u64::from(id.generation) & 0xFFFF) << 24)
            | 0x7000;
        let mut deallocated = false;
        assert_eq!(
            install_ring_page_in_map(seg, 0, PhysAddr::new(frame), |_| deallocated = true),
            Some(frame),
        );
        assert!(!deallocated);
        // Pin one extra test reference so host `release(id)` drops the
        // segment's reference without invoking uninitialized `pagealloc`.
        {
            let node = LockNode::new();
            SHARED_PAGES.lock(&node).share(frame);
        }
        assert_eq!(sharers(frame), Some(2), "segment + test pin (no phantom third ref)");
        release(id);
        assert_eq!(sharers(frame), Some(1), "only the test pin remains after segment release");
        forget(frame);
        assert_eq!(sharers(frame), None);
    }

    #[test]
    fn settle_error_rolls_back_the_callers_shared_page_reference() {
        let id = attach().expect("a slot");
        let frame = page(id, 0);
        assert_eq!(sharers(frame), Some(2), "segment + test");
        {
            let node = LockNode::new();
            SHARED_PAGES.lock(&node).share(frame);
        }
        assert_eq!(sharers(frame), Some(3), "segment + test + upcoming mapping");
        assert_eq!(
            settle_with_rollback::<()>(frame, false, || Err("fault: user map failed")),
            Err("fault: user map failed"),
        );
        assert_eq!(sharers(frame), Some(2), "failed settle must release the mapping's share");
        release(id);
        assert_eq!(sharers(frame), Some(1));
        forget(frame);
    }
}
