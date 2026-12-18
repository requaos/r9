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

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use port::Result;
use port::attach::{AttachedSeg, round_down_page, round_up_page};
use port::dat::{
    Chan, DEV_CAP, DEV_CONS, DEV_DUP, DEV_ENV, DEV_ETHER, DEV_IP, DEV_MNT, DEV_PIPE,
    DEV_PROC, DEV_ROOT, OCEXEC, ORCLOSE,
};
use port::devenv::EnvGroup;
use port::fdgrp::FdGroup;
use port::image::{Image, ImageSeg};
use port::mcslock::{Lock, LockNode};
use port::mem::{PAGE_SIZE_2M, PAGE_SIZE_4K, PhysAddr, VirtRange};
use port::migration_wire::{
    DirtySegmentDesc, MigArch, PROC_SEC_NOSWAP, PROC_SEC_PRIVATE, PROC_SEC_RFNOLEGACY,
    SEG_FLAG_EXEC, SEG_FLAG_KNOWN_MASK, SEG_FLAG_READ, SEG_FLAG_SHARED, SEG_FLAG_WRITE,
    SnapFdPayload, SnapFdRecord, StatelessCap, StatefulHandle, VolatilityClass,
    validate_dirty_segment_set,
};
use port::namec::NamecMode;
use port::pgrp::{MountRecordKind, Pgrp};
use port::principal::Principal;
use port::proc_mig::{
    AeadStageRecord, FD_FLAG_CEXEC, FD_FLAG_RCLOSE, FD_FLAG_SHARED_FGRP, FD_FLAG_UNTRUSTED_WIRE,
    MigSegmentsLayout, NON_MIGRATABLE, NS_FLAG_KIND_MASK, NS_FLAG_KIND_SHIFT, NS_FLAG_KNOWN_MASK,
    NsMountEntry, ProcDirtyData, ProcMigHooks, ProcSnapData, ProcSnapThread, SNAP_NOT_FROZEN,
    SnapFdAux, SnapPipeState, SnapProcExt, THREAD_FLAG_HAS_NOTIFY_HANDLER, THREAD_FLAG_NOTIFIED,
    THREAD_FLAG_RFSTACK, TOS_PAGE_BYTES, ThreadExtMeta,
};

use crate::fpu::FpState;
use crate::proc::{
    MappingRecord, MAX_FDS, PROC_TABLE, Proc, ProcState, SegKind, Segments,
};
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

impl Aarch64Leaves<'_> {
    /// Make a mapped Data leaf writable so the first harvest reports and
    /// re-protects it (initialised data starts read-only from exec).
    fn mark_dirty(&self, va: usize) -> bool {
        with_leaf(self.proc, va, |entry, _| {
            if entry.0 & ENTRY_VALID != ENTRY_VALID || entry.0 & ENTRY_AP_RO == 0 {
                return false;
            }
            *entry = Entry(entry.0 & !ENTRY_AP_RO);
            true
        })
        .unwrap_or(false)
    }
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
    build_segment_descs_extra(segments, &[])
}

fn build_segment_descs_extra(
    segments: Option<&Segments>,
    extra_attached: &[AttachedSeg],
) -> Vec<DirtySegmentDesc> {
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
    for seg in segments.attached.iter().chain(extra_attached.iter()) {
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
        let read_only_volatile = (flags & SEG_FLAG_READ) != 0
            && (flags & SEG_FLAG_WRITE) == 0
            && (flags & SEG_FLAG_EXEC) == 0
            && d.volatility == VolatilityClass::Volatile;
        for (s, e) in pieces {
            if e <= s {
                continue;
            }
            let base = (s << 12) as usize;
            let len = ((e - s) << 12) as usize;
            let high_writable_attached = (flags & SEG_FLAG_WRITE) != 0
                && (flags & SEG_FLAG_EXEC) == 0
                && base >= port::image::PRIVATE_KEY_LIMIT;
            if (flags & SEG_FLAG_SHARED) != 0 || read_only_volatile || high_writable_attached {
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
// Snapshot / restore helpers
// ---------------------------------------------------------------------------

const TOS_SIZE: usize = 88;
const TOS_CYCLEFREQ: usize = 40;
const TOS_CYCLEFREQ_OFFSET: usize = ((PAGE_SIZE_4K - TOS_SIZE) & !0xf) + TOS_CYCLEFREQ;

fn restamp_tos_cyclefreq(page: &mut [u8], freq: u64) -> Result<()> {
    if page.len() != PAGE_SIZE_4K {
        return Err("proc_mig: invalid tos page length");
    }
    page[TOS_CYCLEFREQ_OFFSET..TOS_CYCLEFREQ_OFFSET + 8].copy_from_slice(&freq.to_le_bytes());
    Ok(())
}

fn current_ticks() -> u64 {
    #[cfg(platform = "virt")]
    {
        crate::platform::timer::ticks()
    }
    #[cfg(not(platform = "virt"))]
    {
        0
    }
}

fn target_counter_freq() -> u64 {
    #[cfg(platform = "virt")]
    {
        crate::platform::timer::raw_counter_freq()
    }
    #[cfg(not(platform = "virt"))]
    {
        0
    }
}

fn read_phys_page(pa: u64) -> Result<Vec<u8>> {
    let alias = crate::fault::map_kernel_alias(PhysAddr::new(pa))?;
    let mut out = vec![0u8; PAGE_SIZE_4K];
    // SAFETY: `alias` is the KZERO+PA r/w kernel alias of the resident,
    // frozen process frame at `pa`; the copy is exactly one 4 KiB page.
    unsafe {
        core::ptr::copy_nonoverlapping(alias, out.as_mut_ptr(), PAGE_SIZE_4K);
    }
    Ok(out)
}

struct PendingThread {
    slot: u32,
    regs: Vec<u8>,
    stack: Vec<u8>,
    tid: u32,
    flags: u32,
    notify_handler: u64,
    note_ureg: u64,
    note_stack_lo: u64,
    note_stack_hi: u64,
    sleep_rem_ms: u64,
    alarm_rem_ms: u64,
    errstr: Vec<u8>,
    pending_notes: Vec<Vec<u8>>,
    tos_pa: u64,
    private_stacks: Vec<(u64, u64)>,
}

fn collect_threads(members: &[&Proc], now_ticks: u64) -> Result<Vec<PendingThread>> {
    let mut out = Vec::with_capacity(members.len());
    for (slot, proc) in members.iter().enumerate() {
        if proc.frame.is_null() {
            return Err("proc_mig: thread has no frame");
        }
        let mut regs = vec![0u8; UREG_SIZE + FPU_BYTES];
        // SAFETY: `frame` names the live TrapFrame at the top of this
        // proc's kernel stack; the caller holds PROC_TABLE and the group is
        // frozen (off-CPU), so the frame is stable for `copy_to_saved`'s
        // 280-byte copy.  Audited in UNSAFE-AUDIT.md.
        unsafe {
            (*proc.frame).copy_to_saved(&mut regs[..UREG_SIZE]);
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

        let tos_va = crate::exec::USTACKTOP - PAGE_SIZE_4K;
        let tos_pa = with_leaf(proc, tos_va, |entry, size| {
            (entry.0 & ENTRY_VALID == ENTRY_VALID && size == PageSize::Page4K)
                .then(|| entry.phys_addr().addr())
        })
        .flatten()
        .ok_or("proc_mig: thread has no tos page")?;

        let mut private_stacks = Vec::new();
        if slot > 0 {
            let collect_stack = !proc.stack_shared;
            let mut raw = Vec::new();
            for block in 0..proc.mapping_log.block_count() {
                proc.mapping_log.for_each_in_block_held(block, |rec: MappingRecord| {
                    if rec.size != PAGE_SIZE_4K {
                        return;
                    }
                    let is_stack = rec.kind == SegKind::Attached
                        || (collect_stack && rec.kind == SegKind::Stack);
                    if is_stack {
                        raw.push((rec.va, rec.phys as u64));
                    }
                });
            }
            raw.sort_unstable_by_key(|&(va, _)| va);
            for (va, rec_pa) in raw {
                let live = with_leaf(proc, va, |entry, size| {
                    (entry.0 & ENTRY_VALID == ENTRY_VALID && size == PageSize::Page4K)
                        .then(|| entry.phys_addr().addr())
                })
                .flatten();
                if let Some(pa) = live {
                    if pa == rec_pa {
                        private_stacks.push(((va >> 12) as u64, pa));
                    }
                }
            }
        }

        let flags = (u32::from(proc.stack_shared) * THREAD_FLAG_RFSTACK)
            | (u32::from(proc.notified) * THREAD_FLAG_NOTIFIED)
            | (u32::from(proc.notify_handler.is_some()) * THREAD_FLAG_HAS_NOTIFY_HANDLER);
        let (note_stack_lo, note_stack_hi) =
            proc.note_stack.map(|s| (s.start, s.end)).unwrap_or((0, 0));
        let errstr_end = proc
            .errstr
            .iter()
            .rposition(|&b| b != 0)
            .map(|i| i + 1)
            .unwrap_or(0);
        let pending_notes = proc
            .note_queue
            .iter()
            .map(|n| n.buf[..n.len.min(crate::proc::ERRMAX)].to_vec())
            .collect();
        let alarm_rem_ms =
            if proc.alarm_at == 0 { 0 } else { proc.alarm_at.saturating_sub(now_ticks) };
        out.push(PendingThread {
            slot: slot as u32,
            regs,
            stack,
            tid: u32::try_from(proc.pid).map_err(|_| "proc_mig: pid out of range")?,
            flags,
            notify_handler: proc.notify_handler.unwrap_or(0),
            note_ureg: proc.note_ureg,
            note_stack_lo,
            note_stack_hi,
            sleep_rem_ms: proc.sleep_rem_ms,
            alarm_rem_ms,
            errstr: proc.errstr[..errstr_end].to_vec(),
            pending_notes,
            tos_pa,
            private_stacks,
        });
    }
    Ok(out)
}

fn materialize_threads(pending: Vec<PendingThread>) -> Result<(Vec<ProcSnapThread>, Vec<ThreadExtMeta>)> {
    let mut threads = Vec::with_capacity(pending.len());
    let mut thread_ext = Vec::with_capacity(pending.len());
    for p in pending {
        let tos_page = read_phys_page(p.tos_pa)?;
        let mut private_stack_pages = Vec::with_capacity(p.private_stacks.len());
        for (page_no, pa) in p.private_stacks {
            private_stack_pages.push((page_no, read_phys_page(pa)?));
        }
        let meta = ThreadExtMeta {
            tid: p.tid,
            flags: p.flags,
            notify_handler: p.notify_handler,
            note_ureg: p.note_ureg,
            note_stack_lo: p.note_stack_lo,
            note_stack_hi: p.note_stack_hi,
            sleep_rem_ms: p.sleep_rem_ms,
            alarm_rem_ms: p.alarm_rem_ms,
            tos_page,
            private_stack_pages,
            errstr: p.errstr,
            pending_notes: p.pending_notes,
        };
        meta.validate()?;
        threads.push(ProcSnapThread { slot: p.slot, regs: p.regs, stack: p.stack });
        thread_ext.push(meta);
    }
    Ok((threads, thread_ext))
}

struct RawFd {
    fd: u32,
    mode: u8,
    offset: u64,
    shared_off_id: usize,
    dev: usize,
    qid_path: u64,
    qid_vers: u32,
    qid_typ: u8,
    path: Vec<u8>,
    cexec: bool,
    untrusted: bool,
    rclose: bool,
    pipe_id: Option<u64>,
    pipe_end: u8,
    pipe_snapshot: Option<(Vec<u8>, Vec<u8>, bool, bool)>,
    mnt: Option<(Arc<port::devmnt::Mnt>, u32, bool)>,
}

fn capture_raw_fds(
    fd_group: &Lock<FdGroup<MAX_FDS>>,
) -> Result<Vec<RawFd>> {
    let mut raw = Vec::new();
    let node = LockNode::new();
    let guard = fd_group.lock(&node);
    for (fd, mode) in guard.list_open() {
        let Some(chan) = guard.get(fd) else { continue };
        let Ok(fd) = u32::try_from(fd) else { return Err("proc_mig: fd out of range") };
        let (pipe_id, pipe_end, pipe_snapshot) = if chan.dev == DEV_PIPE {
            let end = match chan.qid.path & 0x1f {
                1 => 0,
                2 => 1,
                _ => return Err("proc_mig: unsupported local descriptor"),
            };
            let snapshot = port::devpipe::snapshot_queues(chan)
                .ok_or("proc_mig: pipe descriptor missing queue state")?;
            (Some(chan.qid.path >> 5), end, Some(snapshot))
        } else {
            (None, 0, None)
        };
        let mnt = if chan.dev == DEV_MNT {
            let mnt = chan.mnt_session().ok_or("proc_mig: unsupported local descriptor")?;
            let fid = chan.mnt_fid_value().unwrap_or(0);
            let sealed = port::devmnt::sealed_transport(chan).is_some();
            Some((mnt, fid, sealed))
        } else {
            None
        };
        raw.push(RawFd {
            fd,
            mode: (mode & 0xff) as u8,
            offset: chan.shared_offset(),
            shared_off_id: chan.shared_offset_identity(),
            dev: chan.dev,
            qid_path: chan.qid.path,
            qid_vers: chan.qid.vers,
            qid_typ: chan.qid.typ,
            path: chan.path.clone(),
            cexec: chan.cexec,
            untrusted: chan.untrusted_wire,
            rclose: chan.rclose_active(),
            pipe_id,
            pipe_end,
            pipe_snapshot,
            mnt,
        });
    }
    raw.sort_by_key(|r| r.fd);
    Ok(raw)
}

fn mount_slot_for_path(ns_mounts: &[NsMountEntry], path: &[u8]) -> u32 {
    let mut best: Option<(usize, u32)> = None;
    for m in ns_mounts {
        let kind = ((m.flags & NS_FLAG_KIND_MASK) >> NS_FLAG_KIND_SHIFT) as u8;
        if MountRecordKind::from_u8(kind) != Some(MountRecordKind::Remote9p) {
            continue;
        }
        let point = m.mount_point.as_slice();
        let prefix = point == b"/" || path.starts_with(point);
        if prefix && best.is_none_or(|(len, _)| point.len() > len) {
            best = Some((point.len(), m.mount_slot));
        }
    }
    best.map(|(_, slot)| slot).unwrap_or(0)
}

fn proc_path_pid(path: &[u8]) -> Option<u64> {
    let rest = path
        .strip_prefix(b"/proc/")
        .or_else(|| path.strip_prefix(b"#p/"))?;
    let end = rest.iter().position(|&b| b == b'/').unwrap_or(rest.len());
    let digits = &rest[..end];
    if digits.is_empty() || !digits.iter().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut pid = 0u64;
    for &b in digits {
        pid = pid.checked_mul(10)?.checked_add(u64::from(b - b'0'))?;
    }
    Some(pid)
}

fn is_internal_proc_path(path: &[u8], member_pids: &[u64]) -> bool {
    proc_path_pid(path).is_some_and(|pid| member_pids.contains(&pid))
}

fn install_private_page(proc: &mut Proc, va: usize, bytes: &[u8], kind: SegKind) -> Result<()> {
    if bytes.len() != PAGE_SIZE_4K {
        return Err("proc_mig: private page has wrong length");
    }
    let pa = crate::pagealloc::allocate_physpage()
        .map_err(|_| "proc_mig: frame allocation failed")?;
    let alias = match crate::fault::map_kernel_alias(pa) {
        Ok(alias) => alias,
        Err(reason) => {
            let _ = crate::pagealloc::deallocate_physpage(pa);
            return Err(reason);
        }
    };
    // SAFETY: `alias` is the KZERO+PA r/w kernel alias of the freshly
    // allocated, exclusively owned frame; the copy is exactly one page.
    unsafe {
        core::slice::from_raw_parts_mut(alias, PAGE_SIZE_4K).copy_from_slice(bytes);
    }
    let pa_addr = pa.addr() as usize;
    if let Err(reason) = map_proc_user(proc.root_table, va, Entry::rw_user_data().with_phys_addr(pa)) {
        let _ = crate::pagealloc::deallocate_physpage(pa);
        return Err(reason);
    }
    let old = proc.mapping_log.remove(va);
    let record = MappingRecord::at(va, pa_addr, kind);
    if proc.mapping_log.insert(record).is_err() {
        crate::proc::unmap_user(proc.root_table, va);
        let _ = crate::pagealloc::deallocate_physpage(pa);
        if let Some(old_rec) = old {
            let _ = map_proc_user(
                proc.root_table,
                va,
                leaf_for_kind(old_rec.kind).with_phys_addr(PhysAddr::new(old_rec.phys as u64)),
            );
            let _ = proc.mapping_log.insert(old_rec);
        }
        return Err("proc_mig: mapping record failed");
    }
    if let Some(old_rec) = old
        && old_rec.phys != pa_addr
    {
        zeroize_and_release_frame(old_rec.phys as u64);
    }
    Ok(())
}

fn restore_fp_state(proc: &mut Proc, regs: &[u8]) -> Result<()> {
    if regs.len() != UREG_SIZE + FPU_BYTES {
        return Err("proc_mig: invalid thread register blob length");
    }
    let mut q = [0u128; 32];
    for (i, slot) in q.iter_mut().enumerate() {
        let off = UREG_SIZE + i * 16;
        let bytes: [u8; 16] = regs[off..off + 16]
            .try_into()
            .map_err(|_| "proc_mig: invalid thread register blob length")?;
        *slot = u128::from_le_bytes(bytes);
    }
    let fpcr_off = UREG_SIZE + 512;
    let fpsr_off = UREG_SIZE + 520;
    let fpcr_bytes: [u8; 8] = regs[fpcr_off..fpcr_off + 8]
        .try_into()
        .map_err(|_| "proc_mig: short fp state")?;
    let fpsr_bytes: [u8; 8] = regs[fpsr_off..fpsr_off + 8]
        .try_into()
        .map_err(|_| "proc_mig: short fp state")?;
    proc.fpsave = FpState {
        q,
        fpcr: u64::from_le_bytes(fpcr_bytes),
        fpsr: u64::from_le_bytes(fpsr_bytes),
    };
    Ok(())
}

fn plant_thread_frame(proc: &mut Proc, regs: &[u8]) -> Result<()> {
    if regs.len() < UREG_SIZE {
        return Err("proc_mig: short thread register blob");
    }
    let mut frame = crate::trap::TrapFrame::zeroed();
    frame.restore_from_saved(&regs[..UREG_SIZE]);
    let ustacktop = crate::exec::USTACKTOP as u64;
    if frame.pc() >= ustacktop || frame.sp >= ustacktop {
        return Err("proc_mig: snapshot frame outside user address space");
    }
    let frame_size = core::mem::size_of::<crate::trap::TrapFrame>();
    if proc.kstack_top < frame_size {
        return Err("proc_mig: invalid kernel stack top");
    }
    let ptr = (proc.kstack_top - frame_size) as *mut crate::trap::TrapFrame;
    // SAFETY: `ptr` names the top TrapFrame slot of this frozen container's
    // mapped kernel stack (`kstack_top - sizeof(TrapFrame)`); the container
    // is off-CPU and owned by this restore, so the whole-struct write is
    // exclusive and inside the mapped top page.
    unsafe {
        core::ptr::write(ptr, frame);
    }
    proc.frame = ptr;
    proc.blocked_in_kernel = false;
    Ok(())
}

fn restore_thread_metadata(proc: &mut Proc, meta: &ThreadExtMeta, now: u64) -> Result<()> {
    if meta.pending_notes.len() > crate::proc::NOTE_QUEUE_CAP {
        return Err("proc_mig: too many pending notes");
    }
    proc.stack_shared = meta.flags & THREAD_FLAG_RFSTACK != 0;
    proc.notify_handler = if meta.flags & THREAD_FLAG_HAS_NOTIFY_HANDLER != 0 {
        Some(meta.notify_handler)
    } else {
        None
    };
    proc.note_ureg = meta.note_ureg;
    proc.notified = meta.flags & THREAD_FLAG_NOTIFIED != 0;
    proc.note_stack = if meta.note_stack_hi > meta.note_stack_lo {
        Some(crate::proc::notes::StackRange::new(meta.note_stack_lo, meta.note_stack_hi))
    } else {
        None
    };
    proc.note_queue.clear();
    for note in &meta.pending_notes {
        if note.len() >= crate::proc::ERRMAX {
            return Err("proc_mig: pending note too big");
        }
        let mut n = crate::proc::Note { buf: [0; crate::proc::ERRMAX], len: note.len() };
        n.buf[..note.len()].copy_from_slice(note);
        proc.note_queue.push_back(n);
    }
    proc.errstr = [0; crate::proc::ERRMAX];
    let n = meta.errstr.len().min(crate::proc::ERRMAX);
    proc.errstr[..n].copy_from_slice(&meta.errstr[..n]);
    proc.alarm_at =
        if meta.alarm_rem_ms == 0 { 0 } else { now.saturating_add(meta.alarm_rem_ms) };
    proc.sleep_rem_ms = meta.sleep_rem_ms;
    Ok(())
}

fn restore_thread_memory(
    proc: &mut Proc,
    thread: &ProcSnapThread,
    meta: &ThreadExtMeta,
    slot_index: usize,
) -> Result<()> {
    if thread.regs.len() != UREG_SIZE + FPU_BYTES {
        return Err("proc_mig: invalid thread register blob length");
    }
    if meta.tos_page.len() != TOS_PAGE_BYTES {
        return Err("proc_mig: missing tos page");
    }
    let mut tos = meta.tos_page.clone();
    restamp_tos_cyclefreq(&mut tos, target_counter_freq())?;
    let tos_va = crate::exec::USTACKTOP - PAGE_SIZE_4K;
    install_private_page(proc, tos_va, &tos, SegKind::Tos)?;
    if slot_index > 0 {
        for (page_no, bytes) in &meta.private_stack_pages {
            let va = usize::try_from(*page_no)
                .ok()
                .and_then(|p| p.checked_mul(PAGE_SIZE_4K))
                .ok_or("proc_mig: invalid private stack page")?;
            if va >= crate::exec::USTACKTOP {
                return Err("proc_mig: private stack page outside user space");
            }
            let kind = proc
                .segments
                .as_ref()
                .and_then(|s| s.classify(va))
                .unwrap_or(SegKind::Stack);
            install_private_page(proc, va, bytes, kind)?;
        }
    }
    restore_fp_state(proc, &thread.regs)?;
    plant_thread_frame(proc, &thread.regs)?;
    Ok(())
}

fn walk_ns(
    pg: &Arc<Lock<Pgrp>>,
    slash: &Chan,
    dot: &Chan,
    path: &[u8],
    mode: NamecMode,
) -> Result<Chan> {
    if path.is_empty() {
        return Ok(dot.dup());
    }
    port::namec::namec(path, slash, dot, pg, mode)
        .map_err(|_| "proc_mig: namespace walk failed")
}

fn try_open_remote_source(
    spec: &[u8],
    slash: &Chan,
    pgrp: &Lock<Pgrp>,
) -> Result<Chan> {
    if spec.starts_with(b"#|") || spec.starts_with(b"#D") || spec.starts_with(b"#I") {
        return Err("proc_mig: remote mount session is not replayable");
    }
    let conn = walk_ns_pgrp(spec, slash, slash, pgrp, NamecMode::Open)?;
    if conn.dev == DEV_MNT {
        return Ok(conn);
    }
    let mut conn = match port::namec::open_chan(&conn, port::dat::ORDWR) {
        Ok(opened) => {
            port::namec::close_chan(&conn);
            opened
        }
        Err(err) => {
            port::namec::close_chan(&conn);
            return Err(err);
        }
    };
    if conn.mnt_session().is_none()
        && let Err(err) = port::devmnt::fversion(&mut conn, 0, &mut [])
    {
        port::namec::close_chan(&conn);
        return Err(err);
    }
    let Some(mnt) = conn.mnt_session() else {
        port::namec::close_chan(&conn);
        return Err("proc_mig: remote mount has no session");
    };
    let attached = port::devmnt::attach(&mnt, b"");
    port::namec::close_chan(&conn);
    attached
}

fn walk_ns_pgrp(
    path: &[u8],
    slash: &Chan,
    dot: &Chan,
    pgrp: &Lock<Pgrp>,
    mode: NamecMode,
) -> Result<Chan> {
    port::namec::namec(path, slash, dot, pgrp, mode)
        .map_err(|_| "proc_mig: namespace path resolution failed")
}

fn adopt_existing_mount(
    mount_point: &[u8],
    slash: &Chan,
    no_legacy: bool,
) -> Option<Chan> {
    let groups: Vec<Arc<Lock<Pgrp>>> = {
        let node = LockNode::new();
        let table = PROC_TABLE.lock(&node);
        table
            .procs
            .iter()
            .flatten()
            .filter(|p| !p.is_mig_container && p.state != ProcState::Moribund)
            .map(|p| p.pgrp.clone())
            .collect()
    };
    for pg in groups {
        let Ok(tgt) = port::namec::namec(
            mount_point,
            slash,
            slash,
            pg.as_ref(),
            NamecMode::MountTarget,
        ) else {
            continue;
        };
        let chain = {
            let node = LockNode::new();
            let guard = pg.lock(&node);
            guard.chain_snapshot(&tgt)
        };
        port::namec::close_chan(&tgt);
        let Some(entries) = chain else { continue };
        let Some(head) = entries.first() else { continue };
        if no_legacy && head.to.untrusted_wire {
            continue;
        }
        if let Ok(cloned) = port::namec::redirect_clone(&head.to) {
            return Some(cloned);
        }
    }
    None
}

fn replay_ns_mounts(
    pgrp: &Arc<Lock<Pgrp>>,
    slash: &Chan,
    snap: &ProcSnapData,
    no_legacy: bool,
) -> Result<()> {
    let mut entries: Vec<&NsMountEntry> = snap.ns_mounts.iter().collect();
    entries.sort_by_key(|e| e.mount_slot);
    let mut seen_slots = BTreeSet::new();
    for entry in entries {
        if !seen_slots.insert(entry.mount_slot) {
            return Err("proc_mig: duplicate mount slot");
        }
        if entry.flags & !NS_FLAG_KNOWN_MASK != 0 {
            return Err("proc_mig: unknown mount-namespace flags");
        }
        let order = entry.flags & port::proc_mig::NS_FLAG_ORDER_MASK;
        if order == 3 {
            return Err("proc_mig: bad mount order bits");
        }
        let kind_bits = ((entry.flags & NS_FLAG_KIND_MASK) >> NS_FLAG_KIND_SHIFT) as u8;
        let kind = MountRecordKind::from_u8(kind_bits).ok_or("proc_mig: invalid mount kind")?;
        let bind_flags = (entry.flags & !NS_FLAG_KIND_MASK) as u32;
        let tgt = walk_ns_pgrp(
            &entry.mount_point,
            slash,
            slash,
            pgrp.as_ref(),
            NamecMode::MountTarget,
        )?;
        let source = match kind {
            MountRecordKind::DevAttach | MountRecordKind::LocalBind => {
                match walk_ns_pgrp(
                    &entry.spec,
                    slash,
                    slash,
                    pgrp.as_ref(),
                    NamecMode::BindSource,
                ) {
                    Ok(c) => c,
                    Err(err) => {
                        port::namec::close_chan(&tgt);
                        return Err(err);
                    }
                }
            }
            MountRecordKind::Remote9p => match try_open_remote_source(
                &entry.spec,
                slash,
                pgrp.as_ref(),
            ) {
                Ok(c) => c,
                Err(_) => match adopt_existing_mount(&entry.mount_point, slash, no_legacy) {
                    Some(c) => c,
                    None => {
                        port::namec::close_chan(&tgt);
                        return Err("proc_mig: remote 9P mount is not replayable");
                    }
                },
            },
        };
        if no_legacy && source.untrusted_wire {
            port::namec::close_chan(&source);
            port::namec::close_chan(&tgt);
            return Err("proc_mig: RFNOLEGACY refused untrusted mount source");
        }
        let root = (source.devno, source.qid.path);
        let result = {
            let node = LockNode::new();
            let mut guard = pgrp.lock(&node);
            let res = guard.bind_reclaim(source, &tgt, bind_flags);
            if res.is_ok() && kind == MountRecordKind::Remote9p {
                let _ = guard.label_mount(root.0, root.1, &entry.spec, b"mount");
            }
            res
        };
        port::namec::close_chan(&tgt);
        match result {
            Ok((_, evicted)) => {
                for ch in &evicted {
                    port::namec::close_chan(ch);
                }
            }
            Err((msg, failed)) => {
                port::namec::close_chan(&failed);
                return Err(msg);
            }
        }
    }
    Ok(())
}

fn path_component_key(path: &[u8]) -> Option<&[u8]> {
    let trimmed = path.strip_suffix(b"/").unwrap_or(path);
    if trimmed.is_empty() || trimmed == b"#e" || trimmed == b"/env" || trimmed == b"." {
        return None;
    }
    let comp = trimmed.rsplit(|&b| b == b'/').next().unwrap_or(trimmed);
    if comp.is_empty() || comp == b"." || comp == b"#e" {
        None
    } else {
        Some(comp)
    }
}

fn build_local_chan(
    rec: &SnapFdRecord,
    aux: &SnapFdAux,
    pg: &Arc<Lock<Pgrp>>,
    slash: &Chan,
    dot: &Chan,
    env_arc: &Arc<Lock<EnvGroup>>,
    no_legacy: bool,
) -> Result<Chan> {
    let SnapFdPayload::LocalSynthetic { dev_letter, sub_kind } = rec.payload else {
        return Err("proc_mig: not a local descriptor");
    };
    let mut flags_mode = rec.open_mode as u32;
    if aux.chan_flags & FD_FLAG_CEXEC != 0 {
        flags_mode |= OCEXEC;
    }
    if aux.chan_flags & FD_FLAG_RCLOSE != 0 {
        flags_mode |= ORCLOSE;
    }
    let is_env = dev_letter == b'e' || sub_kind == DEV_ENV as u8;
    let mut chan = if is_env {
        let qid = if let Some(key) = path_component_key(&aux.path) {
            let node = LockNode::new();
            let guard = env_arc.lock(&node);
            let e = guard.get(key).ok_or("proc_mig: env fd key missing")?;
            port::dat::Qid { path: e.qid_path, vers: e.vers, typ: port::dat::QTFILE }
        } else {
            port::dat::Qid { path: 0, vers: 0, typ: port::dat::QTDIR }
        };
        let mut c = Chan::new(DEV_ENV, qid, rec.open_mode as u32);
        c.path = aux.path.clone();
        c.mark_open();
        port::namec::mark_fd_state(&mut c, flags_mode);
        c
    } else if !aux.path.is_empty() {
        let walked = walk_ns(pg, slash, dot, &aux.path, NamecMode::Open)?;
        let opened = match port::namec::open_chan(&walked, flags_mode) {
            Ok(c) => c,
            Err(err) => {
                port::namec::close_chan(&walked);
                return Err(err);
            }
        };
        port::namec::close_chan(&walked);
        opened
    } else {
        let opened = match dev_letter {
            b'c' => {
                let root = port::devcons::attach();
                let walked = port::devcons::walk(&root, b"cons")?;
                let c = port::namec::open_chan(&walked, flags_mode)?;
                port::namec::close_chan(&walked);
                c
            }
            b'e' => {
                let root = port::devenv::attach(&[])?;
                port::namec::open_chan(&root, flags_mode)?
            }
            b'd' => {
                let root = port::devdup::attach();
                port::namec::open_chan(&root, flags_mode)?
            }
            b'/' => {
                let root = port::devroot::root()
                    .ok_or("proc_mig: devroot not mounted")?
                    .attach_root()?;
                port::namec::open_chan(&root, flags_mode)?
            }
            _ => return Err("proc_mig: unsupported local descriptor"),
        };
        opened
    };
    chan.mode = rec.open_mode as u32;
    if aux.chan_flags & FD_FLAG_UNTRUSTED_WIRE != 0 {
        chan.untrusted_wire = true;
    }
    if no_legacy && chan.untrusted_wire {
        port::namec::close_chan(&chan);
        return Err("proc_mig: RFNOLEGACY refused untrusted descriptor");
    }
    Ok(chan)
}

fn install_fd_chan(group: &Lock<FdGroup<MAX_FDS>>, fd: u32, c: Chan) -> Result<()> {
    let mut opt = Some(c);
    match port::fdgrp::install_at(group, u64::from(fd), &mut opt) {
        Some(evicted) => {
            if let Some(ev) = evicted {
                port::namec::close_chan(&ev);
            }
            Ok(())
        }
        None => {
            if let Some(c) = opt {
                port::namec::close_chan(&c);
            }
            Err("proc_mig: fd install refused")
        }
    }
}

fn set_fd_shared_offset(group: &Lock<FdGroup<MAX_FDS>>, fd: u32, offset: u64) -> Result<()> {
    if offset == 0 {
        return Ok(());
    }
    let node = LockNode::new();
    let done = {
        let mut guard = group.lock(&node);
        let Some(mut op) = guard.op_ref(u64::from(fd)) else {
            return Err("proc_mig: fd offset op failed");
        };
        op.offset = offset;
        guard.op_finish(u64::from(fd), op)
    };
    done.release_op_open();
    Ok(())
}

struct PgrpGuard(Option<Arc<Lock<Pgrp>>>);

impl Drop for PgrpGuard {
    fn drop(&mut self) {
        if let Some(mut group) = self.0.take() {
            let fresh = crate::proc::empty_pgrp();
            crate::proc::release_pgrp(&mut group, fresh, port::namec::close_chan);
        }
    }
}

struct FdGroupGuard(Option<Arc<Lock<FdGroup<MAX_FDS>>>>);

impl Drop for FdGroupGuard {
    fn drop(&mut self) {
        if let Some(mut group) = self.0.take() {
            let fresh = crate::proc::empty_fdgroup();
            crate::proc::release_fd_group(&mut group, fresh, port::namec::close_chan);
        }
    }
}

struct PipeBuilder {
    walked: [Option<Chan>; 2],
    first_fd: [Option<u32>; 2],
}

fn new_pipe_builder(state: &SnapPipeState) -> Result<PipeBuilder> {
    let dir = port::devpipe::attach_snapshot(
        &state.q0,
        &state.q1,
        state.end0_closed,
        state.end1_closed,
    )?;
    let w0 = port::devpipe::walk(&dir, b"data")?;
    let w1 = port::devpipe::walk(&dir, b"data1")?;
    drop(dir);
    Ok(PipeBuilder { walked: [Some(w0), Some(w1)], first_fd: [None, None] })
}

fn find_proc_ptr(pid: u64) -> Result<(u16, *mut Proc)> {
    let node = LockNode::new();
    let mut table = PROC_TABLE.lock(&node);
    let Some(p) = table
        .procs
        .iter_mut()
        .flatten()
        .find(|p| p.pid == pid && p.state != ProcState::Moribund)
    else {
        return Err("proc_mig: no such process");
    };
    Ok((p.table_slot, p as *mut Proc))
}

fn reap_created_sibling(slot: u16, pid: u64) {
    let ptr = {
        let node = LockNode::new();
        let mut table = PROC_TABLE.lock(&node);
        match table.procs[usize::from(slot)].as_mut() {
            Some(p) if p.pid == pid => {
                if p.state == ProcState::Moribund {
                    None
                } else {
                    p.state = ProcState::Moribund;
                    Some(p as *mut Proc)
                }
            }
            _ => None,
        }
    };
    if let Some(ptr) = ptr {
        // SAFETY: the pointer names the frozen sibling container marked
        // Moribund under PROC_TABLE; its slot is not reused until
        // free_dead_slot, and unwind_frozen_member runs outside the lock.
        let p = unsafe { &mut *ptr };
        unwind_frozen_member(p);
        crate::proc::free_dead_slot(slot, pid);
    }
}

fn restore_one_thread(
    proc: &mut Proc,
    thread: &ProcSnapThread,
    meta: &ThreadExtMeta,
    index: usize,
    now: u64,
) -> Result<()> {
    restore_thread_metadata(proc, meta, now)?;
    restore_thread_memory(proc, thread, meta, index)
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
                if clearable && leaves.mark_dirty((vpage as usize) << 12) {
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
                        if p.blocked_in_kernel && (p.in_sleep || p.cons_waiting) {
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
        let now_ticks = current_ticks();
        let (
            pending_threads,
            sec_flags,
            name,
            user,
            argv,
            root,
            cwd,
            segments_layout,
            fd_group,
            pgrp,
            env_group,
            shared_fgrp,
            member_pids,
        ) = {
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
            let Some(pos) = members.iter().position(|p| p.pid == pid) else {
                return Err("proc_mig: no such process");
            };
            let leader = members.remove(pos);
            members.insert(0, leader);
            let identity = port::principal::for_snapshot(pid)?;
            for p in &members {
                if p.frozen.load(Ordering::Acquire) == FROZEN_NONE {
                    return Err(SNAP_NOT_FROZEN);
                }
                if p.on_cpu.load(Ordering::Acquire) {
                    return Err("proc_mig: process is running on a cpu");
                }
                if p.blocked_in_kernel {
                    return Err("proc_mig: thread blocked in kernel");
                }
                if p.privatemem || p.is_kproc {
                    return Err(NON_MIGRATABLE);
                }
                port::principal::check_member(identity, p.pid, &p.user)?;
            }
            let Some(leader) = members.first().copied() else {
                return Err("proc_mig: no such process");
            };
            let segments = leader.segments.as_ref().ok_or("proc_mig: process has no segments")?;
            let extra_attached: Vec<AttachedSeg> = members
                .iter()
                .skip(1)
                .filter_map(|p| p.segments.as_ref())
                .flat_map(|s| s.attached.iter().cloned())
                .collect();
            let segments_layout = MigSegmentsLayout {
                segments: build_segment_descs_extra(Some(segments), &extra_attached),
                heap: (segments.heap.start() as u64, segments.heap.end() as u64),
                stack: (segments.stack.start() as u64, segments.stack.end() as u64),
                tos: (segments.tos.start() as u64, segments.tos.end() as u64),
                entry: segments.image.entry() as u64,
            };
            segments_layout.validate()?;
            let fd_group = leader.fd_group.clone();
            let shared_fgrp = members
                .iter()
                .skip(1)
                .any(|p| Arc::ptr_eq(&p.fd_group, &fd_group));
            let pending_threads = collect_threads(&members, now_ticks)?;
            let member_pids: Vec<u64> = members.iter().map(|p| p.pid).collect();
            (
                pending_threads,
                sec_flags,
                leader.name.clone(),
                leader.user.clone(),
                leader.argv.clone(),
                leader.slash.as_ref().map(|c| c.path.clone()).unwrap_or_default(),
                leader.dot.as_ref().map(|c| c.path.clone()).unwrap_or_default(),
                segments_layout,
                fd_group,
                leader.pgrp.clone(),
                leader.env_group.clone(),
                shared_fgrp,
                member_pids,
            )
        };

        let (threads, thread_ext) = materialize_threads(pending_threads)?;

        let (mounts, noattach) = {
            let node = LockNode::new();
            let guard = pgrp.lock(&node);
            (guard.detailed_mount_snapshot(), guard.noattach())
        };
        let mut ns_mounts = Vec::with_capacity(mounts.len());
        for (idx, rec) in mounts.into_iter().enumerate() {
            let mount_slot =
                u32::try_from(idx).map_err(|_| "proc_mig: too many mount-namespace entries")?;
            let kind_bits =
                ((rec.kind.as_u8() as u16) << NS_FLAG_KIND_SHIFT) & NS_FLAG_KIND_MASK;
            let flags = (rec.flags & (NS_FLAG_KNOWN_MASK & !NS_FLAG_KIND_MASK)) | kind_bits;
            ns_mounts.push(NsMountEntry {
                mount_slot,
                flags,
                spec: rec.spec,
                mount_point: rec.mount_point,
            });
        }

        let env: Vec<(Vec<u8>, Vec<u8>)> = {
            let node = LockNode::new();
            let guard = env_group.lock(&node);
            guard.entries().iter().map(|e| (e.name.clone(), e.value.clone())).collect()
        };

        let raw_fds = capture_raw_fds(&fd_group)?;
        let mut key_counts: BTreeMap<usize, u32> = BTreeMap::new();
        for raw in &raw_fds {
            if raw.dev != DEV_CONS {
                *key_counts.entry(raw.shared_off_id).or_insert(0) += 1;
            }
        }
        let mut group_ids: BTreeMap<usize, u32> = BTreeMap::new();
        let mut next_group = 1u32;
        let mut fds = Vec::with_capacity(raw_fds.len());
        let mut fd_aux = Vec::with_capacity(raw_fds.len());
        let mut pipes: Vec<SnapPipeState> = Vec::new();
        let mut pipe_ids: BTreeMap<u64, u32> = BTreeMap::new();
        for raw in &raw_fds {
            let shared_off_group = if raw.dev != DEV_CONS
                && key_counts.get(&raw.shared_off_id).copied().unwrap_or(0) > 1
            {
                let id = *group_ids.entry(raw.shared_off_id).or_insert_with(|| {
                    let id = next_group;
                    next_group += 1;
                    id
                });
                id
            } else {
                0
            };
            let mut chan_flags = 0u16;
            if raw.cexec {
                chan_flags |= FD_FLAG_CEXEC;
            }
            if raw.rclose {
                chan_flags |= FD_FLAG_RCLOSE;
            }
            if raw.untrusted {
                chan_flags |= FD_FLAG_UNTRUSTED_WIRE;
            }
            if shared_fgrp {
                chan_flags |= FD_FLAG_SHARED_FGRP;
            }
            let mut aux = SnapFdAux {
                fd: raw.fd,
                chan_flags,
                shared_off_group,
                pipe_group_id: 0,
                pipe_end: 0,
                path: raw.path.clone(),
            };
            let (payload, mount_slot) = match raw.dev {
                DEV_MNT => {
                    let (mnt, fid, sealed) =
                        raw.mnt.as_ref().ok_or("proc_mig: unsupported local descriptor")?;
                    let mount_slot = mount_slot_for_path(&ns_mounts, &raw.path);
                    if *sealed {
                        let bytes = mnt
                            .sealed_handle_for_test(*fid)
                            .ok_or("proc_mig: sealed mount handle missing")?;
                        let handle = StatefulHandle::from_wire(&bytes)
                            .map_err(|_| "proc_mig: invalid sealed handle")?;
                        (
                            SnapFdPayload::Stateful {
                                handle,
                                lease_generation: 0,
                                volatility: VolatilityClass::Volatile,
                                chan_untrusted_wire: raw.untrusted,
                            },
                            mount_slot,
                        )
                    } else {
                        let cap = StatelessCap {
                            qid_path: raw.qid_path,
                            qid_vers: raw.qid_vers,
                            qid_type: raw.qid_typ,
                            mode: raw.mode,
                            epoch: 0,
                            authority_id: 0,
                            mac_tag: [0u8; 16],
                        };
                        (SnapFdPayload::Stateless { cap }, mount_slot)
                    }
                }
                DEV_CONS | DEV_ROOT | DEV_ENV | DEV_DUP => (
                    SnapFdPayload::LocalSynthetic {
                        dev_letter: dev_letter(raw.dev),
                        sub_kind: raw.dev as u8,
                    },
                    0,
                ),
                DEV_PIPE => {
                    let pipe_id = raw.pipe_id.ok_or("proc_mig: unsupported local descriptor")?;
                    let snap = raw
                        .pipe_snapshot
                        .as_ref()
                        .ok_or("proc_mig: pipe descriptor missing queue state")?;
                    let pipe_group_id = *pipe_ids.entry(pipe_id).or_insert_with(|| {
                        let id = (pipes.len() as u32) + 1;
                        pipes.push(SnapPipeState {
                            pipe_group_id: id,
                            end0_closed: snap.2,
                            end1_closed: snap.3,
                            q0: snap.0.clone(),
                            q1: snap.1.clone(),
                        });
                        id
                    });
                    aux.pipe_group_id = pipe_group_id;
                    aux.pipe_end = raw.pipe_end;
                    (
                        SnapFdPayload::LocalSynthetic {
                            dev_letter: dev_letter(raw.dev),
                            sub_kind: raw.dev as u8,
                        },
                        0,
                    )
                }
                DEV_PROC => {
                    if !is_internal_proc_path(&raw.path, &member_pids) {
                        return Err("proc_mig: unsupported local descriptor");
                    }
                    (
                        SnapFdPayload::LocalSynthetic {
                            dev_letter: dev_letter(raw.dev),
                            sub_kind: raw.dev as u8,
                        },
                        0,
                    )
                }
                DEV_IP | DEV_ETHER | DEV_CAP => {
                    return Err("proc_mig: unsupported local descriptor");
                }
                _ => return Err("proc_mig: unsupported local descriptor"),
            };
            fds.push(SnapFdRecord {
                fd: raw.fd,
                open_mode: raw.mode,
                mount_slot,
                offset: raw.offset,
                payload,
            });
            fd_aux.push(aux);
        }

        let ext = SnapProcExt {
            name,
            user,
            argv,
            cwd,
            root,
            noattach,
            env,
            segments: segments_layout,
            thread_ext,
            fd_aux,
            pipes,
        };
        Ok(ProcSnapData {
            arch: MigArch::Aarch64,
            pid: u32::try_from(pid).map_err(|_| "proc_mig: pid out of range")?,
            sec_flags,
            frozen: true,
            threads,
            fds,
            ns_mounts,
            ext: Some(ext),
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

    fn restore_proc_snap(
        &self,
        pid: u64,
        snap: &ProcSnapData,
        principal: Option<Principal>,
        login_bytes: Option<&[u8]>,
    ) -> Result<()> {
        if snap.arch != MigArch::Aarch64 {
            return Err("proc_mig: snapshot architecture mismatch");
        }
        if (snap.sec_flags & (PROC_SEC_PRIVATE | PROC_SEC_NOSWAP)) != 0 {
            return Err(NON_MIGRATABLE);
        }
        if snap.pid == 0 {
            return Err("proc_mig: snapshot pid mismatch");
        }
        let (old_no_legacy, old_user, old_family) = {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
                return Err("proc_mig: no such process");
            };
            if p.state == ProcState::Moribund {
                return Err("proc_mig: no such process");
            }
            if !p.is_mig_container {
                return Err("proc_mig: not a migration container");
            }
            if p.frozen.load(Ordering::Acquire) == FROZEN_NONE {
                return Err(SNAP_NOT_FROZEN);
            }
            if p.is_kproc {
                return Err("proc_mig: not a migration container");
            }
            (p.no_legacy, p.user.clone(), p.rfmem_family)
        };
        let ext = snap.ext.as_ref().ok_or("proc_mig: snapshot has no process extension")?;
        ext.segments.validate()?;
        validate_dirty_segment_set(&ext.segments.segments)
            .map_err(|_| "proc_mig: invalid dirty segment table")?;
        for meta in &ext.thread_ext {
            meta.validate()?;
        }
        for aux in &ext.fd_aux {
            aux.validate()?;
        }
        for pipe in &ext.pipes {
            pipe.validate()?;
        }
        if snap.threads.is_empty() || snap.threads.len() != ext.thread_ext.len() {
            return Err("proc_mig: invalid thread count");
        }
        for (i, thread) in snap.threads.iter().enumerate() {
            if thread.slot != i as u32 {
                return Err("proc_mig: invalid thread slot");
            }
            if thread.regs.len() != UREG_SIZE + FPU_BYTES {
                return Err("proc_mig: invalid thread register blob length");
            }
        }
        let mut aux_by_fd: BTreeMap<u32, &SnapFdAux> = BTreeMap::new();
        for aux in &ext.fd_aux {
            if aux_by_fd.insert(aux.fd, aux).is_some() {
                return Err("proc_mig: duplicate fd aux");
            }
        }
        if aux_by_fd.len() != snap.fds.len() {
            return Err("proc_mig: fd aux mismatch");
        }
        let mut pipe_states: BTreeMap<u32, &SnapPipeState> = BTreeMap::new();
        for pipe in &ext.pipes {
            if pipe_states.insert(pipe.pipe_group_id, pipe).is_some() {
                return Err("proc_mig: duplicate pipe group");
            }
        }
        for rec in &snap.fds {
            let aux = aux_by_fd.get(&rec.fd).copied().ok_or("proc_mig: missing fd aux")?;
            if aux.pipe_group_id != 0 && !pipe_states.contains_key(&aux.pipe_group_id) {
                return Err("proc_mig: unknown pipe group");
            }
        }
        match (principal, login_bytes) {
            (Some(_), Some(_)) | (None, None) => {}
            _ => return Err("proc_mig: snapshot principal/login mismatch"),
        }

        let no_legacy = snap.sec_flags & PROC_SEC_RFNOLEGACY != 0;
        let mut bound_principal = false;
        let user = if let Some(want) = principal {
            let login = login_bytes.ok_or("proc_mig: snapshot principal missing login")?;
            let got = port::principal::bind_migrated(pid, login)?;
            if got != want {
                port::principal::exit(pid);
                return Err("proc_mig: snapshot principal mismatch");
            }
            bound_principal = true;
            if ext.user.is_empty() || ext.user == b"none" {
                port::principal::exit(pid);
                return Err("principal: unrepresentable snapshot identity");
            }
            ext.user.clone()
        } else if ext.user.is_empty() {
            b"glenda".to_vec()
        } else {
            ext.user.clone()
        };
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
                if bound_principal {
                    port::principal::exit(pid);
                }
                return Err("proc_mig: no such process");
            };
            p.no_legacy = no_legacy;
            p.user = user.clone();
        }

        let mut created: Vec<(u16, u64)> = Vec::new();
        let mut installed_segments = false;
        let now = current_ticks();
        let result = (|| -> Result<()> {
            let built_segments = segments_from_layout(&ext.segments)?;
            {
                let node = LockNode::new();
                let mut table = PROC_TABLE.lock(&node);
                let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) else {
                    return Err("proc_mig: no such process");
                };
                if p.segments.is_none() {
                    p.segments = Some(built_segments);
                    p.mig_segments = Some(ext.segments.segments.clone());
                    p.text_source = None;
                    installed_segments = true;
                }
            }

            let mut env_group = EnvGroup::new();
            for (key, value) in &ext.env {
                let qid = env_group.create(key)?;
                if !value.is_empty() {
                    let wrote = env_group.write(qid, value, 0)?;
                    if wrote as usize != value.len() {
                        return Err("proc_mig: short env restore write");
                    }
                }
            }
            let env_arc = Arc::new(Lock::new("env", env_group));

            let devroot = port::devroot::root().ok_or("proc_mig: devroot not mounted")?;
            let root = devroot.attach_root()?;
            let pg_arc = Arc::new(Lock::new("pgrp", Pgrp::new()));
            let mut pg_guard = PgrpGuard(Some(pg_arc.clone()));
            replay_ns_mounts(&pg_arc, &root, snap, no_legacy)?;
            if ext.noattach {
                let node = LockNode::new();
                pg_arc.lock(&node).set_noattach();
            }
            let slash = if ext.root.is_empty() || ext.root == b"/" {
                root.dup()
            } else {
                let c = walk_ns(&pg_arc, &root, &root, &ext.root, NamecMode::ToDir)?;
                if no_legacy && c.untrusted_wire {
                    port::namec::close_chan(&c);
                    return Err("proc_mig: RFNOLEGACY refused untrusted root");
                }
                c
            };
            let dot = if ext.cwd.is_empty() || ext.cwd == b"/" {
                slash.dup()
            } else {
                let c = walk_ns(&pg_arc, &slash, &slash, &ext.cwd, NamecMode::ToDir)?;
                if no_legacy && c.untrusted_wire {
                    port::namec::close_chan(&c);
                    return Err("proc_mig: RFNOLEGACY refused untrusted cwd");
                }
                c
            };

            let (_, leader_ptr) = find_proc_ptr(pid)?;
            let (leader_segments, leader_mig_segments, leader_noteid, leader_mappings) = {
                // SAFETY: `leader_ptr` names the frozen migration container
                // in PROC_TABLE; no table lock is held here, and the
                // container is off-CPU and owned by this serialized restore.
                let leader = unsafe { &*leader_ptr };
                let segments = leader
                    .segments
                    .clone()
                    .ok_or("proc_mig: container has no segments")?;
                let mig_segments = leader.mig_segments.clone();
                let noteid = leader.noteid;
                let mut maps = Vec::new();
                for block in 0..leader.mapping_log.block_count() {
                    leader.mapping_log.for_each_in_block_held(block, |rec: MappingRecord| {
                        maps.push(rec);
                    });
                }
                maps.sort_unstable_by_key(|r| r.va);
                (segments, mig_segments, noteid, maps)
            };

            let fd_group = Arc::new(Lock::new("fdgrp", FdGroup::<MAX_FDS>::new()));
            let mut fd_guard = FdGroupGuard(Some(fd_group.clone()));
            let shared_fgrp =
                ext.fd_aux.iter().any(|a| a.chan_flags & FD_FLAG_SHARED_FGRP != 0);
            let mut recs: Vec<&SnapFdRecord> = snap.fds.iter().collect();
            recs.sort_unstable_by_key(|r| r.fd);
            let mut pipe_builders: BTreeMap<u32, PipeBuilder> = BTreeMap::new();
            let mut off_groups: BTreeMap<u32, u32> = BTreeMap::new();
            for rec in recs {
                let aux = aux_by_fd.get(&rec.fd).copied().ok_or("proc_mig: missing fd aux")?;
                let is_pipe = matches!(
                    rec.payload,
                    SnapFdPayload::LocalSynthetic { dev_letter, .. } if dev_letter == b'|'
                ) || aux.pipe_group_id != 0;
                let mut mode = rec.open_mode as u32;
                if aux.chan_flags & FD_FLAG_CEXEC != 0 {
                    mode |= OCEXEC;
                }
                if aux.chan_flags & FD_FLAG_RCLOSE != 0 {
                    mode |= ORCLOSE;
                }
                let mut chan = if is_pipe {
                    let group_id = aux.pipe_group_id;
                    if group_id == 0 || aux.pipe_end > 1 {
                        return Err("proc_mig: invalid pipe descriptor");
                    }
                    let state =
                        pipe_states.get(&group_id).copied().ok_or("proc_mig: unknown pipe group")?;
                    let side = aux.pipe_end as usize;
                    if (side == 0 && state.end0_closed) || (side == 1 && state.end1_closed) {
                        return Err("proc_mig: pipe descriptor names a closed end");
                    }
                    if !pipe_builders.contains_key(&group_id) {
                        pipe_builders.insert(group_id, new_pipe_builder(state)?);
                    }
                    let builder = pipe_builders.get_mut(&group_id).expect("inserted");
                    if let Some(fd0) = builder.first_fd[side] {
                        let node = LockNode::new();
                        let guard = fd_group.lock(&node);
                        guard
                            .ref_clone(u64::from(fd0))
                            .ok_or("proc_mig: pipe fd missing")?
                    } else {
                        let walked =
                            builder.walked[side].take().ok_or("proc_mig: pipe endpoint unavailable")?;
                        let opened = match port::namec::open_chan(&walked, mode) {
                            Ok(c) => c,
                            Err(err) => {
                                port::namec::close_chan(&walked);
                                return Err(err);
                            }
                        };
                        port::namec::close_chan(&walked);
                        builder.first_fd[side] = Some(rec.fd);
                        opened
                    }
                } else if aux.shared_off_group != 0
                    && off_groups.contains_key(&aux.shared_off_group)
                {
                    let first = off_groups[&aux.shared_off_group];
                    let node = LockNode::new();
                    let guard = fd_group.lock(&node);
                    let mut c = guard
                        .ref_clone(u64::from(first))
                        .ok_or("proc_mig: shared offset fd missing")?;
                    c.cexec = aux.chan_flags & FD_FLAG_CEXEC != 0;
                    c.mode = rec.open_mode as u32;
                    c.offset = rec.offset;
                    c
                } else {
                    match rec.payload {
                        SnapFdPayload::LocalSynthetic { dev_letter, sub_kind } => {
                            let expected = match sub_kind as usize {
                                DEV_CONS => b'c',
                                DEV_ROOT => b'/',
                                DEV_ENV => b'e',
                                DEV_DUP => b'd',
                                DEV_PIPE => b'|',
                                DEV_PROC => b'p',
                                _ => 0,
                            };
                            if expected == 0 || expected != dev_letter {
                                return Err("proc_mig: unsupported local descriptor");
                            }
                            if sub_kind as usize == DEV_PROC
                                && !ext.thread_ext.iter().any(|m| {
                                    proc_path_pid(&aux.path) == Some(u64::from(m.tid))
                                })
                            {
                                return Err("proc_mig: unsupported local descriptor");
                            }
                            if no_legacy && aux.chan_flags & FD_FLAG_UNTRUSTED_WIRE != 0 {
                                return Err("proc_mig: RFNOLEGACY refused untrusted descriptor");
                            }
                            build_local_chan(
                                rec,
                                aux,
                                &pg_arc,
                                &slash,
                                &dot,
                                &env_arc,
                                no_legacy,
                            )?
                        }
                        SnapFdPayload::Stateful { chan_untrusted_wire, .. } => {
                            if no_legacy
                                && ((aux.chan_flags & FD_FLAG_UNTRUSTED_WIRE) != 0
                                    || chan_untrusted_wire)
                            {
                                return Err("proc_mig: RFNOLEGACY refused untrusted descriptor");
                            }
                            if aux.path.is_empty() {
                                return Err("proc_mig: stateful mount descriptor has no path");
                            }
                            let walked =
                                walk_ns(&pg_arc, &slash, &dot, &aux.path, NamecMode::Open)?;
                            let mut opened = match port::namec::open_chan(&walked, mode) {
                                Ok(c) => c,
                                Err(err) => {
                                    port::namec::close_chan(&walked);
                                    return Err(err);
                                }
                            };
                            port::namec::close_chan(&walked);
                            if chan_untrusted_wire {
                                opened.untrusted_wire = true;
                            }
                            if no_legacy && opened.untrusted_wire {
                                port::namec::close_chan(&opened);
                                return Err("proc_mig: RFNOLEGACY refused untrusted descriptor");
                            }
                            opened
                        }
                        SnapFdPayload::Stateless { .. } => {
                            if no_legacy && aux.chan_flags & FD_FLAG_UNTRUSTED_WIRE != 0 {
                                return Err("proc_mig: RFNOLEGACY refused untrusted descriptor");
                            }
                            if aux.path.is_empty() {
                                return Err("proc_mig: stateless mount descriptor has no path");
                            }
                            let walked =
                                walk_ns(&pg_arc, &slash, &dot, &aux.path, NamecMode::Open)?;
                            let opened = match port::namec::open_chan(&walked, mode) {
                                Ok(c) => c,
                                Err(err) => {
                                    port::namec::close_chan(&walked);
                                    return Err(err);
                                }
                            };
                            port::namec::close_chan(&walked);
                            opened
                        }
                    }
                };
                chan.mode = rec.open_mode as u32;
                chan.offset = rec.offset;
                chan.cexec = aux.chan_flags & FD_FLAG_CEXEC != 0;
                if aux.chan_flags & FD_FLAG_UNTRUSTED_WIRE != 0 {
                    chan.untrusted_wire = true;
                }
                if no_legacy && chan.untrusted_wire {
                    port::namec::close_chan(&chan);
                    return Err("proc_mig: RFNOLEGACY refused untrusted descriptor");
                }
                install_fd_chan(&fd_group, rec.fd, chan)?;
                if aux.shared_off_group != 0 {
                    off_groups.entry(aux.shared_off_group).or_insert(rec.fd);
                }
                set_fd_shared_offset(&fd_group, rec.fd, rec.offset)?;
            }

            for t in 1..snap.threads.len() {
                let meta = &ext.thread_ext[t];
                let sib_pid = crate::proc::new_mig_container()?;
                let (sib_slot, sib_ptr) = find_proc_ptr(sib_pid)?;
                created.push((sib_slot, sib_pid));
                let fd_arc = if shared_fgrp {
                    fd_group.clone()
                } else {
                    Arc::new(Lock::new("fdgrp", port::fdgrp::copy_of(&fd_group)))
                };
                {
                    // SAFETY: `sib_ptr` names the freshly allocated frozen
                    // container in PROC_TABLE; it is off-CPU and never
                    // enqueued, so this CPU owns its fields for restore.
                    let sib = unsafe { &mut *sib_ptr };
                    sib.pgrp = pg_arc.clone();
                    sib.env_group = env_arc.clone();
                    sib.fd_group = fd_arc;
                    sib.segments = Some(leader_segments.clone());
                    sib.mig_segments = leader_mig_segments.clone();
                    sib.mig_aead_stage = None;
                    sib.noteid = leader_noteid;
                    sib.name = ext.name.clone();
                    sib.argv = ext.argv.clone();
                    sib.user = user.clone();
                    sib.no_legacy = no_legacy;
                    sib.slash = Some(slash.dup());
                    sib.dot = Some(dot.dup());
                    sib.state = ProcState::Blocked;
                    sib.frozen.store(FROZEN_PARKED, Ordering::Release);
                    sib.is_mig_container = true;
                    sib.blocked_in_kernel = false;
                    sib.on_cpu.store(false, Ordering::Release);
                }
                port::principal::fork(pid, sib_pid)?;
                {
                    // SAFETY: distinct PROC_TABLE slots for leader and
                    // sibling, both frozen off-CPU containers owned by this
                    // restore; the table lock is not held.
                    let leader = unsafe { &mut *leader_ptr };
                    // SAFETY: as above; the sibling's own slot, a distinct
                    // frozen container this restore owns.
                    let sib = unsafe { &mut *sib_ptr };
                    crate::proc::rfmem_join(leader, sib);
                }
                let rfstack = meta.flags & THREAD_FLAG_RFSTACK != 0;
                for rec in &leader_mappings {
                    if rec.kind == SegKind::Tos {
                        continue;
                    }
                    if rec.kind == SegKind::Stack && !rfstack {
                        continue;
                    }
                    // SAFETY: `sib_ptr` names the frozen sibling container
                    // being constructed off-CPU; the leader's frame is
                    // pinned by the frozen group's mapping record.
                    let sib = unsafe { &mut *sib_ptr };
                    crate::proc::rfork_share_mapping(sib, rec)?;
                }
                // SAFETY: as above; sibling fields are exclusively owned
                // while the container is frozen in PROC_TABLE.
                let sib = unsafe { &mut *sib_ptr };
                restore_one_thread(sib, &snap.threads[t], meta, t, now)?;
            }

            // SAFETY: leader_ptr names the frozen container in PROC_TABLE;
            // it is off-CPU and owned by this restore.
            let leader = unsafe { &mut *leader_ptr };
            leader.pgrp = pg_arc.clone();
            leader.env_group = env_arc.clone();
            leader.fd_group = fd_group.clone();
            leader.name = ext.name.clone();
            leader.argv = ext.argv.clone();
            leader.user = user.clone();
            leader.no_legacy = no_legacy;
            leader.slash = Some(slash);
            leader.dot = Some(dot);
            leader.state = ProcState::Blocked;
            leader.is_mig_container = true;
            leader.blocked_in_kernel = false;
            leader.on_cpu.store(false, Ordering::Release);
            restore_one_thread(leader, &snap.threads[0], &ext.thread_ext[0], 0, now)?;
            pg_guard.0 = None;
            fd_guard.0 = None;
            Ok(())
        })();

        if let Err(err) = result {
            for (slot, sib_pid) in created.drain(..).rev() {
                reap_created_sibling(slot, sib_pid);
            }
            if old_family.is_none() {
                if let Ok((_, leader_ptr)) = find_proc_ptr(pid) {
                    // SAFETY: leader_ptr names the frozen container; no
                    // table lock is held and the container is off-CPU.
                    let leader = unsafe { &mut *leader_ptr };
                    if crate::proc::rfmem_leave(leader) {
                        crate::proc::rfmem_wait_arms();
                    }
                }
            }
            {
                let node = LockNode::new();
                let mut table = PROC_TABLE.lock(&node);
                if let Some(p) = table.procs.iter_mut().flatten().find(|p| p.pid == pid) {
                    p.no_legacy = old_no_legacy;
                    p.user = old_user;
                    if installed_segments {
                        p.segments = None;
                        p.mig_segments = None;
                    }
                }
            }
            if bound_principal {
                port::principal::exit(pid);
            }
            return Err(err);
        }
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
        p.freeze_restart = false;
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
    crate::sharedseg::wait_ops_idle_for_segments(p.segments.as_ref());
    let cache = crate::pagealloc::page_cache();
    let image_id = p.text_source.as_ref().map(|source| source.image_id);
    let exec_gen = p.exec_gen;
    let member_pid = p.pid;
    let segments = p.segments.clone();
    if let Some(cache) = cache {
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
        let cached = crate::proc::frame_is_cached(
            segments.as_ref(),
            image_id,
            member_pid,
            exec_gen,
            &rec,
        );
        if rec.size == PAGE_SIZE_2M {
            crate::proc::unmap_user_2m(p.root_table, rec.va);
            if !cached && crate::proc::release_user_page(rec.phys as u64) {
                if let Err(err) =
                    crate::pagealloc::deallocate_physblock(PhysAddr::new(rec.phys as u64))
                {
                    port::println!("proc_mig: deallocate user block {:#x}: {err:?}", rec.phys);
                }
            }
            return;
        }
        crate::proc::unmap_user(p.root_table, rec.va);
        if !cached && crate::proc::release_user_page(rec.phys as u64) {
            if let Err(err) =
                crate::pagealloc::deallocate_physpage(PhysAddr::new(rec.phys as u64))
            {
                port::println!("proc_mig: deallocate user page {:#x}: {err:?}", rec.phys);
            }
        }
    });
    drop(records);
    p.stack_shared = false;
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
                    if p.in_sleep || p.cons_waiting {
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

    #[test]
    fn user_return_psr_strips_el1_daif_ss_from_malicious_snapshot_registers() {
        const EL1_DAIF_IL_SS: u64 = 0x1F | (0xF << 6) | (1 << 20) | (1 << 21);
        let hostile = 0xFFFF_FFFF_FFFF_FFFFu64;
        let out = crate::trap::user_return_psr(hostile, 0);
        assert_eq!(out & EL1_DAIF_IL_SS, 0, "privileged return bits must clear");
        assert_eq!(out & 0xF000_0000, 0xF000_0000, "user condition flags kept");
        assert_eq!(out & !0xF000_0000, 0, "only user flags survive");
    }

    #[test]
    fn tos_cyclefreq_restamp_overwrites_only_the_cyclefreq_word() {
        let mut page = vec![0xA5u8; PAGE_SIZE_4K];
        let offset = (PAGE_SIZE_4K - 88) & !0xf;
        let word = offset + 40;
        let freq = 0x1234_5678_9abc_def0u64;
        restamp_tos_cyclefreq(&mut page, freq).expect("restamp in-bounds");
        assert_eq!(&page[word..word + 8], &freq.to_le_bytes()[..]);
        assert!(page[..word].iter().all(|&b| b == 0xA5), "bytes before cyclefreq untouched");
        assert!(page[word + 8..].iter().all(|&b| b == 0xA5), "bytes after cyclefreq untouched");
        assert!(restamp_tos_cyclefreq(&mut page[..4095], freq).is_err(), "short page refused");
    }

    #[test]
    fn capture_rejects_multi_thread_snapshot_with_blocked_in_kernel_member() {
        let _alone = crate::proc::gate_tests_alone();
        let hooks = Hooks;
        let (leader_slot, leader_pid) = crate::proc::test_support::mock_in_table("mig-capture-lead");
        let (sib_slot, sib_pid) = crate::proc::test_support::mock_in_table("mig-capture-sib");
        {
            let node = LockNode::new();
            let mut table = PROC_TABLE.lock(&node);
            let leader = table.procs[usize::from(leader_slot)].as_mut().unwrap();
            leader.state = ProcState::Blocked;
            leader.frozen.store(FROZEN_PARKED, Ordering::Release);
            leader.blocked_in_kernel = false;
            leader.rfmem_family = Some(0xfeed);
            leader.on_cpu.store(false, Ordering::Release);
            let sib = table.procs[usize::from(sib_slot)].as_mut().unwrap();
            sib.state = ProcState::Blocked;
            sib.frozen.store(FROZEN_PARKED, Ordering::Release);
            sib.blocked_in_kernel = true;
            sib.rfmem_family = Some(0xfeed);
            sib.on_cpu.store(false, Ordering::Release);
            let _ = (sib_pid, leader_pid);
        }
        let got = hooks.capture_proc_snap(leader_pid);
        assert_eq!(got.err(), Some("proc_mig: thread blocked in kernel"));
        drop_mock(sib_slot, sib_pid);
        drop_mock(leader_slot, leader_pid);
    }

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
        let _alone = crate::proc::gate_tests_alone();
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
    fn high_attached_stack_layout_rebuilds_as_attached() {
        let layout_base = 0x40_0000u64;
        let high = 0x0000_7ffe_ff00_0000u64;
        let ustacktop = crate::exec::USTACKTOP as u64;
        let layout = MigSegmentsLayout {
            segments: vec![
                DirtySegmentDesc {
                    base_page: layout_base >> 12,
                    page_count: 1,
                    seg_flags: SEG_FLAG_READ | SEG_FLAG_EXEC,
                    volatility: VolatilityClass::Immutable,
                    backing_score: [0; 32],
                },
                DirtySegmentDesc {
                    base_page: (layout_base + 0x1000) >> 12,
                    page_count: 1,
                    seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE,
                    volatility: VolatilityClass::Volatile,
                    backing_score: [0; 32],
                },
                DirtySegmentDesc {
                    base_page: high >> 12,
                    page_count: 4,
                    seg_flags: SEG_FLAG_READ | SEG_FLAG_WRITE,
                    volatility: VolatilityClass::Volatile,
                    backing_score: [0; 32],
                },
            ],
            heap: (layout_base + 0x1000, layout_base + 0x1000),
            stack: (ustacktop - 0x20_0000, ustacktop - 0x1000),
            tos: (ustacktop - 0x1000, ustacktop),
            entry: layout_base,
        };
        let rebuilt = segments_from_layout(&layout).expect("layout rebuilds");
        let attached = rebuilt
            .attached
            .iter()
            .find(|seg| seg.base == high as usize)
            .expect("high attached stack survives the rebuild");
        assert_eq!(attached.top, high as usize + 4 * PAGE_SIZE_4K);
        assert!(!attached.ronly);
        assert_eq!(rebuilt.classify(high as usize), Some(SegKind::Attached));
    }

    #[test]
    fn capture_raw_fds_preserves_pipe_queues_and_rclose_flag() {
        use port::dat::ORDWR;
        let root = port::devpipe::attach();
        let walked_r = port::devpipe::walk(&root, b"data").unwrap();
        let walked_w = port::devpipe::walk(&root, b"data1").unwrap();
        let reader = port::namec::open_chan(&walked_r, port::dat::OREAD).unwrap();
        let mut writer = port::namec::open_chan(&walked_w, ORDWR).unwrap();
        port::devpipe::write(&mut writer, b"pre-mig", 0).unwrap();
        port::namec::mark_fd_state(&mut writer, ORCLOSE);
        let group: Lock<FdGroup<MAX_FDS>> = Lock::new("test-fd", FdGroup::new());
        {
            let node = LockNode::new();
            let mut guard = group.lock(&node);
            let _ = guard.store(3, reader);
            let _ = guard.store(4, writer);
        }
        let raw = capture_raw_fds(&group).unwrap();
        let writer = raw.iter().find(|r| r.fd == 4).expect("writer fd");
        assert!(writer.rclose, "ORCLOSE survives capture");
        let snap = writer.pipe_snapshot.as_ref().expect("pipe queues captured");
        assert_eq!(snap.0, b"pre-mig".to_vec());
        assert!(snap.1.is_empty());
        assert!(!snap.2 && !snap.3);
    }

    #[test]
    fn reap_guard_requires_frozen_and_off_cpu_and_reaps_frozen_mock() {
        let _alone = crate::proc::gate_tests_alone();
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
