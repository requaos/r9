//! proc_mig — the aarch64 `port::proc_mig::ProcMigHooks` backend
//! (ADR-008 Rev 2).
//!
//! Dirty state is the ARMv8 access permission: a user leaf with
//! `AP[2] == 0` is writable, one with `AP[2] == 1` (`AllRo`) is
//! read-only.  `SegKind::Data` image pages start `AllRo` and are
//! promoted to `AllRw` by the write fault; arming re-protects every
//! written data page, and a harvest reports `AP[2] == 0` leaves and
//! re-protects the clearable ones.  A page kind the fault path cannot
//! promote (`Bss`/`Stack`/`Tos`/`Attached`) is never write-protected:
//! it stays reported until the destination takes it whole — a
//! conservative read, never a killed mutator.  A 2 MiB block is left
//! alone for the same reason and reported as its 512 pages.
//!
//! Every harvest that changes a leaf completes `tlbi vmalle1is;
//! dsb ish; isb` on this CPU and a synchronous `port::smp` shootdown
//! across the other CPUs before returning.  Freeze/snapshot use the
//! per-proc `frozen` cell and the parked `TrapFrame` image, exactly as
//! the x86_64 sibling does.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use port::Result;
use port::attach::{AttachedSeg, round_down_page, round_up_page};
use port::image::{Image, ImageSeg};
use port::mcslock::{Lock, LockNode};
use port::mem::{PAGE_SIZE_2M, PAGE_SIZE_4K, PhysAddr, VirtRange};
use port::migration_wire::{
    DirtySegmentDesc, MigArch, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, PROC_SEC_RFNOLEGACY,
    SEG_FLAG_EXEC, SEG_FLAG_KNOWN_MASK, SEG_FLAG_READ, SEG_FLAG_SHARED, SEG_FLAG_WRITE,
    SnapFdPayload, SnapFdRecord, VolatilityClass, validate_dirty_segment_set,
};
use port::proc_mig::{
    AeadStageRecord, MigSegmentsLayout, NON_MIGRATABLE, NsMountEntry, ProcDirtyData,
    ProcMigHooks, ProcSnapData, ProcSnapThread, SNAP_NOT_FROZEN,
};

use crate::fpu::FpState;
use crate::proc::{MappingRecord, PROC_TABLE, Proc, ProcState, SegKind, Segments};
use crate::trap::UREG_SIZE;
use crate::vm::{
    Entry, PageSize, PhysPageAllocator, RootPageTable, RootPageTableType, VmTraitImpl,
};

/// A valid translation descriptor (`valid` + `page_or_table`): the two
/// low bits of an L2 block or L3 page.
const ENTRY_VALID: u64 = 0b11;
/// `AP[2]` (bit 7): 0 = read/write, 1 = read-only.
const ENTRY_AP_RO: u64 = 1 << 7;

/// The frozen markers in [`Proc::frozen`](crate::proc::Proc::frozen):
/// 0 none, 1 parked by freeze, 2 already blocked, 3 running (the
/// preemption release parks it).
pub const FROZEN_NONE: u8 = 0;
pub const FROZEN_PARKED: u8 = 1;
pub const FROZEN_IDLE: u8 = 2;
pub const FROZEN_REQUESTED: u8 = 3;

const FPU_BYTES: usize = core::mem::size_of::<FpState>();
const _: () = assert!(FPU_BYTES == 528, "aarch64 FpState is 32 x u128 + fpcr + fpsr");

/// The arch-side hooks registered once at boot.
pub struct Hooks;

/// Register the migration hooks once, from the exec prologue.
pub fn register() {
    port::proc_mig::set_hooks(&HOOKS);
    port::println!("proc_mig: hooks registered");
}

static HOOKS: Hooks = Hooks;

// ---------------------------------------------------------------------------
// PTE dirty harvesting
// ---------------------------------------------------------------------------

/// Run `f` on the live leaf for `va` in `proc`'s root table (active or
/// another process's — the walk swaps the recursive entry itself).
fn with_leaf<R>(proc: &Proc, va: usize, f: impl FnOnce(&mut Entry, PageSize) -> R) -> Option<R> {
    if proc.root_table.is_null() {
        return None;
    }
    // SAFETY: `root_table` names this proc's pagealloc'd root table (the
    // construction invariant); the caller holds `PROC_TABLE`, so no
    // exit/exec can free it, and `with_user_leaf_with_size_mut` restores
    // the recursive entry before returning.  Audited in UNSAFE-AUDIT.md.
    let root = unsafe { &mut *proc.root_table };
    root.with_user_leaf_with_size_mut(va, f)
}

trait DirtyLeaves {
    fn leaf(&self, va: usize) -> Option<(u64, usize)>;
    fn clear_dirty(&self, va: usize, size: usize) -> bool;
}

struct Aarch64Leaves<'a> {
    proc: &'a Proc,
}

impl DirtyLeaves for Aarch64Leaves<'_> {
    fn leaf(&self, va: usize) -> Option<(u64, usize)> {
        with_leaf(self.proc, va, |entry, size| {
            (entry.0, if size == PageSize::Page2M { PAGE_SIZE_2M } else { port::mem::PAGE_SIZE_4K })
        })
    }

    fn clear_dirty(&self, va: usize, size: usize) -> bool {
        if size == PAGE_SIZE_2M {
            // A block's interior writes cannot be promoted by the fault
            // path; never write-protect it (reported whole instead).
            return false;
        }
        with_leaf(self.proc, va, |entry, leaf_size| {
            if leaf_size != PageSize::Page4K
                || entry.0 & ENTRY_VALID != ENTRY_VALID
                || entry.0 & ENTRY_AP_RO != 0
            {
                return false;
            }
            *entry = Entry(entry.0 | ENTRY_AP_RO);
            true
        })
        .unwrap_or(false)
    }
}

struct Harvest {
    dirty: Vec<u64>,
    cleared: bool,
}

/// Walk `pages` (`vpage`, mapped size, safe-to-write-protect), report
/// every writable 4 KiB page, re-protect the clearable ones and run
/// `fence` after the last change, before returning.
fn harvest_and_fence<L: DirtyLeaves, F: FnOnce()>(
    leaves: &L,
    pages: &[(u64, usize, bool)],
    clear: bool,
    fence: F,
) -> Harvest {
    let mut dirty = Vec::new();
    let mut cleared = false;
    for &(vpage, _, clearable) in pages {
        let va = (vpage as usize) << 12;
        let Some((word, leaf_size)) = leaves.leaf(va) else { continue };
        if word & ENTRY_VALID != ENTRY_VALID || word & ENTRY_AP_RO != 0 {
            continue;
        }
        let first = if leaf_size == PAGE_SIZE_2M { vpage & !511 } else { vpage };
        let count = if leaf_size == PAGE_SIZE_2M { 512 } else { 1 };
        for i in 0..count {
            dirty.push(first + i);
        }
        if clear && clearable && leaves.clear_dirty(va, leaf_size) {
            cleared = true;
        }
    }
    if cleared {
        fence();
    }
    Harvest { dirty, cleared }
}

/// This CPU's full TLB invalidation, then the synchronous IPI barrier.
fn fence_pte_clears() {
    port::smp::local_tlb_flush(None);
    port::smp::request_shootdown(None);
}

fn writable_kind(kind: SegKind) -> bool {
    matches!(kind, SegKind::Data | SegKind::Bss | SegKind::Stack | SegKind::Tos | SegKind::Attached)
}

/// Every mapped writable page, with the one clear the fault path can
/// promote (`SegKind::Data`).  The caller holds `PROC_TABLE`.
fn mapped_pages(proc: &Proc) -> Vec<(u64, usize, bool)> {
    let mut pages = Vec::new();
    let blocks = proc.mapping_log.block_count();
    for block in 0..blocks {
        proc.mapping_log.for_each_in_block_held(block, |rec: MappingRecord| {
            if writable_kind(rec.kind) {
                pages.push(((rec.va >> 12) as u64, rec.size, rec.kind == SegKind::Data));
            }
        });
    }
    pages
}

// ---------------------------------------------------------------------------
// Segment descriptors and security flags
// ---------------------------------------------------------------------------

/// A private process implies `PRIVATE | NOSWAP`; both encoders refuse it
/// fail-closed.
pub fn proc_sec_flags(private: bool, no_legacy: bool) -> u32 {
    let mut flags = 0;
    if private {
        flags |= PROC_SEC_PRIVATE | PROC_SEC_NOSWAP;
    }
    if no_legacy {
        flags |= PROC_SEC_RFNOLEGACY;
    }
    flags
}

fn kind_flags(kind: SegKind) -> (u16, VolatilityClass) {
    match kind {
        SegKind::Text => (SEG_FLAG_READ | SEG_FLAG_EXEC, VolatilityClass::Immutable),
        SegKind::Rodata => (SEG_FLAG_READ, VolatilityClass::Immutable),
        SegKind::AttachedReadOnly => (SEG_FLAG_READ, VolatilityClass::Volatile),
        SegKind::Data | SegKind::Bss | SegKind::Stack | SegKind::Tos | SegKind::Attached => {
            (SEG_FLAG_READ | SEG_FLAG_WRITE, VolatilityClass::Volatile)
        }
    }
}

/// The sorted, non-overlapping segment table (the x86_64 sibling's
/// shape): image pages by their resolved kind, then heap/stack/Tos and
/// every attached segment.
pub fn build_segment_descs(segments: Option<&Segments>) -> Vec<DirtySegmentDesc> {
    let Some(segments) = segments else { return Vec::new() };
    let mut pages: BTreeMap<u64, (u16, VolatilityClass)> = BTreeMap::new();

    for range in segments.image.page_ranges() {
        let first = (round_down_page(range.start()) >> 12) as u64;
        let end = (round_up_page(range.end()) >> 12) as u64;
        for vpage in first..end {
            let va = (vpage as usize) << 12;
            let kind = segments.classify(va).unwrap_or(SegKind::Bss);
            pages.insert(vpage, kind_flags(kind));
        }
    }

    let mut add_range = |start: usize, end: usize, flags: u16| {
        if end <= start {
            return;
        }
        let first = (round_down_page(start) >> 12) as u64;
        let last = (round_up_page(end) >> 12) as u64;
        for vpage in first..last {
            pages.entry(vpage).or_insert((flags, VolatilityClass::Volatile));
        }
    };
    add_range(segments.heap.start(), segments.heap.end(), SEG_FLAG_READ | SEG_FLAG_WRITE);
    add_range(segments.stack.start(), segments.stack.end(), SEG_FLAG_READ | SEG_FLAG_WRITE);
    add_range(segments.tos.start(), segments.tos.end(), SEG_FLAG_READ | SEG_FLAG_WRITE);
    for seg in &segments.attached {
        let mut flags = SEG_FLAG_READ;
        if !seg.ronly {
            flags |= SEG_FLAG_WRITE;
        }
        if seg.shared {
            flags |= SEG_FLAG_SHARED;
        }
        add_range(seg.base, seg.top, flags);
    }

    let mut out: Vec<DirtySegmentDesc> = Vec::new();
    let mut run: Option<(u64, u64, u16, VolatilityClass)> = None;
    for (&vpage, &(flags, vol)) in &pages {
        match run {
            Some((base, count, f, v)) if f == flags && v == vol && base + count == vpage => {
                run = Some((base, count + 1, f, v));
            }
            Some((base, count, f, v)) => {
                out.push(desc(base, count, f, v));
                run = Some((vpage, 1, flags, vol));
            }
            None => run = Some((vpage, 1, flags, vol)),
        }
    }
    if let Some((base, count, flags, vol)) = run {
        out.push(desc(base, count, flags, vol));
    }
    out
}

fn desc(base: u64, count: u64, seg_flags: u16, volatility: VolatilityClass) -> DirtySegmentDesc {
    DirtySegmentDesc {
        base_page: base,
        page_count: count,
        seg_flags,
        volatility,
        backing_score: [0u8; 32],
    }
}

fn in_dirty_segment(segments: &[DirtySegmentDesc], vpage: u64) -> bool {
    segments.iter().any(|seg| {
        (seg.seg_flags & SEG_FLAG_WRITE) != 0
            && vpage >= seg.base_page
            && vpage - seg.base_page < seg.page_count
    })
}

// ---------------------------------------------------------------------------
// Migration staging helpers
// ---------------------------------------------------------------------------

const QUIESCE_SPIN_BUDGET: u64 = 10_000_000;

/// One sealed page staged for lazy materialization on the target.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct StagedAeadPage {
    pub pfn: u32,
    pub session_id: u32,
    pub key_gen: u32,
    pub seq_nonce: u64,
    pub pkt_page_idx: u16,
    pub round: u16,
}

impl StagedAeadPage {
    fn from_record(pfn: u32, rec: &AeadStageRecord) -> Self {
        Self {
            pfn,
            session_id: rec.session_id,
            key_gen: rec.key_gen,
            seq_nonce: rec.seq_nonce,
            pkt_page_idx: rec.pkt_page_idx,
            round: rec.round,
        }
    }
}

/// A migration container's sealed-page staging table, keyed by VPN.
pub struct MigAeadStageTable {
    pages: BTreeMap<u64, StagedAeadPage>,
}

impl MigAeadStageTable {
    pub fn new() -> Self {
        Self { pages: BTreeMap::new() }
    }

    pub fn insert(&mut self, vpage: u64, page: StagedAeadPage) -> Option<StagedAeadPage> {
        self.pages.insert(vpage, page)
    }

    pub fn get(&self, vpage: u64) -> Option<StagedAeadPage> {
        self.pages.get(&vpage).copied()
    }

    pub fn remove(&mut self, vpage: u64) -> Option<StagedAeadPage> {
        self.pages.remove(&vpage)
    }

    pub fn drain_all(&mut self) -> Vec<StagedAeadPage> {
        core::mem::take(&mut self.pages).into_values().collect()
    }
}

impl Default for MigAeadStageTable {
    fn default() -> Self {
        Self::new()
    }
}

/// W^X leaf for a dirty segment's flags.
pub(crate) fn leaf_for_seg_flags(seg_flags: u16) -> core::result::Result<Entry, &'static str> {
    if (seg_flags & !SEG_FLAG_KNOWN_MASK) != 0 || (seg_flags & SEG_FLAG_READ) == 0 {
        return Err("proc_mig: invalid segment permissions");
    }
    if (seg_flags & SEG_FLAG_EXEC) != 0 && (seg_flags & SEG_FLAG_WRITE) != 0 {
        return Err("proc_mig: writable and executable segment");
    }
    if (seg_flags & SEG_FLAG_EXEC) != 0 {
        return Ok(Entry::ro_user_text());
    }
    if (seg_flags & SEG_FLAG_WRITE) != 0 {
        return Ok(Entry::rw_user_data());
    }
    Ok(Entry::ro_user_data())
}

/// Whether a segment page needs the ARMv8 I-cache maintenance sequence.
pub(crate) fn needs_icache_sync(seg_flags: u16) -> bool {
    (seg_flags & (SEG_FLAG_READ | SEG_FLAG_EXEC)) == (SEG_FLAG_READ | SEG_FLAG_EXEC)
        && (seg_flags & SEG_FLAG_WRITE) == 0
}

fn leaf_for_kind(kind: SegKind) -> Entry {
    match kind {
        SegKind::Text => Entry::ro_user_text(),
        SegKind::Rodata | SegKind::AttachedReadOnly => Entry::ro_user_data(),
        SegKind::Data
        | SegKind::Bss
        | SegKind::Stack
        | SegKind::Tos
        | SegKind::Attached => Entry::rw_user_data(),
    }
}

fn desc_for_vpage<'a>(descs: &'a [DirtySegmentDesc], vpage: u64) -> Option<&'a DirtySegmentDesc> {
    descs.iter().find(|d| vpage >= d.base_page && vpage - d.base_page < d.page_count)
}

/// The old frame a newer mapping overwrites, if it differs from the new one.
pub(crate) fn superseded_pa(old: Option<MappingRecord>, new_phys: usize) -> Option<u64> {
    old.filter(|rec| rec.phys != new_phys).map(|rec| rec.phys as u64)
}

fn subtract_range(start: u64, end: u64, cut: (u64, u64)) -> Vec<(u64, u64)> {
    if cut.1 <= start || cut.0 >= end {
        return vec![(start, end)];
    }
    let mut out = Vec::new();
    if cut.0 > start {
        out.push((start, cut.0.min(end)));
    }
    if cut.1 < end {
        out.push((cut.1.max(start), end));
    }
    out
}

fn page_span(bounds: (u64, u64)) -> Option<(u64, u64)> {
    if bounds.1 <= bounds.0 {
        return None;
    }
    let start = bounds.0.div_ceil(PAGE_SIZE_4K as u64);
    let end = round_up_page(bounds.1 as usize) as u64 >> 12;
    (end > start).then_some((start, end))
}

/// Build the runtime `Segments` map from a validated `R9SEGS01` layout.
pub(crate) fn segments_from_layout(layout: &MigSegmentsLayout) -> Result<Segments> {
    layout.validate()?;
    validate_dirty_segment_set(&layout.segments)
        .map_err(|_| "proc_mig: invalid dirty segment table")?;
    let ustacktop = crate::exec::USTACKTOP as u64;
    if layout.heap.0 > layout.heap.1
        || layout.stack.0 > layout.stack.1
        || layout.tos.0 > layout.tos.1
        || layout.heap.1 > ustacktop
        || layout.stack.1 > ustacktop
        || layout.tos.1 > ustacktop
        || layout.entry >= ustacktop
    {
        return Err("proc_mig: segments exceed USTACKTOP");
    }
    for d in &layout.segments {
        let end_page = d
            .base_page
            .checked_add(d.page_count)
            .ok_or("proc_mig: segments exceed USTACKTOP")?;
        let end_va = end_page.checked_mul(PAGE_SIZE_4K as u64).ok_or("proc_mig: segments exceed USTACKTOP")?;
        if end_va > ustacktop {
            return Err("proc_mig: segments exceed USTACKTOP");
        }
        leaf_for_seg_flags(d.seg_flags)?;
    }

    let cuts: Vec<(u64, u64)> =
        [page_span(layout.heap), page_span(layout.stack), page_span(layout.tos)]
            .into_iter()
            .flatten()
            .collect();
    let mut image_segs: Vec<ImageSeg> = Vec::new();
    let mut attached: Vec<AttachedSeg> = Vec::new();
    for d in &layout.segments {
        let desc_end = d
            .base_page
            .checked_add(d.page_count)
            .ok_or("proc_mig: segments exceed USTACKTOP")?;
        let mut pieces = vec![(d.base_page, desc_end)];
        for &cut in &cuts {
            let mut next = Vec::new();
            for (s, e) in pieces {
                next.extend(subtract_range(s, e, cut));
            }
            pieces = next;
        }
        let flags = d.seg_flags;
        let is_attached = (flags & SEG_FLAG_SHARED) != 0
            || ((flags & SEG_FLAG_READ) != 0
                && (flags & SEG_FLAG_WRITE) == 0
                && (flags & SEG_FLAG_EXEC) == 0
                && d.volatility == VolatilityClass::Volatile);
        for (s, e) in pieces {
            if e <= s {
                continue;
            }
            let base = (s << 12) as usize;
            let len = ((e - s) << 12) as usize;
            if is_attached {
                attached.push(AttachedSeg {
                    base,
                    top: base + len,
                    shared: (flags & SEG_FLAG_SHARED) != 0,
                    ronly: (flags & SEG_FLAG_WRITE) == 0,
                    cexec: false,
                    segment: None,
                });
            } else {
                let exec = (flags & SEG_FLAG_EXEC) != 0;
                let write = (flags & SEG_FLAG_WRITE) != 0 && !exec;
                image_segs.push(ImageSeg {
                    va: base,
                    mem_len: len,
                    file_off: 0,
                    file_len: if write { len } else { 0 },
                    exec,
                    write,
                });
            }
        }
    }
    let max_file = image_segs.iter().map(|s| s.file_len as u64).max().unwrap_or(0);
    if image_segs.is_empty() {
        return Err("proc_mig: layout has no image segments");
    }
    let image = Image::new(&image_segs, layout.entry as usize, max_file, crate::exec::USTACKTOP)?;
    Ok(Segments {
        image,
        heap: VirtRange::with_end(layout.heap.0 as usize, layout.heap.1 as usize),
        stack: VirtRange::with_end(layout.stack.0 as usize, layout.stack.1 as usize),
        tos: VirtRange::with_end(layout.tos.0 as usize, layout.tos.1 as usize),
        attached,
    })
}

// ---------------------------------------------------------------------------
// The hook implementation
// ---------------------------------------------------------------------------

impl ProcMigHooks for Hooks {
    fn set_dirty_tracking(&self, pid: u64, enabled: bool) -> Result<()> {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let Some(proc) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
            return Err("proc_mig: no such process");
        };
        if proc.state == ProcState::Moribund {
            return Err("proc_mig: no such process");
        }
        if proc.privatemem {
            return Err(NON_MIGRATABLE);
        }
        if proc.root_table.is_null() {
            return Err("proc_mig: process has no user address space");
        }
        let mut cleared = false;
        if enabled {
            let pages = mapped_pages(proc);
            let leaves = Aarch64Leaves { proc };
            for &(vpage, _, clearable) in &pages {
                if clearable && leaves.clear_dirty((vpage as usize) << 12, port::mem::PAGE_SIZE_4K)
                {
                    cleared = true;
                }
            }
            proc.dirty_tracking.store(true, Ordering::Release);
            proc.mm_epoch.fetch_add(1, Ordering::AcqRel);
        } else {
            // Every data page the arm protected is already read-only; the
            // write fault promotes it normally, so disarm only stops the
            // reporting (no PTE is left in a state the fault path cannot
            // resolve).
            proc.dirty_tracking.store(false, Ordering::Release);
        }
        drop(table);
        if cleared {
            fence_pte_clears();
        }
        Ok(())
    }

    fn freeze_group(&self, pid: u64) -> Result<()> {
        if pid == crate::proc::current_pid() {
            return Err("proc_mig: cannot freeze the calling process");
        }
        let node = LockNode::new();
        {
            let mut table = PROC_TABLE.lock(&node);
            let (family, state) = match table.procs.iter().flatten().find(|p| p.pid == pid) {
                Some(target) => (target.rfmem_family, target.state),
                None => return Err("proc_mig: no such process"),
            };
            if state == ProcState::Moribund {
                return Err("proc_mig: no such process");
            }
            let target = table
                .procs
                .iter()
                .flatten()
                .find(|p| p.pid == pid)
                .expect("target was just found");
            if target.is_kproc {
                return Err("proc_mig: kernel process cannot be frozen");
            }
            if target.privatemem {
                return Err(NON_MIGRATABLE);
            }
            if table.procs.iter().flatten().any(|p| {
                (p.pid == pid || (family.is_some() && p.rfmem_family == family))
                    && p.state != ProcState::Moribund
                    && (p.is_kproc || p.privatemem)
            }) {
                return Err(NON_MIGRATABLE);
            }
            for p in table.procs.iter_mut().flatten() {
                let member = p.pid == pid || (family.is_some() && p.rfmem_family == family);
                if !member || p.state == ProcState::Moribund {
                    continue;
                }
                match p.state {
                    ProcState::Running => p.frozen.store(FROZEN_REQUESTED, Ordering::Release),
                    ProcState::Ready => {
                        p.state = ProcState::Blocked;
                        p.frozen.store(FROZEN_PARKED, Ordering::Release);
                    }
                    ProcState::Blocked => {
                        p.frozen.store(FROZEN_IDLE, Ordering::Release);
                        if p.blocked_in_kernel && p.in_sleep {
                            let wake_pid = p.pid;
                            p.freeze_interrupt.store(true, Ordering::Release);
                            p.wake_pending.store(true, Ordering::Release);
                            p.state = ProcState::Ready;
                            crate::proc::enqueue_ready(wake_pid);
                        }
                    }
                    ProcState::Moribund => {}
                }
            }
        }
        kick_frozen_group(pid)?;
        wait_for_group_off_cpu(pid)
    }

    fn thaw_group(&self, pid: u64) -> Result<()> {
        do_thaw_group(pid)
    }

    fn harvest_dirty_mm(&self, pid: u64, clear: bool) -> Result<ProcDirtyData> {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let Some(proc) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
            return Err("proc_mig: no such process");
        };
        if proc.state == ProcState::Moribund {
            return Err("proc_mig: no such process");
        }
        if proc.privatemem {
            return Err(NON_MIGRATABLE);
        }
        if proc.root_table.is_null() {
            return Err("proc_mig: process has no user address space");
        }

        let segments = build_segment_descs(proc.segments.as_ref());
        let pages = mapped_pages(proc);
        let mut fence_pending = false;
        let leaves = Aarch64Leaves { proc };
        let harvest = harvest_and_fence(&leaves, &pages, clear, || fence_pending = true);
        let dirty_vpages =
            harvest.dirty.into_iter().filter(|&v| in_dirty_segment(&segments, v)).collect();
        let frozen = proc.frozen.load(Ordering::Acquire) != FROZEN_NONE;
        let generation = proc.dirty_generation.fetch_add(1, Ordering::AcqRel) + 1;
        let mm_epoch = proc.mm_epoch.load(Ordering::Acquire);
        let sec_flags = proc_sec_flags(proc.privatemem, proc.no_legacy);
        drop(table);

        if fence_pending {
            fence_pte_clears();
        }
        Ok(ProcDirtyData {
            arch: MigArch::Aarch64,
            frozen,
            cleared: clear && harvest.cleared,
            generation,
            mm_epoch,
            proc_sec_flags: sec_flags,
            segments,
            dirty_vpages,
        })
    }

    fn capture_proc_snap(&self, pid: u64) -> Result<ProcSnapData> {
        let (threads, sec_flags, frozen, fd_group, pgrp) = {
            let node = LockNode::new();
            let table = PROC_TABLE.lock(&node);
            let (sec_flags, family) = match table.procs.iter().flatten().find(|p| p.pid == pid) {
                Some(proc) => {
                    if proc.state == ProcState::Moribund {
                        return Err("proc_mig: no such process");
                    }
                    if proc.privatemem {
                        return Err(NON_MIGRATABLE);
                    }
                    if proc.is_kproc {
                        return Err("proc_mig: kernel process has no snapshot");
                    }
                    if proc.frozen.load(Ordering::Acquire) == FROZEN_NONE {
                        return Err(SNAP_NOT_FROZEN);
                    }
                    (proc_sec_flags(proc.privatemem, proc.no_legacy), proc.rfmem_family)
                }
                None => return Err("proc_mig: no such process"),
            };
            let mut members: Vec<&Proc> = table
                .procs
                .iter()
                .flatten()
                .filter(|p| {
                    (p.pid == pid || (family.is_some() && p.rfmem_family == family))
                        && p.state != ProcState::Moribund
                })
                .collect();
            members.sort_unstable_by_key(|p| p.pid);
            let identity = port::principal::for_snapshot(pid)?;
            for p in &members {
                if p.frozen.load(Ordering::Acquire) == FROZEN_NONE {
                    return Err(SNAP_NOT_FROZEN);
                }
                port::principal::check_member(identity, p.pid, &p.user)?;
            }
            let threads = capture_threads(&members);
            let Some(proc) = table.procs.iter().flatten().find(|p| p.pid == pid) else {
                return Err("proc_mig: no such process");
            };
            (
                threads,
                sec_flags,
                proc.frozen.load(Ordering::Acquire) != FROZEN_NONE,
                proc.fd_group.clone(),
                proc.pgrp.clone(),
            )
        };

        let mut fds = Vec::new();
        {
            let node = LockNode::new();
            let guard = fd_group.lock(&node);
            for (fd, mode) in guard.list_open() {
                let Some(chan) = guard.get(fd) else { continue };
                let Ok(fd) = u32::try_from(fd) else { continue };
                fds.push(SnapFdRecord {
                    fd,
                    open_mode: (mode & 0xff) as u8,
                    mount_slot: 0,
                    offset: chan.shared_offset(),
                    payload: SnapFdPayload::LocalSynthetic {
                        dev_letter: dev_letter(chan.dev),
                        sub_kind: chan.dev as u8,
                    },
                });
            }
        }

        let mut ns_mounts = Vec::new();
        {
            let node = LockNode::new();
            let guard = pgrp.lock(&node);
            for (slot, (spec, mount_point)) in guard.mount_snapshot().into_iter().enumerate() {
                let Ok(mount_slot) = u32::try_from(slot) else { break };
                ns_mounts.push(NsMountEntry { mount_slot, flags: 0, spec, mount_point });
            }
        }

        Ok(ProcSnapData {
            arch: MigArch::Aarch64,
            pid: u32::try_from(pid).map_err(|_| "proc_mig: pid out of range")?,
            sec_flags,
            frozen,
            threads,
            fds,
            ns_mounts,
            ext: None,
        })
    }

    fn read_mig_segments(&self, pid: u64) -> Result<MigSegmentsLayout> {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        let proc = table.procs.iter().flatten().find(|p| p.pid == pid).ok_or("proc_mig: no such process")?;
        if proc.state == ProcState::Moribund {
            return Err("proc_mig: no such process");
        }
        if proc.is_kproc {
            return Err("proc_mig: kernel process has no segments");
        }
        if proc.privatemem {
            return Err(NON_MIGRATABLE);
        }
        let segments = proc.segments.as_ref().ok_or("proc_mig: process has no segments")?;
        let layout = MigSegmentsLayout {
            segments: build_segment_descs(Some(segments)),
            heap: (segments.heap.start() as u64, segments.heap.end() as u64),
            stack: (segments.stack.start() as u64, segments.stack.end() as u64),
            tos: (segments.tos.start() as u64, segments.tos.end() as u64),
            entry: segments.image.entry() as u64,
        };
        layout.validate()?;
        Ok(layout)
    }

    fn read_proc_mem(&self, pid: u64, offset: u64, dst: &mut [u8]) -> Result<usize> {
        if offset % PAGE_SIZE_4K as u64 != 0 {
            return Err("proc_mig: mem offset must be 4096-aligned");
        }
        if dst.is_empty() || dst.len() % PAGE_SIZE_4K != 0 {
            return Err("proc_mig: mem buffer must be a non-zero 4096-multiple");
        }
        enum Src {
            Resident(u64),
            File(crate::proc::ByteSource, port::image::PageRead),
            Zero,
        }
        let pages = dst.len() / PAGE_SIZE_4K;
        for i in 0..pages {
            let va_u64 = offset
                .checked_add((i * PAGE_SIZE_4K) as u64)
                .ok_or("proc_mig: mem offset overflow")?;
            let va = usize::try_from(va_u64).map_err(|_| "proc_mig: mem offset out of range")?;
            if va >= crate::exec::USTACKTOP {
                return Err("proc_mig: address outside process segments");
            }
            let src = {
                let node = LockNode::new();
                let table = PROC_TABLE.lock(&node);
                let proc = table
                    .procs
                    .iter()
                    .flatten()
                    .find(|p| p.pid == pid)
                    .ok_or("proc_mig: no such process")?;
                if proc.state == ProcState::Moribund {
                    return Err("proc_mig: no such process");
                }
                if proc.is_kproc {
                    return Err("proc_mig: kernel process has no memory");
                }
                if proc.privatemem {
                    return Err(NON_MIGRATABLE);
                }
                let segments =
                    proc.segments.as_ref().ok_or("proc_mig: process has no segments")?;
                let kind = segments
                    .classify(va)
                    .ok_or("proc_mig: address outside process segments")?;
                let resident = with_leaf(proc, va, |entry, size| {
                    if entry.0 & ENTRY_VALID != ENTRY_VALID {
                        return None;
                    }
                    let base = entry.phys_addr().addr();
                    let inside =
                        if size == PageSize::Page2M { (va & (PAGE_SIZE_2M - 1)) as u64 } else { 0 };
                    Some(base + inside)
                })
                .flatten();
                if let Some(pa) = resident {
                    Src::Resident(pa)
                } else if matches!(kind, SegKind::Text | SegKind::Rodata | SegKind::Data) {
                    match proc.text_source.as_ref() {
                        Some(source) => {
                            let read = segments
                                .image
                                .page(va)
                                .map(|p| p.read)
                                .unwrap_or(port::image::PageRead::ZERO);
                            Src::File(source.clone(), read)
                        }
                        None => Src::Zero,
                    }
                } else {
                    Src::Zero
                }
            };
            let page = &mut dst[i * PAGE_SIZE_4K..(i + 1) * PAGE_SIZE_4K];
            match src {
                Src::Resident(pa) => {
                    let alias = crate::fault::map_kernel_alias(PhysAddr::new(pa))
                        .map_err(|_| "proc_mig: kernel alias map failed")?;
                    // SAFETY: `alias` maps the resident 4 KiB frame at the
                    // kernel physical alias read/write; the source slice is
                    // exactly one page and the destination page is disjoint.
                    let bytes = unsafe { core::slice::from_raw_parts(alias, PAGE_SIZE_4K) };
                    page.copy_from_slice(bytes);
                }
                Src::File(source, read) => {
                    page.fill(0);
                    if read.len > 0 {
                        let end = read
                            .into
                            .checked_add(read.len)
                            .filter(|&e| e <= PAGE_SIZE_4K)
                            .ok_or("proc_mig: invalid image page read")?;
                        let n = source
                            .read_at(read.file_off, &mut page[read.into..end])
                            .map_err(|_| "proc_mig: byte-source read_at failed")?;
                        if n < read.len {
                            page[read.into + n..end].fill(0);
                        }
                    }
                }
                Src::Zero => page.fill(0),
            }
        }
        Ok(dst.len())
    }

    fn create_mig_container(&self) -> Result<u64> {
        crate::proc::new_mig_container()
    }

    fn install_mig_segments(&self, pid: u64, layout: &MigSegmentsLayout) -> Result<()> {
        let segments = segments_from_layout(layout)?;
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let proc = table
            .procs
            .iter_mut()
            .flatten()
            .find(|p| p.pid == pid)
            .ok_or("proc_mig: no such process")?;
        if proc.state == ProcState::Moribund {
            return Err("proc_mig: no such process");
        }
        if !proc.is_mig_container {
            return Err("proc_mig: not a migration container");
        }
        if proc.frozen.load(Ordering::Acquire) == FROZEN_NONE {
            return Err(SNAP_NOT_FROZEN);
        }
        if !proc.mapping_log.is_empty() {
            return Err("proc_mig: container already has mappings");
        }
        proc.segments = Some(segments);
        proc.mig_segments = Some(layout.segments.clone());
        proc.text_source = None;
        Ok(())
    }

    fn write_proc_mem(&self, pid: u64, offset: u64, src: &[u8]) -> Result<usize> {
        if offset % PAGE_SIZE_4K as u64 != 0 {
            return Err("proc_mig: mem offset must be 4096-aligned");
        }
        if src.is_empty() || src.len() % PAGE_SIZE_4K != 0 {
            return Err("proc_mig: mem buffer must be a non-zero 4096-multiple");
        }
        let pages = src.len() / PAGE_SIZE_4K;
        let root_table: *mut RootPageTable;
        let proc_ptr: *mut Proc;
        let mut plans = Vec::with_capacity(pages);
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let proc = table
                .procs
                .iter_mut()
                .flatten()
                .find(|p| p.pid == pid)
                .ok_or("proc_mig: no such process")?;
            if proc.state == ProcState::Moribund {
                return Err("proc_mig: no such process");
            }
            if !proc.is_mig_container {
                return Err("proc_mig: not a migration container");
            }
            if proc.frozen.load(Ordering::Acquire) == FROZEN_NONE {
                return Err(SNAP_NOT_FROZEN);
            }
            if proc.root_table.is_null() {
                return Err("proc_mig: container has no address space");
            }
            {
                let segments =
                    proc.segments.as_ref().ok_or("proc_mig: container has no segments")?;
                let descs = proc
                    .mig_segments
                    .as_deref()
                    .ok_or("proc_mig: container has no segment table")?;
                for i in 0..pages {
                    let va_u64 = offset
                        .checked_add((i * PAGE_SIZE_4K) as u64)
                        .ok_or("proc_mig: mem offset overflow")?;
                    let va =
                        usize::try_from(va_u64).map_err(|_| "proc_mig: mem offset out of range")?;
                    if va >= crate::exec::USTACKTOP {
                        return Err("proc_mig: address outside process segments");
                    }
                    let desc = desc_for_vpage(descs, (va >> 12) as u64)
                        .ok_or("proc_mig: address outside process segments")?;
                    let kind = segments
                        .classify(va)
                        .ok_or("proc_mig: address outside process segments")?;
                    let _ = leaf_for_seg_flags(desc.seg_flags)?;
                    plans.push((va, desc.seg_flags, kind));
                }
            }
            root_table = proc.root_table;
            proc_ptr = proc as *mut Proc;
        }
        let mut sync_icache = false;
        for (i, (va, flags, kind)) in plans.into_iter().enumerate() {
            let entry = leaf_for_seg_flags(flags)?;
            let pa = crate::pagealloc::allocate_physpage()
                .map_err(|_| "proc_mig: frame allocation failed")?;
            let pa_addr = pa.addr();
            let alias = match crate::fault::map_kernel_alias(pa) {
                Ok(ptr) => ptr,
                Err(reason) => {
                    let _ = crate::pagealloc::deallocate_physpage(pa);
                    return Err(reason);
                }
            };
            // SAFETY: `alias` is the freshly mapped KZERO+PA r/w alias of the
            // exclusively owned frame; the copy is exactly one 4 KiB page.
            unsafe {
                core::slice::from_raw_parts_mut(alias, PAGE_SIZE_4K)
                    .copy_from_slice(&src[i * PAGE_SIZE_4K..(i + 1) * PAGE_SIZE_4K]);
            }
            let text = needs_icache_sync(flags) || kind == SegKind::Text;
            if text {
                crate::vm::clean_dcache_to_pou(alias as usize, PAGE_SIZE_4K);
            }
            if let Err(reason) = map_proc_user(root_table, va, entry.with_phys_addr(pa)) {
                let _ = crate::pagealloc::deallocate_physpage(pa);
                return Err(reason);
            }
            let record = MappingRecord::at(va, pa_addr as usize, kind);
            let old = {
                // SAFETY: `proc_ptr` names the frozen migration container in
                // PROC_TABLE; it is off-CPU and cannot be reaped while a
                // serialized container write holds this path.
                let p = unsafe { &mut *proc_ptr };
                let old = p.mapping_log.remove(va);
                if p.mapping_log.insert(record).is_err() {
                    crate::proc::unmap_user(root_table, va);
                    let _ = crate::pagealloc::deallocate_physpage(pa);
                    if let Some(old_rec) = old {
                        let _ = map_proc_user(
                            root_table,
                            va,
                            leaf_for_kind(old_rec.kind).with_phys_addr(PhysAddr::new(old_rec.phys as u64)),
                        );
                        let _ = p.mapping_log.insert(old_rec);
                    }
                    return Err("proc_mig: mapping record failed");
                }
                old
            };
            if let Some(old_pa) = superseded_pa(old, pa_addr as usize) {
                zeroize_and_release_frame(old_pa);
            }
            if text {
                sync_icache = true;
            }
        }
        if sync_icache {
            crate::vm::invalidate_icache_all();
        }
        Ok(src.len())
    }

    fn stage_aead_page(&self, pid: u64, rec: &AeadStageRecord) -> Result<()> {
        let va_u64 = rec
            .vpage
            .checked_mul(PAGE_SIZE_4K as u64)
            .ok_or("proc_mig: aead stage vaddr overflow")?;
        let va = usize::try_from(va_u64).map_err(|_| "proc_mig: aead stage vaddr out of range")?;
        if va >= crate::exec::USTACKTOP {
            return Err("proc_mig: address outside process segments");
        }
        let candidate = Arc::new(Lock::new("mig-aead-stage", MigAeadStageTable::new()));
        let stage = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let proc = table
                .procs
                .iter_mut()
                .flatten()
                .find(|p| p.pid == pid)
                .ok_or("proc_mig: no such process")?;
            if proc.state == ProcState::Moribund {
                return Err("proc_mig: no such process");
            }
            if !proc.is_mig_container {
                return Err("proc_mig: not a migration container");
            }
            if proc.frozen.load(Ordering::Acquire) == FROZEN_NONE {
                return Err(SNAP_NOT_FROZEN);
            }
            let segments = proc.segments.as_ref().ok_or("proc_mig: container has no segments")?;
            let descs =
                proc.mig_segments.as_deref().ok_or("proc_mig: container has no segment table")?;
            let desc = desc_for_vpage(descs, rec.vpage)
                .ok_or("proc_mig: address outside process segments")?;
            let _ = leaf_for_seg_flags(desc.seg_flags)?;
            let _ = segments
                .classify(va)
                .ok_or("proc_mig: address outside process segments")?;
            if proc.mig_aead_stage.is_none() {
                proc.mig_aead_stage = Some(candidate);
            }
            proc.mig_aead_stage.as_ref().expect("stage table installed").clone()
        };
        let pa = crate::pagealloc::allocate_physpage()
            .map_err(|_| "proc_mig: frame allocation failed")?;
        let alias = match crate::fault::map_kernel_alias(pa) {
            Ok(ptr) => ptr,
            Err(reason) => {
                let _ = crate::pagealloc::deallocate_physpage(pa);
                return Err(reason);
            }
        };
        // SAFETY: `alias` is the KZERO+PA r/w alias of the freshly allocated,
        // exclusively owned frame; `rec.ciphertext` is exactly one 4 KiB page.
        unsafe {
            core::slice::from_raw_parts_mut(alias, PAGE_SIZE_4K).copy_from_slice(&rec.ciphertext);
        }
        let pfn = (pa.addr() / PAGE_SIZE_4K as u64) as u32;
        let old = {
            let node = LockNode::new();
            let mut guard = stage.lock(&node);
            guard.insert(rec.vpage, StagedAeadPage::from_record(pfn, rec))
        };
        if let Some(old) = old
            && old.pfn != pfn
        {
            zeroize_and_release_frame(u64::from(old.pfn) * PAGE_SIZE_4K as u64);
        }
        Ok(())
    }

    fn commit_mig_container(&self, pid: u64) -> Result<()> {
        let mut ready = Vec::with_capacity(16);
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let target = table
                .procs
                .iter()
                .flatten()
                .find(|p| p.pid == pid)
                .ok_or("proc_mig: no such process")?;
            if target.state == ProcState::Moribund {
                return Err("proc_mig: no such process");
            }
            if !target.is_mig_container {
                return Err("proc_mig: not a migration container");
            }
            if target.segments.is_none() {
                return Err("proc_mig: container has no segments");
            }
            let family = target.rfmem_family;
            for p in table.procs.iter().flatten() {
                let member = p.pid == pid || (family.is_some() && p.rfmem_family == family);
                if !member || p.state == ProcState::Moribund {
                    continue;
                }
                if p.frame.is_null() {
                    return Err("proc_mig: container thread has no frame");
                }
                if p.blocked_in_kernel {
                    return Err("proc_mig: container thread blocked in kernel");
                }
            }
            for p in table.procs.iter_mut().flatten() {
                let member = p.pid == pid || (family.is_some() && p.rfmem_family == family);
                if !member || p.state == ProcState::Moribund {
                    continue;
                }
                p.is_mig_container = false;
                p.frozen.store(FROZEN_NONE, Ordering::Release);
                p.freeze_interrupt.store(false, Ordering::Release);
                if p.state == ProcState::Blocked {
                    p.state = ProcState::Ready;
                    ready.push(p.pid);
                }
            }
        }
        for pid in ready {
            crate::proc::enqueue_ready(pid);
        }
        Ok(())
    }

    fn reap_frozen_group(&self, pid: u64) -> Result<()> {
        let members = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let target = table
                .procs
                .iter()
                .flatten()
                .find(|p| p.pid == pid)
                .ok_or("proc_mig: no such process")?;
            if target.state == ProcState::Moribund {
                return Err("proc_mig: no such process");
            }
            let family = target.rfmem_family;
            for p in table.procs.iter().flatten() {
                let member = p.pid == pid || (family.is_some() && p.rfmem_family == family);
                if !member || p.state == ProcState::Moribund {
                    continue;
                }
                if p.frozen.load(Ordering::Acquire) == FROZEN_NONE {
                    return Err("proc_mig: process must be frozen before reap");
                }
                if p.on_cpu.load(Ordering::Acquire) {
                    return Err("proc_mig: process is running on a cpu");
                }
            }
            let mut members = Vec::with_capacity(8);
            for p in table.procs.iter_mut().flatten() {
                let member = p.pid == pid || (family.is_some() && p.rfmem_family == family);
                if !member || p.state == ProcState::Moribund {
                    continue;
                }
                p.state = ProcState::Moribund;
                members.push((p.pid, p.table_slot, p as *mut Proc));
            }
            members
        };
        for (pid, slot, ptr) in members {
            {
                // SAFETY: each pointer names a PROC_TABLE-resident Proc that
                // was frozen, off-CPU and just marked Moribund under the
                // table lock; the slot is not reused until free_dead_slot.
                let p = unsafe { &mut *ptr };
                unwind_frozen_member(p);
            }
            crate::proc::free_dead_slot(slot, pid);
        }
        Ok(())
    }
}

fn do_thaw_group(pid: u64) -> Result<()> {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let family = match table.procs.iter().flatten().find(|p| p.pid == pid) {
        Some(target) => target.rfmem_family,
        None => return Err("proc_mig: no such process"),
    };
    for p in table.procs.iter_mut().flatten() {
        let member = p.pid == pid || (family.is_some() && p.rfmem_family == family);
        if !member || p.frozen.load(Ordering::Acquire) == FROZEN_NONE {
            continue;
        }
        p.frozen.store(FROZEN_NONE, Ordering::Release);
        p.freeze_interrupt.store(false, Ordering::Release);
        if p.state == ProcState::Blocked {
            p.wake_pending.store(true, Ordering::Release);
            p.state = ProcState::Ready;
            crate::proc::enqueue_ready(p.pid);
        }
    }
    Ok(())
}

fn map_proc_user(root_table: *mut RootPageTable, va: usize, entry: Entry) -> Result<()> {
    let mut physalloc = PhysPageAllocator {};
    let mut vmt = VmTraitImpl {};
    // SAFETY: `root_table` names a migration container's pagealloc'd root
    // table (the construction invariant); the container is frozen and off
    // CPU, and `map_to` uses the temp-recursive dance for inactive tables.
    unsafe {
        (*root_table)
            .map_to(&mut physalloc, &mut vmt, entry, va, PageSize::Page4K, RootPageTableType::User)
            .map_err(|_| "proc_mig: user map failed")
    }
}

fn zeroize_and_release_frame(pa: u64) {
    let phys = PhysAddr::new(pa);
    if let Ok(alias) = crate::fault::map_kernel_alias(phys) {
        // SAFETY: `alias` is the KZERO+PA r/w alias of the frame being
        // retired; volatile zero stores scrub it before returning it.
        unsafe {
            for off in (0..PAGE_SIZE_4K).step_by(8) {
                core::ptr::write_volatile(alias.add(off).cast::<u64>(), 0);
            }
        }
        core::sync::atomic::compiler_fence(Ordering::SeqCst);
    }
    if let Err(err) = crate::pagealloc::deallocate_physpage(phys) {
        port::println!("proc_mig: deallocate frame {pa:#x}: {err:?}");
    }
}

fn unwind_frozen_member(p: &mut Proc) {
    if crate::proc::rfmem_leave(p) {
        crate::proc::rfmem_wait_arms();
    }
    if let Some(cache) = crate::pagealloc::page_cache() {
        cache.remove_proc_rmaps(p.rmap_slot());
    }
    port::pager_bridge::unregister_process(p.pid);
    if let Some(stage) = p.mig_aead_stage.take() {
        let pages = {
            let node = LockNode::new();
            let mut guard = stage.lock(&node);
            guard.drain_all()
        };
        for page in pages {
            zeroize_and_release_frame(u64::from(page.pfn) * PAGE_SIZE_4K as u64);
        }
    }
    let shared: Vec<port::attach::SharedId> = p
        .segments
        .iter()
        .flat_map(|segments| segments.attached.iter())
        .filter_map(|seg| seg.segment)
        .collect();
    let records = p.mapping_log.take();
    records.for_each(|rec| {
        if rec.size == PAGE_SIZE_2M {
            crate::proc::unmap_user_2m(p.root_table, rec.va);
            if crate::proc::release_user_page(rec.phys as u64) {
                if let Err(err) =
                    crate::pagealloc::deallocate_physblock(PhysAddr::new(rec.phys as u64))
                {
                    port::println!("proc_mig: deallocate user block {:#x}: {err:?}", rec.phys);
                }
            }
            return;
        }
        crate::proc::unmap_user(p.root_table, rec.va);
        if crate::proc::release_user_page(rec.phys as u64) {
            if let Err(err) =
                crate::pagealloc::deallocate_physpage(PhysAddr::new(rec.phys as u64))
            {
                port::println!("proc_mig: deallocate user page {:#x}: {err:?}", rec.phys);
            }
        }
    });
    drop(records);
    for id in shared {
        crate::sharedseg::release(id);
    }
    if !p.root_table.is_null() {
        // SAFETY: `root_table` names this container's pagealloc'd root table;
        // leaves were cleared above, and the intermediate tables are freed.
        unsafe {
            (*p.root_table).free_user_tables(&mut |pa| {
                if let Err(err) = crate::pagealloc::deallocate_physpage(pa) {
                    port::println!("proc_mig: deallocate user table {:#x}: {err:?}", pa.addr());
                }
            });
        }
    }
    p.segments = None;
    p.text_source = None;
    p.mig_segments = None;
    let empty_fd = crate::proc::empty_fdgroup();
    crate::proc::release_fd_group(&mut p.fd_group, empty_fd, port::namec::close_chan);
    crate::proc::rendez_remove(p);
    crate::proc::sweep_husk_payloads(p);
    p.argv = Vec::new();
    p.wait_records.clear();
    p.note_queue.clear();
    port::principal::exit(p.pid);
    crate::swap_arch::release_proc_spaces(p);
    if !p.root_table.is_null() {
        p.free_root_table_and_kstack();
    }
}

/// A staged migration page for `page_va`, if the container has one.
pub(crate) fn staged_aead_for(proc: &Proc, page_va: usize) -> Option<StagedAeadPage> {
    let stage = proc.mig_aead_stage.as_ref()?;
    let node = LockNode::new();
    stage.lock(&node).get((page_va >> 12) as u64)
}

/// Materialize one staged migration page into `proc`'s active user table,
/// with the container's exact W^X leaf and the ARMv8 I-cache sync for text.
pub(crate) fn page_in_staged_aead(
    proc: &mut Proc,
    page_va: usize,
    kind: Option<SegKind>,
    staged: StagedAeadPage,
) -> Result<()> {
    let kind = proc
        .segments
        .as_ref()
        .and_then(|s| s.classify(page_va))
        .or(kind)
        .ok_or("proc_mig: staged page outside process segments")?;
    let vpage = (page_va >> 12) as u64;
    let entry = match proc.mig_segments.as_deref().and_then(|d| desc_for_vpage(d, vpage)) {
        Some(desc) => leaf_for_seg_flags(desc.seg_flags)?,
        None => leaf_for_kind(kind),
    };
    let pa = PhysAddr::new(u64::from(staged.pfn) * PAGE_SIZE_4K as u64);
    crate::fault::map_active_user(page_va, entry.with_phys_addr(pa))?;
    if kind == SegKind::Text {
        crate::aead_fault::sync_icache_user(page_va, PAGE_SIZE_4K);
    }
    if let Err(reason) = crate::fault::record_mapping(proc, page_va, pa, kind) {
        let _ = crate::fault::map_active_user(page_va, Entry::empty());
        return Err(reason);
    }
    if let Some(stage) = proc.mig_aead_stage.as_ref() {
        let node = LockNode::new();
        let mut guard = stage.lock(&node);
        let _ = guard.remove(vpage);
    }
    Ok(())
}

/// The parked thread images: the saved `Ureg` (the trap frame's 280
/// bytes), the FP/SIMD state and the stack bounds.
fn capture_threads(members: &[&Proc]) -> Vec<ProcSnapThread> {
    let mut out = Vec::with_capacity(members.len());
    for (slot, proc) in members.iter().enumerate() {
        let mut regs = vec![0u8; UREG_SIZE + FPU_BYTES];
        if !proc.frame.is_null() {
            // SAFETY: `frame` names the live TrapFrame at the top of this
            // proc's kernel stack; the caller holds PROC_TABLE and the
            // group is frozen (off-CPU), so the frame is stable for
            // `copy_to_saved`'s 280-byte copy.  Audited in
            // UNSAFE-AUDIT.md.
            unsafe {
                (*proc.frame).copy_to_saved(&mut regs[..UREG_SIZE]);
            }
        }
        let mut off = UREG_SIZE;
        for q in proc.fpsave.q {
            regs[off..off + 16].copy_from_slice(&q.to_le_bytes());
            off += 16;
        }
        regs[off..off + 8].copy_from_slice(&proc.fpsave.fpcr.to_le_bytes());
        off += 8;
        regs[off..off + 8].copy_from_slice(&proc.fpsave.fpsr.to_le_bytes());

        let mut stack = Vec::with_capacity(16);
        let (lo, hi) = proc
            .segments
            .as_ref()
            .map(|segments| (segments.stack.start() as u64, segments.stack.end() as u64))
            .unwrap_or((0, 0));
        stack.extend_from_slice(&lo.to_le_bytes());
        stack.extend_from_slice(&hi.to_le_bytes());
        out.push(ProcSnapThread { slot: slot as u32, regs, stack });
    }
    out
}

/// The Plan 9 device letter of a dev table index.
fn dev_letter(dev: usize) -> u8 {
    match dev {
        port::dat::DEV_ROOT => b'/',
        port::dat::DEV_CONS => b'c',
        port::dat::DEV_PROC => b'p',
        port::dat::DEV_ENV => b'e',
        port::dat::DEV_PIPE => b'|',
        port::dat::DEV_DUP => b'd',
        port::dat::DEV_SRV => b's',
        port::dat::DEV_MNT => b'm',
        port::dat::DEV_ETHER => b'l',
        port::dat::DEV_IP => b'i',
        port::dat::DEV_SD => b'S',
        port::dat::DEV_MESH => b'M',
        _ => 0,
    }
}

fn group_members(pid: u64) -> Result<Vec<u64>> {
    let node = LockNode::new();
    let table = PROC_TABLE.lock(&node);
    let Some(target) = table.procs.iter().flatten().find(|p| p.pid == pid) else {
        return Err("proc_mig: no such process");
    };
    let family = target.rfmem_family;
    Ok(table
        .procs
        .iter()
        .flatten()
        .filter(|p| {
            (p.pid == pid || (family.is_some() && p.rfmem_family == family))
                && p.state != ProcState::Moribund
        })
        .map(|p| p.pid)
        .collect())
}

fn kick_frozen_group(pid: u64) -> Result<()> {
    let _ = group_members(pid)?;
    let online = port::smp::num_online_cpus();
    let me = port::smp::current_cpu_id();
    for cpu in 0..online {
        if cpu != me {
            port::smp::send_resched_ipi(cpu);
        }
    }
    Ok(())
}

fn wait_for_group_off_cpu(pid: u64) -> Result<()> {
    let mut spins = 0u64;
    loop {
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let Some(target) = table.procs.iter().flatten().find(|p| p.pid == pid) else {
                return Err("proc_mig: no such process");
            };
            let family = target.rfmem_family;
            let mut parked = true;
            for p in table.procs.iter_mut().flatten() {
                let member = p.pid == pid || (family.is_some() && p.rfmem_family == family);
                if !member || p.state == ProcState::Moribund {
                    continue;
                }
                if p.state == ProcState::Running || p.on_cpu.load(Ordering::Acquire) {
                    parked = false;
                }
                if p.blocked_in_kernel {
                    parked = false;
                    if p.in_sleep {
                        let wake_pid = p.pid;
                        p.freeze_interrupt.store(true, Ordering::Release);
                        p.wake_pending.store(true, Ordering::Release);
                        if p.state == ProcState::Blocked {
                            p.state = ProcState::Ready;
                            crate::proc::enqueue_ready(wake_pid);
                        }
                    }
                }
            }
            if parked {
                return Ok(());
            }
        }
        if spins >= QUIESCE_SPIN_BUDGET {
            let _ = do_thaw_group(pid);
            return Err("proc_mig: thread blocked in non-quiesceable kernel syscall");
        }
        if spins & 0x3f == 0 {
            let _ = kick_frozen_group(pid);
        }
        port::smp::poll_shootdown_if_pending();
        core::hint::spin_loop();
        spins = spins.wrapping_add(1);
    }
}

// ---------------------------------------------------------------------------
// Host tests
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use core::cell::Cell;
    use core::sync::atomic::AtomicU64;

    struct MockLeaves {
        words: Vec<(u64, AtomicU64, usize)>,
    }

    impl MockLeaves {
        fn new(entries: &[(u64, u64, usize)]) -> Self {
            Self { words: entries.iter().map(|&(p, w, s)| (p, AtomicU64::new(w), s)).collect() }
        }

        fn word(&self, vpage: u64) -> u64 {
            self.words
                .iter()
                .find(|(p, _, _)| *p == vpage)
                .map(|(_, w, _)| w.load(Ordering::Acquire))
                .unwrap_or(0)
        }
    }

    impl DirtyLeaves for MockLeaves {
        fn leaf(&self, va: usize) -> Option<(u64, usize)> {
            let vpage = (va >> 12) as u64;
            self.words
                .iter()
                .find(|(p, _, _)| *p == vpage)
                .map(|(_, w, s)| (w.load(Ordering::Acquire), *s))
        }

        fn clear_dirty(&self, va: usize, size: usize) -> bool {
            if size == PAGE_SIZE_2M {
                return false;
            }
            let vpage = (va >> 12) as u64;
            let Some((_, word, _)) = self.words.iter().find(|(p, _, _)| *p == vpage) else {
                return false;
            };
            let prev = word.fetch_or(ENTRY_AP_RO, Ordering::AcqRel);
            prev & ENTRY_VALID == ENTRY_VALID && prev & ENTRY_AP_RO == 0
        }
    }

    fn writable_page() -> u64 {
        ENTRY_VALID
    }

    fn read_only_page() -> u64 {
        ENTRY_VALID | ENTRY_AP_RO
    }

    /// Clean (`AP[2]=1`) leaves are skipped; writable leaves report exact
    /// VPNs and an invalid leaf reports nothing.
    #[test]
    fn dirty_harvest_reports_writable_vpns_and_skips_read_only_pages() {
        let leaves = MockLeaves::new(&[
            (0x40_2000 >> 12, writable_page(), 4096),
            (0x40_3000 >> 12, read_only_page(), 4096),
            (0x40_4000 >> 12, 0, 4096),
        ]);
        let pages = [
            (0x40_2000 >> 12, 4096, true),
            (0x40_3000 >> 12, 4096, true),
            (0x40_4000 >> 12, 4096, true),
        ];
        let mut fences = 0;
        let harvest = harvest_and_fence(&leaves, &pages, false, || fences += 1);
        assert_eq!(harvest.dirty, vec![0x40_2000 >> 12]);
        assert!(!harvest.cleared);
        assert_eq!(fences, 0);
    }

    /// `clear == true` write-protects (AP[2]=1) the clearable data page,
    /// runs the fence after the change, and leaves a non-clearable
    /// (Bss/Stack) page writable so its mutator is never killed.
    #[test]
    fn dirty_clear_protects_data_pages_then_fences_before_returning() {
        let leaves = MockLeaves::new(&[
            (0x40_2000 >> 12, writable_page(), 4096),
            (0x40_3000 >> 12, writable_page(), 4096),
        ]);
        let pages = [(0x40_2000 >> 12, 4096, true), (0x40_3000 >> 12, 4096, false)];
        let fenced = Cell::new(false);
        let harvest = harvest_and_fence(&leaves, &pages, true, || {
            fenced.set(true);
            assert_ne!(leaves.word(0x40_2000 >> 12) & ENTRY_AP_RO, 0, "clear precedes fence");
        });
        assert_eq!(harvest.dirty, vec![0x40_2000 >> 12, 0x40_3000 >> 12]);
        assert!(harvest.cleared);
        assert!(fenced.get());
        assert_eq!(leaves.word(0x40_2000 >> 12) & ENTRY_AP_RO, ENTRY_AP_RO);
        assert_eq!(
            leaves.word(0x40_3000 >> 12) & ENTRY_AP_RO,
            0,
            "a page the fault path cannot promote stays writable"
        );
    }

    /// `private` propagates the factotum pair and the snapshot encoder
    /// refuses it.
    #[test]
    fn private_flags_propagate_and_the_snapshot_encoder_refuses_factotum() {
        let flags = proc_sec_flags(true, false);
        assert_eq!(
            flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP),
            PROC_SEC_PRIVATE | PROC_SEC_NOSWAP
        );
        let snap = ProcSnapData {
            arch: MigArch::Aarch64,
            pid: 9,
            sec_flags: flags,
            frozen: true,
            threads: vec![ProcSnapThread { slot: 0, regs: vec![2; 8], stack: Vec::new() }],
            fds: Vec::new(),
            ns_mounts: Vec::new(),
            ext: None,
        };
        assert_eq!(port::proc_mig::encode_proc_snap(&snap).unwrap_err(), NON_MIGRATABLE);
        let open = ProcSnapData { sec_flags: proc_sec_flags(false, true), ..snap };
        assert!(port::proc_mig::encode_proc_snap(&open).is_ok());
    }

    /// Read-only executable pages are `READ|EXEC` Immutable; the table is
    /// sorted and non-overlapping, and the writable runs stay separate.
    #[test]
    fn segment_descs_mark_text_read_only_and_never_overlap_writable_runs() {
        let base = 0x40_0000;
        let segments = crate::proc::aout_shaped(
            port::mem::VirtRange::with_end(base, base + 0x1000),
            port::mem::VirtRange::with_end(base + 0x2000, base + 0x2100),
            port::mem::VirtRange::with_end(base + 0x2100, base + 0x5000),
            port::mem::VirtRange::with_end(0x7f00_0000_0000, 0x7f00_0010_0000),
            port::mem::VirtRange::with_end(0x7f00_0000_0000 - 0x2000, 0x7f00_0000_0000 - 0x1000),
        );
        let descs = build_segment_descs(Some(&segments));
        assert!(!descs.is_empty());
        port::migration_wire::validate_dirty_segment_set(&descs).expect("canonical set");
        let text =
            descs.iter().find(|d| d.base_page == (base as u64 >> 12)).expect("text descriptor");
        assert_eq!(text.seg_flags, SEG_FLAG_READ | SEG_FLAG_EXEC);
        assert_eq!(text.volatility, VolatilityClass::Immutable);
        for d in &descs {
            if d.seg_flags & SEG_FLAG_EXEC != 0 {
                assert_eq!(d.seg_flags & SEG_FLAG_WRITE, 0);
            }
        }
        for pair in descs.windows(2) {
            assert!(pair[0].base_page + pair[0].page_count <= pair[1].base_page);
        }
        assert!(descs.iter().any(|d| d.base_page == ((base as u64 + 0x2000) >> 12)
            && d.seg_flags == SEG_FLAG_READ | SEG_FLAG_WRITE));
    }

    fn tiny_layout() -> MigSegmentsLayout {
        let base = 0x40_0000u64;
        let ustacktop = crate::exec::USTACKTOP as u64;
        MigSegmentsLayout {
            segments: vec![
                DirtySegmentDesc {
                    base_page: base >> 12,
                    page_count: 1,
                    seg_flags: SEG_FLAG_READ | SEG_FLAG_EXEC,
                    volatility: VolatilityClass::Immutable,
                    backing_score: [0; 32],
                },
                DirtySegmentDesc {
                    base_page: (base + 0x1000) >> 12,
                    page_count: 1,
                    seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE,
                    volatility: VolatilityClass::Volatile,
                    backing_score: [0; 32],
                },
            ],
            heap: (base + 0x1000, base + 0x1000),
            stack: (ustacktop - 0x20_0000, ustacktop - 0x1000),
            tos: (ustacktop - 0x1000, ustacktop),
            entry: base,
        }
    }

    fn mock_container(slot: u16, pid: u64) {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        let p = table.procs[usize::from(slot)]
            .as_mut()
            .filter(|p| p.pid == pid)
            .expect("mock in slot");
        p.state = ProcState::Blocked;
        p.is_mig_container = true;
        p.frozen.store(FROZEN_PARKED, Ordering::Release);
        p.blocked_in_kernel = false;
    }

    fn drop_mock(slot: u16, pid: u64) {
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let p = table.procs[usize::from(slot)]
                .as_mut()
                .filter(|p| p.pid == pid)
                .expect("mock in slot");
            p.state = ProcState::Moribund;
        }
        crate::proc::free_dead_slot(slot, pid);
    }

    #[test]
    fn wx_leaf_selection_is_exact_and_refuses_wx() {
        let text = leaf_for_seg_flags(SEG_FLAG_READ | SEG_FLAG_EXEC).unwrap();
        assert_eq!(text, Entry::ro_user_text());
        assert!(!text.uxn());
        assert!(text.pxn());
        assert_eq!(text.access_permission(), crate::vm::AccessPermission::AllRo);

        let ro = leaf_for_seg_flags(SEG_FLAG_READ).unwrap();
        assert_eq!(ro, Entry::ro_user_data());
        assert!(ro.uxn());
        assert_eq!(ro.access_permission(), crate::vm::AccessPermission::AllRo);

        let rw = leaf_for_seg_flags(SEG_FLAG_READ | SEG_FLAG_WRITE).unwrap();
        assert_eq!(rw, Entry::rw_user_data());
        assert!(rw.uxn());
        assert_eq!(rw.access_permission(), crate::vm::AccessPermission::AllRw);

        assert!(leaf_for_seg_flags(SEG_FLAG_READ | SEG_FLAG_WRITE | SEG_FLAG_EXEC).is_err());
        assert!(leaf_for_seg_flags(SEG_FLAG_EXEC).is_err());
        assert!(leaf_for_seg_flags(0).is_err());
    }

    #[test]
    fn icache_sync_triggers_on_text_flags_only() {
        assert!(needs_icache_sync(SEG_FLAG_READ | SEG_FLAG_EXEC));
        assert!(!needs_icache_sync(SEG_FLAG_READ | SEG_FLAG_WRITE));
        assert!(!needs_icache_sync(SEG_FLAG_READ));
        assert!(!needs_icache_sync(SEG_FLAG_READ | SEG_FLAG_WRITE | SEG_FLAG_EXEC));
    }

    #[test]
    fn overwrite_frame_release_accounting_releases_superseded_frame_once() {
        use crate::maplog::MappingLog;
        let old = MappingRecord::at(0x40_0000, 0x1000_0000, SegKind::Data);
        let new = MappingRecord::at(0x40_0000, 0x1000_1000, SegKind::Data);
        let mut log = MappingLog::new();
        log.insert(old).unwrap();
        let taken = log.remove(old.va);
        let mut released = Vec::new();
        if let Some(pa) = superseded_pa(taken, new.phys) {
            released.push(pa);
        }
        log.insert(new).unwrap();
        assert_eq!(log.get(new.va), Some(new));
        assert_eq!(released, vec![old.phys as u64]);
        assert_eq!(superseded_pa(None, new.phys), None);
        assert_eq!(superseded_pa(Some(new), new.phys), None);
        let taken2 = log.remove(new.va);
        assert_eq!(superseded_pa(taken2, new.phys), None);
    }

    #[test]
    fn aead_stage_overwrite_returns_superseded_pfn_and_drains_once() {
        let mut stage = MigAeadStageTable::new();
        let first = StagedAeadPageForTest::new(10, 1);
        let second = StagedAeadPageForTest::new(11, 2);
        assert_eq!(stage.insert(4, first), None);
        let old = stage.insert(4, second).expect("overwrite returns old frame");
        assert_eq!(old.pfn, 10);
        let mut released = Vec::new();
        if old.pfn != second.pfn {
            released.push(old.pfn);
        }
        assert_eq!(released, vec![10]);
        assert_eq!(stage.get(4), Some(second));
        assert_eq!(stage.drain_all(), vec![second]);
        assert!(stage.drain_all().is_empty());
    }

    #[test]
    fn layout_roundtrip_preserves_segment_classification() {
        let base = 0x40_0000;
        let original = crate::proc::aout_shaped(
            port::mem::VirtRange::with_end(base, base + 0x1000),
            port::mem::VirtRange::with_end(base + 0x2000, base + 0x2100),
            port::mem::VirtRange::with_end(base + 0x2100, base + 0x5000),
            port::mem::VirtRange::with_end(0x7f00_0000_0000, 0x7f00_0010_0000),
            port::mem::VirtRange::with_end(0x7f00_0000_0000 - 0x2000, 0x7f00_0000_0000 - 0x1000),
        );
        let layout = MigSegmentsLayout {
            segments: build_segment_descs(Some(&original)),
            heap: (original.heap.start() as u64, original.heap.end() as u64),
            stack: (original.stack.start() as u64, original.stack.end() as u64),
            tos: (original.tos.start() as u64, original.tos.end() as u64),
            entry: original.image.entry() as u64,
        };
        let rebuilt = segments_from_layout(&layout).expect("layout rebuilds");
        for va in [
            base,
            base + 0x1000,
            base + 0x2000,
            base + 0x2100,
            base + 0x3000,
            0x7f00_0000_0000 - 0x3000,
            0x7f00_0000_0000 - 0x1000,
        ] {
            assert_eq!(rebuilt.classify(va), original.classify(va), "classification at {va:#x}");
        }
    }

    struct StagedAeadPageForTest;
    impl StagedAeadPageForTest {
        fn new(pfn: u32, round: u16) -> StagedAeadPage {
            StagedAeadPage {
                pfn,
                session_id: 1,
                key_gen: 0,
                seq_nonce: 9,
                pkt_page_idx: 0,
                round,
            }
        }
    }

    #[test]
    fn commit_guard_rejects_non_container_missing_segments_and_no_frame() {
        let hooks = Hooks;
        let (slot, pid) = crate::proc::test_support::mock_in_table("mig-commit");
        assert_eq!(
            hooks.commit_mig_container(pid).unwrap_err(),
            "proc_mig: not a migration container"
        );
        mock_container(slot, pid);
        assert_eq!(
            hooks.commit_mig_container(pid).unwrap_err(),
            "proc_mig: container has no segments"
        );
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let p = table.procs[usize::from(slot)].as_mut().unwrap();
            let layout = tiny_layout();
            p.segments = Some(segments_from_layout(&layout).unwrap());
            p.mig_segments = Some(layout.segments);
        }
        assert_eq!(
            hooks.commit_mig_container(pid).unwrap_err(),
            "proc_mig: container thread has no frame"
        );
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let p = table.procs[usize::from(slot)].as_mut().unwrap();
            p.frame = 0x1000 as *mut crate::trap::TrapFrame;
            p.blocked_in_kernel = true;
        }
        assert_eq!(
            hooks.commit_mig_container(pid).unwrap_err(),
            "proc_mig: container thread blocked in kernel"
        );
        drop_mock(slot, pid);
    }

    #[test]
    fn reap_guard_requires_frozen_and_off_cpu_and_reaps_frozen_mock() {
        let hooks = Hooks;
        let (slot, pid) = crate::proc::test_support::mock_in_table("mig-reap");
        assert_eq!(
            hooks.reap_frozen_group(pid).unwrap_err(),
            "proc_mig: process must be frozen before reap"
        );
        mock_container(slot, pid);
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let p = table.procs[usize::from(slot)].as_mut().unwrap();
            p.on_cpu.store(true, Ordering::Release);
        }
        assert_eq!(
            hooks.reap_frozen_group(pid).unwrap_err(),
            "proc_mig: process is running on a cpu"
        );
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let p = table.procs[usize::from(slot)].as_mut().unwrap();
            p.on_cpu.store(false, Ordering::Release);
        }
        hooks.reap_frozen_group(pid).expect("frozen off-cpu mock reaps");
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        assert!(table.procs[usize::from(slot)].is_none(), "reap freed the slot");
    }
}
