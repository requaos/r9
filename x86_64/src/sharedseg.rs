//! A shared attachment has one frame-backed `ProcLog` keyed by segment
//! offset. Fork shares resident pages; the first holder to touch a hole
//! installs the frame all holders will see.
//!
//! *The references.*  A shared segment's frame is counted in
//! [`SHARED_PAGES`](crate::proc::SHARED_PAGES): the segment holds one
//! reference a page and each mapping one.  Every count is taken or given
//! under that table's lock, each with a look at the page map:
//!
//! - the first touch of a page takes a frame, counts it for the segment
//!   and for its own mapping BEFORE the map can name it, and places the
//!   record lock-free ([`ProcLog::get_or_insert`]); a touch that finds the
//!   page there takes its mapping's reference only while the map still
//!   names the frame it saw;
//! - `segfree` takes each record of its span out and gives the segment's
//!   reference back in one section, so no later touch can take a
//!   reference on a frame the free is about to give;
//! - a touch whose mapping lands after a `segfree` passed under it finds
//!   the record gone at one re-check after its own record is published,
//!   undoes the mapping, and touches the page again (D-16).
//!
//! *Who frees.*  `segfree` clears every holder's leaf under `PROC_TABLE`,
//! the evictor's first phase, and one shootdown follows; then the
//! mappings' references go, and the frame with the last of them.  A
//! holder that detaches, execs or exits gives its mappings' references
//! and its handle back; the last handle's release scans the process
//! table under `PROC_TABLE`, finds no holder, and drains the map.
//!
//! The slots' lock guards the list — attach, lookup, release — never a
//! page: a fault takes the segment's address under it and works through
//! the shared reference after, which stands while the caller holds the
//! handle, since a release finds no holder while one does.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::collections::btree_map::Entry as MapEntry;
use alloc::vec::Vec;
#[cfg(test)]
use core::cell::Cell;

use port::attach::{AttachedSeg, SharedId};
use port::mcslock::{IrqSpinLock, LockNode};
use port::mem::{PAGE_SIZE_2M, PAGE_SIZE_4K, VirtRange};
use port::proclog::{ProcLog, Record};
use port::smp::LockRank;

use crate::proc::fault::{map_user_leaf, map_user_leaf_2m, record_mapping, record_mapping_2m};
use crate::maplog::{ArchFrames, Procs};
use crate::proc::{
    MappingRecord, PAGE_MASK_2M, PROC_TABLE, PTE_2M_ADDR_MASK, PTE_P, PTE_PA_MASK, Proc, ProcState,
    SHARED_PAGES, SegKind, Segments, alloc_phys_block, alloc_phys_page, demote_phys_block,
    free_phys_block, free_phys_page, invlpg, phys_ptr, phys_ptr_mut,
    pml4_demote_user_2m_with_table, pml4_leaf_slot, pml4_leaf_slot_with_size, pml4_unmap_user,
    pml4_unmap_user_2m, pte_clear_retiring, pte_load, pte_retire, pte_swap_zero, pte_swap_zero_block, pte_unretire,
};

/// Bit 51 in `PageRecord`'s payload word marks a 2 MiB block record.
const BLOCK_BIT: u64 = 1 << 51;
/// Lower 48 bits hold the physical address of the page or 2 MiB block.
const FRAME_MASK: u64 = (1u64 << 48) - 1;

/// Adaptive promotion thresholds per 2 MiB window (D-14): retry at denser
/// thresholds when no 2 MiB block was free earlier.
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

/// Per-segment adaptive promotion and holder-barrier state (`LockRank::VmShared`).
struct PromoState {
    /// Demand-fault count per 2 MiB window offset (`win_off -> count`).
    fault_counts: BTreeMap<usize, u16>,
    /// Windows currently undergoing promotion or demotion (`win_off -> waiter pids`).
    promoting: BTreeMap<usize, Vec<u64>>,
    /// Active promotion/demotion operations holding holder pointers across
    /// `mapping_log.insert` outside `PROC_TABLE`.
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

/// RAII arm pinning holders of `segment` from tearing down their page tables
/// while Phase 3 installs 2 MiB leaves and `MappingRecord`s outside `PROC_TABLE`.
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
/// `segment` while a 2 MiB promotion or demotion is in flight.  Acquiring and
/// releasing `SHARED_SEGMENTS` once after raising `promo_in_flight` guarantees
/// any already-started Pass A scan has finished marking its `evicting` pages.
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

/// Wait until any in-flight promotion/demotion on the shared segments held by
/// `segments` has dropped its `OpArm` (called at the top of `free_user_mappings`).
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

/// The kernel's word view of one ring page: allocate and zero it on first
/// use, place it in the segment's page map, and return a writable alias.
#[cfg(dev_exec)]
fn ring_word_ptr(id: SharedId, index: usize) -> Option<*mut u32> {
    let offset = index.checked_mul(4)?;
    let page = offset & !(PAGE_SIZE_4K - 1);
    let within = offset & (PAGE_SIZE_4K - 1);
    let segment = segment(id)?;
    let mut frame = segment.pages.get(page).filter(|record| !record.is_block).map(|record| record.frame);
    if frame.is_none() {
        let pa = alloc_phys_page().ok()?;
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).share_new(pa, 2);
        match segment.pages.get_or_insert(PageRecord::page(page, pa)) {
            Ok(found) if !found.is_block && found.frame == pa => frame = Some(pa),
            Ok(found) => {
                // A concurrent fault/touch placed the page first: drop ours.
                let node = LockNode::new();
                let mut counts = SHARED_PAGES.lock(&node);
                let one = counts.release(pa);
                let last = counts.release(pa);
                drop(counts);
                if one || last {
                    free_phys_page(pa);
                }
                frame = Some(found.frame);
            }
            Err(_) => {
                let node = LockNode::new();
                let mut counts = SHARED_PAGES.lock(&node);
                let one = counts.release(pa);
                let last = counts.release(pa);
                drop(counts);
                if one || last {
                    free_phys_page(pa);
                }
                return None;
            }
        }
    }
    let ptr = phys_ptr_mut(frame?);
    // SAFETY: the alias is one page of a frame the segment holds; `within`
    // is a 4-byte-aligned offset inside it.
    Some(unsafe { ptr.add(within) as *mut u32 })
}

/// Read one ring word from the kernel's alias.
#[cfg(dev_exec)]
pub(crate) fn ring_read(id: SharedId, index: usize) -> Option<u32> {
    let ptr = ring_word_ptr(id, index)?;
    // SAFETY: `ptr` is a live 4-byte word of the ring's segment.
    Some(unsafe { ptr.read_volatile() })
}

/// Write one ring word through the kernel's alias.
#[cfg(dev_exec)]
pub(crate) fn ring_write(id: SharedId, index: usize, value: u32) {
    if let Some(ptr) = ring_word_ptr(id, index) {
        // SAFETY: `ptr` is a live 4-byte word of the ring's segment.
        unsafe { ptr.write_volatile(value) };
    }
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
    // SAFETY: the box stands until `release` takes it, under PROC_TABLE,
    // and only when the scan finds no holder of the handle; the caller
    // holds the handle (a fault, a segfree, a detach), or holds PROC_TABLE
    // against every release.  While it stands nothing moves it: the table
    // holds the box by pointer.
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
        free_phys_page(frame);
        return true;
    }
    false
}

/// Give one reference back on a 2 MiB block; returns the block to the block
/// class when its last reference leaves.
fn give_block(frame: u64) -> bool {
    let node = LockNode::new();
    if SHARED_PAGES.lock(&node).release(frame) {
        free_phys_block(frame);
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
/// promotion or demotion is in flight (`promo_in_flight != 0`) so new Pass A
/// evictions never race with promotion/demotion.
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
/// attachment of `id`, or `None` if `va`'s 2 MiB window extends past the
/// segment bounds.
pub(crate) fn window_for_va(proc: &Proc, id: SharedId, va: usize) -> Option<(usize, usize)> {
    window_bounds(proc, id, va).and_then(|(_, _, w)| w)
}

/// Publish the restored block at `win_off` and map its 2 MiB leaf into the
/// requesting process at `va_win`.
pub(crate) fn install_restored_block(
    proc: &mut Proc,
    va_win: usize,
    kind: SegKind,
    id: SharedId,
    win_off: usize,
    block_pa: u64,
) -> Result<(), &'static str> {
    let Some(segment) = segment(id) else { return Err("fault: segment gone") };
    {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).share_new(block_pa, 2);
    }
    match segment.pages.get_or_insert(PageRecord::block(win_off, block_pa)) {
        Ok(found) if found.is_block && found.frame == block_pa => {
            match settle_block(proc, id, segment, va_win, win_off, block_pa, kind) {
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
                        counts.release(block_pa);
                    }
                    let last = counts.release(block_pa);
                    drop(counts);
                    if last {
                        free_phys_block(block_pa);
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
            counts.release(block_pa);
            let _ = counts.release(block_pa);
            drop(counts);
            free_phys_block(block_pa);
            if still {
                let _ = settle_block(proc, id, segment, va_win, win_off, found.frame, kind)?;
            }
            Ok(())
        }
        Err(reason) => {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            counts.release(block_pa);
            let _ = counts.release(block_pa);
            drop(counts);
            free_phys_block(block_pa);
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
    frame: u64,
) -> Result<(), &'static str> {
    let Some(segment) = segment(id) else { return Err("fault: segment gone") };
    {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).share_new(frame, 2);
    }
    let win_off_opt = window_bounds(proc, id, va).and_then(|(_, _, w)| w.map(|(_, off)| off));
    match segment.pages.get_or_insert(PageRecord::page(page, frame)) {
        Ok(found) if !found.is_block && found.frame == frame => {
            match settle(proc, id, segment, va, page, frame, kind, win_off_opt) {
                Ok(Settled::Mapped) => Ok(()),
                Ok(Settled::Again) => Ok(()),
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
                        counts.release(frame);
                    }
                    let last = counts.release(frame);
                    drop(counts);
                    if last {
                        free_phys_page(frame);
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
            counts.release(frame);
            let _ = counts.release(frame);
            drop(counts);
            free_phys_page(frame);
            if still {
                let _ = settle(proc, id, segment, va, page, found.frame, kind, win_off_opt)?;
            }
            Ok(())
        }
        Err(reason) => {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            counts.release(frame);
            let _ = counts.release(frame);
            drop(counts);
            free_phys_page(frame);
            Err(reason)
        }
    }
}

/// Outcome of one non-blocking attempt to resolve a first touch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum TouchOutcome {
    /// Leaf and mapping record installed.
    Mapped,
    /// A promotion or `segfree` is in flight on this window — caller waits and retries.
    Again,
}

/// What a touch's mapping came to.
#[derive(PartialEq, Eq)]
enum Settled {
    /// The leaf is in and the record published, the page still the
    /// segment's.
    Mapped,
    /// A `segfree` or promotion passed under the mapping: it is undone, and
    /// the page is touched again.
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
/// undergoing promotion (D-05 / MEM-24).  Returns `true` if `proc` waited on
/// a promotion (so the fault handler simply returns and retries the user
/// instruction on the newly installed 2 MiB leaf).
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

/// Single step of a shared-segment first touch (D-14, D-16): returns
/// `TouchOutcome::Again` immediately if a promotion is currently in flight on
/// this window, or installs either the promoted 2 MiB leaf or a 4 KiB leaf
/// (triggering adaptive promotion at fault 64/128/256/384/448).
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

    // Already mapped in this proc (e.g., promotion installed our 2 MiB leaf
    // while we were waiting)?
    if crate::maplog::lookup_mapping(&proc.mapping_log, va).is_some() {
        return Ok(TouchOutcome::Mapped);
    }

    // 1. Check for an existing promoted 2 MiB block covering this window.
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
        return match settle_block(proc, id, segment, va_win, win_off, found.frame, kind)? {
            Settled::Mapped => Ok(TouchOutcome::Mapped),
            Settled::Again => Ok(TouchOutcome::Again),
        };
    }

    // 2. Check for an existing 4 KiB page another holder touched.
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
        return match settle(proc, id, segment, va, page, found.frame, kind, win_off_opt)? {
            Settled::Mapped => Ok(TouchOutcome::Mapped),
            Settled::Again => Ok(TouchOutcome::Again),
        };
    }

    // 3. Check swap backing.
    if crate::swap_arch::try_page_in_shared(proc, va, kind, id, page)? {
        return Ok(TouchOutcome::Mapped);
    }
    if segment.pages.get(page).is_some()
        || win_off_opt.is_some_and(|w| segment.pages.get(w).is_some_and(|r| r.is_block))
    {
        return Ok(TouchOutcome::Again);
    }

    // 4. Adaptive promotion check (D-14): at fault 64/128/256/384/448 in an
    //    eligible 2 MiB window, attempt to promote the window in place into a
    //    fresh 2 MiB block.
    if let Some((seg_base, _, Some((va_win, win_off)))) = bounds
        && segment.record_window_fault(win_off)
    {
        match promote_window(proc, segment, id, seg_base, va_win, win_off, kind)? {
            PromoteOutcome::Promoted => return Ok(TouchOutcome::Mapped),
            PromoteOutcome::Race => return Ok(TouchOutcome::Again),
            PromoteOutcome::NoBlock | PromoteOutcome::Deferred => {
                // Fall through to 4 KiB allocation; retries at next threshold.
            }
        }
    }

    // 5. Ordinary 4 KiB first touch.
    let frame = crate::swap_arch::alloc_phys_page_for_fault(proc, va)?;
    if win_off_opt.is_some_and(|w| {
        segment.is_promoting(w) || segment.pages.get(w).is_some_and(|r| r.is_block)
    }) {
        free_phys_page(frame);
        return Ok(TouchOutcome::Again);
    }
    {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).share_new(frame, 2);
    }
    let placed = segment.pages.get_or_insert(PageRecord::page(page, frame));
    match placed {
        Ok(found) if !found.is_block && found.frame == frame => {
            match settle(proc, id, segment, va, page, frame, kind, win_off_opt) {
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
                                SHARED_PAGES.lock(&node).release(frame)
                            };
                            if last {
                                free_phys_page(frame);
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
                        counts.release(frame);
                    }
                    let last = counts.release(frame);
                    drop(counts);
                    if last {
                        free_phys_page(frame);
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
            counts.release(frame);
            let last = counts.release(frame);
            drop(counts);
            debug_assert!(last, "a frame the map never named has this touch's two references only");
            free_phys_page(frame);
            if !still {
                return Ok(TouchOutcome::Again);
            }
            match settle(proc, id, segment, va, page, found.frame, kind, win_off_opt)? {
                Settled::Mapped => Ok(TouchOutcome::Mapped),
                Settled::Again => Ok(TouchOutcome::Again),
            }
        }
        Err(reason) => {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            counts.release(frame);
            let last = counts.release(frame);
            drop(counts);
            debug_assert!(last);
            free_phys_page(frame);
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

/// Test seams for [`first_touch`]'s retries on this thread: the retries
/// and the sleeps counted so far, and a hook run at each (a test ends the
/// loop it made endless).
#[cfg(test)]
thread_local! {
    static AGAIN_SEEN: Cell<(u32, u32)> = const { Cell::new((0, 0)) };
    static AGAIN_HOOK: Cell<Option<Box<dyn FnMut(u32, u32)>>> = const { Cell::new(None) };
}

/// The page's first touch by this process, through the segment's map.
/// `offset` is the page's in the segment; `va` its address in this one.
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
                let asleep = again.retry();
                if asleep {
                    #[cfg(not(test))]
                    crate::proc::kproc_sleep_ms(1);
                }
                #[cfg(test)]
                note_again(asleep);
            }
        }
    }
}

/// Count one retry ([`AGAIN_SEEN`]) and run the test's hook, if any.
#[cfg(test)]
fn note_again(asleep: bool) {
    let (mut retries, mut sleeps) = AGAIN_SEEN.with(Cell::get);
    if asleep {
        sleeps += 1;
    } else {
        retries += 1;
    }
    AGAIN_SEEN.with(|seen| seen.set((retries, sleeps)));
    if let Some(mut hook) = AGAIN_HOOK.with(Cell::take) {
        hook(retries, sleeps);
        AGAIN_HOOK.with(|slot| slot.set(Some(hook)));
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

/// Promote 2 MiB window `[win_off, win_off + 2 MiB)` of `segment` into one
/// fresh 2 MiB block (D-14, MEM-24):
/// 1. Mark `win_off` promoting; allocate 2 MiB block (abort cleanly on OOM);
/// 2. Under `PROC_TABLE`: take every holder's 4 KiB leaves in the window
///    (marked, the pins looked at once more, then cleared; a pin defers the
///    promotion) and `request_epoch()`;
/// 3. Wait until `epoch_passed(seq)` (no CPU can write an old frame after);
/// 4. Copy all resident 4 KiB pages into the block; replace 4 KiB `PageRecord`s
///    with 1 block `PageRecord`;
/// 5. Install 1 2 MiB leaf + 1 2 MiB `MappingRecord` into every live holder
///    that had mappings in this window (and into `proc`), holding `OpArm`;
/// 6. Quarantine all retired 4 KiB frames and replaced PT pages; clear
///    `promoting` and wake all waiters.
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
    // Step 1a: claim the `promoting` mark for this window.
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

    // Already promoted by a racing thread before we got the mark?
    if segment.pages.get(win_off).is_some_and(|r| r.is_block) {
        wake_and_clear(segment, true);
        return Ok(PromoteOutcome::Race);
    }

    // Step 1b: take a zeroed 2 MiB block before disturbing any holder's leaves.
    let Ok(block_pa) = alloc_phys_block() else {
        port::palloc::record_no_block();
        wake_and_clear(segment, false);
        return Ok(PromoteOutcome::NoBlock);
    };

    // Exclude new Pass A pager scans on this segment and wait for any
    // already-marked `evicting` 4 KiB pages in this window to settle.
    let _flight = PromoFlight::enter(segment);
    crate::swap_arch::wait_evicting_window_clear(id, win_off);

    // Step 2: collect every resident 4 KiB page in the window and take every
    // holder's 4 KiB leaves under PROC_TABLE, leaving mapping_log intact so a
    // concurrent fault on a resident page blocks in `wait_if_promoting`.
    // The take is a taker's (`crate::swap_arch::take_leaves` has the
    // protocol): the leaves are marked first — left present — and a pin on
    // any old frame, taken since promotion's first look, puts them back and
    // defers the promotion; the old frames are freed once the block holds
    // them, so a syscall reading one through a leaf must keep that leaf.
    let win_end = win_off + PAGE_SIZE_2M;
    let mut old_pages: Vec<(usize, u64)> = Vec::new();
    segment.pages.for_each(|rec| {
        if !rec.is_block && rec.offset >= win_off && rec.offset < win_end {
            old_pages.push((rec.offset, rec.frame));
        }
    });

    let (seq, taken) = {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        for &(_, frame) in &old_pages {
            crate::swap_arch::take_hook(frame);
        }
        let each = |on: &mut dyn FnMut(*mut u64, u64)| {
            for p in table.procs.iter().flatten() {
                if p.state == ProcState::Moribund || !carries(p, id) {
                    continue;
                }
                let Some(hbase) = attached_base(p, id) else { continue };
                for &(off, frame) in &old_pages {
                    let pva = hbase + off;
                    if p.mapping_log.get(pva).is_some_and(|r| r.phys as u64 == frame)
                        && let Some(slot) = pml4_leaf_slot(p.pml4_pa, pva)
                    {
                        on(slot, frame);
                    }
                }
            }
        };
        each(&mut |slot, frame| {
            pte_retire(slot, frame);
        });
        let pinned = old_pages
            .iter()
            .any(|&(_, frame)| crate::swap_arch::pinned_after_mark(frame, false));
        if pinned {
            each(&mut |slot, _| pte_unretire(slot));
        } else {
            each(&mut |slot, _| {
                pte_clear_retiring(slot);
            });
        }
        (port::smp::request_epoch(), !pinned)
    };
    if !taken {
        free_phys_block(block_pa);
        drop(_flight);
        wake_and_clear(segment, false);
        return Ok(PromoteOutcome::Deferred);
    }

    // Step 3: wait for the epoch: no CPU can write an old frame after.
    crate::smp::wait_for_epoch(seq, crate::proc::kproc_sleep_ms);

    // Step 4: copy all resident 4 KiB pages into the zeroed 2 MiB block, and
    // restore any 4 KiB pages of this window that were swapped out to zram
    // before promotion so no data is silently lost.
    for &(off, frame) in &old_pages {
        let sub = off - win_off;
        // SAFETY: `frame` is a live 4 KiB shared frame frozen after `seq`, and
        // `block_pa + sub` is an exclusive 4 KiB slice of our freshly allocated
        // 2 MiB block; the two regions cannot overlap.
        unsafe {
            core::ptr::copy_nonoverlapping(
                phys_ptr(frame),
                phys_ptr_mut(block_pa + sub as u64),
                PAGE_SIZE_4K,
            );
        }
    }
    if let Err(err) = crate::swap_arch::restore_swapped_window_into_block(id, win_off, block_pa) {
        free_phys_block(block_pa);
        drop(_flight);
        wake_and_clear(segment, false);
        return Err(err);
    }

    // Publish the 2 MiB block record in `segment.pages` with 2 initial
    // references (1 for `segment.pages` + 1 for `proc`'s mapping; `SHARED_PAGES`
    // only stores entries with >= 2 sharers) and remove the old 4 KiB records.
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
        // Extremely rare OOM growing `segment.pages`: clean up and fail fault.
        {
            let node = LockNode::new();
            let mut counts = SHARED_PAGES.lock(&node);
            counts.release(block_pa);
            let _ = counts.release(block_pa);
        }
        free_phys_block(block_pa);
        let q_seq = port::smp::request_epoch();
        for frame in to_quarantine {
            crate::swap_arch::quarantine_frame(frame, q_seq);
        }
        wake_and_clear(segment, false);
        return Err("promote: page map insert failed");
    }

    // Step 5: replace 4 KiB records and leaves with one 2 MiB leaf and one
    // 2 MiB MappingRecord for `proc` and every other holder that had mappings
    // in this window.
    let promoter_pid = proc.pid;
    let mut old_mapping_frames: Vec<u64> = Vec::new();
    let mut old_pts: Vec<u64> = Vec::new();

    // Handle the promoting process directly through `&mut *proc` (no aliasing).
    for i in 0..port::palloc::FRAMES_PER_BLOCK {
        let pva = va_win + i * PAGE_SIZE_4K;
        if let Some(old) = proc.mapping_log.get(pva)
            && old.size == PAGE_SIZE_4K
        {
            proc.mapping_log.remove(pva);
            old_mapping_frames.push(old.phys as u64);
        }
    }
    match map_user_leaf_2m(proc, va_win, block_pa, kind.pte()) {
        Ok(replaced_pt) => {
            if let Some(pt) = replaced_pt {
                old_pts.push(pt);
            }
            if let Err(err) = record_mapping_2m(proc, va_win, block_pa, kind) {
                pml4_unmap_user_2m(proc.pml4_pa, va_win);
                let _ = give_block(block_pa);
                let q_seq = port::smp::request_epoch();
                for frame in old_mapping_frames {
                    let node = LockNode::new();
                    if SHARED_PAGES.lock(&node).release(frame) {
                        to_quarantine.push(frame);
                    }
                }
                for frame in to_quarantine.into_iter().chain(old_pts) {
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
            for frame in to_quarantine.into_iter().chain(old_pts) {
                crate::swap_arch::quarantine_frame(frame, q_seq);
            }
            wake_and_clear(segment, true);
            return Err(err);
        }
    }

    // Handle every OTHER live holder under `OpArm` (outside `PROC_TABLE` so
    // `mapping_log.insert` never deadlocks on `PROC_TABLE`).
    {
        let _arm = OpArm::enter(segment);
        let mut other_holders: Vec<(*mut Proc, SegKind, usize)> = Vec::new();
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            for p in table.procs.iter_mut().flatten() {
                if p.pid == promoter_pid || p.state == ProcState::Moribund || !carries(p, id) {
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
            // SAFETY: `_arm` prevents any holder from running `free_user_mappings`
            // until we drop `_arm`, and `p_ptr != proc` (promoter excluded above).
            let holder_proc = unsafe { &mut *p_ptr };
            {
                let node = LockNode::new();
                SHARED_PAGES.lock(&node).share(block_pa);
            }
            match map_user_leaf_2m(holder_proc, hva_win, block_pa, hkind.pte()) {
                Ok(replaced_pt) => {
                    if let Some(pt) = replaced_pt {
                        old_pts.push(pt);
                    }
                    if record_mapping_2m(holder_proc, hva_win, block_pa, hkind).is_err() {
                        pml4_unmap_user_2m(holder_proc.pml4_pa, hva_win);
                        let _ = give_block(block_pa);
                    }
                }
                Err(_) => {
                    let _ = give_block(block_pa);
                }
            }
        }
    }

    // Step 6: release old mapping refs and push every zero-ref frame + replaced
    // PT page into the epoch quarantine (never directly back to the pools).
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
    for pt in old_pts {
        crate::swap_arch::quarantine_frame(pt, q_seq);
    }

    port::palloc::record_block_promotion();
    wake_and_clear(segment, true);
    Ok(PromoteOutcome::Promoted)
}

/// Map 2 MiB `block_pa` at `va_win` with `kind`'s leaf, publish the 2 MiB
/// record, and re-check that the block record still stands in `segment.pages`.
fn settle_block(
    proc: &mut Proc,
    id: SharedId,
    segment: &SharedSegment,
    va_win: usize,
    win_off: usize,
    block_pa: u64,
    kind: SegKind,
) -> Result<Settled, &'static str> {
    let replaced_pt = map_user_leaf_2m(proc, va_win, block_pa, kind.pte())?;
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
    if replaced_pt.is_some() || !stale_frames.is_empty() {
        let q_seq = port::smp::request_epoch();
        if let Some(pt) = replaced_pt {
            crate::swap_arch::quarantine_frame(pt, q_seq);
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
    if let Err(reason) = record_mapping_2m(proc, va_win, block_pa, kind) {
        pml4_unmap_user_2m(proc.pml4_pa, va_win);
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
            if proc.pml4_pa != 0
                && let Some((slot, sz)) = pml4_leaf_slot_with_size(proc.pml4_pa, va_win)
                && sz == PAGE_SIZE_2M
            {
                let pte = pte_load(slot);
                if pte & PTE_P != 0 && (pte & PTE_2M_ADDR_MASK) == block_pa {
                    pte_swap_zero_block(slot);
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
    invlpg(va_win);
    if removed {
        give_block(block_pa);
    }
    Ok(Settled::Again)
}

/// Map `frame` at `va` with the kind's leaf, publish the record, and then
/// the re-check: a `segfree`, promotion, or Pass A/B eviction may have passed
/// under the mapping.  The record still in the map (and not evicting or
/// promoting), the mapping stands; otherwise the mapping is undone under
/// `PROC_TABLE` and its reference is returned only if this path still owned the
/// mapping record.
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
    map_user_leaf(proc, va, frame, kind.pte())?;
    if let Err(reason) = record_mapping(proc, va, frame, kind) {
        pml4_unmap_user(proc.pml4_pa, va);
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
            if proc.pml4_pa != 0
                && let Some((slot, sz)) = pml4_leaf_slot_with_size(proc.pml4_pa, va)
                && sz == PAGE_SIZE_4K
            {
                let pte = pte_load(slot);
                if pte & PTE_P != 0 && (pte & PTE_PA_MASK) == frame {
                    pte_swap_zero(slot);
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
    invlpg(va);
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

/// Demote promoted 2 MiB window `win_off` (physical `block_pa`) of `segment`
/// in place on the same 512 frames:
/// - Allocates one PT page per holder BEFORE mutating any leaf, record, or
///   refcount: on failure returns `Err("out of memory")` and frees nothing.
/// - Converts the block in `palloc` via `demote_phys_block` (does NOT call
///   `free_block`).
/// - Replaces the 2 MiB `PageRecord` with 512 4 KiB `PageRecord`s and each
///   holder's 2 MiB PD entry + `MappingRecord` with 512 4 KiB PTEs + records.
/// - Runs one eager shootdown (D-08) and increments `demotions`.
fn demote_window(
    caller: Option<&mut Proc>,
    segment: &SharedSegment,
    id: SharedId,
    seg_base: usize,
    win_off: usize,
    block_pa: u64,
) -> Result<(), &'static str> {
    // Wait out any in-flight promotion/demotion on `win_off`, then claim mark.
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

    // Re-check that `win_off` is still this 2 MiB block.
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

    // Discover every live holder that currently maps this 2 MiB block.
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
            if Some(p.pid) == caller_pid || p.state == ProcState::Moribund || !carries(p, id) {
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
    // Allocate every required PT page BEFORE mutating any state: on OOM, free
    // the freshly allocated PT pages, drop `_arm`, clear mark, and free nothing.
    let mut pt_pages: Vec<u64> = Vec::with_capacity(total_holders);
    for _ in 0..total_holders {
        match alloc_phys_page() {
            Ok(pt) => pt_pages.push(pt),
            Err(_) => {
                for pt in pt_pages {
                    free_phys_page(pt);
                }
                drop(_arm);
                finish_mark(segment);
                return Err("out of memory");
            }
        }
    }

    // Point of commit: convert the block in palloc in place (does NOT call free_block).
    demote_phys_block(block_pa);

    // Establish per-frame SHARED_PAGES refcounts for sub-frames 1..512
    // (sub-frame 0 = `block_pa` ALREADY carries `1 + total_holders` in SHARED_PAGES).
    if total_holders >= 1 {
        let refs = 1 + total_holders;
        let node = LockNode::new();
        let mut counts = SHARED_PAGES.lock(&node);
        for i in 1..port::palloc::FRAMES_PER_BLOCK {
            let sub_pa = block_pa + (i as u64) * PAGE_SIZE_4K as u64;
            counts.share_new(sub_pa, refs);
        }
    }

    // Replace the single 2 MiB `PageRecord` with 512 4 KiB `PageRecord`s.
    let _ = segment.pages.remove(win_off);
    for i in 0..port::palloc::FRAMES_PER_BLOCK {
        let off = win_off + i * PAGE_SIZE_4K;
        let sub_pa = block_pa + (i as u64) * PAGE_SIZE_4K as u64;
        let _ = segment.pages.get_or_insert(PageRecord::page(off, sub_pa));
    }

    // Demote each holder's PD entry in place and expand its MappingRecord.
    let mut pt_iter = pt_pages.into_iter();
    if caller_maps
        && let (Some(p), Some(ckind), Some(pt_pa)) = (caller, caller_kind, pt_iter.next())
    {
        if pml4_demote_user_2m_with_table(p.pml4_pa, va_win, pt_pa).is_ok() {
            p.mapping_tables.push(pt_pa);
            p.mapping_log.remove(va_win);
            for i in 0..port::palloc::FRAMES_PER_BLOCK {
                let va = va_win + i * PAGE_SIZE_4K;
                let sub_pa = block_pa + (i as u64) * PAGE_SIZE_4K as u64;
                let _ = p.mapping_log.insert(MappingRecord::at(va, sub_pa as usize, ckind));
            }
        } else {
            free_phys_page(pt_pa);
        }
    }
    for (p_ptr, hkind) in other_holders {
        let Some(pt_pa) = pt_iter.next() else { break };
        // SAFETY: `_arm` prevents holders from tearing down their page tables,
        // and `p_ptr` excludes `caller`.
        let hp = unsafe { &mut *p_ptr };
        if pml4_demote_user_2m_with_table(hp.pml4_pa, va_win, pt_pa).is_ok() {
            hp.mapping_tables.push(pt_pa);
            hp.mapping_log.remove(va_win);
            for i in 0..port::palloc::FRAMES_PER_BLOCK {
                let va = va_win + i * PAGE_SIZE_4K;
                let sub_pa = block_pa + (i as u64) * PAGE_SIZE_4K as u64;
                let _ = hp.mapping_log.insert(MappingRecord::at(va, sub_pa as usize, hkind));
            }
        } else {
            free_phys_page(pt_pa);
        }
    }

    drop(_arm);
    // Explicit syscall demotion uses an eager shootdown (D-08).
    port::smp::request_shootdown(None);
    port::palloc::record_block_demotion();
    finish_mark(segment);
    Ok(())
}

/// Pager-driven in-place demotion of a zram-only 2 MiB block whose whole-block
/// page-out returned `PassBResult::Incompressible`: converts the block into 512
/// unmapped 4 KiB `PageRecord`s in `segment.pages` without touching any live
/// holder's `mapping_tables` vector, so compressible sub-pages can swap out
/// individually at 4 KiB granularity while holders re-fault remaining pages on
/// their own CPUs.
pub(crate) fn demote_incompressible_block(id: SharedId, win_off: usize, block_pa: u64) -> bool {
    #[cfg(not(test))]
    if crate::pagealloc::free_frames_approx() < 8 {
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
            if p.state == ProcState::Moribund || !carries(p, id) {
                continue;
            }
            let Some(hbase) = attached_base(p, id) else { continue };
            let hva_win = hbase + win_off;
            if let Some((slot, sz)) = pml4_leaf_slot_with_size(p.pml4_pa, hva_win)
                && sz == PAGE_SIZE_2M
            {
                let pte = pte_load(slot);
                if pte & PTE_P != 0 && (pte & PTE_2M_ADDR_MASK) == block_pa {
                    pte_swap_zero_block(slot);
                    invlpg(hva_win);
                }
            }
        }
        port::smp::request_epoch()
    };

    // No holder can reach the block's frames through a stale leaf after
    // the epoch; the other CPUs are asked to flush now.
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

    demote_phys_block(block_pa);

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
            free_phys_page(sub_pa);
        }
    }

    port::palloc::record_block_demotion();
    finish_mark(segment);
    drop(_flight);
    true
}

/// Exec's segment partition: runs `partition_for_exec` and
/// demotes in place any promoted 2 MiB window of an attached shared segment
/// that the new image's ranges partially cut.  Non-cutting partitions never
/// demote.  On table-frame OOM returns `Err("out of memory")` before `exec`
/// frees anything.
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

/// `segfree` on a shared segment: the span is freed for every holder.
/// A span that partially cuts a promoted 2 MiB window demotes that window in
/// place first (if table-frame allocation fails, returns `Err("out of memory")`
/// and frees nothing); a span covering a whole 2 MiB window frees the block
/// directly without demoting.
pub(crate) fn free_span(id: SharedId, base: usize, start: usize, end: usize) -> Result<usize, &'static str> {
    let Some(segment) = segment(id) else { return Err("segfree: segment gone") };
    let (from, to) = (start - base, end - base);
    // Demote any promoted 2 MiB block that `[from, to)` partially cuts BEFORE
    // mutating or freeing anything in the span.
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
    // Clear fault counts for windows touched by the freed span.
    {
        let node = LockNode::new();
        let mut promo = segment.promo.lock(&node);
        promo.fault_counts.retain(|&w, _| w + PAGE_SIZE_2M <= from || w >= to);
    }
    // The map's records in the span — a walk of the pages that exist, so
    // a terabyte freed with ten pages in it costs ten.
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
                free_phys_block(frame);
            } else {
                free_phys_page(frame);
            }
        }
    }
    // Phase 1, the evictor's: every holder's leaf cleared and record
    // dropped under the table's lock.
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
            if let Some(leaf) = pml4_leaf_slot(proc.pml4_pa, va) {
                if is_block {
                    pte_swap_zero_block(leaf);
                } else {
                    pte_swap_zero(leaf);
                }
                invlpg(va);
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
    use crate::proc::{ProcGuard, ProcState, frames_outstanding, free_dead_slot, new_user_proc};
    use port::attach::{Class, MAX_ATTACHED, attach as attach_segment};
    use port::mem::VirtRange;

    const P: usize = PAGE_SIZE_4K;
    const BASE: usize = 0x3000_0000;

    /// A process in the table, holding a shared segment of `pages` pages at
    /// `BASE` with its handle on its list — as a fork's child does.
    fn holder(name: &str, id: SharedId, pages: usize) -> ProcGuard {
        let mut proc = new_user_proc(name).expect("construction succeeds");
        let empty = VirtRange::with_end(0x1000_0000, 0x1000_0000);
        let mut segments = crate::proc::aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0x40_0000, 0x40_1000),
            VirtRange::with_end(0x40_1000, 0x40_2000),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            empty.clone(),
        );
        assert!(segments.attached.len() < MAX_ATTACHED);
        let mut segment =
            attach_segment(&segments.image_ranges(), &[], Class::Shared, 0, BASE, pages * P, usize::MAX)
                .expect("the segment attaches");
        segment.segment = Some(id);
        segments.attached.push(segment);
        proc.segments = Some(segments);
        proc
    }

    /// A holder's exit: its mappings, its root table, its stack and its
    /// slot go back — the sweep's last step.
    fn retire(proc: ProcGuard) {
        let pid = proc.pid;
        let mut proc = proc;
        proc.free_user_mappings();
        proc.state = ProcState::Moribund;
        let entry = proc.take_reap_record();
        free_phys_page(entry.pml4_pa);
        if entry.kstack_pa != 0 {
            crate::kstack::free(entry.kstack_pa);
        }
        free_dead_slot(entry.slot, pid);
    }

    /// A process with its segments and no attached one, as a syscall's
    /// `proc`: reached with no lock held.
    fn unlisted(name: &str) -> ProcGuard {
        let mut proc = new_user_proc(name).expect("construction succeeds");
        let empty = VirtRange::with_end(0x1000_0000, 0x1000_0000);
        proc.segments = Some(crate::proc::aout_shaped(
            // text, data, bss, the stack window, the Tos.
            VirtRange::with_end(0x20_0000, 0x20_1000),
            VirtRange::with_end(0x40_0000, 0x40_1000),
            VirtRange::with_end(0x40_1000, 0x40_2000),
            VirtRange::with_end(0x7fff_f000_0000, 0x7fff_f010_0000),
            empty.clone(),
        ));
        proc
    }

    /// `segattach`'s push and `segdetach`'s removal change the list under
    /// `PROC_TABLE`, which every reader on another CPU holds: the pager
    /// finds a holder's base through this list in Pass A and in each of
    /// its commits, and a holder it misses there keeps a leaf to a frame
    /// the commit frees.
    #[test]
    fn an_attached_list_changes_under_proc_table() {
        let mut proc = unlisted("attached-list");
        let first = AttachedSeg {
            base: BASE,
            top: BASE + P,
            shared: false,
            ronly: false,
            cexec: false,
            segment: None,
        };
        let second = AttachedSeg { base: BASE + P, top: BASE + 2 * P, ..first };
        push_attached(&mut proc, first);
        assert_eq!(attached_change_under_table(), Some(true), "the first segment's push");
        push_attached(&mut proc, second);
        assert_eq!(attached_change_under_table(), Some(true), "the second segment's push");
        assert_eq!(remove_attached(&mut proc, 0), first);
        assert_eq!(attached_change_under_table(), Some(true), "the removal");
        assert_eq!(proc.segments.as_ref().unwrap().attached, vec![second]);
        retire(proc);
    }

    fn sharers(frame: u64) -> Option<usize> {
        let node = LockNode::new();
        SHARED_PAGES.lock(&node).sharers(frame)
    }

    /// The leaf at `va`, as the table has it: 0 once cleared.
    fn leaf(proc: &Proc, va: usize) -> Option<u64> {
        pml4_leaf_slot(proc.pml4_pa, va).map(|slot| {
            // SAFETY: the slot is a leaf of this proc's table, named by the
            // walk of its own address; the read is 8 bytes inside it.
            unsafe { slot.read() }
        })
    }

    fn touch(proc: &mut Proc, id: SharedId, offset: usize) {
        first_touch(proc, BASE + offset, SegKind::Attached, id, offset).expect("the touch");
    }

    /// Two holders find one frame at a page, whichever touched it first,
    /// and the second touch takes a frame for its tables only.
    #[test]
    fn two_holders_find_one_frame_at_a_page() {
        let before = frames_outstanding();
        let id = attach().expect("a slot");
        let mut a = holder("sharea", id, 4);
        let mut b = holder("shareb", id, 4);
        touch(&mut a, id, 0);
        let frame = a.mapping_log.get(BASE).expect("recorded").phys as u64;
        assert!(leaf(&a, BASE).is_some_and(|pte| pte != 0), "a's leaf is in");
        assert_eq!(sharers(frame), Some(2), "the segment's reference and a's mapping's");
        let (frames, tables) = (frames_outstanding(), b.mapping_tables.len());
        touch(&mut b, id, 0);
        assert_eq!(b.mapping_log.get(BASE).map(|record| record.phys as u64), Some(frame), "b finds a's frame");
        // b's first record builds its log's table as well: two frames.
        assert_eq!(
            frames_outstanding() - frames,
            b.mapping_tables.len() - tables + 2,
            "no page frame for b's touch: its leaf's tables and its log's first table only"
        );
        assert_eq!(sharers(frame), Some(3));
        // a's exit gives its mapping's reference; the segment stands for b.
        retire(a);
        assert_eq!(sharers(frame), Some(2));
        release(id);
        assert!(segment(id).is_some(), "b still holds the segment");
        // The last holder's exit: the segment goes, and every frame with it.
        retire(b);
        release(id);
        assert!(segment(id).is_none(), "released");
        assert_eq!(sharers(frame), None, "the page's frame is nobody's");
        assert_eq!(frames_outstanding(), before, "the pages, the map and the holders' own frames are all back");
    }

    /// `segfree` frees the span for every holder: each one's leaf and record
    /// go, the frames follow the last reference, and the pages outside the
    /// span stay.
    #[test]
    fn segfree_frees_the_span_for_every_holder() {
        let before = frames_outstanding();
        let id = attach().expect("a slot");
        let mut a = holder("freea", id, 4);
        let mut b = holder("freeb", id, 4);
        for proc in [&mut a, &mut b] {
            touch(proc, id, 0);
            touch(proc, id, P);
        }
        let gone = a.mapping_log.get(BASE).expect("recorded").phys as u64;
        let kept = a.mapping_log.get(BASE + P).expect("recorded").phys as u64;
        let out = frames_outstanding();
        assert_eq!(free_span(id, BASE, BASE, BASE + P).expect("the free"), 2, "both holders' mappings went");
        for proc in [&a, &b] {
            assert!(proc.mapping_log.get(BASE).is_none(), "the record is out");
            assert_eq!(leaf(proc, BASE), Some(0), "the leaf is cleared");
            assert_eq!(proc.mapping_log.get(BASE + P).map(|record| record.phys as u64), Some(kept), "the page outside the span stays");
        }
        assert_eq!(sharers(gone), None, "the freed page's frame is nobody's");
        assert_eq!(sharers(kept), Some(3), "the other page's count is as it was");
        assert_eq!(frames_outstanding(), out - 1, "the freed page's frame went back and nothing else did");
        // The freed page is a fresh zero page at its next touch, for both
        // (the allocator may hand the same frame back: what is fresh is
        // the page's content).
        // SAFETY: the test seam's alias of a frame the test holds.
        unsafe { crate::proc::phys_ptr_mut(gone).cast::<u64>().write(0xfeed_face) };
        touch(&mut a, id, 0);
        let fresh = a.mapping_log.get(BASE).expect("recorded again").phys as u64;
        // SAFETY: as above.
        let read = unsafe { crate::proc::phys_ptr_mut(fresh).cast::<u64>().read() };
        assert_eq!(read, 0, "a fresh zero page");
        touch(&mut b, id, 0);
        assert_eq!(b.mapping_log.get(BASE).map(|record| record.phys as u64), Some(fresh));
        retire(a);
        retire(b);
        release(id);
        assert_eq!(frames_outstanding(), before);
    }

    /// A `segfree` that passes under a first touch: the re-check finds the
    /// record gone, the mapping is undone with its reference, and the page
    /// is touched again — a fresh frame, which the map names.
    #[test]
    fn a_free_passing_under_a_touch_undoes_the_mapping_and_the_touch_starts_again() {
        let before = frames_outstanding();
        let id = attach().expect("a slot");
        let mut a = holder("again", id, 2);
        A_FREE_PASSES_UNDER.with(|armed| armed.set(true));
        touch(&mut a, id, 0);
        let record = a.mapping_log.get(BASE).expect("the touch ends in a mapping");
        let frame = record.phys as u64;
        assert_eq!(segment(id).expect("still held").pages.get(0).map(|found| found.frame), Some(frame), "the map names the frame the proc maps");
        assert_eq!(sharers(frame), Some(2));
        assert!(leaf(&a, BASE).is_some_and(|pte| pte != 0));
        retire(a);
        release(id);
        assert_eq!(frames_outstanding(), before);
    }

    /// A handle whose segment is gone names nothing: the touch refuses
    /// rather than map another's pages, and the release is nothing.
    #[test]
    fn a_stale_handle_names_nothing() {
        let id = attach().expect("a slot");
        let mut a = holder("gone", id, 1);
        touch(&mut a, id, 0);
        retire(a);
        release(id);
        assert!(segment(id).is_none());
        let mut c = holder("stale", id, 1);
        assert_eq!(first_touch(&mut c, BASE, SegKind::Attached, id, 0), Err("fault: segment gone"));
        assert!(c.mapping_log.get(BASE).is_none());
        release(id);
        retire(c);
    }

    /// Exercise promotion and failure handling:
    /// - 63 faults promote nothing; the 64th promotes the 2 MiB window;
    /// - every holder's leaf becomes the 2 MiB block and reads back its old bytes;
    /// - the 63 old 4 KiB frames go to the epoch quarantine, not directly to the pools;
    /// - a new holder after fork installs ONE 2 MiB leaf on first touch.
    #[test]
    fn promotion_at_64th_fault_updates_all_holders_quarantines_old_frames_and_new_holder_maps_one_leaf() {
        crate::swap_arch::drain_test_quarantine();
        let before_frames = frames_outstanding();
        let before_blocks = crate::proc::blocks_outstanding();
        let id = attach().expect("a slot");
        let mut a = holder("promoa", id, 512);
        let mut b = holder("promob", id, 512);

        // 63 distinct page touches by `a` (write a unique marker into each),
        // and `b` maps pages 0 and 10 so both holders have 4 KiB leaves.
        for i in 0..63usize {
            touch(&mut a, id, i * P);
            let pa = a.mapping_log.get(BASE + i * P).expect("4k mapped").phys as u64;
            // SAFETY: mock host frame allocated by proc seam.
            unsafe { crate::proc::phys_ptr_mut(pa).cast::<u64>().write(0xA000_0000_0000_0000 | i as u64) };
        }
        touch(&mut b, id, 0);
        touch(&mut b, id, 10 * P);

        // After 63 faults: NOT promoted.
        assert!(!segment(id).unwrap().pages.get(0).unwrap().is_block);
        assert_eq!(leaf(&a, BASE).unwrap() & crate::proc::PTE_PS, 0);
        assert_eq!(crate::proc::blocks_outstanding(), before_blocks);

        // 64th fault promotes the window!
        touch(&mut a, id, 63 * P);

        let seg = segment(id).unwrap();
        let blk_rec = seg.pages.get(0).expect("block record at window base");
        assert!(blk_rec.is_block, "promoted to a 2 MiB block record");
        assert!(seg.pages.get(P).is_none(), "old 4 KiB records removed");
        let block_pa = blk_rec.frame;
        assert_eq!(crate::proc::blocks_outstanding(), before_blocks + 1);

        // Both holders `a` and `b` now map the single 2 MiB block leaf.
        for proc in [&a, &b] {
            let pte = leaf(proc, BASE + 10 * P).expect("2m leaf");
            assert_ne!(pte & crate::proc::PTE_PS, 0, "holder leaf is 2 MiB");
            assert_eq!(pte & crate::proc::PTE_2M_ADDR_MASK, block_pa);
            let rec = crate::maplog::lookup_mapping(&proc.mapping_log, BASE + 10 * P).expect("2m mapping");
            assert_eq!(rec.size, port::mem::PAGE_SIZE_2M);
            assert_eq!(rec.phys as u64, block_pa);
        }
        assert_eq!(sharers(block_pa), Some(3), "segment + a + b");

        // Every pre-promotion byte reads back intact from the block; page 63 is zero.
        for i in 0..63usize {
            // SAFETY: host mock 2 MiB block allocation.
            let val = unsafe { crate::proc::phys_ptr_mut(block_pa + (i * P) as u64).cast::<u64>().read() };
            assert_eq!(val, 0xA000_0000_0000_0000 | i as u64, "page {i} preserved");
        }
        let val63 = unsafe { crate::proc::phys_ptr_mut(block_pa + (63 * P) as u64).cast::<u64>().read() };
        assert_eq!(val63, 0, "newly touched page 63 starts zero");

        // Old 4 KiB frames went to the epoch quarantine, NOT directly freed.
        assert!(
            crate::swap_arch::test_quarantine_len() >= 63,
            "at least 63 old frames quarantined (got {})",
            crate::swap_arch::test_quarantine_len()
        );

        // A new holder (post-fork) touching an interior page installs ONE 2 MiB leaf.
        let mut c = holder("promoc", id, 512);
        touch(&mut c, id, 400 * P);
        assert_eq!(c.mapping_log.len(), 1, "new holder installs one record for the window");
        let c_pte = leaf(&c, BASE + 400 * P).expect("c's 2m leaf");
        assert_ne!(c_pte & crate::proc::PTE_PS, 0);
        assert_eq!(c_pte & crate::proc::PTE_2M_ADDR_MASK, block_pa);
        assert_eq!(sharers(block_pa), Some(4), "segment + a + b + c");

        retire(a);
        retire(b);
        retire(c);
        release(id);
        crate::swap_arch::drain_test_quarantine();
        assert_eq!(crate::proc::blocks_outstanding(), before_blocks);
        assert_eq!(frames_outstanding(), before_frames);
    }

    /// The look-then-use gap, at promotion: the 64th fault's take of the
    /// window finds a pin on one of the old 4 KiB frames, taken after its
    /// first look at the counts.  The window is not promoted: every holder's
    /// 4 KiB leaf stands, present and unmarked, the records stay and no
    /// block is held; the fault gets its 4 KiB page.  The pin gone, the
    /// 128th fault promotes.
    #[test]
    fn a_pinned_old_page_defers_the_promotion() {
        crate::swap_arch::drain_test_quarantine();
        let before_frames = frames_outstanding();
        let before_blocks = crate::proc::blocks_outstanding();
        let id = attach().expect("a slot");
        let mut a = holder("promopin", id, 512);
        let mut b = holder("promopin2", id, 512);
        for i in 0..63usize {
            touch(&mut a, id, i * P);
        }
        touch(&mut b, id, 10 * P);
        let old = a.mapping_log.get(BASE + 10 * P).expect("page 10").phys as u64;
        assert_eq!(b.mapping_log.get(BASE + 10 * P).expect("b's page 10").phys as u64, old);
        {
            let _hook = crate::swap_arch::TakeHook::new(move |taken| {
                if taken == old {
                    crate::pagealloc::test_pin(taken);
                }
            });
            touch(&mut a, id, 63 * P);
        }
        crate::pagealloc::test_unpin(old);
        assert!(!segment(id).unwrap().pages.get(0).unwrap().is_block, "not promoted under the pin");
        assert_eq!(crate::proc::blocks_outstanding(), before_blocks, "no block is held");
        for (proc, off) in [(&a, 10 * P), (&b, 10 * P), (&a, 63 * P)] {
            let entry = leaf(proc, BASE + off).expect("the 4 KiB leaf stands");
            assert_eq!(entry & crate::proc::PTE_P, crate::proc::PTE_P, "present");
            assert_eq!(entry & crate::proc::PTE_PS, 0, "still a 4 KiB leaf");
            assert_eq!(entry & crate::proc::PTE_RETIRING, 0, "not left marked");
            let rec = proc.mapping_log.get(BASE + off).expect("the record stands");
            assert_eq!(entry & crate::proc::PTE_PA_MASK, rec.phys as u64, "mapping its page");
        }

        // The pin gone: the 128th fault promotes the window.
        for i in 64..128usize {
            touch(&mut a, id, i * P);
        }
        let blk_rec = segment(id).unwrap().pages.get(0).expect("the block record");
        assert!(blk_rec.is_block, "promoted once the pin is gone");
        for proc in [&a, &b] {
            let pte = leaf(proc, BASE + 10 * P).expect("the 2 MiB leaf");
            assert_ne!(pte & crate::proc::PTE_PS, 0);
            assert_eq!(pte & crate::proc::PTE_2M_ADDR_MASK, blk_rec.frame);
        }
        assert_eq!(crate::proc::blocks_outstanding(), before_blocks + 1);

        retire(a);
        retire(b);
        release(id);
        crate::swap_arch::drain_test_quarantine();
        assert_eq!(crate::proc::blocks_outstanding(), before_blocks);
        assert_eq!(frames_outstanding(), before_frames);
    }

    /// No block free at the 64th fault falls back to
    /// 4 KiB and retries at the 128th fault, promoting when a block is free.
    #[test]
    fn no_block_at_64th_retries_and_promotes_at_128th() {
        crate::swap_arch::drain_test_quarantine();
        let before_frames = frames_outstanding();
        let before_blocks = crate::proc::blocks_outstanding();
        let id = attach().expect("a slot");
        let mut a = holder("retry128", id, 512);

        // Starve block allocations across the 64th fault.
        crate::proc::set_mock_block_limit(Some(before_blocks));
        for i in 0..127usize {
            touch(&mut a, id, i * P);
            let pa = a.mapping_log.get(BASE + i * P).expect("4k mapped").phys as u64;
            unsafe { crate::proc::phys_ptr_mut(pa).cast::<u64>().write(0xB000_0000 | i as u64) };
        }
        assert!(!segment(id).unwrap().pages.get(0).unwrap().is_block, "still 4 KiB through fault 127");
        assert_eq!(crate::proc::blocks_outstanding(), before_blocks);

        // Make a block available and trigger the 128th fault.
        crate::proc::set_mock_block_limit(None);
        touch(&mut a, id, 127 * P);
        let blk = segment(id).unwrap().pages.get(0).expect("promoted at 128th");
        assert!(blk.is_block, "promoted at 128th fault");
        for i in 0..127usize {
            let val = unsafe { crate::proc::phys_ptr_mut(blk.frame + (i * P) as u64).cast::<u64>().read() };
            assert_eq!(val, 0xB000_0000 | i as u64, "page {i} preserved");
        }

        retire(a);
        release(id);
        crate::swap_arch::drain_test_quarantine();
        assert_eq!(crate::proc::blocks_outstanding(), before_blocks);
        assert_eq!(frames_outstanding(), before_frames);
    }

    /// If another window holds the promotion pin, retries must eventually sleep
    /// instead of spinning indefinitely with IRQs masked.
    #[test]
    fn a_pinned_segment_is_waited_out_asleep() {
        crate::swap_arch::drain_test_quarantine();
        let before_frames = frames_outstanding();
        let id = attach().expect("a slot");
        let mut a = holder("pinned", id, 1024);
        touch(&mut a, id, 0);
        let seg = segment(id).unwrap();
        // The pager's pin, as `demote_incompressible_block` holds it across
        // its epoch wait; the first window's mark is not this page's.
        seg.promo_in_flight.store(1, core::sync::atomic::Ordering::SeqCst);
        let offset = 512 * P + 3 * P;
        let _ = AGAIN_SEEN.with(|seen| seen.replace((0, 0)));
        AGAIN_HOOK.with(|hook| {
            hook.set(Some(Box::new(move |retries, sleeps| {
                // The demotion ends after a hundred retries.
                if retries + sleeps == 100 {
                    seg.promo_in_flight.store(0, core::sync::atomic::Ordering::SeqCst);
                }
            })))
        });
        let touched = first_touch(&mut a, BASE + offset, SegKind::Attached, id, offset);
        AGAIN_HOOK.with(Cell::take);
        touched.expect("the touch maps once the pin drops");
        assert_eq!(
            AGAIN_SEEN.with(Cell::get),
            (AGAIN_SPINS, 100 - AGAIN_SPINS),
            "asleep from the next retry on"
        );
        assert!(a.mapping_log.get(BASE + offset).is_some(), "the page is mapped");

        retire(a);
        release(id);
        crate::swap_arch::drain_test_quarantine();
        assert_eq!(frames_outstanding(), before_frames);
    }

    /// The count behind that pin: [`AGAIN_SPINS`] retries spin, every later
    /// one is asleep, and a wait that blocked on a mark starts it again.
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

    /// A first touch under a promotion answers `Again`
    /// and succeeds after; a resident page's fault blocks and is woken when
    /// promotion completes.
    #[test]
    fn promoting_mark_returns_again_for_first_touch_and_blocks_wakes_resident_fault() {
        crate::swap_arch::drain_test_quarantine();
        let before_frames = frames_outstanding();
        let id = attach().expect("a slot");
        let mut a = holder("waita", id, 512);
        touch(&mut a, id, 0);

        // Arm the promoting mark on window 0.
        let seg = segment(id).unwrap();
        seg.begin_promoting_for_test(0);

        // First touch on an unmapped page in window 0 answers `Again`.
        assert_eq!(
            first_touch_step(&mut a, BASE + P, SegKind::Attached, id, P),
            Ok(TouchOutcome::Again)
        );
        // Resident page fault registers as a waiter (`wait_if_promoting` returns true).
        assert!(wait_if_promoting(&a, BASE));
        // Finishing promotion wakes the registered waiter.
        seg.finish_promoting_for_test(0);
        assert!(a.wake_pending.load(core::sync::atomic::Ordering::Acquire), "waiter woken");

        // Now the first touch succeeds.
        assert_eq!(
            first_touch_step(&mut a, BASE + P, SegKind::Attached, id, P),
            Ok(TouchOutcome::Mapped)
        );

        retire(a);
        release(id);
        crate::swap_arch::drain_test_quarantine();
        assert_eq!(frames_outstanding(), before_frames);
    }

    /// Demotion tests:
    /// 1. A one-page `segfree` in a promoted 2 MiB window demotes it in place
    ///    (on the same frames, without calling `free_block`), increments
    ///    `demotions`, frees only that 1 page, and the other 511 pages stay
    ///    mapped and read right;
    /// 2. A whole-window `segfree` does NOT demote and returns the block whole;
    /// 3. A cutting `partition_for_exec` demotes the cut window, while a
    ///    non-cutting partition does NOT demote;
    /// 4. A failed table-frame allocation during demotion returns
    ///    `"out of memory"` and frees nothing (the 2 MiB leaf and all 512
    ///    pages remain intact).
    #[test]
    fn demotion_by_partial_segfree_whole_segfree_exec_partition_and_oom_frees_nothing() {
        crate::swap_arch::drain_test_quarantine();
        let before_frames = frames_outstanding();
        let before_blocks = crate::proc::blocks_outstanding();
        let id = attach().expect("a slot");
        let mut a = holder("demoa", id, 1024); // 2 windows: [BASE, BASE+4 MiB)
        let mut b = holder("demob", id, 1024);

        // Promote window 0 and window 1, writing unique markers into pages 0..63
        // of window 0 and mapping both holders.
        for i in 0..64usize {
            touch(&mut a, id, i * P);
            if i < 63 {
                let pa = crate::maplog::lookup_mapping(&a.mapping_log, BASE + i * P).unwrap().phys as u64;
                unsafe { crate::proc::phys_ptr_mut(pa).cast::<u64>().write(0xD000_0000 | i as u64) };
            }
        }
        touch(&mut b, id, 0);
        for i in 0..64usize {
            touch(&mut a, id, PAGE_SIZE_2M + i * P);
        }
        assert_eq!(crate::proc::blocks_outstanding(), before_blocks + 2);
        let w0_pa = a.mapping_log.get(BASE).unwrap().phys as u64;
        let w1_pa = a.mapping_log.get(BASE + PAGE_SIZE_2M).unwrap().phys as u64;
        assert_eq!(a.mapping_log.get(BASE).unwrap().size, PAGE_SIZE_2M);
        assert_eq!(a.mapping_log.get(BASE + PAGE_SIZE_2M).unwrap().size, PAGE_SIZE_2M);

        // Pin 4: Failed table-frame allocation during partial segfree returns
        // "out of memory" and frees NOTHING (2 MiB leaf & record stay intact).
        let dem_before = port::palloc::block_event_stats().demotions;
        crate::proc::set_mock_page_limit(Some(frames_outstanding()));
        assert_eq!(
            free_span(id, BASE, BASE, BASE + P),
            Err("out of memory"),
            "OOM on demotion table frame fails cleanly"
        );
        crate::proc::set_mock_page_limit(None);
        assert_eq!(port::palloc::block_event_stats().demotions, dem_before);
        assert!(segment(id).unwrap().pages.get(0).unwrap().is_block, "still a 2 MiB block");
        assert_ne!(leaf(&a, BASE).unwrap() & crate::proc::PTE_PS, 0, "a's 2 MiB leaf untouched");
        assert_ne!(leaf(&b, BASE).unwrap() & crate::proc::PTE_PS, 0, "b's 2 MiB leaf untouched");

        // Pin 2: Whole-window segfree on window 1 does NOT demote and frees
        // the 2 MiB block whole.
        let dem_before_whole = port::palloc::block_event_stats().demotions;
        assert_eq!(free_span(id, BASE, BASE + PAGE_SIZE_2M, BASE + 2 * PAGE_SIZE_2M).unwrap(), 1);
        assert_eq!(
            port::palloc::block_event_stats().demotions,
            dem_before_whole,
            "whole-window segfree must not demote"
        );
        assert!(segment(id).unwrap().pages.get(PAGE_SIZE_2M).is_none());
        assert!(a.mapping_log.get(BASE + PAGE_SIZE_2M).is_none());
        assert_eq!(sharers(w1_pa), None);
        assert_eq!(crate::proc::blocks_outstanding(), before_blocks + 1, "w1 freed as a whole block");

        // Pin 1: One-page segfree on page 0 of window 0 demotes window 0 in
        // place (on the same frames!), frees only page 0, and leaves pages
        // 1..512 mapped and readable with their exact pre-demotion bytes.
        let dem_before_part = port::palloc::block_event_stats().demotions;
        let freed = free_span(id, BASE, BASE, BASE + P).unwrap();
        assert_eq!(freed, 2, "both holders' mappings for page 0 freed");
        assert_eq!(
            port::palloc::block_event_stats().demotions,
            dem_before_part + 1,
            "partial segfree increments demotions"
        );
        assert!(segment(id).unwrap().pages.get(0).is_none(), "page 0 freed from segment");
        for proc in [&a, &b] {
            assert!(proc.mapping_log.get(BASE).is_none(), "page 0 unmapped");
            assert_eq!(leaf(proc, BASE), Some(0));
            for i in 1..512usize {
                let va = BASE + i * P;
                let rec = proc.mapping_log.get(va).expect("4k record after demote");
                assert_eq!(rec.size, P);
                assert_eq!(rec.phys as u64, w0_pa + (i * P) as u64, "same underlying frame");
                let pte = leaf(proc, va).expect("4k leaf after demote");
                assert_eq!(pte & crate::proc::PTE_PS, 0, "no PTE_PS after demote");
                assert_eq!(pte & 0x000f_ffff_ffff_f000, w0_pa + (i * P) as u64);
            }
        }
        // Pre-demotion bytes in pages 1..63 read back intact on the same frames.
        for i in 1..63usize {
            let val = unsafe { crate::proc::phys_ptr(w0_pa + (i * P) as u64).cast::<u64>().read() };
            assert_eq!(val, 0xD000_0000 | i as u64, "page {i} intact after demotion");
        }

        // Pin 3: Re-promote window 1 and test `prepare_exec_partition`:
        // - non-cutting image range -> does NOT demote;
        // - cutting image range inside window 1 -> demotes window 1 in place!
        for i in 0..64usize {
            touch(&mut a, id, PAGE_SIZE_2M + i * P);
        }
        assert!(segment(id).unwrap().pages.get(PAGE_SIZE_2M).unwrap().is_block);
        let attached = a.segments.as_ref().unwrap().attached.clone();

        // Non-cutting image (disjoint at 0x20_0000..0x20_2000): no demotion!
        let non_cutting_image = [VirtRange::with_end(0x20_0000, 0x20_2000)];
        let dem_before_nc = port::palloc::block_event_stats().demotions;
        let (kept_nc, rel_nc) =
            prepare_exec_partition(&mut a, &attached, &non_cutting_image).expect("non-cutting exec");
        assert_eq!(kept_nc.len(), 1);
        assert!(rel_nc.is_empty());
        assert_eq!(port::palloc::block_event_stats().demotions, dem_before_nc);
        assert!(segment(id).unwrap().pages.get(PAGE_SIZE_2M).unwrap().is_block);

        // Cutting image (overlaps only first 8 KiB of window 1): demotes window 1!
        let cutting_image = [VirtRange::with_end(BASE + PAGE_SIZE_2M, BASE + PAGE_SIZE_2M + 2 * P)];
        let dem_before_cut = port::palloc::block_event_stats().demotions;
        let (kept_c, rel_c) =
            prepare_exec_partition(&mut a, &attached, &cutting_image).expect("cutting exec");
        assert!(kept_c.is_empty());
        assert_eq!(rel_c.len(), 1);
        assert_eq!(port::palloc::block_event_stats().demotions, dem_before_cut + 1);
        assert!(!segment(id).unwrap().pages.get(PAGE_SIZE_2M).unwrap().is_block);
        assert_eq!(a.mapping_log.get(BASE + PAGE_SIZE_2M).unwrap().size, P);

        retire(a);
        retire(b);
        release(id);
        crate::swap_arch::drain_test_quarantine();
        assert_eq!(crate::proc::blocks_outstanding(), before_blocks);
        assert_eq!(frames_outstanding(), before_frames);
    }
}
